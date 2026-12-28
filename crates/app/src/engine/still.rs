use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2_av_foundation::{AVAssetImageGenerator, AVURLAsset};
use objc2_core_foundation::{CFDictionary, CFMutableData, CFRetained, CFString};
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::NSError;
use objc2_image_io::{CGImageDestination, CGImageSource};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::app::{Event, post};
use crate::cf::{cf_file_url, file_url};
use crate::engine::scene::{self, Setup};
use crate::engine::source::Source;
use crate::media::av::{CM_TIMESCALE, thumbnail_options};
use crate::media::orient;
use crate::model::{Item, ItemId, ItemKind};
use crate::paths::{DirKind, Paths, Visibility};

const PNG_TYPE: &str = "public.png";
const SETTLE: Duration = Duration::from_millis(1500);
const STACK: usize = 8 << 20;

const MAX_PENDING_SCENES: usize = 64;

// Different desktops can need different items, and an explicit lock-screen
// still can use a different instant even for the same item. Changing the
// time or properties of a logical target replaces its queued job, not its slot.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SceneSlot {
    Lock,
    Desktop(ItemId),
}

struct Delayed<T> {
    due: Instant,
    value: T,
}

struct SceneQueue<T> {
    pending: BTreeMap<SceneSlot, Delayed<T>>,
}

impl<T> SceneQueue<T> {
    const fn new() -> Self {
        return Self { pending: BTreeMap::new() };
    }

    fn push(&mut self, slot: SceneSlot, due: Instant, value: T) -> Vec<T> {
        let mut discarded = Vec::new();
        if let Some(old) = self.pending.insert(slot, Delayed { due, value }) {
            discarded.push(old.value);
        }
        if self.pending.len() > MAX_PENDING_SCENES {
            // Preserve the single explicit lock-screen request even if many
            // spaces are changed at once. Drop the oldest queued desktop job.
            let oldest = self
                .pending
                .iter()
                .filter(|(slot, _)| **slot != SceneSlot::Lock)
                .min_by_key(|(_, entry)| entry.due)
                .map(|(slot, _)| *slot);
            if let Some(old) = oldest.and_then(|slot| self.pending.remove(&slot)) {
                discarded.push(old.value);
            }
        }
        return discarded;
    }

    fn next_due(&self) -> Option<Instant> {
        return self.pending.values().map(|entry| entry.due).min();
    }

    fn take_due(&mut self, now: Instant) -> Option<T> {
        let slot = self
            .pending
            .iter()
            .filter(|(_, entry)| entry.due <= now)
            .min_by_key(|(_, entry)| entry.due)
            .map(|(slot, _)| *slot)?;
        return self.pending.remove(&slot).map(|entry| entry.value);
    }

    fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) -> Vec<T> {
        let obsolete: Vec<_> =
            self.pending.iter().filter(|(_, entry)| !keep(&entry.value)).map(|(slot, _)| *slot).collect();
        return obsolete.into_iter().filter_map(|slot| self.pending.remove(&slot).map(|entry| entry.value)).collect();
    }
}

struct SceneJob {
    item: ItemId,
    setup: Setup,
    time: f64,
    longest: u32,
    dest: Destination,
}

/// A visible preview has one latest queued request. It shares the persistent
/// scene renderer worker, so resizing/seeking cannot start parallel renderers.
struct PreviewQueue<T> {
    pending: Option<(ItemId, T)>,
    active: Option<(ItemId, bool)>, // token, canceled
}

impl<T> PreviewQueue<T> {
    const fn new() -> Self {
        Self { pending: None, active: None }
    }

    fn replace(&mut self, token: ItemId, value: T) -> Option<T> {
        if let Some((_, canceled)) = self.active.as_mut() {
            *canceled = true;
        }
        self.pending.replace((token, value)).map(|(_, old)| old)
    }

    fn take(&mut self) -> Option<(ItemId, T)> {
        if self.active.is_some() {
            return None;
        }
        let (token, value) = self.pending.take()?;
        self.active = Some((token, false));
        Some((token, value))
    }

    fn cancel(&mut self, token: ItemId) -> Option<T> {
        if let Some((current, canceled)) = self.active.as_mut()
            && *current == token
        {
            *canceled = true;
        }
        if self.pending.as_ref().is_some_and(|(current, _)| *current == token) {
            return self.pending.take().map(|(_, value)| value);
        }
        None
    }

