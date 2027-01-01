use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use proto::FillMode;
use scene::{Kind, Project};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::media::{probe, thumb};
use crate::model::{Item, ItemKind};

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

pub type Bases = HashMap<u64, PathBuf>;

struct Prepared {
    id: Uuid,
    path: PathBuf,
    probe: probe::Probe,
    verdict: probe::Verdict,
    needs_optimize: bool,
    title: Option<String>,
    workshop: Option<u64>,
    properties: BTreeMap<String, Value>,
    bytes: Option<u64>,
}

pub fn bundle_root(path: &Path) -> Option<&Path> {
    if path.is_dir() {
        return path.join(scene::PROJECT).is_file().then_some(path);
    }
    let name = path.file_name()?.to_str()?;
    if name != scene::PROJECT && name != "scene.pkg" {
        return None;
    }
    return path
        .parent()
        .filter(|dir| dir.join(scene::PROJECT).is_file());
}

pub fn kind_for(extension: &str) -> Option<ItemKind> {
    return match extension.to_ascii_lowercase().as_str() {
        "mp4" | "mov" | "m4v" | "webm" | "mkv" => Some(ItemKind::Video),
        "gif" => Some(ItemKind::Gif),
        "png" | "jpg" | "jpeg" | "heic" | "webp" | "tiff" | "bmp" => Some(ItemKind::Image),
        _ => None,
    };
}

