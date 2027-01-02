use std::collections::HashMap;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_foundation::NSTimer;

use crate::app::Event;
use crate::engine::Engine;
use crate::engine::node::Node;
use crate::engine::page::PageNode;
use crate::engine::video::VideoNode;
use crate::model::{ItemId, Library};
use crate::platform::{cancel_timer, schedule_timer};

// Not whole seconds: a loop of one second would be at the same place again and look like a video that stands still.
const SETTLE_SECONDS: f64 = 3.15;
const RECHECK_SECONDS: f64 = 2.35;
const PROGRESS_EPSILON: f64 = 0.1;
const REBUILD_LIMIT: usize = 2;
const REBUILD_WINDOW: Duration = Duration::from_mins(10);

struct Check {
    token: ItemId,
    baseline: f64,
    attempts: u8,
}

#[derive(Default)]
pub struct Wake {
    checks: HashMap<ItemId, Check>,
    timers: HashMap<ItemId, Retained<NSTimer>>,
    rebuilds: HashMap<ItemId, Vec<Instant>>,
}

impl Wake {
    pub fn cancel_check(&mut self, item: ItemId) {
        cancel_timer(self.timers.remove(&item));
        self.checks.remove(&item);
    }

    pub fn forget(&mut self, item: ItemId) {
        self.cancel_check(item);
        self.rebuilds.remove(&item);
    }

    pub(super) fn clear(&mut self) {
        for (_, timer) in self.timers.drain() {
            cancel_timer(Some(timer));
        }
        self.checks.clear();
        self.rebuilds.clear();
    }

    fn schedule(&mut self, item: ItemId, delay: f64, baseline: f64, attempts: u8) {
        self.cancel_check(item);
        let token = ItemId::new_v4();
        self.checks.insert(item, Check { token, baseline, attempts });
        let timer = schedule_timer(delay, false, move || Event::WakeCheck { item, token });
        self.timers.insert(item, timer);
    }

    /// Whether a wallpaper may be built once more. One that always fails again is left alone for a while.
    pub(super) fn may_rebuild(&mut self, item: ItemId) -> bool {
        let now = Instant::now();
        let times = self.rebuilds.entry(item).or_default();
        let allowed = rebuild_allowed(times, now, REBUILD_WINDOW, REBUILD_LIMIT);
        if allowed {
            times.push(now);
        }
        return allowed;
    }

    fn take_check(&mut self, item: ItemId, token: ItemId) -> Option<Check> {
        if self.checks.get(&item).is_none_or(|check| check.token != token) {
            return None;
        }
        // Cancel/drop the actual fired timer, not a replacement timer with the same item ID.
        cancel_timer(self.timers.remove(&item));
        self.checks.remove(&item)
    }
}

impl Engine {
    pub fn on_wake(&mut self) {
        self.nodes.values_mut().filter_map(Node::page_mut).for_each(PageNode::on_wake);
        let playing: Vec<ItemId> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.video().is_some_and(VideoNode::is_playing))
            .map(|(item, _)| *item)
            .collect();
        for item in playing {
            let Some(video) = self.nodes.get(&item).and_then(Node::video) else { continue };
            let baseline = video.current_time();
            self.wake.schedule(item, SETTLE_SECONDS, baseline, 0);
        }
    }

    pub fn on_wake_check(&mut self, item: ItemId, token: ItemId, library: &Library) {
        let Some(check) = self.wake.take_check(item, token) else { return };
        if self.media_source(library, item).is_none() {
            self.lose(item);
            return;
        }
        let Some(video) = self.nodes.get_mut(&item).and_then(Node::video_mut).filter(|video| video.is_playing()) else {
            return;
        };
        if advanced(check.baseline, video.current_time(), PROGRESS_EPSILON) {
            return;
        }
        match check.attempts {
            0 => {
                video.nudge();
                let baseline = video.current_time();
                self.wake.schedule(item, RECHECK_SECONDS, baseline, 1);
            }
            1 if self.wake.may_rebuild(item) => {
                video.rebuild(self.mtm);
                tracing::info!(%item, "rebuilt a stalled video after wake");
            }
            _ => {}
        }
    }
}

fn advanced(baseline: f64, current: f64, epsilon: f64) -> bool {
    return (current - baseline).abs() > epsilon;
}

fn rebuild_allowed(times: &mut Vec<Instant>, now: Instant, window: Duration, limit: usize) -> bool {
    times.retain(|at| now.saturating_duration_since(*at) < window);
    return times.len() < limit;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_wake_timer_cannot_consume_replacement_check() {
        let item = ItemId::new_v4();
        let old = ItemId::new_v4();
        let token = ItemId::new_v4();
        let mut wake = Wake::default();
        wake.checks.insert(item, Check { token, baseline: 5.0, attempts: 0 });
        assert!(wake.take_check(item, old).is_none());
        assert_eq!(wake.take_check(item, token).expect("current").baseline.to_bits(), 5.0_f64.to_bits());
        assert!(wake.take_check(item, token).is_none());
    }

    #[test]
    fn advanced_requires_movement_past_the_epsilon() {
        assert!(advanced(1.0, 1.5, PROGRESS_EPSILON));
        assert!(!advanced(1.0, 1.05, PROGRESS_EPSILON));
        assert!(!advanced(1.0, 1.0, PROGRESS_EPSILON));
    }

    #[test]
    fn advanced_treats_a_loop_wrap_as_progress() {
        assert!(advanced(4.9, 0.2, PROGRESS_EPSILON));
    }

    #[test]
    fn a_short_loop_does_not_look_like_a_video_that_stands_still() {
        for length in [0.5, 0.6, 0.75, 0.8, 1.0, 1.2, 1.5, 2.0, 3.0] {
            let seen =
                [SETTLE_SECONDS, RECHECK_SECONDS].map(|seconds| advanced(0.0, seconds % length, PROGRESS_EPSILON));
            assert!(seen.contains(&true), "a loop of {length} s");
        }
    }

    #[test]
    fn rebuilds_are_limited_to_two_per_window() {
        let now = Instant::now();
        let mut times = Vec::new();
        assert!(rebuild_allowed(&mut times, now, REBUILD_WINDOW, REBUILD_LIMIT));
        times.push(now);
        assert!(rebuild_allowed(&mut times, now, REBUILD_WINDOW, REBUILD_LIMIT));
        times.push(now);
        assert!(!rebuild_allowed(&mut times, now, REBUILD_WINDOW, REBUILD_LIMIT));
    }

    #[test]
    fn a_wallpaper_that_always_fails_again_is_left_alone() {
        let (mut wake, item) = (Wake::default(), ItemId::new_v4());
        assert_eq!([(); 4].map(|()| wake.may_rebuild(item)), [true, true, false, false]);
        assert!(wake.may_rebuild(ItemId::new_v4()), "another one may still be built");
        wake.forget(item);
        assert!(wake.may_rebuild(item));
    }

    #[test]
    fn rebuilds_outside_the_window_are_forgotten() {
        let now = Instant::now();
        let mut old = vec![now; 10_000];
        assert!(rebuild_allowed(&mut old, now + REBUILD_WINDOW, REBUILD_WINDOW, REBUILD_LIMIT));
        assert!(old.is_empty(), "old rebuild history must not accumulate indefinitely");
    }
}