    fn settle(&mut self, token: ItemId) -> bool {
        if self.active.is_none_or(|(current, _)| current != token) {
            return false;
        }
        self.active.take().is_some_and(|(_, canceled)| !canceled)
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.active.is_some()
    }
}

struct ScenePreview {
    setup: Setup,
    source: Source,
    seconds: f32,
    longest: u32,
    done: Box<dyn FnOnce(Option<Frame>) + Send>,
}

enum SceneTask {
    Still(SceneJob),
    Preview(ItemId, ScenePreview),
}

struct SceneWork {
    queue: SceneQueue<SceneJob>,
    preview: PreviewQueue<ScenePreview>,
    active: bool,
}

static SCENES: Mutex<SceneWork> =
    Mutex::new(SceneWork { queue: SceneQueue::new(), preview: PreviewQueue::new(), active: false });
static SCENE_CHANGED: Condvar = Condvar::new();

const STILL_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "heic", "tif", "tiff"];

pub fn accepts(path: &str) -> bool {
    let Some(extension) = Path::new(path).extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    return STILL_EXTENSIONS.contains(&extension.as_str());
}

pub fn cache_key(path: &str, mtime: i64, still_time: f64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.as_bytes());
    hasher.update([0]);
    hasher.update(mtime.to_le_bytes());
    hasher.update([0]);
    hasher.update(still_time.to_bits().to_le_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    return out;
}

pub fn item_key(item: &Item, mtime: i64, still_time: f64) -> String {
    if let Some(fingerprint) = item.source_fingerprint() {
        let version = serde_json::to_string(fingerprint).unwrap_or_default();
        // Full external identity and nanosecond mtime, plus item identity. An
        // old applied still may remain as a rollback image, but cannot be
        // mistaken for a newly revalidated or relinked reference.
        return cache_key(
            &format!("reference:{}\n{}\n{version}", item.id, item.path),
            fingerprint.modified.seconds,
            still_time,
        );
    }
    if item.kind == ItemKind::Gif && still_time > 0.0 {
        // Earlier releases rendered the first GIF frame for every time.
        // Never reuse such a cached picture as an actual timed snapshot.
        return cache_key(&format!("gif-timed-v2\n{}", item.path), mtime, still_time);
    }
    if item.properties.is_empty() {
        return cache_key(&item.path, mtime, still_time);
    }
    let changed = serde_json::to_string(&item.properties).unwrap_or_default();
    return cache_key(&format!("{}\n{changed}", item.path), mtime, still_time);
}

/// Address a persistent still by the exact authorized source, including
/// managed inode, size and nanosecond mtime. The previous seconds-only key
/// remains available for safe cleanup of legacy cache entries.
pub fn item_cache_key(paths: &Paths, item: &Item, visibility: Visibility, time: f64) -> Option<String> {
    let source = Source::capture(paths, item, visibility)?;
    Some(stamped_item_key(item, &source, time))
}

pub(super) fn stamped_item_key(item: &Item, source: &Source, time: f64) -> String {
    if source.external {
        return item_key(item, source.fingerprint.modified.seconds, time);
    }
    let stamp = serde_json::to_string(&source.fingerprint).unwrap_or_default();
    let properties = serde_json::to_string(&item.properties).unwrap_or_default();
    cache_key(
        &format!("managed-v2:{}\n{}\n{stamp}\n{properties}", item.id, item.path),
        source.fingerprint.modified.seconds,
        time,
    )
}

pub(crate) const PAGE_COVER_TIME: f64 = -1.0;

/// The old owned source still exists at this point. Capture exact current
/// and legacy still names *before* moving it across privacy boundaries.
pub(crate) fn relocation_cache_keys(
    paths: &Paths,
    item: &Item,
    visibility: Visibility,
    lock_time: Option<f32>,
) -> io::Result<Vec<String>> {
    let source =
        Source::owned(paths, item, visibility).ok_or_else(|| io::Error::other("invalid owned media source"))?;
    let mut times = vec![f64::from(item.still_time)];
    times.extend(lock_time.map(f64::from));
    if item.kind == ItemKind::Web {
        times.extend([0.0, PAGE_COVER_TIME]);
    }
    let mut keys = std::collections::BTreeSet::new();
    for time in times {
        keys.insert(item_key(item, source.fingerprint.modified.seconds.max(0), time));
        keys.insert(stamped_item_key(item, &source, time));
    }
    Ok(keys.into_iter().collect())
}

