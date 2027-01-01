use serde_json::Value;

use crate::render::particles::math::V3;

use super::{CONTROL_POINTS, Props};

#[derive(Clone, Copy)]
pub struct Entry<'a> {
    value: &'a Value,
    props: &'a Props,
}

impl<'a> Entry<'a> {
    pub fn new(value: &'a Value, props: &'a Props) -> Self {
        return Self { value, props };
    }

    pub(super) fn get(&self, key: &str) -> Option<&'a Value> {
        let mut value = self.value.get(key)?;
        for _ in 0..4 {
            let Some(object) = value.as_object() else {
                break;
            };
            let user = match object.get("user") {
                Some(Value::String(name)) => Some(name.as_str()),
                Some(Value::Object(user)) => user.get("name").and_then(Value::as_str),
                _ => None,
            };
            value = user
                .and_then(|name| self.props.get(name))
                .or_else(|| object.get("value"))?;
        }
        return Some(value);
    }

    pub(super) fn components(&self, key: &str) -> Option<([f64; 3], usize)> {
        match self.get(key)? {
            Value::Number(number) => return Some(([number.as_f64()?, 0.0, 0.0], 1)),
            Value::Bool(flag) => return Some(([f64::from(u8::from(*flag)), 0.0, 0.0], 1)),
            Value::String(text) => {
                let mut out = [0.0; 3];
                let mut count = 0;
                for part in text.split_whitespace().take(3) {
                    out[count] = part.parse().ok()?;
                    count += 1;
                }
                return (count > 0).then_some((out, count));
            }
            _ => return None,
        }
    }

    pub fn has(&self, key: &str) -> bool {
        return self.value.get(key).is_some();
    }

    pub fn has_number(&self, key: &str) -> bool {
        return self.components(key).is_some();
    }

    pub fn text(&self, key: &str) -> Option<&'a str> {
        return self.get(key)?.as_str();
    }

    pub(super) fn name(&self) -> String {
        return self.text("name").unwrap_or_default().to_lowercase();
    }

    pub fn number(&self, key: &str, fallback: f32) -> f32 {
        return self
            .components(key)
            .map(|(values, _)| values[0] as f32)
            .filter(|v| v.is_finite())
            .unwrap_or(fallback);
    }

    pub fn vector(&self, key: &str, fallback: V3) -> V3 {
        let Some((values, count)) = self.components(key) else {
            return fallback;
        };
        let out = V3(values.map(|v| v as f32));
        let out = if count == 1 { V3::splat(out[0]) } else { out };
        return if out.is_finite() { out } else { fallback };
    }

    pub fn integer(&self, key: &str, fallback: i32) -> i32 {
        return self
            .components(key)
            .map_or(fallback, |(values, _)| values[0] as i32);
    }

    pub(super) fn flag(&self, key: &str) -> bool {
        return self.integer(key, 0) != 0;
    }

    pub fn control_point(&self, key: &str, fallback: i32) -> usize {
        return self
            .integer(key, fallback)
            .clamp(0, CONTROL_POINTS as i32 - 1) as usize;
    }

    pub(super) fn list(&self, key: &str) -> Vec<Entry<'a>> {
        return self
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|value| Entry::new(value, self.props))
            .collect();
    }
}
