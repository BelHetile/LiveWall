use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::rc::Rc;

use crate::render::particles::config::{
    Child, Emitter, Initializer, OperatorKind, SequenceAround, SequenceBetween, Shape, Spread,
    Trigger, TurbulentVelocity,
};
use crate::render::particles::image::{
    IMAGE_FOLLOWS_LAYER_MOTION, IMAGE_MULTIPLIES_COLOR, IMAGE_RANDOM_OFFSET,
    IMAGE_RESAMPLES_EVERY_SECOND, ImageSample, LayerImage,
};
use crate::render::particles::math::{
    Basis, M4, Rng, V3, hsv_to_rgb, octaves, simplex1, simplex2, v3,
};
use crate::render::particles::operators::Env;

use super::movement::{advance_layer_path, layer_path_launch, path_space};
use super::state::{EmitterState, ImagePose, Particle, Sequence};
use super::{Frame, Parent, System, WORLD_POINT};

impl System {
    pub fn emit_particles(&mut self, count: i32, frame: &Frame, rng: &mut Rng) {
        if count < 0 {
            return;
        }
        for index in 0..self.emitters.len() {
            self.emit(index, 0.0, count.max(1) as usize, frame, rng);
        }
        self.process_births(frame, rng);
    }

    pub(super) fn emit(
        &mut self,
        index: usize,
        dt: f32,
        forced: usize,
        frame: &Frame,
        rng: &mut Rng,
    ) {
        let config = Rc::clone(&self.config);
        let emitter = &config.emitters[index];
        let mut state = self.emitters[index].clone();
        let base_rate = emitter.rate * self.count_scale();
        if self.live < config.max_count {
            let mut count = forced;
            if !state.disabled && !self.paused && state.delay_left <= 0.0 {
                let level = emitter.audio.level(&frame.spectrum[0], &frame.spectrum[1]);
                let mut rate = base_rate * level;
                if emitter.periodic && !self.run_period(emitter, &mut state, dt, rng) {
                    rate = 0.0;
                }
                let burst = if state.burst_pending {
                    emitter.instantaneous
                } else {
                    0
                };
                state.burst_pending = false;
                count += burst;
                state.accumulator += rate * dt;
                if state.accumulator >= 1.0 && state.duration_left >= 0.0 {
                    let requested = state.accumulator as usize;
                    state.accumulator -= requested as f32;
                    let mut allowed = if emitter.one_per_frame { 1 } else { requested };
                    if emitter.periodic && emitter.max_per_period > 0 {
                        allowed = allowed.min(
                            emitter
                                .max_per_period
                                .saturating_sub(state.emitted_this_period),
                        );
                        state.emitted_this_period += allowed;
                    }
                    count += allowed;
                }
                state.accumulator -= (burst + forced) as f32;
            }
            let births = count.min(config.max_count - self.live);
            if let Some(layer) = &emitter.path {
                if births > 0
                    && let Some(space) = path_space(frame, self.matrix, self.is_world())
                {
                    for _ in 0..births {
                        let Some(launch) = layer_path_launch(
                            emitter,
                            layer,
                            &space,
                            &mut state.path_sequence,
                            rng,
                        ) else {
                            break;
                        };
                        self.spawn_full(
                            emitter,
                            Some((launch.position, launch.velocity)),
                            launch.t,
                            V3::ONE,
                            frame,
                            rng,
                        );
                        advance_layer_path(layer, &mut state.path_sequence, &mut state.path_step);
                    }
                }
            } else if let Some(image) = &emitter.image {
                if births > 0 && image.flags & IMAGE_RESAMPLES_EVERY_SECOND != 0 {
                    state.image_resample_timer += dt;
                    if state.image_resample_timer > 1.0 {
                        state.image_resample_timer %= 1.0;
                        if !self.stale_images.contains(&index) {
                            self.stale_images.push(index);
                        }
                    }
                }
                if births > 0
                    && let Some(source) = frame.handles.images.get(&index)
                    && !source.points.is_empty()
                {
                    let previous = state.image_pose.clone();
                    self.emit_from_image(
                        emitter,
                        image,
                        source,
                        births,
                        dt,
                        previous.as_ref(),
                        frame,
                        rng,
                    );
                    state.image_pose = Some(ImagePose {
                        world: source.world,
                        bones: source.bones.clone(),
                    });
                }
            } else {
                for _ in 0..births {
                    self.spawn(emitter, frame, rng);
                }
            }
        }
        if state.delay_left > 0.0 {
            state.delay_left -= dt;
        } else if state.duration_left > 0.0 {
            state.duration_left -= dt;
            if state.duration_left <= 0.0 {
                state.duration_left = -1.0;
                state.disabled = true;
            }
        } else if base_rate <= 0.0 && (!emitter.periodic || emitter.instantaneous == 0) {
            state.disabled = true;
        }
        self.emitters[index] = state;
    }