pub fn cache_file(stills_dir: &Path, key: &str) -> PathBuf {
    return stills_dir.join(format!("{key}.png"));
}

#[cfg(test)] // Legacy cache-key fixture; production uses the validated source stamp.
pub fn mtime_secs(path: &str) -> i64 {
    return std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| i64::try_from(duration.as_secs()).unwrap_or(0));
}

// A worker may finish after the item moves into a private folder. Encode into
// a unique 0600 file under hidden private storage, and publish only on the
// main thread after the current library and cache key are checked again.
pub(super) struct Destination {
    path: PathBuf,
    staging: PathBuf,
    paths: Paths,
    source: Source,
}

impl Destination {
    pub fn new(path: PathBuf, staging: PathBuf, paths: Paths, source: Source) -> Self {
        Self { path, staging, paths, source }
    }

    fn staging_valid(&self) -> bool {
        self.paths.owned_cache_dir(DirKind::Stills, Visibility::Private).ok().as_ref() == Some(&self.staging)
    }
}

pub(super) fn generate(item: &Item, still_time: f64, longest: u32, dest: Destination) {
    if !dest.source.current() {
        failed(&dest.path);
        return;
    }
    match item.kind {
        ItemKind::Video => generate_video(item.id, still_time, dest),
        ItemKind::Gif | ItemKind::Image => {
            spawn_frame(item.id, item.kind, still_time, longest, dest);
        }
        ItemKind::Scene | ItemKind::Web => failed(&dest.path),
    }
}

pub struct Frame(CFRetained<CGImage>);

// Images never change once they are made, so any thread may read them.
unsafe impl Send for Frame {}

impl Frame {
    pub fn into_image(self) -> CFRetained<CGImage> {
        return self.0;
    }
}

pub(super) fn save(item: ItemId, picture: CFRetained<CGImage>, dest: Destination) {
    let carried = Frame(picture);
    tokio::task::spawn_blocking(move || {
        let picture = carried.into_image();
        finish(item, &picture, &dest);
    });
}

pub(super) fn generate_cover(item: ItemId, longest: u32, dest: Destination) {
    tokio::task::spawn_blocking(move || {
        if !dest.source.current() {
            failed(&dest.path);
            return;
        }
        match scene::cover(&dest.source.path, usize::try_from(longest).unwrap_or(0)) {
            Some(image) => finish(item, &image, &dest),
            None => failed(&dest.path),
        }
    });
}

fn generate_video(item: ItemId, still_time: f64, dest: Destination) {
    // Desktop/lock-screen stills retain the existing lossless PNG cache.
    let Some(path) = dest.source.path_str().map(str::to_owned) else {
        failed(&dest.path);
        return;
    };
    let _generator = video_frame(&path, still_time, move |image| {
        if let Some(image) = image {
            finish(item, &image, &dest);
        } else {
            tracing::warn!(item = %item, "still generation failed");
            failed(&dest.path);
        }
    });
}

/// The paused in-app wallpaper needs one oriented picture, not a PNG encode
/// followed by another full-size decode. No temporary file or desktop still key.
pub(super) fn freeze_video(
    item: ItemId,
    generation: ItemId,
    source: Source,
    time: f64,
) -> Option<Retained<AVAssetImageGenerator>> {
    if !source.current() {
        return None;
    }
    let path = source.path_str()?.to_owned();
    Some(video_frame(&path, time, move |image| {
        post(Event::VideoFreezeReady { item, generation, frame: image.filter(|_| source.current()).map(Frame) });
    }))
}

fn video_frame(
    path: &str,
    time: f64,
    done: impl Fn(Option<CFRetained<CGImage>>) + Send + 'static,
) -> Retained<AVAssetImageGenerator> {
    return autoreleasepool(|_| {
        let url = file_url(path);
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset) };
        unsafe {
            generator.setAppliesPreferredTrackTransform(true);
            generator.setRequestedTimeToleranceBefore(kCMTimeZero);
            generator.setRequestedTimeToleranceAfter(kCMTimeZero);
        }
        let block = block2::RcBlock::new(move |image: *mut CGImage, _time: CMTime, error: *mut NSError| {
            autoreleasepool(|_| {
                let image =
                    NonNull::new(image).filter(|_| error.is_null()).map(|image| unsafe { CFRetained::retain(image) });
                done(image);
            });
        });
        let requested = unsafe { CMTime::with_seconds(time.max(0.0), CM_TIMESCALE) };
        unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
        return generator;
    });
}

