use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use objc2_av_foundation::{AVAssetImageGenerator, AVURLAsset};
use objc2_core_foundation::{CFDictionary, CFMutableData, CFRetained, CFString, CGSize};
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMTime, kCMTimePositiveInfinity};
use objc2_foundation::NSError;
use objc2_image_io::{CGImageDestination, CGImageSource};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::sync::SemaphorePermit;
use uuid::Uuid;

use crate::cf::{cf_file_url, file_url};
use crate::media::av::{CM_TIMESCALE, thumbnail_options};
use crate::media::limiter;
use crate::model::{Availability, Item, ItemKind, Library, SourceFingerprint};
use crate::paths::{DirKind, Paths, Visibility};

pub(crate) const MAX_PX: u16 = 480;
const VIDEO_FRACTION: f64 = 0.1;
const JPEG_TYPE: &str = "public.jpeg";
const MAX_JPEG_BYTES: usize = 4 * 1024 * 1024;

// Limit queued work as well as the shared render semaphore. Reserve two
// admissions for current-menu/conversion work independent of the window.
pub(crate) const MAX_PENDING: usize = 12;
const LAZY_PENDING: usize = MAX_PENDING - 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    Pending,
    Deferred,
    Unavailable,
}

pub(crate) type CancelToken = Arc<AtomicBool>;

struct Job {
    cancel: CancelToken,
    essential: bool,
}

#[derive(Default)]
pub(crate) struct Queue {
    wanted: HashSet<Uuid>,
    pending: HashMap<Uuid, Job>,
    pub peak: usize,
    pub completed: usize,
    pub cancelled: usize,
}

impl Queue {
    pub fn demand(&mut self, ids: &[Uuid]) {
        self.wanted = ids.iter().copied().collect();
        for (id, job) in &self.pending {
            if !job.essential && !self.wanted.contains(id) {
                job.cancel.store(true, Ordering::Release);
            }
        }
    }

