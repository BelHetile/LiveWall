use std::rc::Rc;

use crate::render::particles::config::{Emitter, ForcePath, MovementPath};
use crate::render::particles::math::{M4, Rng, V3};
use crate::render::particles::path::{LayerPath, PathSpace};

use super::Frame;
use super::state::{MovementPathState, Particle};

pub(super) fn path_space(frame: &Frame, matrix: M4, world_space: bool) -> Option<PathSpace> {
    let handle = frame.handles.path.as_ref()?;
    return PathSpace::new(Rc::clone(&handle.path), handle.world, matrix, world_space);
}

pub(super) struct PathLaunch {
    pub(super) position: V3,
    pub(super) velocity: V3,
    pub(super) t: f32,
}

pub(super) fn layer_path_launch(
    emitter: &Emitter,
    layer: &LayerPath,
    space: &PathSpace,
    sequence: &mut f64,
    rng: &mut Rng,
) -> Option<PathLaunch> {
    let steps = layer.steps();
    let wraps = !layer.mirror
        && space.path.closed
        && (layer.end - layer.start).abs() >= f32::from_bits(0x3F7F_FFEF);
    *sequence = sequence.clamp(0.0, steps - 1.0);
    let u = if layer.sequential {
        let divisor = steps - if wraps { 0.0 } else { 1.0 };
        if divisor > 1.0 {
            (*sequence / divisor) as f32
        } else {
            *sequence as f32
        }
    } else {
        rng.unit().powf(layer.exponent)
    };
    let u = u.clamp(0.0, 1.0);
    let t = (1.0 - u) * layer.start + u * layer.end;
    let sample = space.sample(t)?;
    let mut side = space.axis(2).cross(sample.tangent);
    if side.length_squared() <= 1e-12 {
        side = space.axis(1).cross(sample.tangent);
    }
    if side.length_squared() <= 1e-12 {
        return None;
    }
    let side = side.normalized();
    let normal = sample.tangent.cross(side);
    let speed = rng.unit() * (emitter.speed_max - emitter.speed_min) + emitter.speed_min;
    let velocity = (sample.tangent * layer.direction[0]
        + side * layer.direction[1]
        + normal * layer.direction[2])
        * speed;
    if !velocity.is_finite() {
        return None;
    }
    return Some(PathLaunch {
        position: sample.position,
        velocity,
        t,
    });
}

pub(super) fn advance_layer_path(layer: &LayerPath, sequence: &mut f64, step: &mut f32) {
    let steps = layer.steps();
    if !(layer.sequential && steps > 1.0) {
        return;
    }
    *sequence += f64::from(*step);
    if layer.mirror {
        if *sequence >= steps - 1.0 {
            *step = -1.0;
        } else if *sequence <= 0.0 {
            *step = 1.0;
        }
    } else if *sequence >= steps {
        *sequence = 0.0;
    }
}

fn reset_path_history(
    particle: &mut Particle,
    slot: usize,
    trail_points: &mut [V3],
    trail_segments: usize,
) {
    particle.previous_position = particle.position;
    if trail_segments == 0 {
        return;
    }
    for index in 0..trail_segments {
        trail_points[slot * trail_segments + index] = particle.position;
    }
    particle.trail_count = 1;
    particle.trail_head = 0;
}

fn movement_step(speed: f32, length: f32, travel_mode: i32) -> f32 {
    return match travel_mode {
        0 => speed / length,
        1 => speed * 0.01,
        _ => speed,
    };
}

