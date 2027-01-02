use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::Error;
use crate::package::{MAX_PACKAGE_BYTES, OnDisk, Package};

pub(crate) const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_PREVIEW_BYTES: usize = 32 * 1024 * 1024;

const LIGHTING: &str = "
#if LIGHTING
uniform vec4 g_LightPlaces[LIGHT_COUNT];
uniform vec4 g_LightColors[LIGHT_COUNT];
vec3 PerformLighting_V1(vec3 place, vec3 albedo, vec3 normal, vec3 view, vec3 tint, vec3 reflectance,
    float roughness, float metallic) {
    vec3 total = CAST3(0.0);
    for (int i = 0; i < LIGHT_COUNT; i++) {
        total += ComputePBRLightShadow(normal, g_LightPlaces[i].xyz - place, view, albedo, g_LightColors[i].rgb,
            g_LightPlaces[i].w, g_LightColors[i].w, tint, reflectance, roughness, metallic, 1.0);
    }
    return total;
}
#endif
";

enum Members {
    Memory(Package),
    Disk(OnDisk),
}

pub struct Files {
    package: Members,
    engine: Option<PathBuf>,
}

impl Files {
    pub fn new(package: Package, engine: Option<PathBuf>) -> Self {
        return Self { package: Members::Memory(package), engine };
    }

    pub(crate) fn open(path: &Path, engine: Option<PathBuf>) -> Result<Self, Error> {
        return Ok(Self { package: Members::Disk(OnDisk::open(path)?), engine });
    }

    pub(crate) fn names(&self) -> Box<dyn Iterator<Item = &str> + '_> {
        return match &self.package {
            Members::Memory(package) => Box::new(package.names()),
            Members::Disk(package) => Box::new(package.names()),
        };
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        return match &self.package {
            Members::Memory(package) => package.get(name).is_some(),
            Members::Disk(package) => package.contains(name),
        };
    }

    pub(crate) fn member(&self, name: &str, limit: usize) -> Result<Option<Cow<'_, [u8]>>, Error> {
        return match &self.package {
            Members::Disk(package) => Ok(package.read(name, limit)?.map(Cow::Owned)),
            Members::Memory(package) => match package.get(name) {
                Some(bytes) if bytes.len() > limit => Err(Error::Format("the scene member exceeds its size limit")),
                bytes => Ok(bytes.map(Cow::Borrowed)),
            },
        };
    }

    fn bytes_with_limit(&self, name: &str, limit: usize) -> Result<Cow<'_, [u8]>, Error> {
        if let Some(bytes) = self.member(name, limit)? {
            return Ok(bytes);
        }
        let file = self
            .engine
            .as_deref()
            .and_then(|root| inside_existing(root, name))
            .ok_or_else(|| Error::Missing(name.to_string()))?;
        return read_regular(&file, limit).map(Cow::Owned);
    }

    pub fn bytes(&self, name: &str) -> Option<Cow<'_, [u8]>> {
        return self.bytes_with_limit(name, MAX_PACKAGE_BYTES).ok();
    }

    pub fn text(&self, name: &str) -> Option<String> {
        return self.bytes_with_limit(name, MAX_DOCUMENT_BYTES).ok().map(|bytes| plain(&bytes));
    }

    pub fn json(&self, name: &str) -> Result<Value, Error> {
        let bytes = self.bytes_with_limit(name, MAX_DOCUMENT_BYTES)?;
        return Self::json_of(&bytes, name);
    }

    pub fn json_of(bytes: &[u8], name: &str) -> Result<Value, Error> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(Error::Format("the scene document exceeds the 16 MiB limit"));
        }
        let text = plain(bytes);
        return serde_json::from_str(&text)
            .or_else(|error| serde_json::from_str(&strict(&text)).map_err(|_| error))
            .map_err(|error| Error::Json(name.to_string(), error));
    }

    pub fn include(&self, name: &str) -> Option<String> {
        if name == "LightingV1" {
            return Some(LIGHTING.to_string());
        }
        return self.text(&format!("shaders/{name}"));
    }
}

