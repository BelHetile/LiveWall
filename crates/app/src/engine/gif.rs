use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use objc2::rc::Retained;
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSTimer;
use objc2_image_io::{
    CGImageSource, kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary, kCGImagePropertyGIFUnclampedDelayTime,
};
use objc2_quartz_core::{CALayer, kCAGravityResize};

use crate::app::Event;
use crate::cf::{cf_f64, cf_file_url, downcast_dict};
use crate::engine::layer::{LayerSet, set_image};
use crate::geometry::Size;
use crate::media::av::thumbnail_options;
use crate::media::plan::{GIF_DEFAULT_DELAY, GIF_MIN_DELAY, GIF_TINY_DELAY};
use crate::model::ItemId;
use crate::platform::spaces::SurfaceKey;
use crate::platform::{cancel_timer, schedule_timer};

const FRAME_CACHE_BUDGET: usize = 512 * 1024 * 1024;
const MAX_LIVE_FRAMES: usize = 4096;
const MAX_LIVE_DURATION: f64 = 86_400.0;
const MAX_SAMPLE_FRAMES_SCAN: usize = 50_000;
const MAX_SAMPLES: usize = 16;
const MAX_SAMPLE_PX: usize = 1024;
static NEXT_TICK: AtomicU64 = AtomicU64::new(1);

pub struct GifNode {
    pub item: ItemId,
    pub size: Size,
    pub playing: bool,
    pub layers: LayerSet,
    source: CFRetained<CGImageSource>,
    timeline: Timeline,
    fps_limit: Option<u32>,
    origin: Option<Instant>,
    elapsed: f64,
    presented: Option<Instant>,
    tick_token: Option<u64>,
    frames: Vec<Option<CFRetained<CGImage>>>,
    frame_bytes: Vec<usize>,
    total_bytes: usize,
    budget: usize,
    max_px: usize,
    index: usize,
    paused_since: Option<Instant>,
    timer: Option<Retained<NSTimer>>,
    problem: Option<&'static str>,
}

impl GifNode {
    pub fn new(item: ItemId, path: &str, max_px: usize) -> Option<Self> {
        // Preserve the single-screen pixel resolution and original cache
        // allowance. Only a generous finite metadata/timeline safety ceiling
        // applies here (the much smaller multi budget is opt-in by topology).
        Self::new_with_policy(item, path, max_px, FRAME_CACHE_BUDGET, false)
    }

    pub(super) fn new_bounded(item: ItemId, path: &str, max_px: usize, budget: usize) -> Option<Self> {
        Self::new_with_policy(item, path, max_px, budget, true)
    }

    fn new_with_policy(item: ItemId, path: &str, max_px: usize, budget: usize, multiple: bool) -> Option<Self> {
        let url = cf_file_url(path)?;
        let source = unsafe { CGImageSource::with_url(&url, None) }?;
        let count = unsafe { source.count() };
        if (multiple && !allowed_live_count(count)) || (!multiple && !(1..=MAX_SAMPLE_FRAMES_SCAN).contains(&count)) {
            return None;
        }
        let delays = frame_delays_count(&source, count);
        let valid_duration = if multiple {
            allowed_live_duration(&delays)
        } else {
            delays.iter().all(|delay| delay.is_finite() && *delay > 0.0) && delays.iter().sum::<f64>() <= 31_536_000.0
        };
        if delays.len() != count || !valid_duration {
            return None;
        }
        let mut node = Self {
            item,
            size: Size::new(0.0, 0.0),
            playing: false,
            layers: LayerSet::default(),
            source,
            timeline: Timeline::new(&delays),
            fps_limit: None,
            origin: None,
            elapsed: 0.0,
            presented: None,
            tick_token: None,
            frames: (0..count).map(|_| None).collect(),
            frame_bytes: vec![0; count],
            total_bytes: 0,
            budget,
            max_px,
            index: 0,
            paused_since: Some(Instant::now()),
            timer: None,
            problem: None,
        };
        node.frame_image(0)?;
        return Some(node);
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        let layer = CALayer::layer();
        layer.setContentsGravity(unsafe { kCAGravityResize });
        let Some(image) = self.frame_image(self.index) else {
            return;
        };
        set_image(&layer, &image);
        self.layers.add(key, layer, root);
    }

