use std::f32::consts::TAU;

use super::config::{
    Attract, Audio, Behavior, Blend, Boids, CONTROL_POINTS, OperatorKind, Oscillation, Quad,
    Response, Ring, Turbulence, Vortex,
};
use super::math::{M4, V3, ramp, saturate, simplex3, v3};
use super::system::{Frame, Particle};

pub struct Env<'a> {
    pub frame: &'a Frame,
    pub matrix: M4,
    pub world: bool,
    pub dt: f32,
    pub drag_dt: f32,
    pub size_scale: f32,
    pub running_time: f32,
    pub object_time: f32,
    pub previous_points: [M4; CONTROL_POINTS],
    pub parent: Option<Particle>,
}

impl Env<'_> {
    pub fn level(&self, audio: &Audio) -> f32 {
        return audio.level(&self.frame.spectrum[0], &self.frame.spectrum[1]);
    }

    fn cursor_ray(&self) -> Option<(V3, V3)> {
        let cursor = self.frame.cursor?;
        let to_clip = if self.world {
            self.frame.view_projection
        } else {
            self.frame.view_projection.mul(&self.matrix)
        };
        let inverse = to_clip.inverse();
        let (x, y) = (2.0 * cursor[0] - 1.0, 1.0 - 2.0 * cursor[1]);
        let near = inverse.project(v3(x, y, 0.0));
        let far = inverse.project(v3(x, y, 1.0));
        let perspective = [3, 7, 11].iter().any(|i| to_clip.0[*i] != 0.0);
        let (origin, direction) = if perspective {
            (near, far - near)
        } else {
            (far, near - far)
        };
        let direction = direction.normalized();
        return (origin.is_finite() && direction.is_finite() && direction != V3::ZERO)
            .then_some((origin, direction));
    }
}

pub fn drag_step(dt: f32, frame_time: f32) -> f32 {
    return if frame_time > 0.0 {
        (0.025 / frame_time).min(1.0).powf(0.7) * dt
    } else {
        dt
    };
}

fn drift(position: &mut V3, velocity: &mut V3, push: V3, drag: f32, env: &Env) {
    let moved = *velocity + push;
    *position += moved * env.dt;
    *velocity = moved * (1.0 - (drag * env.drag_dt).min(0.999_999_9));
}

fn alpha_fade(t: f32, fade_in: f32, fade_out: f32) -> f32 {
    let rising = t / fade_in;
    let falling = (1.0 - t) / (1.0 - fade_out);
    return match (t < fade_in, t > fade_out) {
        (true, true) => f32::from_bits(rising.to_bits() | falling.to_bits()),
        (true, false) => rising,
        (false, true) => falling,
        (false, false) => 1.0,
    };
}

fn mix(range: (f32, f32), t: f32) -> f32 {
    return range.0 + t * (range.1 - range.0);
}

fn oscillation(p: &Particle, wave: &Oscillation) -> f32 {
    let u = p.birth_u;
    let swing = (mix(wave.frequency, u) * (p.age + mix(wave.phase, u))).sin() + 1.0;
    return wave.scale.0 + (wave.scale.1 - wave.scale.0) * u * swing * 0.5;
}

fn oscillation_offset(p: &Particle, wave: &Oscillation, mask: V3, dt: f32) -> V3 {
    let u = p.birth_u;
    let frequency = mix(wave.frequency, u);
    let time = p.age + mix(wave.phase, u);
    let swing = |t: f32| (frequency * t).sin() - (frequency * (t - dt)).sin();
    let (flat, tall) = (swing(time), swing(time + TAU * u));
    return mask * v3(flat, tall, flat) * mix(wave.scale, u);
}

fn rotated_gravity(gravity: V3, flags: i32, env: &Env) -> V3 {
    return if flags & 1 != 0 && !env.world {
        env.matrix.basis().apply_transposed(gravity)
    } else {
        gravity
    };
}

