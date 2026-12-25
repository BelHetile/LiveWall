use glam::{Vec2, Vec3, Vec4};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    Flag(bool),
    Number(f32),
    Vector(Vec4, usize),
    Text(String),
}

impl Data {
    pub fn read(value: &Value) -> Option<Self> {
        return match value {
            Value::Bool(on) => Some(Self::Flag(*on)),
            #[allow(clippy::cast_possible_truncation)]
            Value::Number(number) => Some(Self::Number(number.as_f64()? as f32)),
            Value::String(text) => {
                Some(numbers(text).map_or_else(|| Self::Text(text.clone()), |list| Self::from_numbers(&list)))
            }
            Value::Object(map) => Self::read(map.get("value")?),
            Value::Array(list) => {
                #[allow(clippy::cast_possible_truncation)]
                let list: Option<Vec<f32>> = list.iter().map(|item| item.as_f64().map(|item| item as f32)).collect();
                list.filter(|list| (1..=4).contains(&list.len())).map(|list| Self::from_numbers(&list))
            }
            Value::Null => None,
        };
    }

    pub fn from_numbers(list: &[f32]) -> Self {
        if let [number] = list {
            return Self::Number(*number);
        }
        let mut vector = Vec4::ZERO;
        for (slot, number) in vector.as_mut().iter_mut().zip(list) {
            *slot = *number;
        }
        return Self::Vector(vector, list.len().min(4));
    }

    pub fn flag(&self) -> bool {
        return match self {
            Self::Flag(on) => *on,
            Self::Number(number) => *number != 0.0,
            Self::Vector(vector, _) => vector.x != 0.0,
            Self::Text(text) => !matches!(text.trim(), "" | "0" | "false"),
        };
    }

    pub fn number(&self) -> f32 {
        return match self {
            Self::Flag(on) => f32::from(u8::from(*on)),
            Self::Number(number) => *number,
            Self::Vector(vector, _) => vector.x,
            Self::Text(text) => text.trim().parse().unwrap_or(0.0),
        };
    }

    pub fn vector(&self) -> Vec4 {
        return match self {
            Self::Vector(vector, _) => *vector,
            Self::Text(text) => numbers(text).map_or(Vec4::ZERO, |list| Self::from_numbers(&list).vector()),
            other => Vec4::splat(other.number()),
        };
    }

    pub fn is_finite(&self) -> bool {
        return match self {
            Self::Number(number) => number.is_finite(),
            Self::Vector(vector, _) => vector.is_finite(),
            Self::Flag(_) | Self::Text(_) => true,
        };
    }

    pub fn vec3(&self) -> Vec3 {
        return self.vector().truncate();
    }

    pub fn vec2(&self) -> Vec2 {
        return self.vec3().truncate();
    }

    pub fn text(&self) -> String {
        return match self {
            Self::Flag(on) => on.to_string(),
            Self::Number(number) => number.to_string(),
            Self::Vector(vector, size) => {
                vector.to_array()[..*size].iter().map(ToString::to_string).collect::<Vec<_>>().join(" ")
            }
            Self::Text(text) => text.clone(),
        };
    }
}

fn numbers(text: &str) -> Option<Vec<f32>> {
    let list: Option<Vec<f32>> = text.split_whitespace().map(|word| word.parse().ok()).collect();
    return list.filter(|list| (1..=4).contains(&list.len()) && list.iter().all(|number| number.is_finite()));
}

pub fn plain(value: &Value) -> &Value {
    return value.as_object().and_then(|map| map.get("value")).unwrap_or(value);
}

pub fn number(value: &Value, fallback: f32) -> f32 {
    return Data::read(value).map_or(fallback, |data| data.number());
}

pub fn flag(value: &Value, fallback: bool) -> bool {
    return Data::read(value).map_or(fallback, |data| data.flag());
}

pub fn vec2(value: &Value, fallback: Vec2) -> Vec2 {
    return Data::read(value).map_or(fallback, |data| data.vec2());
}

pub fn vec3(value: &Value, fallback: Vec3) -> Vec3 {
    return Data::read(value).map_or(fallback, |data| data.vec3());
}

pub fn text(value: &Value) -> Option<String> {
    return match plain(value) {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    };
}

pub fn identifier(value: &Value) -> Option<i64> {
    return match plain(value) {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn values_come_in_many_spellings() {
        assert_eq!(Data::read(&json!("1 0.5 0")), Some(Data::Vector(Vec4::new(1.0, 0.5, 0.0, 0.0), 3)));
        assert_eq!(Data::read(&json!("0.25")), Some(Data::Number(0.25)));
        assert_eq!(Data::read(&json!({ "user": "speed", "value": 2 })), Some(Data::Number(2.0)));
        assert_eq!(Data::read(&json!("12 o'clock")), Some(Data::Text("12 o'clock".into())));
        assert_eq!(Data::read(&json!("nan 1")), Some(Data::Text("nan 1".into())));
        assert_eq!(Data::read(&json!([1, 2])), Some(Data::Vector(Vec4::new(1.0, 2.0, 0.0, 0.0), 2)));
        assert_eq!(Data::read(&json!(null)), None);
        assert_eq!(vec3(&json!(2), Vec3::ZERO), Vec3::splat(2.0));
        assert_eq!(text(&json!({ "value": "12" })).as_deref(), Some("12"));
    }

    #[test]
    fn flags_read_like_the_editor_writes_them() {
        assert!(flag(&json!(true), false) && flag(&json!("1"), false) && flag(&json!(null), true));
        assert!(!flag(&json!(0), true) && !flag(&json!("false"), true));
        assert_eq!(Data::Vector(Vec4::new(1.0, 0.5, 0.0, 0.0), 2).text(), "1 0.5");
    }
}
