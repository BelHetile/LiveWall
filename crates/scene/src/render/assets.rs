use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::package::{self, Package};
use crate::project::Project;
use crate::render::error::{RenderError, Result};

const MAX_ASSET: u64 = 1024 * 1024 * 1024;

#[derive(Clone)]
pub struct SceneAssetSource {
    package: Option<Arc<Package>>,
    dir: Option<PathBuf>,
    shared: Option<PathBuf>,
    file: String,
    defaults: BTreeMap<String, Value>,
    overrides: BTreeMap<String, Value>,
    property_kinds: BTreeMap<String, String>,
    storage: Option<String>,
    files: Option<PathBuf>,
}

fn value_is_int_like(value: &Value) -> bool {
    return match value {
        Value::Number(number) => {
            number.as_i64().is_some() || number.as_f64().is_some_and(|v| v.fract() == 0.0)
        }
        Value::String(text) => {
            let trimmed = text.trim();
            !trimmed.is_empty()
                && trimmed
                    .strip_prefix('-')
                    .unwrap_or(trimmed)
                    .bytes()
                    .all(|b| b.is_ascii_digit())
        }
        _ => false,
    };
}

impl SceneAssetSource {
    pub fn open(dir: &Path, shared: Option<&Path>) -> Result<Self> {
        let failed = |error: crate::Error| RenderError::SceneAsset(error.to_string());
        let project = Project::read(dir).map_err(failed)?;
        let package = package::find(dir, &project.file)
            .map(|path| Package::open(&path))
            .transpose()
            .map_err(failed)?;
        return Ok(Self {
            package: package.map(Arc::new),
            dir: Some(dir.to_path_buf()),
            shared: shared.filter(|dir| dir.is_dir()).map(Path::to_path_buf),
            file: project.file,
            defaults: project
                .properties
                .iter()
                .filter(|(_, property)| !property.value.is_null())
                .map(|(name, property)| (name.clone(), property.value.clone()))
                .collect(),
            overrides: BTreeMap::new(),
            property_kinds: project
                .properties
                .into_iter()
                .map(|(name, property)| {
                    let kind = property.kind.trim().to_ascii_lowercase();
                    let kind = if kind == "combo" {
                        if property.options.is_empty() {
                            "combo-any".to_string()
                        } else if property
                            .options
                            .iter()
                            .all(|choice| value_is_int_like(&choice.value))
                        {
                            "combo-int".to_string()
                        } else {
                            "combo-str".to_string()
                        }
                    } else {
                        kind
                    };
                    return (name, kind);
                })
                .collect(),
            storage: None,
            files: None,
        });
    }

    #[cfg(test)]
    pub fn from_parts(
        package: Option<Package>,
        dir: Option<PathBuf>,
        shared: Option<PathBuf>,
    ) -> Self {
        return Self {
            package: package.map(Arc::new),
            dir,
            shared,
            file: String::new(),
            defaults: BTreeMap::new(),
            overrides: BTreeMap::new(),
            property_kinds: BTreeMap::new(),
            storage: None,
            files: None,
        };
    }

    pub fn with_user_property_overrides(mut self, overrides: BTreeMap<String, Value>) -> Self {
        self.overrides = overrides;
        return self;
    }

    pub fn with_property_files(mut self, dir: PathBuf) -> Self {
        self.files = Some(dir);
        return self;
    }

    pub fn with_saved_storage(mut self, storage: Option<String>) -> Self {
        self.storage = storage;
        return self;
    }

    pub fn saved_storage(&self) -> Option<&str> {
        return self.storage.as_deref();
    }

    pub fn load_user_property_defaults(&self) -> BTreeMap<String, Value> {
        let mut properties = self.defaults.clone();
        properties.extend(self.overrides.clone());
        return properties;
    }

    pub fn load_project_property_defaults(&self) -> BTreeMap<String, Value> {
        return self.defaults.clone();
    }

    pub fn property_kinds(&self) -> &BTreeMap<String, String> {
        return &self.property_kinds;
    }

    pub fn read_bytes(&self, virtual_path: &str) -> Option<Vec<u8>> {
        let name = normalize_virtual_path(virtual_path)?;
        if let Some(package) = &self.package
            && package.contains(&name)
        {
            return package.read(&name).ok();
        }
        let file = self.loose_file(&name)?;
        if fs::metadata(&file).ok()?.len() > MAX_ASSET {
            return None;
        }
        return fs::read(file).ok();
    }

    pub fn read_text(&self, virtual_path: &str) -> Option<String> {
        let bytes = self.read_bytes(virtual_path)?;
        let text = String::from_utf8_lossy(&bytes);
        return Some(text.trim_start_matches('\u{feff}').to_string());
    }

