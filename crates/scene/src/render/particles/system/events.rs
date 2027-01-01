use std::rc::Rc;

use crate::render::particles::config::Trigger;
use crate::render::particles::math::{Rng, V3};

use super::emit::{bulk_start, event_transform, release};
use super::state::{Birth, EmitterState, Event, Particle};
use super::{Frame, System};

impl System {
    pub(super) fn kill(&mut self, slot: usize) {
        let particle = &mut self.particles[slot];
        particle.lifetime = 0.0;
        let position = particle.position;
        let (older, newer) = (particle.older.take(), particle.newer.take());
        match older {
            Some(older) => self.particles[older as usize].newer = newer,
            None => self.oldest = newer,
        }
        match newer {
            Some(newer) => self.particles[newer as usize].older = older,
            None => self.newest = older,
        }
        self.live -= 1;
        self.free_hint = self.free_hint.min(slot);
        if self.followers.contains_key(&slot) {
            self.pending.push(Event {
                child: None,
                position,
                slot,
            });
        }
        self.record(slot, position, |trigger| trigger == Trigger::Death);
    }

    pub(super) fn record(&mut self, slot: usize, position: V3, wants: impl Fn(Trigger) -> bool) {
        for (index, child) in self.config.children.iter().enumerate() {
            if wants(child.trigger) {
                self.pending.push(Event {
                    child: Some(index),
                    position,
                    slot,
                });
            }
        }
    }

    pub(super) fn process_deaths(&mut self, frame: &Frame, rng: &mut Rng) {
        for event in std::mem::take(&mut self.pending) {
            let Some(index) = event.child else {
                self.detach_followers(event.slot);
                continue;
            };
            let child = &self.config.children[index];
            let room = self.events[self.groups[index]].active.len() < child.max_count;
            if room && rng.unit() <= child.probability {
                self.start_event(index, event, frame, rng);
            }
        }
    }

    pub(super) fn process_births(&mut self, frame: &Frame, rng: &mut Rng) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let config = Rc::clone(&self.config);
        for (index, child) in config.children.iter().enumerate() {
            for event in pending.iter().filter(|event| event.child == Some(index)) {
                if self.events[self.groups[index]].active.len() >= child.max_count {
                    break;
                }
                if rng.unit() <= child.probability {
                    self.start_event(index, *event, frame, rng);
                }
            }
        }
    }

    fn start_event(&mut self, index: usize, event: Event, frame: &Frame, rng: &mut Rng) {
        let config = Rc::clone(&self.config);
        let child = &config.children[index];
        let parent = self.as_parent();
        let transform = event_transform(child, event.position, &parent);
        let sample = Some(self.particles[event.slot]);
        let group = &mut self.events[self.groups[index]];
        let system = if let Some(mut system) = group.finished.pop() {
            system.paused = self.paused;
            system.transform = transform;
            system.parent_slot = Some(event.slot);
            system.parent_sample = sample;
            system.object_time = self.object_time;
            system.place(&parent.matrix, true);
            system.rewind();
            system.prewarm(&parent, frame, rng);
            system
        } else {
            let instance = if self.scripted {
                self.instance.clone()
            } else {
                self.instance.for_child()
            };
            let birth = Birth {
                instance: &instance,
                transform,
                parent,
                parent_slot: Some(event.slot),
                parent_sample: sample,
                bulk_start: bulk_start(child),
                root_tinted: Some(self.root_tinted),
                object_time: self.object_time,
                paused: self.paused,
                stacked: false,
            };
            Self::build(Rc::clone(&child.config), birth, self.scripted, frame, rng)
        };
        group.active.push(system);
        if child.trigger == Trigger::Follow {
            *self.followers.entry(event.slot).or_default() += 1;
        }
    }

    fn detach_followers(&mut self, slot: usize) {
        if !release(&mut self.followers, slot) {
            return;
        }
        for (index, child) in self.config.children.iter().enumerate() {
            if child.trigger != Trigger::Follow {
                continue;
            }
            for system in &mut self.events[self.groups[index]].active {
                if system.parent_slot == Some(slot) {
                    system.parent_slot = None;
                    system.parent_sample = None;
                    system.set_emission(false);
                }
            }
        }
    }

    fn set_emission(&mut self, on: bool) {
        for state in &mut self.emitters {
            state.disabled = !on;
        }
        for child in &mut self.children {
            child.set_emission(on);
        }
    }

    pub(super) fn rewind(&mut self) {
        self.running_time = 0.0;
        for (state, emitter) in self.emitters.iter_mut().zip(&self.config.emitters) {
            *state = EmitterState::restart(emitter, state.disabled, state.image_resample_timer);
        }
        for sequence in &mut self.sequences {
            sequence.t = 0.0;
        }
        for child in &mut self.children {
            child.rewind();
        }
    }

    pub fn reset(&mut self) {
        self.object_time = 0.0;
        self.running_time = 0.0;
        self.particles.fill(Particle::EMPTY);
        self.live = 0;
        self.free_hint = 0;
        self.high_water = 0;
        self.oldest = None;
        self.newest = None;
        self.pending.clear();
        self.trail_timer = self.trail_interval;
        self.boids_turn = 0;
        self.followers.clear();
        self.stale_images.clear();
        self.static_collision_start.fill(V3::ZERO);
        for state in self.movement_path_states.iter_mut().flatten() {
            state.clear();
        }
        for (state, emitter) in self.emitters.iter_mut().zip(&self.config.emitters) {
            *state = EmitterState::restart(emitter, state.disabled, state.image_resample_timer);
        }
        for sequence in &mut self.sequences {
            sequence.t = 0.0;
        }
        for child in &mut self.children {
            child.reset();
        }
        for group in &mut self.events {
            group.active.clear();
        }
    }

    pub fn play(&mut self) {
        self.paused = false;
        if !self.is_alive() {
            self.set_emission(true);
        }
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn stop(&mut self) {
        self.reset();
        self.set_emission(false);
    }
}
