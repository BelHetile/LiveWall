use std::collections::BTreeMap;

use rquickjs::{Ctx, FromJs, Function, IntoJs, TypedArray, Value as JsValue};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::script::ScriptError;

#[derive(Debug, Clone, PartialEq)]
pub enum ScriptValue {
    Float(f32),
    Bool(bool),
    String(String),
    Vec3([f32; 3]),
}

#[derive(Debug, Clone)]
pub struct ScriptBoneInfo {
    pub name: String,
    pub parent: i32,
    pub local: [f32; 16],
}

#[derive(Debug, Clone)]
pub struct ScriptAttachmentInfo {
    pub name: String,
    pub bone: usize,
    pub local: [f32; 16],
}

#[derive(Debug, Clone)]
pub struct ScriptLayerInfo {
    pub key: u32,
    pub id: Option<u64>,
    pub name: String,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    pub angles: [f32; 3],
    pub alpha: f32,
    pub visible: bool,
    pub color: [f32; 3],
    pub text: String,
    pub volume: f32,
    pub size: Option<[f32; 2]>,
    pub solid: bool,
    pub bone_count: usize,
    pub bones: Vec<ScriptBoneInfo>,
    pub attachments: Vec<ScriptAttachmentInfo>,
    pub is_camera: bool,
    pub bounds: Option<[f32; 4]>,
    pub clickable: bool,
    pub effects: JsonValue,
    pub config: JsonValue,
}

impl Default for ScriptLayerInfo {
    fn default() -> Self {
        return Self {
            key: 0,
            id: None,
            name: String::new(),
            origin: [0.0; 3],
            scale: [1.0; 3],
            angles: [0.0; 3],
            alpha: 1.0,
            visible: true,
            color: [1.0; 3],
            text: String::new(),
            volume: 1.0,
            size: None,
            solid: false,
            bone_count: 0,
            bones: Vec::new(),
            attachments: Vec::new(),
            is_camera: false,
            bounds: None,
            clickable: true,
            effects: JsonValue::Null,
            config: JsonValue::Null,
        };
    }
}

#[derive(Debug, Clone, Default)]
pub struct LayerChange {
    pub key: u32,
    pub origin: Option<[f32; 3]>,
    pub scale: Option<[f32; 3]>,
    pub angles: Option<[f32; 3]>,
    pub alpha: Option<f32>,
    pub visible: Option<bool>,
    pub color: Option<[f32; 3]>,
    pub text: Option<String>,
    pub tex_frame: Option<usize>,
    pub volume: Option<f32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum ScriptLayerOp {
    Create {
        key: u32,
        mesh: Option<u32>,
        object: JsonValue,
    },
    Destroy {
        key: u32,
    },
    Parent {
        key: u32,
        parent: Option<u32>,
        attachment: Option<String>,
    },
    Material {
        key: u32,
        effect: Option<usize>,
        pass: Option<usize>,
        name: String,
        value: [f32; 4],
    },
    Effect {
        key: u32,
        effect: usize,
        visible: bool,
    },
    Video {
        video: usize,
        time: f64,
    },
    Particle {
        key: u32,
        command: ParticleCommand,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParticleCommand {
    Play,
    Pause,
    Stop,
    Emit(i32),
    Set(String, [f32; 3]),
}

pub type ScriptBoneWrite = (bool, usize, [f32; 16]);
pub type ScriptLayerBones = (u32, Vec<[f32; 16]>, Vec<[f32; 16]>);
pub type ScriptLayerBoneOverrides = (u32, Vec<ScriptBoneWrite>);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct CameraTransformPayload {
    pub eye: [f32; 3],
    pub center: [f32; 3],
    pub up: [f32; 3],
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SceneScriptOps {
    pub layer_ops: Vec<ScriptLayerOp>,
    pub sound_triggers: Vec<String>,
    pub order: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshEdit {
    Apply,
    Replace,
    Remove,
}

#[derive(Debug, Clone)]
pub enum MeshOp {
    Shape {
        mesh: u32,
        shape: usize,
        edit: MeshEdit,
        vertices: Option<Vec<f32>>,
        indices: Option<Vec<u32>>,
        format: Option<String>,
        material: Option<String>,
    },
    Drop(u32),
}

pub(super) struct Numbers(pub Vec<f64>);

impl<'js> IntoJs<'js> for Numbers {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<JsValue<'js>> {
        return TypedArray::new(ctx.clone(), self.0)?.into_js(ctx);
    }
}

impl<'js> FromJs<'js> for Numbers {
    fn from_js(ctx: &Ctx<'js>, value: JsValue<'js>) -> rquickjs::Result<Self> {
        let array = TypedArray::<'js, f64>::from_js(ctx, value)?;
        let bytes = unsafe { array.as_bytes() }.unwrap_or_default();
        let (numbers, _) = bytes.as_chunks();
        return Ok(Self(
            numbers.iter().map(|b| f64::from_ne_bytes(*b)).collect(),
        ));
    }
}

pub(super) struct Json(pub String);

impl Json {
    pub(super) fn of(value: &impl serde::Serialize) -> Self {
        return Self(serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()));
    }
}

impl<'js> IntoJs<'js> for Json {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<JsValue<'js>> {
        return ctx.json_parse(self.0);
    }
}

pub(super) fn script_value_to_js<'js>(
    ctx: &Ctx<'js>,
    val: &ScriptValue,
) -> Result<JsValue<'js>, ScriptError> {
    match val {
        ScriptValue::Float(v) => return Ok(JsValue::new_float(ctx.clone(), f64::from(*v))),
        ScriptValue::Bool(b) => return Ok(JsValue::new_bool(ctx.clone(), *b)),
        ScriptValue::String(s) => {
            return rquickjs::String::from_str(ctx.clone(), s)
                .map(rquickjs::String::into_value)
                .map_err(|e| ScriptError::RuntimeInit(e.to_string()));
        }
        ScriptValue::Vec3(v) => {
            let make: Function = ctx
                .globals()
                .get("__weMakeVec3")
                .map_err(|e| ScriptError::RuntimeInit(e.to_string()))?;
            return make
                .call((f64::from(v[0]), f64::from(v[1]), f64::from(v[2])))
                .map_err(|e| ScriptError::RuntimeInit(e.to_string()));
        }
    }
}

