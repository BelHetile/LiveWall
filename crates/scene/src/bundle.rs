use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::Value;

use crate::Error;
use crate::document::{Content, Document};
use crate::files::{
    self, Files, MAX_DOCUMENT_BYTES, MAX_PREVIEW_BYTES, contained_existing, inside, inside_existing, read_regular,
};
use crate::package::{self, MAX_PACKAGE_BYTES, Package};
use crate::project::{Kind, Project};
use crate::render::gpu::Gpu;
use crate::render::{Host, Renderer};

pub const PROJECT: &str = "project.json";
pub const PACKAGE: &str = "pkg";
pub const PAGE: &str = "web";
const SCENE: &str = "scene.json";
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: usize = 12;

#[derive(Debug)]
pub enum Bundle {
    Scene(Packed),
    Film { file: PathBuf, project: Project },
    Page(Page),
    Preset(Project),
}

// A web page and everything beside it. A preset brings a picture of its own.
#[derive(Debug)]
pub struct Page {
    pub folder: PathBuf,
    pub project: Project,
    pub chosen: BTreeMap<String, Value>,
    pub preview: Option<PathBuf>,
}

#[derive(Debug)]
pub struct Packed {
    pub bytes: Vec<u8>,
    pub project: Project,
    pub chosen: BTreeMap<String, Value>,
    pub size: (u32, u32),
    pub sound: Option<String>,
}

#[derive(Debug, Default)]
pub struct Cover {
    pub project: Project,
    pub preview: Option<Vec<u8>>,
}

pub struct Opened {
    pub files: Files,
    pub document: Document,
    pub project: Project,
}

pub fn is_project(folder: &Path) -> bool {
    return inside_existing(folder, PROJECT).is_some_and(|file| file.is_file());
}

pub fn read_project(folder: &Path) -> Result<Project, Error> {
    let file = inside_existing(folder, PROJECT).ok_or_else(|| Error::Missing(PROJECT.to_string()))?;
    return Project::parse(&read_regular(&file, MAX_DOCUMENT_BYTES)?).ok_or(Error::Format("“project.json” is damaged"));
}

pub fn accepts(path: &Path) -> bool {
    let project = path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(PROJECT));
    return project || is_package(path) || (path.is_dir() && is_project(path));
}

fn is_package(path: &Path) -> bool {
    return path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case(PACKAGE)) && !path.is_dir();
}

pub fn open(path: &Path) -> Result<Bundle, Error> {
    if is_package(path) {
        return packed(Package::open(path)?, path.parent().unwrap_or(Path::new(""))).map(Bundle::Scene);
    }
    let folder = if path.is_dir() { path } else { path.parent().unwrap_or(Path::new("")) };
    let project = read_project(folder)?;
    if let Some(base) = &project.base {
        let near = folder.parent().and_then(|parent| inside_existing(parent, base)).filter(|base| is_project(base));
        return near.map_or_else(|| Ok(Bundle::Preset(project.clone())), |base| preset(&project, folder, &base));
    }
    return match project.kind {
        Kind::Web => {
            let page = inside_existing(folder, &project.file).filter(|file| file.is_file());
            page.ok_or_else(|| Error::Missing(project.file.clone()))?;
            let (folder, chosen) = (folder.to_path_buf(), BTreeMap::new());
            Ok(Bundle::Page(Page { folder, project, chosen, preview: None }))
        }
        Kind::Application => Err(Error::Unsupported("an application wallpaper".to_string())),
        Kind::Video => {
            let file = inside_existing(folder, &project.file).filter(|file| file.is_file());
            let file = file.ok_or_else(|| Error::Missing(project.file.clone()))?;
            Ok(Bundle::Film { file, project })
        }
        Kind::Scene => {
            let file = inside(folder, &project.file).ok_or_else(|| Error::Missing(project.file.clone()))?;
            let ready = file.with_extension(PACKAGE);
            // A packaged scene may declare a scene.json that exists only
            // inside scene.pkg, so validate the companion if it exists rather
            // than requiring the loose project.file to exist first.
            let package = if ready.is_file() {
                let ready = contained_existing(folder, &ready)
                    .ok_or_else(|| Error::Format("project file escapes its folder"))?;
                Package::open(&ready)?
            } else {
                gather(folder)?
            };
            packed(package, folder).map(Bundle::Scene)
        }
    };
}

