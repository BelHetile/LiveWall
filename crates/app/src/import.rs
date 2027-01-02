use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use proto::FillMode;
use scene::bundle::{self, Bundle};
use scene::project::Project;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::media::{limiter, probe, thumb};
use crate::model::{Availability, Item, ItemKind, MediaStorage};

mod asset;
mod guarded;
mod reference;
pub use asset::{StagedExternalAsset, validate_external_asset};
pub use guarded::{ImportError, StagedDownload, StagedUserImport};
pub(crate) use guarded::{flush_download, rename_exclusive};
#[cfg(test)]
pub use reference::capture_reference;
pub use reference::{StagedReferences, reference_matches, stage_managed_copy, validate_reference};

// Project preparation and preview extraction can each open an entire Wallpaper Engine package.
static PROJECT_IMPORT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

const GENERIC_NAMES: [&str; 3] = ["scene", "gifscene", "project"];
/// How many files of a batch are worked on together.
const TOGETHER: usize = 4;
pub const FAILED: &str = "the import was interrupted";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PathStatus {
    Imported,
    Skipped,
    Rejected,
}

#[derive(Debug, Clone, Serialize)]
pub struct PathResult {
    pub path: String,
    pub status: PathStatus,
    pub id: Option<String>,
    pub title: Option<String>,
    pub thumbnail: Option<String>,
    pub verdict: Option<probe::Verdict>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImportedItem {
    pub item: Item,
    pub result: PathResult,
}

#[derive(Debug, Default)]
pub struct Report {
    pub imported: Vec<ImportedItem>,
    pub results: Vec<PathResult>,
    pub skipped: usize,
}

struct Prepared {
    id: Uuid,
    path: PathBuf,
    title: String,
    workshop: Option<u64>,
    properties: BTreeMap<String, Value>,
    probe: probe::Probe,
    verdict: probe::Verdict,
    needs_optimize: bool,
}

pub fn kind_for(extension: &str) -> Option<ItemKind> {
    return match extension.to_ascii_lowercase().as_str() {
        "mp4" | "mov" | "m4v" | "webm" | "mkv" => Some(ItemKind::Video),
        "gif" => Some(ItemKind::Gif),
        "png" | "jpg" | "jpeg" | "heic" | "webp" | "tiff" | "tif" | "bmp" => Some(ItemKind::Image),
        bundle::PACKAGE => Some(ItemKind::Scene),
        _ => None,
    };
}

pub fn accepts(path: &Path) -> bool {
    return bundle::accepts(path) || extension_of(path).is_some_and(|extension| kind_for(&extension).is_some());
}

pub fn collect(path: &Path) -> Vec<String> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    if !path.is_dir() || accepts(path) {
        return vec![text(path)];
    }
    let Ok(root) = path.canonicalize() else { return Vec::new() };
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut found: Vec<String> = entries
        .filter(|entry| {
            entry.canonicalize().is_ok_and(|resolved| resolved != root && resolved.starts_with(&root)) && accepts(entry)
        })
        .map(|entry| text(&entry))
        .collect();
    found.sort();
    return found;
}

pub async fn run(
    inputs: &[String],
    dest_dir: &Path,
    thumbs_dir: &Path,
    policy: probe::Policy,
    transfer: Transfer,
) -> Report {
    let mut waiting = inputs.iter().cloned().enumerate();
    let mut running = tokio::task::JoinSet::new();
    let mut outcomes = BTreeMap::new();
    loop {
        while running.len() < TOGETHER
            && let Some((index, input)) = waiting.next()
        {
            let (dest_dir, thumbs_dir) = (dest_dir.to_owned(), thumbs_dir.to_owned());
            running.spawn(async move { (index, import_one(input, dest_dir, thumbs_dir, policy, transfer).await) });
        }
        let Some(done) = running.join_next().await else { break };
        outcomes.extend(done);
    }
    let mut report = Report::default();
    for (index, input) in inputs.iter().enumerate() {
        match outcomes.remove(&index).unwrap_or_else(|| Err(skipped(input, FAILED))) {
            Ok(imported) => {
                report.results.push(imported.result.clone());
                report.imported.push(imported);
            }
            Err(failed) => {
                report.skipped += 1;
                report.results.push(*failed);
            }
        }
    }
    return report;
}