    pub fn read_scene_json(&self) -> Option<String> {
        let own = Some(self.file.as_str()).filter(|file| is_json(file));
        if let Some(text) = own.and_then(|file| self.read_text(file)) {
            return Some(text);
        }
        if let Some(text) = self.read_text("scene.json") {
            return Some(text);
        }
        let name = self.package.as_ref()?.names().find(|name| {
            return !name.contains('/') && is_json(name) && *name != "project.json";
        })?;
        return self.read_text(name);
    }

    pub fn read_shader_include(&self, include_name: &str) -> Option<String> {
        let clean = normalize_virtual_path(include_name.trim())?;
        return [format!("shaders/{clean}"), clean.clone()]
            .iter()
            .find_map(|candidate| self.read_text(candidate))
            .or_else(|| self.read_from_effects(&clean));
    }

    pub fn has_project_shader(&self, shader_name: &str) -> bool {
        let Some(name) = normalize_virtual_path(shader_name.trim()) else {
            return false;
        };
        let base = name.trim_end_matches(".vert").trim_end_matches(".frag");
        return [
            format!("shaders/{base}"),
            format!("shaders/effects/{base}"),
            base.to_string(),
        ]
        .iter()
        .any(|prefix| {
            return ["vert", "frag"].iter().all(|stage| {
                let name = format!("{prefix}.{stage}");
                return self
                    .package
                    .as_ref()
                    .is_some_and(|package| package.contains(&name))
                    || self
                        .dir
                        .as_ref()
                        .is_some_and(|dir| dir.join(&name).is_file());
            });
        });
    }

    pub fn read_shader_pair(&self, shader_name: &str) -> Option<(String, String)> {
        let clean = normalize_virtual_path(shader_name.trim())?;
        let base = clean
            .strip_suffix(".vert")
            .or_else(|| clean.strip_suffix(".frag"))
            .unwrap_or(&clean);
        for prefix in [
            format!("shaders/{base}"),
            base.to_string(),
            format!("effects/{base}"),
        ] {
            let vertex = self.read_text(&format!("{prefix}.vert"));
            let fragment = self.read_text(&format!("{prefix}.frag"));
            if let (Some(vertex), Some(fragment)) = (vertex, fragment) {
                return Some((vertex, fragment));
            }
        }
        return Some((
            self.read_from_effects(&format!("{base}.vert"))?,
            self.read_from_effects(&format!("{base}.frag"))?,
        ));
    }

    pub fn read_effect_material_text(&self, effect_file: &str, mat_path: &str) -> Option<String> {
        if let Some(text) = self.read_text(mat_path) {
            return Some(text);
        }
        let effect = normalize_virtual_path(effect_file)?;
        let (dir, _) = effect.rsplit_once('/')?;
        return self.read_text(&format!("{dir}/{mat_path}"));
    }

    pub fn read_texture_bytes(&self, tex_ref: &str) -> Option<(String, Vec<u8>)> {
        return texture_candidates(tex_ref)
            .into_iter()
            .find_map(|candidate| {
                return self.read_bytes(&candidate).map(|bytes| (candidate, bytes));
            });
    }

    pub fn resolve_texture_path(&self, tex_ref: &str) -> Option<String> {
        return texture_candidates(tex_ref).into_iter().find(|candidate| {
            return normalize_virtual_path(candidate).is_some_and(|name| {
                return self
                    .package
                    .as_ref()
                    .is_some_and(|package| package.contains(&name))
                    || self.loose_file(&name).is_some();
            });
        });
    }

    fn loose_file(&self, name: &str) -> Option<PathBuf> {
        return [&self.dir, &self.shared, &self.files]
            .into_iter()
            .flatten()
            .map(|dir| dir.join(name))
            .find(|file| file.is_file());
    }

    fn read_from_effects(&self, name: &str) -> Option<String> {
        let effects = fs::read_dir(self.shared.as_ref()?.join("effects")).ok()?;
        let text = effects.flatten().find_map(|effect| {
            return fs::read_to_string(effect.path().join("shaders").join(name)).ok();
        })?;
        return Some(text.trim_start_matches('\u{feff}').to_string());
    }
}

fn is_json(name: &str) -> bool {
    return Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
}

fn texture_candidates(tex_ref: &str) -> Vec<String> {
    let raw = tex_ref.trim_matches(['\r', '\n', '\t']).replace('\\', "/");
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("_rt_") || trimmed.starts_with("_alias_") {
        return Vec::new();
    }
    let mut candidates = Vec::with_capacity(6);
    for name in [raw.as_str(), trimmed] {
        let lower = name.to_ascii_lowercase();
        if lower.trim_end_matches(".tex") == lower {
            candidates.push(format!("materials/{name}.tex"));
            candidates.push(format!("{name}.tex"));
            candidates.push(name.to_string());
        } else {
            candidates.push(name.to_string());
            candidates.push(format!("materials/{name}"));
        }
        if trimmed == raw {
            break;
        }
    }
    return candidates;
}

