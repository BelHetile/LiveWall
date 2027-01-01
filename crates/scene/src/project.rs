use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::doc::flex;
use crate::{Error, json};

pub const PROJECT: &str = "project.json";
const MAX_PROJECT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Scene,
    Web,
    Video,
    Preset,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub kind: Kind,
    pub title: Option<String>,
    pub file: String,
    pub preview: Option<String>,
    pub workshop: Option<u64>,
    pub base: Option<u64>,
    pub preset: BTreeMap<String, Value>,
    pub properties: BTreeMap<String, Property>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Property {
    #[serde(default, deserialize_with = "flex::i32_or_default")]
    pub order: i32,
    #[serde(default, deserialize_with = "flex::string_or_default")]
    pub text: String,
    #[serde(rename = "type", default, deserialize_with = "flex::string_or_default")]
    pub kind: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default, deserialize_with = "flex::opt_string")]
    pub condition: Option<String>,
    #[serde(default, deserialize_with = "flex::opt_f64")]
    pub min: Option<f64>,
    #[serde(default, deserialize_with = "flex::opt_f64")]
    pub max: Option<f64>,
    #[serde(default, deserialize_with = "flex::opt_f64")]
    pub step: Option<f64>,
    #[serde(default, deserialize_with = "flex::vec_lenient")]
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Choice {
    #[serde(default, deserialize_with = "flex::string_or_default")]
    pub label: String,
    #[serde(default)]
    pub value: Value,
}

impl Project {
    pub fn read(dir: &Path) -> Result<Self, Error> {
        let path = inside(dir, PROJECT)?;
        if fs::metadata(&path)?.len() > MAX_PROJECT {
            return Err(Error::TooBig);
        }
        let mut project = Self::parse(&json::parse::<Value>(&fs::read(path)?)?)?;
        if project.workshop.is_none() {
            project.workshop = dir
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| name.len() >= 8)
                .and_then(|name| name.parse().ok());
        }
        return Ok(project);
    }

    fn parse(value: &Value) -> Result<Self, Error> {
        let text = |name: &str| {
            return value
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(ToString::to_string);
        };
        let file = text("file").unwrap_or_default();
        let base = number(value.get("dependency"));
        let preset = value.get("preset").and_then(Value::as_object);
        let named = text("type").map(|name| name.to_ascii_lowercase());
        let kind = match named.as_deref() {
            Some("scene") => Kind::Scene,
            Some("web") => Kind::Web,
            Some("video") => Kind::Video,
            Some("preset") => Kind::Preset,
            Some("application") => return Err(Error::Application),
            Some(other) => return Err(Error::UnknownType(other.to_string())),
            None if preset.is_some() || base.is_some() => Kind::Preset,
            None => by_extension(&file)?,
        };
        return Ok(Self {
            kind,
            title: text("title"),
            file,
            preview: text("preview"),
            workshop: number(value.get("workshopid")),
            base,
            preset: preset
                .into_iter()
                .flatten()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            properties: ["/general/properties", "/properties"]
                .iter()
                .filter_map(|path| value.pointer(path)?.as_object())
                .find(|properties| !properties.is_empty())
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| {
                    let property = serde_json::from_value(value.clone()).ok()?;
                    return Some((name.clone(), property));
                })
                .collect(),
        });
    }
}

fn by_extension(file: &str) -> Result<Kind, Error> {
    let extension = Path::new(file)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    return match extension.as_str() {
        "json" | "pkg" => Ok(Kind::Scene),
        "html" | "htm" => Ok(Kind::Web),
        "mp4" | "webm" | "mkv" | "mov" | "m4v" => Ok(Kind::Video),
        "exe" => Err(Error::Application),
        _ => Err(Error::UnknownType(file.to_string())),
    };
}

fn number(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    return value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|id| *id != 0);
}

pub fn inside(dir: &Path, name: &str) -> Result<PathBuf, Error> {
    let name = name.replace('\\', "/");
    let relative = Path::new(&name);
    let plain = !name.is_empty()
        && name.as_bytes().get(1).is_none_or(|byte| *byte != b':')
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !plain {
        return Err(Error::UnsafePath(name));
    }
    let path = dir
        .join(relative)
        .canonicalize()
        .map_err(|_| Error::Missing(name.clone()))?;
    if !path.starts_with(dir.canonicalize()?) {
        return Err(Error::UnsafePath(name));
    }
    return Ok(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_types_in_any_case_and_infers_missing_ones() {
        let kind = |value: Value| Project::parse(&value).map(|project| project.kind);
        assert_eq!(
            kind(json!({ "type": "Scene" })).expect("scene"),
            Kind::Scene
        );
        assert_eq!(kind(json!({ "type": "web" })).expect("web"), Kind::Web);
        assert_eq!(
            kind(json!({ "file": "a.MP4" })).expect("video"),
            Kind::Video
        );
        assert_eq!(
            kind(json!({ "dependency": "12" })).expect("preset"),
            Kind::Preset
        );
        assert!(matches!(
            kind(json!({ "type": "Application" })),
            Err(Error::Application)
        ));
        assert!(matches!(kind(json!({})), Err(Error::UnknownType(_))));
        assert!(matches!(kind(json!([1])), Err(Error::UnknownType(_))));
    }

    #[test]
    fn preset_values_skip_empty_ones() {
        let project = Project::parse(&json!({
            "dependency": "3122339805",
            "preset": { "rate": 100, "_d0": null }
        }))
        .expect("preset");
        assert_eq!(project.base, Some(3_122_339_805));
        assert_eq!(
            project.preset,
            BTreeMap::from([("rate".into(), json!(100))])
        );
    }

    #[test]
    fn paths_stay_inside_the_folder() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path().join("item");
        fs::create_dir_all(root.join("sub")).expect("folders");
        fs::write(root.join("sub/a.html"), b"").expect("file");
        fs::write(dir.path().join("secret"), b"").expect("secret");
        std::os::unix::fs::symlink(dir.path().join("secret"), root.join("link")).expect("link");
        assert!(inside(&root, "sub\\a.html").is_ok());
        for name in [
            "../secret",
            "/etc/passwd",
            "C:\\a",
            "sub/../../secret",
            "link",
            "",
        ] {
            assert!(
                matches!(inside(&root, name), Err(Error::UnsafePath(_))),
                "{name}"
            );
        }
        assert!(matches!(inside(&root, "gone"), Err(Error::Missing(_))));
    }
}