    pub fn wants(&self, id: Uuid) -> bool {
        self.wanted.contains(&id)
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn admit(&mut self, id: Uuid, essential: bool) -> Result<CancelToken, Admission> {
        if !essential && !self.wants(id) {
            return Err(Admission::Unavailable);
        }
        if let Some(job) = self.pending.get_mut(&id) {
            job.essential |= essential;
            return Err(Admission::Pending);
        }
        let limit = if essential { MAX_PENDING } else { LAZY_PENDING };
        if self.pending.len() >= limit {
            return Err(Admission::Deferred);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending.insert(id, Job { cancel: cancel.clone(), essential });
        self.peak = self.peak.max(self.pending.len());
        Ok(cancel)
    }

    pub fn finish(&mut self, id: Uuid, token: &CancelToken) -> Option<(bool, bool)> {
        if !self.pending.get(&id).is_some_and(|job| Arc::ptr_eq(&job.cancel, token)) {
            return None;
        }
        let job = self.pending.remove(&id)?;
        let cancelled = job.cancel.load(Ordering::Acquire);
        self.completed = self.completed.saturating_add(1);
        if cancelled {
            self.cancelled = self.cancelled.saturating_add(1);
        }
        Some((cancelled, job.essential))
    }
}

// Counters are for a deliberately isolated QA profile, not a feature of
// the installed user's library or its private history. Validate once at
// startup; a Status request itself neither reads the filesystem nor probes.
pub(crate) fn counter_profile(paths: &Paths) -> bool {
    if !std::env::var("LW_QA_LIBRARY_COUNTERS").is_ok_and(|value| value == "1") || paths.media_root().is_some() {
        return false;
    }
    let (Some(data), Some(socket)) = (std::env::var_os("LIVEWALL_DATA_DIR"), std::env::var_os("LIVEWALL_SOCKET"))
    else {
        return false;
    };
    isolated_counter_profile(paths.control_dir(), Path::new(&data), Path::new(&socket))
}

fn isolated_counter_profile(base: &Path, data: &Path, socket: &Path) -> bool {
    let (Ok(base), Ok(data)) = (base.canonicalize(), data.canonicalize()) else { return false };
    let Some(parent) = base.parent() else { return false };
    let prefix = parent.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or_default();
    let dir = |path: &Path| {
        std::fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o700)
    };
    base == data
        && base.file_name().is_some_and(|name| name == "data")
        && parent.parent() == Some(Path::new("/private/tmp"))
        && (prefix.starts_with("lwscale.") || prefix.starts_with("livewall-e2e-"))
        && dir(parent)
        && dir(&base)
        && socket.parent().and_then(|path| path.canonicalize().ok()).as_deref() == Some(parent)
        && socket.file_name().is_some_and(|name| name == "ipc.sock" || name == "control.sock")
        && std::fs::symlink_metadata(socket).is_ok_and(|meta| {
            meta.file_type().is_socket() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o600
        })
}

pub fn file(thumbs_dir: &Path, id: Uuid) -> PathBuf {
    return thumbs_dir.join(format!("{id}.jpg"));
}

/// External references can change without altering their item UUID. Include
/// the accepted full fingerprint in the cache filename so a restart or
/// interrupted relink cannot accidentally reuse the old source's thumbnail.
pub fn item_file(thumbs_dir: &Path, item: &Item) -> PathBuf {
    let Some(fingerprint) = item.source_fingerprint() else { return file(thumbs_dir, item.id) };
    let bytes = serde_json::to_vec(fingerprint).unwrap_or_default();
    let digest = Sha256::digest(bytes);
    thumbs_dir.join(format!("{}-{digest:x}.jpg", item.id))
}

/// Only delete filenames generated for this item, never a referenced original
/// or an unrelated cache entry. Resolve the real owned cache directory on
/// every cleanup, never follow an alias to another user's files.
pub fn discard_owned(paths: &Paths, visibility: Visibility, id: Uuid) -> io::Result<()> {
    discard_owned_many(paths, visibility, &[id])
}

/// One bounded directory pass for a privacy batch, including any previous
/// fingerprinted reference thumbnails. No unrelated basename is removed.
pub(crate) fn discard_owned_many(paths: &Paths, visibility: Visibility, ids: &[Uuid]) -> io::Result<()> {
    if !discard_removal_batch(paths, visibility, ids)?.is_empty() {
        return Err(io::Error::other("unverified thumbnail cache entries retained"));
    }
    Ok(())
}

pub(crate) fn discard_removal_batch(paths: &Paths, visibility: Visibility, ids: &[Uuid]) -> io::Result<HashSet<Uuid>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let mut retained = HashSet::new();
    if ids.is_empty() {
        return Ok(retained);
    }
    let selected: HashSet<_> = ids.iter().copied().collect();
    let thumbs_dir = paths.owned_cache_dir(DirKind::Thumbs, visibility)?;
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&thumbs_dir)?;
    crate::storage::owner_only_acl(&directory)?;
    let identity = directory.metadata()?;
    let verify = || -> io::Result<()> {
        let named = std::fs::symlink_metadata(&thumbs_dir)?;
        if paths.owned_cache_dir(DirKind::Thumbs, visibility)? != thumbs_dir
            || named.dev() != identity.dev()
            || named.ino() != identity.ino()
        {
            return Err(io::Error::other("thumbnail cache directory changed"));
        }
        Ok(())
    };
    verify()?;
    for (index, entry) in std::fs::read_dir(&thumbs_dir)?.enumerate() {
        if index >= 200_000 {
            return Err(io::Error::other("thumbnail cache cleanup limit exceeded"));
        }
        let entry = entry?;
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".jpg")) else { continue };
        let Some(prefix) = stem.get(..36) else { continue };
        let Ok(id) = Uuid::parse_str(prefix) else { continue };
        if !selected.contains(&id) || id.to_string() != prefix {
            continue;
        }
        let version = &stem[36..];
        if !version.is_empty()
            && !version.strip_prefix('-').is_some_and(|stamp| {
                stamp.len() == 64 && stamp.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        {
            continue;
        }
        let path = entry.path();
        verify()?;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                retained.insert(id);
                continue;
            }
        };
        if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } || metadata.nlink() != 1 {
            retained.insert(id);
            continue;
        }
        let name = std::ffi::CString::new(name.as_os_str().as_bytes()).map_err(io::Error::other)?;
        // Descriptor-relative unlink cannot follow a swapped cache ancestor.
        if unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) } != 0
            && io::Error::last_os_error().kind() != io::ErrorKind::NotFound
        {
            retained.insert(id);
        }
    }
    verify()?;
    directory.sync_all()?;
    verify()?;
    Ok(retained)
}

fn cache_hit(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.nlink() == 1 && meta.uid() == unsafe { libc::geteuid() })
}

