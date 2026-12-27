use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::Value;

use crate::Error;
use crate::document::{Content, Document};
use crate::files::{Files, contained_existing, inside, inside_existing};
use crate::package::{self, Package};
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
    return folder.join(PROJECT).is_file();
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
    let project_file = inside_existing(folder, PROJECT).ok_or_else(|| Error::Missing(PROJECT.to_string()))?;
    let note = std::fs::read(project_file).map_err(|_| Error::Missing(PROJECT.to_string()))?;
    let project = Project::parse(&note).ok_or(Error::Format("project.json is damaged"))?;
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
    let note = std::fs::read(inside_existing(base, PROJECT).ok_or_else(|| Error::Missing(PROJECT.to_string()))?)?;
    if Project::parse(&note).is_some_and(|base| base.base.is_some()) {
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
    let preview = project.preview.as_deref().and_then(|name| std::fs::read(inside_existing(folder, name)?).ok());
    if let (Some(name), Some(preview)) = (&packed.project.preview, preview) {
        packed.bytes = Package::parse(packed.bytes)?.extended(&[(name, &preview)])?;
    }
    packed.project.title.clone_from(&project.title);
    packed.project.workshop.clone_from(&project.workshop);
    return Ok(Bundle::Scene(packed));
}

// Every file of a project by its name inside. Notes of tools and other hidden files stay out.
fn walk(folder: &Path) -> Result<Vec<(String, PathBuf)>, Error> {
    let mut found = Vec::new();
    let mut waiting = vec![(folder.to_path_buf(), String::new(), 0)];
    while let Some((place, prefix, depth)) = waiting.pop() {
        for entry in std::fs::read_dir(place)?.flatten() {
            let (name, kind) = (entry.file_name().to_string_lossy().into_owned(), entry.file_type()?);
            if name.starts_with('.') || depth > MAX_DEPTH {
                continue;
            }
            if kind.is_dir() {
                waiting.push((entry.path(), format!("{prefix}{name}/"), depth + 1));
            } else if kind.is_file() {
                found.push((format!("{prefix}{name}"), entry.path()));
            }
        }
        if found.len() > MAX_FILES {
            return Err(Error::Format("the folder has too many files"));
        }
    }
    return Ok(found);
}

pub fn weight(folder: &Path) -> u64 {
    let sizes = walk(folder).unwrap_or_default();
    return sizes.iter().filter_map(|(_, path)| path.metadata().ok()).map(|note| note.len()).sum();
}

pub fn keep(page: &Page, target: &Path) -> Result<(), Error> {
    for (name, source) in walk(&page.folder)? {
        let copy = target.join(name);
        std::fs::create_dir_all(copy.parent().unwrap_or(target))?;
        std::fs::copy(source, copy)?;
    }
    let shown = page.project.preview.as_deref().and_then(|name| inside(target, name));
    if let (Some(preview), Some(shown)) = (&page.preview, shown) {
        std::fs::copy(preview, shown)?;
    }
    return Ok(());
}

pub fn cover(path: &Path) -> Result<Cover, Error> {
    if path.is_dir() {
        let note = inside_existing(path, PROJECT).ok_or_else(|| Error::Missing(PROJECT.to_string()))?;
        let project = Project::parse(&std::fs::read(note)?).unwrap_or_default();
        let preview = project.preview.as_deref().and_then(|name| std::fs::read(inside_existing(path, name)?).ok());
        return Ok(Cover { project, preview });
    }
    let project = match package::read_one(path, PROJECT) {
        Ok(note) => Project::parse(&note).unwrap_or_default(),
        Err(Error::Missing(_)) => Project::default(),
        Err(error) => return Err(error),
    };
    let preview = project.preview.as_deref().and_then(|name| package::read_one(path, name).ok());
    return Ok(Cover { project, preview });
}

pub fn load(path: &Path, engine: Option<PathBuf>) -> Result<Opened, Error> {
    let package = Package::open(path)?;
    let project = package.get(PROJECT).and_then(Project::parse).unwrap_or_default();
    let (_, document) = read(&package, &project)?;
    return Ok(Opened { files: Files::new(package, engine), document, project });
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

fn read(package: &Package, project: &Project) -> Result<(String, Document), Error> {
    let named = [project.file.as_str(), SCENE].into_iter().find(|name| package.get(name).is_some());
    let alone = || {
        let mut top = package.names().filter(|name| !name.contains('/') && *name != PROJECT);
        return top.find(|name| Path::new(name).extension().is_some_and(|extension| extension == "json"));
    };
    let name = named.or_else(alone).ok_or_else(|| Error::Missing(SCENE.to_string()))?.to_string();
    let json = Files::json_of(package.get(&name).unwrap_or_default(), &name)?;
    return Ok((name, Document::parse(&json)));
}

fn packed(package: Package, folder: &Path) -> Result<Packed, Error> {
    let own = package.get(PROJECT).map(<[u8]>::to_vec);
    let note = own.clone().or_else(|| std::fs::read(inside_existing(folder, PROJECT)?).ok()).unwrap_or_default();
    let mut project = Project::parse(&note).unwrap_or_default();
    let (file, document) = read(&package, &project)?;
    if own.is_none() && !project.file.is_empty() && !project.file.eq_ignore_ascii_case(&file) {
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
    let preview = project.preview.clone().and_then(|name| {
        let bytes = std::fs::read(inside_existing(folder, &name)?).ok()?;
        return Some((name, bytes));
    });
    let mut extra: Vec<(&str, &[u8])> = Vec::new();
    if own.is_none() && !project.file.is_empty() {
        extra.push((PROJECT, &note));
        extra.extend(preview.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())));
    }
    let bytes = if extra.is_empty() { package.into_bytes() } else { package.extended(&extra)? };
    return Ok(Packed { bytes, project, chosen: BTreeMap::new(), size, sound });
}

fn gather(folder: &Path) -> Result<Package, Error> {
    let mut found = Vec::new();
    for (name, path) in walk(folder)?.into_iter().filter(|(name, _)| !name.eq_ignore_ascii_case(PROJECT)) {
        found.push((name, std::fs::read(path)?));
    }
    let files: Vec<(&str, &[u8])> = found.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    return Package::parse(package::pack(&files)?);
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
