use std::collections::HashMap;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_av_foundation::AVAssetImageGenerator;
use objc2_foundation::NSTimer;

use crate::app::Event;
use crate::engine::image::ImageNode;
use crate::engine::layer::without_actions;
use crate::engine::node::Node;
use crate::engine::source::Source;
use crate::engine::still::{self, Frame};
use crate::engine::timed::{Scheduled, take_current};
use crate::engine::video::VideoNode;
use crate::engine::{Engine, Playback};
use crate::model::{ItemId, Library};
use crate::platform::spaces::SurfaceKey;
use crate::platform::{cancel_timer, schedule_timer};

const COVER_POLL: f64 = 0.05;
/// Nothing waits longer for the first frame of a wallpaper. A page with a file that never comes needs almost four seconds.
const COVER_LIMIT: Duration = Duration::from_secs(5);

struct Waiting {
    generation: ItemId,
    time: f64,
    source: Source,
    generator: Option<Retained<AVAssetImageGenerator>>,
}

pub struct Unloaded {
    pub time: f64,
}

#[derive(Default)]
pub struct Unload {
    pub unloaded: HashMap<ItemId, Unloaded>,
    waiting: HashMap<ItemId, Waiting>,
    timers: HashMap<ItemId, Scheduled<Retained<NSTimer>>>,
    covers: HashMap<ItemId, (Node, Instant)>,
    cover_ticks: HashMap<ItemId, Scheduled<Retained<NSTimer>>>,
}

impl Unload {
    pub fn schedule(&mut self, item: ItemId, stop_after: u32) {
        if stop_after == 0 {
            return;
        }
        self.schedule_in(item, f64::from(stop_after));
    }

    fn schedule_in(&mut self, item: ItemId, seconds: f64) {
        if self.timers.contains_key(&item) || self.waiting.contains_key(&item) {
            return;
        }
        let generation = ItemId::new_v4();
        let timer = schedule_timer(seconds, false, move || Event::VideoUnloadTick { item, generation });
        self.timers.insert(item, Scheduled { token: generation, value: timer });
    }

    fn reschedule(&mut self, item: ItemId, paused_seconds: f64, stop_after: u32) {
        if stop_after > 0 {
            self.schedule_in(item, (f64::from(stop_after) - paused_seconds).ceil().max(1.0));
        }
    }

    pub fn cancel(&mut self, item: ItemId) {
        cancel_timer(self.timers.remove(&item).map(|slot| slot.value));
        if let Some(generator) = self.waiting.remove(&item).and_then(|waiting| waiting.generator) {
            unsafe { generator.cancelAllCGImageGeneration() };
        }
    }

    pub fn forget(&mut self, item: ItemId) {
        self.cancel(item);
        self.unloaded.remove(&item);
        cancel_timer(self.cover_ticks.remove(&item).map(|tick| tick.value));
        self.uncover(item);
    }

    pub(super) fn clear(&mut self) {
        let ids: std::collections::HashSet<_> = self
            .unloaded
            .keys()
            .chain(self.waiting.keys())
            .chain(self.timers.keys())
            .chain(self.covers.keys())
            .chain(self.cover_ticks.keys())
            .copied()
            .collect();
        for item in ids {
            self.forget(item);
        }
    }

    pub fn uncover(&mut self, item: ItemId) {
        if let Some((mut cover, _)) = self.covers.remove(&item) {
            if let Some(video) = cover.video_mut() {
                video.release();
            }
            cover.layers_mut().clear();
        }
    }

    pub(super) fn detach_cover(&mut self, item: ItemId, key: &SurfaceKey) {
        let empty = self.covers.get_mut(&item).is_some_and(|(node, _)| {
            node.layers_mut().detach(key);
            node.layers().is_empty()
        });
        if empty {
            self.uncover(item);
        }
    }

