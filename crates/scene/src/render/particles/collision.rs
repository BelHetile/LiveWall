use std::collections::HashMap;
use std::rc::Rc;

use super::config::{Behavior, Response};
use super::image::BoneShape;
use super::math::{M4, V3, v3};
use super::operators::{self, Contact};
use super::system::Particle;

const EPSILON: f32 = f32::from_bits(0x3500_0000);

#[derive(Debug, Clone, Copy)]
pub struct Capsule {
    pub start: V3,
    pub direction: V3,
    pub length: f32,
    pub radius: f32,
}

#[derive(Debug, Clone)]
pub struct DynamicCollisionModel {
    pub minimum: V3,
    pub maximum: V3,
    pub world: M4,
    pub bones: Vec<M4>,
    pub shapes: Vec<BoneShape>,
}

impl DynamicCollisionModel {
    pub fn new(minimum: V3, maximum: V3, shapes: Vec<BoneShape>) -> Self {
        return Self {
            minimum,
            maximum,
            world: M4::IDENTITY,
            bones: Vec::new(),
            shapes,
        };
    }

    pub fn capsules(&self, space: M4) -> Vec<Capsule> {
        if self.shapes.is_empty() {
            return vec![self.bounds_capsule(space)];
        }
        let mut out = Vec::with_capacity(self.shapes.len());
        for (index, shape) in self.shapes.iter().enumerate() {
            let bone = if index < self.bones.len() {
                self.bones[index]
            } else {
                M4::IDENTITY
            };
            let transform = space.mul(&self.world).mul(&bone).mul(&shape.matrix);
            if shape.size.length_squared() < 0.01 {
                out.push(capsule_from(
                    v3(0.0, 1.0, 0.0),
                    0.0,
                    V3::ZERO,
                    V3::ZERO,
                    transform,
                ));
                continue;
            }
            let segment = segment(shape.size);
            out.push(capsule_from(
                segment.axis,
                segment.half_length,
                segment.radial,
                V3::ZERO,
                transform,
            ));
        }
        return out;
    }

    fn bounds_capsule(&self, space: M4) -> Capsule {
        let half = (self.maximum - self.minimum) * 0.5;
        let segment = segment(half);
        return capsule_from(
            segment.axis,
            segment.half_length,
            segment.radial,
            self.minimum + half,
            space.mul(&self.world),
        );
    }
}

struct Segment {
    axis: V3,
    half_length: f32,
    radial: V3,
}

fn segment(half: V3) -> Segment {
    let (mut major, minor) = if half[1] * half[1] <= half[0] * half[0] {
        (v3(half[0], 0.0, 0.0), v3(0.0, half[1], 0.0))
    } else {
        (v3(0.0, half[1], 0.0), v3(half[0], 0.0, 0.0))
    };
    let mut other = v3(0.0, 0.0, half[2]);
    if half[2] * half[2] > major.length_squared() {
        std::mem::swap(&mut major, &mut other);
    }
    let radial = if other.length_squared() <= minor.length_squared() {
        minor
    } else {
        other
    };
    let span = major[0] + major[1] + major[2];
    if span == 0.0 || !span.is_finite() {
        return Segment {
            axis: v3(0.0, 1.0, 0.0),
            half_length: 0.0,
            radial: V3::ZERO,
        };
    }
    return Segment {
        axis: major / span,
        half_length: span - (radial[0] + radial[1] + radial[2]),
        radial,
    };
}

fn capsule_from(axis: V3, half_length: f32, radial: V3, center: V3, transform: M4) -> Capsule {
    let start = transform.point(center + axis * -half_length);
    let direction = transform.vector(axis);
    let length = direction.length();
    let end = transform.point(center + axis * half_length);
    let turned_radial = transform.vector(radial);
    return Capsule {
        start,
        direction: if length > 0.0 {
            direction / length
        } else {
            V3::ZERO
        },
        length: (end - start).length(),
        radius: turned_radial.length(),
    };
}

#[derive(Debug, Clone, Copy)]
pub struct Triangle {
    pub a: V3,
    pub ab: V3,
    pub ac: V3,
    pub normal: V3,
    pub minimum: V3,
    pub maximum: V3,
}