async fn import_one(
    input: String,
    dest_dir: PathBuf,
    thumbs_dir: PathBuf,
    policy: probe::Policy,
    transfer: Transfer,
) -> Result<ImportedItem, Box<PathResult>> {
    let task_input = PathBuf::from(&input);
    let (task_input, project) = tokio::task::spawn_blocking(move || {
        let project = bundle::accepts(&task_input);
        (task_input, project)
    })
    .await
    .map_err(|_| skipped(&input, FAILED))?;
    let project_permit =
        if project { Some(PROJECT_IMPORT.acquire().await.map_err(|_| skipped(&input, FAILED))?) } else { None };
    let permit = limiter().acquire().await.map_err(|_| skipped(&input, FAILED))?;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let result = objc2::rc::autoreleasepool(|_| {
            if project {
                prepare_project(&task_input, &dest_dir, policy, transfer)
            } else {
                prepare(&task_input, &dest_dir, policy, transfer)
            }
        });
        (result, project_permit)
    });
    let (prepared, _project_permit) = match task.await {
        Ok((Ok(prepared), permit)) => (prepared, permit),
        Ok((Err(rejected), _)) => return Err(rejected),
        Err(_) => return Err(skipped(&input, FAILED)),
    };
    let thumbnail =
        thumb::ensure(prepared.id, prepared.probe.kind, prepared.path.clone(), prepared.probe.duration, thumbs_dir)
            .await
            .map(|path| path.to_string_lossy().into_owned());
    let result = PathResult {
        path: input.clone(),
        status: PathStatus::Imported,
        id: Some(prepared.id.to_string()),
        title: Some(prepared.title.clone()),
        thumbnail: thumbnail.clone(),
        verdict: Some(prepared.verdict.clone()),
        reason: None,
    };
    let item = Item {
        id: prepared.id,
        kind: prepared.probe.kind,
        path: prepared.path.to_string_lossy().into_owned(),
        storage: MediaStorage::Managed,
        media_revision: None,
        availability: Availability::Available,
        title: prepared.title,
        added_at: jiff::Timestamp::now(),
        folder: None,
        mode: FillMode::Fill,
        modes: BTreeMap::new(),
        volume: 1.0,
        speed: 1.0,
        muted: true,
        still_time: 0.0,
        optimized: false,
        width: prepared.probe.width,
        height: prepared.probe.height,
        duration: prepared.probe.duration,
        fps: prepared.probe.fps,
        codec: prepared.probe.codec.clone(),
        audio_codec: prepared.probe.audio_codec.clone(),
        hdr: prepared.probe.hdr,
        playable: prepared.probe.decodable,
        needs_optimize: prepared.needs_optimize,
        optimize_reason: reason_text(&prepared.verdict),
        hotkey: None,
        workshop: prepared.workshop,
        properties: prepared.properties,
    };
    return Ok(ImportedItem { item, result });
}

fn reason_text(verdict: &probe::Verdict) -> Option<String> {
    let probe::Verdict::NeedsOptimize { reasons } = verdict else {
        return None;
    };
    let labels: Vec<String> = reasons.iter().map(ToString::to_string).collect();
    return Some(labels.join(","));
}

fn prepare_project(
    input: &Path,
    dest_dir: &Path,
    policy: probe::Policy,
    transfer: Transfer,
) -> Result<Prepared, Box<PathResult>> {
    let refuse = |reason: &str| skipped(&input.to_string_lossy(), reason);
    let packed = match bundle::open(input) {
        Ok(Bundle::Scene(packed)) => packed,
        Ok(Bundle::Film { file, project }) => {
            let mut prepared = prepare(&file, dest_dir, policy, transfer)?;
            prepared.title = project_title(input, &project);
            prepared.workshop = workshop_id(input, &project);
            return Ok(prepared);
        }
        Ok(Bundle::Page(page)) => return prepare_page(input, page, dest_dir).map_err(|error| refuse(&error)),
        Ok(Bundle::Preset(_)) => return Err(refuse("it is a preset; add it together with the wallpaper it changes")),
        Err(error) => return Err(refuse(&error.to_string())),
    };
    let id = Uuid::new_v4();
    let target = dest_dir.join(format!("{id}.{}", bundle::PACKAGE));
    if let Err(error) = std::fs::write(&target, &packed.bytes) {
        let _ = std::fs::remove_file(&target);
        return Err(refuse(&format!("cannot import file: {error}")));
    }
    return Ok(Prepared {
        id,
        path: target,
        title: project_title(input, &packed.project),
        workshop: workshop_id(input, &packed.project),
        properties: packed.chosen,
        probe: probe::scene(packed.size, packed.sound),
        verdict: probe::Verdict::Playable,
        needs_optimize: false,
    });
}

