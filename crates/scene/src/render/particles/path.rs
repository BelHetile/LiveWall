use std::rc::Rc;

use serde_json::Value;

use super::math::{M4, V3, v3};

const EPSILON: f32 = f32::EPSILON;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    Automatic,
    Mirrored,
    Free,
    Sharp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPoint {
    pub id: u64,
    pub mode: PathMode,
    pub position: V3,
    pub incoming: V3,
    pub outgoing: V3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSample {
    pub position: V3,
    pub tangent: V3,
    pub distance: f32,
}

#[derive(Debug, Clone)]
pub struct Path {
    pub closed: bool,
    pub samples: Vec<PathSample>,
}

pub fn parse_vector3(value: &Value) -> Option<V3> {
    match value {
        Value::String(text) => {
            let mut out = [0.0f32; 3];
            let mut count = 0usize;
            for part in text.split_whitespace().take(3) {
                out[count] = part.parse().ok()?;
                count += 1;
            }
            return (count == 3 && out.iter().all(|v| v.is_finite())).then_some(V3(out));
        }
        Value::Array(items) => {
            if items.len() < 3 {
                return None;
            }
            let mut out = [0.0f32; 3];
            for (slot, item) in out.iter_mut().zip(items) {
                *slot = item.as_f64()? as f32;
            }
            return out.iter().all(|v| v.is_finite()).then_some(V3(out));
        }
        Value::Object(map) => {
            let x = map.get("x")?.as_f64()? as f32;
            let y = map.get("y")?.as_f64()? as f32;
            let z = map.get("z")?.as_f64()? as f32;
            return [x, y, z]
                .iter()
                .all(|v| v.is_finite())
                .then_some(v3(x, y, z));
        }
        _ => return None,
    }
}

fn parse_id(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => {
            let f = number.as_f64()?;
            return (f >= 0.0 && f.fract() == 0.0).then_some(f as u64);
        }
        _ => return None,
    }
}

fn parse_mode(value: Option<&Value>) -> PathMode {
    let Some(value) = value else {
        return PathMode::Automatic;
    };
    let number = match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    return match number {
        Some(1) => PathMode::Mirrored,
        Some(2) => PathMode::Free,
        Some(3) => PathMode::Sharp,
        _ => PathMode::Automatic,
    };
}

fn parse_closed(value: Option<&Value>) -> bool {
    return match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true") || text == "1",
        Some(Value::Number(number)) => number.as_f64().is_some_and(|v| v != 0.0),
        _ => false,
    };
}

impl Path {
    pub fn from_json(json: &Value, quality: i32) -> Self {
        let Some(root) = json.as_object() else {
            return Self::build(Vec::new(), false, quality);
        };
        if let Some(text) = root.get("__text").and_then(Value::as_str)
            && let Ok(value) = crate::json::parse::<Value>(text.as_bytes())
        {
            return Self::from_json(&value, quality);
        }
        let closed = parse_closed(root.get("closed"));
        let Some(entries) = root.get("points").and_then(Value::as_array) else {
            return Self::build(
                vec![
                    PathPoint {
                        id: 1,
                        mode: PathMode::Automatic,
                        position: V3::ZERO,
                        incoming: V3::ZERO,
                        outgoing: V3::ZERO,
                    },
                    PathPoint {
                        id: 2,
                        mode: PathMode::Automatic,
                        position: v3(200.0, 0.0, 0.0),
                        incoming: V3::ZERO,
                        outgoing: V3::ZERO,
                    },
                ],
                closed,
                quality,
            );
        };
        let mut authored = std::collections::HashSet::new();
        for entry in entries {
            if let Some(id) = entry
                .as_object()
                .and_then(|e| e.get("id"))
                .and_then(parse_id)
            {
                authored.insert(id);
            }
        }
        let mut assigned = std::collections::HashSet::new();
        let mut next = 1u64;
        let mut points = Vec::new();
        for entry in entries {
            if points.len() >= 1024 {
                break;
            }
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let Some(position) = entry.get("position").and_then(parse_vector3) else {
                continue;
            };
            let mut point = PathPoint {
                id: 0,
                mode: parse_mode(entry.get("mode")),
                position,
                incoming: entry
                    .get("incoming")
                    .and_then(parse_vector3)
                    .unwrap_or(V3::ZERO),
                outgoing: entry
                    .get("outgoing")
                    .and_then(parse_vector3)
                    .unwrap_or(V3::ZERO),
            };
            if let Some(authored_id) = entry.get("id").and_then(parse_id)
                && authored_id != 0
                && assigned.insert(authored_id)
            {
                point.id = authored_id;
            } else {
                while authored.contains(&next) {
                    next += 1;
                }
                point.id = next;
                authored.insert(next);
                assigned.insert(next);
                next += 1;
            }
            if point.mode == PathMode::Mirrored {
                let has_outgoing = matches!(
                    entry.get("outgoing"),
                    Some(Value::Object(_) | Value::Array(_) | Value::String(_))
                );
                if !has_outgoing && point.outgoing.length_squared() <= EPSILON {
                    point.outgoing = -point.incoming;
                }
                point.incoming = -point.outgoing;
            }
            points.push(point);
        }
        if points.is_empty() {
            points = vec![
                PathPoint {
                    id: 1,
                    mode: PathMode::Automatic,
                    position: V3::ZERO,
                    incoming: V3::ZERO,
                    outgoing: V3::ZERO,
                },
                PathPoint {
                    id: 2,
                    mode: PathMode::Automatic,
                    position: v3(200.0, 0.0, 0.0),
                    incoming: V3::ZERO,
                    outgoing: V3::ZERO,
                },
            ];
        }
        return Self::build(points, closed, quality);
    }