#[derive(Debug, Clone, Copy)]
pub struct StaticNode {
    pub minimum: V3,
    pub maximum: V3,
    pub start: usize,
    pub count: usize,
    pub right: usize,
}

#[derive(Debug, Clone)]
pub struct StaticGeometry {
    pub triangles: Vec<Triangle>,
    pub nodes: Vec<StaticNode>,
}

#[derive(Debug, Clone)]
pub struct StaticCollisionModel {
    pub world: M4,
    pub geometry: Rc<StaticGeometry>,
}

impl StaticCollisionModel {
    pub fn with_world(&self, world: M4) -> Self {
        return Self {
            world,
            geometry: Rc::clone(&self.geometry),
        };
    }

    pub fn from_triangles(triangles: Vec<[V3; 3]>) -> Self {
        let mut valid = Vec::new();
        for corners in triangles {
            let [a, b, c] = corners;
            let normal = (b - a).cross(c - a);
            if !(a.is_finite() && b.is_finite() && c.is_finite()) || normal == V3::ZERO {
                continue;
            }
            valid.push(Triangle {
                a,
                ab: b - a,
                ac: c - a,
                normal,
                minimum: v3(
                    a[0].min(b[0]).min(c[0]),
                    a[1].min(b[1]).min(c[1]),
                    a[2].min(b[2]).min(c[2]),
                ),
                maximum: v3(
                    a[0].max(b[0]).max(c[0]),
                    a[1].max(b[1]).max(c[1]),
                    a[2].max(b[2]).max(c[2]),
                ),
            });
        }
        let mut nodes = Vec::new();
        let count = valid.len();
        if count != 0 {
            split(&mut valid, 0, count, &mut nodes);
        }
        return Self {
            world: M4::IDENTITY,
            geometry: Rc::new(StaticGeometry {
                triangles: valid,
                nodes,
            }),
        };
    }

    pub fn for_each_triangle(&self, minimum: V3, maximum: V3, mut body: impl FnMut(&Triangle)) {
        let mut pending = Vec::new();
        if !self.geometry.nodes.is_empty() {
            pending.push(0usize);
        }
        while let Some(index) = pending.pop() {
            let node = &self.geometry.nodes[index];
            if !all_le(node.minimum, maximum) || !all_le(minimum, node.maximum) {
                continue;
            }
            if node.right != 0 {
                pending.push(node.right);
                pending.push(index + 1);
                continue;
            }
            for triangle in &self.geometry.triangles[node.start..node.start + node.count] {
                if all_le(triangle.minimum, maximum) && all_le(minimum, triangle.maximum) {
                    body(triangle);
                }
            }
        }
    }
}

fn all_le(a: V3, b: V3) -> bool {
    return a[0] <= b[0] && a[1] <= b[1] && a[2] <= b[2];
}

fn split(triangles: &mut [Triangle], start: usize, end: usize, nodes: &mut Vec<StaticNode>) {
    let mut minimum = V3::splat(f32::INFINITY);
    let mut maximum = V3::splat(f32::NEG_INFINITY);
    for triangle in &triangles[start..end] {
        minimum = v3(
            minimum[0].min(triangle.minimum[0]),
            minimum[1].min(triangle.minimum[1]),
            minimum[2].min(triangle.minimum[2]),
        );
        maximum = v3(
            maximum[0].max(triangle.maximum[0]),
            maximum[1].max(triangle.maximum[1]),
            maximum[2].max(triangle.maximum[2]),
        );
    }
    let index = nodes.len();
    nodes.push(StaticNode {
        minimum,
        maximum,
        start,
        count: end - start,
        right: 0,
    });
    if end - start <= 4 {
        return;
    }
    let extent = maximum - minimum;
    let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
        0
    } else if extent[1] >= extent[2] {
        1
    } else {
        2
    };
    triangles[start..end].sort_by(|a, b| {
        return (a.minimum[axis] + a.maximum[axis]).total_cmp(&(b.minimum[axis] + b.maximum[axis]));
    });
    let middle = start + (end - start) / 2;
    split(triangles, start, middle, nodes);
    let right = nodes.len();
    split(triangles, middle, end, nodes);
    nodes[index].right = right;
}

fn finite(value: V3) -> bool {
    return value.is_finite();
}

