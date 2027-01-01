mod emit;
mod events;
mod movement;
mod state;
mod step;

pub use self::state::Particle;

use std::collections::HashMap;
use std::rc::Rc;

use super::ParticleHandles;
use super::config::{
    CONTROL_POINTS, Config, Initializer, OperatorKind, Ramp, RendererKind, Spread, Trigger,
};
use super::math::{M4, Rng, V3, hsv_to_rgb, rgb_to_hsv, saturate, v3};

use self::emit::bulk_start;
use self::state::{Birth, EmitterState, Event, EventGroup, MovementPathState, Sequence};

const FROZEN: i32 = 0x10000;
const FOLLOWS_CURSOR: i32 = 1;
const WORLD_POINT: i32 = 2;
const COPIES_PARENT: i32 = 4;
const COPIES_RAW: i32 = 8;
const SPECIAL_POINT: i32 = FROZEN | FOLLOWS_CURSOR | COPIES_PARENT;

#[derive(Debug, Clone)]
pub struct Frame {
    pub time: f32,
    pub step: f32,
    pub previous_step: f32,
    pub cursor: Option<[f32; 2]>,
    pub view_projection: M4,
    pub matrix: M4,
    pub layer_origin: V3,
    pub time_of_day: f32,
    pub spectrum: [[f32; 16]; 2],
    pub camera_eye: V3,
    pub scene_size: [f32; 2],
    pub handles: Rc<ParticleHandles>,
    pub frametime: Option<f32>,
    pub scene_index: u32,
}

impl Default for Frame {
    fn default() -> Self {
        return Self {
            time: 0.0,
            step: 0.0,
            previous_step: 1.0 / 30.0,
            cursor: None,
            view_projection: M4::IDENTITY,
            matrix: M4::IDENTITY,
            layer_origin: V3::ZERO,
            time_of_day: 0.0,
            spectrum: [[0.0; 16]; 2],
            camera_eye: V3::ZERO,
            scene_size: [0.0; 2],
            handles: Rc::new(ParticleHandles::default()),
            frametime: None,
            scene_index: 0,
        };
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    pub rate: f32,
    pub count: f32,
    pub density: f32,
    pub lifetime: f32,
    pub size: f32,
    pub speed: f32,
    pub alpha: f32,
    pub color: Option<V3>,
    pub brightness: f32,
    pub point_offsets: [Option<V3>; CONTROL_POINTS],
    pub point_angles: [Option<V3>; CONTROL_POINTS],
}

impl Default for Instance {
    fn default() -> Self {
        return Self {
            rate: 1.0,
            count: 1.0,
            density: 1.0,
            lifetime: 1.0,
            size: 1.0,
            speed: 1.0,
            alpha: 1.0,
            color: None,
            brightness: 1.0,
            point_offsets: [None; CONTROL_POINTS],
            point_angles: [None; CONTROL_POINTS],
        };
    }
}

impl Instance {
    pub fn set(&mut self, field: &str, value: V3, hdr: bool) {
        let positive = value[0].max(0.0);
        match field {
            "rate" => self.rate = value[0].max(0.01),
            "count" => self.count = positive,
            "lifetime" => self.lifetime = positive,
            "size" => self.size = positive,
            "speed" => self.speed = positive,
            "alpha" => self.alpha = value[0],
            "brightness" if hdr => self.brightness = positive,
            "colorn" => self.color = Some(value),
            "color" => self.color = Some(value / 255.0),
            _ => {
                let (slots, index) = match field.strip_prefix("controlpointangle") {
                    Some(index) => (&mut self.point_angles, index),
                    None => (
                        &mut self.point_offsets,
                        field.strip_prefix("controlpoint").unwrap_or_default(),
                    ),
                };
                if let Some(slot) = index.parse().ok().and_then(|i: usize| slots.get_mut(i)) {
                    *slot = Some(value);
                }
            }
        }
    }