fn generate_sync(id: Uuid, kind: ItemKind, path: &Path, duration: f64, thumbs_dir: &Path) -> Option<PathBuf> {
    let dest = file(thumbs_dir, id);
    if cache_hit(&dest) {
        return Some(dest);
    }
    return generate(kind, path, duration, &dest).ok().map(|()| dest);
}

pub async fn ensure(id: Uuid, kind: ItemKind, path: PathBuf, duration: f64, thumbs_dir: PathBuf) -> Option<PathBuf> {
    if cache_hit(&file(&thumbs_dir, id)) {
        return Some(file(&thumbs_dir, id));
    }
    let permit = limiter().acquire().await.ok()?;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        return objc2::rc::autoreleasepool(|_| generate_sync(id, kind, &path, duration, &thumbs_dir));
    });
    return task.await.ok().flatten();
}

/// Logical source identity, used only inside this process. Equality is not
/// authority to access, read or publish a file; each existing filesystem and
/// visibility check is still required. No extra per-row path allocation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArtworkSource<'a> {
    pub id: Uuid,
    pub path: &'a Path,
    pub kind: ItemKind,
    pub duration_bits: u64,
    pub media_revision: Option<Uuid>,
    pub reference: Option<SourceFingerprint>,
    pub availability: Availability,
}

impl<'a> ArtworkSource<'a> {
    pub fn from_item(item: &'a Item) -> Self {
        Self {
            id: item.id,
            path: Path::new(&item.path),
            kind: item.kind,
            duration_bits: item.duration.to_bits(),
            media_revision: item.media_revision,
            reference: item.source_fingerprint().copied(),
            availability: item.availability,
        }
    }

    pub fn eligible(self) -> bool {
        self.availability != Availability::Unavailable
            && (self.reference.is_none()
                || (self.kind.supports_reference() && self.availability == Availability::Available))
    }
}

/// Lazy thumbnails are rendered without writing anything to a public (or private) thumbnail directory.
/// Their final destination is picked from the current library on the main thread.
#[derive(Clone, Debug)]
pub struct RenderRequest {
    pub id: Uuid,
    kind: ItemKind,
    path: PathBuf,
    duration: f64,
    stamp: Option<Stamp>,
    reference: Option<SourceFingerprint>,
    availability: Availability,
    media_revision: Option<Uuid>,
    retry: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    canonical: PathBuf,
    modified: SystemTime,
    length: u64,
    device: u64,
    inode: u64,
}

fn stamp(path: &Path, kind: ItemKind) -> Option<Stamp> {
    let valid = |meta: &std::fs::Metadata| {
        if kind == ItemKind::Web { meta.is_dir() } else { meta.is_file() && meta.nlink() == 1 }
    };
    // Never follow a replaced leaf symlink. Canonicalizing also records the
    // resolved ancestry so a subsequent parent alias cannot reuse this stamp.
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !valid(&meta) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    let resolved = std::fs::symlink_metadata(&canonical).ok()?;
    let modified = meta.modified().ok()?;
    if !valid(&resolved)
        || (meta.dev(), meta.ino(), meta.len(), modified)
            != (resolved.dev(), resolved.ino(), resolved.len(), resolved.modified().ok()?)
    {
        return None;
    }
    Some(Stamp { canonical, modified, length: meta.len(), device: meta.dev(), inode: meta.ino() })
}

impl RenderRequest {
    pub fn new(item: &Item, retry: u8) -> Self {
        let path = PathBuf::from(&item.path);
        let reference = item.source_fingerprint().copied();
        let stamp = if reference.is_none() { stamp(&path, item.kind) } else { None };
        Self {
            id: item.id,
            kind: item.kind,
            path,
            duration: item.duration,
            stamp,
            reference,
            availability: item.availability,
            media_revision: item.media_revision,
            retry,
        }
    }

    pub(crate) fn source(&self) -> ArtworkSource<'_> {
        ArtworkSource {
            id: self.id,
            path: &self.path,
            kind: self.kind,
            duration_bits: self.duration.to_bits(),
            media_revision: self.media_revision,
            reference: self.reference,
            availability: self.availability,
        }
    }

    pub fn next_retry(&self, item: &Item) -> Option<u8> {
        let current = ArtworkSource::from_item(item);
        if self.id != current.id || !current.eligible() {
            return None;
        }
        if self.source() != current {
            return Some(0); // New logical revision, not another attempt at the old one.
        }
        self.retry.checked_add(1).filter(|next| *next <= 2)
    }

    fn current_source(&self) -> bool {
        self.source().eligible()
            && match &self.reference {
                Some(fingerprint) => crate::import::reference_matches(&self.path, fingerprint),
                None => {
                    self.stamp.as_ref().is_some_and(|expected| stamp(&self.path, self.kind).as_ref() == Some(expected))
                }
            }
    }

    fn matches(&self, item: &Item) -> bool {
        self.source() == ArtworkSource::from_item(item) && self.current_source()
    }
}

