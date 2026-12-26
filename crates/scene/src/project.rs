use std::collections::BTreeMap;

use glam::Vec3;
use serde_json::Value;

use crate::bundle::PROJECT;
use crate::condition;
use crate::files::Files;
use crate::value::{self, Data};

const KEY: &str = "ui_";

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
    File { film: bool },
    Folder,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Property {
    pub name: String,
    pub title: String,
    pub control: Control,
    pub value: Value,
    pub order: f64,
    pub condition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Project {
    pub title: String,
    pub kind: Kind,
    pub file: String,
    pub preview: Option<String>,
    pub workshop: Option<String>,
    pub base: Option<String>,
    pub preset: BTreeMap<String, Value>,
    pub properties: Vec<Property>,
    // Titles by language: authors may name a setting with a key instead of words.
    pub words: BTreeMap<String, BTreeMap<String, String>>,
}

impl Property {
    // Its value is a file or a folder chosen by the user.
    pub fn is_given(&self) -> bool {
        return matches!(self.control, Control::File { .. } | Control::Folder);
    }

    pub fn data(&self, value: &Value) -> Data {
        return match self.control {
            Control::Switch => Data::Flag(value::flag(value, false)),
            Control::Slider { .. } => Data::Number(value::number(value, 0.0)),
            Control::Color => Data::Vector(value::vec3(value, Vec3::ZERO).extend(0.0), 3),
            Control::Choice(_) | Control::Text | Control::File { .. } | Control::Folder => {
                Data::Text(value::text(value).unwrap_or_default())
            }
        };
    }
}

impl Project {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let root = Files::json_of(bytes, PROJECT).ok()?;
        let text = |key: &str| root.get(key).and_then(value::text).filter(|text| !text.is_empty());
        let file = text("file").unwrap_or_else(|| "scene.json".to_string());
        let kind = match text("type").unwrap_or_default().to_ascii_lowercase().as_str() {
            "video" => Kind::Video,
            "web" => Kind::Web,
            "application" => Kind::Application,
            "scene" => Kind::Scene,
            _ => guess(&file),
        };
        let preset = root.get("preset").and_then(Value::as_object);
        let listed = root.pointer("/general/properties").and_then(Value::as_object);
        // Only pages can be given files.
        let usable = |property: &Property| {
            return kind == Kind::Web || !property.is_given();
        };
        let mut properties: Vec<Property> =
            listed.into_iter().flatten().filter_map(|(name, note)| property(name, note)).filter(usable).collect();
        properties.sort_by(|left, right| left.order.total_cmp(&right.order).then_with(|| left.name.cmp(&right.name)));
        let words = root.pointer("/general/localization").and_then(Value::as_object);
        return Some(Self {
            title: text("title").unwrap_or_default().trim().to_string(),
            kind,
            file,
            preview: text("preview"),
            workshop: text("workshopid"),
            base: text("dependency"),
            preset: preset.into_iter().flatten().map(|(name, value)| (name.clone(), value.clone())).collect(),
            properties,
            words: words
                .into_iter()
                .flatten()
                .map(|(language, list)| (language.to_ascii_lowercase(), texts(list)))
                .collect(),
        });
    }

    // Puts words in the place of keys, in the wanted language ("ru") or else in English.
    pub fn translate(&mut self, language: &str) {
        let spoken = |wanted: &str| {
            let same = |known: &&String| known.split('-').next() == Some(wanted);
            return self.words.keys().find(same).map(|known| &self.words[known]);
        };
        let lists: Vec<&BTreeMap<String, String>> = [language, "en"].into_iter().filter_map(spoken).collect();
        let word = |text: &str| lists.iter().find_map(|list| list.get(text)).map(|word| readable(word));
        for property in &mut self.properties {
            property.title = word(&property.title).unwrap_or_else(|| property.title.clone());
            if let Control::Choice(options) = &mut property.control {
                for (label, _) in options {
                    *label = word(label).unwrap_or_else(|| label.clone());
                }
            }
        }
        for property in self.properties.iter_mut().filter(|property| property.title.starts_with(KEY)) {
            property.title.clone_from(&property.name);
        }
    }

    pub fn chosen(&self, values: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
        let known = |name: &str| self.properties.iter().find(|property| property.name == name);
        let changed = |(name, value): &(&String, &Value)| {
            return known(name).is_some_and(|property| !value.is_null() && property.value != **value);
        };
        return values.iter().filter(changed).map(|(name, value)| (name.clone(), value.clone())).collect();
    }

    pub fn shown(&self, changed: &BTreeMap<String, Value>) -> Vec<Property> {
        return condition::shown(&self.properties, changed);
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
        "file" => {
            let kind = note.get("fileType").and_then(Value::as_str).unwrap_or_default();
            Control::File { film: kind.eq_ignore_ascii_case("video") }
        }
        "directory" => Control::Folder,
        _ => return None,
    };
    let title = note.get("text").and_then(Value::as_str).unwrap_or(name);
    return Some(Property {
        name: name.to_string(),
        title: readable(title),
        control,
        value: note.get("value").cloned().unwrap_or(Value::Null),
        order: note.get("order").and_then(Value::as_f64).unwrap_or(0.0),
        condition: note.get("condition").and_then(Value::as_str).map(str::to_string),
    });
}