    pub fn fields(&self, config: &Config) -> HashMap<String, Vec<f32>> {
        let color = self.color.unwrap_or_else(|| config.reference_color());
        let mut out: HashMap<String, Vec<f32>> = [
            ("rate", self.rate),
            ("count", self.count),
            ("lifetime", self.lifetime),
            ("size", self.size),
            ("speed", self.speed),
            ("alpha", self.alpha),
            ("brightness", self.brightness),
        ]
        .map(|(name, value)| (name.to_owned(), vec![value]))
        .into();
        out.insert("colorn".to_owned(), color.0.to_vec());
        for (index, point) in config.control_points.iter().enumerate() {
            let offset = self.point_offsets[index].unwrap_or(point.offset);
            let angles = self.point_angles[index].unwrap_or(V3::ZERO);
            out.insert(format!("controlpoint{index}"), offset.0.to_vec());
            out.insert(format!("controlpointangle{index}"), angles.0.to_vec());
        }
        return out;
    }

    fn for_child(&self) -> Self {
        return Self {
            point_offsets: [None; CONTROL_POINTS],
            point_angles: [None; CONTROL_POINTS],
            ..self.clone()
        };
    }
}

#[derive(Debug, Clone, Copy)]
struct Parent {
    points: [M4; CONTROL_POINTS],
    count: usize,
    matrix: M4,
    world: bool,
}

impl Parent {
    const NONE: Self = Self {
        points: [M4::IDENTITY; CONTROL_POINTS],
        count: 0,
        matrix: M4::IDENTITY,
        world: false,
    };
}

#[derive(Debug)]
pub struct System {
    config: Rc<Config>,
    instance: Instance,
    scripted: bool,
    tinted: bool,
    root_tinted: bool,
    birth_colors: Vec<Option<Spread<V3>>>,
    color_changes: Vec<Option<OperatorKind>>,
    transform: M4,
    matrix: M4,
    bulk_start: Option<usize>,
    particles: Vec<Particle>,
    live: usize,
    free_hint: usize,
    high_water: usize,
    oldest: Option<u32>,
    newest: Option<u32>,
    emitters: Vec<EmitterState>,
    sequences: Vec<Sequence>,
    children: Vec<System>,
    events: Vec<EventGroup>,
    groups: Vec<usize>,
    pending: Vec<Event>,
    records_births: bool,
    points: [M4; CONTROL_POINTS],
    point_bases: [M4; CONTROL_POINTS],
    previous_points: [M4; CONTROL_POINTS],
    trail_segments: usize,
    trail_interval: f32,
    trail_timer: f32,
    trail_points: Vec<V3>,
    boids_turn: usize,
    running_time: f32,
    object_time: f32,
    parent_slot: Option<usize>,
    parent_sample: Option<Particle>,
    followers: HashMap<usize, usize>,
    paused: bool,
    movement_path_states: Vec<Option<MovementPathState>>,
    first_movement_path: Option<usize>,
    static_collision_start: Vec<V3>,
    static_collision_phase: HashMap<usize, f32>,
    static_collision_marks: Vec<bool>,
    keeps_static_start: bool,
    stale_images: Vec<usize>,
}

impl System {
    pub fn new(config: Rc<Config>, instance: &Instance, frame: &Frame, rng: &mut Rng) -> Self {
        let birth = Birth {
            instance,
            transform: frame.matrix,
            parent: Parent::NONE,
            parent_slot: None,
            parent_sample: None,
            bulk_start: None,
            root_tinted: None,
            object_time: 0.0,
            paused: false,
            stacked: false,
        };
        return Self::build(config, birth, false, frame, rng);
    }

