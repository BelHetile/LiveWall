use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use proto::{PropertiesReport, PropertyControl, PropertyLink, PropertyOption, PropertyReport};
use serde_json::Value;

use crate::i18n;

use self::label::{Localization, display_text, help, links};
use self::parse::{Kind, MAX_PROPERTIES, parse_property};
use self::value::{coerce, same_value, scalar_text, slider_bounds};

mod label;
mod parse;
mod value;

#[cfg(test)]
mod tests;

pub use self::value::{format_color, parse_color, snap_slider};

pub const PROJECT: &str = "project.json";
const MAX_PROJECT: u64 = 32 * 1024 * 1024;
pub(super) const MAX_LABEL: usize = 4096;
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    pub name: String,
    pub kind: Kind,
    pub text: String,
    pub value: Value,
    pub condition: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub precision: Option<u32>,
    pub fraction: bool,
    pub options: Vec<(String, Value)>,
    pub file_type: String,
    pub mode: String,
    pub alert: Option<String>,
    pub style: String,
    pub image: Option<String>,
    pub url: Option<String>,
    pub fit: bool,
    pub open: bool,
    order: f64,
    index: i64,
}

#[derive(Clone)]
struct CachedSchema {
    modified: Option<SystemTime>,
    len: u64,
    language: String,
    schema: Schema,
}