    pub fn from_text(text: &str, quality: i32) -> Self {
        return match crate::json::parse::<Value>(text.as_bytes()) {
            Ok(value) => Self::from_json(&value, quality),
            Err(_) => Self::build(Vec::new(), false, quality),
        };
    }

    pub fn build(points: Vec<PathPoint>, closed: bool, quality: i32) -> Self {
        let samples = samples(&points, closed, quality);
        return Self { closed, samples };
    }

    pub fn length(&self) -> f32 {
        return self.samples.last().map_or(0.0, |sample| sample.distance);
    }

    pub fn sample(&self, t: f32, wrap: bool) -> (V3, V3) {
        let Some(last) = self.samples.last() else {
            return (V3::ZERO, v3(1.0, 0.0, 0.0));
        };
        let t = if t.is_finite() { t } else { 0.0 };
        let t = if self.closed && wrap {
            t - t.floor()
        } else {
            t.clamp(0.0, 1.0)
        };
        let distance = t * last.distance;
        let index = self
            .samples
            .iter()
            .position(|sample| distance <= sample.distance)
            .unwrap_or(self.samples.len());
        if index == 0 || index >= self.samples.len() {
            let sample = self.samples[index.min(self.samples.len() - 1)];
            return (sample.position, sample.tangent);
        }
        let from = self.samples[index - 1];
        let to = self.samples[index];
        let span = to.distance - from.distance;
        let f = if span <= EPSILON {
            0.0
        } else {
            (distance - from.distance) / span
        };
        let tangent = from.tangent * (1.0 - f) + to.tangent * f;
        let squared = tangent.length_squared();
        return (
            from.position * (1.0 - f) + to.position * f,
            if squared <= EPSILON {
                to.tangent
            } else {
                tangent / squared.sqrt()
            },
        );
    }
}

#[derive(Debug, Clone)]
pub struct PathSpace {
    pub path: Rc<Path>,
    pub matrix: M4,
    pub length: f32,
}

pub struct PathSampleWorld {
    pub position: V3,
    pub tangent: V3,
    pub local_tangent: V3,
}

impl PathSpace {
    pub fn new(path: Rc<Path>, world: M4, object_matrix: M4, world_space: bool) -> Option<Self> {
        let length = path.length();
        if !length.is_finite() || length <= 1e-6 {
            return None;
        }
        let matrix = if world_space {
            world
        } else {
            object_matrix.inverse().mul(&world)
        };
        if !matrix.0.iter().all(|v| v.is_finite()) {
            return None;
        }
        return Some(Self {
            path,
            matrix,
            length,
        });
    }

    pub fn axis(&self, index: usize) -> V3 {
        let m = &self.matrix.0;
        return v3(m[index * 4], m[index * 4 + 1], m[index * 4 + 2]);
    }

