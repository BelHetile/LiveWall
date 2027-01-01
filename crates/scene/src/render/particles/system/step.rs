use std::rc::Rc;

use crate::render::particles::collision;
use crate::render::particles::config::{Initializer, OperatorKind, Trigger};
use crate::render::particles::image::IMAGE_RESAMPLES_EVERY_SECOND;
use crate::render::particles::math::{M4, Rng};
use crate::render::particles::operators::{self, Env, drag_step};

use super::emit::{event_transform, release};
use super::movement::{
    add_path_velocity, apply_force_path, apply_movement_path, restore_path_velocity,
};
use super::{Frame, Parent, System};

impl System {
    pub fn advance(&mut self, dt: f32, frame: &Frame, rng: &mut Rng) {
        self.transform = frame.matrix;
        self.place(&M4::IDENTITY, true);
        let dt = dt * self.instance.rate.max(0.01);
        self.object_time += dt;
        self.step(dt, &Parent::NONE, frame, rng);
    }

    fn step(&mut self, dt: f32, parent: &Parent, frame: &Frame, rng: &mut Rng) {
        if dt <= 0.0 {
            return;
        }
        self.running_time += dt;
        self.simulate(dt, parent, frame, rng);
        let as_parent = self.as_parent();
        let slots = &self.particles[..self.high_water];
        for child in &mut self.children {
            child.copy_bulk_points(slots, &as_parent);
            child.place(&as_parent.matrix, false);
            child.object_time = self.object_time;
            child.paused = self.paused;
            child.step(dt, &as_parent, frame, rng);
            for index in child.stale_images.drain(..) {
                if !self.stale_images.contains(&index) {
                    self.stale_images.push(index);
                }
            }
        }
        for (index, child) in self.config.children.iter().enumerate() {
            if child.trigger == Trigger::Always {
                continue;
            }
            let group = &mut self.events[self.groups[index]];
            let mut kept = 0;
            let mut finished = Vec::new();
            for slot in 0..group.active.len() {
                let event = &mut group.active[slot];
                let sample = event.parent_slot.map(|slot| slots[slot]);
                if child.trigger == Trigger::Follow
                    && let Some(sample) = &sample
                {
                    event.transform = event_transform(child, sample.position, &as_parent);
                }
                event.copy_bulk_points(slots, &as_parent);
                event.parent_sample = sample;
                event.place(&as_parent.matrix, true);
                event.object_time = self.object_time;
                event.paused = self.paused;
                event.step(dt, &as_parent, frame, rng);
                for index in event.stale_images.drain(..) {
                    if !self.stale_images.contains(&index) {
                        self.stale_images.push(index);
                    }
                }
                if event.is_finished() {
                    if child.trigger == Trigger::Follow
                        && let Some(slot) = event.parent_slot
                    {
                        release(&mut self.followers, slot);
                    }
                    finished.push(slot);
                } else {
                    group.active.swap(kept, slot);
                    kept += 1;
                }
            }
            if !finished.is_empty() {
                group.finished.extend(group.active.drain(kept..));
            }
        }
    }

    fn simulate(&mut self, dt: f32, parent: &Parent, frame: &Frame, rng: &mut Rng) {
        for slot in 0..self.high_water {
            let particle = &mut self.particles[slot];
            if particle.is_live() {
                particle.age += dt;
                if particle.age > particle.lifetime {
                    self.kill(slot);
                }
            }
        }
        self.process_deaths(frame, rng);
        self.update_points(parent, frame);
        if !self.paused {
            for index in 0..self.emitters.len() {
                self.emit(index, dt, 0, frame, rng);
            }
        }
        self.process_births(frame, rng);
        self.run_operators(dt, frame);
        self.commit_points();
        self.boids_turn = self.boids_turn.wrapping_add(1);
        self.push_trails(dt);
    }