fn spawn_frame(item: ItemId, kind: ItemKind, time: f64, longest: u32, dest: Destination) {
    tokio::task::spawn_blocking(move || {
        if !dest.source.current() {
            failed(&dest.path);
            return;
        }
        let Some(url) = cf_file_url(&dest.source.path) else {
            failed(&dest.path);
            return;
        };
        let Some(source) = (unsafe { CGImageSource::with_url(&url, None) }) else {
            failed(&dest.path);
            return;
        };
        let index = if kind == ItemKind::Gif {
            let Some(index) = super::gif::frame_at_time(&source, time) else {
                failed(&dest.path);
                return;
            };
            index
        } else {
            0
        };
        // For an external reference, produce an owned display-sized,
        // orientation-aware image instead of handing macOS the original path.
        let image = if dest.source.external {
            let max_px = usize::try_from(longest).unwrap_or(4096).clamp(1, 8192);
            let options = thumbnail_options(max_px);
            let options_ref: &CFDictionary = unsafe { (*options).cast_unchecked() };
            unsafe { source.thumbnail_at_index(index, Some(options_ref)) }
        } else {
            unsafe { source.image_at_index(index, None) }
        };
        let Some(image) = image else {
            failed(&dest.path);
            return;
        };
        finish(item, &image, &dest);
    });
}

/// One worker and at most one queued still per logical target. Return the
/// displaced cache paths so the main-thread pending set is settled immediately.
pub(super) fn generate_scene(
    item: ItemId,
    slot: SceneSlot,
    setup: Setup,
    time: f64,
    longest: u32,
    dest: Destination,
) -> Vec<PathBuf> {
    let (start, mut discarded) = {
        let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let job = SceneJob { item, setup, time, longest, dest };
        let discarded = work.queue.push(slot, Instant::now() + SETTLE, job);
        let start = !std::mem::replace(&mut work.active, true);
        (start, discarded)
    };
    SCENE_CHANGED.notify_one();
    if start && !start_scene_worker() {
        let (queued, preview) = abandon_worker();
        discarded.extend(queued);
        complete_preview(preview, None);
    }
    return discarded.into_iter().map(|job| job.dest.path).collect();
}

fn start_scene_worker() -> bool {
    std::thread::Builder::new().name("scene still".to_string()).stack_size(STACK).spawn(scene_worker).is_ok()
}

fn abandon_worker() -> (Vec<SceneJob>, Option<ScenePreview>) {
    let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    work.active = false;
    (work.queue.retain(|_| false), work.preview.pending.take().map(|(_, preview)| preview))
}

fn complete_preview(preview: Option<ScenePreview>, frame: Option<Frame>) {
    let Some(preview) = preview else { return };
    // A client callback cannot strand the shared persistent queue if it panics.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (preview.done)(frame)));
}

/// Request an actual rendered scene frame using the same serialized worker as
/// persistent stills. No cover fallback pretends to show the selected time.
/// One latest queued preview; cancellation discards an already-running result.
pub(crate) fn request_scene_preview(
    token: ItemId,
    mut setup: Setup,
    source: Source,
    seconds: f32,
    longest: u32,
    done: impl FnOnce(Option<Frame>) + Send + 'static,
) -> bool {
    if !seconds.is_finite() || !(0.0..=scene::MAX_SNAPSHOT_TIME).contains(&seconds) || longest == 0 || longest > 1024 {
        return false;
    }
    if !source.current() {
        return false;
    }
    setup.path.clone_from(&source.path);
    let (start, discarded) = {
        let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let discarded =
            work.preview.replace(token, ScenePreview { setup, source, seconds, longest, done: Box::new(done) });
        let start = !std::mem::replace(&mut work.active, true);
        (start, discarded)
    };
    complete_preview(discarded, None);
    SCENE_CHANGED.notify_one();
    if start && !start_scene_worker() {
        let (queued, preview) = abandon_worker();
        for job in queued {
            failed(&job.dest.path);
        }
        complete_preview(preview, None);
        return false;
    }
    true
}

pub fn cancel_scene_preview(token: ItemId) {
    let canceled = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).preview.cancel(token);
    complete_preview(canceled, None);
    SCENE_CHANGED.notify_one();
}