    fn build(
        config: Rc<Config>,
        birth: Birth,
        scripted: bool,
        frame: &Frame,
        rng: &mut Rng,
    ) -> Self {
        let trail = config
            .renderers
            .iter()
            .find(|renderer| renderer.kind == RendererKind::RopeTrail);
        let trail_segments = trail.map_or(0, |trail| trail.segments);
        let trail_interval = trail.map_or(0.0, |trail| trail.length / trail.segments as f32);
        let mut system = Self {
            instance: birth.instance.clone(),
            scripted,
            tinted: false,
            root_tinted: true,
            birth_colors: Vec::new(),
            color_changes: Vec::new(),
            transform: birth.transform,
            matrix: M4::IDENTITY,
            bulk_start: birth.bulk_start,
            particles: Vec::new(),
            live: 0,
            free_hint: 0,
            high_water: 0,
            oldest: None,
            newest: None,
            emitters: config.emitters.iter().map(EmitterState::new).collect(),
            sequences: config.initializers.iter().map(Sequence::new).collect(),
            children: Vec::new(),
            events: Vec::new(),
            groups: Vec::new(),
            pending: Vec::new(),
            records_births: true,
            points: [M4::IDENTITY; CONTROL_POINTS],
            point_bases: [M4::IDENTITY; CONTROL_POINTS],
            previous_points: [M4::IDENTITY; CONTROL_POINTS],
            trail_segments,
            trail_interval,
            trail_timer: trail_interval,
            trail_points: Vec::new(),
            boids_turn: 0,
            running_time: 0.0,
            object_time: birth.object_time,
            parent_slot: birth.parent_slot,
            parent_sample: birth.parent_sample,
            followers: HashMap::new(),
            paused: birth.paused,
            movement_path_states: config
                .operators
                .iter()
                .map(|item| {
                    return matches!(item.kind, OperatorKind::MovementPath(_))
                        .then(MovementPathState::default);
                })
                .collect(),
            first_movement_path: config
                .operators
                .iter()
                .position(|item| matches!(item.kind, OperatorKind::MovementPath(_))),
            static_collision_start: Vec::new(),
            static_collision_phase: HashMap::new(),
            static_collision_marks: Vec::new(),
            keeps_static_start: config.keeps_static_collision_start(),
            stale_images: Vec::new(),
            config,
        };
        system.place(&birth.parent.matrix, !birth.stacked);
        system.start_points();
        system.update_tint(birth.root_tinted);
        let config = Rc::clone(&system.config);
        let as_parent = system.as_parent();
        let instance = if scripted {
            birth.instance.clone()
        } else {
            birth.instance.for_child()
        };
        for child in &config.children {
            if child.trigger == Trigger::Always {
                let birth = Birth {
                    instance: &instance,
                    transform: M4::placed(child.origin, child.angles, child.scale),
                    parent: as_parent,
                    parent_slot: None,
                    parent_sample: None,
                    bulk_start: bulk_start(child),
                    root_tinted: Some(system.root_tinted),
                    object_time: birth.object_time,
                    paused: birth.paused,
                    stacked: false,
                };
                system.groups.push(system.children.len());
                let built = Self::build(Rc::clone(&child.config), birth, scripted, frame, rng);
                system.children.push(built);
            } else {
                system.groups.push(system.events.len());
                system.events.push(EventGroup::default());
            }
        }
        system.update_points(&birth.parent, frame);
        system.commit_points();
        system.prewarm(&birth.parent, frame, rng);
        return system;
    }

    fn is_world(&self) -> bool {
        return self.config.flags & 1 != 0;
    }

    fn point_count(&self) -> usize {
        return if self.bulk_start.is_some() {
            CONTROL_POINTS
        } else {
            self.config.control_point_count
        };
    }

    fn as_parent(&self) -> Parent {
        return Parent {
            points: self.points,
            count: self.point_count(),
            matrix: self.matrix,
            world: self.is_world(),
        };
    }

    fn place(&mut self, parent: &M4, conditional: bool) {
        self.matrix = if conditional && self.is_world() {
            self.transform
        } else {
            parent.mul(&self.transform)
        };
    }

    fn count_scale(&self) -> f32 {
        return self.scale(0x20, self.instance.count) * self.instance.density;
    }

    fn scale(&self, opt_out: i32, value: f32) -> f32 {
        return if self.config.flags & opt_out == 0 {
            value
        } else {
            1.0
        };
    }

    fn size_scale(&self) -> f32 {
        return self.scale(0x80, self.instance.size);
    }