pub fn apply(
    kind: &OperatorKind,
    p: &mut Particle,
    blend: Option<Blend>,
    env: &Env,
    points: &mut [M4; CONTROL_POINTS],
) {
    let t = p.age / p.lifetime;
    let weight = blend.map_or(1.0, |blend| blend.weight(t));
    let blended = |factor: f32| 1.0 + (factor - 1.0) * weight;
    let dt = env.dt;
    match kind {
        OperatorKind::Movement {
            gravity,
            drag,
            speed_limit,
            flags,
        } => {
            let gravity = rotated_gravity(*gravity, *flags, env) * weight;
            let mut push = gravity * dt;
            if *speed_limit > 0.0 || flags & 2 != 0 {
                let direction = gravity.normalized();
                let limit = if *speed_limit > 0.0 {
                    *speed_limit
                } else {
                    f32::MAX
                };
                let room = (limit - p.velocity.dot(direction)).max(0.0);
                let resting = flags & 2 != 0 && p.velocity == V3::ZERO;
                push = if resting {
                    V3::ZERO
                } else {
                    direction * (gravity.length() * dt).min(room)
                };
            }
            drift(&mut p.position, &mut p.velocity, push, drag * weight, env);
        }
        OperatorKind::AngularMovement { force, drag } => drift(
            &mut p.rotation,
            &mut p.angular_velocity,
            *force * weight * dt,
            drag * weight,
            env,
        ),
        OperatorKind::AlphaFade { fade_in, fade_out } => {
            p.alpha *= blended(alpha_fade(t, *fade_in, *fade_out));
        }
        OperatorKind::SizeChange(change) => {
            let amount = ramp(t, change.start_time, change.end_time);
            p.size *= blended(env.size_scale * mix((change.start, change.end), amount));
        }
        OperatorKind::AlphaChange(change) => {
            let amount = ramp(t, change.start_time, change.end_time);
            p.alpha *= blended(mix((change.start, change.end), amount));
        }
        OperatorKind::ColorChange(change) => {
            let amount = ramp(t, change.start_time, change.end_time);
            p.color *= change.start.lerp(change.end, amount).map(blended);
        }
        OperatorKind::OscillatePosition {
            wave,
            mask,
            only_when_moving,
        } => {
            if !only_when_moving || p.velocity != V3::ZERO {
                p.position += oscillation_offset(p, wave, *mask, dt) * weight;
            }
        }
        OperatorKind::OscillateAlpha(wave) => p.alpha *= blended(oscillation(p, wave)),
        OperatorKind::OscillateSize(wave) => p.size *= blended(oscillation(p, wave)),
        OperatorKind::CapVelocity(limit) => {
            let speed = p.velocity.length();
            if speed > *limit {
                p.velocity *= blended(limit / speed);
            }
        }
        OperatorKind::Turbulence(field) => turbulence(field, p, weight, env),
        OperatorKind::Attract(field) if field.flags & 4 != 0 => {
            ray_attract(field, p, weight, env);
        }
        OperatorKind::Attract(field) => {
            attract(field, p, weight, env, points[field.control_point].origin());
        }
        OperatorKind::Vortex(field) => {
            let mut radial = p.position - points[field.control_point].origin() - field.offset;
            if field.flags & 1 != 0 {
                radial -= field.axis * radial.dot(field.axis);
            }
            let s = saturate((radial.length() - field.inner) / (field.outer - field.inner));
            let speed = mix((field.speed_inner, field.speed_outer), s) * env.level(&field.audio);
            p.velocity += radial.normalized().cross(field.axis) * (dt * speed * weight);
        }
        OperatorKind::VortexRing(field, ring) => {
            vortex_ring(field, ring, p, weight, env, &points[field.control_point]);
        }
        OperatorKind::MaintainDistance {
            point,
            distance,
            strength,
        } => {
            let center = points[*point].origin();
            let moved = p.position + (center - env.previous_points[*point].origin());
            let offset = moved - center;
            let strength = if *strength == 0.0 {
                1.0
            } else {
                saturate(strength * dt)
            };
            let length = points[*point].basis().inverse().apply(offset).length();
            if length > 0.0 {
                let target = moved + offset * (strength * (distance / length - 1.0));
                p.position = p.position.lerp(target, weight);
            }
        }
        OperatorKind::MaintainBetween { start, end } => {
            let (a, b) = (points[*start].origin(), points[*end].origin());
            let old = env.previous_points[*start].origin();
            let line = env.previous_points[*end].origin() - old;
            if (b - a).length_squared() > 1.42e-14 && line.length_squared() > 1.42e-14 {
                let direction = line.normalized();
                let along = (p.position - old).dot(direction);
                let target = a.lerp(b, saturate(along / line.length()))
                    + (p.position - old - direction * along);
                p.position = p.position.lerp(target, weight);
            }
        }
        OperatorKind::ReduceMovement {
            point,
            inner,
            outer,
            reduction,
            reduction_delta,
        } => {
            let distance = (p.position - points[*point].origin()).length();
            let s = saturate((distance - inner) / (outer - inner));
            p.velocity *= 1.0 - saturate((reduction + s * reduction_delta) * dt) * weight;
        }
        OperatorKind::CollisionPlane {
            normal,
            distance,
            point,
            response,
        } => {
            let (mut normal, mut distance) = (*normal, *distance);
            if response.flags & 1 != 0 {
                normal = points[*point].basis().apply(normal);
                distance = normal.dot(points[*point].origin());
            }
            if response.flags & 4 != 0 {
                let length = normal.length();
                if length <= 0.0 || !length.is_finite() {
                    return;
                }
                normal = normal / length;
                distance = distance / length + p.size.abs() * 0.5;
            }
            let height = p.position.dot(normal);
            let approach = p.velocity.dot(normal);
            let touching = response.flags & 4 != 0 && height == distance && approach < 0.0;
            if height < distance || touching {
                let approach = if response.flags & 4 != 0 {
                    approach.min(0.0)
                } else {
                    approach
                };
                respond(response, p, normal, height - distance, approach);
            }
        }
        OperatorKind::CollisionSphere {
            center,
            radius,
            point,
            response,
        } => {
            let center = if response.flags & 1 != 0 {
                points[*point].origin()
            } else {
                *center
            };
            let offset = p.position - center;
            let distance = offset.length();
            let normal = if distance > 0.0 {
                offset / distance
            } else if p.velocity == V3::ZERO {
                V3::ONE
            } else {
                -p.velocity.normalized()
            };
            let mut approach = normal.dot(p.velocity);
            let mut reach = *radius;
            if response.flags & 4 != 0 {
                reach = radius.abs() + p.size.abs() * 0.5;
                approach = approach.min(0.0);
            }
            let touching = response.flags & 4 != 0 && distance == reach && approach < 0.0;
            if distance < reach || touching {
                respond(response, p, normal, distance - reach, approach);
            }
        }
        OperatorKind::Remap(field) => {
            field.apply(p, env, points, false, blend.map(|_| weight));
        }
        OperatorKind::Inherit(field) => {
            if let Some(parent) = env.parent.as_ref().filter(|parent| parent.lifetime > 0.0) {
                field.apply(p, parent, false);
            }
        }
        OperatorKind::Boids(_)
        | OperatorKind::CollisionBounds(_)
        | OperatorKind::CollisionQuad(_)
        | OperatorKind::CollisionModel { .. }
        | OperatorKind::CollisionModelStatic { .. }
        | OperatorKind::MovementPath(_)
        | OperatorKind::ForcePath(_)
        | OperatorKind::RestorePathVelocity(_)
        | OperatorKind::AddPathVelocity(_) => {}
    }
}

