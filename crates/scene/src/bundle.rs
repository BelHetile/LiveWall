use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::package::{self, Package};
use crate::project::{Kind, Project, inside};
use crate::{Error, json};

pub const COVER: &str = ".livewall-cover";
const MAX_FILES: usize = 50_000;
const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Installed {
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

#[derive(Default)]
struct Tally {
    files: usize,
    bytes: u64,
}

pub fn install(
    source: &Path,
    project: &Project,
    base: Option<(&Path, &Project)>,
    dest: &Path,
) -> Result<Installed, Error> {
    let result = fill(source, project, base, dest);
    if result.is_err() {
        let _ = fs::remove_dir_all(dest);
    }
    return result;
}

fn fill(
    source: &Path,
    project: &Project,
    base: Option<(&Path, &Project)>,
    dest: &Path,
) -> Result<Installed, Error> {
    let mut tally = Tally::default();
    let (root, main) = base.unwrap_or((source, project));
    let size = check(root, main)?;
    copy(root, dest, 0, &mut tally)?;
    if base.is_some() {
        let files = source.join("files");
        if files.is_dir() && !files.is_symlink() {
            copy(&files, &dest.join("files"), 1, &mut tally)?;
        }
    }
    let cover = picture(source, project).or_else(|| picture(root, main));
    if let Some(cover) = cover {
        fs::copy(cover, dest.join(COVER))?;
    }
    return Ok(Installed {
        width: size.0,
        height: size.1,
        bytes: tally.bytes,
    });
}

fn picture(dir: &Path, project: &Project) -> Option<PathBuf> {
    return project
        .preview
        .as_deref()
        .and_then(|name| inside(dir, name).ok())
        .filter(|path| path.is_file());
}

fn check(dir: &Path, project: &Project) -> Result<(u32, u32), Error> {
    if project.kind != Kind::Scene {
        inside(dir, &project.file)?;
        return Ok((0, 0));
    }
    let packed = Path::new(&project.file)
        .extension()
        .is_none_or(|extension| extension.eq_ignore_ascii_case("pkg"));
    let name = if packed { "scene.json" } else { &project.file };
    let bytes = match package::find(dir, &project.file) {
        Some(path) => {
            let package = Package::open(&path)?;
            let name = if package.contains(name) {
                name
            } else {
                "scene.json"
            };
            package.read(name)?
        }
        None => fs::read(inside(dir, name)?)?,
    };
    return Ok(canvas(&json::parse::<Value>(&bytes)?));
}

fn canvas(scene: &Value) -> (u32, u32) {
    let side = |name: &str| {
        return scene
            .pointer(&format!("/general/orthogonalprojection/{name}"))
            .and_then(Value::as_u64)
            .and_then(|side| u32::try_from(side).ok())
            .unwrap_or(0);
    };
    return (side("width"), side("height"));
}

fn copy(from: &Path, to: &Path, depth: usize, tally: &mut Tally) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        return Err(Error::TooBig);
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy(&entry.path(), &to.join(name), depth + 1, tally)?;
        } else if kind.is_file() {
            tally.files += 1;
            tally.bytes += entry.metadata()?.len();
            if tally.files > MAX_FILES || tally.bytes > MAX_BYTES {
                return Err(Error::TooBig);
            }
            fs::copy(entry.path(), to.join(name))?;
        }
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::build;

    fn folder(root: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let dir = root.join(name);
        for (file, data) in files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            fs::write(path, data).expect("file");
        }
        return dir;
    }

    #[test]
    fn a_scene_keeps_its_files_size_and_cover() {
        let root = tempfile::tempdir().expect("dir");
        let scene = br#"{"general":{"orthogonalprojection":{"width":1920,"height":1080}}}"#;
        let source = folder(
            root.path(),
            "a",
            &[
                (
                    "project.json",
                    br#"{"type":"scene","file":"scene.json","preview":"p.jpg"}"#,
                ),
                ("scene.pkg", &build(&[("scene.json", scene)])),
                ("p.jpg", b"picture"),
                (".DepotDownloader/junk", b"junk"),
            ],
        );
        let project = Project::read(&source).expect("project");
        let dest = root.path().join("dest");
        let installed = install(&source, &project, None, &dest).expect("install");
        assert_eq!((installed.width, installed.height), (1920, 1080));
        assert_eq!(fs::read(dest.join(COVER)).expect("cover"), b"picture");
        assert!(dest.join("scene.pkg").exists());
        assert!(!dest.join(".DepotDownloader").exists());
    }

    #[test]
    fn a_preset_is_laid_over_its_base() {
        let root = tempfile::tempdir().expect("dir");
        let base = folder(
            root.path(),
            "base",
            &[
                (
                    "project.json",
                    br#"{"type":"web","file":"index.html","preview":"p.jpg"}"#,
                ),
                ("index.html", b"page"),
                ("p.jpg", b"base"),
            ],
        );
        let preset = folder(
            root.path(),
            "preset",
            &[
                (
                    "project.json",
                    br#"{"dependency":"1","preset":{},"preview":"q.gif"}"#,
                ),
                ("files/a.gif", b"mine"),
                ("q.gif", b"preset"),
            ],
        );
        let main = Project::read(&base).expect("base");
        let project = Project::read(&preset).expect("preset");
        let dest = root.path().join("dest");
        install(&preset, &project, Some((&base, &main)), &dest).expect("install");
        assert_eq!(fs::read(dest.join("index.html")).expect("page"), b"page");
        assert_eq!(fs::read(dest.join("files/a.gif")).expect("file"), b"mine");
        assert_eq!(fs::read(dest.join(COVER)).expect("cover"), b"preset");
        assert_eq!(Project::read(&dest).expect("project").kind, Kind::Web);
    }

    #[test]
    fn a_refused_wallpaper_leaves_nothing_behind() {
        let root = tempfile::tempdir().expect("dir");
        fs::write(root.path().join("secret"), b"").expect("secret");
        let dest = root.path().join("dest");
        for file in ["../secret", "gone.html"] {
            let text = format!(r#"{{"type":"web","file":"{file}"}}"#);
            let source = folder(root.path(), "a", &[("project.json", text.as_bytes())]);
            let project = Project::read(&source).expect("project");
            assert!(install(&source, &project, None, &dest).is_err(), "{file}");
            assert!(!dest.exists());
        }
    }
}