    pub(super) fn problem(&self) -> Option<&'static str> {
        self.problem
    }

    pub(super) fn is_static(&self) -> bool {
        self.timeline.count() < 2
    }

    pub fn resume(&mut self) {
        // A one-frame GIF is still an image, not active animation. Do not
        // claim playback or arm an animation timer for it.
        if self.is_static() || self.problem.is_some() {
            return;
        }
        self.paused_since = None;
        if self.playing {
            return;
        }
        self.playing = true;
        let now = Instant::now();
        self.origin = Some(now);
        self.presented = Some(now);
        self.schedule(now);
    }

    pub fn pause(&mut self) {
        if !self.playing {
            return;
        }
        self.playing = false;
        let now = Instant::now();
        self.elapsed = self.phase(now);
        self.origin = None;
        self.paused_since = Some(now);
        self.cancel();
    }

    pub fn paused_seconds(&self) -> f64 {
        return self.paused_since.map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn cached_bytes(&self) -> usize {
        return self.total_bytes;
    }

    pub fn release_frames(&mut self) {
        self.frames.fill(None);
        self.frame_bytes.fill(0);
        self.total_bytes = 0;
    }

    pub fn set_fps_limit(&mut self, limit: Option<u32>) {
        if self.fps_limit != limit {
            self.fps_limit = limit;
            if self.playing {
                // Don't reset the animation phase when changing power source or disabling the cap.
                self.schedule(Instant::now());
            }
        }
    }

    pub fn tick(&mut self, token: u64) -> bool {
        if !self.playing || self.tick_token != Some(token) {
            return false;
        }
        let now = Instant::now();
        let phase = self.phase(now);
        let index = self.timeline.frame(phase);
        if index != self.index {
            self.index = index;
            if !self.show_current() {
                self.pause();
                self.release_frames();
                return true;
            }
            self.presented = Some(now);
        }
        self.schedule(Instant::now());
        false
    }

    fn phase(&self, now: Instant) -> f64 {
        let passed = self.origin.map_or(0.0, |origin| now.saturating_duration_since(origin).as_secs_f64());
        self.timeline.phase(self.elapsed + passed)
    }

    fn cancel(&mut self) {
        self.tick_token = None;
        cancel_timer(self.timer.take());
    }

    fn schedule(&mut self, now: Instant) {
        self.cancel();
        if self.timeline.count() < 2 {
            return;
        }
        let phase = self.phase(now);
        let since_presentation =
            self.presented.map_or(f64::INFINITY, |when| now.saturating_duration_since(when).as_secs_f64());
        let next = if self.timeline.frame(phase) == self.index { self.timeline.next_boundary(phase) } else { 0.0 };
        let delay = next_delay(next, since_presentation, self.fps_limit);
        let item = self.item;
        let token = NEXT_TICK.fetch_add(1, Ordering::Relaxed);
        self.tick_token = Some(token);
        self.timer = Some(schedule_timer(delay, false, move || Event::GifTick { item, token }));
    }

    fn show_current(&mut self) -> bool {
        let Some(image) = self.frame_image(self.index) else {
            return false;
        };
        self.layers.show(&image);
        true
    }

    fn frame_image(&mut self, index: usize) -> Option<CFRetained<CGImage>> {
        if let Some(Some(cached)) = self.frames.get(index) {
            return Some(cached.clone());
        }
        let options = thumbnail_options(self.max_px);
        let options_ref: &CFDictionary = unsafe { (*options).cast_unchecked() };
        let Some(image) = (unsafe { self.source.thumbnail_at_index(index, Some(options_ref)) }) else {
            self.problem = Some("A GIF frame could not be decoded.");
            return None;
        };
        let width = u32::try_from(CGImage::width(Some(&image))).map_or(0.0, f64::from);
        let height = u32::try_from(CGImage::height(Some(&image))).map_or(0.0, f64::from);
        if width > 0.0 && height > 0.0 {
            self.size = Size::new(width, height);
        }
        let Some(bytes) = super::multi_live::retained_pixel_bytes(
            CGImage::bytes_per_row(Some(&image)),
            CGImage::height(Some(&image)),
            self.budget,
        ) else {
            self.problem = Some("A GIF frame exceeds the live artwork memory budget.");
            return None;
        };
        if let Some(slot) = self.frames.get_mut(index) {
            *slot = Some(image.clone());
        }
        if let Some(slot) = self.frame_bytes.get_mut(index) {
            *slot = bytes;
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict();
        return Some(image);
    }

    fn evict(&mut self) {
        for index in frames_to_evict(&self.frame_bytes, self.index, self.total_bytes, self.budget) {
            if let Some(slot) = self.frames.get_mut(index)
                && slot.take().is_some()
            {
                let freed = self.frame_bytes.get(index).copied().unwrap_or(0);
                self.total_bytes = self.total_bytes.saturating_sub(freed);
                if let Some(bytes) = self.frame_bytes.get_mut(index) {
                    *bytes = 0;
                }
            }
        }
    }
}

impl Drop for GifNode {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A cumulative timeline lets the scheduler skip display frames instead of slowing an animation.
/// Even when a timer fires late (e.g. after UI work), no burst of old frames is decoded.
struct Timeline {
    boundaries: Vec<f64>,
}

impl Timeline {
    fn new(delays: &[f64]) -> Self {
        let mut boundaries = Vec::with_capacity(delays.len() + 1);
        boundaries.push(0.0);
        let mut at = 0.0;
        for delay in delays {
            at += *delay;
            boundaries.push(at);
        }
        Self { boundaries }
    }

    fn count(&self) -> usize {
        self.boundaries.len().saturating_sub(1)
    }

    fn phase(&self, elapsed: f64) -> f64 {
        let total = self.boundaries.last().copied().unwrap_or(0.0);
        if total > 0.0 { elapsed.rem_euclid(total) } else { 0.0 }
    }

    fn frame(&self, phase: f64) -> usize {
        self.boundaries
            .partition_point(|boundary| *boundary <= phase)
            .saturating_sub(1)
            .min(self.count().saturating_sub(1))
    }

    fn next_boundary(&self, phase: f64) -> f64 {
        self.boundaries.get(self.frame(phase) + 1).map_or(GIF_DEFAULT_DELAY, |end| end - phase)
    }
}

fn sample_timeline(source: &CGImageSource) -> Option<Timeline> {
    let count = unsafe { source.count() };
    if count == 0 || count > MAX_SAMPLE_FRAMES_SCAN {
        return None;
    }
    let timeline = Timeline::new(&frame_delays_count(source, count));
    let total = timeline.boundaries.last().copied()?;
    (total.is_finite() && total > 0.0).then_some(timeline)
}

/// Match the actual looping GIF clock used by the desktop renderer. Time
/// zero remains available as a static first-frame cover even for huge GIFs.
pub fn frame_at_time(source: &CGImageSource, time: f64) -> Option<usize> {
    if !time.is_finite() || time < 0.0 {
        return None;
    }
    if time == 0.0 {
        return (unsafe { source.count() } > 0).then_some(0);
    }
    let timeline = sample_timeline(source)?;
    Some(timeline.frame(timeline.phase(time)))
}

#[allow(clippy::cast_possible_truncation)]
fn sample_time(timeline: &Timeline, index: usize) -> Option<f32> {
    // Persist an actual representable instant *inside* the selected frame.
    // Rounding its exact start to f32 could land in the preceding frame.
    let start = *timeline.boundaries.get(index)?;
    let end = *timeline.boundaries.get(index + 1)?;
    let time = (start + (end - start) / 2.0) as f32;
    (time.is_finite() && time <= 31_536_000.0 && timeline.frame(timeline.phase(f64::from(time))) == index)
        .then_some(time)
}

pub type GifSamples = (f64, Vec<(f32, CFRetained<CGImage>)>);

/// Decode a small filmstrip at distinct real frame times, with the original
/// loop duration. Consumers call this off the main thread and discard stale
/// generations; no media or cache files are written here.
pub fn sample_frames(path: &Path, count: usize, max_px: usize) -> Option<GifSamples> {
    if count == 0 || max_px == 0 {
        return None;
    }
    let url = cf_file_url(path)?;
    let source = unsafe { CGImageSource::with_url(&url, None) }?;
    let timeline = sample_timeline(&source)?;
    let duration = *timeline.boundaries.last()?;
    let count = u32::try_from(count.min(MAX_SAMPLES)).ok()?;
    let options = thumbnail_options(max_px.min(MAX_SAMPLE_PX));
    let options_ref: &CFDictionary = unsafe { (*options).cast_unchecked() };
    let mut previous = None;
    let mut frames = Vec::new();
    for at in 0..count {
        let phase = duration * f64::from(at) / f64::from(count);
        let index = timeline.frame(phase);
        if previous == Some(index) {
            continue;
        }
        previous = Some(index);
        let Some(time) = sample_time(&timeline, index) else {
            continue;
        };
        let Some(image) = (unsafe { source.thumbnail_at_index(index, Some(options_ref)) }) else {
            continue;
        };
        frames.push((time, image));
    }
    (!frames.is_empty()).then_some((duration, frames))
}

fn next_delay(to_boundary: f64, since_presentation: f64, limit: Option<u32>) -> f64 {
    let throttle = limit.map_or(0.0, |fps| 1.0 / f64::from(fps.max(1)) - since_presentation);
    to_boundary.max(throttle).max(0.001)
}

fn delay_seconds(unclamped: Option<f64>, delay: Option<f64>) -> f64 {
    let valid = |value: &f64| value.is_finite() && *value > 0.0;
    let Some(raw) = unclamped.filter(valid).or(delay.filter(valid)) else {
        return GIF_DEFAULT_DELAY;
    };
    if raw < GIF_TINY_DELAY {
        return GIF_DEFAULT_DELAY;
    }
    return raw.max(GIF_MIN_DELAY);
}

pub fn frames_to_evict(frame_bytes: &[usize], current: usize, total_bytes: usize, budget: usize) -> Vec<usize> {
    if total_bytes <= budget {
        return Vec::new();
    }
    let mut order: Vec<usize> =
        (0..frame_bytes.len()).filter(|index| frame_bytes[*index] > 0 && *index != current).collect();
    let distance = |index: usize| -> usize {
        return index.abs_diff(current);
    };
    order.sort_by_key(|index| std::cmp::Reverse(distance(*index)));
    let mut remaining = total_bytes;
    let mut evicted = Vec::new();
    for index in order {
        if remaining <= budget {
            break;
        }
        remaining = remaining.saturating_sub(frame_bytes[index]);
        evicted.push(index);
    }
    return evicted;
}

pub fn frame_delays(source: &CGImageSource) -> Vec<f64> {
    frame_delays_count(source, unsafe { source.count() })
}

fn frame_delays_count(source: &CGImageSource, count: usize) -> Vec<f64> {
    let mut delays = Vec::with_capacity(count);
    for index in 0..count {
        let properties = unsafe { source.properties_at_index(index, None) };
        let raw = properties.and_then(|properties| {
            let properties: &CFDictionary<CFString, CFType> = unsafe { properties.cast_unchecked() };
            let gif = properties.get(unsafe { kCGImagePropertyGIFDictionary })?;
            let gif = downcast_dict(Some(&gif))?;
            let unclamped = cf_f64(gif.get(unsafe { kCGImagePropertyGIFUnclampedDelayTime }).as_deref());
            let delay = cf_f64(gif.get(unsafe { kCGImagePropertyGIFDelayTime }).as_deref());
            return Some((unclamped, delay));
        });
        let (unclamped, delay) = raw.unwrap_or((None, None));
        delays.push(delay_seconds(unclamped, delay));
    }
    return delays;
}

fn allowed_live_count(count: usize) -> bool {
    (1..=MAX_LIVE_FRAMES).contains(&count)
}

fn allowed_live_duration(delays: &[f64]) -> bool {
    allowed_live_count(delays.len())
        && delays.iter().all(|delay| delay.is_finite() && *delay > 0.0)
        && delays.iter().sum::<f64>() <= MAX_LIVE_DURATION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        return (a - b).abs() < 1e-9;
    }

    #[test]
    fn live_gif_rejects_unbounded_frame_metadata_and_timeline_before_decode() {
        assert!(!allowed_live_count(0) && !allowed_live_count(MAX_LIVE_FRAMES + 1));
        assert!(allowed_live_count(MAX_LIVE_FRAMES));
        assert!(!allowed_live_duration(&[0.0]) && !allowed_live_duration(&[f64::INFINITY]));
        assert!(!allowed_live_duration(&[MAX_LIVE_DURATION, 1.0]));
        assert!(allowed_live_duration(&[0.05; 10]));
    }

    #[test]
    fn single_frame_gif_stays_static_when_resume_requested() {
        let dir = tempfile::tempdir().expect("fixture");
        let path = dir.path().join("single.gif");
        let bytes = [
            0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 255, 255, 255, 0x21, 0xf9, 4, 0, 5, 0,
            0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3b,
        ];
        std::fs::write(&path, bytes).expect("gif");
        let mut node = GifNode::new(ItemId::new_v4(), &path.to_string_lossy(), 480).expect("native GIF");
        assert_eq!(node.timeline.count(), 1);
        assert!(node.is_static());
        node.resume();
        node.set_fps_limit(Some(30));
        assert!(!node.playing);
        assert!(node.timer.is_none() && node.tick_token.is_none());
        assert!(node.frame_image(0).is_some());
        node.pause();
        node.resume();
        assert!(!node.playing && node.timer.is_none());
    }

    #[test]
    fn missing_or_truncated_gif_cannot_create_a_playing_node() {
        let dir = tempfile::tempdir().expect("fixture");
        let missing = dir.path().join("missing.gif");
        let corrupt = dir.path().join("corrupt.gif");
        std::fs::write(&corrupt, b"GIF89a").expect("truncated gif");
        for path in [&missing, &corrupt] {
            assert!(GifNode::new(ItemId::new_v4(), &path.to_string_lossy(), 480).is_none());
        }
    }

    #[test]
    fn real_gif_filmstrip_and_saved_frame_use_the_same_variable_delay_timeline() {
        let dir = tempfile::tempdir().expect("fixture");
        let path = dir.path().join("two.gif");
        // Two one-pixel frames (black/white) with 5cs and 25cs delays.
        let bytes = [
            0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 255, 255, 255, 0x21, 0xf9, 4, 0, 5, 0,
            0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x21, 0xf9, 4, 0, 25, 0, 0, 0, 0x2c, 0, 0, 0, 0,
            1, 0, 1, 0, 0, 2, 2, 0x4c, 1, 0, 0x3b,
        ];
        std::fs::write(&path, bytes).expect("gif");
        let url = cf_file_url(&path).expect("url");
        let source = unsafe { CGImageSource::with_url(&url, None) }.expect("source");
        assert_eq!(frame_at_time(&source, 0.0), Some(0));
        assert_eq!(frame_at_time(&source, 0.03), Some(0));
        assert_eq!(frame_at_time(&source, 0.15), Some(1));
        assert_eq!(frame_at_time(&source, 0.31), Some(0));
        assert_eq!(frame_at_time(&source, f64::NAN), None);
        let (duration, frames) = sample_frames(&path, 5, 64).expect("filmstrip");
        assert!((duration - 0.3).abs() < 0.001);
        assert_eq!(frames.len(), 2);
        for (index, (time, image)) in frames.iter().enumerate() {
            assert_eq!(frame_at_time(&source, f64::from(*time)), Some(index));
            assert_eq!(CGImage::width(Some(image)), 1);
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn adaptive_gif_skips_frames_without_changing_loop_time() {
        let timeline = Timeline::new(&[0.02, 0.02, 0.02, 0.02]);
        let step = next_delay(timeline.next_boundary(0.0), 0.0, Some(30));
        assert!(approx(step, 1.0 / 30.0));
        assert_eq!(timeline.frame(timeline.phase(step)), 1);
        assert_eq!(timeline.frame(timeline.phase(step * 2.0)), 3, "one intermediate image is skipped");
        assert_eq!(timeline.frame(timeline.phase(0.081)), 0, "source loop period is unchanged");
        let step = next_delay(timeline.next_boundary(0.0), 0.0, Some(60));
        assert!(approx(step, 0.02), "do not accelerate slower animations");
        assert!(approx(next_delay(0.16, 0.0, Some(30)), 0.16), "respect variable frame durations");
        assert!(approx(next_delay(0.02, 0.0, None), 0.02), "off restores native GIF timing");
    }

    #[test]
    fn adaptive_gif_does_not_freeze_a_two_frame_loop_and_changes_caps_live() {
        let timeline = Timeline::new(&[0.02, 0.02]);
        let slower = next_delay(0.02, 0.0, Some(30));
        assert_eq!(timeline.frame(timeline.phase(slower)), 1);
        let phase = timeline.phase(slower + 0.01);
        assert_eq!(timeline.frame(phase), 0, "loop remains on its original clock");
        assert!(next_delay(0.0, 0.01, Some(60)) < next_delay(0.0, 0.01, Some(30)));
        assert!(approx(next_delay(0.0, 0.01, None), 0.001));
    }

    #[test]
    fn delay_prefers_unclamped() {
        assert!(approx(delay_seconds(Some(0.5), Some(0.1)), 0.5));
    }

    #[test]
    fn delay_falls_back_to_clamped() {
        assert!(approx(delay_seconds(None, Some(0.25)), 0.25));
    }

    #[test]
    fn delay_treats_tiny_values_as_a_tenth() {
        assert!(approx(delay_seconds(Some(0.005), None), 0.1));
        assert!(approx(delay_seconds(Some(0.0), Some(0.008)), 0.1));
    }

    #[test]
    fn delay_has_a_floor() {
        assert!(approx(delay_seconds(Some(0.011), None), 0.02));
    }

    #[test]
    fn delay_defaults_when_absent() {
        assert!(approx(delay_seconds(None, None), 0.1));
    }

    #[test]
    fn eviction_is_a_noop_within_budget() {
        assert!(frames_to_evict(&[10, 10, 10], 0, 30, 100).is_empty());
    }

    #[test]
    fn eviction_drops_the_farthest_frames_first() {
        let evicted = frames_to_evict(&[10, 10, 10, 10], 0, 40, 25);
        assert_eq!(evicted, vec![3, 2]);
    }

    #[test]
    fn eviction_keeps_the_current_frame() {
        let evicted = frames_to_evict(&[10, 10, 10], 1, 30, 0);
        assert!(!evicted.contains(&1));
    }
}

#[cfg(test)]
#[path = "gif_resource_stress.rs"]
mod gif_resource_stress;