    // A resumed/replaced/private-hidden item can no longer consume an old frame.
    fn take_waiting(&mut self, item: ItemId, generation: ItemId) -> Option<Waiting> {
        if self.waiting.get(&item).is_none_or(|waiting| waiting.generation != generation) {
            return None;
        }
        return self.waiting.remove(&item);
    }
}

impl Engine {
    // Refresh playback bookkeeping only on actual settlement, not each 50 ms poll.
    pub fn check_cover(&mut self, item: ItemId) -> bool {
        let covered = self.unload.covers.get(&item).map(|(_, since)| *since);
        let age = covered.or_else(|| self.waits_since(item)).map(|since| since.elapsed());
        match cover_progress(age, || self.is_drawn(item)) {
            CoverProgress::Inactive => {
                self.end_cover_poll(item);
                false
            }
            CoverProgress::Pending => {
                self.poll_cover(item);
                false
            }
            CoverProgress::Settled => {
                self.end_cover_poll(item);
                self.unload.uncover(item);
                without_actions(|| self.begin_waiting(item));
                true
            }
        }
    }

    /// A window that cannot be seen yet waits for the same tick, and nothing else would open it.
    fn end_cover_poll(&mut self, item: ItemId) {
        if !self.surfaces.values().any(|surface| surface.hidden.is_some() && surface.item == Some(item)) {
            cancel_timer(self.unload.cover_ticks.remove(&item).map(|tick| tick.value));
        }
    }

    pub(super) fn poll_cover(&mut self, item: ItemId) {
        if self.unload.cover_ticks.contains_key(&item) {
            return;
        }
        let generation = ItemId::new_v4();
        let timer = schedule_timer(COVER_POLL, false, move || Event::CoverTick { item, generation });
        self.unload.cover_ticks.insert(item, Scheduled { token: generation, value: timer });
    }

    pub fn on_cover_tick(&mut self, item: ItemId, generation: ItemId) -> bool {
        let Some(timer) = take_current(&mut self.unload.cover_ticks, &item, generation) else {
            return false;
        };
        cancel_timer(Some(timer));
        let settled = self.check_cover(item);
        self.show_windows() || settled
    }

    // Other desktops draw once they are looked at.
    fn is_drawn(&self, item: ItemId) -> bool {
        let Some(video) = self.nodes.get(&item).and_then(Node::video) else {
            return true;
        };
        let mut shown = self.surfaces.iter().filter(|(_, surface)| surface.active && surface.item == Some(item));
        return shown.all(|(key, _)| video.shows_frame(key));
    }

    pub fn on_unload_tick(&mut self, item: ItemId, generation: ItemId, library: &Library, playback: &Playback) -> bool {
        let Some(timer) = take_current(&mut self.unload.timers, &item, generation) else {
            return false;
        };
        cancel_timer(Some(timer));
        if self.unload.unloaded.contains_key(&item) || self.unload.waiting.contains_key(&item) {
            return false;
        }
        match self.nodes.get(&item) {
            Some(Node::Video(_)) => self.unload_video_tick(item, library, playback.stop_after),
            Some(Node::Gif(_)) => self.unload_gif_tick(item, playback.stop_after),
            Some(Node::Scene(_) | Node::Page(_)) => self.unload_drawn_tick(item, playback.stop_after),
            _ => {}
        }
        return true;
    }

    pub fn on_video_frozen(
        &mut self,
        item: ItemId,
        generation: ItemId,
        frame: Option<Frame>,
        library: &Library,
        playback: &Playback,
    ) {
        let Some(wait) = self.unload.take_waiting(item, generation) else {
            return;
        };
        if self.media_source(library, item).as_ref() != Some(&wait.source) {
            self.lose(item);
            return;
        }
        let Some(video) = self.nodes.get(&item).and_then(Node::video) else {
            return;
        };
        if video.is_playing() {
            return;
        }
        let paused = video.paused_seconds();
        if !should_unload(paused, playback.stop_after) {
            self.unload.reschedule(item, paused, playback.stop_after);
            return;
        }
        if !self.can_freeze(item) {
            self.unload.schedule_in(item, 1.0);
            return;
        }
        let Some(frame) = frame else {
            // A failed decode must leave the visible paused video intact, not a black wallpaper.
            tracing::warn!(%item, "cannot freeze paused video; keeping its current frame");
            self.unload.schedule_in(item, f64::from(playback.stop_after).max(5.0));
            return;
        };
        self.perform_unload(item, frame, wait.time, library);
    }