fn turbulence(field: &Turbulence, p: &mut Particle, weight: f32, env: &Env) {
    let u = p.birth_u;
    let phase = env.frame.time * field.time_scale + u * (field.phase.1 - field.phase.0);
    let gain = env.dt * mix(field.speed, u) * env.level(&field.audio) * weight;
    let [x, y, z] = ((p.position + V3::splat(phase)) * field.scale).0;
    let samples = [(x, y, z), (z, x, y), (y, z, x)];
    for (axis, (a, b, c)) in samples.into_iter().enumerate() {
        if field.mask[axis] != 0.0 {
            p.velocity[axis] += gain * field.mask[axis] * simplex3(a, b, c);
        }
    }
}

fn attract(field: &Attract, p: &mut Particle, weight: f32, env: &Env, center: V3) {
    let delta = p.position - center;
    let distance = delta.length();
    if distance > f32::MIN_POSITIVE && distance < field.threshold {
        let mut force = env.dt * field.scale * (1.0 - distance / field.threshold);
        if field.flags & 2 != 0 {
            force = force.min(distance);
        }
        p.velocity -= delta * (force * weight / distance);
    }
    if field.flags & 1 != 0 {
        let start = p.previous_position;
        let path = p.position - start;
        let length = path.length_squared();
        let along = if length > 0.0 {
            saturate((center - start).dot(path) / length)
        } else {
            0.0
        };
        if (start + path * along - center).length_squared() < field.delete_threshold_squared {
            p.age = p.lifetime;
        }
    }
}