pub(super) fn js_to_script_value(val: &JsValue<'_>, template: &ScriptValue) -> ScriptValue {
    if val.is_undefined() || val.is_null() {
        return template.clone();
    }
    match template {
        ScriptValue::Float(def) => {
            let n = val
                .as_number()
                .map(|v| v as f32)
                .or_else(|| {
                    return val
                        .as_bool()
                        .map(|b| if b { return 1.0 } else { return 0.0 });
                })
                .unwrap_or(*def);
            return ScriptValue::Float(if n.is_finite() { n } else { *def });
        }
        ScriptValue::Bool(def) => {
            let b = val
                .as_bool()
                .or_else(|| val.as_number().map(|n| n != 0.0))
                .unwrap_or(*def);
            return ScriptValue::Bool(b);
        }
        ScriptValue::String(def) => {
            if let Some(s) = val.as_string().and_then(|js| js.to_string().ok()) {
                return ScriptValue::String(s);
            } else if let Some(n) = val.as_number() {
                return ScriptValue::String(format!("{n}"));
            } else if let Some(b) = val.as_bool() {
                return ScriptValue::String(b.to_string());
            }
            return ScriptValue::String(def.clone());
        }
        ScriptValue::Vec3(def) => {
            if let Some(obj) = val.as_object() {
                let x = obj.get::<_, f64>("x").map_or(def[0], |v| v as f32);
                let y = obj.get::<_, f64>("y").map_or(def[1], |v| v as f32);
                let z = obj.get::<_, f64>("z").map_or(def[2], |v| v as f32);
                return ScriptValue::Vec3([x, y, z]);
            } else if let Some(n) = val.as_number() {
                let f = n as f32;
                return ScriptValue::Vec3([f, f, f]);
            }
            return ScriptValue::Vec3(*def);
        }
    }
}

pub(super) fn format_js_error(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if matches!(err, rquickjs::Error::Exception) {
        let exc = ctx.catch();
        if let Some(obj) = exc.as_object()
            && let Ok(msg) = obj.get::<_, String>("message")
        {
            return msg;
        }
        if let Some(s) = exc.as_string().and_then(|s| s.to_string().ok()) {
            return s;
        }
    }
    return err.to_string();
}

