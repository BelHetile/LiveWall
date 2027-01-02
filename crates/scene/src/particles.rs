use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::rc::Rc;

use glam::{Mat3, Quat, Vec3};
use serde_json::Value;

use crate::Error;
use crate::chance::{Chance, drift, noise, passed};
use crate::files::Files;
use crate::spectrum::Levels;
use crate::value::{Data, flag, identifier, number, vec3};

pub const POINTS: usize = 8;
const MAX_PARTICLES: usize = 20_000;
const MAX_DEPTH: usize = 4;
const MAX_STEP: f32 = 0.1;
const WARM_STEP: f32 = 1.0 / 20.0;
const MAX_WARM: f32 = 30.0;
const EAR_BANDS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frames {
    Sequence,
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    Sprite,
    Trail { length: f32, longest: f32, shortest: f32 },
    Rope,
    RopeTrail { seconds: f32, segments: usize, fade: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Birth {
    Always,
    Follow,
    Spawn,
    Death,
}

// What reaches particles from outside of their system.
#[derive(Debug, Clone, Copy, Default)]
pub struct Outside {
    pub pointer: Vec3,
    pub levels: Levels,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Ear {
    left: bool,
    right: bool,
    bands: (usize, usize),
    bounds: (f32, f32),
    exponent: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Emitter {
    ear: Option<Ear>,
    round: bool,
    point: usize,
    origin: Vec3,
    directions: Vec3,
    sign: Vec3,
    nearest: Vec3,
    farthest: Vec3,
    speed: (f32, f32),
    rate: f32,
    burst: usize,
    duration: f32,
    pause: (f32, f32),
    period: (f32, f32),
}

#[derive(Debug, Clone, PartialEq)]
enum Start {
    Lifetime(f32, f32, f32),
    Size(f32, f32, f32),
    Alpha(f32, f32, f32),
    Color(Vec3, Vec3, f32),
    ColorList(Vec<Vec3>),
    Velocity(Vec3, Vec3),
    Rotation(Vec3, Vec3),
    Spin(Vec3, Vec3),
    Wander {
        speed: (f32, f32),
        scale: f32,
        pace: f32,
        offset: f32,
        phase: f32,
        forward: Vec3,
        right: Vec3,
        ear: Option<Ear>,
    },
    Between {
        count: usize,
        mirror: bool,
    },
    Around {
        count: usize,
        speed: (Vec3, Vec3),
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Wave {
    frequency: (f32, f32),
    scale: (f32, f32),
    phase: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    time: (f32, f32),
    value: (Vec3, Vec3),
}

#[derive(Debug, Clone, PartialEq)]
enum Change {
    Move { gravity: Vec3, drag: f32 },
    Turn { force: Vec3, drag: f32 },
    Fade { appear: f32, vanish: f32 },
    Size(Span),
    Alpha(Span),
    Color(Span),
    PulseAlpha(Wave),
    PulseSize(Wave),
    Sway { wave: Wave, mask: Vec3 },
    Turbulence { speed: (f32, f32), scale: f32, pace: f32, mask: Vec3, phase: (f32, f32) },
    Attract { point: usize, origin: Vec3, strength: f32, reach: f32 },
    Swirl { point: usize, offset: Vec3, axis: Vec3, inner: (f32, f32), outer: (f32, f32) },
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Point {
    offset: Vec3,
    pointer: bool,
    parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
struct Child {
    birth: Birth,
    system: Rc<System>,
    origin: Vec3,
    scale: Vec3,
    limit: usize,
    chance: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct System {
    pub material: String,
    pub looks: Vec<Look>,
    pub frames: Frames,
    pub repeat: f32,
    pub perspective: bool,
    limit: usize,
    warm: f32,
    emitters: Vec<Emitter>,
    starts: Vec<Start>,
    changes: Vec<(Change, Option<Ear>)>,
    points: [Point; POINTS],
    children: Vec<Child>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tuning {
    pub rate: f32,
    pub speed: f32,
    pub size: f32,
    pub lifetime: f32,
    pub count: f32,
    pub alpha: f32,
    pub brightness: f32,
    pub color: Vec3,
    pub points: [Option<Vec3>; POINTS],
}

impl Default for Tuning {
    fn default() -> Self {
        return Self {
            rate: 1.0,
            speed: 1.0,
            size: 1.0,
            lifetime: 1.0,
            count: 1.0,
            alpha: 1.0,
            brightness: 1.0,
            color: Vec3::ONE,
            points: [None; POINTS],
        };
    }
}

impl Tuning {
    pub fn read(value: &Value) -> Self {
        let mut tuning = Self::default();
        for (name, value) in value.as_object().into_iter().flatten() {
            if let Some(data) = Data::read(value) {
                tuning.set(name, &data);
            }
        }
        return tuning;
    }

    pub fn set(&mut self, name: &str, data: &Data) {
        match name {
            "rate" => self.rate = data.number().max(0.0),
            "speed" => self.speed = data.number(),
            "size" => self.size = data.number().max(0.0),
            "lifetime" => self.lifetime = data.number().max(0.0),
            "count" => self.count = data.number().max(0.0),
            "alpha" => self.alpha = data.number(),
            "brightness" => self.brightness = data.number(),
            "color" => self.color = data.vec3() / 255.0,
            "colorn" => self.color = data.vec3(),
            _ => {
                let index = name.strip_prefix("controlpoint").and_then(|index| index.parse::<usize>().ok());
                if let Some(slot) = index.and_then(|index| self.points.get_mut(index)) {
                    *slot = Some(data.vec3());
                }
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<Data> {
        return Some(match name {
            "rate" => Data::Number(self.rate),
            "speed" => Data::Number(self.speed),
            "size" => Data::Number(self.size),
            "lifetime" => Data::Number(self.lifetime),
            "count" => Data::Number(self.count),
            "alpha" => Data::Number(self.alpha),
            "brightness" => Data::Number(self.brightness),
            "colorn" | "color" => Data::Vector(self.color.extend(0.0), 3),
            _ => return None,
        });
    }
}

fn pair(value: &Value, low: &str, high: &str, fallback: (f32, f32)) -> (f32, f32) {
    return (number(&value[low], fallback.0), number(&value[high], fallback.1));
}

fn count(value: &Value, fallback: usize, most: usize) -> usize {
    return identifier(value).and_then(|count| usize::try_from(count).ok()).unwrap_or(fallback).min(most);
}

fn wave(value: &Value, frequency: (f32, f32), scale: (f32, f32)) -> Wave {
    return Wave {
        frequency: pair(value, "frequencymin", "frequencymax", frequency),
        scale: pair(value, "scalemin", "scalemax", scale),
        phase: pair(value, "phasemin", "phasemax", (0.0, TAU)),
    };
}

fn span(value: &Value) -> Span {
    return Span {
        time: pair(value, "starttime", "endtime", (0.0, 1.0)),
        value: (vec3(&value["startvalue"], Vec3::ONE), vec3(&value["endvalue"], Vec3::ZERO)),
    };
}

fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    return value.get(name).and_then(Value::as_array).into_iter().flatten();
}

impl Ear {
    fn read(value: &Value) -> Option<Self> {
        let mode = identifier(&value["audioprocessingmode"]).filter(|mode| (1..=3).contains(mode))?;
        let first = count(&value["audioprocessingfrequencystart"], 0, EAR_BANDS - 1);
        let last = count(&value["audioprocessingfrequencyend"], 1, EAR_BANDS - 1);
        let bounds = vec3(&value["audioprocessingbounds"], Vec3::new(0.5, 1.0, 0.0));
        return Some(Self {
            left: mode != 2,
            right: mode != 1,
            bands: (first, last.max(first)),
            bounds: (bounds.x, bounds.y),
            exponent: number(&value["audioprocessingexponent"], 1.0),
        });
    }

    #[allow(clippy::cast_precision_loss)]
    fn level(&self, levels: &Levels) -> f32 {
        let (first, last) = self.bands;
        let side = |right: bool| levels.grouped(EAR_BANDS, right).skip(first).take(last - first + 1).sum::<f32>();
        let (left, right) = (if self.left { side(false) } else { 0.0 }, if self.right { side(true) } else { 0.0 });
        let sides = f32::from(u8::from(self.left) + u8::from(self.right));
        let loudness = (left + right) / sides / (last - first + 1) as f32;
        // The bounds may be swapped, and then silence gives the most.
        let (low, high) = self.bounds;
        let width = if (high - low).abs() < 1e-4 { 1e-4 } else { high - low };
        let part = ((loudness - low) / width).clamp(0.0, 1.0);
        return (part * part * (3.0 - 2.0 * part)).powf(self.exponent.max(0.0)).clamp(0.0, 1.0);
    }
}

fn heard(ear: Option<&Ear>, levels: &Levels) -> f32 {
    return ear.map_or(1.0, |ear| ear.level(levels));
}

impl Emitter {
    fn read(value: &Value) -> Option<Self> {
        let round = match value["name"].as_str()? {
            "sphererandom" => true,
            "boxrandom" => false,
            _ => return None,
        };
        let far = Vec3::new(256.0, 256.0, if round { 256.0 } else { 0.0 });
        return Some(Self {
            ear: Ear::read(value),
            round,
            point: count(&value["controlpoint"], 0, POINTS - 1),
            origin: vec3(&value["origin"], Vec3::ZERO),
            directions: vec3(&value["directions"], if round { Vec3::new(1.0, 1.0, 0.0) } else { Vec3::ONE }),
            sign: vec3(&value["sign"], Vec3::ZERO),
            nearest: vec3(&value["distancemin"], Vec3::ZERO),
            farthest: vec3(&value["distancemax"], far),
            speed: pair(value, "speedmin", "speedmax", (0.0, 0.0)),
            rate: number(&value["rate"], 5.0).clamp(0.0, 1e5),
            burst: count(&value["instantaneous"], 0, MAX_PARTICLES),
            duration: number(&value["duration"], 0.0),
            pause: pair(value, "minperiodicdelay", "maxperiodicdelay", (0.0, 0.0)),
            period: pair(value, "minperiodicduration", "maxperiodicduration", (0.0, 0.0)),
        });
    }

    fn place(&self, chance: &mut Chance) -> (Vec3, Vec3) {
        if !self.round {
            let side = |near: f32, far: f32, chance: &mut Chance| {
                let distance = chance.between(near.min(far), far);
                return if chance.unit() < 0.5 { -distance } else { distance };
            };
            let place = Vec3::new(
                side(self.nearest.x, self.farthest.x, chance),
                side(self.nearest.y, self.farthest.y, chance),
                side(self.nearest.z, self.farthest.z, chance),
            );
            return (place * self.directions, place.normalize_or_zero());
        }
        let height = chance.between(-1.0, 1.0);
        let turn = chance.between(0.0, TAU);
        let flat = (1.0 - height * height).max(0.0).sqrt();
        let mut direction = Vec3::new(turn.cos() * flat, turn.sin() * flat, height);
        if self.directions.z.abs() < 1e-6 {
            direction = Vec3::new(turn.cos(), turn.sin(), 0.0);
        }
        for axis in 0..3 {
            if self.sign[axis] != 0.0 {
                direction[axis] = direction[axis].abs() * self.sign[axis].signum();
            }
        }
        let distance = chance.between(self.nearest.x, self.farthest.x.max(self.nearest.x));
        return (direction * self.directions * distance, (direction * self.directions).normalize_or_zero());
    }
}

impl Start {
    fn read(value: &Value) -> Option<Self> {
        let exponent = number(&value["exponent"], 1.0);
        let ends = |low: Vec3, high: Vec3| (vec3(&value["min"], low), vec3(&value["max"], high));
        let plain = |low: f32, high: f32| (number(&value["min"], low), number(&value["max"], high));
        return Some(match value["name"].as_str()? {
            "lifetimerandom" => {
                let (low, high) = plain(0.0, 1.0);
                Self::Lifetime(low, high, exponent)
            }
            "sizerandom" => {
                let (low, high) = plain(0.0, 20.0);
                Self::Size(low, high, exponent)
            }
            "alpharandom" => {
                let (low, high) = plain(0.05, 1.0);
                Self::Alpha(low, high, exponent)
            }
            "colorrandom" => {
                let (low, high) = ends(Vec3::ZERO, Vec3::splat(255.0));
                Self::Color(low / 255.0, high / 255.0, exponent)
            }
            "colorlist" => {
                let colors: Vec<Vec3> = list(value, "colors").map(|color| vec3(color, Vec3::ONE)).collect();
                Self::ColorList(if colors.is_empty() { vec![Vec3::ONE] } else { colors })
            }
            "velocityrandom" => {
                let (low, high) = ends(Vec3::new(-32.0, -32.0, 0.0), Vec3::new(32.0, 32.0, 0.0));
                Self::Velocity(low, high)
            }
            "rotationrandom" => {
                let turn = |value: &Value, fallback: Vec3| match Data::read(value) {
                    Some(Data::Number(angle)) => Vec3::new(0.0, 0.0, angle),
                    Some(data) => data.vec3(),
                    None => fallback,
                };
                Self::Rotation(turn(&value["min"], Vec3::ZERO), turn(&value["max"], Vec3::new(0.0, 0.0, TAU)))
            }
            "angularvelocityrandom" => {
                let (low, high) = ends(Vec3::new(0.0, 0.0, -5.0), Vec3::new(0.0, 0.0, 5.0));
                Self::Spin(low, high)
            }
            "turbulentvelocityrandom" => Self::Wander {
                speed: pair(value, "speedmin", "speedmax", (100.0, 250.0)),
                scale: number(&value["scale"], 1.0),
                pace: number(&value["timescale"], 1.0),
                offset: number(&value["offset"], 0.0),
                phase: number(&value["phasemax"], 0.1),
                forward: vec3(&value["forward"], Vec3::Y),
                right: vec3(&value["right"], Vec3::Z),
                ear: Ear::read(value),
            },
            "mapsequencebetweencontrolpoints" => Self::Between {
                count: count(&value["count"], 1, MAX_PARTICLES).max(2),
                mirror: value["limitbehavior"].as_str() == Some("mirror"),
            },
            "mapsequencearoundcontrolpoint" => Self::Around {
                count: count(&value["count"], 1, MAX_PARTICLES).max(1),
                speed: (vec3(&value["speedmin"], Vec3::ZERO), vec3(&value["speedmax"], Vec3::ZERO)),
            },
            _ => return None,
        });
    }
}

impl Change {
    fn read(value: &Value) -> Option<Self> {
        let point = |fallback: usize| count(&value["controlpoint"], fallback, POINTS - 1);
        return Some(match value["name"].as_str()? {
            "movement" => {
                Self::Move { gravity: vec3(&value["gravity"], Vec3::ZERO), drag: number(&value["drag"], 0.0) }
            }
            "angularmovement" => {
                Self::Turn { force: vec3(&value["force"], Vec3::ZERO), drag: number(&value["drag"], 0.0) }
            }
            "alphafade" => {
                Self::Fade { appear: number(&value["fadeintime"], 0.5), vanish: number(&value["fadeouttime"], 0.5) }
            }
            "sizechange" => Self::Size(span(value)),
            "alphachange" => Self::Alpha(span(value)),
            "colorchange" => Self::Color(span(value)),
            "oscillatealpha" => Self::PulseAlpha(wave(value, (0.0, 10.0), (0.0, 1.0))),
            "oscillatesize" => Self::PulseSize(wave(value, (0.0, 10.0), (0.8, 1.2))),
            "oscillateposition" => Self::Sway {
                wave: wave(value, (0.0, 5.0), (0.0, 10.0)),
                mask: vec3(&value["mask"], Vec3::new(1.0, 1.0, 0.0)),
            },
            "turbulence" => Self::Turbulence {
                speed: pair(value, "speedmin", "speedmax", (500.0, 1000.0)),
                scale: number(&value["scale"], 0.005),
                pace: number(&value["timescale"], 0.01),
                mask: vec3(&value["mask"], Vec3::new(1.0, 1.0, 0.0)),
                phase: pair(value, "phasemin", "phasemax", (0.0, 0.0)),
            },
            "controlpointattract" => Self::Attract {
                point: point(0),
                origin: vec3(&value["origin"], Vec3::ZERO),
                strength: number(&value["scale"], 512.0),
                reach: number(&value["threshold"], 512.0),
            },
            "vortex" | "vortex_v2" => Self::Swirl {
                point: point(0),
                offset: vec3(&value["offset"], Vec3::ZERO),
                axis: vec3(&value["axis"], Vec3::Z).normalize_or(Vec3::Z),
                inner: (number(&value["distanceinner"], 500.0), number(&value["speedinner"], 2500.0)),
                outer: (number(&value["distanceouter"], 650.0), number(&value["speedouter"], 0.0)),
            },
            _ => return None,
        });
    }
}

fn look(value: &Value) -> Option<Look> {
    return Some(match value["name"].as_str()? {
        "sprite" => Look::Sprite,
        "spritetrail" => Look::Trail {
            length: number(&value["length"], 0.05),
            longest: number(&value["maxlength"], 10.0),
            shortest: number(&value["minlength"], 0.0),
        },
        "rope" => Look::Rope,
        "ropetrail" => Look::RopeTrail {
            seconds: number(&value["length"], 1.0).clamp(0.01, 10.0),
            segments: count(&value["segments"], 10, 64).max(2),
            fade: flag(&value["fadealpha"], false),
        },
        _ => return None,
    });
}

impl System {
    pub fn load(files: &Files, name: &str) -> Result<Self, Error> {
        return Self::nested(files, name, 0);
    }

    fn nested(files: &Files, name: &str, depth: usize) -> Result<Self, Error> {
        let root = files.json(name)?;
        let flags = identifier(&root["flags"]).unwrap_or(0);
        let mut points = [Point::default(); POINTS];
        for (position, point) in list(&root, "controlpoint").enumerate() {
            let index = count(&point["id"], position, usize::MAX);
            if let Some(slot) = points.get_mut(index) {
                *slot = Point {
                    offset: vec3(&point["offset"], Vec3::ZERO),
                    pointer: identifier(&point["flags"]).unwrap_or(0) & 1 != 0 || flag(&point["locktopointer"], false),
                    parent: identifier(&point["parentcontrolpoint"]).and_then(|parent| usize::try_from(parent).ok()),
                };
            }
        }
        let mut children = Vec::new();
        for child in list(&root, "children") {
            let Some(file) = child["name"].as_str().filter(|_| depth < MAX_DEPTH) else { continue };
            children.push(Child {
                birth: match child["type"].as_str().unwrap_or("static") {
                    "eventfollow" => Birth::Follow,
                    "eventspawn" => Birth::Spawn,
                    "eventdeath" => Birth::Death,
                    _ => Birth::Always,
                },
                system: Rc::new(Self::nested(files, file, depth + 1)?),
                origin: vec3(&child["origin"], Vec3::ZERO),
                scale: vec3(&child["scale"], Vec3::ONE),
                limit: count(&child["maxcount"], 20, 500),
                chance: number(&child["probability"], 1.0),
            });
        }
        let looks: Vec<Look> = list(&root, "renderer").filter_map(look).collect();
        return Ok(Self {
            material: root["material"].as_str().ok_or_else(|| Error::Missing(format!("{name}: material")))?.to_string(),
            looks: if looks.is_empty() { vec![Look::Sprite] } else { looks },
            frames: if root["animationmode"].as_str() == Some("randomframe") {
                Frames::Random
            } else {
                Frames::Sequence
            },
            repeat: number(&root["sequencemultiplier"], 1.0).max(0.0),
            perspective: flags & 4 != 0,
            limit: count(&root["maxcount"], 100, MAX_PARTICLES).max(1),
            warm: number(&root["starttime"], 0.0).clamp(0.0, MAX_WARM),
            emitters: list(&root, "emitter").filter_map(Emitter::read).collect(),
            starts: list(&root, "initializer").filter_map(Start::read).collect(),
            changes: list(&root, "operator")
                .filter_map(|value| Some((Change::read(value)?, Ear::read(value))))
                .collect(),
            points,
            children,
        });
    }

    pub fn families(&self) -> Vec<Rc<System>> {
        return self.children.iter().map(|child| Rc::clone(&child.system)).collect();
    }

    pub fn listens(&self) -> bool {
        return self.emitters.iter().any(|emitter| emitter.ear.is_some())
            || self.changes.iter().any(|(_, ear)| ear.is_some())
            || self.starts.iter().any(|start| matches!(start, Start::Wander { ear: Some(_), .. }));
    }
}

#[derive(Debug, Clone)]
pub struct Particle {
    pub place: Vec3,
    pub velocity: Vec3,
    pub rotation: Vec3,
    pub size: f32,
    pub color: Vec3,
    pub alpha: f32,
    pub age: f32,
    pub lifetime: f32,
    pub chance: f32,
    pub trail: VecDeque<Vec3>,
    spin: Vec3,
    base: (f32, Vec3, f32),
    serial: u64,
}

impl Particle {
    pub fn part(&self) -> f32 {
        return (self.age / self.lifetime.max(1e-3)).clamp(0.0, 1.0);
    }

    fn own(&self, salt: u64) -> f32 {
        return Chance::new(self.serial.wrapping_mul(31).wrapping_add(salt)).unit();
    }
}

#[derive(Debug)]
struct Brood {
    member: usize,
    parent: Option<u64>,
    swarm: Swarm,
}

#[derive(Debug)]
pub struct Swarm {
    pub system: Rc<System>,
    pub particles: Vec<Particle>,
    pub center: Vec3,
    broods: Vec<Brood>,
    chance: Chance,
    debts: Vec<f32>,
    cycles: Vec<(bool, f32)>,
    clock: f64,
    serial: u64,
    started: bool,
    trail_wait: f32,
    points: [Vec3; POINTS],
}

impl Swarm {
    pub fn new(system: Rc<System>, seed: u64) -> Self {
        let count = system.emitters.len();
        let mut chance = Chance::new(seed);
        let cycles = system.emitters.iter().map(|emitter| (true, chance.between(emitter.period.0, emitter.period.1)));
        let cycles = cycles.collect();
        let mut swarm = Self {
            particles: Vec::new(),
            center: Vec3::ZERO,
            broods: Vec::new(),
            chance,
            debts: vec![0.0; count],
            cycles,
            clock: 0.0,
            serial: 0,
            started: false,
            trail_wait: 0.0,
            points: [Vec3::ZERO; POINTS],
            system,
        };
        let steady = Rc::clone(&swarm.system);
        for (member, child) in steady.children.iter().enumerate() {
            if child.birth == Birth::Always {
                swarm.add_brood(member, child, None, Vec3::ZERO);
            }
        }
        return swarm;
    }

    fn add_brood(&mut self, member: usize, child: &Child, parent: Option<u64>, center: Vec3) {
        let seed = self.serial.wrapping_mul(977).wrapping_add(member as u64 + 1);
        let mut swarm = Self::new(Rc::clone(&child.system), seed ^ u64::from(self.chance.clone().unit().to_bits()));
        swarm.center = center + child.origin;
        self.broods.push(Brood { member, parent, swarm });
    }

    pub fn visit(&self, work: &mut dyn FnMut(&Self)) {
        work(self);
        for brood in &self.broods {
            brood.swarm.visit(work);
        }
    }

    pub fn advance(&mut self, seconds: f32, tuning: &Tuning, outside: &Outside) {
        if !self.started {
            self.started = true;
            let mut left = self.system.warm;
            while left > 0.0 {
                self.step(WARM_STEP.min(left), tuning, outside);
                left -= WARM_STEP;
            }
        }
        let mut left = seconds.clamp(0.0, 1.0);
        while left > 0.0 {
            self.step(left.min(MAX_STEP), tuning, outside);
            left -= MAX_STEP;
        }
    }

    fn place_points(&mut self, tuning: &Tuning, pointer: Vec3) {
        for index in 0..POINTS {
            let point = self.system.points[index];
            let offset = tuning.points[index].unwrap_or(point.offset);
            let base = match point.parent {
                Some(parent) if parent < index => self.points[parent],
                _ if point.pointer => pointer,
                _ => self.center,
            };
            self.points[index] = base + offset;
        }
    }

    fn step(&mut self, seconds: f32, tuning: &Tuning, outside: &Outside) {
        let system = Rc::clone(&self.system);
        self.clock += f64::from(seconds);
        self.place_points(tuning, outside.pointer);
        self.emit(&system, seconds, tuning, &outside.levels);
        let speed = seconds * tuning.speed;
        let mut dead: Vec<(u64, Vec3)> = Vec::new();
        self.particles.retain_mut(|particle| {
            particle.age += seconds;
            if particle.age >= particle.lifetime {
                dead.push((particle.serial, particle.place));
                return false;
            }
            return true;
        });
        let forces: Vec<f32> = system.changes.iter().map(|(_, ear)| heard(ear.as_ref(), &outside.levels)).collect();
        for particle in &mut self.particles {
            change(particle, &system.changes, &forces, &self.points, self.clock, speed);
        }
        self.record(&system, seconds);
        self.raise(&system, seconds, tuning, outside, &dead);
    }

    fn record(&mut self, system: &System, seconds: f32) {
        let trail = system.looks.iter().find_map(|look| match look {
            Look::RopeTrail { seconds, segments, .. } => Some((*seconds, *segments)),
            _ => None,
        });
        let Some((length, segments)) = trail else { return };
        #[allow(clippy::cast_precision_loss)]
        let pace = length / segments as f32;
        self.trail_wait -= seconds;
        let keep = self.trail_wait <= 0.0;
        if keep {
            self.trail_wait = pace;
        }
        for particle in &mut self.particles {
            if keep || particle.trail.is_empty() {
                particle.trail.push_front(particle.place);
                particle.trail.truncate(segments + 1);
            } else if let Some(first) = particle.trail.front_mut() {
                *first = particle.place;
            }
        }
    }

    fn raise(&mut self, system: &System, seconds: f32, tuning: &Tuning, outside: &Outside, dead: &[(u64, Vec3)]) {
        if system.children.is_empty() {
            return;
        }
        for (member, child) in system.children.iter().enumerate() {
            let alive = self.broods.iter().filter(|brood| brood.member == member).count();
            let room = child.limit.saturating_sub(alive);
            let places: Vec<(Option<u64>, Vec3)> = match child.birth {
                Birth::Always => continue,
                Birth::Follow | Birth::Spawn => self
                    .particles
                    .iter()
                    .filter(|particle| particle.age <= seconds + 1e-4)
                    .map(|particle| (Some(particle.serial), particle.place))
                    .collect(),
                Birth::Death => dead.iter().map(|(_, place)| (None, *place)).collect(),
            };
            for (parent, place) in places.into_iter().take(room) {
                if self.chance.unit() <= child.chance {
                    self.add_brood(member, child, parent, place);
                }
            }
        }
        let homes: Vec<(u64, Vec3)> = self.particles.iter().map(|particle| (particle.serial, particle.place)).collect();
        let center = self.center;
        self.broods.retain_mut(|brood| {
            let child = &system.children[brood.member];
            let mut feeding = true;
            match child.birth {
                Birth::Always => brood.swarm.center = center + child.origin,
                Birth::Follow => {
                    let home = homes.iter().find(|(serial, _)| Some(*serial) == brood.parent);
                    feeding = home.is_some();
                    if let Some((_, place)) = home {
                        brood.swarm.center = *place + child.origin;
                    }
                }
                Birth::Spawn | Birth::Death => feeding = brood.swarm.clock < 1.0,
            }
            let quiet = Tuning { rate: if feeding { tuning.rate } else { 0.0 }, ..tuning.clone() };
            brood.swarm.advance(seconds, &quiet, outside);
            return feeding || !brood.swarm.particles.is_empty();
        });
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn emit(&mut self, system: &System, seconds: f32, tuning: &Tuning, levels: &Levels) {
        let limit = ((system.limit as f32 * tuning.count).ceil() as usize).min(MAX_PARTICLES);
        for (index, emitter) in system.emitters.iter().enumerate() {
            let first = self.clock <= f64::from(seconds) + 1e-5;
            let burst = if first && tuning.rate > 0.0 { emitter.burst } else { 0 };
            let lasting = emitter.duration <= 0.0 || self.clock <= f64::from(emitter.duration);
            let mut active = lasting;
            if emitter.period.1 > 0.0 {
                let cycle = &mut self.cycles[index];
                cycle.1 -= seconds;
                if cycle.1 <= 0.0 {
                    cycle.0 = !cycle.0;
                    let range = if cycle.0 { emitter.period } else { emitter.pause };
                    cycle.1 = self.chance.between(range.0, range.1);
                }
                active &= cycle.0;
            }
            if active {
                self.debts[index] += emitter.rate * tuning.rate * seconds * heard(emitter.ear.as_ref(), levels);
            }
            let owed = self.debts[index].floor();
            self.debts[index] -= owed;
            for _ in 0..burst + owed as usize {
                if self.particles.len() >= limit {
                    break;
                }
                let particle = self.birth(system, emitter, tuning, levels);
                self.particles.push(particle);
            }
        }
    }

    fn birth(&mut self, system: &System, emitter: &Emitter, tuning: &Tuning, levels: &Levels) -> Particle {
        self.serial += 1;
        let (offset, direction) = emitter.place(&mut self.chance);
        let speed = self.chance.between(emitter.speed.0, emitter.speed.1);
        let mut particle = Particle {
            place: self.points[emitter.point] + emitter.origin + offset,
            velocity: direction * speed,
            rotation: Vec3::ZERO,
            size: 20.0,
            color: Vec3::ONE,
            alpha: 1.0,
            age: 0.0,
            lifetime: 1.0,
            chance: self.chance.unit(),
            trail: VecDeque::new(),
            spin: Vec3::ZERO,
            base: (20.0, Vec3::ONE, 1.0),
            serial: self.serial,
        };
        for start in &system.starts {
            self.start(start, &mut particle, levels);
        }
        particle.lifetime = (particle.lifetime * tuning.lifetime).max(1e-3);
        particle.base = (particle.size * tuning.size, particle.color, particle.alpha);
        particle.size = particle.base.0;
        return particle;
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn start(&mut self, start: &Start, particle: &mut Particle, levels: &Levels) {
        let chance = &mut self.chance;
        match start {
            Start::Lifetime(low, high, exponent) => particle.lifetime = chance.curved(*low, *high, *exponent),
            Start::Size(low, high, exponent) => particle.size = chance.curved(*low, *high, *exponent),
            Start::Alpha(low, high, exponent) => particle.alpha = chance.curved(*low, *high, *exponent),
            Start::Color(low, high, exponent) => {
                particle.color = low.lerp(*high, chance.curved(0.0, 1.0, *exponent));
            }
            Start::ColorList(colors) => particle.color = colors[chance.pick(colors.len())],
            Start::Velocity(low, high) => particle.velocity += chance.vector(*low, *high),
            Start::Rotation(low, high) => particle.rotation = chance.vector(*low, *high),
            Start::Spin(low, high) => particle.spin = chance.vector(*low, *high),
            Start::Wander { speed, scale, pace, offset, phase, forward, right, ear } => {
                let place = Vec3::new(passed(self.clock, *pace), chance.between(0.0, *phase) * 10.0, 0.5);
                let angle = noise(place, 9) * PI * scale + offset;
                let turn = Quat::from_axis_angle(right.normalize_or(Vec3::Z), angle);
                let push = chance.between(speed.0, speed.1) * heard(ear.as_ref(), levels);
                particle.velocity += turn * forward.normalize_or_zero() * push;
            }
            Start::Between { count, mirror } => {
                let step = (self.serial - 1) as usize;
                let last = count - 1;
                let index = if *mirror {
                    let turn = step % (last * 2);
                    if turn > last { last * 2 - turn } else { turn }
                } else {
                    step % count
                };
                let part = index as f32 / last as f32;
                particle.place = self.points[0].lerp(self.points[1], part);
            }
            Start::Around { count, speed } => {
                let turn = ((self.serial - 1) as usize % count) as f32 / *count as f32 * TAU;
                let turn = Mat3::from_rotation_z(turn);
                particle.place = self.points[0] + turn * (particle.place - self.points[0]);
                particle.velocity += turn * chance.vector(speed.0, speed.1);
            }
        }
    }
}

fn along(span: &Span, part: f32) -> Vec3 {
    let (from, to) = span.time;
    let amount =
        if to > from { ((part - from) / (to - from)).clamp(0.0, 1.0) } else { f32::from(u8::from(part >= to)) };
    return span.value.0.lerp(span.value.1, amount);
}

fn swing(wave: &Wave, particle: &Particle, salt: u64) -> (f32, f32) {
    let mix = |range: (f32, f32), chance: f32| range.0 + (range.1 - range.0) * chance;
    let frequency = mix(wave.frequency, particle.own(salt)) * TAU;
    let angle = frequency * particle.age + mix(wave.phase, particle.own(salt + 1));
    return (angle, frequency);
}

fn change(
    particle: &mut Particle,
    changes: &[(Change, Option<Ear>)],
    forces: &[f32],
    points: &[Vec3; POINTS],
    clock: f64,
    seconds: f32,
) {
    let part = particle.part();
    let (mut size, mut color, mut alpha) = particle.base;
    for (index, ((change, _), force)) in changes.iter().zip(forces).enumerate() {
        let salt = index as u64 * 7 + 100;
        match change {
            Change::Move { gravity, drag } => {
                particle.velocity += *gravity * seconds;
                particle.velocity *= (1.0 - drag * seconds).max(0.0);
                particle.place += particle.velocity * seconds;
            }
            Change::Turn { force, drag } => {
                particle.spin += *force * seconds;
                particle.spin *= (1.0 - drag * seconds).max(0.0);
                particle.rotation += particle.spin * seconds;
            }
            Change::Fade { appear, vanish } => {
                if part < *appear {
                    alpha *= part / appear;
                } else if part > *vanish && *vanish < 1.0 {
                    alpha *= 1.0 - (part - vanish) / (1.0 - vanish);
                }
            }
            Change::Size(span) => size *= along(span, part).x,
            Change::Alpha(span) => alpha *= along(span, part).x,
            Change::Color(span) => color *= along(span, part),
            Change::PulseAlpha(wave) => {
                let (angle, _) = swing(wave, particle, salt);
                alpha *= wave.scale.0 + (wave.scale.1 - wave.scale.0) * (angle.cos() * 0.5 + 0.5);
            }
            Change::PulseSize(wave) => {
                let (angle, _) = swing(wave, particle, salt);
                size *= wave.scale.0 + (wave.scale.1 - wave.scale.0) * (angle.cos() * 0.5 + 0.5);
            }
            Change::Sway { wave, mask } => {
                let reach = wave.scale.0 + (wave.scale.1 - wave.scale.0) * particle.own(salt + 2);
                for axis in 0..3 {
                    let (angle, frequency) = swing(wave, particle, salt + 3 + axis as u64 * 2);
                    particle.place[axis] += angle.cos() * frequency * reach * mask[axis] * seconds;
                }
            }
            Change::Turbulence { speed, scale, pace, mask, phase } => {
                let start = phase.0 + (phase.1 - phase.0) * particle.own(salt);
                let push = speed.0 + (speed.1 - speed.0) * particle.own(salt + 1);
                let place =
                    particle.place * *scale * 2.0 + Vec3::new(start, start * 1.7, passed(clock, pace * scale.max(0.1)));
                particle.velocity += drift(place) * push * *mask * *force * seconds;
            }
            Change::Attract { point, origin, strength, reach } => {
                let away = points[*point] + *origin - particle.place;
                let distance = away.length();
                if distance < *reach && distance > 1e-3 {
                    particle.velocity += away / distance * *strength * *force * seconds;
                }
            }
            Change::Swirl { point, offset, axis, inner, outer } => {
                let away = particle.place - points[*point] - *offset;
                let away = away - *axis * away.dot(*axis);
                let distance = away.length();
                if distance > 1e-3 && distance < outer.0.max(inner.0) {
                    let part = ((distance - inner.0) / (outer.0 - inner.0).max(1e-3)).clamp(0.0, 1.0);
                    let speed = inner.1 + (outer.1 - inner.1) * part;
                    particle.velocity += axis.cross(away / distance) * speed * *force * seconds;
                }
            }
        }
    }
    (particle.size, particle.color, particle.alpha) = (size, color, alpha);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::package::{Package, pack};

    fn system(value: &Value) -> Rc<System> {
        let child = json!({
            "material": "m.json", "maxcount": 5, "emitter": [{ "name": "sphererandom", "rate": 50, "distancemax": 0 }],
            "initializer": [{ "name": "lifetimerandom", "min": 0.2, "max": 0.2 }],
        });
        let list = [("p.json", value.to_string()), ("child.json", child.to_string())];
        let list: Vec<(&str, &[u8])> = list.iter().map(|(name, text)| (*name, text.as_bytes())).collect();
        let files = Files::new(Package::parse(pack(&list).expect("pack")).expect("package"), None);
        return Rc::new(System::load(&files, "p.json").expect("system"));
    }

    fn run(swarm: &mut Swarm, seconds: f32, tuning: &Tuning) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        for _ in 0..(seconds * 60.0) as usize {
            let outside = Outside { pointer: Vec3::new(500.0, 0.0, 0.0), levels: Levels::default() };
            swarm.advance(1.0 / 60.0, tuning, &outside);
        }
    }

    fn steady(extra: &Value) -> Value {
        let mut root = json!({
            "material": "m.json", "maxcount": 50,
            "emitter": [{ "name": "sphererandom", "rate": 10, "distancemax": 100, "directions": "1 1 0" }],
            "initializer": [
                { "name": "lifetimerandom", "min": 2, "max": 2 }, { "name": "sizerandom", "min": 10, "max": 10 },
            ],
            "operator": [{ "name": "movement", "gravity": "0 -10 0" }],
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            root[key] = value.clone();
        }
        return root;
    }

    #[test]
    fn particles_appear_at_the_given_rate_and_die_in_time() {
        let mut swarm = Swarm::new(system(&steady(&json!({}))), 1);
        run(&mut swarm, 1.0, &Tuning::default());
        assert!((9..=11).contains(&swarm.particles.len()), "{}", swarm.particles.len());
        run(&mut swarm, 5.0, &Tuning::default());
        assert!((18..=21).contains(&swarm.particles.len()), "{}", swarm.particles.len());
        assert!(swarm.particles.iter().all(|particle| particle.age < 2.0 && particle.place.z == 0.0));
        let oldest = swarm.particles.iter().max_by(|a, b| a.age.total_cmp(&b.age)).expect("oldest");
        assert!((oldest.velocity.y + 10.0 * oldest.age).abs() < 0.5);
    }

    #[test]
    fn tuning_scales_the_whole_system() {
        let tuning = Tuning::read(&json!({ "count": 0.1, "size": 3, "rate": 10, "colorn": "1 0 0", "lifetime": 10 }));
        let mut swarm = Swarm::new(system(&steady(&json!({}))), 1);
        run(&mut swarm, 2.0, &tuning);
        assert_eq!(swarm.particles.len(), 5, "a tenth of fifty");
        assert!((swarm.particles[0].size - 30.0).abs() < 1e-3);
        assert_eq!(tuning.color, Vec3::X);
        assert_eq!(tuning.get("rate"), Some(Data::Number(10.0)));
    }

    #[test]
    fn warm_systems_start_full() {
        let mut swarm = Swarm::new(system(&steady(&json!({ "starttime": 5 }))), 1);
        swarm.advance(0.0, &Tuning::default(), &Outside::default());
        assert!(swarm.particles.len() > 15);
    }

    #[test]
    fn sound_feeds_and_pushes_particles() {
        let mut levels = Levels::default();
        levels.0[..8].fill(1.0);
        let ear = |value: Value| Ear::read(&value).expect("ear").level(&levels);
        assert!((ear(json!({ "audioprocessingmode": 1 })) - 1.0).abs() < 1e-6, "the bass on the left");
        assert!(ear(json!({ "audioprocessingmode": 2 })).abs() < 1e-6, "nothing on the right");
        let both = ear(json!({ "audioprocessingmode": 3, "audioprocessingbounds": "0 1" }));
        assert!((both - 0.5).abs() < 1e-6, "half of both sides: {both}");
        let swapped = json!({ "audioprocessingmode": 3, "audioprocessingbounds": "1 0", "audioprocessingexponent": 2 });
        assert!((ear(swapped) - 0.25).abs() < 1e-6);
        assert_eq!(Ear::read(&json!({ "audioprocessingbounds": "0 1" })), None, "off without a mode");

        let quiet = steady(&json!({ "emitter": [{ "name": "boxrandom", "rate": 60, "audioprocessingmode": 1 }] }));
        let system = system(&quiet);
        assert!(system.listens());
        let mut swarm = Swarm::new(Rc::clone(&system), 1);
        run(&mut swarm, 0.5, &Tuning::default());
        assert!(swarm.particles.is_empty(), "silence feeds nothing");
        for _ in 0..30 {
            swarm.advance(1.0 / 60.0, &Tuning::default(), &Outside { pointer: Vec3::ZERO, levels });
        }
        assert!(swarm.particles.len() > 10);
    }

    #[test]
    fn values_change_over_a_life() {
        let mut swarm = Swarm::new(
            system(&steady(&json!({ "operator": [
                { "name": "alphafade", "fadeintime": 0.25, "fadeouttime": 0.75 },
                { "name": "sizechange", "startvalue": 1, "endvalue": 0 },
                { "name": "colorchange", "startvalue": "1 1 1", "endvalue": "0 1 1", "endtime": 0.5 },
            ] }))),
            3,
        );
        run(&mut swarm, 3.0, &Tuning::default());
        for particle in &swarm.particles {
            let part = particle.part();
            assert!((particle.size - 10.0 * (1.0 - part)).abs() < 0.01);
            assert!((particle.color.x - (1.0 - part * 2.0).max(0.0)).abs() < 0.01);
            let alpha = if part < 0.25 { part * 4.0 } else { ((1.0 - part) * 4.0).min(1.0) };
            assert!((particle.alpha - alpha).abs() < 0.01);
        }
    }

    #[test]
    fn control_points_follow_the_pointer_and_pull() {
        let attract = json!({
            "controlpoint": [{ "id": 0, "offset": "0 0 0" }, { "id": 1, "flags": 1, "offset": "0 0 0" }],
            "operator": [
                { "name": "controlpointattract", "controlpoint": 1, "scale": 500, "threshold": 5000 },
                { "name": "movement" },
            ],
        });
        let mut swarm = Swarm::new(system(&steady(&attract)), 3);
        run(&mut swarm, 2.0, &Tuning::default());
        let oldest = swarm.particles.iter().max_by(|a, b| a.age.total_cmp(&b.age)).expect("oldest");
        assert!(oldest.velocity.x > 100.0, "pulled to the pointer on the right");
    }

    #[test]
    fn children_are_born_with_their_parents_and_leave_with_them() {
        for (kind, few) in [("eventfollow", 1), ("eventdeath", 0), ("static", 1)] {
            let root = steady(&json!({ "children": [{ "name": "child.json", "type": kind }], "maxcount": 1 }));
            let mut swarm = Swarm::new(system(&root), 5);
            run(&mut swarm, 1.0, &Tuning::default());
            let mut families = 0;
            swarm.visit(&mut |_| families += 1);
            assert_eq!(families - 1, few, "{kind}");
        }
        let root = steady(&json!({ "children": [{ "name": "child.json", "type": "eventfollow" }] }));
        let mut swarm = Swarm::new(system(&root), 5);
        run(&mut swarm, 1.0, &Tuning::default());
        for brood in &swarm.broods {
            let home = swarm.particles.iter().find(|particle| Some(particle.serial) == brood.parent).expect("parent");
            assert!(brood.swarm.center.distance(home.place) < 1.0);
        }
    }

    #[test]
    fn ropes_keep_a_short_history() {
        let root = steady(&json!({ "renderer": [{ "name": "ropetrail", "length": 0.5, "segments": 5 }] }));
        let mut swarm = Swarm::new(system(&root), 5);
        run(&mut swarm, 2.0, &Tuning::default());
        assert!(swarm.particles.iter().all(|particle| particle.trail.len() <= 6));
        assert!(swarm.particles.iter().any(|particle| particle.trail.len() == 6));
        let ends = |particle: &Particle| (particle.trail.front().copied(), particle.trail.back().copied());
        assert!(swarm.particles.iter().filter(|particle| particle.age > 1.0).all(|particle| {
            let (first, last) = ends(particle);
            return first == Some(particle.place) && last != first;
        }));
    }

    #[test]
    fn sequences_line_particles_up_between_points() {
        let root = steady(&json!({
            "controlpoint": [{ "id": 0, "offset": "0 0 0" }, { "id": 1, "offset": "90 0 0" }],
            "initializer": [
                { "name": "lifetimerandom", "min": 9, "max": 9 },
                { "name": "mapsequencebetweencontrolpoints", "count": 10, "limitbehavior": "mirror" },
            ],
            "operator": [],
        }));
        let mut swarm = Swarm::new(system(&root), 5);
        run(&mut swarm, 1.05, &Tuning::default());
        let places: Vec<f32> = swarm.particles.iter().take(3).map(|particle| particle.place.x).collect();
        assert_eq!(places, [0.0, 10.0, 20.0]);
    }
}
