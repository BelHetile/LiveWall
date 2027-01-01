use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyOption {
    pub label: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PropertyControl {
    Bool,
    Slider {
        min: f64,
        max: f64,
        step: f64,
        precision: u32,
        fraction: bool,
    },
    Combo {
        options: Vec<PropertyOption>,
    },
    Color,
    TextInput,
    File {
        file_type: String,
    },
    Directory {
        file_type: String,
        mode: String,
    },
    SceneTexture {
        file_type: String,
    },
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<String>,
    },
    Title,
    Image {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        fit: bool,
    },
    Divider {
        style: String,
    },
    Group {
        open: bool,
    },
    GroupEnd,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyLink {
    pub text: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyReport {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PropertyLink>,
    pub control: PropertyControl,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertiesReport {
    pub properties: Vec<PropertyReport>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn report_round_trips_through_json() {
        let report = PropertiesReport {
            properties: vec![PropertyReport {
                name: "density".into(),
                title: "Density".into(),
                value: json!(0.5),
                default: json!(0.85),
                changed: true,
                condition: Some("glow.value".into()),
                help: None,
                links: Vec::new(),
                control: PropertyControl::Slider {
                    min: 0.3,
                    max: 1.0,
                    step: 0.01,
                    precision: 2,
                    fraction: true,
                },
            }],
        };
        let encoded = serde_json::to_value(&report).expect("encode");
        assert_eq!(encoded["properties"][0]["control"]["type"], "slider");
        let decoded: PropertiesReport = serde_json::from_value(encoded).expect("decode");
        assert_eq!(decoded, report);
    }

    #[test]
    fn control_type_names_follow_the_project_vocabulary() {
        let cases = [
            (PropertyControl::Bool, "bool"),
            (PropertyControl::TextInput, "textinput"),
            (
                PropertyControl::SceneTexture {
                    file_type: "image".into(),
                },
                "scenetexture",
            ),
            (PropertyControl::Group { open: false }, "group"),
            (PropertyControl::GroupEnd, "groupend"),
        ];
        for (control, name) in cases {
            let encoded = serde_json::to_value(&control).expect("encode");
            assert_eq!(encoded["type"], name);
        }
    }
}