    fn run_period(
        &mut self,
        emitter: &Emitter,
        state: &mut EmitterState,
        dt: f32,
        rng: &mut Rng,
    ) -> bool {
        if state.period_timer > 0.0 {
            state.period_timer -= dt;
            if state.period_timer < 0.0 {
                state.period_timer = -rng.draw(emitter.period_delay.0, emitter.period_delay.1);
            }
            return true;
        }
        state.period_timer += dt;
        if state.period_timer < 0.0 {
            return false;
        }
        state.period_timer = rng.draw(emitter.period_duration.0, emitter.period_duration.1);
        state.burst_pending = emitter.instantaneous > 0;
        state.emitted_this_period = 0;
        for (index, child) in self.config.children.iter().enumerate() {
            if child.trigger == Trigger::Always && child.flags & 2 != 0 {
                self.children[self.groups[index]].rewind();
            }
        }
        for (sequence, item) in self.sequences.iter_mut().zip(&self.config.initializers) {
            if matches!(item, Initializer::SequenceBetween(field) if field.flags & 0x20 != 0) {
                sequence.t = 0.0;
            }
        }
        return true;
    }

    fn free_slot(&mut self) -> usize {
        let slot = (self.free_hint..self.particles.len())
            .find(|slot| !self.particles[*slot].is_live())
            .unwrap_or(self.particles.len());
        if slot == self.particles.len() {
            let old = self.particles.len();
            let size = (slot * 2).clamp(1, self.config.max_count.max(slot + 1));
            self.particles.resize(size, Particle::EMPTY);
            self.trail_points
                .resize(size * self.trail_segments, V3::ZERO);
            for state in self.movement_path_states.iter_mut().flatten() {
                state.grow(size);
            }
            if self.keeps_static_start {
                self.static_collision_start.resize(size, V3::ZERO);
            }
            let _ = old;
        }
        self.free_hint = slot + 1;
        self.high_water = self.high_water.max(slot + 1);
        return slot;
    }

    fn spawn(&mut self, emitter: &Emitter, frame: &Frame, rng: &mut Rng) {
        self.spawn_full(emitter, None, -1.0, V3::ONE, frame, rng);
    }

