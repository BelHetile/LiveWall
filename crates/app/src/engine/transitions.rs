use std::time::Instant;

use objc2::rc::Retained;
use objc2_foundation::NSTimer;
use objc2_quartz_core::CALayer;

use crate::app::Event;
use crate::engine::Engine;
use crate::engine::layer::without_actions;
use crate::engine::node::Node;
use crate::engine::timed::{Scheduled, take_current};
use crate::engine::transition::{self, ResolvedTransition};
use crate::model::ItemId;
use crate::platform::spaces::SurfaceKey;
use crate::platform::{cancel_timer, schedule_timer};

const ABOVE: f64 = 1.0;

pub struct ActiveTransition {
    old: ItemId,
    layer: Retained<CALayer>,
    timer: Retained<NSTimer>,
}

// The old wallpaper stays until the new one has something to show.
pub struct Waiting {
    key: SurfaceKey,
    old: ItemId,
    spec: ResolvedTransition,
    since: Instant,
}

impl Engine {
    pub fn on_transition_done(&mut self, key: &SurfaceKey, generation: ItemId) -> bool {
        let Some(active) = take_current(&mut self.transitions, key, generation) else { return false };
        self.end_transition(key, active);
        return true;
    }

    pub(super) fn begin_transitions(
        &mut self,
        fallback: Option<&ResolvedTransition>,
        scoped: &std::collections::HashMap<String, ResolvedTransition>,
    ) {
        for (key, old) in std::mem::take(&mut self.pending_starts) {
            let node = self.surfaces.get(&key).and_then(|surface| self.nodes.get(&surface.item?));
            let space = self.multi_live.place(&key).and_then(|place| place.scope.library_space());
            match space.and_then(|space| scoped.get(space)).or(fallback) {
                Some(spec) if node.is_some_and(|node| !node.ready(&key)) => {
                    if let Some(video) = node.and_then(Node::video) {
                        self.veil(&key, true);
                        let item = video.item;
                        self.poll_cover(item);
                    }
                    self.waiting.push(Waiting { key, old, spec: spec.clone(), since: Instant::now() });
                }
                Some(spec) => self.start_transition(key, old, spec),
                None => self.detach(old, &key),
            }
        }
        self.show_covers();
        self.prune_orphans();
    }

    // A video draws its first frame when it likes, and it must not be seen before its transition.
    fn veil(&self, key: &SurfaceKey, on: bool) {
        let node = self.surfaces.get(key).and_then(|surface| self.nodes.get(&surface.item?));
        if let Some(layer) = node.and_then(|node| node.layers().layer(key)) {
            without_actions(|| layer.setOpacity(if on { 0.0 } else { 1.0 }));
        }
    }

    pub(super) fn waits_since(&self, item: ItemId) -> Option<Instant> {
        let shows = |waiting: &&Waiting| self.surfaces.get(&waiting.key).and_then(|surface| surface.item) == Some(item);
        return self.waiting.iter().filter(shows).map(|waiting| waiting.since).min();
    }

    pub(super) fn begin_waiting(&mut self, item: ItemId) -> bool {
        let shows = |waiting: &mut Waiting| {
            return self.surfaces.get(&waiting.key).and_then(|surface| surface.item) == Some(item);
        };
        let ready: Vec<Waiting> = self.waiting.extract_if(.., shows).collect();
        let settled = !ready.is_empty();
        self.show_covers();
        for Waiting { key, old, spec, .. } in ready {
            self.veil(&key, false);
            self.start_transition(key, old, &spec);
        }
        self.prune_orphans();
        return settled;
    }

    pub(super) fn take_waiting(&mut self, key: &SurfaceKey) -> Option<ItemId> {
        let index = self.waiting.iter().position(|waiting| waiting.key == *key)?;
        return Some(self.waiting.remove(index).old);
    }

    fn start_transition(&mut self, key: SurfaceKey, old: ItemId, spec: &ResolvedTransition) {
        let node = self.surfaces.get(&key).and_then(|surface| self.nodes.get(&surface.item?));
        let layer = node.filter(|_| !spec.instant()).and_then(|node| node.layers().layer(&key));
        let Some(layer) = layer else {
            self.detach(old, &key);
            return;
        };
        // AppKit puts the layers of views where it likes, and the new wallpaper has to be above the old one.
        layer.setZPosition(ABOVE);
        transition::apply(&layer, spec);
        let generation = ItemId::new_v4();
        let timer = schedule_timer(spec.timer_seconds(), false, {
            let key = key.clone();
            move || Event::TransitionDone { key: key.clone(), generation }
        });
        self.transitions.insert(key, Scheduled { token: generation, value: ActiveTransition { old, layer, timer } });
    }

    fn show_covers(&self) {
        for (key, surface) in &self.surfaces {
            if self.waiting.iter().any(|waiting| waiting.key == *key) {
                continue;
            }
            if let Some(node) = surface.item.and_then(|item| self.nodes.get(&item)) {
                node.show_cover(key, usize::try_from(self.display.max_px()).unwrap_or(0));
            }
        }
    }

    pub(super) fn stop_waiting(&mut self, key: &SurfaceKey) {
        if let Some(old) = self.take_waiting(key) {
            self.veil(key, false);
            self.detach(old, key);
            self.prune_orphans();
        }
    }

    /// Nobody sees the end of a transition to a wallpaper that gets replaced now.
    pub(super) fn end_replaced_transitions(&mut self) {
        let chosen = |key: &SurfaceKey| self.chosen.get(key).copied();
        let shown = |key: &SurfaceKey| self.surfaces.get(key).and_then(|surface| surface.item);
        let replaced: Vec<_> = self.transitions.keys().filter(|key| chosen(key) != shown(key)).cloned().collect();
        for key in replaced {
            self.finish_transition(&key);
        }
    }

    pub(super) fn finish_transition(&mut self, key: &SurfaceKey) {
        let Some(active) = self.transitions.remove(key) else { return };
        self.end_transition(key, active.value);
    }

    fn end_transition(&mut self, key: &SurfaceKey, active: ActiveTransition) {
        cancel_timer(Some(active.timer));
        self.detach(active.old, key);
        without_actions(|| {
            unsafe { active.layer.setMask(None) };
            active.layer.setZPosition(0.0);
        });
        self.prune_orphans();
    }

    pub(super) fn finish_transitions_over(&mut self, gone: impl Fn(ItemId) -> bool) {
        let fading = self.transitions.iter().filter(|(_, active)| gone(active.value.old)).map(|(key, _)| key.clone());
        let waiting = self.waiting.iter().filter(|waiting| gone(waiting.old)).map(|waiting| waiting.key.clone());
        for key in fading.chain(waiting).collect::<Vec<_>>() {
            self.stop_waiting(&key);
            self.finish_transition(&key);
        }
    }
}
