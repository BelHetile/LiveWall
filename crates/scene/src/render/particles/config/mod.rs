mod entry;
mod load;
mod load_operator;

pub use self::entry::Entry;
pub use self::load::ConfigLoader;

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::Value;

use super::image::LayerImage;
use super::math::{V3, hsv_to_rgb, saturate, v3};
use super::path::LayerPath;
use super::remap::{Inherit, Remap};

pub const CONTROL_POINTS: usize = 8;
const MAX_PARTICLES: i32 = 1_000_000;
const MAX_CHILD_INSTANCES: i32 = 1024;
const MAX_DEPTH: usize = 10;
const MAX_SYSTEMS: usize = 256;
const MAX_TRAIL_POINTS: usize = 4_000_000;

pub type Props = BTreeMap<String, Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Sphere,
    Box,
}

#[derive(Debug, Clone)]
pub struct Emitter {
    pub shape: Shape,
    pub origin: V3,
    pub control_point: usize,
    pub directions: V3,
    pub sign: V3,
    pub distance_min: V3,
    pub distance_max: V3,
    pub cone: f32,
    pub speed_min: f32,
    pub speed_max: f32,
    pub rate: f32,
    pub instantaneous: usize,
    pub duration: f32,
    pub delay: f32,
    pub periodic: bool,
    pub one_per_frame: bool,
    pub period_duration: (f32, f32),
    pub period_delay: (f32, f32),
    pub max_per_period: usize,
    pub audio: Audio,
    pub path: Option<LayerPath>,
    pub image: Option<LayerImage>,
}

#[derive(Debug, Clone, Copy)]
pub struct Audio {
    mode: i32,
    exponent: f32,
    low: f32,
    high: f32,
    start: usize,
    end: usize,
}

impl Audio {
    pub fn new(entry: &Entry) -> Self {
        let bounds = entry.vector("audioprocessingbounds", v3(0.8, 1.0, 0.0));
        let band = |key, fallback| (entry.integer(key, fallback) as u32).min(15) as usize;
        let start = band("audioprocessingfrequencystart", 0);
        let end = band("audioprocessingfrequencyend", 1);
        return Self {
            mode: entry.integer("audioprocessingmode", 0),
            exponent: entry.number("audioprocessingexponent", 2.0),
            low: bounds[0],
            high: bounds[1],
            start: start.min(end),
            end: start.max(end),
        };
    }

    pub fn is_on(&self) -> bool {
        return self.mode != 0;
    }