pub struct Rendered {
    pub request: RenderRequest,
    bytes: Option<Vec<u8>>,
    // Keep at most MEDIA_CONCURRENCY JPEG buffers awaiting the main thread, even if it is busy.
    _permit: Option<SemaphorePermit<'static>>,
}

pub async fn render(request: RenderRequest, cancel: CancelToken) -> Rendered {
    if cancel.load(Ordering::Acquire) {
        return Rendered { request, bytes: None, _permit: None };
    }
    let Ok(permit) = limiter().acquire().await else {
        return Rendered { request, bytes: None, _permit: None };
    };
    if cancel.load(Ordering::Acquire) {
        return Rendered { request, bytes: None, _permit: None };
    }
    let snapshot = request.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        if cancel.load(Ordering::Acquire) || !snapshot.current_source() {
            return None;
        }
        let image = image(snapshot.kind, &snapshot.path, snapshot.duration).ok()?;
        let bytes = jpeg_bytes(&image).ok()?;
        (!cancel.load(Ordering::Acquire) && snapshot.current_source()).then_some(bytes)
    })
    .await
    .ok()
    .flatten();
    Rendered { request, bytes, _permit: Some(permit) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Completion {
    Recheck,
    Failed,
    Restricted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publication {
    Ready,
    Retry,
    Discard,
}

impl Rendered {
    pub fn publish(&self, paths: &Paths, library: &Library) -> Publication {
        let Some(item) = library.items.iter().find(|item| item.id == self.request.id) else {
            return Publication::Discard;
        };
        if item.availability == Availability::Unavailable
            || (item.is_external() && item.availability != Availability::Available)
        {
            return Publication::Discard;
        }
        let visibility = library.visibility(item);
        // A stored Managed flag is not ownership authority. Revalidate the
        // actual UUID media path and visibility before making artwork visible.
        if !item.is_external() && paths.managed_item_path(item, visibility).is_err() {
            return Publication::Discard;
        }
        let Ok(directory) = paths.owned_cache_dir(DirKind::Thumbs, visibility) else { return Publication::Discard };
        let target = item_file(&directory, item);
        // For a reference, validate the exact source even if this cache name
        // exists. No stale render or replacement path may be published.
        if item.is_external() && !self.request.matches(item) {
            return Publication::Retry;
        }
        if cache_hit(&target) {
            return Publication::Ready;
        }
        if !self.request.matches(item) {
            return Publication::Retry;
        }
        let Some(bytes) = self.bytes.as_deref() else { return Publication::Discard };
        // A current thumbnail may have been produced concurrently by an importer/optimizer.
        // Never overwrite that valid file: this is only a lazy fallback cache.
        let result = (|| {
            let mut temporary = NamedTempFile::new_in(&directory)?;
            temporary.write_all(bytes)?;
            if paths.owned_cache_dir(DirKind::Thumbs, visibility)? != directory || !self.request.matches(item) {
                return Err(io::Error::other("thumbnail cache source or directory changed"));
            }
            temporary.persist_noclobber(&target).map_err(|error| error.error)?;
            Ok::<(), io::Error>(())
        })();
        if (result.is_ok() || cache_hit(&target))
            && paths.owned_cache_dir(DirKind::Thumbs, visibility).ok().as_ref() == Some(&directory)
        {
            return Publication::Ready;
        }
        return Publication::Discard;
    }
}

fn generate(kind: ItemKind, path: &Path, duration: f64, dest: &Path) -> io::Result<()> {
    let image = image(kind, path, duration)?;
    return write_jpeg(&image, dest);
}

fn image(kind: ItemKind, path: &Path, duration: f64) -> io::Result<CFRetained<CGImage>> {
    let image = match kind {
        ItemKind::Video => video_frame(path, duration)?,
        ItemKind::Gif | ItemKind::Image => image_frame(path)?,
        ItemKind::Scene | ItemKind::Web => crate::engine::scene::cover(path, usize::from(MAX_PX))
            .ok_or_else(|| io::Error::other("the wallpaper has no preview"))?,
    };
    return Ok(image);
}

fn video_frame(path: &Path, duration: f64) -> io::Result<CFRetained<CGImage>> {
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(path), None) };
    let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset) };
    let maximum = CGSize::new(f64::from(MAX_PX), f64::from(MAX_PX));
    unsafe {
        generator.setAppliesPreferredTrackTransform(true);
        generator.setMaximumSize(maximum);
        generator.setRequestedTimeToleranceBefore(kCMTimePositiveInfinity);
        generator.setRequestedTimeToleranceAfter(kCMTimePositiveInfinity);
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let block = block2::RcBlock::new(move |image: *mut CGImage, _time: CMTime, error: *mut NSError| {
        let result = if error.is_null() {
            NonNull::new(image)
                .map(|image| unsafe { CFRetained::retain(image) })
                .ok_or_else(|| "no image produced".to_string())
        } else {
            Err(unsafe { error.as_ref() }
                .map_or_else(|| "unknown error".to_string(), |error| error.localizedDescription().to_string()))
        };
        let _ = sender.send(result);
    });
    let requested = unsafe { CMTime::with_seconds((duration * VIDEO_FRACTION).max(0.0), CM_TIMESCALE) };
    unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
    let result = receiver.recv().map_err(|_| io::Error::other("video thumbnail task dropped"))?;
    return result.map_err(|message| io::Error::other(format!("cannot generate video thumbnail: {message}")));
}

