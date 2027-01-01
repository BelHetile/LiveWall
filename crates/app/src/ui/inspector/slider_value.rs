//! Readout and value for a scene property slider use the same snapped number.
use serde_json::Value;

pub fn stepped(value: f64, min: f64, max: f64, step: f64) -> f64 {
    let value = if step > 0.0 { min + ((value - min) / step).round() * step } else { value };
    return value.clamp(min, max);
}

#[allow(clippy::cast_possible_truncation)]
pub fn number(value: f64) -> Value {
    let whole = value.fract().abs() < 1e-9 && value.abs() < 1e15;
    return if whole { Value::from(value.round() as i64) } else { Value::from((value * 1e6).round() / 1e6) };
}

pub fn slider_text(stored: &Value) -> String {
    stored.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scene_slider_shows_the_value_it_returns_for_nondecimal_steps() {
        for (input, step, expected) in [(0.23, 0.25, "0.25"), (2.47, 2.5, "2.5"), (0.0014, 0.001, "0.001")] {
            let stored = number(stepped(input, 0.0, 10.0, step));
            assert_eq!(slider_text(&stored), expected);
        }
    }
}