fn prepare_page(input: &Path, page: bundle::Page, dest_dir: &Path) -> Result<Prepared, String> {
    let id = Uuid::new_v4();
    let target = dest_dir.join(format!("{id}.{}", bundle::PAGE));
    if let Err(error) = bundle::keep(&page, &target) {
        let _ = std::fs::remove_dir_all(&target);
        return Err(format!("cannot import file: {error}"));
    }
    return Ok(Prepared {
        id,
        path: target,
        title: project_title(input, &page.project),
        workshop: workshop_id(input, &page.project),
        properties: page.chosen,
        probe: probe::page(),
        verdict: probe::Verdict::Playable,
        needs_optimize: false,
    });
}

fn prepare(
    input: &Path,
    dest_dir: &Path,
    policy: probe::Policy,
    transfer: Transfer,
) -> Result<Prepared, Box<PathResult>> {
    let known = extension_of(input).and_then(|extension| Some((kind_for(&extension)?, extension)));
    let Some((kind, extension)) = known else {
        return Err(skipped(&input.to_string_lossy(), "unsupported format"));
    };
    let id = Uuid::new_v4();
    let target = dest_dir.join(format!("{id}.{extension}"));
    if let Err(error) = place(input, &target, transfer) {
        return Err(skipped(&input.to_string_lossy(), &format!("cannot import file: {error}")));
    }
    let found = probe::inspect(&target, kind);
    let verdict = probe::verdict(&found, policy);
    if let probe::Verdict::Unsupported { reason } = &verdict {
        let reason = reason.clone();
        let _ = std::fs::remove_file(&target);
        return Err(Box::new(PathResult {
            path: input.to_string_lossy().into_owned(),
            status: PathStatus::Rejected,
            id: None,
            title: None,
            thumbnail: None,
            verdict: Some(verdict),
            reason: Some(reason),
        }));
    }
    let needs_optimize = matches!(verdict, probe::Verdict::NeedsOptimize { .. });
    return Ok(Prepared {
        id,
        path: target,
        title: title_of(input),
        workshop: None,
        properties: BTreeMap::new(),
        probe: found,
        verdict,
        needs_optimize,
    });
}

fn project_folder(input: &Path) -> &Path {
    return if input.is_dir() { input } else { input.parent().unwrap_or(input) };
}

fn project_title(input: &Path, project: &Project) -> String {
    if !project.title.is_empty() {
        return project.title.clone();
    }
    let own = input.file_stem().and_then(|stem| stem.to_str()).filter(|stem| !GENERIC_NAMES.contains(stem));
    return own.map_or_else(|| title_of(project_folder(input)), str::to_string);
}

fn workshop_id(input: &Path, project: &Project) -> Option<u64> {
    let folder = project_folder(input).file_name().and_then(|name| name.to_str());
    return folder
        .and_then(workshop::link::identifier)
        .or_else(|| project.workshop.as_deref().and_then(workshop::link::identifier));
}

fn place(input: &Path, target: &Path, transfer: Transfer) -> std::io::Result<()> {
    return match transfer {
        Transfer::Copy => {
            if !std::fs::metadata(input)?.is_file() {
                return Err(std::io::Error::other("not a regular imported file"));
            }
            scene::files::copy(input, target)
        }
        Transfer::Move => {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::symlink_metadata(input)?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(std::io::Error::other("not an owned regular downloaded file"));
            }
            match rename_exclusive(input, target) {
                Ok(()) => Ok(()),
                Err(error) if error.raw_os_error() == Some(libc::EXDEV) => copy_move_exclusive(input, target),
                Err(error) => Err(error),
            }
        }
    };
}