fn preset(project: &Project, folder: &Path, base: &Path) -> Result<Bundle, Error> {
    if read_project(base)?.base.is_some() {
        return Err(Error::Format("a preset of another preset"));
    }
    let mut packed = match open(base)? {
        Bundle::Scene(packed) => packed,
        Bundle::Page(mut page) => {
            page.chosen = page.project.chosen(&project.preset);
            page.preview = project.preview.as_deref().and_then(|name| inside_existing(folder, name));
            page.project.title.clone_from(&project.title);
            page.project.workshop.clone_from(&project.workshop);
            return Ok(Bundle::Page(page));
        }
        _ => return Err(Error::Unsupported("a preset without a scene".to_string())),
    };
    packed.chosen = packed.project.chosen(&project.preset);
    let preview = project
        .preview
        .as_deref()
        .and_then(|name| read_regular(&inside_existing(folder, name)?, MAX_PREVIEW_BYTES).ok());
    if let (Some(name), Some(preview)) = (&packed.project.preview, preview) {
        packed.bytes = Package::parse(packed.bytes)?.extended(&[(name, &preview)])?;
    }
    packed.project.title.clone_from(&project.title);
    packed.project.workshop.clone_from(&project.workshop);
    return Ok(Bundle::Scene(packed));
}

// Every file of a project by its name inside. Notes of tools and other hidden files stay out.
fn walk(folder: &Path) -> Result<Vec<(String, PathBuf)>, Error> {
    return walk_with_limit(folder, MAX_FILES);
}

fn walk_with_limit(folder: &Path, limit: usize) -> Result<Vec<(String, PathBuf)>, Error> {
    let mut found = Vec::new();
    let mut waiting = vec![(folder.to_path_buf(), String::new(), 0)];
    let mut visited = 0usize;
    while let Some((place, prefix, depth)) = waiting.pop() {
        if depth > MAX_DEPTH {
            return Err(Error::Format("the project folder is nested too deeply"));
        }
        for entry in std::fs::read_dir(place)? {
            let entry = entry?;
            visited += 1;
            // Bound directory enumeration itself, including empty and hidden
            // entries, before growing either the pending or results vectors.
            if visited > limit {
                return Err(Error::Format("the project folder has too many entries"));
            }
            let (name, kind) = (entry.file_name().to_string_lossy().into_owned(), entry.file_type()?);
            if name.starts_with('.') {
                continue;
            }
            if kind.is_dir() {
                waiting.push((entry.path(), format!("{prefix}{name}/"), depth + 1));
            } else if kind.is_file() {
                found.push((format!("{prefix}{name}"), entry.path()));
            }
        }
    }
    return Ok(found);
}

pub fn weight(folder: &Path) -> u64 {
    let sizes = walk(folder).unwrap_or_default();
    return sizes
        .iter()
        .filter_map(|(_, path)| path.metadata().ok())
        .map(|note| note.len())
        .fold(0, u64::saturating_add);
}

pub fn keep(page: &Page, target: &Path) -> Result<(), Error> {
    for (name, source) in walk(&page.folder)? {
        let copy = target.join(name);
        std::fs::create_dir_all(copy.parent().unwrap_or(target))?;
        files::copy(&source, &copy)?;
    }
    let shown = page.project.preview.as_deref().and_then(|name| inside(target, name));
    if let (Some(preview), Some(shown)) = (&page.preview, shown)
        && preview.metadata().is_ok_and(|note| note.is_file() && note.len() <= MAX_PREVIEW_BYTES as u64)
    {
        files::copy(preview, &shown)?;
    }
    return Ok(());
}

/// Deletes the folder of a page. Before 2.4.0 its files could be locked like their originals.
pub fn remove(folder: &Path) -> io::Result<()> {
    let removed = std::fs::remove_dir_all(folder);
    if !removed.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied) {
        return removed;
    }
    for (_, file) in walk(folder).map_err(io::Error::other)? {
        files::unlock(&file)?;
    }
    return std::fs::remove_dir_all(folder);
}