    pub fn level(&self, left: &[f32; 16], right: &[f32; 16]) -> f32 {
        if !self.is_on() {
            return 1.0;
        }
        let loudest = (self.start..=self.end)
            .map(|i| match self.mode {
                1 => left[i],
                2 => right[i],
                _ => left[i].midpoint(right[i]),
            })
            .fold(0.0, f32::max);
        let x = saturate((loudest - self.low) / (self.high - self.low));
        return saturate((x * x * (3.0 - 2.0 * x)).powf(self.exponent));
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Spread<T> {
    pub min: T,
    pub max: T,
    pub exponent: f32,
}

#[derive(Debug, Clone)]
pub struct HsvRandom {
    pub hue_min: f32,
    pub hue_step: f32,
    pub steps: i32,
    pub saturation: (f32, f32),
    pub value: (f32, f32),
}

impl HsvRandom {
    fn new(entry: &Entry) -> Self {
        let hue_min = entry.number("huemin", 0.0);
        let range = entry.number("huemax", 1.0) - hue_min;
        let steps = entry.integer("huesteps", 6).min(1 << 20);
        let hue_step = if steps <= 1 {
            0.0
        } else if (range % 1.0).abs() < 1.0 / 360.0 {
            range / steps as f32
        } else {
            range / (steps - 1) as f32
        };
        return Self {
            hue_min,
            hue_step,
            steps: steps.max(0),
            saturation: (
                entry.number("saturationmin", 0.5),
                entry.number("saturationmax", 1.0),
            ),
            value: (entry.number("valuemin", 0.5), entry.number("valuemax", 1.0)),
        };
    }
}

#[derive(Debug, Clone)]
pub struct TurbulentVelocity {
    pub speed: (f32, f32),
    pub phase: (f32, f32),
    pub time_scale: f32,
    pub scale: f32,
    pub offset: f32,
    pub forward: V3,
    pub right: V3,
    pub audio: Audio,
}

#[derive(Debug, Clone)]
pub struct PositionOffset {
    pub directions: V3,
    pub sign: V3,
    pub scale: f32,
    pub distance: f32,
    pub time_scale: f32,
    pub octaves: u32,
}

#[derive(Debug, Clone)]
pub struct SequenceAround {
    pub count: f32,
    pub bounds: (f32, f32),
    pub speed_min: V3,
    pub speed_max: V3,
    pub axis: V3,
    pub cosine_axis: V3,
    pub sine_axis: V3,
    pub mirror: bool,
    pub control_point: usize,
}

impl SequenceAround {
    fn new(entry: &Entry) -> Self {
        let bounds = entry.vector("bounds", v3(0.0, 1.0, 0.0));
        let axis = axis_or_z(entry.vector("axis", v3(0.0, 0.0, 1.0)));
        let reference = if axis[0].abs() < 0.9 {
            v3(1.0, 0.0, 0.0)
        } else {
            v3(0.0, 1.0, 0.0)
        };
        let cosine_axis = (reference - axis * reference.dot(axis)).normalized();
        return Self {
            count: entry.number("count", 32.0),
            bounds: (bounds[0], bounds[1]),
            speed_min: entry.vector("speedmin", V3::ZERO),
            speed_max: entry.vector("speedmax", V3::ZERO),
            axis,
            cosine_axis,
            sine_axis: axis.cross(cosine_axis),
            mirror: mirrors(entry),
            control_point: entry.control_point("controlpoint", 0),
        };
    }
}

#[derive(Debug, Clone)]
pub struct SequenceBetween {
    pub count: f32,
    pub bounds: (f32, f32),
    pub mirror: bool,
    pub start: usize,
    pub end: usize,
    pub flags: i32,
    pub arc_amount: f32,
    pub arc_direction: V3,
    pub size_reduction: f32,
}

#[derive(Debug, Clone)]
pub enum Initializer {
    Lifetime(Spread<f32>),
    Size(Spread<f32>),
    Alpha(Spread<f32>),
    Color(Spread<V3>),
    HsvColor(HsvRandom),
    ColorList { hsv: Vec<V3>, noise: V3 },
    Velocity(Spread<V3>),
    Rotation(Spread<V3>),
    AngularVelocity(Spread<V3>),
    ControlPointVelocity { point: usize, min: f32, max: f32 },
    TurbulentVelocity(TurbulentVelocity),
    PositionOffset(PositionOffset),
    SequenceAround(SequenceAround),
    SequenceBetween(SequenceBetween),
    Remap(Remap),
    Inherit(Inherit),
}

#[derive(Debug, Clone, Copy)]
pub struct Ramp<T> {
    pub start_time: f32,
    pub end_time: f32,
    pub start: T,
    pub end: T,
}

#[derive(Debug, Clone, Copy)]
pub struct Oscillation {
    pub frequency: (f32, f32),
    pub scale: (f32, f32),
    pub phase: (f32, f32),
}

#[derive(Debug, Clone)]
pub struct Turbulence {
    pub mask: V3,
    pub scale: f32,
    pub speed: (f32, f32),
    pub phase: (f32, f32),
    pub time_scale: f32,
    pub audio: Audio,
}

#[derive(Debug, Clone)]
pub struct Attract {
    pub control_point: usize,
    pub scale: f32,
    pub threshold: f32,
    pub delete_threshold_squared: f32,
    pub flags: i32,
    pub max_downward_speed: f32,
    pub lift: f32,
    pub marks_static_collision: bool,
}

#[derive(Debug, Clone)]
pub struct Vortex {
    pub control_point: usize,
    pub offset: V3,
    pub axis: V3,
    pub inner: f32,
    pub outer: f32,
    pub speed_inner: f32,
    pub speed_outer: f32,
    pub flags: i32,
    pub audio: Audio,
}

#[derive(Debug, Clone)]
pub struct Ring {
    pub radius: f32,
    pub width: f32,
    pub pull_distance: f32,
    pub pull_force: f32,
    pub center_force: f32,
}

#[derive(Debug, Clone)]
pub struct Boids {
    pub separation_threshold: f32,
    pub neighbor_threshold: f32,
    pub max_speed: f32,
    pub separation: f32,
    pub alignment: f32,
    pub cohesion: f32,
    pub flags: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    Bounce,
    Slide,
    Stop,
    Delete,
}

#[derive(Debug, Clone, Copy)]
pub struct Response {
    pub bounce: f32,
    pub flags: i32,
    pub behavior: Behavior,
}

impl Response {
    pub fn new(entry: &Entry) -> Self {
        return Self {
            bounce: -(1.0 + entry.number("bouncefactor", 0.5)),
            flags: entry.integer("flags", 0),
            behavior: match entry.text("collisionbehavior") {
                Some("slide") => Behavior::Slide,
                Some("stop") => Behavior::Stop,
                Some("delete") => Behavior::Delete,
                _ => Behavior::Bounce,
            },
        };
    }
}

#[derive(Debug, Clone)]
pub struct Quad {
    pub origin: V3,
    pub normal: V3,
    pub forward: V3,
    pub side: V3,
    pub half_size: (f32, f32),
    pub control_point: usize,
    pub response: Response,
}

#[derive(Debug, Clone)]
pub enum OperatorKind {
    Movement {
        gravity: V3,
        drag: f32,
        speed_limit: f32,
        flags: i32,
    },
    AngularMovement {
        force: V3,
        drag: f32,
    },
    AlphaFade {
        fade_in: f32,
        fade_out: f32,
    },
    SizeChange(Ramp<f32>),
    AlphaChange(Ramp<f32>),
    ColorChange(Ramp<V3>),
    OscillatePosition {
        wave: Oscillation,
        mask: V3,
        only_when_moving: bool,
    },
    OscillateAlpha(Oscillation),
    OscillateSize(Oscillation),
    CapVelocity(f32),
    Turbulence(Turbulence),
    Attract(Attract),
    Vortex(Vortex),
    VortexRing(Vortex, Ring),
    Boids(Boids),
    MaintainDistance {
        point: usize,
        distance: f32,
        strength: f32,
    },
    MaintainBetween {
        start: usize,
        end: usize,
    },
    ReduceMovement {
        point: usize,
        inner: f32,
        outer: f32,
        reduction: f32,
        reduction_delta: f32,
    },
    CollisionPlane {
        normal: V3,
        distance: f32,
        point: usize,
        response: Response,
    },
    CollisionSphere {
        center: V3,
        radius: f32,
        point: usize,
        response: Response,
    },
    CollisionBounds(Response),
    CollisionQuad(Quad),
    CollisionModel {
        index: usize,
        response: Response,
    },
    CollisionModelStatic {
        index: usize,
        precision: f32,
        response: Response,
    },
    MovementPath(MovementPath),
    ForcePath(ForcePath),
    RestorePathVelocity(usize),
    AddPathVelocity(usize),
    Remap(Remap),
    Inherit(Inherit),
}

#[derive(Debug, Clone, Copy)]
pub struct MovementPath {
    pub gravity: V3,
    pub drag: f32,
    pub flags: i32,
    pub start: f32,
    pub end: f32,
    pub speed_min: f32,
    pub speed_range: f32,
    pub laps: f32,
    pub travel_mode: i32,
    pub mode: i32,
    pub end_behavior: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct ForcePath {
    pub strength: f32,
    pub attraction: f32,
    pub damping: f32,
    pub radius: f32,
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Blend {
    in_start: f32,
    in_end: f32,
    out_start: f32,
    out_end: f32,
}

impl Blend {
    fn new(entry: &Entry) -> Option<Self> {
        const GAP: f32 = 1e-4;
        const VISIBLE: f32 = 0.01;
        let in_end = entry.number("blendinend", 0.0);
        let out_start = entry.number("blendoutstart", 1.0);
        let in_start = entry.number("blendinstart", 0.0).min(in_end - GAP);
        let out_end = entry.number("blendoutend", 1.0).max(out_start + GAP);
        let used = in_end > VISIBLE || out_start < 1.0 - VISIBLE;
        let wide = out_start - in_end > VISIBLE
            || in_end - in_start > VISIBLE
            || out_end - out_start > VISIBLE;
        return (used && wide).then_some(Self {
            in_start,
            in_end,
            out_start,
            out_end,
        });
    }

    pub fn weight(&self, t: f32) -> f32 {
        return saturate((t - self.in_start) / (self.in_end - self.in_start))
            * saturate((self.out_end - t) / (self.out_end - self.out_start));
    }
}

#[derive(Debug, Clone)]
pub struct Operator {
    pub kind: OperatorKind,
    pub blend: Option<Blend>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererKind {
    Sprite,
    SpriteTrail,
    Rope,
    RopeTrail,
}

#[derive(Debug, Clone)]
pub struct Renderer {
    pub kind: RendererKind,
    pub length: f32,
    pub min_length: f32,
    pub max_length: f32,
    pub segments: usize,
    pub subdivision: usize,
    pub orientation: i32,
    pub axis: V3,
    pub fixed_up: V3,
    pub world_axes: bool,
    pub uv_scrolling: bool,
    pub uv_scale: f32,
    pub fade_alpha: bool,
    pub fade_size: bool,
}

impl Renderer {
    fn new(entry: &Entry) -> Option<Self> {
        let kind = match entry.name().as_str() {
            "sprite" => RendererKind::Sprite,
            "spritetrail" => RendererKind::SpriteTrail,
            "rope" => RendererKind::Rope,
            "ropetrail" => RendererKind::RopeTrail,
            _ => return None,
        };
        let up = v3(0.0, 1.0, 0.0);
        let axis = entry.vector("axis", V3::ZERO);
        let axis = if axis == V3::ZERO {
            up
        } else {
            axis.normalized()
        };
        let subdivision = if kind == RendererKind::Rope { 4 } else { 1 };
        return Some(Self {
            kind,
            length: entry.number("length", 0.05),
            min_length: entry.number("minlength", 0.0),
            max_length: entry.number("maxlength", 10.0),
            segments: entry.integer("segments", 3).clamp(1, 1024) as usize,
            subdivision: entry.integer("subdivision", subdivision).clamp(0, 32) as usize,
            orientation: match entry.text("orientation") {
                Some("upright") => 1,
                Some("fixed") => 2,
                _ => entry.integer("orientation", 0),
            },
            axis,
            fixed_up: if axis[0] == 0.0 && axis[2] == 0.0 {
                v3(0.0, 0.0, -1.0)
            } else {
                axis.cross(up.cross(axis)).normalized()
            },
            world_axes: entry.integer("flags", 0) & 1 != 0,
            uv_scrolling: entry.flag("uvscrolling"),
            uv_scale: entry.number("uvscale", 1.0),
            fade_alpha: entry.flag("fadealpha"),
            fade_size: entry.flag("fadesize"),
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Always,
    Follow,
    Spawn,
    Death,
}

#[derive(Debug, Clone)]
pub struct Child {
    pub trigger: Trigger,
    pub origin: V3,
    pub angles: V3,
    pub scale: V3,
    pub flags: i32,
    pub control_point_start: usize,
    pub probability: f32,
    pub max_count: usize,
    pub config: Rc<Config>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ControlPoint {
    pub offset: V3,
    pub flags: i32,
    pub parent: usize,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub index: usize,
    pub material: Option<String>,
    pub max_count: usize,
    pub start_time: f32,
    pub flags: i32,
    pub tints_births: bool,
    pub random_frame: bool,
    pub sequence_multiplier: f32,
    pub emitters: Vec<Emitter>,
    pub initializers: Vec<Initializer>,
    pub operators: Vec<Operator>,
    pub renderers: Vec<Renderer>,
    pub children: Vec<Child>,
    pub control_points: [ControlPoint; CONTROL_POINTS],
    pub control_point_count: usize,
}

impl Config {
    fn use_points(&mut self, points: &[usize]) {
        for point in points {
            self.control_point_count = self.control_point_count.max(point + 1);
        }
    }

    fn has_color(&self) -> bool {
        return self.initializers.iter().any(|item| {
            matches!(
                item,
                Initializer::Color(_) | Initializer::HsvColor(_) | Initializer::ColorList { .. }
            )
        }) || self
            .operators
            .iter()
            .any(|item| matches!(item.kind, OperatorKind::ColorChange(_)));
    }

    pub fn keeps_static_collision_start(&self) -> bool {
        return self.operators.iter().any(|item| {
            return matches!(
                item.kind,
                OperatorKind::CollisionModelStatic { precision, .. } if precision != 0.0
            );
        }) || self
            .children
            .iter()
            .any(|child| child.config.keeps_static_collision_start());
    }

    pub fn reference_color(&self) -> V3 {
        let born = self.initializers.iter().rev().find_map(|item| match item {
            Initializer::Color(spread) => Some((spread.min + spread.max) / 510.0),
            Initializer::ColorList { hsv, .. } => Some(hsv_to_rgb(hsv[0])),
            _ => None,
        });
        return born
            .or_else(|| {
                return self.operators.iter().find_map(|item| match item.kind {
                    OperatorKind::ColorChange(ramp) => Some(ramp.start),
                    _ => None,
                });
            })
            .unwrap_or(V3::ONE);
    }

    pub fn all(self: &Rc<Self>) -> Vec<Rc<Self>> {
        let mut out = vec![Rc::clone(self)];
        for child in &self.children {
            out.extend(child.config.all());
        }
        return out;
    }

    pub fn uses_audio(&self) -> bool {
        return self.emitters.iter().any(|item| item.audio.is_on())
            || self.initializers.iter().any(|item| {
                return matches!(item, Initializer::TurbulentVelocity(field) if field.audio.is_on());
            })
            || self.operators.iter().any(|item| match &item.kind {
                OperatorKind::Turbulence(field) => field.audio.is_on(),
                OperatorKind::Vortex(field) | OperatorKind::VortexRing(field, _) => {
                    field.audio.is_on()
                }
                _ => false,
            })
            || self.children.iter().any(|child| child.config.uses_audio());
    }
}

fn unit_clamped(value: f32) -> f32 {
    return if value >= 1.0 {
        1.0
    } else if value >= 0.0 {
        value
    } else {
        0.0
    };
}

fn mirrors(entry: &Entry) -> bool {
    return entry
        .text("limitbehavior")
        .is_some_and(|value| value.eq_ignore_ascii_case("mirror"));
}

fn axis_or_z(axis: V3) -> V3 {
    return if axis.length() < 1e-6 {
        v3(0.0, 0.0, 1.0)
    } else {
        axis.normalized()
    };
}