pub(super) fn scene_preview_busy() -> bool {
    SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).preview.busy()
}

// A full desktop resolution pass tells us which cache keys are still needed.
// A render already running may finish safely; no obsolete queued scenes start.
pub fn retain_scene_requests(desired: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let discarded = SCENES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .queue
        .retain(|job| desired.contains(&job.dest.path));
    SCENE_CHANGED.notify_one();
    return discarded.into_iter().map(|job| job.dest.path).collect();
}

fn next_scene_job() -> Option<SceneTask> {
    let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        if let Some((token, preview)) = work.preview.take() {
            return Some(SceneTask::Preview(token, preview));
        }
        let now = Instant::now();
        if let Some(job) = work.queue.take_due(now) {
            return Some(SceneTask::Still(job));
        }
        let Some(due) = work.queue.next_due() else {
            work.active = false;
            return None;
        };
        let (next, _) = SCENE_CHANGED
            .wait_timeout(work, due.saturating_duration_since(now))
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        work = next;
    }
}

fn scene_worker() {
    while let Some(task) = next_scene_job() {
        match task {
            SceneTask::Still(job) => {
                let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !job.dest.source.current() {
                        failed(&job.dest.path);
                        return;
                    }
                    match scene_image(&job.setup, job.time, job.longest, &job.dest.source) {
                        Some(image) => finish(job.item, &image, &job.dest),
                        None => failed(&job.dest.path),
                    }
                }));
                if drawn.is_err() {
                    tracing::warn!(item = %job.item, "scene still worker caught a failure");
                    failed(&job.dest.path);
                }
            }
            SceneTask::Preview(token, preview) => {
                let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !preview.source.current() {
                        return None;
                    }
                    let actual = scene::still(&preview.setup, preview.seconds, preview.longest).ok()?;
                    if !preview.source.current() {
                        return None;
                    }
                    orient::image_from_pixels(actual.width, actual.height, &actual.pixels).map(Frame)
                }))
                .ok()
                .flatten();
                let accepted = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).preview.settle(token);
                complete_preview(Some(preview), if accepted { frame } else { None });
            }
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
fn scene_image(setup: &Setup, still_time: f64, longest: u32, source: &Source) -> Option<CFRetained<CGImage>> {
    let drawn = std::panic::catch_unwind(|| scene::still(setup, still_time as f32, longest));
    return match drawn.unwrap_or_else(|_| Err("the scene crashed".to_string())) {
        Ok(still) => orient::image_from_pixels(still.width, still.height, &still.pixels),
        Err(error) => {
            tracing::warn!(%error, "cannot draw a still of the scene, its preview is used");
            source.current().then(|| scene::cover(&setup.path, usize::try_from(longest).unwrap_or(0))).flatten()
        }
    };
}

fn finish(item: ItemId, image: &CFRetained<CGImage>, dest: &Destination) {
    if !dest.source.current() || !dest.staging_valid() {
        failed(&dest.path);
        return;
    }
    match write_png(image, &dest.staging) {
        Ok(staged) if dest.source.current() && dest.staging_valid() => {
            post(Event::StillReady { item, path: dest.path.clone(), staged });
        }
        Ok(_) => failed(&dest.path),
        Err(error) => {
            tracing::warn!(item = %item, %error, "cannot write still");
            failed(&dest.path);
        }
    }
}

fn failed(dest: &Path) {
    post(Event::StillFailed { path: dest.to_string_lossy().into_owned() });
}