    fn spawn_full(
        &mut self,
        emitter: &Emitter,
        path_launch: Option<(V3, V3)>,
        path_t: f32,
        color_scale: V3,
        frame: &Frame,
        rng: &mut Rng,
    ) {
        let slot = self.free_slot();
        self.live += 1;
        let config = Rc::clone(&self.config);
        let point = self.points[emitter.control_point];
        let basis = (self.is_world() || emitter.control_point != 0).then(|| point.basis());
        let (position, velocity) = path_launch.unwrap_or_else(|| {
            return launch(
                emitter,
                point.origin() + emitter.origin,
                basis.as_ref(),
                rng,
            );
        });
        let birth_u = rng.unit();
        let brightness = self.scale(8, self.instance.brightness);
        let seed = match self.instance.color {
            Some(color) if self.tinted && config.tints_births => color,
            _ => V3::ONE,
        };
        let mut p = Particle {
            position,
            velocity,
            lifetime: 1.0,
            initial_size: 0.5,
            initial_color: seed * color_scale * brightness,
            initial_alpha: self.instance.alpha,
            birth_u,
            frame: if config.random_frame { birth_u } else { 0.0 },
            ..Particle::EMPTY
        };
        let env = self.env(frame.step, frame);
        let basis = basis.unwrap_or(Basis::IDENTITY);
        for (index, initializer) in config.initializers.iter().enumerate() {
            self.initialize(&mut p, initializer, index, &basis, &env, rng);
        }
        p.lifetime = (p.lifetime * self.scale(0x40, self.instance.lifetime)).max(0.001);
        p.initial_size *= self.size_scale();
        p.velocity *= self.scale(0x10, self.instance.speed);
        p.size = p.initial_size;
        p.color = p.initial_color;
        p.alpha = p.initial_alpha;
        p.previous_position = p.position;
        p.older = self.newest;
        match self.newest {
            Some(newest) => self.particles[newest as usize].newer = Some(slot as u32),
            None => self.oldest = Some(slot as u32),
        }
        self.newest = Some(slot as u32);
        self.particles[slot] = p;
        self.start_movement_path(slot, path_t, rng);
        if self.keeps_static_start {
            if self.static_collision_start.len() <= slot {
                self.static_collision_start.resize(slot + 1, V3::ZERO);
            }
            self.static_collision_start[slot] = p.position;
        }
        if self.records_births {
            self.record(slot, p.position, |trigger| {
                return matches!(trigger, Trigger::Spawn | Trigger::Follow);
            });
        }
    }

    fn start_movement_path(&mut self, slot: usize, path_t: f32, rng: &mut Rng) {
        let Some(index) = self.first_movement_path else {
            return;
        };
        let Some(OperatorKind::MovementPath(field)) =
            self.config.operators.get(index).map(|item| &item.kind)
        else {
            return;
        };
        let speed = (rng.unit() * field.speed_range + field.speed_min)
            * if self.config.flags & 0x10 == 0 {
                self.instance.speed
            } else {
                1.0
            };
        if let Some(state) = self.movement_path_states[index].as_mut() {
            if slot >= state.t.len() {
                state.grow(slot + 1);
            }
            state.flags[slot] = 0;
            state.t[slot] = if path_t.is_finite() { path_t } else { -1.0 };
            state.speed[slot] = speed;
            state.last_path[slot] = self.particles[slot].position;
        }
    }

    fn emit_from_image(
        &mut self,
        emitter: &Emitter,
        layer: &LayerImage,
        source: &ImageSample,
        births: usize,
        dt: f32,
        previous: Option<&ImagePose>,
        frame: &Frame,
        rng: &mut Rng,
    ) {
        let inverse = if self.is_world() {
            M4::IDENTITY
        } else {
            self.matrix.inverse()
        };
        let current = inverse.mul(&source.world);
        let fallback_bones;
        let (before_world, before_bones): (M4, &[M4]) = if let Some(pose) = previous {
            (pose.world, &pose.bones)
        } else {
            fallback_bones = source.bones.clone();
            (source.world, &fallback_bones)
        };
        let previous_world = inverse.mul(&before_world);
        let interval = frame.frametime.unwrap_or(dt);
        let skinned = |sample: V3, bone: u8, bones: &[M4]| -> V3 {
            if bone != 0xFF && (bone as usize) < bones.len() {
                return bones[bone as usize].point(sample);
            }
            return sample;
        };
        for _ in 0..births {
            let point = source.points[rng.index(source.points.len())];
            let mut offset = V3::ZERO;
            if layer.flags & IMAGE_RANDOM_OFFSET != 0 {
                let range = layer.offset_max - layer.offset_min;
                offset = v3(
                    rng.unit() * range[0] + layer.offset_min[0],
                    rng.unit() * range[1] + layer.offset_min[1],
                    rng.unit() * range[2] + layer.offset_min[2],
                );
            }
            let sample = v3(
                f32::from(point.position[0]) + offset[0],
                -f32::from(point.position[1]) + offset[1],
                offset[2],
            );
            let moved = current.point(skinned(sample, point.bone, &source.bones));
            let color = if layer.flags & IMAGE_MULTIPLIES_COLOR != 0 {
                v3(
                    f32::from(point.color[0]) / 255.0,
                    f32::from(point.color[1]) / 255.0,
                    f32::from(point.color[2]) / 255.0,
                )
            } else {
                V3::ONE
            };
            let mut velocity = V3::ZERO;
            if layer.flags & IMAGE_FOLLOWS_LAYER_MOTION != 0 {
                let start = previous_world.point(skinned(sample, point.bone, before_bones));
                let speed =
                    rng.unit() * (emitter.speed_max - emitter.speed_min) + emitter.speed_min;
                if interval > 0.0 {
                    velocity = (moved - start) / interval * speed;
                }
            }
            self.spawn_full(emitter, Some((moved, velocity)), -1.0, color, frame, rng);
        }
    }

