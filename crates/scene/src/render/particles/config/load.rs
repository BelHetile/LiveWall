use std::rc::Rc;

use serde_json::Value;

use crate::render::particles::image::LayerImage;
use crate::render::particles::math::{V3, v3};
use crate::render::particles::path::LayerPath;

use super::{
    Audio, CONTROL_POINTS, Child, Config, ControlPoint, Emitter, Entry, MAX_CHILD_INSTANCES,
    MAX_DEPTH, MAX_PARTICLES, MAX_SYSTEMS, MAX_TRAIL_POINTS, Operator, OperatorKind, Props,
    Renderer, RendererKind, Shape, Trigger, mirrors,
};

pub struct ConfigLoader<'a> {
    pub props: &'a Props,
    pub is_3d: bool,
    pub scene_version: i32,
    pub resolve: &'a mut dyn FnMut(&str) -> Option<Value>,
    pub skipped: Vec<String>,
    systems: usize,
    trail_points: usize,
    pub(super) collision_models: usize,
    pub(super) static_collisions: usize,
}

impl<'a> ConfigLoader<'a> {
    pub fn new(
        props: &'a Props,
        is_3d: bool,
        scene_version: i32,
        resolve: &'a mut dyn FnMut(&str) -> Option<Value>,
    ) -> Self {
        return Self {
            props,
            is_3d,
            scene_version,
            resolve,
            skipped: Vec::new(),
            systems: 0,
            trail_points: 0,
            collision_models: 0,
            static_collisions: 0,
        };
    }

    pub fn load(&mut self, json: &Value) -> Rc<Config> {
        return self.system(json, 0, 1);
    }

    pub(super) fn pick<T>(&self, flat: T, deep: T) -> T {
        return if self.is_3d { deep } else { flat };
    }

    fn system(&mut self, json: &Value, depth: usize, instances: usize) -> Rc<Config> {
        let entry = Entry::new(json, self.props);
        let index = self.systems;
        self.systems += 1;
        let mut config = Config {
            index,
            material: entry.text("material").map(str::to_owned),
            max_count: entry.integer("maxcount", 0).clamp(0, MAX_PARTICLES) as usize,
            start_time: entry.number("starttime", 0.0),
            flags: entry.integer("flags", 0) & 0xFF,
            tints_births: true,
            random_frame: entry
                .text("animationmode")
                .is_some_and(|mode| mode.eq_ignore_ascii_case("randomframe")),
            sequence_multiplier: entry.number("sequencemultiplier", 1.0),
            emitters: Vec::new(),
            initializers: Vec::new(),
            operators: Vec::new(),
            renderers: Vec::new(),
            children: Vec::new(),
            control_points: [ControlPoint::default(); CONTROL_POINTS],
            control_point_count: 0,
        };
        for (position, point) in entry.list("controlpoint").iter().enumerate() {
            let id = point.integer("id", position as i32);
            let Some(slot) = config.control_points.get_mut(id as usize) else {
                continue;
            };
            *slot = ControlPoint {
                offset: point.vector("offset", V3::ZERO),
                flags: point.integer("flags", 0),
                parent: point.integer("parentcontrolpoint", 0) as u32 as usize,
            };
        }
        for emitter in entry.list("emitter") {
            self.emitter(&mut config, &emitter);
        }
        for initializer in entry.list("initializer") {
            self.initializer(&mut config, &initializer);
        }
        for operator in entry.list("operator") {
            self.operator(&mut config, &operator);
        }
        let first_operator = entry.list("operator").into_iter().next();
        if let Some(first) = first_operator
            && first.name() == "movementpath"
            && first.integer("mode", 0) >= 1
            && let Some(target) = config
                .operators
                .iter()
                .rposition(|item| matches!(item.kind, OperatorKind::MovementPath(_)))
        {
            config.operators.insert(
                0,
                Operator {
                    kind: OperatorKind::RestorePathVelocity(target + 1),
                    blend: None,
                },
            );
            config.operators.push(Operator {
                kind: OperatorKind::AddPathVelocity(target + 1),
                blend: None,
            });
        }
        self.renderers(&mut config, &entry, instances);
        for child in entry.list("children") {
            self.child(&mut config, &child, depth, instances);
        }
        config.tints_births = self.scene_version < 5 || !config.has_color();
        return Rc::new(config);
    }

    fn renderers(&mut self, config: &mut Config, entry: &Entry, instances: usize) {
        if !entry.get("renderer").is_some_and(Value::is_array) {
            let sprite = serde_json::json!({ "name": "sprite" });
            config
                .renderers
                .extend(Renderer::new(&Entry::new(&sprite, self.props)));
            return;
        }
        for item in entry.list("renderer") {
            let Some(renderer) = Renderer::new(&item) else {
                self.skipped.push(format!("renderer {}", item.name()));
                continue;
            };
            if renderer.kind == RendererKind::RopeTrail {
                let points = instances
                    .saturating_mul(config.max_count)
                    .saturating_mul(renderer.segments);
                if self.trail_points.saturating_add(points) > MAX_TRAIL_POINTS {
                    self.skipped.push("renderer ropetrail (too long)".into());
                    continue;
                }
                self.trail_points += points;
            }
            config.renderers.push(renderer);
        }
    }