    pub(super) fn reload_video(&mut self, item: ItemId, time: f64, library: &Library) {
        let Some(source) = self.media_source(library, item) else {
            self.lose(item);
            return;
        };
        let Some(path) = source.path_str() else {
            self.lose(item);
            return;
        };
        let Some(video) = VideoNode::new(self.mtm, item, path) else {
            return;
        };
        let Some(mut old) = self.nodes.insert(item, Node::Video(video)) else {
            return;
        };
        if let Some(video) = old.video_mut() {
            video.set_playing(false);
        }
        let keys: Vec<SurfaceKey> = old.layers().keys().cloned().collect();
        self.unload.uncover(item);
        self.unload.covers.insert(item, (old, Instant::now()));
        for key in &keys {
            self.attach(item, key);
        }
        if let Some(video) = self.nodes.get_mut(&item).and_then(Node::video_mut) {
            video.set_pending_seek(time);
        }
        self.unload.unloaded.remove(&item);
        self.check_cover(item);
    }

    fn unload_video_tick(&mut self, item: ItemId, library: &Library, stop_after: u32) {
        let Some(video) = self.nodes.get(&item).and_then(Node::video) else {
            return;
        };
        if video.is_playing() {
            return;
        }
        let paused = video.paused_seconds();
        if !should_unload(paused, stop_after) {
            self.unload.reschedule(item, paused, stop_after);
            return;
        }
        let time = video.current_time();
        if !video.is_ready() || !time.is_finite() || !self.can_freeze(item) {
            self.unload.schedule_in(item, 1.0);
            return;
        }
        let Some(source) = self.media_source(library, item) else {
            self.lose(item);
            return;
        };
        let generation = ItemId::new_v4();
        let Some(generator) = still::freeze_video(item, generation, source.clone(), time) else {
            self.lose(item);
            return;
        };
        self.unload.waiting.insert(item, Waiting { generation, time, source, generator: Some(generator) });
    }

    // Do not tear down a decoder while a transition still owns one of its
    // layers, or while a just-resumed video is covered by the frozen picture.
    fn can_freeze(&self, item: ItemId) -> bool {
        return !self.unload.covers.contains_key(&item)
            && self.waits_since(item).is_none()
            && self.nodes.get(&item).is_some_and(|node| {
                !node.layers().is_empty()
                    && node.layers().keys().all(|key| {
                        !self.transitions.contains_key(key)
                            && self.surfaces.get(key).is_some_and(|surface| surface.item == Some(item))
                    })
            });
    }

    fn unload_gif_tick(&mut self, item: ItemId, stop_after: u32) {
        let Some(gif) = self.nodes.get_mut(&item).and_then(Node::gif_mut) else {
            return;
        };
        let bytes = gif.cached_bytes();
        if gif.playing || bytes == 0 {
            return;
        }
        let paused = gif.paused_seconds();
        if !should_unload(paused, stop_after) {
            self.unload.reschedule(item, paused, stop_after);
            return;
        }
        gif.release_frames();
        tracing::info!(%item, bytes, "released paused GIF frames");
    }