thread_local! {
    static SCHEMAS: RefCell<HashMap<PathBuf, CachedSchema>> = RefCell::new(HashMap::new());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyError {
    Unknown,
    NotEditable,
    Invalid,
}

#[derive(Debug, Clone)]
pub struct Schema {
    properties: Vec<Definition>,
    localization: Localization,
}

impl Schema {
    pub fn empty() -> Self {
        return Self {
            properties: Vec::new(),
            localization: Localization::empty(),
        };
    }

    pub fn load(dir: &Path) -> Self {
        let path = dir.join(PROJECT);
        let Ok(meta) = fs::metadata(&path) else {
            return Self::empty();
        };
        if meta.len() > MAX_PROJECT {
            return Self::empty();
        }
        let language = i18n::language();
        let modified = meta.modified().ok();
        let cached = SCHEMAS.with_borrow(|cache: &HashMap<PathBuf, CachedSchema>| {
            let entry = cache.get(&path)?;
            return (entry.modified == modified
                && entry.len == meta.len()
                && entry.language == language)
                .then(|| entry.schema.clone());
        });
        if let Some(schema) = cached {
            return schema;
        }
        let Ok(bytes) = fs::read(&path) else {
            return Self::empty();
        };
        let Ok(project) = serde_json::from_slice::<Value>(&bytes) else {
            return Self::empty();
        };
        let schema = Self::parse(&project);
        SCHEMAS.with_borrow_mut(|cache| {
            cache.insert(
                path,
                CachedSchema {
                    modified,
                    len: meta.len(),
                    language: language.to_string(),
                    schema: schema.clone(),
                },
            );
        });
        return schema;
    }

    pub fn parse(project: &Value) -> Self {
        let localization = Localization::parse(project);
        let Some(raw) = project
            .pointer("/general/properties")
            .or_else(|| project.get("properties"))
            .and_then(Value::as_object)
        else {
            return Self {
                properties: Vec::new(),
                localization,
            };
        };
        let mut properties: Vec<Definition> = raw
            .iter()
            .filter_map(|(name, value)| parse_property(name, value))
            .collect();
        properties.sort_by(|a, b| {
            a.order
                .total_cmp(&b.order)
                .then(a.index.cmp(&b.index))
                .then_with(|| a.name.cmp(&b.name))
        });
        properties.truncate(MAX_PROPERTIES);
        return Self {
            properties,
            localization,
        };
    }

    pub fn definitions(&self) -> &[Definition] {
        return &self.properties;
    }

    pub fn find(&self, name: &str) -> Option<&Definition> {
        return self.properties.iter().find(|def| def.name == name);
    }

    pub fn title(&self, def: &Definition, language: &str) -> String {
        return display_text(&def.text, &def.name, &self.localization, language);
    }

    fn links(&self, def: &Definition, language: &str) -> Vec<PropertyLink> {
        if def.kind != Kind::Image {
            return links(&def.text, &self.localization, language);
        }
        return def
            .url
            .iter()
            .map(|url| PropertyLink {
                text: String::new(),
                url: url.clone(),
            })
            .collect();
    }

    fn option_label(&self, label: &str, value: &Value, language: &str) -> String {
        let raw = if label.trim().is_empty() {
            return scalar_text(value).unwrap_or_default();
        } else {
            label
        };
        return display_text(raw, label, &self.localization, language);
    }

    fn report_one(
        &self,
        def: &Definition,
        overrides: &BTreeMap<String, Value>,
        language: &str,
    ) -> PropertyReport {
        let stored = overrides.get(&def.name);
        let value = stored.cloned().unwrap_or_else(|| def.value.clone());
        let changed = stored.is_some_and(|value| !same_value(def.kind, value, &def.value));
        let control = match def.kind {
            Kind::Bool => PropertyControl::Bool,
            Kind::Slider => {
                let (min, max, step, precision) = slider_bounds(def);
                PropertyControl::Slider {
                    min,
                    max,
                    step,
                    precision,
                    fraction: def.fraction,
                }
            }
            Kind::Combo => PropertyControl::Combo {
                options: def
                    .options
                    .iter()
                    .map(|(label, value)| PropertyOption {
                        label: self.option_label(label, value, language),
                        value: value.clone(),
                    })
                    .collect(),
            },
            Kind::Color => PropertyControl::Color,
            Kind::TextInput => PropertyControl::TextInput,
            Kind::File => PropertyControl::File {
                file_type: def.file_type.clone(),
            },
            Kind::Directory => PropertyControl::Directory {
                file_type: def.file_type.clone(),
                mode: def.mode.clone(),
            },
            Kind::SceneTexture => PropertyControl::SceneTexture {
                file_type: def.file_type.clone(),
            },
            Kind::Text => PropertyControl::Text {
                style: def.alert.clone(),
            },
            Kind::Title => PropertyControl::Title,
            Kind::Image => PropertyControl::Image {
                path: def.image.clone(),
                fit: def.fit,
            },
            Kind::Divider => PropertyControl::Divider {
                style: def.style.clone(),
            },
            Kind::Group => PropertyControl::Group { open: def.open },
            Kind::GroupEnd => PropertyControl::GroupEnd,
            Kind::UserShortcut | Kind::Unsupported => PropertyControl::Unsupported,
        };
        return PropertyReport {
            name: def.name.clone(),
            title: self.title(def, language),
            value,
            default: def.value.clone(),
            changed,
            condition: def.condition.clone(),
            help: help(&def.text, &self.localization, language),
            links: self.links(def, language),
            control,
        };
    }

    pub fn report(
        &self,
        overrides: &BTreeMap<String, Value>,
        language: &str,
    ) -> Vec<PropertyReport> {
        return self
            .properties
            .iter()
            .map(|def| self.report_one(def, overrides, language))
            .collect();
    }

    pub fn report_value(
        &self,
        overrides: &BTreeMap<String, Value>,
        name: &str,
        language: &str,
    ) -> Option<PropertyReport> {
        let def = self.find(name)?;
        return Some(self.report_one(def, overrides, language));
    }

    pub fn set(
        &self,
        overrides: &mut BTreeMap<String, Value>,
        name: &str,
        value: Option<Value>,
    ) -> Result<Value, PropertyError> {
        let def = self.find(name).ok_or(PropertyError::Unknown)?;
        if !def.kind.is_editable() {
            return Err(PropertyError::NotEditable);
        }
        let Some(value) = value else {
            overrides.remove(name);
            return Ok(def.value.clone());
        };
        let value = coerce(def, &value).ok_or(PropertyError::Invalid)?;
        if same_value(def.kind, &value, &def.value) {
            overrides.remove(name);
        } else {
            overrides.insert(name.to_string(), value.clone());
        }
        return Ok(overrides
            .get(name)
            .cloned()
            .unwrap_or_else(|| def.value.clone()));
    }

    pub fn reset(
        &self,
        overrides: &mut BTreeMap<String, Value>,
        name: Option<&str>,
    ) -> Result<(), PropertyError> {
        if let Some(name) = name {
            let def = self.find(name).ok_or(PropertyError::Unknown)?;
            if !def.kind.is_editable() {
                return Err(PropertyError::NotEditable);
            }
            overrides.remove(name);
        } else {
            overrides.clear();
        }
        return Ok(());
    }

    pub fn report_response(
        &self,
        overrides: &BTreeMap<String, Value>,
        language: &str,
    ) -> PropertiesReport {
        return PropertiesReport {
            properties: self.report(overrides, language),
        };
    }
}

pub(super) fn safe_asset_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts.len() < 2 || parts[0] != "assets" || normalized.contains(':') {
        return false;
    }
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return false;
    }
    let extension = Path::new(&normalized)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    return matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "apng"
    );
}
