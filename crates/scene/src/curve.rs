use glam::Vec4;
use serde_json::Value;

use crate::value::{self, Data, flag, number};

const CHANNELS: [&str; 4] = ["c0", "c1", "c2", "c3"];
const SEARCH_STEPS: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    frame: f32,
    value: f32,
    back: Option<(f32, f32)>,
    front: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Loop,
    Mirror,
    Single,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub name: String,
    pub rate: f32,
    pub length: f32,
    channels: Vec<Vec<Key>>,
    mode: Mode,
    relative: bool,
}

fn handle(value: &Value) -> Option<(f32, f32)> {
    return flag(&value["enabled"], false).then(|| (number(&value["x"], 0.0), number(&value["y"], 0.0)));
}

fn keys(value: &Value) -> Option<Vec<Key>> {
    let mut keys: Vec<Key> = value
        .as_array()?
        .iter()
        .map(|key| Key {
            frame: number(&key["frame"], 0.0),
            value: number(&key["value"], 0.0),
            back: handle(&key["back"]),
            front: handle(&key["front"]),
        })
        .collect();
    keys.sort_by(|left, right| left.frame.total_cmp(&right.frame));
    return Some(keys);
}

fn between(from: Key, to: Key, frame: f32) -> f32 {
    let span = to.frame - from.frame;
    if span <= 0.0 {
        return to.value;
    }
    let (Some(front), Some(back)) = (from.front, to.back) else {
        return from.value + (to.value - from.value) * (frame - from.frame) / span;
    };
    let points = [
        (from.frame, from.value),
        (from.frame + front.0.clamp(0.0, span), from.value + front.1),
        (to.frame + back.0.clamp(-span, 0.0), to.value + back.1),
        (to.frame, to.value),
    ];
    let curve = |part: fn((f32, f32)) -> f32, t: f32| {
        let rest = 1.0 - t;
        let weights = [rest * rest * rest, 3.0 * rest * rest * t, 3.0 * rest * t * t, t * t * t];
        return points.iter().zip(weights).map(|(point, weight)| part(*point) * weight).sum::<f32>();
    };
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..SEARCH_STEPS {
        let middle = f32::midpoint(low, high);
        if curve(|point| point.0, middle) < frame {
            low = middle;
        } else {
            high = middle;
        }
    }
    return curve(|point| point.1, f32::midpoint(low, high));
}

fn sample(keys: &[Key], frame: f32) -> f32 {
    let next = keys.partition_point(|key| key.frame <= frame);
    return match (next.checked_sub(1).and_then(|index| keys.get(index)), keys.get(next)) {
        (Some(from), Some(to)) => between(*from, *to, frame),
        (Some(only), None) | (None, Some(only)) => only.value,
        (None, None) => 0.0,
    };
}

impl Animation {
    pub fn parse(note: &Value) -> Option<Self> {
        let channels: Vec<Vec<Key>> = CHANNELS.iter().map_while(|name| keys(note.get(name)?)).collect();
        if channels.iter().all(Vec::is_empty) {
            return None;
        }
        let options = &note["options"];
        let last = channels.iter().flatten().map(|key| key.frame).fold(0.0, f32::max);
        let name = value::text(&options["name"]).or_else(|| value::text(&note["name"])).unwrap_or_default();
        return Some(Self {
            name,
            rate: number(&options["fps"], 30.0).clamp(0.1, 1000.0),
            length: number(&options["length"], last).max(1.0),
            mode: match options["mode"].as_str().unwrap_or("loop") {
                "mirror" => Mode::Mirror,
                "single" => Mode::Single,
                _ => Mode::Loop,
            },
            relative: flag(&note["relative"], flag(&options["relative"], false)),
            channels,
        });
    }

    pub fn at(&self, seconds: f64, start: &Data) -> Data {
        let length = f64::from(self.length);
        let frame = seconds.max(0.0) * f64::from(self.rate);
        let frame = match self.mode {
            Mode::Loop => frame % length,
            Mode::Single => frame.min(length),
            Mode::Mirror => {
                let turn = frame % (length * 2.0);
                if turn > length { length * 2.0 - turn } else { turn }
            }
        };
        let base = if self.relative { start.vector() } else { Vec4::ZERO };
        #[allow(clippy::cast_possible_truncation)]
        let values: Vec<f32> =
            self.channels.iter().enumerate().map(|(index, keys)| base[index] + sample(keys, frame as f32)).collect();
        return Data::from_numbers(&values);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn animation(mode: &str) -> Animation {
        return Animation::parse(&json!({
            "c0": [{ "frame": 0, "value": 0 }, { "frame": 10, "value": 5 }],
            "c1": [{ "frame": 0, "value": 1 }],
            "options": { "fps": 10, "length": 10, "mode": mode },
        }))
        .expect("animation");
    }

    fn first(data: &Data) -> f32 {
        return data.vector().x;
    }

    fn close(left: f32, right: f32) -> bool {
        return (left - right).abs() < 0.01;
    }

    #[test]
    fn keys_are_joined_and_repeat_by_mode() {
        let start = Data::Number(0.0);
        assert_eq!(animation("loop").at(0.5, &start), Data::from_numbers(&[2.5, 1.0]));
        assert!(close(first(&animation("loop").at(1.2, &start)), 1.0));
        assert!(close(first(&animation("mirror").at(1.2, &start)), 4.0));
        assert!(close(first(&animation("single").at(9.0, &start)), 5.0));
    }

    #[test]
    fn handles_bend_the_curve_but_keep_its_ends() {
        let eased = Animation::parse(&json!({
            "c0": [
                { "frame": 0, "value": 0, "front": { "enabled": true, "x": 5, "y": 0 } },
                { "frame": 10, "value": 1, "back": { "enabled": true, "x": -5, "y": 0 } },
            ],
            "options": { "fps": 10, "length": 10, "mode": "single" },
        }))
        .expect("animation");
        let at = |seconds: f64| first(&eased.at(seconds, &Data::Number(0.0)));
        assert!(close(at(0.0), 0.0) && close(at(0.5), 0.5) && close(at(1.0), 1.0));
        assert!(at(0.2) < 0.15 && at(0.8) > 0.85);
    }

    #[test]
    fn relative_curves_add_to_the_start() {
        let mut moving = animation("loop");
        moving.relative = true;
        assert!(close(first(&moving.at(0.5, &Data::Number(10.0))), 12.5));
        assert!(Animation::parse(&json!({ "c0": [] })).is_none());
        assert!(Animation::parse(&json!({})).is_none());
    }
}