    fn update_tint(&mut self, root_tinted: Option<bool>) {
        let reference = self.config.reference_color();
        let color = self.instance.color.unwrap_or(V3::ONE);
        self.tinted = root_tinted != Some(false)
            && self.instance.color.is_some()
            && self.config.flags & 8 == 0
            && (color - reference).map(f32::abs).max_element() >= 0.003_529_4;
        self.root_tinted = root_tinted.unwrap_or(self.tinted);
        self.birth_colors = vec![None; self.config.initializers.len()];
        self.color_changes = vec![None; self.config.operators.len()];
        if !self.tinted {
            return;
        }
        let shift = rgb_to_hsv(color) - rgb_to_hsv(reference);
        let recolor = |rgb: V3| {
            let hsv = rgb_to_hsv(rgb) + shift;
            return hsv_to_rgb(v3(hsv[0], saturate(hsv[1]), saturate(hsv[2])));
        };
        for (slot, item) in self.birth_colors.iter_mut().zip(&self.config.initializers) {
            if let Initializer::Color(spread) = item {
                *slot = Some(Spread {
                    min: recolor(spread.min / 255.0) * 255.0,
                    max: recolor(spread.max / 255.0) * 255.0,
                    exponent: spread.exponent,
                });
            }
        }
        for (slot, item) in self.color_changes.iter_mut().zip(&self.config.operators) {
            if let OperatorKind::ColorChange(ramp) = item.kind {
                *slot = Some(OperatorKind::ColorChange(Ramp {
                    start: recolor(ramp.start),
                    end: recolor(ramp.end),
                    ..ramp
                }));
            }
        }
    }

    pub fn set_instance(&mut self, next: &Instance) {
        if self.instance != *next {
            self.use_instance(next, None, &M4::IDENTITY);
        }
    }

    fn use_instance(&mut self, next: &Instance, root_tinted: Option<bool>, parent: &M4) {
        let matrix = self.matrix;
        self.place(parent, true);
        self.instance = next.clone();
        self.update_tint(root_tinted);
        self.apply_point_overrides();
        self.scripted = true;
        let (placed, tinted) = (self.matrix, Some(self.root_tinted));
        let events = self.events.iter_mut().flat_map(|group| {
            return group.active.iter_mut().chain(&mut group.finished);
        });
        for child in self.children.iter_mut().chain(events) {
            child.use_instance(next, tinted, &placed);
        }
        self.matrix = matrix;
    }

    fn start_points(&mut self) {
        for (index, point) in self.config.control_points.iter().enumerate() {
            let (offset, angles) = if point.flags & SPECIAL_POINT == 0 {
                (
                    self.instance.point_offsets[index].unwrap_or(point.offset),
                    self.instance.point_angles[index].unwrap_or(V3::ZERO),
                )
            } else {
                (point.offset, V3::ZERO)
            };
            self.point_bases[index] = M4::placed(offset, angles, V3::ONE);
        }
        self.points = self.point_bases;
        self.previous_points = self.points;
    }

    fn commit_points(&mut self) {
        let count = self.point_count();
        self.previous_points[..count].copy_from_slice(&self.points[..count]);
    }

    fn apply_point_overrides(&mut self) {
        for index in 0..self.point_count() {
            let offset = self.instance.point_offsets[index];
            let angles = self.instance.point_angles[index];
            if self.config.control_points[index].flags & SPECIAL_POINT != 0
                || (offset.is_none() && angles.is_none())
            {
                continue;
            }
            let base = &mut self.point_bases[index];
            if let Some(angles) = angles {
                *base = M4::placed(base.origin(), angles, V3::ONE);
            }
            if let Some(offset) = offset {
                base.set_origin(offset);
            }
            self.points[index] = *base;
            self.update_plain_point(index);
        }
    }

    fn update_plain_point(&mut self, index: usize) {
        let in_world = self.config.control_points[index].flags & WORLD_POINT != 0;
        let base = &self.point_bases[index];
        if self.is_world() {
            if !in_world || index == 0 {
                self.points[index] = self.matrix.mul(base);
            }
        } else if in_world {
            self.points[index] = self.matrix.inverse().mul(base);
        }
    }