fn ray_attract(field: &Attract, p: &mut Particle, weight: f32, env: &Env) {
    let Some((origin, direction)) = env.cursor_ray() else {
        return;
    };
    if field.max_downward_speed > 0.0 && p.velocity[1] <= -field.max_downward_speed {
        return;
    }
    let split = |point: V3| {
        let offset = point - origin;
        let along = direction.dot(offset);
        return (along, offset - direction * along);
    };
    let (along, across) = split(p.position);
    if field.flags & 1 != 0 {
        let (old_along, old_across) = split(p.previous_position);
        let segment = across - old_across;
        let squared = segment.length_squared();
        let mut fraction = if squared > 0.0 {
            saturate(-segment.dot(old_across) / squared)
        } else {
            0.0
        };
        let change = along - old_along;
        if change * fraction + old_along < 0.0 && change != 0.0 {
            fraction = -old_along / change;
        }
        let closest = segment * fraction + old_across;
        if old_along.max(along) >= 0.0 && closest.length_squared() <= field.delete_threshold_squared
        {
            p.age = p.lifetime;
        }
    }
    let distance = across.length();
    if along < 0.0 || distance >= field.threshold {
        return;
    }
    let falloff = 1.0 - distance / field.threshold;
    let mut force = env.dt * field.scale * falloff;
    if field.flags & 2 != 0 {
        force = force.min(distance);
    }
    let pull = across.normalized() * force;
    p.velocity[0] -= pull[0] * weight;
    p.velocity[1] += (env.dt * field.lift * falloff - pull[1]) * weight;
}

fn vortex_ring(field: &Vortex, ring: &Ring, p: &mut Particle, weight: f32, env: &Env, at: &M4) {
    let dt = env.dt;
    let center = at.origin();
    let axis = at.basis().apply(field.axis).normalized();
    let offset = p.position - center;
    let height = if field.flags & 1 != 0 {
        axis * offset.dot(axis)
    } else {
        V3::ZERO
    };
    let radial = offset - height;
    let radius = radial.length();
    let (mut s, mut pull) = (
        saturate((radius - field.inner) / (field.outer - field.inner)),
        0.0,
    );
    if field.flags & 4 != 0 {
        let gap = ring.radius - radius;
        s = saturate((gap.abs() - ring.width) / ring.pull_distance);
        if s != 0.0 {
            pull = gap.signum() * (1.0 - s) * ring.pull_force * dt;
        }
    }
    let ahead = p.position + p.velocity * dt - center - height;
    let ahead_length = ahead.length();
    if radius <= 0.0 || ahead_length <= 0.0 {
        return;
    }
    let correction = (radius / ahead_length - 1.0) * ring.center_force / dt + pull;
    let speed = mix((field.speed_inner, field.speed_outer), s) * env.level(&field.audio);
    let swirl = (radial / radius).cross(axis) * (dt * speed);
    p.velocity += (swirl + ahead * correction) * weight;
}