fn initialize_movement_path(
    field: &MovementPath,
    slot: usize,
    space: &PathSpace,
    low: f32,
    high: f32,
    particle: &mut Particle,
    trail_points: &mut [V3],
    trail_segments: usize,
    state: &mut MovementPathState,
) -> bool {
    let mut t = state.t[slot];
    if t < 0.0 {
        let Some(nearest) = space.closest_point(state.last_path[slot], low, high) else {
            return false;
        };
        t = nearest;
    }
    t = t.clamp(low, high);
    state.t[slot] = t;
    let Some(sample) = space.sample(t) else {
        return false;
    };
    let mut speed = state.speed[slot];
    if field.travel_mode == 2 {
        let span = if !space.path.closed && !(2..=3).contains(&field.end_behavior) {
            field.end - t
        } else {
            (field.end - field.start) * field.laps
        };
        let remaining = particle.lifetime - particle.age;
        speed = span / if remaining > 0.001 { remaining } else { 0.001 };
    } else if field.start.is_nan() || field.end.is_nan() || field.start > field.end {
        speed = -speed;
    }
    state.speed[slot] = if speed.abs() <= f32::MAX { speed } else { 0.0 };
    state.last_path[slot] = sample.position;
    state.flags[slot] |= 1;
    if field.mode == 0 {
        particle.position = sample.position;
        reset_path_history(particle, slot, trail_points, trail_segments);
    }
    return true;
}

pub(super) fn apply_movement_path(
    field: &MovementPath,
    state: &mut MovementPathState,
    particles: &mut [Particle],
    trail_points: &mut [V3],
    trail_segments: usize,
    frame: &Frame,
    matrix: M4,
    world_space: bool,
    dt: f32,
    drag_dt: f32,
) {
    if dt <= 0.0 || particles.is_empty() {
        return;
    }
    let space = path_space(frame, matrix, world_space);
    let gravity = if field.flags & 1 != 0 && !world_space {
        matrix.basis().apply_transposed(field.gravity)
    } else {
        field.gravity
    };
    let low = field.start.min(field.end);
    let high = field.start.max(field.end);
    let range = high - low;
    let closed = space.as_ref().is_some_and(|space| space.path.closed);
    let full_loop = closed && low == 0.0 && high == 1.0;
    let end_behavior = if field.end_behavior == 0 {
        if closed { 2 } else { 1 }
    } else {
        field.end_behavior
    };
    for slot in 0..particles.len() {
        if state.flags.len() <= slot {
            state.grow(slot + 1);
        }
        if !particles[slot].is_live() || state.flags[slot] & 0x20 != 0 {
            continue;
        }
        let mut flags = state.flags[slot];
        let released = flags & 2 != 0;
        if field.mode == 1 || released {
            let p = &mut particles[slot];
            let accelerated = p.velocity + gravity * dt;
            p.position += accelerated * dt;
            p.velocity = accelerated * (1.0 - (field.drag * drag_dt).min(0.999_999_9));
        }
        if released {
            continue;
        }
        if field.mode != 1 {
            particles[slot].velocity = V3::ZERO;
        }
        let Some(space) = space.as_ref() else {
            continue;
        };
        if flags & 1 == 0 {
            if !initialize_movement_path(
                field,
                slot,
                space,
                low,
                high,
                &mut particles[slot],
                trail_points,
                trail_segments,
                state,
            ) {
                continue;
            }
            flags = state.flags[slot];
        }
        let mut speed = state.speed[slot];
        let mut step = movement_step(speed, space.length, field.travel_mode);
        if flags & 8 != 0 {
            step = 0.0;
        }
        let previous_t = state.t[slot];
        let motion = step * dt;
        let mut t = motion + previous_t;
        if !t.is_finite() {
            continue;
        }
        let mut wrapped = false;
        let mut releasing = false;
        if range > 1.192_092_9e-7 {
            if (t >= high && motion > 0.0) || (t <= low && motion < 0.0) {
                match end_behavior {
                    2 => {
                        let mut r = (t - low) % range;
                        if r < 0.0 {
                            r += range;
                        }
                        t = if r == 0.0 && motion < 0.0 {
                            high
                        } else {
                            r + low
                        };
                        wrapped = !full_loop;
                    }
                    3 => {
                        let span = range + range;
                        let mut r = (t - low) % span;
                        if r < 0.0 {
                            r += span;
                        }
                        t = if r > range { span - r } else { r } + low;
                        if (r == range && motion > 0.0) || (r == 0.0 && motion < 0.0) || r > range {
                            speed = -speed;
                            state.speed[slot] = speed;
                        }
                    }
                    4 => {
                        particles[slot].age = particles[slot].lifetime;
                        flags |= 0x20;
                        t = t.clamp(low, high);
                    }
                    5 => {
                        t = t.clamp(low, high);
                        releasing = true;
                    }
                    _ => {
                        t = t.clamp(low, high);
                        flags |= 8;
                    }
                }
            }
        } else {
            t = low;
            flags |= 8;
        }
        state.flags[slot] = flags;
        let Some(sample) = space.sample(t) else {
            continue;
        };
        let last = state.last_path[slot];
        let path_velocity = if releasing || wrapped {
            let Some(previous) = space.sample(previous_t) else {
                continue;
            };
            space.direction(sample.local_tangent) * (step * space.length)
                + (previous.position - last) * (1.0 / dt)
        } else {
            (sample.position - last) / dt
        };
        let moved = if field.mode == 1 {
            particles[slot].position - last + sample.position
        } else {
            sample.position
        };
        if !moved.is_finite() || !path_velocity.is_finite() {
            continue;
        }
        particles[slot].position = moved;
        state.t[slot] = t;
        state.last_path[slot] = sample.position;
        if field.mode != 1 {
            particles[slot].velocity = path_velocity;
        } else if releasing {
            particles[slot].velocity += path_velocity;
        } else if path_velocity != V3::ZERO {
            state.saved[slot] = path_velocity;
            flags |= 0x10;
        }
        if releasing {
            flags |= 2;
        }
        state.flags[slot] = flags;
        if wrapped {
            reset_path_history(&mut particles[slot], slot, trail_points, trail_segments);
        }
    }
}

