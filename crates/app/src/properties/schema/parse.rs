use serde_json::{Value, json};

use super::label::is_web_url;
use super::value::{format_color, parse_color};
use super::{Definition, MAX_LABEL, safe_asset_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Slider,
    Combo,
    Color,
    TextInput,
    File,
    Directory,
    SceneTexture,
    Text,
    Title,
    Image,
    Divider,
    Group,
    GroupEnd,
    UserShortcut,
    Unsupported,
}

impl Kind {
    fn parse(name: &str, has_text: bool) -> Self {
        return match name.trim().to_ascii_lowercase().as_str() {
            "bool" => Self::Bool,
            "slider" => Self::Slider,
            "combo" => Self::Combo,
            "color" => Self::Color,
            "textinput" => Self::TextInput,
            "file" => Self::File,
            "directory" => Self::Directory,
            "scenetexture" => Self::SceneTexture,
            "text" => Self::Text,
            "title" => Self::Title,
            "image" => Self::Image,
            "divider" => Self::Divider,
            "group" => Self::Group,
            "groupend" => Self::GroupEnd,
            "usershortcut" => Self::UserShortcut,
            "" if has_text => Self::Text,
            _ => Self::Unsupported,
        };
    }

    pub fn is_editable(self) -> bool {
        return matches!(
            self,
            Self::Bool
                | Self::Slider
                | Self::Combo
                | Self::Color
                | Self::TextInput
                | Self::File
                | Self::Directory
                | Self::SceneTexture
        );
    }
}
pub(super) const MAX_PROPERTIES: usize = 1024;
const MAX_OPTIONS: usize = 256;
pub(super) fn number(value: Option<&Value>) -> Option<f64> {
    return match value? {
        Value::Number(number) => number.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        _ => None,
    };
}

#[allow(clippy::cast_possible_truncation)]
fn integer(value: Option<&Value>) -> Option<i64> {
    return match value? {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|n| n as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    };
}

fn flag(value: Option<&Value>) -> Option<bool> {
    return match value? {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => number.as_f64().map(|n| n != 0.0),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    };
}

fn text(value: Option<&Value>) -> Option<String> {
    return match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    };
}

pub(super) fn parse_property(name: &str, raw: &Value) -> Option<Definition> {
    let object = raw.as_object()?;
    let raw_text = text(object.get("text")).unwrap_or_default();
    let raw_text = if raw_text.chars().count() > MAX_LABEL {
        raw_text.chars().take(MAX_LABEL).collect::<String>()
    } else {
        raw_text
    };
    let kind_name = text(object.get("type")).unwrap_or_default();
    let kind = Kind::parse(&kind_name, !raw_text.trim().is_empty());
    let order = number(object.get("order")).unwrap_or(f64::INFINITY);
    let index = integer(object.get("index")).unwrap_or(i64::MAX);
    let condition = text(object.get("condition"))
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let options = object
        .get("options")
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .take(MAX_OPTIONS)
                .filter_map(|option| {
                    let option = option.as_object()?;
                    let label = text(option.get("label")).unwrap_or_default();
                    let value = option.get("value").cloned().unwrap_or(Value::Null);
                    Some((label, value))
                })
                .collect()
        })
        .unwrap_or_default();
    let file_type = text(object.get("fileType"))
        .or_else(|| text(object.get("filetype")))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mode = text(object.get("mode"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let style = text(object.get("style")).unwrap_or_default();
    let fit = text(object.get("alignment")).is_some_and(|alignment| alignment == "fit");
    let open = flag(object.get("open")).unwrap_or(false);
    let image = text(object.get("image")).filter(|path| safe_asset_path(path));
    let value = default_value(kind, object.get("value"));
    return Some(Definition {
        name: name.to_string(),
        kind,
        text: raw_text,
        value,
        condition,
        min: number(object.get("min")),
        max: number(object.get("max")),
        step: number(object.get("step")),
        precision: integer(object.get("precision")).and_then(|value| u32::try_from(value).ok()),
        fraction: flag(object.get("fraction")).unwrap_or(false),
        options,
        file_type,
        mode,
        alert: text(object.get("alerttype")).map(|style| style.to_ascii_lowercase()),
        style,
        image,
        url: text(object.get("url")).filter(|url| is_web_url(url)),
        fit,
        open,
        order,
        index,
    });
}

fn default_value(kind: Kind, raw: Option<&Value>) -> Value {
    return match kind {
        Kind::Bool => json!(flag(raw).unwrap_or(false)),
        Kind::Slider => {
            let value = number(raw).unwrap_or(0.0);
            json!(value)
        }
        Kind::Combo => match raw {
            Some(value) if !value.is_null() => value.clone(),
            _ => Value::Null,
        },
        Kind::Color => {
            let raw = text(raw).unwrap_or_default();
            parse_color(&raw)
                .map_or_else(|| json!("0 0 0"), |(r, g, b)| json!(format_color(r, g, b)))
        }
        Kind::TextInput | Kind::File | Kind::Directory | Kind::SceneTexture => {
            json!(text(raw).unwrap_or_default())
        }
        Kind::Text | Kind::Title | Kind::Image | Kind::Divider | Kind::Group | Kind::GroupEnd => {
            Value::Null
        }
        Kind::UserShortcut | Kind::Unsupported => raw.cloned().unwrap_or(Value::Null),
    };
}