pub fn boids(
    field: &Boids,
    particles: &mut [Particle],
    blend: Option<Blend>,
    capacity: usize,
    turn: usize,
    dt: f32,
) {
    let groups = capacity / 200 + 1;
    let gain = groups as f32 * dt;
    for block in (turn % groups..particles.len().div_ceil(4)).step_by(groups) {
        let slots = block * 4..(block * 4 + 4).min(particles.len());
        let mut next = [V3::ZERO; 4];
        for slot in slots.clone().filter(|slot| particles[*slot].is_live()) {
            let own = &particles[slot];
            let weight = blend.map_or(1.0, |blend| blend.weight(own.age / own.lifetime));
            let target = steer(field, particles, own, gain);
            next[slot - slots.start] = own.velocity.lerp(target, weight);
        }
        for slot in slots.clone() {
            if particles[slot].is_live() {
                particles[slot].velocity = next[slot - slots.start];
            }
        }
    }
}

fn steer(field: &Boids, particles: &[Particle], own: &Particle, gain: f32) -> V3 {
    let (mut separation, mut velocities, mut positions) = (V3::ZERO, V3::ZERO, V3::ZERO);
    let (mut separated, mut neighbors) = (0.0, 0.0);
    for other in particles.iter().filter(|other| other.is_live()) {
        let offset = own.position - other.position;
        let distance = offset.length();
        if distance < field.separation_threshold && distance != 0.0 {
            separation += offset * (field.separation_threshold / distance - 1.0);
            separated += 1.0;
        }
        if distance < field.neighbor_threshold {
            velocities += other.velocity;
            positions += other.position;
            neighbors += 1.0;
        }
    }
    let mut change = V3::ZERO;
    if separated > 0.0 {
        change += separation / separated * field.separation;
    }
    if neighbors > 0.0 {
        change += (velocities / neighbors - own.velocity) * field.alignment;
        change += (positions / neighbors - own.position) * field.cohesion;
    }
    let next = own.velocity + change * gain;
    let speed = next.length();
    let capped = field.flags & 1 != 0 && speed > own.velocity.length().max(field.max_speed);
    return if capped {
        next * (field.max_speed / speed)
    } else {
        next
    };
}

fn respond(response: &Response, p: &mut Particle, normal: V3, depth: f32, approach: f32) {
    if response.flags & 2 != 0 {
        p.angular_velocity = V3::ZERO;
    }
    match response.behavior {
        Behavior::Bounce => {
            p.position -= normal * depth;
            p.velocity += normal * (response.bounce * approach);
        }
        Behavior::Slide => {
            p.position -= normal * depth;
            p.velocity -= normal * approach;
        }
        Behavior::Stop => {
            p.position -= normal * depth;
            p.velocity = V3::ZERO;
        }
        Behavior::Delete => p.age = p.lifetime,
    }
}