    pub fn point(&self, local: V3) -> V3 {
        return self.matrix.point(local);
    }

    pub fn direction(&self, local: V3) -> V3 {
        return self.matrix.vector(local);
    }

    pub fn sample(&self, t: f32) -> Option<PathSampleWorld> {
        let (local_position, local_tangent) = self.path.sample(t, false);
        let position = self.point(local_position);
        let tangent = self.direction(local_tangent);
        let squared = tangent.length_squared();
        if !position.is_finite() || !squared.is_finite() || squared <= 1e-12 {
            return None;
        }
        return Some(PathSampleWorld {
            position,
            tangent: tangent / squared.sqrt(),
            local_tangent,
        });
    }

    pub fn closest_point(&self, target: V3, start: f32, end: f32) -> Option<f32> {
        if !target.is_finite() || self.path.samples.len() <= 1 {
            return None;
        }
        let low = start.min(end) * self.length;
        let high = start.max(end) * self.length;
        let mut best = f32::MAX;
        let mut found = None;
        let samples = &self.path.samples;
        let mut from = self.point(samples[0].position);
        for index in 1..samples.len() {
            let a = samples[index - 1].distance;
            let b = samples[index].distance;
            let to = self.point(samples[index].position);
            let current_from = from;
            from = to;
            if !(low <= b && a <= high && a < b) {
                continue;
            }
            let chord = to - current_from;
            let squared = chord.length_squared();
            let mut u = if squared > 1e-12 {
                (target - current_from).dot(chord) / squared
            } else {
                0.0
            };
            let span = b - a;
            u = ((high - a) / span)
                .min(1.0)
                .min(((low - a) / span).max(0.0).max(u));
            let distance = (target - (chord * u + current_from)).length_squared();
            if distance < best {
                best = distance;
                found = Some((span * u + a) / self.length);
            }
        }
        return found;
    }
}

#[derive(Debug, Clone)]
pub struct LayerPath {
    pub start: f32,
    pub end: f32,
    pub exponent: f32,
    pub sequence_count: f32,
    pub direction: V3,
    pub sequential: bool,
    pub mirror: bool,
}

impl LayerPath {
    pub fn new(
        start: f32,
        end: f32,
        exponent: f32,
        sequence_count: f32,
        direction: V3,
        sequential: bool,
        mirror: bool,
    ) -> Self {
        let exponent = if exponent > 1e-4 { exponent } else { 1e-4 };
        let count = if sequence_count <= 1.0 {
            1.0
        } else {
            sequence_count
        };
        let squared = direction.length_squared();
        let direction = if squared.is_finite() && squared > f32::from_bits(0x3400_0000) {
            direction / squared.sqrt()
        } else {
            v3(1.0, 0.0, 0.0)
        };
        return Self {
            start: start.clamp(0.0, 1.0),
            end: end.clamp(0.0, 1.0),
            exponent,
            sequence_count: count,
            direction,
            sequential,
            mirror,
        };
    }

    pub fn steps(&self) -> f64 {
        if !self.sequence_count.is_finite() {
            return 1.0;
        }
        let rounded = f64::from(self.sequence_count).ceil();
        return if rounded > 1.0 { rounded } else { 1.0 };
    }
}