pub fn cover(path: &Path) -> Result<Cover, Error> {
    if path.is_dir() {
        let note = inside_existing(path, PROJECT).ok_or_else(|| Error::Missing(PROJECT.to_string()))?;
        let project = Project::parse(&read_regular(&note, MAX_DOCUMENT_BYTES)?).unwrap_or_default();
        let preview = project
            .preview
            .as_deref()
            .and_then(|name| read_regular(&inside_existing(path, name)?, MAX_PREVIEW_BYTES).ok());
        return Ok(Cover { project, preview });
    }
    let project = match package::read_document(path, PROJECT) {
        Ok(note) => Project::parse(&note).unwrap_or_default(),
        Err(Error::Missing(_)) => Project::default(),
        Err(error) => return Err(error),
    };
    let preview = project.preview.as_deref().and_then(|name| package::read_one(path, name).ok());
    return Ok(Cover { project, preview });
}

pub fn load(path: &Path, engine: Option<PathBuf>) -> Result<Opened, Error> {
    let files = Files::open(path, engine)?;
    let note = files.member(PROJECT, MAX_DOCUMENT_BYTES)?.unwrap_or_default();
    let project = Project::parse(&note).unwrap_or_default();
    let name = scene_name(&project, files.names(), |name| files.contains(name))?;
    let document = Document::parse(&files.json(&name)?);
    return Ok(Opened { files, document, project });
}

impl Opened {
    pub fn renderer(self, gpu: Rc<Gpu>, host: Rc<dyn Host>, changed: &BTreeMap<String, Value>) -> Renderer {
        let mut renderer = Renderer::new(gpu, self.files, self.document, host);
        for property in &self.project.properties {
            let value = changed.get(&property.name).unwrap_or(&property.value);
            renderer.set_property(&property.name, &property.data(value));
        }
        return renderer;
    }
}

fn scene_name<'a>(
    project: &Project,
    names: impl Iterator<Item = &'a str>,
    known: impl Fn(&str) -> bool,
) -> Result<String, Error> {
    if let Some(named) = [project.file.as_str(), SCENE].into_iter().find(|name| known(name)) {
        return Ok(named.to_string());
    }
    return names
        .filter(|name| !name.contains('/') && *name != PROJECT)
        .find(|name| Path::new(name).extension().is_some_and(|extension| extension == "json"))
        .map(str::to_string)
        .ok_or_else(|| Error::Missing(SCENE.to_string()));
}

fn read(package: &Package, project: &Project) -> Result<(String, Document), Error> {
    let name = scene_name(project, package.names(), |name| package.get(name).is_some())?;
    let json = Files::json_of(package.get(&name).unwrap_or_default(), &name)?;
    return Ok((name, Document::parse(&json)));
}

fn packed(package: Package, folder: &Path) -> Result<Packed, Error> {
    let own = package.get(PROJECT).is_some();
    let note = if let Some(note) = package.get(PROJECT) {
        if note.len() > MAX_DOCUMENT_BYTES {
            return Err(Error::Format("the scene document exceeds the 16 MiB limit"));
        }
        note.to_vec()
    } else {
        inside_existing(folder, PROJECT)
            .and_then(|path| read_regular(&path, MAX_DOCUMENT_BYTES).ok())
            .unwrap_or_default()
    };
    let mut project = Project::parse(&note).unwrap_or_default();
    let (file, document) = read(&package, &project)?;
    if !own && !project.file.is_empty() && !project.file.eq_ignore_ascii_case(&file) {
        project = Project::default();
    }
    let sound = document.objects.iter().find_map(|object| match &object.content {
        Content::Sound(sound) => sound.files.first().cloned(),
        _ => None,
    });
    let sound = sound.map(|file| file.rsplit('.').next().unwrap_or_default().to_ascii_lowercase());
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pixels = |length: f32| length.clamp(1.0, 65_536.0).round() as u32;
    let size = document.general.size.to_array().map(pixels).into();
    let preview = if !own && !project.file.is_empty() {
        project.preview.clone().and_then(|name| {
            let bytes = read_regular(&inside_existing(folder, &name)?, MAX_PREVIEW_BYTES).ok()?;
            return Some((name, bytes));
        })
    } else {
        None
    };
    let mut extra: Vec<(&str, &[u8])> = Vec::new();
    if !own && !project.file.is_empty() {
        extra.push((PROJECT, &note));
        extra.extend(preview.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())));
    }
    let bytes = if extra.is_empty() { package.into_bytes() } else { package.extended(&extra)? };
    return Ok(Packed { bytes, project, chosen: BTreeMap::new(), size, sound });
}