pub fn apply_dynamic(
    response: &Response,
    particles: &mut [Particle],
    model: &DynamicCollisionModel,
    object_matrix: M4,
    world_space: bool,
    scene_frame: u32,
    high_water: usize,
) {
    let sized = response.flags & 4 != 0;
    let space = if world_space {
        M4::IDENTITY
    } else {
        object_matrix.inverse()
    };
    let capsules: Vec<Capsule> = model
        .capsules(space)
        .into_iter()
        .filter(|capsule| !sized || capsule.length != 0.0 || capsule.radius != 0.0)
        .collect();
    if capsules.is_empty() {
        return;
    }
    let groups = high_water / 10000 + 1;
    let start = (scene_frame as usize % groups) * 4;
    let stride = groups * 4;
    let mut slot = start;
    while slot < high_water {
        for index in slot..(slot + 4).min(high_water).min(particles.len()) {
            if !particles[index].is_live() {
                continue;
            }
            let position = particles[index].position;
            let velocity = particles[index].velocity;
            let size = particles[index].size;
            let mut contact: Option<(V3, f32, f32)> = None;
            for capsule in &capsules {
                let direction = if sized && capsule.length == 0.0 {
                    v3(1.0, 0.0, 0.0)
                } else {
                    capsule.direction
                };
                let along = (position - capsule.start)
                    .dot(direction)
                    .clamp(0.0, capsule.length);
                let offset = position - (capsule.start + direction * along);
                let distance_squared = offset.length_squared();
                let distance = distance_squared.sqrt();
                let mut normal = offset * (1.0 / if distance == 0.0 { 1.0 } else { distance });
                if distance_squared == 0.0 {
                    let side = if direction[0].abs() <= direction[2].abs() {
                        v3(0.0, -direction[2], direction[1])
                    } else {
                        v3(-direction[1], direction[0], 0.0)
                    };
                    let length = side.length();
                    normal = if length > 0.0 { side / length } else { side };
                }
                if !sized {
                    if distance_squared.is_nan()
                        || distance_squared >= capsule.radius * capsule.radius
                    {
                        continue;
                    }
                    contact = Some((normal, distance - capsule.radius, velocity.dot(normal)));
                    continue;
                }
                let reach = capsule.radius + size.abs() * 0.5;
                let approach = normal.dot(velocity);
                if !(distance_squared < reach * reach
                    || (distance_squared == reach * reach && approach < 0.0))
                {
                    continue;
                }
                contact = Some((normal, distance - reach, approach.min(0.0)));
            }
            if let Some((normal, depth, approach)) = contact {
                respond_dynamic(response, &mut particles[index], normal, depth, approach);
            }
        }
        slot += stride;
    }
}

fn respond_dynamic(
    response: &Response,
    particle: &mut Particle,
    normal: V3,
    depth: f32,
    approach: f32,
) {
    match response.behavior {
        Behavior::Bounce => {
            particle.position -= normal * depth;
            particle.velocity += normal * (response.bounce * approach);
        }
        Behavior::Slide => {
            particle.position -= normal * depth;
            particle.velocity -= normal * approach;
        }
        Behavior::Stop => {
            particle.position -= normal * depth;
            particle.velocity = V3::ZERO;
        }
        Behavior::Delete => particle.age = particle.lifetime,
    }
}