    fn update_points(&mut self, parent: &Parent, frame: &Frame) {
        let world = self.is_world();
        for index in 0..self.point_count() {
            let point = self.config.control_points[index];
            if point.flags & FROZEN != 0 {
                continue;
            }
            if point.flags & FOLLOWS_CURSOR != 0 {
                let Some(cursor) = frame.cursor else {
                    continue;
                };
                let clip = v3(2.0 * cursor[0] - 1.0, 1.0 - 2.0 * cursor[1], 0.0);
                let mut at = frame.view_projection.inverse().project(clip);
                at[2] = 0.0;
                if !world {
                    at = self.matrix.inverse().point(at);
                }
                self.points[index] = self.point_bases[index];
                self.points[index].set_origin(at);
            } else if point.flags & COPIES_PARENT != 0 && point.parent < parent.count {
                let source = parent.points[point.parent];
                self.points[index] = if point.flags & COPIES_RAW != 0 || (world && parent.world) {
                    source
                } else if world {
                    parent.matrix.mul(&source)
                } else if parent.world {
                    self.matrix.inverse().mul(&source)
                } else {
                    self.matrix.inverse().mul(&parent.matrix.mul(&source))
                };
            } else if point.flags & COPIES_PARENT != 0
                || self.bulk_start.is_none_or(|start| index < start)
            {
                self.update_plain_point(index);
            }
        }
    }

    fn copy_bulk_points(&mut self, particles: &[Particle], parent: &Parent) {
        let Some(mut target) = self.bulk_start else {
            return;
        };
        let mapping = match (parent.world, self.is_world()) {
            (false, true) => parent.matrix,
            (true, false) => parent.matrix.inverse(),
            _ => M4::IDENTITY,
        };
        for particle in particles.iter().filter(|particle| particle.is_live()) {
            if target >= CONTROL_POINTS {
                break;
            }
            if self.config.control_points[target].flags & SPECIAL_POINT == 0 {
                self.points[target].set_origin(mapping.point(particle.position));
                target += 1;
            }
        }
    }

    pub fn is_playing(&self) -> bool {
        return !self.paused && self.is_alive();
    }

    fn is_alive(&self) -> bool {
        return self.live != 0
            || self.emitters.iter().any(|state| !state.disabled)
            || self.children.iter().any(Self::is_alive)
            || self
                .events
                .iter()
                .any(|group| group.active.iter().any(Self::is_alive));
    }

    fn is_finished(&self) -> bool {
        let emitting = self
            .config
            .emitters
            .iter()
            .zip(&self.emitters)
            .any(|(emitter, state)| {
                return !state.disabled
                    && (state.delay_left > 0.0
                        || state.duration_left > 0.0
                        || emitter.rate * self.count_scale() > 0.0
                        || state.burst_pending
                        || emitter.periodic);
            });
        return self.live == 0
            && !emitting
            && self.children.iter().all(Self::is_finished)
            && self.events.iter().all(|group| group.active.is_empty());
    }

    pub fn visit<'a>(&'a self, model: &M4, f: &mut impl FnMut(&'a Self, &M4)) {
        let own = if self.is_world() {
            M4::IDENTITY
        } else {
            model.mul(&self.transform)
        };
        f(self, &own);
        let below = self.matrix;
        for (index, child) in self.config.children.iter().enumerate() {
            let group = self.groups[index];
            if child.trigger == Trigger::Always {
                self.children[group].visit(&below, f);
            } else {
                for system in &self.events[group].active {
                    system.visit(&below, f);
                }
            }
        }
    }

    pub fn config(&self) -> &Config {
        return &self.config;
    }

    pub fn live_count(&self) -> usize {
        return self.live;
    }

    pub fn live_particles(&self) -> impl Iterator<Item = (usize, &Particle)> {
        return self.particles[..self.high_water]
            .iter()
            .enumerate()
            .filter(|(_, particle)| particle.is_live());
    }

    pub fn by_age(&self) -> impl Iterator<Item = &Particle> {
        let mut next = self.oldest;
        return std::iter::from_fn(move || {
            let particle = &self.particles[next? as usize];
            next = particle.newer;
            return Some(particle);
        });
    }

    pub fn trail(&self, slot: usize) -> impl Iterator<Item = V3> {
        let particle = &self.particles[slot];
        let segments = self.trail_segments;
        let past = (0..particle.trail_count as usize).map(move |back| {
            let ring = (particle.trail_head as usize + segments - back) % segments;
            return self.trail_points[slot * segments + ring];
        });
        return std::iter::once(particle.position).chain(past);
    }

    pub fn trail_progress(&self) -> f32 {
        return if self.trail_interval > 0.0 {
            1.0 - self.trail_timer.max(0.0) / self.trail_interval
        } else {
            1.0
        };
    }
}