/// Open only a regular file. `O_NONBLOCK` avoids hanging even if a hostile
/// project replaces a path with a FIFO between inspection and open.
pub(crate) fn open_regular(path: &Path) -> Result<File, Error> {
    if !path.metadata()?.is_file() {
        return Err(Error::Format("the scene member is not a regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Format("the scene member is not a regular file"));
    }
    return Ok(file);
}

pub(crate) fn read_limited(mut reader: impl Read, limit: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            return Ok(bytes);
        }
        if count > limit.saturating_sub(bytes.len()) {
            return Err(Error::Format("the scene member exceeds its size limit"));
        }
        let needed = bytes.len() + count;
        if needed > bytes.capacity() {
            let capacity = bytes.capacity().saturating_mul(2).max(needed).min(limit);
            bytes
                .try_reserve_exact(capacity - bytes.len())
                .map_err(|_| Error::Format("not enough memory for the scene"))?;
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
}

pub(crate) fn read_regular(path: &Path, limit: usize) -> Result<Vec<u8>, Error> {
    let file = open_regular(path)?;
    if file.metadata()?.len() > limit as u64 {
        return Err(Error::Format("the scene member exceeds its size limit"));
    }
    return read_limited(file, limit);
}

/// A copy that can be moved and deleted. The lock of the Finder, which a read-only file on a Windows disk has as well, stays
/// with the original.
pub fn copy(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::copy(from, to)?;
    return unlock(to);
}

pub fn unlock(path: &Path) -> io::Result<()> {
    let note = std::fs::symlink_metadata(path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::darwin::fs::MetadataExt;
        use std::os::unix::ffi::OsStrExt;
        const LOCKS: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND;
        if note.st_flags() & LOCKS != 0 {
            let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
            // SAFETY: the name stays alive for the whole call.
            if unsafe { libc::lchflags(name.as_ptr(), note.st_flags() & !LOCKS) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    let _ = note;
    return Ok(());
}

pub fn is_engine(folder: &Path) -> bool {
    return folder.join("shaders/common.h").is_file() && folder.join("materials/util/white.tex").is_file();
}

fn plain(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    return String::from_utf8_lossy(bytes).into_owned();
}

fn strict(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    let mut quoted = false;
    while let Some(letter) = letters.next() {
        if quoted {
            out.push(letter);
            match letter {
                '\\' => out.extend(letters.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match letter {
            '"' => {
                quoted = true;
                out.push(letter);
            }
            '/' if letters.peek() == Some(&'/') => while letters.next_if(|next| *next != '\n').is_some() {},
            '}' | ']' => {
                let kept = out.trim_end().trim_end_matches(',').len();
                out.truncate(kept);
                out.push(letter);
            }
            _ => out.push(letter),
        }
    }
    return out;
}

pub(crate) fn inside(root: &Path, name: &str) -> Option<PathBuf> {
    let name = PathBuf::from(name.replace('\\', "/"));
    let plain = name.components().all(|part| matches!(part, Component::Normal(_)));
    return (plain && !name.to_string_lossy().contains(':')).then(|| root.join(name));
}

/// Resolve a project member only if its canonical path still belongs to the
/// selected tree. Lexical traversal checks alone do not catch symlinked parents.
pub(crate) fn contained_existing(root: &Path, path: &Path) -> Option<PathBuf> {
    let root = if root.as_os_str().is_empty() { Path::new(".") } else { root }.canonicalize().ok()?;
    let path = path.canonicalize().ok()?;
    return (path != root && path.starts_with(root)).then_some(path);
}

pub(crate) fn inside_existing(root: &Path, name: &str) -> Option<PathBuf> {
    return contained_existing(root, &inside(root, name)?);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::pack;

    fn files(root: &Path) -> Files {
        let bytes = pack(&[("scene.json", b"\xef\xbb\xbf{\"a\":1}"), ("shaders/own.h", b"own")]).expect("pack");
        return Files::new(Package::parse(bytes).expect("package"), Some(root.to_path_buf()));
    }

    #[cfg(unix)]
    #[test]
    fn existing_members_cannot_escape_through_file_or_directory_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (root, outside) = (dir.path().join("project"), dir.path().join("outside"));
        std::fs::create_dir_all(root.join("media")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(root.join("media/inside"), "inside").unwrap();
        std::fs::write(outside.join("file"), "outside").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("file"), root.join("linked-file")).unwrap();
        std::os::unix::fs::symlink(root.join("media"), root.join("safe-alias")).unwrap();
        assert!(inside_existing(&root, "linked-dir/file").is_none());
        assert!(inside_existing(&root, "linked-file").is_none());
        assert!(inside_existing(&root, "../outside/file").is_none());
        assert_eq!(inside_existing(&root, "safe-alias/inside"), root.join("media/inside").canonicalize().ok());
    }

    #[test]
    fn regular_reads_are_bounded_and_reject_nonfiles() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("member");
        std::fs::write(&file, b"12345").unwrap();
        assert_eq!(read_regular(&file, 5).unwrap(), b"12345");
        assert!(read_regular(&file, 4).is_err());
        assert!(read_regular(dir.path(), 5).is_err());
        assert!(read_limited(&b"12345"[..], 4).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn fifo_is_rejected_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("member");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(read_regular(&path, 4).is_err());
        });
        assert!(receive.recv_timeout(std::time::Duration::from_secs(2)).unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_copy_of_a_locked_file_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let (file, own) = (dir.path().join("a.png"), dir.path().join("own.png"));
        std::fs::write(&file, "picture").unwrap();
        for lock in ["uchg", "uappnd"] {
            assert!(std::process::Command::new("/usr/bin/chflags").arg(lock).arg(&file).status().unwrap().success());
            copy(&file, &own).unwrap();
            std::fs::remove_file(&own).unwrap();
            assert!(std::fs::remove_file(&file).is_err(), "the original stays as it was: {lock}");
            unlock(&file).unwrap();
        }
        std::fs::remove_file(&file).unwrap();
        assert!(unlock(&file).is_err());
    }

    #[test]
    fn the_package_wins_over_the_engine() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("shaders")).expect("folder");
        std::fs::write(dir.path().join("shaders/own.h"), "engine").expect("write");
        std::fs::write(dir.path().join("shaders/common.h"), "common").expect("write");
        let files = files(dir.path());
        assert_eq!(files.include("own.h").as_deref(), Some("own"));
        assert_eq!(files.include("common.h").as_deref(), Some("common"));
        assert_eq!(files.include("gone.h"), None);
        assert_eq!(files.json("scene.json").expect("json")["a"], 1);
        assert!(matches!(files.json("gone.json"), Err(Error::Missing(_))));
    }

    #[test]
    fn runtime_packages_load_only_the_requested_range_and_refuse_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assets.pkg");
        let bytes = pack(&[("a", b"first"), ("A", b"last"), ("b", b"unused")]).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let files = Files::open(&path, None).unwrap();
        assert!(matches!(files.package, Members::Disk(_)));
        assert_eq!(files.member("a", 4).unwrap().as_deref(), Some(&b"last"[..]));
        assert!(files.member("b", 1).is_err());
        assert!(files.member("missing", 4).unwrap().is_none());
        std::fs::write(&path, b"changed").unwrap();
        assert!(files.member("a", 4).is_err());
    }

    #[test]
    fn small_mistakes_in_json_are_forgiven() {
        let text = "{\"a\": [1, 2, ], // note\n \"b\": \"x, ] // y\", }";
        let value: Value = serde_json::from_str(&strict(text)).expect("json");
        assert_eq!(value, serde_json::json!({ "a": [1, 2], "b": "x, ] // y" }));
    }

    #[test]
    fn names_never_leave_the_engine_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("engine");
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(dir.path().join("secret.txt"), "secret").expect("write");
        let files = files(&root);
        for name in
            ["../secret.txt", "..\\secret.txt", "a/../../secret.txt", "/etc/passwd", "C:/secret.txt", "C:secret"]
        {
            assert!(files.bytes(name).is_none(), "{name}");
        }
    }
}