fn texts(list: &Value) -> BTreeMap<String, String> {
    let list = list.as_object().into_iter().flatten();
    return list.filter_map(|(key, word)| Some((key.clone(), word.as_str()?.to_string()))).collect();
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
        let mut project = project(
            &json!({ "title": " Lake ", "file": "a.html", "workshopid": 123, "general": { "properties": {
            "b": { "type": "slider", "text": "Speed", "min": 1, "max": 3, "value": 2, "order": 2.5 },
            "a": { "type": "bool", "text": "<b>Rain</b><br/>on", "value": true, "order": 1 },
            "c": { "type": "combo", "text": "ui_browse", "options": [{ "label": "One", "value": "1" }], "value": "1", "order": 3 },
            "d": { "type": "file", "text": "ui_picture", "fileType": "Video", "order": 2.75 },
            "note": { "type": "text", "text": "Hello" },
        }, "localization": { "en-us": { "ui_picture": "Film", "One": "First" }, "ru-RU": { "ui_picture": "<b>Фильм</b>" } } } }),
        );
        assert_eq!((project.title.as_str(), project.workshop.as_deref()), ("Lake", Some("123")));
        project.translate("ru");
        let titles: Vec<&str> = project.properties.iter().map(|property| property.title.as_str()).collect();
        assert_eq!(titles, ["Rain on", "Speed", "Фильм", "c"], "a key without words gives way to the name");
        assert_eq!(project.properties[2].control, Control::File { film: true });
        assert_eq!(project.properties[3].control, Control::Choice(vec![("First".into(), "1".into())]));
        let Control::Slider { step, .. } = project.properties[1].control else { panic!("slider") };
        assert!((step - 0.02).abs() < 1e-9);
    }

    #[test]
    fn presets_name_their_scene_and_change_its_properties() {
        let preset = project(&json!({ "dependency": "312", "title": "Night", "preset": {
            "mode": "dark", "speed": 2, "volume": null, "alignment": 1,
        } }));
        assert_eq!(preset.base.as_deref(), Some("312"));
        let scene = project(&json!({ "general": { "properties": {
            "mode": { "type": "textinput", "value": "light", "order": 1 },
            "speed": { "type": "slider", "value": 2, "order": 2 },
            "volume": { "type": "slider", "value": 1, "order": 3 },
            "stars": { "type": "bool", "value": true, "order": 4, "condition": "mode.value == \"dark\"" },
        } } }));
        let chosen = scene.chosen(&preset.preset);
        assert_eq!(
            chosen.iter().map(|(name, value)| (name.as_str(), value)).collect::<Vec<_>>(),
            [("mode", &json!("dark"))]
        );
        let names = |changed: &BTreeMap<String, Value>| {
            return scene.shown(changed).iter().map(|property| property.name.clone()).collect::<Vec<_>>();
        };
        assert_eq!(names(&BTreeMap::new()), ["mode", "speed", "volume"]);
        assert_eq!(names(&chosen), ["mode", "speed", "volume", "stars"]);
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