fn image_frame(path: &Path) -> io::Result<CFRetained<CGImage>> {
    let url = cf_file_url(path).ok_or_else(|| io::Error::other("invalid thumbnail path"))?;
    let source = unsafe { CGImageSource::with_url(&url, None) }.ok_or_else(|| io::Error::other("cannot open image"))?;
    let options = thumbnail_options(usize::from(MAX_PX));
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    return unsafe { source.thumbnail_at_index(0, Some(options)) }
        .ok_or_else(|| io::Error::other("cannot render thumbnail"));
}

fn jpeg_bytes(image: &CFRetained<CGImage>) -> io::Result<Vec<u8>> {
    let data = CFMutableData::new(None, 0).ok_or_else(|| io::Error::other("cannot allocate thumbnail data"))?;
    let kind = CFString::from_str(JPEG_TYPE);
    let destination = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }
        .ok_or_else(|| io::Error::other("cannot create image destination"))?;
    unsafe { destination.add_image(image, None) };
    if !unsafe { destination.finalize() } {
        return Err(io::Error::other("cannot finalize thumbnail"));
    }
    let length = usize::try_from(data.length()).unwrap_or(0);
    if length == 0 || length > MAX_JPEG_BYTES {
        return Err(io::Error::other("thumbnail exceeds the JPEG size limit"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), length) };
    return Ok(bytes.to_vec());
}