pub async fn run(
    inputs: &[String],
    dest_dir: &Path,
    thumbs_dir: &Path,
    policy: probe::Policy,
    transfer: Transfer,
    bases: Bases,
) -> Report {
    let bases = Arc::new(bases);
    let mut set = tokio::task::JoinSet::new();
    for (index, input) in inputs.iter().enumerate() {
        let input = input.clone();
        let dest_dir = dest_dir.to_path_buf();
        let thumbs_dir = thumbs_dir.to_path_buf();
        let bases = Arc::clone(&bases);
        set.spawn(async move {
            let outcome = import_one(input, dest_dir, thumbs_dir, policy, transfer, bases).await;
            return (index, outcome);
        });
    }
    let mut ordered: Vec<(usize, Result<ImportedItem, Box<PathResult>>)> =
        Vec::with_capacity(inputs.len());
    while let Some(joined) = set.join_next().await {
        if let Ok(entry) = joined {
            ordered.push(entry);
        }
    }
    ordered.sort_by_key(|(index, _)| *index);

    let mut report = Report::default();
    for (_, outcome) in ordered {
        match outcome {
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
    bases: Arc<Bases>,
) -> Result<ImportedItem, Box<PathResult>> {
    let task_input = PathBuf::from(&input);
    let task = tokio::task::spawn_blocking(move || {
        if let Some(root) = bundle_root(&task_input) {
            return prepare_bundle(root, &dest_dir, policy, &bases);
        }
        let known = extension_of(&task_input)
            .and_then(|extension| kind_for(&extension).map(|kind| (extension, kind)));
        let Some((extension, kind)) = known else {
            return Err(skipped(&task_input.to_string_lossy(), "unsupported format"));
        };
        return prepare(&task_input, &extension, kind, &dest_dir, policy, transfer);
    });
    let prepared = match task.await {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(rejected)) => return Err(rejected),
        Err(_) => return Err(skipped(&input, "import task failed")),
    };
    let thumbnail = thumb::ensure(
        prepared.id,
        prepared.probe.kind,
        prepared.path.clone(),
        prepared.probe.duration,
        thumbs_dir,
    )
    .await
    .map(|path| path.to_string_lossy().into_owned());
    let title = prepared
        .title
        .unwrap_or_else(|| title_of(Path::new(&input)));
    let result = PathResult {
        path: input,
        status: PathStatus::Imported,
        id: Some(prepared.id.to_string()),
        title: Some(title.clone()),
        thumbnail: thumbnail.clone(),
        verdict: Some(prepared.verdict.clone()),
        reason: None,
    };
    let item = Item {
        id: prepared.id,
        kind: prepared.probe.kind,
        path: prepared.path.to_string_lossy().into_owned(),
        title,
        added_at: jiff::Timestamp::now(),
        folder: None,
        mode: FillMode::Fill,
        modes: BTreeMap::new(),
        volume: 1.0,
        speed: 1.0,
        muted: true,
        still_time: 0.0,
        optimized: false,
        hotkey: None,
        favorite: false,
        used_at: None,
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
        workshop: prepared.workshop,
        properties: prepared.properties,
        bytes: prepared.bytes,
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

fn prepare(
    input: &Path,
    extension: &str,
    kind: ItemKind,
    dest_dir: &Path,
    policy: probe::Policy,
    transfer: Transfer,
) -> Result<Prepared, Box<PathResult>> {
    let id = Uuid::new_v4();
    let target = dest_dir.join(format!("{id}.{extension}"));
    if let Err(error) = place(input, &target, transfer) {
        return Err(skipped(
            &input.to_string_lossy(),
            &format!("cannot import file: {error}"),
        ));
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
        probe: found,
        verdict,
        needs_optimize,
        title: None,
        workshop: None,
        properties: BTreeMap::new(),
        bytes: None,
    });
}

fn prepare_bundle(
    root: &Path,
    dest_dir: &Path,
    policy: probe::Policy,
    bases: &Bases,
) -> Result<Prepared, Box<PathResult>> {
    let refuse = |error: scene::Error| skipped(&root.to_string_lossy(), &error.to_string());
    let project = Project::read(root).map_err(refuse)?;
    let base = match project.kind {
        Kind::Preset => Some(base_of(root, &project, bases).map_err(refuse)?),
        _ => None,
    };
    let main = base.as_ref().map_or(&project, |(_, main)| main);
    let main_root = base.as_ref().map_or(root, |(dir, _)| dir.as_path());
    let mut prepared = match main.kind {
        Kind::Video => {
            let file = scene::inside(main_root, &main.file).map_err(refuse)?;
            let known = extension_of(&file)
                .and_then(|extension| kind_for(&extension).map(|kind| (extension, kind)));
            let Some((extension, kind)) = known else {
                return Err(skipped(&root.to_string_lossy(), "unsupported format"));
            };
            prepare(&file, &extension, kind, dest_dir, policy, Transfer::Copy)?
        }
        Kind::Scene => prepare_folder(root, &project, base.as_ref(), dest_dir, ItemKind::Scene)
            .map_err(refuse)?,
        Kind::Web => prepare_folder(root, &project, base.as_ref(), dest_dir, ItemKind::Web)
            .map_err(refuse)?,
        Kind::Preset => return Err(refuse(scene::Error::NoBase)),
    };
    prepared.title = project.title;
    prepared.workshop = project.workshop;
    prepared.properties = project.preset;
    return Ok(prepared);
}

fn base_of(
    root: &Path,
    project: &Project,
    bases: &Bases,
) -> Result<(PathBuf, Project), scene::Error> {
    let id = project.base.ok_or(scene::Error::NoBase)?;
    let sibling = root.with_file_name(id.to_string());
    let dir = [Some(&sibling), bases.get(&id)]
        .into_iter()
        .flatten()
        .find(|dir| dir.join(scene::PROJECT).is_file())
        .ok_or(scene::Error::MissingBase(id))?;
    return Ok((dir.clone(), Project::read(dir)?));
}

fn prepare_folder(
    root: &Path,
    project: &Project,
    base: Option<&(PathBuf, Project)>,
    dest_dir: &Path,
    kind: ItemKind,
) -> Result<Prepared, scene::Error> {
    let id = Uuid::new_v4();
    let suffix = if kind == ItemKind::Web {
        "web"
    } else {
        "scene"
    };
    let path = dest_dir.join(format!("{id}.{suffix}"));
    let base = base.map(|(dir, main)| (dir.as_path(), main));
    let installed = scene::install(root, project, base, &path)?;
    return Ok(Prepared {
        id,
        path,
        probe: probe::Probe::still(kind, installed.width, installed.height),
        verdict: probe::Verdict::Playable,
        needs_optimize: false,
        title: None,
        workshop: None,
        properties: BTreeMap::new(),
        bytes: Some(installed.bytes),
    });
}

fn place(input: &Path, target: &Path, transfer: Transfer) -> std::io::Result<()> {
    return match transfer {
        Transfer::Copy => {
            std::fs::copy(input, target)?;
            Ok(())
        }
        Transfer::Move => {
            if std::fs::rename(input, target).is_ok() {
                Ok(())
            } else {
                std::fs::copy(input, target)?;
                std::fs::remove_file(input)
            }
        }
    };
}

fn extension_of(input: &Path) -> Option<String> {
    return input
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
}

fn title_of(input: &Path) -> String {
    return input
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("untitled")
        .to_string();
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
        return probe::Policy {
            fps_limit: 30,
            max_pixels: 2560,
        };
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
    fn kinds_by_extension() {
        assert_eq!(kind_for("MP4"), Some(ItemKind::Video));
        assert_eq!(kind_for("mov"), Some(ItemKind::Video));
        assert_eq!(kind_for("webm"), Some(ItemKind::Video));
        assert_eq!(kind_for("GIF"), Some(ItemKind::Gif));
        assert_eq!(kind_for("png"), Some(ItemKind::Image));
        assert_eq!(kind_for("jpeg"), Some(ItemKind::Image));
        assert_eq!(kind_for("avi"), None);
        assert_eq!(kind_for("txt"), None);
        assert_eq!(kind_for("mp3"), None);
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

        let report = run(
            &[txt.to_string_lossy().into_owned()],
            &dest,
            &thumbs,
            policy(),
            Transfer::Copy,
            Bases::new(),
        )
        .await;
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
            Bases::new(),
        )
        .await;
        assert!(report.imported.is_empty());
        assert_eq!(report.skipped, 1);
        assert_eq!(report.results[0].status, PathStatus::Skipped);
    }

    #[tokio::test]
    async fn workshop_folders_become_items() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("Wallpapers");
        let thumbs = dir.path().join("Thumbs");
        for folder in [&dest, &thumbs] {
            std::fs::create_dir_all(folder).expect("folder");
        }
        let write = |name: &str, project: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("project.json"), project).expect("project");
            return folder.to_string_lossy().into_owned();
        };
        let page = write(
            "3861685286",
            r#"{"type":"Web","file":"index.html","title":"Page"}"#,
        );
        std::fs::write(Path::new(&page).join("index.html"), b"page").expect("page");
        let preset = write(
            "3569914110",
            r#"{"dependency":"3861685286","title":"Mine","preset":{"rate":2}}"#,
        );
        let lost = write("3569914111", r#"{"dependency":"1","preset":{}}"#);
        let program = write("3569914112", r#"{"type":"application","file":"a.exe"}"#);

        let report = run(
            &[page, preset, lost, program],
            &dest,
            &thumbs,
            policy(),
            Transfer::Copy,
            Bases::new(),
        )
        .await;
        assert_eq!(report.imported.len(), 2);
        assert_eq!(report.skipped, 2);
        let [page, preset] = [&report.imported[0].item, &report.imported[1].item];
        assert_eq!((page.kind, page.title.as_str()), (ItemKind::Web, "Page"));
        assert_eq!(page.workshop, Some(3_861_685_286));
        assert_eq!(preset.kind, ItemKind::Web);
        assert_eq!(preset.workshop, Some(3_569_914_110));
        assert_eq!(preset.properties["rate"], serde_json::json!(2));
        assert!(Path::new(&preset.path).join("index.html").is_file());
        assert_eq!(std::fs::read_dir(&dest).expect("read").count(), 2);
    }
}