/// Cross-volume fallback for a generated download file only. Verify a new
/// exclusive scratch copy before removing the known source scratch inode.
fn copy_move_exclusive(input: &Path, target: &Path) -> std::io::Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut source =
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(input)?;
    let before = source.metadata()?;
    let identity = |metadata: &std::fs::Metadata| {
        (metadata.dev(), metadata.ino(), metadata.len(), metadata.mtime(), metadata.mtime_nsec())
    };
    if !before.is_file() || before.nlink() != 1 {
        return Err(io::Error::other("not an owned downloaded file"));
    }
    let mut destination = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(target)?;
    let result = (|| -> io::Result<()> {
        let mut buffer = vec![0_u8; 256 * 1024];
        let mut bytes = 0_u64;
        let mut digest = Sha256::new();
        loop {
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            bytes = bytes
                .checked_add(count as u64)
                .filter(|bytes| *bytes <= before.len())
                .ok_or_else(|| io::Error::other("downloaded file changed"))?;
            destination.write_all(&buffer[..count])?;
            digest.update(&buffer[..count]);
        }
        if bytes != before.len() || identity(&source.metadata()?) != identity(&before) {
            return Err(io::Error::other("downloaded file changed"));
        }
        destination.sync_all()?;
        let expected = digest.finalize();
        let mut verify =
            std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(target)?;
        let mut read = 0_u64;
        let mut digest = Sha256::new();
        loop {
            let count = verify.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            read += count as u64;
            if read > bytes {
                return Err(io::Error::other("download copy changed"));
            }
            digest.update(&buffer[..count]);
        }
        if read != bytes
            || digest.finalize() != expected
            || identity(&std::fs::symlink_metadata(input)?) != identity(&before)
        {
            return Err(io::Error::other("download copy verification failed"));
        }
        return std::fs::remove_file(input);
    })();
    if result.is_err() {
        drop(destination);
        let _ = std::fs::remove_file(target);
    }
    return result;
}

fn extension_of(input: &Path) -> Option<String> {
    return input.extension().and_then(|value| value.to_str()).map(str::to_ascii_lowercase);
}

fn title_of(input: &Path) -> String {
    return input.file_stem().and_then(|stem| stem.to_str()).unwrap_or("untitled").to_string();
}