fn write_png(image: &CFRetained<CGImage>, staging: &Path) -> io::Result<NamedTempFile> {
    let data = CFMutableData::new(None, 0).ok_or_else(|| io::Error::other("cannot allocate still data"))?;
    let kind = CFString::from_str(PNG_TYPE);
    let destination = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }
        .ok_or_else(|| io::Error::other("cannot create image destination"))?;
    unsafe { destination.add_image(image, None) };
    if !unsafe { destination.finalize() } {
        return Err(io::Error::other("cannot finalize still"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).unwrap_or(0)) };
    let mut file = tempfile::Builder::new().prefix(".pending-still-").tempfile_in(staging)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    return Ok(file);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_preview_queue_keeps_only_latest_and_cancels_stale_active_generation() {
        let a = ItemId::new_v4();
        let b = ItemId::new_v4();
        let c = ItemId::new_v4();
        let mut queue = PreviewQueue::new();
        assert!(!queue.busy());
        assert_eq!(queue.replace(a, "a"), None);
        assert_eq!(queue.take(), Some((a, "a")));
        assert!(queue.busy());
        assert_eq!(queue.replace(b, "b"), None);
        assert_eq!(queue.replace(c, "c"), Some("b"));
        assert!(!queue.settle(b), "stale queued generation cannot settle active");
        assert!(!queue.settle(a), "active was canceled by replacement");
        assert_eq!(queue.take(), Some((c, "c")));
        assert_eq!(queue.cancel(c), None, "running work is canceled, not dropped");
        assert!(queue.busy());
        assert!(!queue.settle(c));
        assert!(!queue.busy());
        assert_eq!(queue.replace(a, "again"), None);
        assert_eq!(queue.cancel(a), Some("again"));
        assert!(queue.take().is_none());
        assert!(!queue.busy());
    }

    #[test]
    fn scene_still_debouncing_keeps_distinct_desktop_and_lock_frames() {
        let mut queue = SceneQueue::new();
        let desktop = SceneSlot::Desktop(ItemId::from_u128(1));
        let start = Instant::now();
        let early = start + Duration::from_secs(2);
        let latest = start + Duration::from_secs(3);
        assert!(queue.push(desktop, early, 1).is_empty());
        assert_eq!(queue.push(desktop, latest, 2), [1]);
        assert!(queue.push(SceneSlot::Lock, early, 3).is_empty());
        assert_eq!(queue.take_due(start), None);
        assert_eq!(queue.take_due(early), Some(3), "an explicit lock frame has its own slot");
        assert_eq!(queue.take_due(early), None, "the desktop debounce was renewed");
        assert_eq!(queue.take_due(latest), Some(2));
        assert!(queue.pending.is_empty());
    }

    #[test]
    fn scene_still_bursts_coalesce_and_global_queue_is_bounded() {
        let mut queue = SceneQueue::new();
        let now = Instant::now();
        let desktop = SceneSlot::Desktop(ItemId::from_u128(1));
        for step in 0..10_000_usize {
            let discarded = queue.push(desktop, now, step);
            assert_eq!(discarded.len(), usize::from(step > 0));
            assert_eq!(queue.pending.len(), 1);
        }
        assert_eq!(queue.take_due(now), Some(9_999));
        assert!(queue.push(SceneSlot::Lock, now, usize::MAX).is_empty());
        for index in 0..(MAX_PENDING_SCENES * 3) {
            let slot = SceneSlot::Desktop(ItemId::from_u128(u128::try_from(index).expect("index") + 1));
            let _ = queue.push(slot, now, index);
            assert!(queue.pending.len() <= MAX_PENDING_SCENES);
        }
        assert!(queue.pending.contains_key(&SceneSlot::Lock));
        let obsolete = queue.retain(|value| *value == usize::MAX);
        assert_eq!(obsolete.len(), MAX_PENDING_SCENES - 1);
        assert_eq!(queue.take_due(now), Some(usize::MAX));
        assert!(queue.pending.is_empty());
    }

    #[test]
    fn key_is_stable_for_the_same_inputs() {
        assert_eq!(cache_key("/a.mp4", 10, 0.0), cache_key("/a.mp4", 10, 0.0));
        assert_eq!(cache_key("/a.mp4", 10, 0.0).len(), 64);
    }

    #[test]
    fn key_changes_with_every_component() {
        let base = cache_key("/a.mp4", 10, 0.0);
        assert_ne!(base, cache_key("/b.mp4", 10, 0.0));
        assert_ne!(base, cache_key("/a.mp4", 11, 0.0));
        assert_ne!(base, cache_key("/a.mp4", 10, 1.0));
    }

    #[test]
    fn key_distinguishes_close_still_times() {
        assert_ne!(cache_key("/a.mp4", 10, 1.0), cache_key("/a.mp4", 10, 1.000_000_1));
    }

    #[test]
    fn accepts_desktop_image_formats() {
        assert!(accepts("/a.png"));
        assert!(accepts("/a.JPG"));
        assert!(accepts("/a.jpeg"));
        assert!(accepts("/a.heic"));
        assert!(accepts("/a.tiff"));
        assert!(!accepts("/a.gif"));
        assert!(!accepts("/a.webp"));
        assert!(!accepts("/a.mp4"));
        assert!(!accepts("/no-extension"));
    }
}