fn write_jpeg(image: &CFRetained<CGImage>, dest: &Path) -> io::Result<()> {
    let bytes = jpeg_bytes(image)?;
    let dir = dest.parent().unwrap_or_else(|| Path::new("."));
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(dest).map_err(|error| error.error)?;
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_is_named_by_item_id() {
        let id = Uuid::nil();
        let path = file(Path::new("/Thumbs"), id);
        assert_eq!(path, Path::new("/Thumbs/00000000-0000-0000-0000-000000000000.jpg"));
    }

    #[test]
    fn batch_cleanup_removes_only_selected_uuid_and_versioned_thumbnails() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().unwrap();
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        for visibility in [Visibility::Public, Visibility::Private] {
            let dir = paths.owned_cache_dir(DirKind::Thumbs, visibility).unwrap();
            for id in ids {
                std::fs::write(file(&dir, id), b"cache").unwrap();
                std::fs::write(dir.join(format!("{id}-{}.jpg", "a".repeat(64))), b"version").unwrap();
            }
            let other = dir.join(format!("{}-other.jpg", ids[0]));
            std::fs::write(&other, b"keep").unwrap();
            discard_owned_many(&paths, visibility, &ids[..2]).unwrap();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
            assert!(other.exists() && file(&dir, ids[2]).exists());
            std::fs::hard_link(&other, file(&dir, ids[0])).unwrap();
            assert_eq!(discard_removal_batch(&paths, visibility, &ids).unwrap(), HashSet::from([ids[0]]));
            assert!(other.exists() && !file(&dir, ids[2]).exists());
        }
    }

    fn test_library(paths: &Paths) -> (Library, Vec<u8>) {
        use serde_json::json;
        let mut library = Library::default();
        let folder = library.create_folder("Private later".into());
        let file = paths.wallpapers_dir().join(format!("{}.jpg", Uuid::nil()));
        let image = crate::media::orient::image_from_pixels(1, 1, &[10, 20, 30, 255]).expect("image");
        let bytes = jpeg_bytes(&image).expect("jpeg");
        std::fs::write(&file, &bytes).expect("wallpaper");
        let item = serde_json::from_value(json!({
            "id": Uuid::nil(), "kind": "image", "path": file, "title": "test",
            "added_at": "2024-01-01T00:00:00Z", "folder": folder
        }))
        .expect("item");
        library.items.push(item);
        (library, bytes)
    }

    fn rendered(item: &Item, bytes: Vec<u8>) -> Rendered {
        Rendered { request: RenderRequest::new(item, 0), bytes: Some(bytes), _permit: None }
    }

    #[test]
    fn lazy_thumbnail_finishing_after_public_to_private_move_never_publishes_to_public() {
        let dir = tempfile::tempdir().expect("folder");
        let paths = Paths::at(dir.path().to_path_buf());
        paths.ensure().expect("data directories");
        let (mut library, bytes) = test_library(&paths);
        let id = library.items[0].id;
        // Hold the worker's already-decoded result until after the privacy transition.
        let late = rendered(&library.items[0], bytes.clone());
        let folder = library.items[0].folder.expect("folder");
        let private = paths.dir_for(DirKind::Wallpapers, crate::paths::Visibility::Private).join(format!("{id}.jpg"));
        std::fs::rename(&library.items[0].path, &private).expect("relocate wallpaper");
        library.items[0].path = private.to_string_lossy().into_owned();
        assert!(library.set_folder_flags(folder, Some(true), Some(true)));
        let public_thumb = file(&paths.thumbs_dir(), id);
        let private_thumb = file(&paths.dir_for(DirKind::Thumbs, crate::paths::Visibility::Private), id);
        assert_eq!(late.publish(&paths, &library), Publication::Retry);
        assert!(!public_thumb.exists() && !private_thumb.exists());
        // Retrying reads the latest source and publishes only in its present privacy directory.
        let latest = rendered(&library.items[0], bytes.clone());
        assert_eq!(latest.publish(&paths, &library), Publication::Ready);
        assert!(!public_thumb.exists());
        assert_eq!(std::fs::read(&private_thumb).expect("thumbnail"), bytes);
        assert_eq!(late.publish(&paths, &library), Publication::Ready);
        assert!(!public_thumb.exists());
    }

    #[test]
    fn exhausted_thumbnail_attempt_only_restarts_for_a_new_eligible_logical_source() {
        let dir = tempfile::tempdir().expect("folder");
        let paths = Paths::at(dir.path().to_path_buf());
        paths.ensure().expect("data directories");
        let (mut library, _) = test_library(&paths);
        let item = &mut library.items[0];
        let old = RenderRequest::new(item, 2);
        assert_eq!(old.next_retry(item), None);
        // Replacing only the physical file is not grounds to reset retry count.
        let moved = dir.path().join("previous.jpg");
        std::fs::rename(&item.path, moved).expect("park original");
        std::fs::write(&item.path, b"changed").expect("replace");
        assert!(!old.matches(item));
        assert_eq!(old.next_retry(item), None);
        item.media_revision = Some(Uuid::from_u128(73));
        assert_eq!(old.next_retry(item), Some(0));
        let next = RenderRequest::new(item, 0);
        assert_eq!(next.next_retry(item), Some(1));
        item.availability = Availability::Unavailable;
        assert_eq!(old.next_retry(item), None);
    }

    #[test]
    fn lazy_thumbnail_rejects_replaced_or_removed_sources_and_never_clobbers_a_cache_hit() {
        let dir = tempfile::tempdir().expect("folder");
        let paths = Paths::at(dir.path().to_path_buf());
        paths.ensure().expect("data directories");
        let (mut library, bytes) = test_library(&paths);
        let item = &library.items[0];
        let target = file(&paths.thumbs_dir(), item.id);
        let late = rendered(item, bytes.clone());
        let old = dir.path().join("old-source.jpg");
        std::fs::rename(&item.path, old).expect("replace media");
        std::fs::write(&item.path, &bytes).expect("new media at same path");
        assert_eq!(late.publish(&paths, &library), Publication::Retry);
        assert!(!target.exists());
        let latest = rendered(&library.items[0], bytes);
        std::fs::write(&target, b"existing importer thumbnail").expect("cache hit");
        assert_eq!(latest.publish(&paths, &library), Publication::Ready);
        assert_eq!(std::fs::read(&target).expect("cache"), b"existing importer thumbnail");
        std::fs::remove_file(&target).expect("remove item thumb");
        library.items.clear();
        assert_eq!(latest.publish(&paths, &library), Publication::Discard);
        assert!(!target.exists());
    }

    #[test]
    fn managed_thumbnail_refuses_symlink_or_hardlink_replacement_without_reading_or_publishing_it() {
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let (library, bytes) = test_library(&paths);
        let item = &library.items[0];
        let source = PathBuf::from(&item.path);
        let parked = temp.path().join("preserved.jpg");
        let foreign = temp.path().join("outside.jpg");
        std::fs::write(&foreign, b"outside original").expect("foreign original");
        let queued = rendered(item, bytes.clone());
        assert!(queued.request.current_source());
        std::fs::rename(&source, &parked).expect("preserve original");
        std::os::unix::fs::symlink(&foreign, &source).expect("replace with alias");
        assert!(!queued.request.current_source());
        let alias = rendered(item, bytes.clone());
        assert!(!alias.request.current_source());
        assert_eq!(queued.publish(&paths, &library), Publication::Discard);
        assert_eq!(alias.publish(&paths, &library), Publication::Discard);
        let target = item_file(&paths.thumbs_dir(), item);
        assert!(!target.exists());
        std::fs::remove_file(&source).expect("remove only alias");
        std::fs::hard_link(&foreign, &source).expect("hardlink alias");
        let alias = rendered(item, bytes.clone());
        assert!(!alias.request.current_source());
        assert_eq!(alias.publish(&paths, &library), Publication::Discard);
        assert!(!target.exists());
        assert_eq!(std::fs::read(&foreign).unwrap(), b"outside original");
        std::fs::remove_file(&source).expect("remove only hardlink");
        std::fs::rename(&parked, &source).expect("restore managed file");
        let valid = rendered(item, bytes.clone());
        assert!(valid.request.current_source());
        assert_eq!(valid.publish(&paths, &library), Publication::Ready);
        assert_eq!(std::fs::read(source).unwrap(), bytes);
        assert_eq!(std::fs::read(foreign).unwrap(), b"outside original");
    }

    #[test]
    fn external_thumbnail_key_and_publication_follow_accepted_identity_only() {
        use crate::model::MediaStorage;
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("data directories");
        let source = temp.path().join("original.jpg");
        std::fs::write(&source, b"first").expect("external original");
        let snapshot = crate::import::capture_reference(&paths, &source).expect("reference");
        let mut item: Item = serde_json::from_value(serde_json::json!({
            "id":Uuid::new_v4(), "kind":"image", "path":snapshot.path, "title":"external",
            "added_at":"1970-01-01T00:00:00Z"
        }))
        .expect("item");
        item.storage = MediaStorage::ExternalReference { fingerprint: snapshot.fingerprint };
        item.availability = Availability::Available;
        let mut library = Library { items: vec![item], ..Library::default() };
        let original_thumb = item_file(&paths.thumbs_dir(), &library.items[0]);
        let old = rendered(&library.items[0], b"old thumbnail".to_vec());
        assert_eq!(old.publish(&paths, &library), Publication::Ready);
        let parked = temp.path().join("parked.jpg");
        std::fs::rename(&source, &parked).expect("preserve original");
        std::fs::write(&source, b"other").expect("replacement");
        assert_eq!(old.publish(&paths, &library), Publication::Retry);
        library.items[0].availability = Availability::Unavailable;
        assert_eq!(old.publish(&paths, &library), Publication::Discard);

        // Only explicit relink changes the accepted source identity.
        let replacement = crate::import::capture_reference(&paths, &source).expect("replacement reference");
        library.items[0].storage = MediaStorage::ExternalReference { fingerprint: replacement.fingerprint };
        library.items[0].availability = Availability::Available;
        let new_thumb = item_file(&paths.thumbs_dir(), &library.items[0]);
        assert_ne!(original_thumb, new_thumb);
        assert_eq!(old.publish(&paths, &library), Publication::Retry);
        assert!(!new_thumb.exists());
        let next = rendered(&library.items[0], b"new thumbnail".to_vec());
        assert_eq!(next.publish(&paths, &library), Publication::Ready);
        let sentinel = paths.thumbs_dir().join("unrelated.jpg");
        std::fs::write(&sentinel, b"keep").expect("sentinel");
        discard_owned(&paths, Visibility::Public, library.items[0].id).expect("owned cache cleanup");
        assert!(!original_thumb.exists() && !new_thumb.exists());
        assert_eq!(std::fs::read(sentinel).unwrap(), b"keep");
        assert_eq!(std::fs::read(parked).unwrap(), b"first");
        assert_eq!(std::fs::read(source).unwrap(), b"other");
    }

    #[test]
    fn swapped_thumbnail_cache_directory_never_reads_writes_or_discards_external_originals() {
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let (library, bytes) = test_library(&paths);
        let id = library.items[0].id;
        let outside = temp.path().join("external");
        std::fs::create_dir(&outside).expect("user directory");
        let sentinel = file(&outside, id);
        std::fs::write(&sentinel, b"user original").unwrap();
        let other = outside.join(format!("{id}-{}.jpg", "a".repeat(64)));
        std::fs::write(&other, b"another original").unwrap();
        let parked = temp.path().join("parked-thumbs");
        std::fs::rename(paths.thumbs_dir(), &parked).unwrap();
        let kept = file(&parked, id);
        std::fs::write(&kept, b"owned cache").unwrap();
        std::os::unix::fs::symlink(&outside, paths.thumbs_dir()).unwrap();
        assert_eq!(rendered(&library.items[0], bytes).publish(&paths, &library), Publication::Discard);
        assert!(discard_owned(&paths, Visibility::Public, id).is_err());
        assert_eq!(std::fs::read(sentinel).unwrap(), b"user original");
        assert_eq!(std::fs::read(other).unwrap(), b"another original");
        assert_eq!(std::fs::read(kept).unwrap(), b"owned cache");
    }

    #[test]
    fn concurrency_matches_the_spec() {
        assert_eq!(crate::media::MEDIA_CONCURRENCY, 3);
        assert_eq!(MAX_PX, 480);
    }
}

