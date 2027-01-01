use std::collections::BTreeMap;

use serde_json::Value;

use crate::doc::{DynamicValue, SceneObject, parse_vec2_str, parse_vec3_str};

pub(super) fn json_value_to_vec4(v: &Value) -> [f32; 4] {
    match v {
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0) as f32;
            return [f, f, f, f];
        }
        Value::Bool(b) => {
            let f = if *b { 1.0 } else { 0.0 };
            return [f, f, f, f];
        }
        Value::String(s) => {
            let mut out = [0.0f32; 4];
            let mut count = 0usize;
            for tok in s.split_whitespace().take(4) {
                if let Ok(f) = tok.parse::<f32>() {
                    out[count] = f;
                    count += 1;
                }
            }
            if count == 1 {
                return [out[0], out[0], out[0], out[0]];
            }
            return out;
        }
        Value::Array(arr) => {
            let mut out = [0.0f32; 4];
            for (i, item) in arr.iter().take(4).enumerate() {
                out[i] = item.as_f64().unwrap_or(0.0) as f32;
            }
            return out;
        }
        _ => return [0.0; 4],
    }
}

pub(super) fn resolve_maybe_dynamic(val: &Value, user_props: &BTreeMap<String, Value>) -> Value {
    if val.is_object()
        && let Ok(dv) = serde_json::from_value::<DynamicValue>(val.clone())
        && let Some(resolved) = dv.resolve_value(user_props)
    {
        return resolved;
    }
    return val.clone();
}

pub(super) fn json_to_combo_i64(val: &Value, user_props: &BTreeMap<String, Value>) -> i64 {
    let resolved = resolve_maybe_dynamic(val, user_props);
    match resolved {
        Value::Number(n) => return n.as_i64().unwrap_or(0),
        Value::Bool(b) => return i64::from(b),
        Value::String(s) => return s.trim().parse::<i64>().unwrap_or(0),
        _ => return 0,
    }
}

pub(super) fn dynamic_to_bool(
    dv: &DynamicValue,
    user_props: &BTreeMap<String, Value>,
) -> Option<bool> {
    match dv.resolve_value(user_props)? {
        Value::Bool(b) => return Some(b),
        Value::Number(n) => return Some(n.as_f64().unwrap_or(0.0) != 0.0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => return Some(true),
            "false" | "0" => return Some(false),
            _ => return None,
        },
        _ => return None,
    }
}

pub(super) fn dynamic_to_f32(
    dv: &DynamicValue,
    user_props: &BTreeMap<String, Value>,
) -> Option<f32> {
    match dv.resolve_value(user_props)? {
        Value::Number(n) => return n.as_f64().map(|f| f as f32),
        Value::String(s) => return s.split_whitespace().next()?.parse().ok(),
        Value::Bool(b) => return Some(if b { 1.0 } else { 0.0 }),
        _ => return None,
    }
}

fn dynamic_to_vec2(dv: &DynamicValue, user_props: &BTreeMap<String, Value>) -> Option<[f32; 2]> {
    match dv.resolve_value(user_props)? {
        Value::String(s) => return parse_vec2_str(&s),
        Value::Array(items) => {
            let x = items.first()?.as_f64()? as f32;
            let y = items.get(1)?.as_f64()? as f32;
            return Some([x, y]);
        }
        Value::Number(n) => {
            let v = n.as_f64()? as f32;
            return Some([v, v]);
        }
        _ => return None,
    }
}

pub(super) fn object_parallax_depth(
    obj: &SceneObject,
    user_props: &BTreeMap<String, Value>,
) -> [f32; 2] {
    return obj
        .parallax_depth_camel
        .as_ref()
        .or(obj.parallax_depth.as_ref())
        .and_then(|d| dynamic_to_vec2(d, user_props))
        .unwrap_or([0.0, 0.0]);
}

pub(super) fn dynamic_to_vec3(
    dv: &DynamicValue,
    user_props: &BTreeMap<String, Value>,
) -> Option<[f32; 3]> {
    match dv.resolve_value(user_props)? {
        Value::String(s) => return parse_vec3_str(&s),
        Value::Number(n) => return Some([n.as_f64()? as f32; 3]),
        _ => return None,
    }
}

pub(super) fn read_bool(
    value: Option<&DynamicValue>,
    user_props: &BTreeMap<String, Value>,
    default: bool,
) -> bool {
    return value
        .and_then(|d| dynamic_to_bool(d, user_props))
        .unwrap_or(default);
}

pub(super) fn read_f32(
    value: Option<&DynamicValue>,
    user_props: &BTreeMap<String, Value>,
    default: f32,
) -> f32 {
    return value
        .and_then(|d| dynamic_to_f32(d, user_props))
        .unwrap_or(default);
}

pub(super) fn read_vec3(
    value: Option<&DynamicValue>,
    user_props: &BTreeMap<String, Value>,
    default: [f32; 3],
) -> [f32; 3] {
    return value
        .and_then(|d| dynamic_to_vec3(d, user_props))
        .unwrap_or(default);
}
