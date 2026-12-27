use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::Error;
use crate::package::Package;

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

pub struct Files {
    package: Package,
    engine: Option<PathBuf>,
}

impl Files {
    pub fn new(package: Package, engine: Option<PathBuf>) -> Self {
        return Self { package, engine };
    }

    pub fn package(&self) -> &Package {
        return &self.package;
    }

    pub fn bytes(&self, name: &str) -> Option<Cow<'_, [u8]>> {
        if let Some(bytes) = self.package.get(name) {
            return Some(Cow::Borrowed(bytes));
        }
        let file = inside_existing(self.engine.as_deref()?, name)?;
        return std::fs::read(file).ok().map(Cow::Owned);
    }

    pub fn text(&self, name: &str) -> Option<String> {
        return self.bytes(name).map(|bytes| plain(&bytes));
    }

    pub fn json(&self, name: &str) -> Result<Value, Error> {
        let bytes = self.bytes(name).ok_or_else(|| Error::Missing(name.to_string()))?;
        return Self::json_of(&bytes, name);
    }

    pub fn json_of(bytes: &[u8], name: &str) -> Result<Value, Error> {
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