pub fn apply_static(
    response: &Response,
    particles: &mut [Particle],
    model: Option<&StaticCollisionModel>,
    object_matrix: M4,
    world_space: bool,
    precision: f32,
    operator_index: usize,
    dt: f32,
    phase_map: &mut HashMap<usize, f32>,
    static_start: &mut [V3],
    marks: &[bool],
    high_water: usize,
    capacity: usize,
) {
    if particles[..high_water.min(particles.len())]
        .iter()
        .all(|particle| !particle.is_live())
    {
        return;
    }
    let precise = precision != 0.0;
    let mut window = (0usize, high_water, high_water.max(1));
    let mut marked_active = false;
    if precise {
        if dt <= 0.0 {
            return;
        }
        if precision <= dt {
            phase_map.insert(operator_index, 0.0);
        } else {
            let padded = (capacity + 3) & !3;
            let chunks = (padded >> 2).min(32);
            let previous = *phase_map.get(&operator_index).unwrap_or(&0.0);
            let mut phase = dt / precision + previous;
            let wrapped = phase >= 1.0;
            if wrapped {
                phase -= 1.0;
            }
            phase_map.insert(operator_index, phase);
            let first = (chunks as f32 * previous) as usize;
            let last = (chunks as f32 * phase) as usize + if wrapped { chunks } else { 0 };
            window = (
                first * 4,
                last.saturating_sub(first) * 4,
                if chunks < 32 { padded } else { 128 },
            );
            let any_mark = marks.iter().any(|mark| *mark);
            if !any_mark && (window.1 == 0 || !(window.0 < high_water || window.2 < last * 4)) {
                return;
            }
            marked_active = window.1 != window.2 && !marks.is_empty();
        }
    }
    let stride = window.2.max(1);
    let tested = |slot: usize| -> bool {
        let offset = (slot as isize - window.0 as isize).rem_euclid(stride as isize);
        return (window.1 != 0 && offset < window.1 as isize)
            || (marked_active && marks.get(slot).copied().unwrap_or(false));
    };
    let limit = high_water.min(particles.len());
    if let Some(model) = model {
        collide_static(
            &mut particles[..limit],
            model,
            response,
            object_matrix,
            world_space,
            precise,
            static_start,
            &tested,
        );
    }
    if precise {
        let len = high_water.min(particles.len()).min(static_start.len());
        for slot in 0..len {
            if tested(slot) {
                static_start[slot] = particles[slot].position;
            }
        }
    }
}

fn respond_sweep(
    response: &Response,
    particle: &mut Particle,
    start: V3,
    motion: V3,
    contact: Contact,
    push: V3,
) {
    let normal = contact.normal;
    if response.flags & 2 != 0 {
        particle.angular_velocity = V3::ZERO;
    }
    match response.behavior {
        Behavior::Bounce | Behavior::Slide => {
            let remaining = motion * (1.0 - contact.time) - normal * contact.depth;
            particle.position -= push * remaining.dot(normal).min(0.0);
            let gain = if response.behavior == Behavior::Bounce {
                response.bounce
            } else {
                -1.0
            };
            particle.velocity += push * (particle.velocity.dot(normal).min(0.0) * gain);
        }
        Behavior::Stop => {
            particle.position = start + motion * contact.time + normal * contact.depth;
            particle.velocity = V3::ZERO;
        }
        Behavior::Delete => {
            particle.age = particle.lifetime;
            particle.position = start + motion * contact.time + normal * contact.depth;
        }
    }
}

