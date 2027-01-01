use serde_json::{Value, json};

use super::Definition;
use super::parse::{Kind, number};

pub(super) const MAX_TEXT: usize = 16384;
pub fn parse_color(raw: &str) -> Option<(f64, f64, f64)> {
    let parts: Vec<f64> = raw
        .split_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<_, _>>()
        .ok()?;
    if parts.len() < 3 || parts.iter().take(3).any(|part| !part.is_finite()) {
        return None;
    }
    return Some((
        parts[0].clamp(0.0, 1.0),
        parts[1].clamp(0.0, 1.0),
        parts[2].clamp(0.0, 1.0),
    ));
}

fn trim_number(value: f64) -> String {
    let text = format!("{value:.6}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    return if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    };
}

pub fn format_color(r: f64, g: f64, b: f64) -> String {
    return format!(
        "{} {} {}",
        trim_number(r.clamp(0.0, 1.0)),
        trim_number(g.clamp(0.0, 1.0)),
        trim_number(b.clamp(0.0, 1.0))
    );
}

pub(super) fn same_value(kind: Kind, left: &Value, right: &Value) -> bool {
    return match kind {
        Kind::Bool => left.as_bool() == right.as_bool(),
        Kind::Slider => match (number(Some(left)), number(Some(right))) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-9,
            _ => false,
        },
        Kind::Combo => {
            left == right
                || match (scalar_text(left), scalar_text(right)) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                }
        }
        Kind::Color => match (left.as_str(), right.as_str()) {
            (Some(a), Some(b)) => match (parse_color(a), parse_color(b)) {
                (Some(a), Some(b)) => {
                    (a.0 - b.0).abs() <= 1e-4
                        && (a.1 - b.1).abs() <= 1e-4
                        && (a.2 - b.2).abs() <= 1e-4
                }
                _ => a == b,
            },
            _ => left == right,
        },
        Kind::TextInput | Kind::File | Kind::Directory | Kind::SceneTexture => {
            left.as_str().unwrap_or_default() == right.as_str().unwrap_or_default()
        }
        _ => left == right,
    };
}

pub(super) fn scalar_text(value: &Value) -> Option<String> {
    return match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    };
}

pub(super) fn slider_bounds(def: &Definition) -> (f64, f64, f64, u32) {
    let mut min = def.min.unwrap_or(0.0);
    let mut max = def.max.unwrap_or(1.0);
    if max < min {
        std::mem::swap(&mut min, &mut max);
    }
    if (max - min).abs() < f64::EPSILON {
        max = min + 1.0;
    }
    let precision = def.precision.unwrap_or(if def.fraction { 2 } else { 0 });
    let precision = precision.min(6);
    let step = def.step.filter(|step| *step > 0.0).unwrap_or_else(|| {
        if def.fraction {
            10_f64.powi(-i32::try_from(precision).unwrap_or(0))
        } else {
            1.0
        }
    });
    return (min, max, step, precision);
}

pub fn snap_slider(value: f64, min: f64, max: f64, step: f64, precision: u32) -> f64 {
    let value = if value.is_finite() { value } else { min };
    let clamped = value.clamp(min, max);
    let stepped = if step > 0.0 {
        min + ((clamped - min) / step).round() * step
    } else {
        clamped
    };
    let factor = 10_f64.powi(i32::try_from(precision.min(9)).unwrap_or(0));
    let rounded = (stepped * factor).round() / factor;
    return rounded.clamp(min, max);
}

fn number_value(value: f64) -> Value {
    return serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number);
}

pub(super) fn coerce(def: &Definition, value: &Value) -> Option<Value> {
    return match def.kind {
        Kind::Bool => match value {
            Value::Bool(flag) => Some(json!(flag)),
            Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" => Some(json!(true)),
                "false" | "0" => Some(json!(false)),
                _ => None,
            },
            _ => None,
        },
        Kind::Slider => {
            let raw = number(Some(value))?;
            let (min, max, step, precision) = slider_bounds(def);
            let rounded = snap_slider(raw, min, max, step, precision);
            Some(number_value(rounded))
        }
        Kind::Combo => {
            return def
                .options
                .iter()
                .find(|(_, option)| same_value(Kind::Combo, option, value))
                .map(|(_, option)| option.clone());
        }
        Kind::Color => {
            let (r, g, b) = parse_color(value.as_str()?)?;
            Some(json!(format_color(r, g, b)))
        }
        Kind::TextInput => {
            let text = value.as_str()?;
            if text.chars().count() > MAX_TEXT {
                return None;
            }
            Some(json!(text))
        }
        Kind::File | Kind::Directory | Kind::SceneTexture => {
            let path = value.as_str()?;
            if path.is_empty() {
                return Some(json!(""));
            }
            let safe = path.starts_with("files/")
                && !path.contains('\\')
                && !path.contains(':')
                && path
                    .split('/')
                    .all(|part| !part.is_empty() && part != "." && part != "..");
            return safe.then(|| json!(path));
        }
        _ => None,
    };
}