    fn emitter(&mut self, config: &mut Config, entry: &Entry) {
        let name = entry.name();
        let (shape, directions, distance_max) = match name.as_str() {
            "sphererandom" => (
                Shape::Sphere,
                v3(1.0, 1.0, 0.0),
                V3::splat(self.pick(256.0, 1.0)),
            ),
            "boxrandom" => (
                Shape::Box,
                self.pick(v3(1.0, 1.0, 0.0), V3::ONE),
                self.pick(v3(256.0, 256.0, 0.0), V3::ONE),
            ),
            "layerpath" | "layerimage" => (Shape::Sphere, V3::ZERO, V3::ZERO),
            _ => {
                self.skipped.push(format!("emitter {name}"));
                return;
            }
        };
        let flags = entry.integer("flags", 0);
        let sequential = match entry.get("sequential") {
            Some(Value::Bool(flag)) => *flag,
            _ => entry.integer("sequential", 0) != 0,
        };
        let path = (name == "layerpath").then(|| {
            LayerPath::new(
                entry.number("start", 0.0),
                entry.number("end", 1.0),
                entry.number("exponent", 1.0),
                entry.number("sequencecount", 32.0),
                entry.vector("direction", v3(1.0, 0.0, 0.0)),
                sequential,
                mirrors(entry),
            )
        });
        let image = (name == "layerimage").then(|| {
            LayerImage::new(
                entry.has("flags"),
                flags,
                self.is_3d,
                entry
                    .has("offsetmin")
                    .then(|| entry.vector("offsetmin", V3::ZERO)),
                entry
                    .has("offsetmax")
                    .then(|| entry.vector("offsetmax", V3::ZERO)),
            )
        });
        let control_point = if path.is_some() || image.is_some() {
            0
        } else {
            (entry.integer("controlpoint", 0) as u32).min(7) as usize
        };
        if path.is_none() && image.is_none() {
            config.use_points(&[control_point]);
        }
        let period = |low: &str, high: &str, min: f32, max: f32| {
            let max = entry.number(high, max);
            return (entry.number(low, min).min(max), max);
        };
        config.emitters.push(Emitter {
            shape,
            origin: entry.vector("origin", V3::ZERO),
            control_point,
            directions: entry.vector("directions", directions),
            sign: entry.vector("sign", V3::ZERO),
            distance_min: entry.vector("distancemin", V3::ZERO),
            distance_max: entry.vector("distancemax", distance_max),
            cone: entry.number("cone", 0.0),
            speed_min: entry.number("speedmin", if image.is_some() { 0.1 } else { 0.0 }),
            speed_max: entry.number("speedmax", if image.is_some() { 0.2 } else { 0.0 }),
            rate: entry.number("rate", 10.0),
            instantaneous: entry.integer("instantaneous", 0).max(0) as usize,
            duration: entry.number("duration", 0.0),
            delay: entry.number("delay", 0.0),
            periodic: flags & 4 != 0,
            one_per_frame: flags & 2 != 0,
            period_duration: period("minperiodicduration", "maxperiodicduration", 2.0, 3.0),
            period_delay: period("minperiodicdelay", "maxperiodicdelay", 1.0, 2.0),
            max_per_period: entry.integer("maxtoemitperperiod", 0).max(0) as usize,
            audio: Audio::new(entry),
            path,
            image,
        });
    }

    fn child(&mut self, config: &mut Config, entry: &Entry, depth: usize, instances: usize) {
        let path = entry
            .text("name")
            .or_else(|| entry.text("particle"))
            .unwrap_or_default();
        let trigger = match entry.text("type").map(str::to_lowercase).as_deref() {
            None | Some("" | "static") => Trigger::Always,
            Some("eventfollow") => Trigger::Follow,
            Some("eventspawn") => Trigger::Spawn,
            Some("eventdeath") => Trigger::Death,
            Some(other) => {
                self.skipped.push(format!("child {path} ({other})"));
                return;
            }
        };
        if depth >= MAX_DEPTH || self.systems >= MAX_SYSTEMS {
            self.skipped.push(format!("child {path} (too many)"));
            return;
        }
        let scale = entry.vector("scale", V3::ONE);
        if scale.0.contains(&0.0) {
            return;
        }
        let Some(json) = (self.resolve)(path) else {
            self.skipped.push(format!("child {path} (missing)"));
            return;
        };
        let max_count = entry.integer("maxcount", 10).clamp(0, MAX_CHILD_INSTANCES) as usize;
        let instances = if trigger == Trigger::Always {
            instances
        } else {
            instances.saturating_mul(max_count)
        };
        config.children.push(Child {
            trigger,
            origin: entry.vector("origin", V3::ZERO),
            angles: entry.vector("angles", V3::ZERO),
            scale,
            flags: entry.integer("flags", 0),
            control_point_start: entry.integer("controlpointstartindex", 0) as u8 as usize,
            probability: entry.number("probability", 1.0),
            max_count,
            config: self.system(&json, depth + 1, instances),
        });
    }
}