fn skipped(path: &str, reason: &str) -> Box<PathResult> {
    return Box::new(PathResult {
        path: path.to_string(),
        status: PathStatus::Skipped,
        id: None,
        title: None,
        thumbnail: None,
        verdict: None,
        reason: Some(reason.to_string()),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> probe::Policy {
        return probe::Policy { fps_limit: 30, max_pixels: 2560 };
    }

    #[tokio::test]
    async fn independent_batches_cannot_open_two_packages_at_once() {
        let permit = PROJECT_IMPORT.acquire().await.unwrap();
        assert!(PROJECT_IMPORT.try_acquire().is_err());
        drop(permit);
    }

    #[test]
    fn cross_volume_download_fallback_verifies_bytes_and_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("downloaded");
        let destination = temp.path().join("new-scratch");
        let bytes = vec![37_u8; 600_000]; // more than one bounded copy chunk
        std::fs::write(&source, &bytes).unwrap();
        std::fs::write(&destination, b"existing").unwrap();
        assert!(copy_move_exclusive(&source, &destination).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read(&destination).unwrap(), b"existing");
        std::fs::remove_file(&destination).unwrap();
        copy_move_exclusive(&source, &destination).unwrap();
        assert!(!source.exists());
        assert_eq!(std::fs::read(&destination).unwrap(), bytes);
    }

    #[test]
    fn folder_scan_and_download_move_do_not_follow_escaping_links() {
        let dir = tempfile::tempdir().expect("tempdir");
        let own = dir.path().join("selected");
        std::fs::create_dir(&own).expect("folder");
        let outside = dir.path().join("outside.png");
        std::fs::write(&outside, b"unrelated fixture").expect("write");
        let link = own.join("escape.png");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        let regular = own.join("own.png");
        std::fs::write(&regular, b"own fixture").expect("write");
        assert_eq!(collect(&own), [regular.to_string_lossy().into_owned()]);
        let target = dir.path().join("moved.png");
        assert!(place(&link, &target, Transfer::Move).is_err());
        assert!(!target.exists());
        assert_eq!(std::fs::read(outside).unwrap(), b"unrelated fixture");
    }

    #[test]
    fn place_copies_or_moves_the_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("a.bin");
        std::fs::write(&source, b"data").expect("write");
        let copy = dir.path().join("copy.bin");
        place(&source, &copy, Transfer::Copy).expect("copy");
        assert!(source.exists(), "copy must keep the original");
        assert!(copy.exists());
        let moved = dir.path().join("moved.bin");
        place(&copy, &moved, Transfer::Move).expect("move");
        assert!(!copy.exists(), "move must remove the original");
        assert!(moved.exists());
    }

    #[test]
    fn a_locked_file_gives_a_copy_that_can_move_on() {
        let dir = tempfile::tempdir().expect("tempdir");
        let [source, copy, library] = ["a.bin", "copy.bin", "library.bin"].map(|name| dir.path().join(name));
        std::fs::write(&source, b"data").expect("write");
        let locked = std::process::Command::new("/usr/bin/chflags").arg("uchg").arg(&source).status();
        assert!(locked.expect("chflags").success());
        place(&source, &copy, Transfer::Copy).expect("copy");
        rename_exclusive(&copy, &library).expect("into the library");
        std::fs::remove_file(&library).expect("and out of it");
        assert!(std::fs::remove_file(&source).is_err(), "the lock of the original stays");
        scene::files::unlock(&source).expect("unlock");
    }

    #[test]
    fn kinds_by_extension() {
        assert_eq!(kind_for("MP4"), Some(ItemKind::Video));
        assert_eq!(kind_for("mov"), Some(ItemKind::Video));
        assert_eq!(kind_for("webm"), Some(ItemKind::Video));
        assert_eq!(kind_for("GIF"), Some(ItemKind::Gif));
        assert_eq!(kind_for("png"), Some(ItemKind::Image));
        assert_eq!(kind_for("jpeg"), Some(ItemKind::Image));
        assert_eq!(kind_for("TIF"), Some(ItemKind::Image));
        assert_eq!(kind_for("PKG"), Some(ItemKind::Scene));
        assert_eq!(kind_for("avi"), None);
        assert_eq!(kind_for("txt"), None);
        assert_eq!(kind_for("mp3"), None);
    }

    fn folders(dir: &Path) -> (PathBuf, PathBuf) {
        let (dest, thumbs) = (dir.join("Wallpapers"), dir.join("Thumbs"));
        std::fs::create_dir_all(&dest).expect("dest");
        std::fs::create_dir_all(&thumbs).expect("thumbs");
        return (dest, thumbs);
    }

    #[tokio::test]
    async fn a_workshop_folder_becomes_a_scene() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (dest, thumbs) = folders(dir.path());
        let folder = dir.path().join("3263183365");
        std::fs::create_dir_all(&folder).expect("folder");
        let scene = r#"{"general":{"orthogonalprojection":{"width":2560,"height":1440}},"objects":[]}"#;
        std::fs::write(folder.join("scene.json"), scene).expect("scene");
        std::fs::write(folder.join("project.json"), r#"{"type":"scene","file":"scene.json","title":"Lake"}"#)
            .expect("project");
        assert!(accepts(&folder) && !accepts(dir.path()));
        let inputs = [folder.to_string_lossy().into_owned()];
        let report = run(&inputs, &dest, &thumbs, policy(), Transfer::Copy).await;
        let item = &report.imported.first().expect("imported").item;
        assert_eq!((item.kind, item.title.as_str(), item.workshop), (ItemKind::Scene, "Lake", Some(3_263_183_365)));
        assert_eq!((item.width, item.height, item.playable, item.needs_optimize), (2560, 1440, true, false));
        assert_eq!(extension_of(Path::new(&item.path)).as_deref(), Some("pkg"));

        std::fs::write(folder.join("project.json"), r#"{"type":"application","file":"a.exe"}"#).expect("project");
        let report = run(&inputs, &dest, &thumbs, policy(), Transfer::Copy).await;
        assert_eq!(report.results[0].reason.as_deref(), Some("an application wallpaper is not supported"));
    }

    #[tokio::test]
    async fn a_page_keeps_its_whole_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (dest, thumbs) = folders(dir.path());
        let folder = dir.path().join("1730777486");
        std::fs::create_dir_all(folder.join("js")).expect("folder");
        std::fs::write(folder.join("index.html"), "<script src=js/a.js></script>").expect("page");
        std::fs::write(folder.join("js/a.js"), "1").expect("script");
        std::fs::write(folder.join("project.json"), r#"{"type":"web","file":"index.html","title":"Clock"}"#)
            .expect("project");
        let inputs = [folder.to_string_lossy().into_owned()];
        let report = run(&inputs, &dest, &thumbs, policy(), Transfer::Copy).await;
        let item = &report.imported.first().expect("imported").item;
        assert_eq!((item.kind, item.title.as_str(), item.workshop), (ItemKind::Web, "Clock", Some(1_730_777_486)));
        assert!(item.playable && item.has_sound() && Path::new(&item.path).join("js/a.js").is_file());
        assert!(probe::inspect(Path::new(&item.path), ItemKind::Web).decodable);
        std::fs::remove_file(folder.join("index.html")).expect("remove");
        assert!(run(&inputs, &dest, &thumbs, policy(), Transfer::Copy).await.imported.is_empty());
        assert_eq!(std::fs::read_dir(&dest).expect("read").count(), 1, "nothing is left of a broken page");
    }

    #[test]
    fn folders_give_their_media_and_projects() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, content) in
            [("b.mp4", ""), ("a.png", ""), ("notes.txt", ""), ("walls/c.mp4", ""), ("we/project.json", "{}")]
        {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, content).expect("write");
        }
        let names = |path: &Path| {
            let own = |path: String| path.trim_start_matches(&*dir.path().to_string_lossy()).to_string();
            return collect(path).into_iter().map(own).collect::<Vec<_>>();
        };
        assert_eq!(names(dir.path()), ["/a.png", "/b.mp4", "/we"]);
        assert_eq!(names(&dir.path().join("we")), ["/we"], "a project is one wallpaper");
        assert_eq!(names(&dir.path().join("notes.txt")), ["/notes.txt"], "refused later, with a reason");
        assert_eq!(names(&dir.path().join("walls")), ["/walls/c.mp4"]);
    }

    #[test]
    fn nameless_projects_are_named_after_their_place() {
        let title = |path: &str| project_title(Path::new(path), &Project::default());
        assert_eq!(title("/walls/Night Sky/scene.pkg"), "Night Sky");
        assert_eq!(title("/walls/Night Sky/project.json"), "Night Sky");
        assert_eq!(title("/walls/Rain.pkg"), "Rain");
        let project = Project { workshop: Some("3263183365".into()), ..Project::default() };
        assert_eq!(workshop_id(Path::new("/walls/Rain.pkg"), &project), Some(3_263_183_365));
        assert_eq!(workshop_id(Path::new("/431960/1234567/scene.pkg"), &project), Some(1_234_567));
    }

    #[tokio::test]
    async fn unsupported_extension_is_skipped_without_touching_storage() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("Wallpapers");
        let thumbs = dir.path().join("Thumbs");
        std::fs::create_dir_all(&dest).expect("dest");
        std::fs::create_dir_all(&thumbs).expect("thumbs");
        let txt = dir.path().join("notes.txt");
        std::fs::write(&txt, b"not media").expect("write");

        let report = run(&[txt.to_string_lossy().into_owned()], &dest, &thumbs, policy(), Transfer::Copy).await;
        assert!(report.imported.is_empty());
        assert_eq!(report.skipped, 1);
        assert_eq!(report.results.len(), 1);
        assert_eq!(report.results[0].status, PathStatus::Skipped);
        assert!(std::fs::read_dir(&dest).expect("read").next().is_none());
    }

    #[tokio::test]
    async fn missing_file_is_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("Wallpapers");
        let thumbs = dir.path().join("Thumbs");
        std::fs::create_dir_all(&dest).expect("dest");
        std::fs::create_dir_all(&thumbs).expect("thumbs");

        let report = run(
            &[dir.path().join("gone.mp4").to_string_lossy().into_owned()],
            &dest,
            &thumbs,
            policy(),
            Transfer::Copy,
        )
        .await;
        assert!(report.imported.is_empty());
        assert_eq!(report.skipped, 1);
        assert_eq!(report.results[0].status, PathStatus::Skipped);
    }
}
