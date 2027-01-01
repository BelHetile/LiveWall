use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn unwrap_bound_value(val: &Value) -> &Value {
    match val {
        Value::Object(map) => return map.get("value").unwrap_or(val),
        _ => return val,
    }
}

pub fn opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let inner = unwrap_bound_value(&val);
    return Ok(match inner {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s
            .split_whitespace()
            .next()
            .and_then(|first| first.parse::<f64>().ok()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    });
}

pub fn opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let inner = unwrap_bound_value(&val);
    return Ok(match inner {
        Value::Number(n) => n.as_u64().or_else(|| {
            return n.as_f64().filter(|f| *f >= 0.0).map(|f| f.round() as u64);
        }),
        Value::String(s) => s
            .split_whitespace()
            .next()
            .and_then(|first| first.parse::<f64>().ok())
            .filter(|f| *f >= 0.0)
            .map(|f| f.round() as u64),
        _ => None,
    });
}

pub fn u32_or_default<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    return Ok(opt_u32(deserializer)?.unwrap_or(0));
}

pub fn i32_or_default<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: Deserializer<'de>,
{
    return Ok(opt_i32(deserializer)?.unwrap_or(0));
}

pub fn usize_or_default<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: Deserializer<'de>,
{
    return Ok(opt_u64(deserializer)?
        .and_then(|u| usize::try_from(u).ok())
        .unwrap_or(0));
}

pub fn string_or_default<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    return Ok(match raw {
        Some(Value::String(s)) => s,
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    });
}

pub fn opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    return Ok(match raw {
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    });
}

pub fn vec_lenient<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    match val {
        Value::Array(items) => {
            return Ok(items
                .into_iter()
                .filter_map(|item| serde_json::from_value::<T>(item).ok())
                .collect());
        }
        other => return Ok(serde_json::from_value::<T>(other).into_iter().collect()),
    }
}

pub fn vec_opt_string<'de, D>(deserializer: D) -> Result<Vec<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(Value::Array(items)) = raw else {
        return Ok(Vec::new());
    };
    return Ok(items
        .into_iter()
        .map(|v| match v {
            Value::String(s) if !s.is_empty() => return Some(s),
            _ => return None,
        })
        .collect());
}

pub fn btreemap_lenient<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(Value::Object(map)) = raw else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (k, v) in map {
        if let Ok(parsed) = serde_json::from_value::<T>(v) {
            out.insert(k, parsed);
        }
    }
    return Ok(out);
}

pub fn opt_f32<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let inner = unwrap_bound_value(&val);
    return Ok(match inner {
        Value::Number(n) => n.as_f64().map(|f| f as f32),
        Value::String(s) => s
            .split_whitespace()
            .next()
            .and_then(|first| first.parse::<f32>().ok()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    });
}

pub fn opt_u32<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let inner = unwrap_bound_value(&val);
    return Ok(match inner {
        Value::Number(n) => n.as_u64().and_then(|u| u32::try_from(u).ok()).or_else(|| {
            return n.as_f64().filter(|f| *f >= 0.0).map(|f| f.round() as u32);
        }),
        Value::String(s) => s
            .split_whitespace()
            .next()
            .and_then(|first| first.parse::<f64>().ok())
            .filter(|f| *f >= 0.0)
            .map(|f| f.round() as u32),
        _ => None,
    });
}

pub fn opt_i32<'de, D>(deserializer: D) -> Result<Option<i32>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let inner = unwrap_bound_value(&val);
    return Ok(match inner {
        Value::Number(n) => n
            .as_i64()
            .and_then(|i| i32::try_from(i).ok())
            .or_else(|| n.as_f64().map(|f| f.round() as i32)),
        Value::String(s) => s
            .split_whitespace()
            .next()
            .and_then(|first| first.parse::<f64>().ok())
            .map(|f| f.round() as i32),
        _ => None,
    });
}

pub fn opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(None);
    };
    let inner = unwrap_bound_value(&val);
    return Ok(match inner {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_f64().map(|f| f != 0.0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" | "" => Some(false),
            _ => None,
        },
        _ => None,
    });
}

pub fn vec_or_null<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    return Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default());
}

pub fn vec_string_or_single<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    return Ok(match val {
        Value::Array(arr) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Value::String(s) if !s.is_empty() => vec![s],
        _ => Vec::new(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "opt_f32")]
        a: Option<f32>,
        #[serde(default, deserialize_with = "opt_bool")]
        b: Option<bool>,
        #[serde(default, deserialize_with = "opt_u32")]
        c: Option<u32>,
        #[serde(default, deserialize_with = "vec_string_or_single")]
        d: Vec<String>,
        #[serde(default, deserialize_with = "vec_or_null")]
        e: Vec<i32>,
    }

    #[test]
    fn tolerates_bound_objects_strings_and_null_arrays() {
        let s: Sample = serde_json::from_str(
            r#"{
                "a": {"user": "p", "value": "32.5 16.0"},
                "b": {"user": "flag", "value": 1},
                "c": "4.0",
                "d": "sounds/rain.mp3",
                "e": null
            }"#,
        )
        .unwrap();
        assert_eq!(s.a, Some(32.5));
        assert_eq!(s.b, Some(true));
        assert_eq!(s.c, Some(4));
        assert_eq!(s.d, vec!["sounds/rain.mp3"]);
        assert!(s.e.is_empty());
    }

    #[test]
    fn isolates_malformed_scene_objects_and_handles_jsonc_project_and_scene() {
        let raw_scene = "\u{feff}{\n  // Workshop comment\n  \"general\": { \"orthogonalprojection\": { \"width\": \"1920\", \"height\": 1080.0, }, },\n  \"objects\": [\n    { \"id\": 1, \"name\": \"Valid\", \"image\": \"models/bg.json\", },\n    \"completely_alien_future_node\",\n  ],\n}";
        let doc = crate::doc::SceneDocument::parse_str(raw_scene)
            .expect("JSONC scene with malformed object must still parse");
        assert_eq!(doc.objects.len(), 1);
        assert_eq!(doc.objects[0].name, "Valid");
        let ortho = doc.general.orthogonalprojection.unwrap();
        assert_eq!((ortho.width, ortho.height), (1920, 1080));
    }
}