fn collide_static(
    particles: &mut [Particle],
    model: &StaticCollisionModel,
    response: &Response,
    object_matrix: M4,
    world_space: bool,
    precise: bool,
    static_start: &[V3],
    tested: &impl Fn(usize) -> bool,
) {
    let system = if world_space {
        M4::IDENTITY
    } else {
        object_matrix
    };
    let model_linear = model.world.basis();
    let system_linear = system.basis();
    let model_determinant = model_linear.determinant();
    let system_determinant = system_linear.determinant();
    if model.geometry.triangles.is_empty()
        || model_determinant == 0.0
        || !model_determinant.is_finite()
        || system_determinant == 0.0
        || !system_determinant.is_finite()
    {
        return;
    }
    let to_local = model.world.inverse().mul(&system);
    let from_local = system.inverse().mul(&model.world);
    let to_local_linear = to_local.basis();
    let stretch = (to_local_linear.0[0].length_squared()
        + to_local_linear.0[1].length_squared()
        + to_local_linear.0[2].length_squared())
    .sqrt();
    let model_inverse_transpose = model_linear.inverse();
    let world_to_system = system_linear.inverse();
    let metric = |value: V3| -> V3 {
        return world_to_system.apply(world_to_system.apply_transposed(value));
    };
    for slot in 0..particles.len() {
        if !particles[slot].is_live()
            || particles[slot].lifetime <= particles[slot].age
            || !tested(slot)
        {
            continue;
        }
        let start = if precise {
            static_start
                .get(slot)
                .copied()
                .unwrap_or(particles[slot].position)
        } else {
            particles[slot].previous_position
        };
        let end = particles[slot].position;
        if start == end {
            continue;
        }
        let motion = end - start;
        let origin = to_local.point(start);
        let direction = to_local.vector(motion);
        let low = v3(
            origin[0].min(origin[0] + direction[0]),
            origin[1].min(origin[1] + direction[1]),
            origin[2].min(origin[2] + direction[2]),
        );
        let high = v3(
            origin[0].max(origin[0] + direction[0]),
            origin[1].max(origin[1] + direction[1]),
            origin[2].max(origin[2] + direction[2]),
        );
        if response.flags & 4 == 0 {
            if !finite(origin)
                || !finite(direction)
                || direction == V3::ZERO
                || !low.is_finite()
                || !high.is_finite()
            {
                continue;
            }
            let mut nearest = 1.0f32;
            let mut hit: Option<V3> = None;
            let margin = (low[0]
                .abs()
                .max(low[1].abs())
                .max(low[2].abs())
                .max(high[0].abs().max(high[1].abs()).max(high[2].abs()))
                + 1.0)
                * 1e-4;
            model.for_each_triangle(
                low - V3::splat(margin),
                high + V3::splat(margin),
                |triangle| {
                    let (first, second, normal) = if model_determinant < 0.0 {
                        (triangle.ac, triangle.ab, -triangle.normal)
                    } else {
                        (triangle.ab, triangle.ac, triangle.normal)
                    };
                    let across = direction.cross(second);
                    let determinant = across.dot(first);
                    if !(determinant > 0.0 && determinant.is_finite()) {
                        return;
                    }
                    let slack = determinant * EPSILON;
                    let offset = origin - triangle.a;
                    let u = offset.dot(across);
                    if !(u >= -slack && u <= slack + determinant) {
                        return;
                    }
                    let turned = offset.cross(first);
                    let v = direction.dot(turned);
                    if !(v >= -slack && u + v <= slack + determinant) {
                        return;
                    }
                    let time = second.dot(turned) / determinant;
                    let clamped = time.clamp(0.0, 1.0);
                    if !(time >= -EPSILON && time <= f32::from_bits(0x3F80_0004))
                        || clamped > nearest
                    {
                        return;
                    }
                    nearest = clamped;
                    hit = Some(normal);
                },
            );
            let Some(hit) = hit else {
                continue;
            };
            let particle = &mut particles[slot];
            match response.behavior {
                Behavior::Bounce | Behavior::Slide => {
                    let length = hit.length();
                    let local = if length > 0.0 { hit / length } else { hit };
                    let turned = model_inverse_transpose.apply_transposed(local);
                    let turned_length = turned.length();
                    let normal = if turned_length > 0.0 {
                        turned / turned_length
                    } else {
                        turned
                    };
                    let push = world_to_system.apply(normal);
                    particle.position =
                        end - push * (normal.dot(system_linear.apply(motion)) * (1.0 - nearest));
                    let approach = system_linear.apply(particle.velocity).dot(normal).min(0.0);
                    let gain = if response.behavior == Behavior::Bounce {
                        response.bounce
                    } else {
                        -1.0
                    };
                    particle.velocity += push * (approach * gain);
                }
                Behavior::Stop => {
                    particle.position = start + motion * nearest;
                    particle.velocity = V3::ZERO;
                }
                Behavior::Delete => {
                    particle.age = particle.lifetime;
                    particle.position = start + motion * nearest;
                }
            }
            if response.flags & 2 != 0 {
                particle.angular_velocity = V3::ZERO;
            }
            continue;
        }
        let radius = particles[slot].size.abs() * 0.5;
        let mut best: Option<Contact> = None;
        let test_minimum = low - V3::splat(radius * stretch);
        let test_maximum = high + V3::splat(radius * stretch);
        model.for_each_triangle(test_minimum, test_maximum, |triangle| {
            let a = from_local.point(triangle.a);
            let b = from_local.point(triangle.a + triangle.ab);
            let c = from_local.point(triangle.a + triangle.ac);
            let corners = if system_determinant < 0.0 {
                [a, c, b]
            } else {
                [a, b, c]
            };
            let Some(contact) = operators::swept_contact(start, motion, radius, &corners) else {
                return;
            };
            let better = match best {
                None => true,
                Some(current) => {
                    contact.time < current.time
                        || (contact.time == 0.0
                            && current.time == 0.0
                            && contact.depth > current.depth)
                }
            };
            if better {
                best = Some(contact);
            }
        });
        if let Some(contact) = best {
            let turned = metric(contact.normal);
            let along = contact.normal.dot(turned);
            let push = if along > 0.0 {
                turned / along
            } else {
                contact.normal
            };
            let particle = &mut particles[slot];
            respond_sweep(response, particle, start, motion, contact, push);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::particles::config::Response;
    use crate::render::particles::math::v3;
    use crate::render::particles::system::Particle;

    fn particle(position: V3) -> Particle {
        let mut p = Particle::EMPTY;
        p.lifetime = 10.0;
        p.position = position;
        p.previous_position = position;
        p.size = 4.0;
        return p;
    }

    fn response(behavior: Behavior, flags: i32) -> Response {
        return Response {
            bounce: -1.5,
            flags,
            behavior,
        };
    }

    #[test]
    fn bounds_become_a_capsule_along_the_longest_axis() {
        let model = DynamicCollisionModel::new(v3(-1.0, -1.0, -1.0), v3(1.0, 3.0, 1.0), Vec::new());
        let capsule = model.capsules(M4::IDENTITY)[0];
        assert!((capsule.start - V3::ZERO).length() < 1e-5);
        assert!((capsule.direction - v3(0.0, 1.0, 0.0)).length() < 1e-5);
        assert!((capsule.length - 2.0).abs() < 1e-5);
        assert!((capsule.radius - 1.0).abs() < 1e-5);
    }

    #[test]
    fn model_capsule_pushes_and_bounces_particles() {
        let model = DynamicCollisionModel::new(v3(-1.0, -1.0, -1.0), v3(1.0, 3.0, 1.0), Vec::new());
        let mut particles = vec![particle(v3(0.5, 1.0, 0.0))];
        particles[0].velocity = v3(-1.0, 2.0, 0.0);
        apply_dynamic(
            &response(Behavior::Bounce, 0),
            &mut particles,
            &model,
            M4::IDENTITY,
            false,
            0,
            1,
        );
        assert!((particles[0].position - v3(1.0, 1.0, 0.0)).length() < 1e-5);
        assert!((particles[0].velocity - v3(0.5, 2.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn static_floor_stops_a_falling_particle() {
        let model = StaticCollisionModel::from_triangles(vec![
            [v3(-1.0, 0.0, -1.0), v3(-1.0, 0.0, 1.0), v3(1.0, 0.0, 1.0)],
            [v3(-1.0, 0.0, -1.0), v3(1.0, 0.0, 1.0), v3(1.0, 0.0, -1.0)],
        ]);
        let mut particles = vec![particle(v3(0.5, 1.0, 0.0))];
        particles[0].previous_position = v3(0.5, 1.0, 0.0);
        particles[0].position = v3(0.5, -1.0, 0.0);
        particles[0].velocity = v3(1.0, -8.0, 0.0);
        let mut phases = HashMap::new();
        let mut starts = vec![V3::ZERO; 1];
        apply_static(
            &response(Behavior::Stop, 0),
            &mut particles,
            Some(&model),
            M4::IDENTITY,
            true,
            0.0,
            0,
            0.25,
            &mut phases,
            &mut starts,
            &[],
            1,
            1,
        );
        assert!((particles[0].position - v3(0.5, 0.0, 0.0)).length() < 1e-5);
        assert_eq!(particles[0].velocity, V3::ZERO);
    }

    #[test]
    fn dynamic_model_groups_follow_the_scene_frame() {
        let model = DynamicCollisionModel::new(v3(-1.0, -1.0, -1.0), v3(1.0, 3.0, 1.0), Vec::new());
        let mut particles = (0..10004)
            .map(|_| particle(v3(0.5, 1.0, 0.0)))
            .collect::<Vec<_>>();
        apply_dynamic(
            &response(Behavior::Delete, 0),
            &mut particles,
            &model,
            M4::IDENTITY,
            false,
            1,
            10004,
        );
        let deleted = particles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.age == p.lifetime)
            .count();
        assert_eq!(deleted, 5000);
        assert!(
            particles
                .iter()
                .enumerate()
                .all(|(i, p)| (p.age == p.lifetime) == (i / 4 % 2 == 1))
        );
    }
}
