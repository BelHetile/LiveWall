use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineMode {
    Loop,
    Mirror,
    Single,
}

#[derive(Debug, Clone, Copy, Default)]
struct BezierHandle {
    enabled: bool,
    dx: f32,
    dy: f32,
}

#[derive(Debug, Clone, Copy)]
struct TimelineKeyframe {
    frame: f32,
    value: f32,
    front: BezierHandle,
    back: BezierHandle,
}

#[derive(Debug, Clone, Default)]
struct TimelineChannel {
    keys: Vec<TimelineKeyframe>,
}

impl TimelineChannel {
    fn from_json(arr: &[Value]) -> Self {
        let mut keys = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(frame) = item.get("frame").and_then(Value::as_f64) else {
                continue;
            };
            let Some(value) = item.get("value").and_then(Value::as_f64) else {
                continue;
            };
            let front = parse_handle(item.get("front"));
            let back = parse_handle(item.get("back"));
            keys.push(TimelineKeyframe {
                frame: frame as f32,
                value: value as f32,
                front,
                back,
            });
        }
        keys.sort_by(|a, b| a.frame.total_cmp(&b.frame));
        return Self { keys };
    }

    fn is_empty(&self) -> bool {
        return self.keys.is_empty();
    }

    fn max_frame(&self) -> f32 {
        return self.keys.last().map_or(0.0, |k| k.frame);
    }

    fn eval_at_frame(&self, frame: f32, length: f32, wrap_loop: bool) -> Option<f32> {
        let first = *self.keys.first()?;
        if self.keys.len() == 1 {
            return Some(first.value);
        }
        let last = *self.keys.last()?;

        if frame <= first.frame {
            if wrap_loop && length > last.frame {
                let mut prev = last;
                prev.frame -= length;
                return Some(interpolate_segment(prev, first, frame));
            }
            return Some(first.value);
        }
        if frame >= last.frame {
            if wrap_loop && length > last.frame {
                let mut next = first;
                next.frame += length;
                return Some(interpolate_segment(last, next, frame));
            }
            return Some(last.value);
        }

        let hi = self.keys.partition_point(|k| k.frame <= frame);
        let idx = hi.saturating_sub(1).min(self.keys.len() - 2);
        return Some(interpolate_segment(
            self.keys[idx],
            self.keys[idx + 1],
            frame,
        ));
    }
}

fn parse_handle(v: Option<&Value>) -> BezierHandle {
    let Some(obj) = v.and_then(Value::as_object) else {
        return BezierHandle::default();
    };
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let dx = obj.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let dy = obj.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    return BezierHandle { enabled, dx, dy };
}