#[cfg(test)]
#[path = "thumb_queue_stress.rs"]
mod thumb_queue_stress;

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn diagnostic_profile_requires_owner_only_temporary_data_and_socket() {
        use std::os::unix::{
            fs::{DirBuilderExt, PermissionsExt},
            net::UnixListener,
        };
        let fixture = tempfile::Builder::new()
            .prefix("livewall-e2e-artwork-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let data = root.join("data");
        std::fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
        let socket = root.join("ipc.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(isolated_counter_profile(&data, &data, &socket));
        assert!(!isolated_counter_profile(&data, &root, &socket));
        assert!(!isolated_counter_profile(&data, &data, &root.join("other.sock")));
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!isolated_counter_profile(&data, &data, &socket));
    }

    #[test]
    fn lazy_admission_reserves_essential_slots_and_old_token_cannot_consume_reopened_id() {
        let ids: Vec<_> = (1..=16).map(Uuid::from_u128).collect();
        let mut queue = Queue::default();
        queue.demand(&ids);
        let tokens: Vec<_> = ids[..LAZY_PENDING].iter().map(|id| queue.admit(*id, false).unwrap()).collect();
        assert_eq!(queue.admit(ids[LAZY_PENDING], false).unwrap_err(), Admission::Deferred);
        let _menu = queue.admit(ids[LAZY_PENDING], true).unwrap();
        let _conversion = queue.admit(ids[LAZY_PENDING + 1], true).unwrap();
        assert_eq!(queue.len(), MAX_PENDING);
        assert_eq!(queue.admit(ids[LAZY_PENDING + 2], true).unwrap_err(), Admission::Deferred);
        queue.demand(&[]);
        assert!(tokens.iter().all(|token| token.load(Ordering::Acquire)));
        assert_eq!(queue.finish(ids[0], &tokens[0]), Some((true, false)));
        queue.demand(&[ids[0]]);
        for (id, token) in ids[1..3].iter().zip(&tokens[1..3]) {
            assert_eq!(queue.finish(*id, token), Some((true, false)));
        }
        let fresh = queue.admit(ids[0], false).unwrap();
        assert_eq!(queue.finish(ids[0], &tokens[0]), None);
        assert_eq!(queue.finish(ids[0], &fresh), Some((false, false)));
        assert_eq!(queue.peak, MAX_PENDING);
        assert_eq!(queue.cancelled, 3);
    }
}
