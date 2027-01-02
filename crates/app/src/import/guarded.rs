//! Ordinary user-selected imports are staged away from the library until their
//! source identity and immutable destination have both been revalidated.
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use proto::{ErrorCode, Response};

use super::{Report, Transfer, probe, thumb};
use crate::model::ItemKind;
use crate::paths::Paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    Protected,
    Changed,
    /// A file on a network drive, which an item cannot refer to.
    Remote,
    /// The library is on a disk that is not connected.
    Away,
    Staging,
}

impl ImportError {
    pub(super) fn refusal(self, input: &str) -> super::PathResult {
        let proto::ResponseBody::Err(error) = self.response().body else { unreachable!() };
        super::PathResult {
            path: input.into(),
            status: super::PathStatus::Rejected,
            id: None,
            title: None,
            thumbnail: None,
            verdict: None,
            reason: Some(error.message),
        }
    }

    pub fn response(self) -> Response {
        return match self {
            Self::Protected => Response::err(ErrorCode::Locked, "This file is already in the library of LiveWall."),
            Self::Changed => Response::err(ErrorCode::Invalid, "The file changed while it was being added. Try again."),
            Self::Remote => Response::err(
                ErrorCode::Invalid,
                "Files on network drives can’t be linked. Turn on “Copy Added Files into Library”.",
            ),
            Self::Away => Response::err(ErrorCode::Internal, "The folder with the wallpapers is not available."),
            Self::Staging => Response::err(ErrorCode::Internal, "Cannot save imported wallpaper files."),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    mode: u32,
}

impl Identity {
    fn of(metadata: &fs::Metadata) -> Self {
        return Self { device: metadata.dev(), inode: metadata.ino(), mode: metadata.mode() };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Root {
    original: PathBuf,
    canonical: PathBuf,
    identity: Option<Identity>,
}

impl Root {
    fn capture(original: PathBuf) -> Result<Self, ImportError> {
        let original = std::path::absolute(original).map_err(|_| ImportError::Changed)?;
        let canonical = resolved_candidate(&original);
        let identity = match fs::metadata(&canonical) {
            Ok(metadata) if metadata.is_dir() => Some(Identity::of(&metadata)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            _ => return Err(ImportError::Changed),
        };
        return Ok(Self { original, canonical, identity });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    original: PathBuf,
    canonical: PathBuf,
    fingerprint: Option<(Identity, u64, i64, i64)>,
}

// A missing file beneath a managed directory (including an alias of that
// directory) is protected too. Resolve the longest existing ancestor without
// requiring the requested filename itself to exist.
fn resolved_candidate(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(canonical) = ancestor.canonicalize()
            && let Ok(tail) = path.strip_prefix(ancestor)
        {
            return if tail.as_os_str().is_empty() { canonical } else { canonical.join(tail) };
        }
    }
    return path.to_path_buf();
}

fn overlaps(path: &Path, root: &Path) -> bool {
    return path.starts_with(root) || root.starts_with(path);
}

// Only multiply-linked regular files need an inode lookup. Inspect direct
// app-managed media/cache entries, not arbitrary external or recursive trees.
// This also catches a Finder-created hardlink to a current private wallpaper.
fn is_managed_hardlink(metadata: &fs::Metadata, roots: &[Root]) -> Result<bool, ImportError> {
    if !metadata.is_file() || metadata.nlink() <= 1 {
        return Ok(false);
    }
    for root in roots {
        if root.identity.is_none() {
            continue;
        }
        for entry in fs::read_dir(&root.canonical).map_err(|_| ImportError::Changed)? {
            let entry = entry.map_err(|_| ImportError::Changed)?;
            if entry.file_type().map_err(|_| ImportError::Changed)?.is_file() {
                let other = entry.metadata().map_err(|_| ImportError::Changed)?;
                if metadata.dev() == other.dev() && metadata.ino() == other.ino() {
                    return Ok(true);
                }
            }
        }
    }
    return Ok(false);
}

impl Source {
    fn capture(input: &Path, roots: &[Root]) -> Result<Self, ImportError> {
        #[cfg(feature = "staging-support")]
        if crate::staging_active() && !crate::app::staging_guard::source_allowed(input) {
            return Err(ImportError::Protected);
        }
        let original = std::path::absolute(input).map_err(|_| ImportError::Changed)?;
        let canonical = resolved_candidate(&original);
        if crate::storage::marked_ancestor(&canonical)
            || roots.iter().any(|root| overlaps(&original, &root.original) || overlaps(&canonical, &root.canonical))
        {
            return Err(ImportError::Protected);
        }
        let metadata = fs::metadata(&canonical).ok();
        if let Some(metadata) = &metadata
            && is_managed_hardlink(metadata, roots)?
        {
            return Err(ImportError::Protected);
        }
        let fingerprint =
            metadata.map(|metadata| (Identity::of(&metadata), metadata.len(), metadata.mtime(), metadata.mtime_nsec()));
        return Ok(Self { original, canonical, fingerprint });
    }
}

pub(super) struct Guard {
    roots: Vec<Root>,
    sources: Vec<Source>,
    media_root: Option<crate::model::MediaRoot>,
}

impl Guard {
    pub(super) fn capture(paths: &Paths, inputs: &[String]) -> Result<Self, ImportError> {
        if let Some(root) = paths.media_root() {
            crate::storage::validate_root(root).map_err(|_| ImportError::Away)?;
        }
        let roots = paths.protected_roots().into_iter().map(Root::capture).collect::<Result<Vec<_>, _>>()?;
        let sources =
            inputs.iter().map(|path| Source::capture(Path::new(path), &roots)).collect::<Result<Vec<_>, _>>()?;
        return Ok(Self { roots, sources, media_root: paths.media_root().cloned() });
    }

    fn validate_roots(&self) -> Result<(), ImportError> {
        if let Some(root) = &self.media_root {
            crate::storage::validate_root(root).map_err(|_| ImportError::Away)?;
        }
        for root in &self.roots {
            if Root::capture(root.original.clone())? != *root {
                return Err(ImportError::Changed);
            }
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), ImportError> {
        self.validate_roots()?;
        for source in &self.sources {
            source.verify(&self.roots)?;
        }
        Ok(())
    }
}

impl Source {
    fn verify(&self, roots: &[Root]) -> Result<(), ImportError> {
        if Self::capture(&self.original, roots)? == *self { Ok(()) } else { Err(ImportError::Changed) }
    }
}

/// Root changes invalidate the whole transaction. A refused or changed selected source invalidates only its own rows.
pub(super) struct BatchGuard {
    root: Guard,
    entries: Vec<(String, Result<Source, ImportError>)>,
}

impl BatchGuard {
    pub(super) fn capture(paths: &Paths, inputs: &[String]) -> Result<Self, ImportError> {
        let root = Guard::capture(paths, &[])?;
        root.validate_roots()?;
        let mut entries = Vec::with_capacity(inputs.len());
        for input in inputs {
            let source = Source::capture(Path::new(input), &root.roots).and_then(|source| {
                source.verify(&root.roots)?;
                Ok(source)
            });
            if inputs.len() == 1
                && let Err(error) = source
            {
                return Err(error);
            }
            entries.push((input.clone(), source));
        }
        Ok(Self { root, entries })
    }

    pub(super) fn single(&self) -> bool {
        self.entries.len() == 1
    }

    pub(super) fn inputs(&self) -> impl Iterator<Item = (&str, Result<(), ImportError>)> {
        self.entries.iter().map(|(name, source)| (name.as_str(), source.as_ref().map(|_| ()).map_err(|error| *error)))
    }

    pub(super) fn verify_report(&self, report: &mut Report) -> Result<(), ImportError> {
        self.root.validate_roots()?;
        let mut rejected = BTreeMap::new();
        for (name, source) in &self.entries {
            if let Ok(source) = source
                && let Err(error) = source.verify(&self.root.roots)
            {
                if self.entries.len() == 1 {
                    return Err(error);
                }
                rejected.insert(name.clone(), error);
            }
        }
        reject_results(report, &rejected);
        Ok(())
    }
}

pub(super) fn reject_results(report: &mut Report, rejected: &BTreeMap<String, ImportError>) {
    if rejected.is_empty() {
        return;
    }
    report.imported.retain(|entry| !rejected.contains_key(&entry.result.path));
    for entry in &mut report.results {
        if let Some(error) = rejected.get(&entry.path) {
            if entry.status == super::PathStatus::Imported {
                report.skipped += 1;
            }
            *entry = error.refusal(&entry.path);
        }
    }
}

#[cfg(feature = "staging-support")]
type StagingInputs = (Vec<String>, Vec<(String, String)>);

pub struct StagedUserImport {
    media_directory: tempfile::TempDir,
    thumb_directory: tempfile::TempDir,
    guard: BatchGuard,
    report: Report,
}

impl StagedUserImport {
    fn begin(paths: &Paths, inputs: &[String]) -> Result<Self, ImportError> {
        let guard = BatchGuard::capture(paths, inputs)?;
        let media_directory = tempfile::Builder::new()
            .prefix("user-import-media-")
            .tempdir_in(paths.media_incoming_dir())
            .map_err(|_| ImportError::Staging)?;
        let thumb_directory = tempfile::Builder::new()
            .prefix("user-import-thumbs-")
            .tempdir_in(paths.private_incoming_dir())
            .map_err(|_| ImportError::Staging)?;
        return Ok(Self { media_directory, thumb_directory, guard, report: Report::default() });
    }

    pub async fn stage(paths: Paths, inputs: Vec<String>, policy: probe::Policy) -> Result<Self, ImportError> {
        // Network volumes and directories may delay metadata reads. Capture the
        // protected roots before any importer can open or copy the input.
        let (mut staged, inputs, originals) = tokio::task::spawn_blocking(move || {
            let staged = Self::begin(&paths, &inputs)?;
            #[cfg(feature = "staging-support")]
            let mut staged = staged;
            let inputs: Vec<String> =
                staged.guard.inputs().filter(|(_, access)| access.is_ok()).map(|(input, _)| input.to_owned()).collect();
            #[cfg(feature = "staging-support")]
            let (inputs, originals) =
                if crate::staging_active() { staged.snapshot_staging_inputs(inputs)? } else { (inputs, Vec::new()) };
            #[cfg(not(feature = "staging-support"))]
            let originals: Vec<(String, String)> = Vec::new();
            return Ok::<_, ImportError>((staged, inputs, originals));
        })
        .await
        .map_err(|_| ImportError::Staging)??;
        staged.report = super::run(&inputs, &staged.media(), &staged.thumbs(), policy, Transfer::Copy).await;
        // Report the selected source, not a disposable internal copy path.
        for result in
            staged.report.results.iter_mut().chain(staged.report.imported.iter_mut().map(|entry| &mut entry.result))
        {
            if let Some((_, original)) = originals.iter().find(|(snapshot, _)| snapshot == &result.path) {
                result.path.clone_from(original);
            }
        }
        if staged.guard.inputs().any(|(_, access)| access.is_err()) {
            let mut rows = std::mem::take(&mut staged.report.results).into_iter();
            for (input, access) in staged.guard.inputs() {
                let row = match access {
                    Ok(()) => rows.next().ok_or(ImportError::Staging)?,
                    Err(error) => {
                        staged.report.skipped += 1;
                        error.refusal(input)
                    }
                };
                staged.report.results.push(row);
            }
            if rows.next().is_some() {
                return Err(ImportError::Staging);
            }
        }
        return Ok(staged);
    }

    #[cfg(feature = "staging-support")]
    fn snapshot_staging_inputs(&mut self, inputs: Vec<String>) -> Result<StagingInputs, ImportError> {
        use std::os::unix::fs::DirBuilderExt;
        let root = self.media().join("staging-inputs");
        std::fs::DirBuilder::new().mode(0o700).create(&root).map_err(|_| ImportError::Staging)?;
        let mut snapshots = Vec::with_capacity(inputs.len());
        let mut originals = Vec::with_capacity(inputs.len());
        let indices: Vec<_> = self
            .guard
            .entries
            .iter()
            .enumerate()
            .filter(|(_, (_, access))| access.is_ok())
            .map(|(index, _)| index)
            .collect();
        for (index, original) in indices.into_iter().zip(inputs) {
            let dir = root.join(index.to_string());
            std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|_| ImportError::Staging)?;
            let source = Path::new(&original);
            let snapshot = source.file_name().and_then(|leaf| {
                let target = dir.join(leaf);
                crate::app::staging_guard::copy_source(source, &target).ok()?;
                target.to_str().map(str::to_owned)
            });
            let Some(name) = snapshot else {
                if self.guard.single() {
                    return Err(ImportError::Changed);
                }
                self.guard.entries[index].1 = Err(ImportError::Changed);
                continue;
            };
            originals.push((name.clone(), original));
            snapshots.push(name);
        }
        Ok((snapshots, originals))
    }

    fn media(&self) -> PathBuf {
        return self.media_directory.path().to_path_buf();
    }

    fn thumbs(&self) -> PathBuf {
        return self.thumb_directory.path().to_path_buf();
    }

    /// Re-key the newly staged copy of one external reference without ever
    /// touching that original. The app preserves its existing item metadata.
    pub(super) fn rekey_one(&mut self, id: uuid::Uuid) -> Result<(), ImportError> {
        if self.report.imported.len() != 1 || self.report.results.len() != 1 {
            return Err(ImportError::Staging);
        }
        let media = self.media();
        let thumbs = self.thumbs();
        let imported = &mut self.report.imported[0];
        let old_id = imported.item.id;
        let from = PathBuf::from(&imported.item.path);
        if from.parent() != Some(media.as_path()) {
            return Err(ImportError::Staging);
        }
        let extension = from.extension().and_then(std::ffi::OsStr::to_str).ok_or(ImportError::Staging)?;
        let to = media.join(format!("{id}.{extension}"));
        rename_exclusive(&from, &to).map_err(|_| ImportError::Staging)?;
        let before = thumb::file(&thumbs, old_id);
        let after = thumb::file(&thumbs, id);
        if before.is_file() {
            rename_exclusive(&before, &after).map_err(|_| ImportError::Staging)?;
            imported.result.thumbnail = Some(after.to_string_lossy().into_owned());
        }
        imported.item.id = id;
        imported.item.path = to.to_string_lossy().into_owned();
        imported.result.id = Some(id.to_string());
        self.report.results[0] = imported.result.clone();
        return Ok(());
    }

    pub fn is_single_kind(&self, kind: ItemKind) -> bool {
        return self.report.imported.len() == 1
            && self.report.results.len() == 1
            && self.report.imported[0].item.kind == kind;
    }

    pub fn is_single_image(&self) -> bool {
        return self.is_single_kind(ItemKind::Image);
    }

    pub fn item_ids(&self) -> impl Iterator<Item = uuid::Uuid> + '_ {
        return self.report.imported.iter().map(|entry| entry.item.id);
    }

    /// Called only on the app's main thread, after checking the destination.
    /// A rejected source or a stale destination drops the job's scratch tree;
    /// neither media nor a preview becomes publicly visible in the library.
    pub fn publish(mut self, wallpapers: &Path, thumbs: &Path) -> Result<Report, ImportError> {
        self.guard.verify_report(&mut self.report)?;
        let media = self.media();
        let previews = self.thumbs();
        return publish_report(self.report, &media, &previews, wallpapers, thumbs);
    }
}

/// Downloaded media is already in job-owned scratch; its path is not a user
/// reference. Keep new media/previews private until the main-thread job check.
pub struct StagedDownload {
    media: tempfile::TempDir,
    thumbs: tempfile::TempDir,
    report: Report,
}

impl StagedDownload {
    pub async fn stage(
        media_incoming: &Path,
        thumb_incoming: &Path,
        inputs: &[String],
        policy: probe::Policy,
    ) -> Result<Self, String> {
        let media = tempfile::Builder::new()
            .prefix("download-media-")
            .tempdir_in(media_incoming)
            .map_err(|error| error.to_string())?;
        let thumbs = tempfile::Builder::new()
            .prefix("download-thumbs-")
            .tempdir_in(thumb_incoming)
            .map_err(|error| error.to_string())?;
        let report = super::run(inputs, media.path(), thumbs.path(), policy, Transfer::Move).await;
        if report.imported.is_empty() {
            return Err(report
                .results
                .into_iter()
                .next()
                .and_then(|result| result.reason)
                .unwrap_or_else(|| super::FAILED.into()));
        }
        flush_download(media.path()).await?;
        return Ok(Self { media, thumbs, report });
    }
    pub fn item_ids(&self) -> impl Iterator<Item = uuid::Uuid> + '_ {
        return self.report.imported.iter().map(|entry| entry.item.id);
    }
    pub fn publish(self, wallpapers: &Path, thumbs: &Path) -> Result<Vec<crate::model::Item>, ImportError> {
        let report = publish_report(self.report, self.media.path(), self.thumbs.path(), wallpapers, thumbs)?;
        return Ok(report.imported.into_iter().map(|entry| entry.item).collect());
    }
}

/// Nobody else has a copy of a download, so it must be on the disk before the library names it.
pub(crate) async fn flush_download(download: &Path) -> Result<(), String> {
    let folder = download.to_owned();
    let flushed = tokio::task::spawn_blocking(move || flush(&folder)).await.map_err(|error| error.to_string())?;
    return flushed.map_err(|error| error.to_string());
}

fn flush(path: &Path) -> io::Result<()> {
    fn hand_over(path: &Path) -> io::Result<()> {
        let kind = fs::symlink_metadata(path)?.file_type();
        if kind.is_symlink() {
            return Ok(());
        }
        if kind.is_dir() {
            fs::read_dir(path)?.try_for_each(|entry| hand_over(&entry?.path()))?;
        }
        // SAFETY: the file stays open for the whole call.
        match unsafe { libc::fsync(fs::File::open(path)?.as_raw_fd()) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
    hand_over(path)?;
    // The disk empties its own cache once, not for every file of a web page.
    fs::File::open(path)?.sync_all()
}

fn publish_report(
    mut report: Report,
    media: &Path,
    previews: &Path,
    wallpapers: &Path,
    thumbs: &Path,
) -> Result<Report, ImportError> {
    let mut moves = Vec::new();
    for imported in &mut report.imported {
        let item = &mut imported.item;
        let from = PathBuf::from(&item.path);
        let id = item.id.to_string();
        if from.parent() != Some(media) || from.file_stem().and_then(std::ffi::OsStr::to_str) != Some(id.as_str()) {
            return Err(ImportError::Staging);
        }
        let kind = fs::symlink_metadata(&from).map_err(|_| ImportError::Staging)?.file_type();
        if !(kind.is_file() || (item.kind == ItemKind::Web && kind.is_dir())) {
            return Err(ImportError::Staging);
        }
        let name = from.file_name().ok_or(ImportError::Staging)?;
        let to = wallpapers.join(name);
        moves.push((from, to.clone()));
        item.path = to.to_string_lossy().into_owned();
        let preview = thumb::file(previews, item.id);
        match fs::symlink_metadata(&preview) {
            Ok(metadata) if metadata.is_file() => {
                let to = thumb::file(thumbs, item.id);
                imported.result.thumbnail = Some(to.to_string_lossy().into_owned());
                moves.push((preview, to));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => imported.result.thumbnail = None,
            _ => return Err(ImportError::Staging),
        }
    }
    // Preflight everything, then also use an atomic no-replace rename.
    // An existing destination (even a broken symlink) is never overwritten.
    for (_, to) in &moves {
        if !matches!(fs::symlink_metadata(to), Err(error) if error.kind() == io::ErrorKind::NotFound) {
            return Err(ImportError::Staging);
        }
    }
    for (index, (from, to)) in moves.iter().enumerate() {
        if rename_exclusive(from, to).is_err() {
            for (source, published) in moves[..index].iter().rev() {
                if rename_exclusive(published, source).is_err() {
                    // Never delete an unknown/replaced destination to
                    // recover a failed import. Leave it unreferenced.
                    tracing::warn!("cannot roll back staged user import file");
                }
            }
            return Err(ImportError::Staging);
        }
    }
    // Update result thumbnails without changing input order/title/status.
    let by_id: std::collections::BTreeMap<_, _> =
        report.imported.iter().map(|entry| (entry.item.id.to_string(), &entry.result.thumbnail)).collect();
    for result in &mut report.results {
        if let Some(thumbnail) = result.id.as_ref().and_then(|id| by_id.get(id)) {
            result.thumbnail = (*thumbnail).clone();
        }
    }
    return Ok(report);
}

pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: both paths are owned, NUL-terminated C strings for this call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{ImportedItem, PathResult, PathStatus};
    use crate::paths::{DirKind, Visibility};

    fn fixture() -> (tempfile::TempDir, Paths) {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("data"));
        paths.ensure().unwrap();
        return (temp, paths);
    }

    fn input(path: &Path) -> Vec<String> {
        return vec![path.to_string_lossy().into_owned()];
    }

    fn protected(paths: &Paths, path: &Path) {
        assert!(matches!(StagedUserImport::begin(paths, &input(path)), Err(ImportError::Protected)));
        assert!(fs::read_dir(paths.private_incoming_dir()).unwrap().next().is_none());
    }

    #[test]
    fn protected_source_tree_and_aliases_never_start_staging() {
        let (temp, paths) = fixture();
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private);
        let secret = private.join("secret.png");
        let public = paths.wallpapers_dir().join("existing.png");
        fs::write(&secret, b"private fixture").unwrap();
        fs::write(&public, b"public fixture").unwrap();
        let alias = temp.path().join("alias.png");
        std::os::unix::fs::symlink(&secret, &alias).unwrap();
        let hard = temp.path().join("hardlink.png");
        fs::hard_link(&secret, &hard).unwrap();
        let directory_alias = temp.path().join("storage");
        std::os::unix::fs::symlink(&private, &directory_alias).unwrap();
        for path in [&secret, &public, &alias, &hard, &directory_alias, &directory_alias.join("missing.png"), &private]
        {
            protected(&paths, path);
        }
        assert_eq!(fs::read(&secret).unwrap(), b"private fixture");
        assert_eq!(fs::read(&public).unwrap(), b"public fixture");
    }

    fn staged_item(staged: &mut StagedUserImport) -> (PathBuf, uuid::Uuid) {
        let id = uuid::Uuid::new_v4();
        let source = staged.media().join(format!("{id}.png"));
        fs::write(&source, b"staged fixture").unwrap();
        let preview = thumb::file(&staged.thumbs(), id);
        fs::write(&preview, b"preview fixture").unwrap();
        let item: crate::model::Item = serde_json::from_value(serde_json::json!({
            "id": id, "kind": "image", "path": source, "title": "fixture", "added_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let result = PathResult {
            path: "original.png".into(),
            status: PathStatus::Imported,
            id: Some(id.to_string()),
            title: Some("fixture".into()),
            thumbnail: Some(preview.to_string_lossy().into_owned()),
            verdict: None,
            reason: None,
        };
        staged.report.results.push(result.clone());
        staged.report.imported.push(ImportedItem { item, result });
        return (source, id);
    }

    #[test]
    fn staged_alias_switch_is_rejected_without_public_media_or_thumbnails() {
        let (temp, paths) = fixture();
        let original = temp.path().join("original.png");
        let alias = temp.path().join("alias.png");
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join("secret.png");
        fs::write(&original, b"original bytes").unwrap();
        fs::write(&private, b"private bytes").unwrap();
        std::os::unix::fs::symlink(&original, &alias).unwrap();
        let mut staged = StagedUserImport::begin(&paths, &input(&alias)).unwrap();
        let (scratch, _) = staged_item(&mut staged);
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&private, &alias).unwrap();
        assert!(matches!(staged.publish(&paths.wallpapers_dir(), &paths.thumbs_dir()), Err(ImportError::Protected)));
        assert!(!scratch.exists());
        assert!(fs::read_dir(paths.wallpapers_dir()).unwrap().next().is_none());
        assert!(fs::read_dir(paths.thumbs_dir()).unwrap().next().is_none());
        assert_eq!(fs::read(&original).unwrap(), b"original bytes");
        assert_eq!(fs::read(&private).unwrap(), b"private bytes");
    }

    #[test]
    fn staged_external_identity_change_and_collision_never_overwrite_existing_files() {
        let (temp, paths) = fixture();
        let original = temp.path().join("original.png");
        fs::write(&original, b"first").unwrap();
        let untouched = paths.dir_for(DirKind::Thumbs, Visibility::Private).join("unrelated.png");
        fs::write(&untouched, b"unrelated").unwrap();
        let mut changed = StagedUserImport::begin(&paths, &input(&original)).unwrap();
        let (scratch, _) = staged_item(&mut changed);
        fs::write(&original, b"changed length").unwrap();
        assert!(matches!(changed.publish(&paths.wallpapers_dir(), &paths.thumbs_dir()), Err(ImportError::Changed)));
        assert!(!scratch.exists());
        let mut collision = StagedUserImport::begin(&paths, &input(&original)).unwrap();
        let (scratch, id) = staged_item(&mut collision);
        let target = paths.wallpapers_dir().join(format!("{id}.png"));
        fs::write(&target, b"existing target").unwrap();
        assert!(matches!(collision.publish(&paths.wallpapers_dir(), &paths.thumbs_dir()), Err(ImportError::Staging)));
        assert!(!scratch.exists());
        assert_eq!(fs::read(&target).unwrap(), b"existing target");
        assert_eq!(fs::read(&untouched).unwrap(), b"unrelated");
        assert_eq!(fs::read(&original).unwrap(), b"changed length");
    }

    #[test]
    fn a_download_is_flushed_with_everything_in_its_folder() {
        let temp = tempfile::tempdir().unwrap();
        let page = temp.path().join("page.web/pictures");
        fs::create_dir_all(&page).unwrap();
        fs::write(page.join("one.png"), b"picture").unwrap();
        fs::write(temp.path().join("film.mp4"), b"film").unwrap();
        std::os::unix::fs::symlink("/nowhere/at/all", page.join("link")).unwrap();
        flush(temp.path()).unwrap();
        assert!(flush(&temp.path().join("gone.mp4")).is_err());
        assert_eq!(fs::read(page.join("one.png")).unwrap(), b"picture");
    }

    #[test]
    fn protected_and_changed_inputs_are_rejected_individually() {
        let (temp, paths) = fixture();
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join("private.png");
        let good = temp.path().join("good.png");
        let changed = temp.path().join("changed.png");
        for path in [&good, &changed, &private] {
            fs::write(path, b"before").unwrap();
        }
        let names = [&private, &good, &changed].map(|p| p.to_string_lossy().into_owned());
        let mut staged = StagedUserImport::begin(&paths, &names).unwrap();
        assert_eq!(
            staged.guard.inputs().map(|(_, access)| access).collect::<Vec<_>>(),
            [Err(ImportError::Protected), Ok(()), Ok(())]
        );
        let mut expected = Vec::new();
        for name in &names[1..] {
            let (_, id) = staged_item(&mut staged);
            expected.push(id);
            staged.report.results.last_mut().unwrap().path.clone_from(name);
            staged.report.imported.last_mut().unwrap().result.path.clone_from(name);
        }
        fs::write(changed, b"after: different length").unwrap();
        let report = staged.publish(&paths.wallpapers_dir(), &paths.thumbs_dir()).unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].item.id, expected[0]);
        assert_eq!(report.results[1].reason.as_deref(), Some("The file changed while it was being added. Try again."));
        assert!(!paths.wallpapers_dir().join(format!("{}.png", expected[1])).exists());
        assert_eq!(fs::read(private).unwrap(), b"before");
    }

    #[test]
    fn independent_external_hardlink_and_duplicate_sources_publish_only_new_copy() {
        let (temp, paths) = fixture();
        let original = temp.path().join("original.png");
        let other = temp.path().join("external-hardlink.png");
        fs::write(&original, b"external bytes").unwrap();
        fs::hard_link(&original, &other).unwrap();
        let mut staged =
            StagedUserImport::begin(&paths, &[input(&original)[0].clone(), input(&other)[0].clone()]).unwrap();
        let (scratch, id) = staged_item(&mut staged);
        assert!(scratch.starts_with(paths.private_incoming_dir()));
        assert!(fs::read_dir(paths.wallpapers_dir()).unwrap().next().is_none());
        assert!(fs::read_dir(paths.thumbs_dir()).unwrap().next().is_none());
        let media = paths.dir_for(DirKind::Wallpapers, Visibility::Private);
        let thumbs = paths.dir_for(DirKind::Thumbs, Visibility::Private);
        let report = staged.publish(&media, &thumbs).unwrap();
        assert!(!scratch.exists());
        assert_eq!(fs::read(&report.imported[0].item.path).unwrap(), b"staged fixture");
        assert_eq!(report.results[0].thumbnail, Some(thumb::file(&thumbs, id).to_string_lossy().into_owned()));
        assert_eq!(fs::read(&original).unwrap(), b"external bytes");
        assert_eq!(fs::read(&other).unwrap(), b"external bytes");
        assert!(fs::read_dir(paths.wallpapers_dir()).unwrap().next().is_none());
        assert!(fs::read_dir(paths.thumbs_dir()).unwrap().next().is_none());
    }
}