pub(super) fn apply_force_path(
    field: &ForcePath,
    particles: &mut [Particle],
    frame: &Frame,
    matrix: M4,
    world_space: bool,
    drag_dt: f32,
) {
    let Some(space) = path_space(frame, matrix, world_space) else {
        return;
    };
    let strength = (if field.start <= field.end { 1.0 } else { -1.0 }) * field.strength;
    for particle in particles.iter_mut().filter(|particle| particle.is_live()) {
        let Some(t) = space.closest_point(particle.position, field.start, field.end) else {
            continue;
        };
        let Some(nearest) = space.sample(t) else {
            continue;
        };
        let offset = nearest.position - particle.position;
        let mut weight = 1.0f32;
        if field.radius > 0.0 {
            let distance = offset.length();
            if distance >= field.radius {
                continue;
            }
            weight = 1.0 - distance / field.radius;
        }
        weight *= drag_dt;
        let current = particle.velocity;
        let next = ((nearest.tangent * strength + offset * field.attraction)
            - current * field.damping)
            * weight
            + current;
        if !next.is_finite() {
            continue;
        }
        particle.velocity = next;
    }
}

pub(super) fn restore_path_velocity(state: &mut MovementPathState, particles: &mut [Particle]) {
    for slot in 0..particles.len().min(state.flags.len()) {
        if state.flags[slot] & 4 != 0 {
            if particles[slot].is_live() && state.flags[slot] & 0x20 == 0 {
                particles[slot].velocity = state.saved[slot];
            }
            state.flags[slot] &= !4;
        }
    }
}

pub(super) fn add_path_velocity(state: &mut MovementPathState, particles: &mut [Particle]) {
    for slot in 0..particles.len().min(state.flags.len()) {
        if state.flags[slot] & 0x10 != 0 {
            state.flags[slot] &= !0x10;
            if particles[slot].is_live() {
                let path_velocity = state.saved[slot];
                state.saved[slot] = particles[slot].velocity;
                particles[slot].velocity += path_velocity;
                state.flags[slot] |= 4;
            }
        }
    }
}
