use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

pub fn parse_vec3_str(s: &str) -> Option<[f32; 3]> {
    let mut parts = s.split_whitespace();
    let x = parts.next()?.parse::<f32>().ok()?;
    let y = parts.next()?.parse::<f32>().ok()?;
    let z = parts.next()?.parse::<f32>().ok()?;
    return Some([x, y, z]);
}

pub fn parse_vec2_str(s: &str) -> Option<[f32; 2]> {
    let mut parts = s.split_whitespace();
    let x = parts.next()?.parse::<f32>().ok()?;
    let y = parts.next()?.parse::<f32>().ok()?;
    return Some([x, y]);
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum UserPropertyBinding {
    Name(String),
    Conditional {
        name: String,
        #[serde(default)]
        condition: Option<Value>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum DynamicValue {
    Bound(Box<BoundPropertyValue>),
    Literal(Value),
}

impl DynamicValue {
    pub fn resolve_value(&self, user_props: &BTreeMap<String, Value>) -> Option<Value> {
        match self {
            Self::Literal(v) => return Some(v.clone()),
            Self::Bound(b) => {
                if let Some(binding) = &b.user {
                    match binding {
                        UserPropertyBinding::Name(key) => {
                            if let Some(v) = user_props.get(key) {
                                return Some(v.clone());
                            }
                        }
                        UserPropertyBinding::Conditional { name, condition } => {
                            if let Some(prop_val) = user_props.get(name) {
                                if let Some(cond) = condition {
                                    return Some(Value::Bool(json_values_match(prop_val, cond)));
                                }
                                return Some(prop_val.clone());
                            }
                        }
                    }
                }
                return b.value.clone();
            }
        }
    }

    pub fn resolve_text(&self, user_props: &BTreeMap<String, Value>) -> String {
        let text_of = |value: &Value| -> Option<String> {
            return match value {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
        };
        let resolved = self.resolve_value(user_props).and_then(|v| text_of(&v));
        if let Self::Bound(bound) = self
            && matches!(bound.user, Some(UserPropertyBinding::Name(_)))
            && resolved.as_ref().is_none_or(String::is_empty)
            && let Some(fallback) = bound.value.as_ref().and_then(text_of)
            && !fallback.is_empty()
        {
            return fallback;
        }
        return resolved.unwrap_or_default();
    }

    pub fn has_script(&self) -> bool {
        return matches!(self, Self::Bound(b) if b.script.is_some());
    }

    pub fn user_reference(&self) -> Option<&str> {
        let Self::Bound(bound) = self else {
            return None;
        };
        return match bound.user.as_ref()? {
            UserPropertyBinding::Name(name) | UserPropertyBinding::Conditional { name, .. } => {
                Some(name)
            }
        };
    }

    pub fn has_animation(&self) -> bool {
        return matches!(self, Self::Bound(b) if b.animation.is_some());
    }

    pub fn animation_json(&self) -> Option<&Value> {
        match self {
            Self::Bound(b) => return b.animation.as_ref(),
            Self::Literal(_) => return None,
        }
    }

    pub fn script_binding(&self) -> Option<(&str, Option<&Value>)> {
        match self {
            Self::Bound(b) => {
                return b
                    .script
                    .as_deref()
                    .map(|src| (src, b.scriptproperties.as_ref()));
            }
            Self::Literal(_) => return None,
        }
    }
}

fn json_values_match(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let sa = value_to_comparable_string(a);
    let sb = value_to_comparable_string(b);
    return sa.eq_ignore_ascii_case(&sb);
}

fn value_to_comparable_string(v: &Value) -> String {
    match v {
        Value::String(s) => return s.trim().to_string(),
        Value::Bool(b) => return b.to_string(),
        Value::Number(n) => return n.to_string(),
        other => return other.to_string(),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BoundPropertyValue {
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub user: Option<UserPropertyBinding>,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub scriptproperties: Option<Value>,
    #[serde(default)]
    pub animation: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneDocument {
    #[serde(default, deserialize_with = "crate::doc::flex::u32_or_default")]
    pub version: u32,
    #[serde(default)]
    pub camera: SceneCamera,
    #[serde(default)]
    pub general: SceneGeneral,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub objects: Vec<SceneObject>,
}

impl SceneDocument {
    pub fn parse_str(json: &str) -> std::result::Result<Self, serde_json::Error> {
        return crate::json::parse(json.as_bytes());
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneCamera {
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub center: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub eye: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub up: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_string_or_single")]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CameraPathsFile {
    #[serde(default)]
    pub paths: Vec<CameraPathTrack>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CameraPathTrack {
    #[serde(default)]
    pub duration: f32,
    #[serde(default)]
    pub transforms: Vec<CameraPathKeyframe>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CameraPathKeyframe {
    #[serde(default)]
    pub eye: String,
    #[serde(default)]
    pub center: String,
    #[serde(default)]
    pub up: String,
    #[serde(default)]
    pub timestamp: f32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OrthogonalProjection {
    #[serde(default, deserialize_with = "crate::doc::flex::u32_or_default")]
    pub width: u32,
    #[serde(default, deserialize_with = "crate::doc::flex::u32_or_default")]
    pub height: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneGeneral {
    #[serde(default)]
    pub ambientcolor: Option<DynamicValue>,
    #[serde(default)]
    pub skylightcolor: Option<DynamicValue>,
    #[serde(default)]
    pub clearcolor: Option<DynamicValue>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub clearenabled: Option<bool>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub hdr: Option<bool>,
    #[serde(default)]
    pub bloom: Option<DynamicValue>,
    #[serde(default)]
    pub bloomstrength: Option<DynamicValue>,
    #[serde(default)]
    pub bloomthreshold: Option<DynamicValue>,
    #[serde(default)]
    pub bloomtint: Option<DynamicValue>,
    #[serde(default)]
    pub cameraparallax: Option<DynamicValue>,
    #[serde(default)]
    pub cameraparallaxamount: Option<DynamicValue>,
    #[serde(default)]
    pub cameraparallaxdelay: Option<DynamicValue>,
    #[serde(default)]
    pub cameraparallaxmouseinfluence: Option<DynamicValue>,
    #[serde(default)]
    pub fov: Option<DynamicValue>,
    #[serde(default)]
    pub perspectiveoverridefov: Option<DynamicValue>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub nearz: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub farz: Option<f32>,
    #[serde(default)]
    pub orthogonalprojection: Option<OrthogonalProjection>,
    #[serde(default)]
    pub zoom: Option<DynamicValue>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub fogdistance: Option<bool>,
    #[serde(default)]
    pub fogdistancecolor: Option<DynamicValue>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub fogdistancestart: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub fogdistanceend: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub fogdistancestartdensity: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub fogdistanceenddensity: Option<f32>,
    #[serde(default)]
    pub ssao: Option<DynamicValue>,
    #[serde(default)]
    pub ssaostrength: Option<DynamicValue>,
    #[serde(default)]
    pub ssaoradius: Option<DynamicValue>,
    #[serde(default)]
    pub ssaobias: Option<DynamicValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SceneObjectKind {
    ImageOrModel,
    Model3D,
    Particle,
    Sound,
    Text,
    Light,
    Camera,
    Other,
}

#[derive(Debug, Clone, Default)]
pub struct SceneDependency {
    pub kind: String,
    pub id: Option<u64>,
    pub index: Option<i32>,
    pub mask: Option<String>,
}

impl<'de> Deserialize<'de> for SceneDependency {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        if let Some(id) = value.as_u64() {
            return Ok(Self {
                id: Some(id),
                ..Self::default()
            });
        }
        #[derive(Deserialize, Default)]
        struct Raw {
            #[serde(
                rename = "type",
                default,
                deserialize_with = "crate::doc::flex::string_or_default"
            )]
            kind: String,
            #[serde(default, deserialize_with = "crate::doc::flex::opt_u64")]
            id: Option<u64>,
            #[serde(default, deserialize_with = "crate::doc::flex::opt_i32")]
            index: Option<i32>,
            #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
            mask: Option<String>,
        }
        let raw: Raw = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        return Ok(Self {
            kind: raw.kind,
            id: raw.id,
            index: raw.index,
            mask: raw.mask,
        });
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneObject {
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub parent: Option<u64>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub attachment: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub camera: Option<String>,
    #[serde(default)]
    pub fov: Option<DynamicValue>,
    #[serde(default)]
    pub zoom: Option<DynamicValue>,
    #[serde(default)]
    pub path: Option<Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_i32")]
    pub pathquality: Option<i32>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_or_null")]
    pub dependencies: Vec<SceneDependency>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub reflected: Option<bool>,
    #[serde(default)]
    pub particle: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_string_or_single")]
    pub sound: Vec<String>,
    #[serde(default)]
    pub text: Option<DynamicValue>,
    #[serde(default)]
    pub light: Option<String>,
    #[serde(default)]
    pub origin: Option<DynamicValue>,
    #[serde(default)]
    pub scale: Option<DynamicValue>,
    #[serde(default)]
    pub angles: Option<DynamicValue>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub parallax_depth: Option<DynamicValue>,
    #[serde(rename = "parallaxDepth", default)]
    pub parallax_depth_camel: Option<DynamicValue>,
    #[serde(default)]
    pub alignment: Option<String>,
    #[serde(default)]
    pub visible: Option<DynamicValue>,
    #[serde(default)]
    pub alpha: Option<DynamicValue>,
    #[serde(default)]
    pub color: Option<DynamicValue>,
    #[serde(default)]
    pub brightness: Option<DynamicValue>,
    #[serde(
        rename = "colorBlendMode",
        default,
        deserialize_with = "crate::doc::flex::opt_i32"
    )]
    pub color_blend_mode: Option<i32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub solid: Option<bool>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub shape: Option<String>,
    #[serde(default)]
    pub config: Option<Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub copybackground: Option<bool>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub fullscreen: Option<bool>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_or_null")]
    pub effects: Vec<SceneEffect>,
    #[serde(default)]
    pub instanceoverride: Option<Value>,
    #[serde(default)]
    pub instance: Option<Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_or_null")]
    pub animationlayers: Vec<Value>,
    #[serde(default)]
    pub playbackmode: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub mintime: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub maxtime: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub startsilent: Option<bool>,
    #[serde(default)]
    pub volume: Option<DynamicValue>,
    #[serde(default)]
    pub radius: Option<DynamicValue>,
    #[serde(default)]
    pub intensity: Option<DynamicValue>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub castshadow: Option<bool>,
    #[serde(default)]
    pub sprite: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub camerarelative: Option<bool>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub pointsize: Option<DynamicValue>,
    #[serde(default)]
    pub horizontalalign: Option<String>,
    #[serde(default)]
    pub verticalalign: Option<String>,
    #[serde(default)]
    pub padding: Option<Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub opaquebackground: Option<bool>,
    #[serde(default)]
    pub backgroundcolor: Option<DynamicValue>,
    #[serde(default)]
    pub backgroundbrightness: Option<DynamicValue>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub limitwidth: Option<bool>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub maxwidth: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub limitrows: Option<bool>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_u32")]
    pub maxrows: Option<u32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub limituseellipsis: Option<bool>,
}

impl SceneObject {
    pub fn kind(&self) -> SceneObjectKind {
        if self.particle.is_some() {
            return SceneObjectKind::Particle;
        } else if !self.sound.is_empty() {
            return SceneObjectKind::Sound;
        } else if self.text.is_some() {
            return SceneObjectKind::Text;
        } else if self.light.is_some() {
            return SceneObjectKind::Light;
        } else if self.camera.is_some() {
            return SceneObjectKind::Camera;
        } else if self.model.is_some() {
            return SceneObjectKind::Model3D;
        } else if self.image.is_some()
            || self.sprite.is_some()
            || self.solid == Some(true)
            || self
                .shape
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("quad"))
        {
            return SceneObjectKind::ImageOrModel;
        }
        return SceneObjectKind::Other;
    }

    pub fn padding_px(&self) -> f32 {
        match self.padding.as_ref() {
            Some(Value::Number(n)) => return n.as_f64().unwrap_or(0.0) as f32,
            Some(Value::String(s)) => {
                if let Some(v) = parse_vec2_str(s) {
                    return v[0].max(v[1]);
                }
                return s.trim().parse::<f32>().unwrap_or(0.0);
            }
            _ => return 0.0,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneEffect {
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub name: Option<String>,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub visible: Option<DynamicValue>,
    #[serde(default)]
    pub passes: Vec<EffectPassOverride>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EffectPassOverride {
    #[serde(default)]
    pub combos: BTreeMap<String, Value>,
    #[serde(default)]
    pub constantshadervalues: BTreeMap<String, Value>,
    #[serde(default)]
    pub textures: Vec<Option<String>>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub usertextures: Vec<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_conditional_user_property_bindings_accurately() {
        let json = r#"{
            "objects": [
                {
                    "id": 1,
                    "name": "Original",
                    "image": "models/orig.json",
                    "visible": { "user": { "name": "background", "condition": "1" }, "value": true }
                },
                {
                    "id": 2,
                    "name": "Improved",
                    "image": "models/imp.json",
                    "visible": { "user": { "name": "background", "condition": "2" }, "value": false }
                }
            ]
        }"#;
        let doc = SceneDocument::parse_str(json).expect("parse conditional bindings");
        let mut props = BTreeMap::new();
        props.insert("background".to_string(), Value::String("1".to_string()));

        assert_eq!(
            doc.objects[0]
                .visible
                .as_ref()
                .unwrap()
                .resolve_value(&props),
            Some(Value::Bool(true))
        );
        assert_eq!(
            doc.objects[1]
                .visible
                .as_ref()
                .unwrap()
                .resolve_value(&props),
            Some(Value::Bool(false))
        );
        props.insert("background".to_string(), Value::String("2".to_string()));
        assert_eq!(
            doc.objects[0]
                .visible
                .as_ref()
                .unwrap()
                .resolve_value(&props),
            Some(Value::Bool(false))
        );
        assert_eq!(
            doc.objects[1]
                .visible
                .as_ref()
                .unwrap()
                .resolve_value(&props),
            Some(Value::Bool(true))
        );
    }

    #[test]
    fn classifies_camera_relative_sprite_object() {
        let json = r#"{
            "objects": [
                {
                    "id": 9,
                    "name": "sun",
                    "camerarelative": true,
                    "origin": "-1 0 1",
                    "scale": "1 1 1",
                    "sprite": "materials/sprites/sunsprite.json"
                }
            ]
        }"#;
        let doc = SceneDocument::parse_str(json).expect("parse sprite object");
        assert_eq!(doc.objects[0].kind(), SceneObjectKind::ImageOrModel);
        assert_eq!(
            doc.objects[0].sprite.as_deref(),
            Some("materials/sprites/sunsprite.json")
        );
        assert_eq!(doc.objects[0].camerarelative, Some(true));
    }

    #[test]
    fn parses_text_padding_as_scalar_or_vec2_string() {
        let json = r#"{
            "objects": [
                {
                    "id": 1,
                    "name": "clock_vec2_padding",
                    "text": "12:00",
                    "padding": "32.00000 16.00000"
                },
                {
                    "id": 2,
                    "name": "clock_num_padding",
                    "text": "12:00",
                    "padding": 24
                }
            ]
        }"#;
        let doc = SceneDocument::parse_str(json).expect("parse vec2 and numeric padding");
        assert_eq!(doc.objects[0].padding_px(), 32.0);
        assert_eq!(doc.objects[1].padding_px(), 24.0);
    }

    #[test]
    fn parses_parent_and_puppet_attachment_fields() {
        let json = r#"{
            "objects": [
                {
                    "id": 22,
                    "name": "body",
                    "image": "models/body.json"
                },
                {
                    "id": 114,
                    "parent": 22,
                    "attachment": "head",
                    "name": "hair",
                    "image": "models/hair.json"
                }
            ]
        }"#;
        let doc = SceneDocument::parse_str(json).expect("parse attachment object");
        assert_eq!(doc.objects[0].parent, None);
        assert_eq!(doc.objects[0].attachment, None);
        assert_eq!(doc.objects[1].parent, Some(22));
        assert_eq!(doc.objects[1].attachment.as_deref(), Some("head"));
    }

    #[test]
    fn parses_scene_json_with_dynamic_bindings_and_ignores_unknown_fields() {
        let json = r#"{
            "camera": { "center": "960 540 0", "eye": "960 540 100", "up": "0 1 0" },
            "general": {
                "clearcolor": "0 0 0",
                "bloom": true,
                "orthogonalprojection": { "width": 1920, "height": 1080 },
                "future_experimental_flag": 42
            },
            "objects": [
                {
                    "id": 1,
                    "name": "Background",
                    "image": "models/bg.json",
                    "origin": "960 540 0",
                    "alpha": { "user": "bg_opacity", "value": 0.9 },
                    "visible": { "script": "export function update(v) { return v; }", "value": true },
                    "effects": [
                        {
                            "file": "effects/waterwaves/effect.json",
                            "name": "Water Waves",
                            "visible": true,
                            "passes": [
                                {
                                    "combos": { "MASK": 1 },
                                    "constantshadervalues": { "speed": 2.5 },
                                    "textures": [null, "masks/water_mask.tex"]
                                }
                            ]
                        }
                    ],
                    "unmodeled_layer_key": "hello"
                }
            ]
        }"#;

        let doc = SceneDocument::parse_str(json).expect("valid scene.json");
        assert_eq!(doc.objects.len(), 1);
        assert_eq!(doc.objects[0].kind(), SceneObjectKind::ImageOrModel);
        assert_eq!(
            parse_vec3_str(doc.camera.center.as_deref().unwrap()),
            Some([960.0, 540.0, 0.0])
        );
    }

    #[test]
    fn empty_user_text_override_falls_back_to_authored_text() {
        let json = r#"{
            "objects": [
                {
                    "id": 5,
                    "name": "Time Difference 2",
                    "image": "models/x.json",
                    "text": { "user": "timedifference2", "value": "+12" }
                }
            ]
        }"#;
        let doc = SceneDocument::parse_str(json).expect("parse");
        let text = doc.objects[0].text.as_ref().expect("text");
        let mut props = BTreeMap::new();
        props.insert("timedifference2".to_string(), Value::String(String::new()));
        assert_eq!(text.resolve_text(&props), "+12");
        props.insert("timedifference2".to_string(), Value::Null);
        assert_eq!(text.resolve_text(&props), "+12");
        props.insert("timedifference2".to_string(), Value::String("-7".into()));
        assert_eq!(text.resolve_text(&props), "-7");
    }

    #[test]
    fn parses_dynamic_parallax_depth_and_numeric_dependencies() {
        let json = r#"{
            "objects": [
                {
                    "id": 5,
                    "name": "foreground",
                    "image": "models/fg.json",
                    "parallaxDepth": { "user": "depth", "value": "0.1 0.2" },
                    "dependencies": [989, 1287, { "type": "image", "id": 42, "mask": "x" }]
                }
            ]
        }"#;
        let doc = SceneDocument::parse_str(json).expect("parse dynamic parallax and numeric deps");
        assert_eq!(doc.objects.len(), 1);
        let obj = &doc.objects[0];
        let mut props = BTreeMap::new();
        props.insert("depth".to_string(), Value::String("0.3 0.4".to_string()));
        let resolved = obj
            .parallax_depth_camel
            .as_ref()
            .and_then(|d| d.resolve_value(&props));
        assert_eq!(resolved, Some(Value::String("0.3 0.4".to_string())));
        let ids: Vec<Option<u64>> = obj.dependencies.iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![Some(989), Some(1287), Some(42)]);
        assert_eq!(obj.dependencies[2].kind, "image");
        assert_eq!(obj.dependencies[2].mask.as_deref(), Some("x"));
    }
}