    pub fn take_stale_images(&mut self) -> Vec<usize> {
        return std::mem::take(&mut self.stale_images);
    }

    fn initialize(
        &mut self,
        p: &mut Particle,
        initializer: &Initializer,
        index: usize,
        basis: &Basis,
        env: &Env,
        rng: &mut Rng,
    ) {
        match initializer {
            Initializer::Lifetime(spread) => p.lifetime = draw(spread, rng).max(0.001),
            Initializer::Size(spread) => p.initial_size *= draw(spread, rng),
            Initializer::Alpha(spread) => p.initial_alpha *= draw(spread, rng),
            Initializer::Color(spread) => {
                let spread = self.birth_colors[index].as_ref().unwrap_or(spread);
                let amount = rng.shaped(spread.exponent);
                p.initial_color *= spread.min.lerp(spread.max, amount) / 255.0;
            }
            Initializer::HsvColor(field) => {
                let pick = rng.crt() as f32 / 32767.0 * (field.steps + 1) as f32;
                let step = (pick as i32).clamp(0, field.steps);
                let hue = field.hue_min + step as f32 * field.hue_step;
                let saturation = rng.draw(field.saturation.0, field.saturation.1);
                let value = rng.draw(field.value.0, field.value.1);
                p.initial_color *= hsv_to_rgb(v3(hue, saturation, value));
            }
            Initializer::ColorList { hsv, noise } => {
                let base = hsv[rng.index(hsv.len())];
                let hsv = base.zip(*noise, |_, noise| noise);
                let mut out = V3::ZERO;
                for axis in 0..3 {
                    out[axis] = rng.draw(
                        (base[axis] - hsv[axis]).max(0.0),
                        (base[axis] + hsv[axis]).min(1.0),
                    );
                }
                p.initial_color *= hsv_to_rgb(out);
            }
            Initializer::Velocity(spread) => {
                let mut out = V3::ZERO;
                for axis in [2, 1, 0] {
                    let amount = rng.shaped(spread.exponent);
                    out[axis] = spread.min[axis] + amount * (spread.max[axis] - spread.min[axis]);
                }
                p.velocity += basis.apply(out);
            }
            Initializer::Rotation(spread) => {
                p.rotation += rng.shaped_v3(spread.min, spread.max, spread.exponent);
            }
            Initializer::AngularVelocity(spread) => {
                p.angular_velocity += rng.shaped_v3(spread.min, spread.max, spread.exponent);
            }
            Initializer::ControlPointVelocity { point, min, max } => {
                let moved = self.points[*point].origin() - self.previous_points[*point].origin();
                let mut speed = if env.frame.previous_step > 0.0 {
                    moved / env.frame.previous_step
                } else {
                    V3::ZERO
                };
                if env.world && self.config.control_points[*point].flags & WORLD_POINT == 0 {
                    speed = env.matrix.inverse().vector(speed);
                }
                p.velocity += basis.apply(speed * rng.draw(*min, *max));
            }
            Initializer::TurbulentVelocity(field) => {
                p.velocity += basis.apply(turbulent_velocity(field, env, rng));
            }
            Initializer::PositionOffset(field) => {
                let time = field.time_scale * env.frame.time;
                let at = p.position * field.scale;
                let noise = |x: f32, y: f32| octaves(field.octaves, |f| simplex2(f * x, f * y));
                let mut offset = v3(noise(at[0], time), noise(time, at[1]), noise(at[2], -time))
                    * field.directions;
                for axis in 0..3 {
                    if field.sign[axis] != 0.0 {
                        offset[axis] = offset[axis].abs() * field.sign[axis];
                    }
                }
                p.position += offset * field.distance;
            }
            Initializer::SequenceAround(field) => {
                let point = self.points[field.control_point];
                sequence_around(field, &mut self.sequences[index], &point, p, rng);
            }
            Initializer::SequenceBetween(field) => {
                let start = self.points[field.start].origin();
                let end = self.points[field.end].origin();
                sequence_between(field, &mut self.sequences[index], start, end, p);
            }
            Initializer::Remap(remap) => remap.apply(p, env, &mut self.points, true, None),
            Initializer::Inherit(field) => {
                if let Some(parent) = &self.parent_sample {
                    field.apply(p, parent, true);
                }
            }
        }
    }
}

