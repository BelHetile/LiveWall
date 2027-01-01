use std::f32::consts::{FRAC_PI_2, PI};

use super::config::{CONTROL_POINTS, Entry};
use super::math::{M4, V3, octaves, saturate, seeded_simplex, simplex1};
use super::operators::Env;
use super::system::Particle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemapValue {
    LifetimeFraction,
    MaxLifetime,
    Size,
    Opacity,
    Speed,
    Rotation,
    AngularSpeed,
    DistanceToControlPoint,
    DistanceToCamera,
    BetweenControlPoints,
    Runtime,
    TimeOfDay,
    SystemTime,
    LayerTime,
    Color,
    Position,
    Velocity,
    ControlPoint,
    DeltaToControlPoint,
    DirectionToControlPoint,
    LayerOrigin,
    Unknown,
}

impl RemapValue {
    fn parse(name: &str) -> Self {
        return match name {
            "lifetimefraction" => Self::LifetimeFraction,
            "maxlifetime" => Self::MaxLifetime,
            "size" => Self::Size,
            "opacity" => Self::Opacity,
            "speed" => Self::Speed,
            "rotation" => Self::Rotation,
            "angularspeed" => Self::AngularSpeed,
            "distancetocontrolpoint" => Self::DistanceToControlPoint,
            "distancetocamera" => Self::DistanceToCamera,
            "positionbetweentwocontrolpoints" => Self::BetweenControlPoints,
            "runtime" => Self::Runtime,
            "timeofday" => Self::TimeOfDay,
            "particlesystemtime" => Self::SystemTime,
            "layertime" => Self::LayerTime,
            "color" => Self::Color,
            "position" => Self::Position,
            "velocity" => Self::Velocity,
            "controlpoint" => Self::ControlPoint,
            "deltatocontrolpoint" => Self::DeltaToControlPoint,
            "directiontocontrolpoint" => Self::DirectionToControlPoint,
            "layerorigin" => Self::LayerOrigin,
            _ => Self::Unknown,
        };
    }

    fn is_vector(self) -> bool {
        return matches!(
            self,
            Self::Color
                | Self::Position
                | Self::Velocity
                | Self::ControlPoint
                | Self::DeltaToControlPoint
                | Self::DirectionToControlPoint
                | Self::LayerOrigin
        );
    }

