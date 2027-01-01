use std::time::Instant;

use serde_json::Value;

pub(super) const MAX_ARTWORK_CHARS: usize = 24 * 1024 * 1024;
pub(super) const MAX_DATA_URL: usize = 1024 * 1024;

pub(super) fn payload_string(payload: &Value, key: &str) -> String {
    return payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
}

fn payload_number(payload: &Value, key: &str) -> Option<f64> {
    return payload
        .get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite());
}

fn micros(payload: &Value, micros_key: &str, seconds_key: &str) -> Option<f64> {
    if let Some(value) = payload_number(payload, micros_key) {
        return Some(value / 1_000_000.0);
    }
    return payload_number(payload, seconds_key);
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Timeline {
    pub(super) anchor_position: f64,
    pub(super) duration: f64,
    pub(super) anchor: Instant,
    pub(super) rate: f64,
}

impl Timeline {
    pub(super) fn position(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.anchor).as_secs_f64();
        let raw = self.anchor_position + elapsed * self.rate;
        let position = raw.max(0.0);
        if self.duration > 0.0 {
            return position.min(self.duration);
        }
        return position;
    }
}

pub(super) fn parse_timeline(
    payload: &Value,
    playing: bool,
    now: Instant,
    now_epoch: f64,
) -> Option<Timeline> {
    let elapsed = micros(payload, "elapsedTimeMicros", "elapsedTime")?;
    let duration = micros(payload, "durationMicros", "duration")
        .unwrap_or(0.0)
        .max(0.0);
    let raw_rate =
        payload_number(payload, "playbackRate").unwrap_or(if playing { 1.0 } else { 0.0 });
    let rate = if playing && raw_rate > 0.0 && raw_rate.is_finite() {
        raw_rate
    } else {
        0.0
    };
    let mut position = elapsed;
    if rate != 0.0 {
        let timestamp =
            payload_number(payload, "timestampEpochMicros").map(|value| value / 1_000_000.0);
        if let Some(timestamp) = timestamp {
            let delta = now_epoch - timestamp;
            if delta.is_finite() && (-5.0..86_400.0).contains(&delta) {
                position += delta.max(0.0) * rate;
            }
        }
    }
    if duration > 0.0 {
        position = position.clamp(0.0, duration);
    } else {
        position = position.max(0.0);
    }
    return Some(Timeline {
        anchor_position: position,
        duration,
        anchor: now,
        rate,
    });
}