pub(super) fn bulk_start(child: &Child) -> Option<usize> {
    return (child.flags & 1 != 0).then_some(child.control_point_start);
}

pub(super) fn event_transform(child: &Child, position: V3, parent: &Parent) -> M4 {
    let placed =
        M4::translation(position).mul(&M4::placed(child.origin, child.angles, child.scale));
    return match (parent.world, child.config.flags & 1 != 0) {
        (false, true) => parent.matrix.mul(&placed),
        (true, false) => parent.matrix.inverse().mul(&placed),
        _ => placed,
    };
}

pub(super) fn release(followers: &mut HashMap<usize, usize>, slot: usize) -> bool {
    let Some(count) = followers.get_mut(&slot) else {
        return false;
    };
    *count -= 1;
    if *count == 0 {
        followers.remove(&slot);
    }
    return true;
}

fn draw(spread: &Spread<f32>, rng: &mut Rng) -> f32 {
    return spread.min + rng.shaped(spread.exponent) * (spread.max - spread.min);
}

fn launch(emitter: &Emitter, center: V3, basis: Option<&Basis>, rng: &mut Rng) -> (V3, V3) {
    let turn = |v: V3| basis.map_or(v, |basis| basis.apply(v));
    let offset = turn(match emitter.shape {
        Shape::Sphere => sphere_offset(emitter, rng),
        Shape::Box => box_offset(emitter, rng),
    });
    let centered = match emitter.shape {
        Shape::Sphere => offset.length_squared() < 1e-4,
        Shape::Box => offset.length() < 1e-4,
    };
    let direction = if centered {
        let mut sides = V3::ZERO;
        let order = match emitter.shape {
            Shape::Sphere => [0, 1, 2],
            Shape::Box => [2, 1, 0],
        };
        for axis in order {
            sides[axis] = 2.0 * rng.above_zero() - 1.0;
        }
        turn(sides * emitter.directions)
    } else {
        offset
    };
    let speed = emitter.speed_min + (emitter.speed_max - emitter.speed_min) * rng.above_zero();
    return (center + offset, direction.normalized() * speed);
}