    fn reads_point(self) -> bool {
        return matches!(
            self,
            Self::ControlPoint | Self::DeltaToControlPoint | Self::DirectionToControlPoint
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Component {
    All,
    Axis(usize),
    Sum,
    Average,
    Max,
    Min,
    Unknown,
}

impl Component {
    fn parse(name: Option<&str>) -> Self {
        return match name {
            None | Some("all") => Self::All,
            Some("x") => Self::Axis(0),
            Some("y") => Self::Axis(1),
            Some("z") => Self::Axis(2),
            Some("sum") => Self::Sum,
            Some("average") => Self::Average,
            Some("max") => Self::Max,
            Some("min") => Self::Min,
            Some(_) => Self::Unknown,
        };
    }

    fn reduce(self, value: V3) -> V3 {
        let sum = value[0] + value[1] + value[2];
        return match self {
            Self::All | Self::Unknown => value,
            Self::Axis(axis) => V3::splat(value[axis]),
            Self::Sum => V3::splat(sum),
            Self::Average => V3::splat(sum / 3.0),
            Self::Max => V3::splat(value.max_element()),
            Self::Min => V3::splat(value.min_element()),
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transform {
    None,
    Sine,
    Square,
    Saw,
    Triangle,
    Simplex,
    Fractal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operation {
    Replace,
    Multiply,
    Add,
    Subtract,
    Unknown,
}

impl Operation {
    fn apply(self, current: f32, value: f32) -> f32 {
        return match self {
            Self::Replace => value,
            Self::Multiply => value * current,
            Self::Add => value + current,
            Self::Subtract => current - value,
            Self::Unknown => current,
        };
    }
}

#[derive(Debug, Clone)]
pub struct Remap {
    operation: Operation,
    input: RemapValue,
    output: RemapValue,
    input_component: Component,
    output_component: Component,
    transform: Transform,
    octaves: u32,
    flags: i32,
    input_min: V3,
    input_range: V3,
    output_min: V3,
    output_range: V3,
    input_point: usize,
    output_points: [usize; 2],
    input_scale: f32,
}

impl Remap {
    pub fn new(entry: &Entry, default_input: RemapValue) -> Self {
        let input_min = entry.vector("inputrangemin", V3::ZERO);
        let input_range = entry.vector("inputrangemax", V3::ONE) - input_min;
        let output_min = entry.vector("outputrangemin", V3::ZERO);
        return Self {
            operation: match entry.text("operation") {
                None | Some("multiply") => Operation::Multiply,
                Some("remap") => Operation::Replace,
                Some("add") => Operation::Add,
                Some("subtract") => Operation::Subtract,
                Some(_) => Operation::Unknown,
            },
            input: entry.text("input").map_or(default_input, RemapValue::parse),
            output: entry
                .text("output")
                .map_or(RemapValue::Size, RemapValue::parse),
            input_component: Component::parse(entry.text("inputcomponent")),
            output_component: Component::parse(entry.text("outputcomponent")),
            transform: match entry.text("transformfunction") {
                Some("sine") => Transform::Sine,
                Some("square") => Transform::Square,
                Some("saw") => Transform::Saw,
                Some("triangle") => Transform::Triangle,
                Some("simplexnoise") => Transform::Simplex,
                Some("fbmnoise") => Transform::Fractal,
                _ => Transform::None,
            },
            octaves: entry.integer("transformoctaves", 3).clamp(1, 16) as u32,
            flags: entry.integer("flags", 0),
            input_min,
            input_range: input_range.map(|v| if v == 0.0 { f32::EPSILON } else { v }),
            output_min,
            output_range: entry.vector("outputrangemax", V3::ONE) - output_min,
            input_point: entry.control_point("inputcontrolpoint0", 0),
            output_points: [
                entry.control_point("outputcontrolpoint0", 0),
                entry.control_point("outputcontrolpoint1", 1),
            ],
            input_scale: entry.number("transforminputscale", 2.0),
        };
    }

    pub fn points(&self) -> Vec<usize> {
        let values = [self.input, self.output];
        let mut out = Vec::new();
        let between = values.contains(&RemapValue::BetweenControlPoints);
        if between
            || values.contains(&RemapValue::DistanceToControlPoint)
            || values.iter().any(|value| value.reads_point())
        {
            out.extend([self.input_point, self.output_points[0]]);
        }
        if between {
            out.push(self.output_points[1]);
        }
        return out;
    }

    pub fn sets_lifetime(&self) -> bool {
        return self.output == RemapValue::MaxLifetime;
    }

    fn read(&self, p: &Particle, env: &Env, points: &[M4; CONTROL_POINTS], birth: bool) -> V3 {
        let scalar = match self.input {
            RemapValue::LifetimeFraction if birth => p.frame,
            RemapValue::LifetimeFraction => p.age / p.lifetime,
            RemapValue::MaxLifetime => p.lifetime,
            RemapValue::Size if birth => p.initial_size,
            RemapValue::Size => p.size,
            RemapValue::Opacity if birth => p.initial_alpha,
            RemapValue::Opacity => p.alpha,
            RemapValue::Speed => p.velocity.length(),
            RemapValue::Rotation => p.rotation[2],
            RemapValue::AngularSpeed => p.angular_velocity[2],
            RemapValue::DistanceToControlPoint => {
                (p.position - points[self.input_point].origin()).length()
            }
            RemapValue::DistanceToCamera => {
                let position = if env.world {
                    p.position
                } else {
                    env.matrix.point(p.position)
                };
                (position - env.frame.camera_eye).length()
            }
            RemapValue::BetweenControlPoints => {
                let start = points[self.output_points[0]].origin();
                let line = points[self.output_points[1]].origin() - start;
                let squared = line.length_squared();
                if squared > 0.0 {
                    (p.position - start).dot(line) / squared
                } else {
                    0.0
                }
            }
            RemapValue::TimeOfDay => env.frame.time_of_day,
            RemapValue::SystemTime if birth => env.running_time,
            RemapValue::Runtime | RemapValue::SystemTime => env.frame.time,
            RemapValue::LayerTime => env.object_time,
            RemapValue::Color if birth => return p.initial_color,
            RemapValue::Color => return p.color,
            RemapValue::Position => return p.position,
            RemapValue::Velocity => return p.velocity,
            RemapValue::ControlPoint
            | RemapValue::DeltaToControlPoint
            | RemapValue::DirectionToControlPoint => {
                let center = if birth {
                    V3::ZERO
                } else {
                    points[self.input_point].origin()
                };
                let delta = center - p.position;
                return match self.input {
                    RemapValue::ControlPoint => center,
                    RemapValue::DeltaToControlPoint => delta,
                    _ => delta.normalized(),
                };
            }
            RemapValue::LayerOrigin => return env.frame.layer_origin,
            RemapValue::Unknown => 0.0,
        };
        return V3::splat(scalar);
    }

    fn value(&self, p: &Particle, env: &Env, points: &[M4; CONTROL_POINTS], birth: bool) -> V3 {
        let mut value = self.read(p, env, points, birth);
        if self.input.is_vector() {
            value = self.input_component.reduce(value);
            value = (value - self.input_min).zip(self.input_range, |v, range| v / range);
        } else {
            value = V3::splat((value[0] - self.input_min[0]) / self.input_range[0]);
        }
        if self.flags & 1 != 0 {
            value = value.map(saturate);
        }
        let bits = p.birth_u.to_bits() as i32;
        let seeds = [bits, bits ^ 0x0B39_24AD, bits ^ 0x493A_8E83];
        let axes = if self.output.is_vector() { 3 } else { 1 };
        for axis in 0..axes {
            value[axis] = self.transformed(value[axis], seeds[axis], birth);
        }
        value = value * self.output_range + self.output_min;
        return if self.flags & 2 != 0 {
            value.map(saturate)
        } else {
            value
        };
    }

    fn transformed(&self, value: f32, seed: i32, birth: bool) -> f32 {
        let scaled = value * self.input_scale;
        let fraction = |v: f32| if birth { v - v.floor() } else { v.fract() };
        let below_zero = |v: f32| if v < 0.0 { 1.0 } else { 0.0 };
        return match self.transform {
            Transform::None => value,
            Transform::Sine => (scaled * PI - FRAC_PI_2).sin() * 0.5 + 0.5,
            Transform::Square => fraction(scaled).round() + below_zero(scaled),
            Transform::Saw => fraction(scaled) + below_zero(value),
            Transform::Triangle => 1.0 - (fraction(scaled.abs()) * 2.0 - 1.0).abs(),
            Transform::Simplex if birth => simplex1(scaled) * 0.5 + 0.5,
            Transform::Simplex => seeded_simplex(seed, scaled) * 0.5 + 0.5,
            Transform::Fractal => {
                let mut octave_seed = seed;
                let noise = octaves(self.octaves, |frequency| {
                    if birth {
                        return simplex1(frequency * scaled);
                    }
                    let noise = seeded_simplex(octave_seed, frequency * scaled);
                    octave_seed = octave_seed.wrapping_add(1);
                    return noise;
                });
                noise * 0.5 + 0.5
            }
        };
    }

    pub fn apply(
        &self,
        p: &mut Particle,
        env: &Env,
        points: &mut [M4; CONTROL_POINTS],
        birth: bool,
        weight: Option<f32>,
    ) {
        let value = self.value(p, env, points, birth);
        let apply = |current: f32, value: f32| {
            let next = self.operation.apply(current, value);
            return weight.map_or(next, |weight| current + (next - current) * weight);
        };
        let each = |target: V3| {
            let mut out = target;
            match self.output_component {
                Component::All => out = target.zip(value, apply),
                Component::Axis(axis) => out[axis] = apply(target[axis], value[axis]),
                _ => {}
            }
            return out;
        };
        let center = points[self.output_points[0]].origin();
        match self.output {
            RemapValue::MaxLifetime => {
                let next = apply(p.lifetime, value[0]);
                p.lifetime = if next == 0.0 { f32::MIN_POSITIVE } else { next };
            }
            RemapValue::Size if birth => p.initial_size = apply(p.initial_size, value[0]),
            RemapValue::Size => p.size = apply(p.size, value[0]),
            RemapValue::Opacity if birth => p.initial_alpha = apply(p.initial_alpha, value[0]),
            RemapValue::Opacity => p.alpha = apply(p.alpha, value[0]),
            RemapValue::Speed => {
                let speed = p.velocity.length();
                let next = apply(speed, value[0]);
                p.velocity *= if speed > 0.0 { next / speed } else { next };
            }
            RemapValue::Rotation => p.rotation[2] = apply(p.rotation[2], value[0]),
            RemapValue::AngularSpeed => {
                p.angular_velocity[2] = apply(p.angular_velocity[2], value[0]);
            }
            RemapValue::DistanceToControlPoint => {
                let offset = p.position - center;
                p.position = center + offset.normalized() * apply(offset.length(), value[0]);
            }
            RemapValue::BetweenControlPoints => {
                let line = points[self.output_points[1]].origin() - center;
                let length = line.length();
                let direction = line.normalized();
                let along = p.position - center;
                let projected = along.dot(direction);
                let fraction = if length > 0.0 {
                    projected / length
                } else {
                    0.0
                };
                p.position = center
                    + (along - direction * projected)
                    + direction * (apply(fraction, value[0]) * length);
            }
            RemapValue::Color if birth => p.initial_color = each(p.initial_color),
            RemapValue::Color => p.color = each(p.color),
            RemapValue::Position => p.position = each(p.position),
            RemapValue::Velocity => p.velocity = each(p.velocity),
            RemapValue::ControlPoint => {
                points[self.output_points[0]].set_origin(each(center));
            }
            RemapValue::DeltaToControlPoint => {
                p.position = center - each(center - p.position);
            }
            RemapValue::DirectionToControlPoint => {
                let delta = center - p.position;
                p.position = center - each(delta.normalized()).normalized() * delta.length();
            }
            RemapValue::LifetimeFraction
            | RemapValue::DistanceToCamera
            | RemapValue::Runtime
            | RemapValue::TimeOfDay
            | RemapValue::SystemTime
            | RemapValue::LayerTime
            | RemapValue::LayerOrigin
            | RemapValue::Unknown => {}
        }
        if birth && self.input.reads_point() {
            points[self.input_point].set_origin(V3::ZERO);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inherit {
    SetColor,
    MultiplyColor,
    SetOpacity,
    MultiplyOpacity,
    SetColorOpacity,
    MultiplyColorOpacity,
    SetVelocity,
    AddVelocity,
    SetSize,
    MultiplySize,
    SetRotation,
    AddRotation,
    SetAngularVelocity,
    AddAngularVelocity,
    Unknown,
}

impl Inherit {
    pub fn new(entry: &Entry, fallback: Self) -> Self {
        return match entry.text("input") {
            None => fallback,
            Some("setcolor") => Self::SetColor,
            Some("multiplycolor") => Self::MultiplyColor,
            Some("setopacity") => Self::SetOpacity,
            Some("multiplyopacity") => Self::MultiplyOpacity,
            Some("setcoloropacity") => Self::SetColorOpacity,
            Some("multiplycoloropacity") => Self::MultiplyColorOpacity,
            Some("setvelocity") => Self::SetVelocity,
            Some("addvelocity") => Self::AddVelocity,
            Some("setsize") => Self::SetSize,
            Some("multiplysize") => Self::MultiplySize,
            Some("setrotation") => Self::SetRotation,
            Some("addrotation") => Self::AddRotation,
            Some("setangularvelocity") => Self::SetAngularVelocity,
            Some("addangularvelocity") => Self::AddAngularVelocity,
            Some(_) => Self::Unknown,
        };
    }

    pub fn apply(self, p: &mut Particle, parent: &Particle, birth: bool) {
        let (color, alpha, size) = if birth {
            (
                &mut p.initial_color,
                &mut p.initial_alpha,
                &mut p.initial_size,
            )
        } else {
            (&mut p.color, &mut p.alpha, &mut p.size)
        };
        match self {
            Self::SetColor => *color = parent.color,
            Self::MultiplyColor => *color *= parent.color,
            Self::SetOpacity => *alpha = parent.alpha,
            Self::MultiplyOpacity => *alpha *= parent.alpha,
            Self::SetColorOpacity => {
                *color = parent.color;
                *alpha = parent.alpha;
            }
            Self::MultiplyColorOpacity => {
                *color *= parent.color;
                *alpha *= parent.alpha;
            }
            Self::SetVelocity => p.velocity = parent.velocity,
            Self::AddVelocity => p.velocity += parent.velocity,
            Self::SetSize => *size = parent.size,
            Self::MultiplySize => *size *= parent.size,
            Self::SetRotation => p.rotation = parent.rotation,
            Self::AddRotation => p.rotation += parent.rotation,
            Self::SetAngularVelocity => p.angular_velocity = parent.angular_velocity,
            Self::AddAngularVelocity => p.angular_velocity += parent.angular_velocity,
            Self::Unknown => {}
        }
    }
}