pub fn collide_quad(field: &Quad, particles: &mut [Particle], points: &[M4; CONTROL_POINTS]) {
    let response = &field.response;
    let (mut origin, mut normal) = (field.origin, field.normal);
    let (mut forward, mut side) = (field.forward, field.side);
    if response.flags & 1 != 0 {
        let basis = points[field.control_point].basis();
        origin = points[field.control_point].origin();
        normal = basis.apply(normal);
        forward = basis.apply(forward);
        side = basis.apply(side);
    }
    let live = particles.iter_mut().filter(|p| p.is_live());
    if response.flags & 4 == 0 {
        for p in live {
            let offset = p.position - origin;
            let height = offset.dot(normal);
            if height <= 0.0
                && (p.previous_position - origin).dot(normal) > 0.0
                && offset.dot(forward).abs() < field.half_size.1
                && offset.dot(side).abs() < field.half_size.0
            {
                let approach = p.velocity.dot(normal);
                respond(response, p, normal, 1.05 * height, approach);
            }
        }
        return;
    }
    let across = side.cross(normal);
    let determinant = across.dot(forward);
    if determinant == 0.0 || !determinant.is_finite() {
        return;
    }
    let along = across * (field.half_size.1 / determinant);
    let across = normal.cross(forward) * (field.half_size.0 / determinant.abs());
    let corners = [
        origin - along - across,
        origin + along - across,
        origin + along + across,
        origin - along + across,
    ];
    for p in live.filter(|p| p.age < p.lifetime) {
        let start = p.previous_position;
        let motion = p.position - start;
        let radius = p.size.abs() * 0.5;
        if let Some(contact) = swept_contact(start, motion, radius, &corners) {
            respond_to_sweep(response, p, start, motion, contact);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Contact {
    pub(crate) time: f32,
    pub(crate) depth: f32,
    pub(crate) normal: V3,
}

fn respond_to_sweep(response: &Response, p: &mut Particle, start: V3, motion: V3, hit: Contact) {
    let normal = hit.normal;
    if response.flags & 2 != 0 {
        p.angular_velocity = V3::ZERO;
    }
    let touch = start + motion * hit.time + normal * hit.depth;
    match response.behavior {
        Behavior::Bounce | Behavior::Slide => {
            let remaining = motion * (1.0 - hit.time) - normal * hit.depth;
            p.position -= normal * remaining.dot(normal).min(0.0);
            let gain = if response.behavior == Behavior::Bounce {
                response.bounce
            } else {
                -1.0
            };
            p.velocity += normal * (p.velocity.dot(normal).min(0.0) * gain);
        }
        Behavior::Stop => {
            p.position = touch;
            p.velocity = V3::ZERO;
        }
        Behavior::Delete => {
            p.age = p.lifetime;
            p.position = touch;
        }
    }
}

pub(crate) fn swept_contact(start: V3, motion: V3, radius: f32, corners: &[V3]) -> Option<Contact> {
    let face = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
    let face_length = face.length();
    if !(face_length > 0.0 && face_length.is_finite()) {
        return None;
    }
    let normal = face / face_length;
    let height = normal.dot(start - corners[0]);
    let approach = normal.dot(motion);
    if !(height >= 0.0 && approach.min(0.0) + height <= radius) {
        return None;
    }
    let inside = |point: V3| {
        return corners.iter().enumerate().all(|(index, corner)| {
            let next = corners[(index + 1) % corners.len()];
            return (next - *corner).cross(point - *corner).dot(normal) >= 0.0;
        });
    };
    if inside(start) && height <= radius {
        return (approach <= 0.0 && (approach != 0.0 || height != radius)).then_some(Contact {
            time: 0.0,
            depth: radius - height,
            normal,
        });
    }
    let mut closest = V3::splat(f32::INFINITY);
    for index in 0..corners.len() {
        let edge = corners[(index + 1) % corners.len()] - corners[index];
        let along = saturate((start - corners[index]).dot(edge) / edge.length_squared());
        let point = corners[index] + edge * along;
        if (start - point).length_squared() < (start - closest).length_squared() {
            closest = point;
        }
    }
    let gap = (start - closest).length();
    if gap < radius {
        let outward = (start - closest) / gap;
        return (gap > 0.0 && motion.dot(outward) <= 0.0).then_some(Contact {
            time: 0.0,
            depth: radius - gap,
            normal: outward,
        });
    }
    let mut best: Option<Contact> = None;
    let record = |best: &mut Option<Contact>, time: f32, normal: V3| {
        let limit = best.map_or(f32::INFINITY, |current| current.time);
        if (0.0..=1.0).contains(&time) && time < limit {
            *best = Some(Contact {
                time,
                depth: 0.0,
                normal,
            });
        }
    };
    let consider = |best: &mut Option<Contact>, time: f32, point: V3| {
        let separation = start + motion * time - point;
        let length = separation.length();
        record(
            best,
            time,
            if length > 0.0 {
                separation / length
            } else {
                separation
            },
        );
    };
    if approach < 0.0 {
        let time = (height - radius) / -approach;
        if inside(start + motion * time) {
            record(&mut best, time, normal);
        }
    }
    let entry = |offset: V3, path: V3| {
        let a = path.length_squared();
        let b = path.dot(offset);
        let discriminant = b * b - a * (offset.length_squared() - radius * radius);
        return (a > 0.0 && discriminant >= 0.0).then(|| (-b - discriminant.sqrt()) / a);
    };
    if radius > 0.0 {
        for index in 0..corners.len() {
            let corner = corners[index];
            let edge = corners[(index + 1) % corners.len()] - corner;
            if let Some(time) = entry(start - corner, motion) {
                consider(&mut best, time, corner);
            }
            let squared = edge.length_squared();
            let flat = |vector: V3| vector - edge * (vector.dot(edge) / squared);
            if let Some(time) = entry(flat(start - corner), flat(motion)) {
                let along = (start + motion * time - corner).dot(edge) / squared;
                if (0.0..=1.0).contains(&along) {
                    consider(&mut best, time, corner + edge * along);
                }
            }
        }
    }
    return best;
}

pub fn collide_bounds(response: &Response, particles: &mut [Particle], env: &Env) {
    let scene = env.frame.scene_size;
    let object = if env.world { M4::IDENTITY } else { env.matrix };
    if response.flags & 4 != 0 {
        collide_sized_bounds(response, particles, scene, &object);
        return;
    }
    let local = object.inverse();
    let axes = [
        v3(1.0, 0.0, 0.0),
        v3(0.0, 1.0, 0.0),
        v3(-1.0, 0.0, 0.0),
        v3(0.0, -1.0, 0.0),
    ];
    let low = local.point(V3::ZERO);
    let high = local.point(v3(scene[0], scene[1], 0.0));
    let edges: [(V3, f32); 4] = std::array::from_fn(|i| {
        let normal = local.vector(axes[i]);
        return (normal, if i < 2 { low } else { high }.dot(normal));
    });
    for p in particles.iter_mut().filter(|p| p.is_live()) {
        let crossed = edges
            .iter()
            .rev()
            .find(|(normal, distance)| p.position.dot(*normal) < *distance);
        if let Some((normal, distance)) = crossed {
            let depth = p.position.dot(*normal) - distance;
            let approach = p.velocity.dot(*normal);
            respond(response, p, *normal, depth, approach);
        }
    }
}

fn collide_sized_bounds(
    response: &Response,
    particles: &mut [Particle],
    scene: [f32; 2],
    object: &M4,
) {
    let basis = object.basis();
    let determinant = basis.determinant();
    if determinant == 0.0 || !determinant.is_finite() {
        return;
    }
    let inverse = basis.inverse();
    for (axis, extent) in scene.into_iter().enumerate() {
        let row = v3(basis.0[0][axis], basis.0[1][axis], basis.0[2][axis]);
        let shift = object.origin()[axis];
        let direction = inverse.0[axis];
        let half = 0.5 * extent;
        for p in particles.iter_mut().filter(|p| p.is_live()) {
            let radius = p.size.abs() * 0.5 * row.length();
            let along = row.dot(p.position) + shift;
            let inset = radius.min(half);
            let far = extent - inset;
            let clamped = along.min(far).max(inset);
            let speed = p.velocity.dot(row);
            let hits = (along <= inset && speed < 0.0) || (far <= along && speed > 0.0);
            let oversized = half < radius;
            if !hits && !oversized && clamped == along {
                continue;
            }
            let approach = if hits { speed } else { 0.0 };
            respond(response, p, direction, along - clamped, approach);
            if oversized && response.behavior != Behavior::Delete {
                p.velocity -= direction * p.velocity.dot(row);
            }
        }
    }
}