fn resolved_handles(points: &[PathPoint], closed: bool) -> Vec<PathPoint> {
    let mut resolved = points.to_vec();
    let count = points.len();
    for index in 0..count {
        let current = points[index];
        match current.mode {
            PathMode::Sharp => {
                resolved[index].incoming = V3::ZERO;
                resolved[index].outgoing = V3::ZERO;
            }
            PathMode::Mirrored => resolved[index].incoming = -current.outgoing,
            PathMode::Free => {}
            PathMode::Automatic => {
                let wraps = closed && count >= 2;
                let previous = if index > 0 {
                    Some(points[index - 1].position)
                } else if wraps {
                    Some(points[count - 1].position)
                } else {
                    None
                };
                let next = if index + 1 < count {
                    Some(points[index + 1].position)
                } else if wraps {
                    Some(points[0].position)
                } else {
                    None
                };
                let reflected = if !closed && count > 2 {
                    if index == 0 {
                        Some(points[2].position)
                    } else if index == count - 1 {
                        Some(points[index - 2].position)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let position = current.position;
                let (into, out_of) = match (previous, next) {
                    (Some(previous), Some(next)) => (position - previous, next - position),
                    (Some(previous), None) => (position - previous, position - previous),
                    (None, Some(next)) => (next - position, next - position),
                    (None, None) => (V3::ZERO, V3::ZERO),
                };
                let a = into.length();
                let b = out_of.length();
                let tangent = if previous.is_none()
                    && let Some(reflected) = reflected
                    && b > EPSILON
                    && let Some(next) = next
                {
                    let across = reflected - next;
                    mirror_tangent(
                        blend_tangent(out_of, b, across, across.length()),
                        out_of / b,
                    )
                } else if next.is_none()
                    && let Some(reflected) = reflected
                    && a > EPSILON
                    && let Some(previous) = previous
                {
                    let across = previous - reflected;
                    mirror_tangent(blend_tangent(across, across.length(), into, a), into / a)
                } else {
                    blend_tangent(into, a, out_of, b)
                };
                let in_weight = ((tangent.dot(into) / a.max(EPSILON)).clamp(0.0, 1.0) + 1.0) * 1.5;
                let out_weight =
                    ((tangent.dot(out_of) / b.max(EPSILON)).clamp(0.0, 1.0) + 1.0) * 1.5;
                resolved[index].incoming = -tangent * (a / in_weight);
                resolved[index].outgoing = tangent * (b / out_weight);
            }
        }
    }
    return resolved;
}

fn blend_tangent(first: V3, first_length: f32, second: V3, second_length: f32) -> V3 {
    if first_length <= EPSILON {
        return if second_length > EPSILON {
            second / second_length
        } else {
            V3::ZERO
        };
    }
    if second_length <= EPSILON {
        return first / first_length;
    }
    let sum = first_length + second_length;
    let direction = first * (second_length / (sum * first_length))
        + second * (first_length / (sum * second_length));
    let length = direction.length();
    return if length <= EPSILON {
        V3::ZERO
    } else {
        direction / length
    };
}

fn mirror_tangent(tangent: V3, normal: V3) -> V3 {
    let flipped = -tangent;
    return flipped - normal * (2.0 * flipped.dot(normal));
}

fn subdivision_depth(segments: usize) -> i32 {
    let mut depth = 0;
    for candidate in 0..=10 {
        if segments.saturating_mul((1usize << candidate) + 1) <= 65536 {
            depth = candidate;
        }
    }
    return depth;
}

fn derivative(curve: [V3; 4], t: f32) -> V3 {
    let u = 1.0 - t;
    let derivative = (curve[1] - curve[0]) * (u * 3.0 * u)
        + (curve[2] - curve[1]) * (u * 6.0 * t)
        + (curve[3] - curve[2]) * (t * 3.0 * t);
    if derivative.length_squared() > EPSILON {
        return derivative;
    }
    let chord = if t >= 0.5 {
        curve[3] - curve[1]
    } else {
        curve[2] - curve[0]
    };
    return if chord.length_squared() <= EPSILON {
        curve[3] - curve[0]
    } else {
        chord
    };
}

fn append_sample(position: V3, tangent: V3, samples: &mut Vec<PathSample>) {
    if !position.is_finite() {
        return;
    }
    let distance = samples.last().map_or(0.0, |previous| {
        position.distance(previous.position) + previous.distance
    });
    if !distance.is_finite() {
        return;
    }
    let mut direction = tangent;
    let mut squared = direction.length_squared();
    if !squared.is_finite() || squared <= EPSILON {
        direction = samples
            .last()
            .map_or(v3(1.0, 0.0, 0.0), |previous| position - previous.position);
        squared = direction.length_squared();
        if squared <= EPSILON {
            direction = samples
                .last()
                .map_or(v3(1.0, 0.0, 0.0), |previous| previous.tangent);
            squared = direction.length_squared();
        }
    }
    samples.push(PathSample {
        position,
        tangent: direction / squared.sqrt(),
        distance,
    });
}

trait DistanceExt {
    fn distance(self, other: V3) -> f32;
}

impl DistanceExt for V3 {
    fn distance(self, other: V3) -> f32 {
        return (self - other).length();
    }
}

fn segment_distance_squared(point: V3, start: V3, end: V3) -> f32 {
    let chord = end - start;
    let squared = chord.length_squared();
    let u = if squared <= EPSILON {
        0.0
    } else {
        ((point - start).dot(chord) / squared).clamp(0.0, 1.0)
    };
    return (point - (start + chord * u)).length_squared();
}

fn subdivide(curve: [V3; 4], depth: i32, distance: f32, sine: f32, samples: &mut Vec<PathSample>) {
    let flat = {
        let chord = curve[3] - curve[0];
        let aligned = |direction: V3| {
            return direction.dot(chord) >= 0.0
                && direction.cross(chord).length_squared()
                    <= chord.length_squared() * direction.length_squared() * sine;
        };
        segment_distance_squared(curve[1], curve[0], curve[3]) <= distance
            && segment_distance_squared(curve[2], curve[0], curve[3]) <= distance
            && aligned(derivative(curve, 0.0))
            && aligned(derivative(curve, 1.0))
    };
    if depth == 0 || flat {
        append_sample(curve[3], derivative(curve, 1.0), samples);
        return;
    }
    let p01 = (curve[0] + curve[1]) * 0.5;
    let p12 = (curve[1] + curve[2]) * 0.5;
    let p23 = (curve[2] + curve[3]) * 0.5;
    let p012 = (p01 + p12) * 0.5;
    let p123 = (p12 + p23) * 0.5;
    let middle = (p012 + p123) * 0.5;
    subdivide(
        [curve[0], p01, p012, middle],
        depth - 1,
        distance,
        sine,
        samples,
    );
    subdivide(
        [middle, p123, p23, curve[3]],
        depth - 1,
        distance,
        sine,
        samples,
    );
}

pub fn samples(points: &[PathPoint], closed: bool, quality: i32) -> Vec<PathSample> {
    if points.is_empty() {
        return Vec::new();
    }
    let handles = resolved_handles(points, closed);
    let segments = if handles.len() < 2 {
        0
    } else if closed {
        handles.len()
    } else {
        handles.len() - 1
    };
    let depth = subdivision_depth(segments);
    let scale: f32 = match quality.clamp(0, 2) {
        0 => 4.0,
        1 => 2.0,
        _ => 1.0,
    };
    let factor = scale * scale;
    let curve = |index: usize| -> [V3; 4] {
        let from = handles[index];
        let to = handles[(index + 1) % handles.len()];
        return [
            from.position,
            from.position + from.outgoing,
            to.position + to.incoming,
            to.position,
        ];
    };
    let mut out = Vec::new();
    append_sample(
        handles[0].position,
        if segments > 0 {
            derivative(curve(0), 0.0)
        } else {
            v3(1.0, 0.0, 0.0)
        },
        &mut out,
    );
    for index in 0..segments {
        let segment = curve(index);
        if index > 0 {
            append_sample(segment[0], derivative(segment, 0.0), &mut out);
        }
        subdivide(segment, depth, 0.0625 * factor, 0.0025 * factor, &mut out);
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn samples_a_straight_line_between_sharp_points() {
        let path = Path::from_json(
            &json!({
                "closed": false,
                "points": [
                    {"id": 1, "mode": 3, "position": "0 0 0"},
                    {"id": 2, "mode": 3, "position": "100 0 0"}
                ]
            }),
            1,
        );
        assert!((path.length() - 100.0).abs() < 1e-3);
        let (position, tangent) = path.sample(0.5, false);
        assert!((position - v3(50.0, 0.0, 0.0)).length() < 1e-3);
        assert!((tangent - v3(1.0, 0.0, 0.0)).length() < 1e-3);
    }

    #[test]
    fn automatic_handles_stay_finite_on_open_paths() {
        let path = Path::from_json(
            &json!({
                "points": [
                    {"position": "0 0 0"},
                    {"position": "50 50 0"},
                    {"position": "100 0 0"}
                ]
            }),
            1,
        );
        assert!(path.length() > 100.0);
        assert!(
            path.samples
                .iter()
                .all(|s| s.position.is_finite() && s.tangent.is_finite())
        );
    }
}
