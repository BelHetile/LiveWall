use std::f32::consts::{PI, TAU};

use serde_json::Value;

use crate::render::particles::math::{V3, rgb_to_hsv, v3};
use crate::render::particles::remap::{Inherit, Remap, RemapValue};

use super::ConfigLoader;
use super::{
    Attract, Audio, Blend, Boids, CONTROL_POINTS, Config, Entry, ForcePath, HsvRandom, Initializer,
    MovementPath, Operator, OperatorKind, Oscillation, PositionOffset, Quad, Ramp, Response, Ring,
    SequenceAround, SequenceBetween, Spread, Turbulence, TurbulentVelocity, Vortex, axis_or_z,
    mirrors, unit_clamped,
};

impl ConfigLoader<'_> {
    pub(super) fn initializer(&mut self, config: &mut Config, entry: &Entry) {
        let name = entry.name();
        let exponent = entry.number("exponent", 1.0);
        let scalar = |min: f32, max: f32| Spread {
            min: entry.number("min", min),
            max: entry.number("max", max),
            exponent,
        };
        let vector = |min: V3, max: V3| Spread {
            min: entry.vector("min", min),
            max: entry.vector("max", max),
            exponent,
        };
        let initializer = match name.as_str() {
            "lifetimerandom" => Initializer::Lifetime(scalar(0.0, 1.0)),
            "sizerandom" => Initializer::Size(scalar(self.pick(5.0, 0.001), self.pick(50.0, 1.0))),
            "alpharandom" => Initializer::Alpha(scalar(0.05, 1.0)),
            "colorrandom" => Initializer::Color(vector(V3::ZERO, V3::splat(255.0))),
            "hsvcolorrandom" => Initializer::HsvColor(HsvRandom::new(entry)),
            "colorlist" => Initializer::ColorList {
                hsv: self.color_list(entry),
                noise: v3(
                    entry.number("huenoise", 0.0),
                    entry.number("saturationnoise", 0.0),
                    entry.number("valuenoise", 0.0),
                ),
            },
            "velocityrandom" => {
                let limit = self.pick(v3(32.0, 32.0, 0.0), V3::ONE);
                Initializer::Velocity(vector(-limit, limit))
            }
            "rotationrandom" => Initializer::Rotation(vector(V3::ZERO, v3(0.0, 0.0, TAU))),
            "angularvelocityrandom" => {
                Initializer::AngularVelocity(vector(v3(0.0, 0.0, -5.0), v3(0.0, 0.0, 5.0)))
            }
            "inheritcontrolpointvelocity" => {
                let point = entry.integer("controlpoint", 0);
                if !(0..CONTROL_POINTS as i32).contains(&point) {
                    return;
                }
                config.use_points(&[point as usize]);
                Initializer::ControlPointVelocity {
                    point: point as usize,
                    min: entry.number("min", 0.1),
                    max: entry.number("max", 0.2),
                }
            }
            "turbulentvelocityrandom" => Initializer::TurbulentVelocity(TurbulentVelocity {
                speed: (
                    entry.number("speedmin", self.pick(100.0, 0.5)),
                    entry.number("speedmax", self.pick(250.0, 1.0)),
                ),
                phase: (entry.number("phasemin", 0.0), entry.number("phasemax", 0.1)),
                time_scale: entry.number("timescale", 1.0),
                scale: entry.number("scale", 1.0),
                offset: entry.number("offset", 0.0),
                forward: entry.vector("forward", v3(0.0, 1.0, 0.0)),
                right: entry.vector("right", v3(0.0, 0.0, 1.0)).normalized(),
                audio: Audio::new(entry),
            }),
            "positionoffsetrandom" => Initializer::PositionOffset(PositionOffset {
                directions: entry.vector("directions", self.pick(v3(1.0, 1.0, 0.0), V3::ONE)),
                sign: entry.vector("sign", V3::ZERO),
                scale: entry.number("scale", self.pick(0.001, 1.0)),
                distance: entry.number("distance", self.pick(100.0, 0.1)),
                time_scale: entry.number("timescale", 1.0),
                octaves: entry.integer("octaves", 6).clamp(1, 8) as u32,
            }),
            "mapsequencearoundcontrolpoint" => {
                let field = SequenceAround::new(entry);
                config.use_points(&[field.control_point]);
                Initializer::SequenceAround(field)
            }
            "mapsequencebetweencontrolpoints" => {
                let bounds = entry.vector("bounds", v3(0.0, 1.0, 0.0));
                let field = SequenceBetween {
                    count: entry.number("count", 32.0),
                    bounds: (bounds[0], bounds[1]),
                    mirror: mirrors(entry),
                    start: entry.control_point("controlpointstart", 0),
                    end: entry.control_point("controlpointend", 1),
                    flags: entry.integer("flags", 0),
                    arc_amount: entry.number("arcamount", 0.3),
                    arc_direction: entry.vector("arcdirection", v3(0.0, 1.0, 0.0)),
                    size_reduction: entry.number("sizereductionamount", 0.9),
                };
                config.use_points(&[field.start, field.end]);
                Initializer::SequenceBetween(field)
            }
            "remapinitialvalue" => {
                let remap = Remap::new(entry, RemapValue::MaxLifetime);
                config.use_points(&remap.points());
                Initializer::Remap(remap)
            }
            "inheritinitialvaluefromevent" => {
                Initializer::Inherit(Inherit::new(entry, Inherit::SetColor))
            }
            _ => {
                self.skipped.push(format!("initializer {name}"));
                return;
            }
        };
        config.initializers.push(initializer);
    }

    pub(super) fn color_list(&self, entry: &Entry) -> Vec<V3> {
        if !entry.has("colors") {
            return vec![rgb_to_hsv(V3::ONE)];
        }
        let colors: Vec<V3> = entry
            .get("colors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|color| {
                let holder = serde_json::json!({ "color": color });
                let color = Entry::new(&holder, self.props);
                return color
                    .components("color")
                    .map(|_| rgb_to_hsv(color.vector("color", V3::ONE)));
            })
            .collect();
        return if colors.is_empty() {
            vec![v3(0.0, 1.0, 1.0)]
        } else {
            colors
        };
    }

    pub(super) fn operator(&mut self, config: &mut Config, entry: &Entry) {
        let name = entry.name();
        let start_time = entry.number("starttime", 0.0);
        let end_time = entry.number("endtime", 1.0);
        let ramp = Ramp {
            start_time,
            end_time,
            start: entry.number("startvalue", 1.0),
            end: entry.number("endvalue", 0.0),
        };
        let wave = |scale: (f32, f32), frequency: (f32, f32)| Oscillation {
            frequency: (
                entry.number("frequencymin", frequency.0),
                entry.number("frequencymax", frequency.1),
            ),
            scale: (
                entry.number("scalemin", scale.0),
                entry.number("scalemax", scale.1),
            ),
            phase: (
                entry.number("phasemin", 0.0),
                entry.number("phasemax", 2.0 * PI),
            ),
        };
        let point = entry.control_point("controlpoint", 0);
        let kind = match name.as_str() {
            "movement" => OperatorKind::Movement {
                gravity: entry.vector("gravity", V3::ZERO),
                drag: entry.number("drag", 0.0),
                speed_limit: entry.number("gravityspeedlimit", 0.0).max(0.0),
                flags: entry.integer("flags", 0),
            },
            "angularmovement" => OperatorKind::AngularMovement {
                force: entry.vector("force", V3::ZERO),
                drag: entry.number("drag", 0.0),
            },
            "alphafade" => OperatorKind::AlphaFade {
                fade_in: entry.number("fadeintime", 0.5),
                fade_out: entry.number("fadeouttime", 0.5),
            },
            "sizechange" => OperatorKind::SizeChange(ramp),
            "alphachange" => OperatorKind::AlphaChange(ramp),
            "colorchange" => OperatorKind::ColorChange(Ramp {
                start_time,
                end_time,
                start: entry.vector("startvalue", V3::ONE),
                end: entry.vector("endvalue", V3::ZERO),
            }),
            "oscillateposition" => OperatorKind::OscillatePosition {
                wave: wave((0.0, self.pick(10.0, 0.5)), (1.0, 5.0)),
                mask: entry.vector("mask", v3(1.0, 1.0, 0.0)),
                only_when_moving: entry.flag("onlywhenmoving"),
            },
            "oscillatealpha" => OperatorKind::OscillateAlpha(wave((0.0, 1.0), (1.0, 10.0))),
            "oscillatesize" => OperatorKind::OscillateSize(wave((0.8, 1.2), (1.0, 10.0))),
            "capvelocity" => {
                OperatorKind::CapVelocity(entry.number("maxspeed", self.pick(100.0, 1.0)))
            }
            "turbulence" => OperatorKind::Turbulence(Turbulence {
                mask: entry.vector("mask", self.pick(v3(1.0, 1.0, 0.0), V3::ONE)),
                scale: entry.number("scale", self.pick(0.01, 0.5)),
                speed: (
                    entry.number("speedmin", self.pick(500.0, 1.0)),
                    entry.number("speedmax", self.pick(1000.0, 5.0)),
                ),
                phase: (entry.number("phasemin", 0.0), entry.number("phasemax", 0.0)),
                time_scale: entry.number("timescale", self.pick(20.0, 1.0)),
                audio: Audio::new(entry),
            }),
            "controlpointattract" => {
                let flags = entry.integer("flags", 2);
                if flags & 4 == 0 {
                    config.use_points(&[point]);
                }
                OperatorKind::Attract(Attract {
                    control_point: point,
                    scale: entry.number("scale", self.pick(512.0, 20.0)),
                    threshold: entry.number("threshold", self.pick(512.0, 5.0)),
                    delete_threshold_squared: entry
                        .number("deletethreshold", self.pick(15.0, 0.5))
                        .powi(2),
                    flags,
                    max_downward_speed: entry.number("maxdownwardspeed", 0.0).max(0.0),
                    lift: entry.number("lift", 0.0),
                    marks_static_collision: false,
                })
            }
            "vortex" | "vortex_v2" => {
                config.use_points(&[point]);
                let vortex = Vortex {
                    control_point: point,
                    offset: entry.vector("offset", V3::ZERO),
                    axis: axis_or_z(entry.vector("axis", v3(0.0, 0.0, 1.0))),
                    inner: entry.number("distanceinner", self.pick(500.0, 1.0)),
                    outer: entry.number("distanceouter", self.pick(650.0, 2.0)),
                    speed_inner: entry.number("speedinner", self.pick(2500.0, 1.0)),
                    speed_outer: entry.number("speedouter", 0.0),
                    flags: entry.integer("flags", 0),
                    audio: Audio::new(entry),
                };
                if name == "vortex" {
                    OperatorKind::Vortex(vortex)
                } else {
                    let center_force = if vortex.flags & 2 != 0 {
                        entry.number("centerforce", 1.0)
                    } else {
                        0.0
                    };
                    let ring = Ring {
                        radius: entry.number("ringradius", self.pick(300.0, 1.0)),
                        width: entry.number("ringwidth", self.pick(50.0, 0.2)),
                        pull_distance: entry.number("ringpulldistance", self.pick(50.0, 0.25)),
                        pull_force: entry.number("ringpullforce", self.pick(10.0, 0.05)),
                        center_force,
                    };
                    OperatorKind::VortexRing(vortex, ring)
                }
            }
            "boids" => OperatorKind::Boids(Boids {
                separation_threshold: entry.number("separationthreshold", self.pick(20.0, 0.02)),
                neighbor_threshold: entry.number("neighborthreshold", self.pick(50.0, 0.2)),
                max_speed: entry.number("maxspeed", self.pick(500.0, 1.0)),
                separation: entry.number("separationfactor", 15.0),
                alignment: entry.number("alignmentfactor", 1.0),
                cohesion: entry.number("cohesionfactor", 2.0),
                flags: entry.integer("flags", 1),
            }),
            "maintaindistancetocontrolpoint" => {
                config.use_points(&[point]);
                OperatorKind::MaintainDistance {
                    point,
                    distance: entry.number("distance", self.pick(200.0, 1.0)),
                    strength: entry.number("variablestrength", 0.0),
                }
            }
            "maintaindistancebetweencontrolpoints" => {
                let start = entry.control_point("controlpointstart", 0);
                let end = entry.control_point("controlpointend", 1);
                config.use_points(&[start, end]);
                OperatorKind::MaintainBetween { start, end }
            }
            "reducemovementnearcontrolpoint" => {
                config.use_points(&[point]);
                let reduction = entry.number("reductioninner", 100.0);
                let outer = entry.number("reductionouter", 0.0);
                OperatorKind::ReduceMovement {
                    point,
                    inner: entry.number("distanceinner", self.pick(100.0, 0.5)),
                    outer: entry.number("distanceouter", self.pick(350.0, 1.0)),
                    reduction,
                    reduction_delta: if reduction == outer {
                        1.0
                    } else {
                        outer - reduction
                    },
                }
            }
            "collisionplane" => {
                config.use_points(&[point]);
                OperatorKind::CollisionPlane {
                    normal: entry.vector("plane", v3(0.0, 1.0, 0.0)),
                    distance: entry.number("distance", self.pick(-150.0, 0.0)),
                    point,
                    response: Response::new(entry),
                }
            }
            "collisionsphere" => {
                config.use_points(&[point]);
                OperatorKind::CollisionSphere {
                    center: entry.vector("origin", self.pick(v3(0.0, -200.0, 0.0), V3::ZERO)),
                    radius: entry.number("radius", self.pick(50.0, 1.0)),
                    point,
                    response: Response::new(entry),
                }
            }
            "collisionbox" => return,
            "collisionbounds" => OperatorKind::CollisionBounds(Response::new(entry)),
            "collisionquad" => {
                config.use_points(&[point]);
                let normal = entry.vector("plane", v3(0.0, 1.0, 0.0)).normalized();
                let forward = entry.vector("forward", v3(0.0, 0.0, 1.0)).normalized();
                let side = normal.cross(forward).normalized();
                let size = entry.vector("size", self.pick(v3(200.0, 200.0, 0.0), V3::ONE));
                OperatorKind::CollisionQuad(Quad {
                    origin: entry.vector("origin", self.pick(v3(0.0, -150.0, 0.0), V3::ZERO)),
                    normal,
                    forward: side.cross(normal).normalized(),
                    side,
                    half_size: (size[0] * 0.5, size[1] * 0.5),
                    control_point: point,
                    response: Response::new(entry),
                })
            }
            "collisionmodel" => {
                let index = self.collision_models;
                self.collision_models += 1;
                OperatorKind::CollisionModel {
                    index,
                    response: Response::new(entry),
                }
            }
            "collisionmodelstatic" => {
                let index = self.static_collisions;
                self.static_collisions += 1;
                let precision = match entry.text("collisionprecision") {
                    Some("medium") => 0.1,
                    Some("coarse") => 0.5,
                    _ => 0.0,
                };
                if precision > 0.0 {
                    let duplicate = config.operators.iter().any(|item| {
                        return matches!(
                            item.kind,
                            OperatorKind::CollisionModelStatic { precision: p, .. } if p > 0.0
                        );
                    });
                    if duplicate {
                        return;
                    }
                    if entry.integer("flags", 0) & 8 != 0 {
                        for item in &mut config.operators {
                            if let OperatorKind::Attract(field) = &mut item.kind
                                && field.flags & 4 != 0
                            {
                                field.marks_static_collision = true;
                            }
                        }
                    }
                }
                OperatorKind::CollisionModelStatic {
                    index,
                    precision,
                    response: Response::new(entry),
                }
            }
            "movementpath" => {
                let speed_min = entry.number("speedmin", 100.0);
                OperatorKind::MovementPath(MovementPath {
                    gravity: entry.vector("gravity", V3::ZERO),
                    drag: entry.number("drag", 0.0).min(0.999_999_9),
                    flags: entry.integer("flags", 0),
                    start: unit_clamped(entry.number("start", 0.0)),
                    end: unit_clamped(entry.number("end", 1.0)),
                    speed_min,
                    speed_range: entry.number("speedmax", 100.0) - speed_min,
                    laps: entry.number("laps", 1.0),
                    travel_mode: entry.integer("travelmode", 0).clamp(0, 2),
                    mode: entry.integer("mode", 0).clamp(0, 1),
                    end_behavior: entry.integer("endbehavior", 0).clamp(0, 5),
                })
            }
            "forcepath" => OperatorKind::ForcePath(ForcePath {
                strength: entry.number("strength", 10.0),
                attraction: entry.number("attraction", 10.0),
                damping: entry.number("damping", 0.0).max(0.0),
                radius: entry.number("radius", 0.0).max(0.0),
                start: unit_clamped(entry.number("start", 0.0)),
                end: unit_clamped(entry.number("end", 1.0)),
            }),
            "remapvalue" => {
                let remap = Remap::new(entry, RemapValue::LifetimeFraction);
                config.use_points(&remap.points());
                OperatorKind::Remap(remap)
            }
            "inheritvaluefromevent" => {
                OperatorKind::Inherit(Inherit::new(entry, Inherit::SetColorOpacity))
            }
            _ => {
                self.skipped.push(format!("operator {name}"));
                return;
            }
        };
        let blend =
            if name.starts_with("collision") || name == "movementpath" || name == "forcepath" {
                None
            } else {
                Blend::new(entry)
            };
        config.operators.push(Operator { kind, blend });
    }
}