    pub(super) fn env<'a>(&self, dt: f32, frame: &'a Frame) -> Env<'a> {
        return Env {
            frame,
            matrix: self.matrix,
            world: self.is_world(),
            dt,
            drag_dt: drag_step(dt, frame.step),
            size_scale: self.size_scale(),
            running_time: self.running_time,
            object_time: self.object_time,
            previous_points: self.previous_points,
            parent: self.parent_sample,
        };
    }

    fn run_operators(&mut self, dt: f32, frame: &Frame) {
        let env = self.env(dt, frame);
        let config = Rc::clone(&self.config);
        let capacity = config.max_count;
        let high_water = self.high_water;
        let world = self.is_world();
        let matrix = self.matrix;
        self.static_collision_marks.clear();
        self.static_collision_marks.resize(high_water, false);
        for particle in self.particles[..high_water]
            .iter_mut()
            .filter(|particle| particle.is_live())
        {
            particle.size = particle.initial_size;
            particle.color = particle.initial_color;
            particle.alpha = particle.initial_alpha;
            particle.previous_position = particle.position;
        }
        let trail_segments = self.trail_segments;
        for (index, operator) in config.operators.iter().enumerate() {
            match &operator.kind {
                OperatorKind::Boids(field) => {
                    operators::boids(
                        field,
                        &mut self.particles[..high_water],
                        operator.blend,
                        capacity,
                        self.boids_turn,
                        dt,
                    );
                }
                OperatorKind::CollisionBounds(response) => {
                    operators::collide_bounds(response, &mut self.particles[..high_water], &env);
                }
                OperatorKind::CollisionQuad(quad) => {
                    operators::collide_quad(quad, &mut self.particles[..high_water], &self.points);
                }
                OperatorKind::CollisionModel {
                    index: slot,
                    response,
                } => {
                    if let Some(model) = frame.handles.collision_models.get(slot) {
                        collision::apply_dynamic(
                            response,
                            &mut self.particles[..high_water],
                            model,
                            matrix,
                            world,
                            frame.scene_index,
                            high_water,
                        );
                    }
                }
                OperatorKind::CollisionModelStatic {
                    index: slot,
                    precision,
                    response,
                } => {
                    let model = frame
                        .handles
                        .static_collision_models
                        .get(slot)
                        .map(Rc::as_ref);
                    collision::apply_static(
                        response,
                        &mut self.particles[..high_water],
                        model,
                        matrix,
                        world,
                        *precision,
                        index,
                        dt,
                        &mut self.static_collision_phase,
                        &mut self.static_collision_start,
                        &self.static_collision_marks,
                        high_water,
                        capacity,
                    );
                }
                OperatorKind::MovementPath(field) => {
                    if let Some(state) = self.movement_path_states[index].as_mut() {
                        apply_movement_path(
                            field,
                            state,
                            &mut self.particles[..high_water],
                            &mut self.trail_points,
                            trail_segments,
                            frame,
                            matrix,
                            world,
                            dt,
                            env.drag_dt,
                        );
                    }
                }
                OperatorKind::ForcePath(field) => {
                    apply_force_path(
                        field,
                        &mut self.particles[..high_water],
                        frame,
                        matrix,
                        world,
                        env.drag_dt,
                    );
                }
                OperatorKind::RestorePathVelocity(target) => {
                    if let Some(state) = self
                        .movement_path_states
                        .get_mut(*target)
                        .and_then(Option::as_mut)
                    {
                        restore_path_velocity(state, &mut self.particles[..high_water]);
                    }
                }
                OperatorKind::AddPathVelocity(target) => {
                    if let Some(state) = self
                        .movement_path_states
                        .get_mut(*target)
                        .and_then(Option::as_mut)
                    {
                        add_path_velocity(state, &mut self.particles[..high_water]);
                    }
                }
                kind => {
                    let kind = self.color_changes[index].as_ref().unwrap_or(kind);
                    if let OperatorKind::Attract(field) = kind
                        && field.marks_static_collision
                    {
                        for slot in 0..high_water {
                            if !self.particles[slot].is_live() {
                                continue;
                            }
                            let before = self.particles[slot].velocity;
                            operators::apply(
                                kind,
                                &mut self.particles[slot],
                                operator.blend,
                                &env,
                                &mut self.points,
                            );
                            if self.particles[slot].velocity != before
                                && self.particles[slot].age < self.particles[slot].lifetime
                            {
                                self.static_collision_marks[slot] = true;
                            }
                        }
                    } else {
                        for particle in self.particles[..high_water]
                            .iter_mut()
                            .filter(|particle| particle.is_live())
                        {
                            operators::apply(
                                kind,
                                particle,
                                operator.blend,
                                &env,
                                &mut self.points,
                            );
                        }
                    }
                }
            }
        }
    }

    fn push_trails(&mut self, dt: f32) {
        let segments = self.trail_segments;
        if segments == 0 {
            return;
        }
        self.trail_timer -= dt;
        if self.trail_timer > 0.0 {
            return;
        }
        self.trail_timer = (self.trail_timer + self.trail_interval).max(0.0);
        for (slot, particle) in self.particles[..self.high_water].iter_mut().enumerate() {
            if particle.is_live() {
                particle.trail_head = (particle.trail_head + 1) % segments as u32;
                particle.trail_count = (particle.trail_count + 1).min(segments as u32);
                self.trail_points[slot * segments + particle.trail_head as usize] =
                    particle.position;
            }
        }
    }

    pub(super) fn prewarm(&mut self, parent: &Parent, frame: &Frame, rng: &mut Rng) {
        let start_time = self.config.start_time;
        if start_time <= 0.0 {
            return;
        }
        let step = if self.config.max_count < 500 {
            0.05
        } else {
            0.2
        };
        let needed = self
            .settling_time()
            .map_or(start_time, |time| start_time.min(time + 2.0 * step));
        let steps = (needed / step).ceil().min(65536.0) as usize;
        let records = std::mem::replace(&mut self.records_births, false);
        for _ in 0..steps {
            self.simulate(step, parent, frame, rng);
        }
        self.records_births = records;
    }

    fn settling_time(&self) -> Option<f32> {
        let config = &self.config;
        let steady = config.emitters.iter().all(|emitter| {
            return !emitter.periodic
                && emitter.instantaneous == 0
                && emitter.duration <= 0.0
                && emitter.delay <= 0.0
                && emitter.path.as_ref().is_none_or(|path| !path.sequential)
                && emitter
                    .image
                    .as_ref()
                    .is_none_or(|image| image.flags & IMAGE_RESAMPLES_EVERY_SECOND == 0);
        });
        if !steady
            || !config.children.is_empty()
            || self.trail_segments != 0
            || self.keeps_static_start
        {
            return None;
        }
        let mut longest = None;
        for initializer in &config.initializers {
            match initializer {
                Initializer::Lifetime(spread) if spread.exponent > 0.0 => {
                    longest = Some(spread.min.max(spread.max).max(longest.unwrap_or(0.0)));
                }
                Initializer::Lifetime(_)
                | Initializer::SequenceAround(_)
                | Initializer::SequenceBetween(_) => return None,
                Initializer::Remap(remap) if remap.sets_lifetime() => return None,
                _ => {}
            }
        }
        for operator in &config.operators {
            match &operator.kind {
                OperatorKind::Boids(_) => return None,
                OperatorKind::Remap(remap) if remap.sets_lifetime() => return None,
                _ => {}
            }
        }
        let longest = longest.unwrap_or(1.0f32) * self.scale(0x40, self.instance.lifetime);
        return Some(longest.max(0.001));
    }
}