pub fn normalize_virtual_path(path: &str) -> Option<String> {
    let path = path.trim_matches(['\r', '\n', '\t']).replace('\\', "/");
    if path.trim().is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part if part.contains(':') => return None,
            part => parts.push(part),
        }
    }
    return (!parts.is_empty()).then(|| parts.join("/"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::stored;

    #[test]
    fn package_files_win_and_paths_stay_inside() {
        let package = stored(&[
            ("scene.json", br#"{"objects":[]}"#),
            ("materials/bg.tex", b"TEXDATA"),
        ]);
        let source = SceneAssetSource::from_parts(Some(package), None, None);
        assert_eq!(
            source.read_text("SCENE.JSON").as_deref(),
            Some(r#"{"objects":[]}"#)
        );
        assert_eq!(
            source.read_texture_bytes("bg"),
            Some(("materials/bg.tex".into(), b"TEXDATA".to_vec()))
        );
        assert_eq!(
            source.resolve_texture_path("bg").as_deref(),
            Some("materials/bg.tex")
        );
        assert_eq!(source.resolve_texture_path("missing"), None);
        assert_eq!(source.resolve_texture_path("../secret"), None);
        for name in ["../secret.txt", "C:/Windows/win.ini", "a/../../b"] {
            assert!(source.read_bytes(name).is_none(), "{name}");
            assert!(source.read_shader_include(name).is_none(), "{name}");
        }
    }

    #[test]
    fn packages_named_after_the_project_are_found() {
        let dir = tempfile::tempdir().expect("dir");
        fs::write(
            dir.path().join("project.json"),
            r#"{"type":"scene","file":"gifscene.json"}"#,
        )
        .expect("project");
        fs::write(
            dir.path().join("gifscene.pkg"),
            crate::package::build(&[("gifscene.json", br#"{"objects":[]}"#)]),
        )
        .expect("package");
        let source = SceneAssetSource::open(dir.path(), None).expect("open");
        assert_eq!(
            source.read_scene_json().as_deref(),
            Some(r#"{"objects":[]}"#)
        );
    }

    #[test]
    fn spaces_in_names_are_kept() {
        let package = stored(&[
            ("models/Layer Name .json", b"{}"),
            ("materials/Layer Name .tex", b"SPACED"),
        ]);
        let source = SceneAssetSource::from_parts(Some(package), None, None);
        assert!(source.read_text("models/Layer Name .json").is_some());
        assert_eq!(
            source.read_texture_bytes("Layer Name "),
            Some(("materials/Layer Name .tex".into(), b"SPACED".to_vec()))
        );
    }

    #[test]
    fn combo_property_kinds_follow_their_option_values() {
        let dir = tempfile::tempdir().expect("dir");
        fs::write(
            dir.path().join("project.json"),
            r#"{
                "type": "scene",
                "file": "scene.json",
                "general": {
                    "properties": {
                        "int_combo": { "type": "combo", "value": "0", "options": [{"value": "0"}, {"value": "2"}] },
                        "str_combo": { "type": "combo", "value": "a", "options": [{"value": "a"}, {"value": "b"}] },
                        "any_combo": { "type": "combo", "value": "3" },
                        "tint": { "type": "color", "value": "1 0.5 0.25" },
                        "speed": { "type": "slider", "value": 1 }
                    }
                }
            }"#,
        )
        .expect("project");
        let source = SceneAssetSource::open(dir.path(), None).expect("open");
        assert_eq!(
            source.property_kinds().get("int_combo").map(String::as_str),
            Some("combo-int")
        );
        assert_eq!(
            source.property_kinds().get("str_combo").map(String::as_str),
            Some("combo-str")
        );
        assert_eq!(
            source.property_kinds().get("any_combo").map(String::as_str),
            Some("combo-any")
        );
        assert_eq!(
            source.property_kinds().get("tint").map(String::as_str),
            Some("color")
        );
        assert_eq!(
            source.property_kinds().get("speed").map(String::as_str),
            Some("slider")
        );
        let source = source
            .with_user_property_overrides(BTreeMap::from([("speed".to_string(), Value::from(2))]));
        let project_defaults = source.load_project_property_defaults();
        assert_eq!(project_defaults.get("speed"), Some(&Value::from(1)));
        let defaults = source.load_user_property_defaults();
        assert_eq!(defaults.get("speed"), Some(&Value::from(2)));
        assert_eq!(
            defaults.get("tint"),
            Some(&Value::String("1 0.5 0.25".into()))
        );
    }
}