pub(super) fn resolve_script_properties_map(
    script_props: Option<&JsonValue>,
    user_props: &BTreeMap<String, JsonValue>,
) -> BTreeMap<String, JsonValue> {
    let Some(JsonValue::Object(map)) = script_props else {
        return BTreeMap::new();
    };
    let mut resolved = BTreeMap::new();
    for (key, val) in map {
        let eff = if let Some(obj) = val.as_object() {
            if let Some(user_val) = obj.get("user") {
                if let Some(user_key) = user_val.as_str() {
                    user_props
                        .get(user_key)
                        .cloned()
                        .or_else(|| obj.get("value").cloned())
                        .unwrap_or(JsonValue::Null)
                } else if let Some(cond_obj) = user_val.as_object() {
                    let name = cond_obj
                        .get("name")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("");
                    let expected = cond_obj.get("condition");
                    match (user_props.get(name), expected) {
                        (Some(actual), Some(exp)) => {
                            JsonValue::Bool(json_loosely_equal(actual, exp))
                        }
                        (Some(actual), None) => actual.clone(),
                        _ => obj.get("value").cloned().unwrap_or(JsonValue::Null),
                    }
                } else {
                    obj.get("value").cloned().unwrap_or_else(|| val.clone())
                }
            } else if let Some(inner) = obj.get("value") {
                inner.clone()
            } else {
                val.clone()
            }
        } else {
            val.clone()
        };
        resolved.insert(key.clone(), eff);
    }
    return resolved;
}

fn json_loosely_equal(a: &JsonValue, b: &JsonValue) -> bool {
    if a == b {
        return true;
    }
    let sa = match a {
        JsonValue::String(s) => s.trim().to_string(),
        other => other.to_string(),
    };
    let sb = match b {
        JsonValue::String(s) => s.trim().to_string(),
        other => other.to_string(),
    };
    return sa.eq_ignore_ascii_case(&sb);
}

pub(super) fn layer_info_to_json(info: &ScriptLayerInfo) -> String {
    return serde_json::json!({
        "key": info.key,
        "id": info.id,
        "name": info.name,
        "origin": info.origin,
        "scale": info.scale,
        "angles": info.angles,
        "alpha": info.alpha,
        "visible": info.visible,
        "color": info.color,
        "text": info.text,
        "volume": info.volume,
        "size": info.size,
        "solid": info.solid,
        "boneCount": info.bone_count,
        "bones": info.bones.iter().map(|b| serde_json::json!({
            "name": b.name,
            "parent": b.parent,
            "local": b.local,
        })).collect::<Vec<_>>(),
        "attachments": info.attachments.iter().map(|a| serde_json::json!({
            "name": a.name,
            "bone": a.bone,
            "local": a.local,
        })).collect::<Vec<_>>(),
        "camera": info.is_camera,
        "bounds": info.bounds,
        "clickable": info.clickable,
        "effects": info.effects,
        "config": info.config,
    })
    .to_string();
}

pub(super) fn bone_write(numbers: &[f64; 18]) -> ScriptBoneWrite {
    let matrix = std::array::from_fn(|i| numbers[i + 2] as f32);
    return (numbers[1] != 0.0, numbers[0] as usize, matrix);
}

pub(super) fn read_layer_change(numbers: &mut impl Iterator<Item = f64>) -> Option<LayerChange> {
    let key = numbers.next()? as u32;
    let mask = numbers.next()? as u32;
    let mut change = LayerChange {
        key,
        ..LayerChange::default()
    };
    if mask & 1 != 0 {
        change.origin = Some(read_vector(numbers)?);
    }
    if mask & 2 != 0 {
        change.scale = Some(read_vector(numbers)?);
    }
    if mask & 4 != 0 {
        change.angles = Some(read_vector(numbers)?);
    }
    if mask & 8 != 0 {
        change.alpha = Some(numbers.next()? as f32);
    }
    if mask & 16 != 0 {
        change.visible = Some(numbers.next()? != 0.0);
    }
    if mask & 32 != 0 {
        change.color = Some(read_vector(numbers)?);
    }
    if mask & 64 != 0 {
        let length = numbers.next()? as usize;
        let units: Vec<u16> = numbers.take(length).map(|unit| unit as u16).collect();
        change.text = Some(String::from_utf16_lossy(&units));
    }
    if mask & 128 != 0 {
        change.volume = Some(numbers.next()? as f32);
    }
    if mask & 256 != 0 {
        change.tex_frame = Some(numbers.next()? as usize);
    }
    return Some(change);
}

fn read_vector(numbers: &mut impl Iterator<Item = f64>) -> Option<[f32; 3]> {
    return Some([
        numbers.next()? as f32,
        numbers.next()? as f32,
        numbers.next()? as f32,
    ]);
}