fn interpolate_segment(k0: TimelineKeyframe, k1: TimelineKeyframe, frame: f32) -> f32 {
    let span = k1.frame - k0.frame;
    if span <= 1e-6 {
        return k1.value;
    }
    let t_lin = ((frame - k0.frame) / span).clamp(0.0, 1.0);
    if !k0.front.enabled && !k1.back.enabled {
        return k0.value + (k1.value - k0.value) * t_lin;
    }

    let p0x = k0.frame;
    let p0y = k0.value;
    let p3x = k1.frame;
    let p3y = k1.value;
    let p1x = if k0.front.enabled {
        (p0x + k0.front.dx).clamp(p0x, p3x)
    } else {
        p0x + span / 3.0
    };
    let p1y = if k0.front.enabled {
        p0y + k0.front.dy
    } else {
        p0y + (p3y - p0y) / 3.0
    };
    let p2x = if k1.back.enabled {
        (p3x + k1.back.dx).clamp(p0x, p3x)
    } else {
        p3x - span / 3.0
    };
    let p2y = if k1.back.enabled {
        p3y + k1.back.dy
    } else {
        p3y - (p3y - p0y) / 3.0
    };

    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    let mut u = t_lin;
    for _ in 0..8 {
        let bx = cubic_bezier(p0x, p1x, p2x, p3x, u);
        let err = bx - frame;
        if err.abs() <= 1e-5 * span.max(1.0) {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dbx = cubic_bezier_deriv(p0x, p1x, p2x, p3x, u);
        let next = if dbx.abs() > 1e-6 {
            u - err / dbx
        } else {
            0.5 * (lo + hi)
        };
        u = if next > lo && next < hi {
            next
        } else {
            0.5 * (lo + hi)
        };
    }
    return cubic_bezier(p0y, p1y, p2y, p3y, u);
}

#[inline]
fn cubic_bezier(p0: f32, p1: f32, p2: f32, p3: f32, u: f32) -> f32 {
    let inv = 1.0 - u;
    let inv2 = inv * inv;
    let u2 = u * u;
    return inv2 * inv * p0 + 3.0 * inv2 * u * p1 + 3.0 * inv * u2 * p2 + u2 * u * p3;
}

#[inline]
fn cubic_bezier_deriv(p0: f32, p1: f32, p2: f32, p3: f32, u: f32) -> f32 {
    let inv = 1.0 - u;
    return 3.0 * inv * inv * (p1 - p0) + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (p3 - p2);
}

#[derive(Debug, Clone)]
pub struct TimelineTrack {
    fps: f32,
    length: f32,
    mode: TimelineMode,
    wrap_loop: bool,
    relative: bool,
    channels: [TimelineChannel; 4],
}

impl TimelineTrack {
    pub fn from_animation_json(anim: &Value) -> Option<Self> {
        let obj = anim.as_object()?;
        let c0 = obj
            .get("c0")
            .and_then(Value::as_array)
            .map(|a| TimelineChannel::from_json(a))
            .unwrap_or_default();
        let c1 = obj
            .get("c1")
            .and_then(Value::as_array)
            .map(|a| TimelineChannel::from_json(a))
            .unwrap_or_default();
        let c2 = obj
            .get("c2")
            .and_then(Value::as_array)
            .map(|a| TimelineChannel::from_json(a))
            .unwrap_or_default();
        let c3 = obj
            .get("c3")
            .and_then(Value::as_array)
            .map(|a| TimelineChannel::from_json(a))
            .unwrap_or_default();

        if c0.is_empty() && c1.is_empty() && c2.is_empty() && c3.is_empty() {
            return None;
        }

        let opts = obj.get("options").and_then(Value::as_object);
        let fps = opts
            .and_then(|o| o.get("fps"))
            .and_then(Value::as_f64)
            .unwrap_or(30.0) as f32;
        let max_key_frame = c0
            .max_frame()
            .max(c1.max_frame())
            .max(c2.max_frame())
            .max(c3.max_frame());
        let length = opts
            .and_then(|o| o.get("length"))
            .and_then(Value::as_f64)
            .map(|v| v as f32)
            .filter(|v| *v > 0.0)
            .unwrap_or(max_key_frame);
        let mode = match opts
            .and_then(|o| o.get("mode"))
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("mirror") => TimelineMode::Mirror,
            Some("single") => TimelineMode::Single,
            _ => TimelineMode::Loop,
        };
        let wrap_loop = opts
            .and_then(|o| o.get("wraploop"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let relative = obj
            .get("relative")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        return Some(Self {
            fps: if fps > 0.0 { fps } else { 30.0 },
            length: length.max(0.0),
            mode,
            wrap_loop,
            relative,
            channels: [c0, c1, c2, c3],
        });
    }

    pub const fn mode(&self) -> TimelineMode {
        return self.mode;
    }

    fn frame_at(&self, time_sec: f32) -> f32 {
        if self.length <= 0.0 || self.fps <= 0.0 {
            return 0.0;
        }
        let raw = (time_sec * self.fps).max(0.0);
        match self.mode {
            TimelineMode::Single => return raw.min(self.length),
            TimelineMode::Loop => return raw.rem_euclid(self.length),
            TimelineMode::Mirror => {
                let period = self.length * 2.0;
                if period <= 0.0 {
                    return 0.0;
                }
                let p = raw.rem_euclid(period);
                if p <= self.length {
                    return p;
                }
                return period - p;
            }
        }
    }

    #[inline]
    fn eval_channel(&self, idx: usize, frame: f32, base: f32) -> f32 {
        match self.channels[idx].eval_at_frame(frame, self.length, self.wrap_loop) {
            Some(v) if self.relative => return base + v,
            Some(v) => return v,
            None => return base,
        }
    }

    pub fn eval_f32(&self, time_sec: f32, base: f32) -> f32 {
        let frame = self.frame_at(time_sec);
        return self.eval_channel(0, frame, base);
    }

    pub fn eval_vec3(&self, time_sec: f32, base: [f32; 3]) -> [f32; 3] {
        let frame = self.frame_at(time_sec);
        return [
            self.eval_channel(0, frame, base[0]),
            self.eval_channel(1, frame, base[1]),
            self.eval_channel(2, frame, base[2]),
        ];
    }

    pub fn eval_vec4(&self, time_sec: f32, base: [f32; 4]) -> [f32; 4] {
        let frame = self.frame_at(time_sec);
        return [
            self.eval_channel(0, frame, base[0]),
            self.eval_channel(1, frame, base[1]),
            self.eval_channel(2, frame, base[2]),
            self.eval_channel(3, frame, base[3]),
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn evaluates_relative_loop_vec3_bezier_track() {
        let anim = json!({
            "c0": [{ "frame": 0, "value": 0.0 }],
            "c1": [
                { "frame": 0, "value": 0.0, "front": { "enabled": true, "x": 0.0, "y": 0.0 } },
                { "frame": 60, "value": std::f64::consts::TAU, "back": { "enabled": true, "x": 0.0, "y": 0.0 } }
            ],
            "c2": [{ "frame": 0, "value": 0.0 }],
            "options": { "fps": 0.5, "length": 60, "mode": "loop" },
            "relative": true
        });
        let track = TimelineTrack::from_animation_json(&anim).expect("valid track");
        let base = [-1.98, 0.0, 0.0];
        let v0 = track.eval_vec3(0.0, base);
        let v_mid = track.eval_vec3(60.0, base);
        let v_wrap = track.eval_vec3(120.0, base);
        assert!((v0[0] - (-1.98)).abs() < 1e-4);
        assert!(v0[1].abs() < 1e-4);
        assert!((v_mid[1] - std::f32::consts::PI).abs() < 0.05);
        assert!(v_wrap[1].abs() < 1e-3);
    }

    #[test]
    fn evaluates_mirror_and_single_modes() {
        let mirror = json!({
            "c0": [
                { "frame": 0, "value": 0.0 },
                { "frame": 10, "value": 1.0 }
            ],
            "options": { "fps": 10.0, "length": 10, "mode": "mirror" }
        });
        let tm = TimelineTrack::from_animation_json(&mirror).expect("mirror track");
        assert!((tm.eval_f32(0.5, 0.0) - 0.5).abs() < 1e-4);
        assert!((tm.eval_f32(1.0, 0.0) - 1.0).abs() < 1e-4);
        assert!((tm.eval_f32(1.5, 0.0) - 0.5).abs() < 1e-4);

        let single = json!({
            "c0": [
                { "frame": 0, "value": 0.0 },
                { "frame": 10, "value": 2.0 }
            ],
            "options": { "fps": 10.0, "length": 10, "mode": "single" }
        });
        let ts = TimelineTrack::from_animation_json(&single).expect("single track");
        assert!((ts.eval_f32(5.0, 0.0) - 2.0).abs() < 1e-4);
    }
}