    fn unload_drawn_tick(&mut self, item: ItemId, stop_after: u32) {
        let (busy, paused) = match self.nodes.get(&item) {
            Some(Node::Scene(scene)) => (scene.is_playing() || !scene.loaded(), scene.paused_seconds()),
            Some(Node::Page(page)) => (page.is_playing() || !page.loaded(), page.paused_seconds()),
            _ => return,
        };
        if busy {
            return;
        }
        if !should_unload(paused, stop_after) {
            self.unload.reschedule(item, paused, stop_after);
            return;
        }
        match self.nodes.get_mut(&item) {
            Some(Node::Scene(scene)) => scene.release(),
            Some(Node::Page(page)) => page.close(),
            _ => {}
        }
        tracing::info!(%item, "unloaded a paused wallpaper, its last frame stays");
    }

    fn perform_unload(&mut self, item: ItemId, frame: Frame, time: f64, library: &Library) {
        let Some(video) = self.nodes.get(&item).and_then(Node::video) else {
            return;
        };
        let image = ImageNode::from_frame(frame.into_image(), video.size);
        let keys: Vec<SurfaceKey> = video.layers.keys().cloned().collect();
        without_actions(|| {
            let Some(mut old) = self.nodes.insert(item, Node::Image(image)) else {
                return;
            };
            for key in &keys {
                self.attach(item, key);
            }
            self.apply_frames(library);
            if let Some(video) = old.video_mut() {
                video.release();
            }
            old.layers_mut().clear();
        });
        self.unload.unloaded.insert(item, Unloaded { time });
        tracing::info!(%item, "unloaded paused video to an in-memory frame");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CoverProgress {
    Inactive,
    Pending,
    Settled,
}

fn cover_progress(age: Option<Duration>, drawn: impl FnOnce() -> bool) -> CoverProgress {
    return match age {
        None => CoverProgress::Inactive,
        Some(age) if age >= COVER_LIMIT || drawn() => CoverProgress::Settled,
        Some(_) => CoverProgress::Pending,
    };
}

fn should_unload(paused_seconds: f64, stop_after: u32) -> bool {
    return stop_after > 0 && paused_seconds >= f64::from(stop_after);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_cover_settlement_needs_playback_refresh() {
        assert_eq!(cover_progress(None, || panic!("stale tick")), CoverProgress::Inactive);
        assert_eq!(cover_progress(Some(Duration::ZERO), || false), CoverProgress::Pending);
        assert_eq!(cover_progress(Some(Duration::ZERO), || true), CoverProgress::Settled);
        assert_eq!(cover_progress(Some(COVER_LIMIT), || false), CoverProgress::Settled);
    }

    #[test]
    fn unload_fires_only_after_the_delay() {
        assert!(!should_unload(29.0, 30));
        assert!(should_unload(30.0, 30));
        assert!(should_unload(31.0, 30));
    }

    #[test]
    fn a_stale_decode_never_consumes_the_newer_pause() {
        let mut unload = Unload::default();
        let item = ItemId::new_v4();
        let first = ItemId::new_v4();
        let second = ItemId::new_v4();
        let temp = tempfile::tempdir().expect("fixture");
        let paths = crate::paths::Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let path = paths.wallpapers_dir().join(format!("{item}.mp4"));
        std::fs::write(&path, b"media").unwrap();
        let entry:crate::model::Item=serde_json::from_value(serde_json::json!({"id":item,"kind":"video","path":path,"title":"fixture","added_at":"1970-01-01T00:00:00Z"})).unwrap();
        let source = Source::capture(&paths, &entry, crate::paths::Visibility::Public).expect("owned");
        unload.waiting.insert(item, Waiting { generation: first, time: 1.0, source: source.clone(), generator: None });
        unload.cancel(item);
        unload.waiting.insert(item, Waiting { generation: second, time: 2.0, source, generator: None });
        assert!(unload.take_waiting(item, first).is_none());
        assert_eq!(unload.take_waiting(item, second).map(|wait| wait.time), Some(2.0));
        assert!(unload.take_waiting(item, second).is_none());
    }

    #[test]
    fn unload_never_fires_when_disabled() {
        assert!(!should_unload(9999.0, 0));
    }
}