fn gather(folder: &Path) -> Result<Package, Error> {
    return gather_with_limit(folder, MAX_PACKAGE_BYTES);
}

fn gather_with_limit(folder: &Path, limit: usize) -> Result<Package, Error> {
    let mut found = Vec::new();
    let mut remaining = limit;
    for (name, path) in walk(folder)?.into_iter().filter(|(name, _)| !name.eq_ignore_ascii_case(PROJECT)) {
        let bytes = read_regular(&path, remaining)?;
        remaining -= bytes.len();
        found.push((name, bytes));
    }
    let files: Vec<(&str, &[u8])> = found.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    return Package::parse(package::pack_with_limit(&files, limit)?);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::package::pack;

    fn write(folder: &Path, name: &str, content: impl AsRef<[u8]>) {
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, content).expect("write");
    }

    #[test]
    fn loose_scene_aggregate_and_directory_count_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a", [1; 6]);
        write(dir.path(), "b", [2; 6]);
        assert!(gather_with_limit(dir.path(), 10).is_err());
        assert!(gather_with_limit(dir.path(), 128).is_ok());
        std::fs::create_dir(dir.path().join("empty")).unwrap();
        std::fs::create_dir(dir.path().join(".hidden")).unwrap();
        assert!(walk_with_limit(dir.path(), 3).is_err());
        assert_eq!(walk_with_limit(dir.path(), 4).unwrap().len(), 2);
    }

    fn scene() -> String {
        return json!({
            "general": { "orthogonalprojection": { "width": 2560, "height": 1440 } },
            "objects": [{ "id": 1, "sound": ["sounds/rain.MP3"], "playbackmode": "loop" }],
        })
        .to_string();
    }

    fn note(file: &str) -> String {
        return json!({ "title": "Lake", "type": "scene", "file": file, "preview": "preview.gif", "workshopid": "7" })
            .to_string();
    }

    fn opened(path: &Path) -> Packed {
        let Bundle::Scene(packed) = open(path).expect("bundle") else { panic!("a scene") };
        return packed;
    }

    #[cfg(unix)]
    #[test]
    fn video_project_does_not_move_a_linked_file_outside_its_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("project");
        let outside = dir.path().join("outside");
        write(&outside, "clip.mp4", b"unrelated fixture");
        write(&folder, PROJECT, json!({"title":"test","type":"video","file":"linked/clip.mp4"}).to_string());
        std::os::unix::fs::symlink(&outside, folder.join("linked")).unwrap();
        assert!(open(&folder).is_err());
        write(&folder, "media/clip.mp4", b"selected fixture");
        write(&folder, PROJECT, json!({"title":"test","type":"video","file":"safe/clip.mp4"}).to_string());
        std::os::unix::fs::symlink(folder.join("media"), folder.join("safe")).unwrap();
        let Bundle::Film { file, .. } = open(&folder).expect("contained alias") else { panic!("film") };
        assert_eq!(file, folder.join("media/clip.mp4").canonicalize().unwrap());
        assert_eq!(std::fs::read(outside.join("clip.mp4")).unwrap(), b"unrelated fixture");
    }

    #[cfg(unix)]
    #[test]
    fn linked_project_metadata_preview_and_companion_cannot_escape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (folder, outside) = (dir.path().join("project"), dir.path().join("outside"));
        write(&outside, "foreign.pkg", pack(&[("scene.json", scene().as_bytes())]).unwrap());
        write(&outside, "preview.gif", b"foreign image");
        write(&outside, PROJECT, note("scene.json"));
        std::fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(outside.join(PROJECT), folder.join(PROJECT)).unwrap();
        assert!(open(&folder).is_err());
        std::fs::remove_file(folder.join(PROJECT)).unwrap();
        write(&folder, PROJECT, note("scene.json"));
        std::os::unix::fs::symlink(outside.join("foreign.pkg"), folder.join("scene.pkg")).unwrap();
        std::os::unix::fs::symlink(outside.join("preview.gif"), folder.join("preview.gif")).unwrap();
        assert!(open(&folder).is_err());
        assert!(cover(&folder).unwrap().preview.is_none());
        std::fs::remove_file(folder.join("scene.pkg")).unwrap();
        write(&folder, "scene.pkg", pack(&[("scene.json", scene().as_bytes())]).unwrap());
        assert!(open(&folder).is_ok(), "packed scene with no loose scene.json remains supported");
    }

    #[test]
    fn a_workshop_folder_becomes_one_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path();
        write(folder, "scene.pkg", pack(&[("scene.json", scene().as_bytes())]).expect("pack"));
        write(folder, "project.json", note("scene.json"));
        write(folder, "preview.gif", "picture");
        assert!(!accepts(&folder.join("preview.gif")) && !accepts(&folder.join("gone")));
        for start in [folder.to_path_buf(), folder.join("project.json"), folder.join("scene.pkg")] {
            assert!(accepts(&start), "{}", start.display());
            let packed = opened(&start);
            assert_eq!((packed.project.title.as_str(), packed.size), ("Lake", (2560, 1440)));
            assert_eq!(packed.sound.as_deref(), Some("mp3"));
            write(folder, "kept/one.pkg", &packed.bytes);
            let cover = cover(&folder.join("kept/one.pkg")).expect("cover");
            assert_eq!((cover.project, cover.preview.as_deref()), (packed.project, Some(&b"picture"[..])));
        }
        let again = opened(&folder.join("kept/one.pkg"));
        assert_eq!(again.project.workshop.as_deref(), Some("7"), "a kept file needs nothing around it");
        assert_eq!(again.bytes, std::fs::read(folder.join("kept/one.pkg")).expect("read"));
        assert_eq!(
            load(&folder.join("kept/one.pkg"), None).map(|opened| opened.project.title).ok(),
            Some("Lake".into())
        );
    }

    #[test]
    fn a_scene_from_the_editor_is_packed() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "techno.json", scene());
        write(dir.path(), "materials/a/sky.tex", "pixels");
        write(dir.path(), ".DS_Store", "noise");
        write(dir.path(), "project.json", note("techno.json"));
        let packed = opened(dir.path());
        let package = Package::parse(packed.bytes).expect("package");
        assert_eq!(package.get("materials/a/sky.tex"), Some(&b"pixels"[..]));
        assert!(package.get("techno.json").is_some() && package.get(".DS_Store").is_none());
        assert_eq!(package.get(PROJECT), Some(note("techno.json").as_bytes()));
    }

    #[test]
    fn a_lone_package_keeps_foreign_notes_out() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bytes = pack(&[("gifscene.json", scene().as_bytes())]).expect("pack");
        write(dir.path(), "a.pkg", &bytes);
        assert_eq!(opened(&dir.path().join("a.pkg")).bytes, bytes);
        write(dir.path(), "project.json", note("movie.mp4"));
        let packed = opened(&dir.path().join("a.pkg"));
        assert_eq!((packed.project, packed.bytes), (Project::default(), bytes));
        assert!(cover(&dir.path().join("a.pkg")).expect("cover").preview.is_none());
    }

    #[test]
    fn a_preset_brings_its_scene_when_both_are_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = json!({ "title": "Lake", "type": "scene", "file": "scene.json", "preview": "a.gif", "general": {
            "properties": { "speed": { "type": "slider", "value": 1 }, "night": { "type": "bool", "value": false } },
        } });
        write(dir.path(), "111/scene.json", scene());
        write(dir.path(), "111/a.gif", "day");
        write(dir.path(), "111/project.json", base.to_string());
        let note = json!({ "title": "Lake at night", "dependency": "111", "preview": "b.jpg", "preset": {
            "speed": 1, "night": true, "alignment": 2,
        } });
        write(dir.path(), "222/project.json", note.to_string());
        write(dir.path(), "222/b.jpg", "night");
        let packed = opened(&dir.path().join("222"));
        assert_eq!(packed.project.title, "Lake at night");
        assert_eq!(packed.chosen, BTreeMap::from([("night".to_string(), json!(true))]));
        write(dir.path(), "kept.pkg", &packed.bytes);
        assert_eq!(cover(&dir.path().join("kept.pkg")).expect("cover").preview.as_deref(), Some(&b"night"[..]));
        std::fs::remove_file(dir.path().join("111/project.json")).expect("remove");
        assert!(
            matches!(open(&dir.path().join("222")), Ok(Bundle::Preset(preset)) if preset.base.as_deref() == Some("111"))
        );
        let note = json!({ "dependency": "../111", "preset": {} });
        write(dir.path(), "111/project.json", base.to_string());
        write(dir.path(), "222/project.json", note.to_string());
        assert!(matches!(open(&dir.path().join("222")), Ok(Bundle::Preset(_))), "names never leave the folder");
        let note = json!({ "dependency": "222", "preset": {} });
        write(dir.path(), "222/project.json", note.to_string());
        assert!(open(&dir.path().join("222")).is_err(), "a preset cannot be its own scene");
    }

    #[test]
    fn a_page_is_kept_with_its_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = json!({ "title": "Clock", "type": "web", "file": "index.html", "preview": "p.jpg", "general": {
            "properties": { "size": { "type": "slider", "value": 1 } },
        } });
        for (name, content) in [("index.html", "<p>"), ("p.jpg", "day"), ("js/a/b.js", "1"), (".git/config", "no")] {
            write(dir.path(), &format!("1/{name}"), content);
        }
        write(dir.path(), "1/project.json", base.to_string());
        write(dir.path(), "2/q.jpg", "night");
        let note = json!({ "title": "Big clock", "dependency": "1", "preview": "q.jpg", "preset": { "size": 3 } });
        write(dir.path(), "2/project.json", note.to_string());
        for (start, title, picture, chosen) in [("1", "Clock", "day", 0), ("2", "Big clock", "night", 1)] {
            let Ok(Bundle::Page(page)) = open(&dir.path().join(start)) else { panic!("a page") };
            assert_eq!((page.project.title.as_str(), page.chosen.len()), (title, chosen));
            let kept = dir.path().join(format!("kept-{start}"));
            keep(&page, &kept).expect("keep");
            assert!(kept.join("js/a/b.js").is_file() && !kept.join(".git").exists());
            assert!(weight(&kept) > 7, "every file counts");
            assert_eq!(cover(&kept).expect("cover").preview.as_deref(), Some(picture.as_bytes()));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_page_from_a_locked_folder_can_be_deleted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (folder, kept) = (dir.path().join("page"), dir.path().join("kept"));
        let lock = |flag: &str, folder: &Path| {
            let done = std::process::Command::new("/usr/bin/chflags").args(["-R", flag]).arg(folder).status();
            assert!(done.expect("chflags").success());
        };
        write(&folder, PROJECT, json!({ "type": "web", "file": "index.html", "preview": "p.jpg" }).to_string());
        write(&folder, "index.html", "<p>");
        write(&folder, "p.jpg", "day");
        write(&folder, "js/a.js", "1");
        lock("uchg", &folder);
        let Ok(Bundle::Page(page)) = open(&folder) else { panic!("a page") };
        keep(&page, &kept).expect("the preview is written twice");
        std::fs::remove_dir_all(&kept).expect("the copies are free");
        for name in [PROJECT, "index.html", "js/a.js"] {
            write(&kept, name, "older");
            lock("uchg", &kept.join(name));
        }
        assert!(std::fs::remove_dir_all(&kept).is_err());
        remove(&kept).expect("an older copy goes as well");
        assert!(!kept.exists() && folder.join("js/a.js").is_file());
        lock("nouchg", &folder);
    }

    #[test]
    fn other_projects_are_told_apart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let try_note = |note: Value| {
            write(dir.path(), "project.json", note.to_string());
            return open(dir.path());
        };
        write(dir.path(), "a.mp4", "film");
        write(dir.path().parent().expect("parent"), "livewall-outside.mp4", "film");
        let film = try_note(json!({ "type": "video", "file": "a.mp4", "title": "Sea" }));
        assert!(
            matches!(film, Ok(Bundle::Film { file, project }) if file.ends_with("a.mp4") && project.title == "Sea")
        );
        assert!(matches!(
            try_note(json!({ "type": "video", "file": "../livewall-outside.mp4" })),
            Err(Error::Missing(_))
        ));
        assert!(matches!(try_note(json!({ "dependency": "5", "preset": {} })), Ok(Bundle::Preset(_))));
        assert!(matches!(try_note(json!({ "type": "web", "file": "gone.html" })), Err(Error::Missing(_))));
        assert!(matches!(try_note(json!({ "type": "application", "file": "a.exe" })), Err(Error::Unsupported(_))));
        assert!(open(&dir.path().join("nowhere")).is_err());
        std::fs::remove_file(dir.path().parent().expect("parent").join("livewall-outside.mp4")).expect("clean");
    }
}
