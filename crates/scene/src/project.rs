use glam::Vec3;
use serde_json::Value;

use crate::value::{self, Data};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Scene,
    Video,
    Web,
    Application,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    Switch,
    Slider { min: f64, max: f64, step: f64 },
    Color,
    Choice(Vec<(String, String)>),
    Text,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Property {
    pub name: String,
    pub title: String,
    pub control: Control,
    pub value: Value,
    pub order: i64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Project {
    pub title: String,
    pub kind: Kind,
    pub file: String,
    pub preview: Option<String>,
    pub workshop: Option<String>,
    pub properties: Vec<Property>,
}

impl Property {
    pub fn data(&self, value: &Value) -> Data {
        return match self.control {
            Control::Switch => Data::Flag(value::flag(value, false)),
            Control::Slider { .. } => Data::Number(value::number(value, 0.0)),
            Control::Color => Data::Vector(value::vec3(value, Vec3::ZERO).extend(0.0), 3),
            Control::Choice(_) | Control::Text => Data::Text(value::text(value).unwrap_or_default()),
        };
    }
}

impl Project {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let root: Value = serde_json::from_slice(bytes).ok()?;
        let text = |key: &str| root.get(key).and_then(value::text).filter(|text| !text.is_empty());
        let file = text("file").unwrap_or_else(|| "scene.json".to_string());
        let kind = match text("type").unwrap_or_default().to_ascii_lowercase().as_str() {
            "video" => Kind::Video,
            "web" => Kind::Web,
            "application" => Kind::Application,
            "scene" => Kind::Scene,
            _ => guess(&file),
        };
        let listed = root.pointer("/general/properties").and_then(Value::as_object);
        let mut properties: Vec<Property> =
            listed.into_iter().flatten().filter_map(|(name, note)| property(name, note)).collect();
        properties.sort_by(|left, right| (left.order, &left.name).cmp(&(right.order, &right.name)));
        return Some(Self {
            title: text("title").unwrap_or_default().trim().to_string(),
            kind,
            file,
            preview: text("preview"),
            workshop: text("workshopid"),
            properties,
        });
    }
}

fn guess(file: &str) -> Kind {
    let extension = file.rsplit_once('.').map_or("", |(_, extension)| extension).to_ascii_lowercase();
    return match extension.as_str() {
        "json" | "pkg" => Kind::Scene,
        "html" | "htm" => Kind::Web,
        "exe" => Kind::Application,
        _ => Kind::Video,
    };
}

fn property(name: &str, note: &Value) -> Option<Property> {
    let number = |key: &str, fallback: f64| note.get(key).and_then(Value::as_f64).unwrap_or(fallback);
    let control = match note.get("type").and_then(Value::as_str)?.to_ascii_lowercase().as_str() {
        "bool" => Control::Switch,
        "slider" => {
            let (min, max) = (number("min", 0.0), number("max", 1.0));
            let whole = note.get("fraction").and_then(Value::as_bool) == Some(false);
            let step = number("step", if whole { 1.0 } else { (max - min).abs() / 100.0 });
            Control::Slider { min, max: max.max(min), step }
        }
        "color" => Control::Color,
        "combo" => {
            let options = note.get("options").and_then(Value::as_array)?;
            let option =
                |option: &Value| Some((option.get("label")?.as_str()?.to_string(), value::text(option.get("value")?)?));
            Control::Choice(options.iter().filter_map(option).collect())
        }
        "textinput" => Control::Text,
        _ => return None,
    };
    let title = note.get("text").and_then(Value::as_str).filter(|title| !title.starts_with("ui_")).unwrap_or(name);
    return Some(Property {
        name: name.to_string(),
        title: readable(title),
        control,
        value: note.get("value").cloned().unwrap_or(Value::Null),
        order: note.get("order").and_then(Value::as_i64).unwrap_or(0),
    });
}

fn readable(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut inside = false;
    for letter in title.chars() {
        match letter {
            '<' => inside = true,
            '>' if inside => {
                inside = false;
                out.push(' ');
            }
            letter if !inside => out.push(letter),
            _ => {}
        }
    }
    return out.split_whitespace().collect::<Vec<_>>().join(" ");
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn project(value: &Value) -> Project {
        return Project::parse(value.to_string().as_bytes()).expect("project");
    }

    #[test]
    fn the_kind_ignores_case_and_falls_back_to_the_file() {
        assert_eq!(project(&json!({ "type": "Scene", "file": "scene.json" })).kind, Kind::Scene);
        assert_eq!(project(&json!({ "type": "video", "file": "a.mp4" })).kind, Kind::Video);
        assert_eq!(project(&json!({ "file": "index.html" })).kind, Kind::Web);
        assert_eq!(project(&json!({ "file": "a.webm" })).kind, Kind::Video);
        assert_eq!(project(&json!({ "file": "a.exe" })).kind, Kind::Application);
        assert_eq!(project(&json!({})).file, "scene.json");
        assert!(Project::parse(b"not json").is_none());
    }

    #[test]
    fn properties_are_listed_in_order_with_plain_titles() {
        let project = project(&json!({ "title": " Lake ", "workshopid": 123, "general": { "properties": {
            "b": { "type": "slider", "text": "Speed", "min": 1, "max": 3, "value": 2, "order": 2 },
            "a": { "type": "bool", "text": "<b>Rain</b><br/>on", "value": true, "order": 1 },
            "c": { "type": "combo", "text": "ui_browse", "options": [{ "label": "One", "value": "1" }], "value": "1", "order": 3 },
            "note": { "type": "text", "text": "Hello" },
        } } }));
        assert_eq!((project.title.as_str(), project.workshop.as_deref()), ("Lake", Some("123")));
        let titles: Vec<&str> = project.properties.iter().map(|property| property.title.as_str()).collect();
        assert_eq!(titles, ["Rain on", "Speed", "c"]);
        assert_eq!(project.properties[2].control, Control::Choice(vec![("One".into(), "1".into())]));
        let Control::Slider { step, .. } = project.properties[1].control else { panic!("slider") };
        assert!((step - 0.02).abs() < 1e-9);
    }

    #[test]
    fn values_take_the_shape_of_their_control() {
        let project = project(&json!({ "general": { "properties": {
            "a": { "type": "bool", "value": true, "order": 1 }, "b": { "type": "slider", "value": "2", "order": 2 },
            "c": { "type": "color", "value": "1 0.5 0", "order": 3 }, "d": { "type": "textinput", "value": "007", "order": 4 },
        } } }));
        let list: Vec<Data> = project.properties.iter().map(|property| property.data(&property.value)).collect();
        let color = Data::Vector(Vec3::new(1.0, 0.5, 0.0).extend(0.0), 3);
        assert_eq!(list, [Data::Flag(true), Data::Number(2.0), color, Data::Text("007".into())]);
    }
}