fn sphere_offset(emitter: &Emitter, rng: &mut Rng) -> V3 {
    let phi = TAU * rng.above_zero();
    let floor = -(PI * emitter.cone).cos();
    let cosine = floor + (1.0 - floor) * rng.unit();
    let radius = rng.above_zero().cbrt();
    let sine = (1.0 - cosine * cosine).max(0.0).sqrt();
    let point = v3(cosine, sine * phi.sin(), sine * phi.cos()) * radius * emitter.directions;
    let length = point.length();
    let unit = point.normalized().zip(emitter.sign, |value, sign| {
        return if sign == 0.0 {
            value
        } else {
            value.abs() * sign.signum()
        };
    });
    let (min, max) = (emitter.distance_min[0], emitter.distance_max[0]);
    return unit * (min + (max - min) * length);
}

fn box_offset(emitter: &Emitter, rng: &mut Rng) -> V3 {
    let mut out = V3::ZERO;
    for axis in [2, 1, 0] {
        let sample = (2.0 * rng.above_zero() - 1.0) * emitter.directions[axis];
        let (min, max) = (emitter.distance_min[axis], emitter.distance_max[axis]);
        if sample != 0.0 {
            out[axis] = sample.signum() * (min + sample.abs() * (max - min));
        }
    }
    return out;
}

fn turbulent_velocity(field: &TurbulentVelocity, env: &Env, rng: &mut Rng) -> V3 {
    let spread = (field.phase.1 - field.phase.0) * env.level(&field.audio);
    let t = (rng.unit() * spread + field.phase.0 + env.frame.time) * field.time_scale;
    let theta = simplex1(t) * PI * field.scale + field.offset;
    let (sine, cosine) = theta.sin_cos();
    let axis = field.right;
    let direction = field.forward * cosine
        + axis.cross(field.forward) * sine
        + axis * (axis.dot(field.forward) * (1.0 - cosine));
    return direction * rng.draw(field.speed.0, field.speed.1);
}

fn sequence_around(
    field: &SequenceAround,
    state: &mut Sequence,
    point: &M4,
    p: &mut Particle,
    rng: &mut Rng,
) {
    let basis = point.basis();
    let axis = basis.apply(field.axis);
    let (cosine_axis, sine_axis) = (basis.apply(field.cosine_axis), basis.apply(field.sine_axis));
    let theta = TAU * (field.bounds.0 + state.t * (field.bounds.1 - field.bounds.0));
    let offset = p.position - point.origin();
    let height = axis * offset.dot(axis);
    let radius = (offset - height).length();
    let (sine, cosine) = theta.sin_cos();
    let radial = cosine_axis * cosine + sine_axis * sine;
    let tangent = sine_axis * cosine - cosine_axis * sine;
    let (low, high) = (field.speed_min, field.speed_max);
    let axial = rng.draw(low[2], high[2]);
    let along = rng.draw(low[0], high[0]);
    let outward = rng.draw(low[1], high[1]);
    p.velocity += tangent * along + radial * outward + axis * axial;
    p.position = point.origin() + height + radial * radius;
    state.advance(field.mirror, true);
}

fn sequence_between(
    field: &SequenceBetween,
    state: &mut Sequence,
    start: V3,
    end: V3,
    p: &mut Particle,
) {
    let line = end - start;
    let length = line.length();
    let direction = line.normalized();
    let fraction = field.bounds.0 + state.t * (field.bounds.1 - field.bounds.0);
    let arch = 1.0 - (2.0 * state.t - 1.0).powi(2);
    let mut across = p.position - direction * p.position.dot(direction);
    if field.flags & 1 != 0 {
        across *= arch;
    }
    p.position = start + across + direction * (fraction * length);
    if field.flags & 8 != 0 {
        p.position += field.arc_direction * (arch * length * field.arc_amount);
    }
    if field.flags & 2 != 0 {
        p.velocity *= arch;
    }
    if field.flags & 4 != 0 {
        p.initial_size *= 1.0 - field.size_reduction + field.size_reduction * arch;
    }
    state.advance(field.mirror, false);
}
