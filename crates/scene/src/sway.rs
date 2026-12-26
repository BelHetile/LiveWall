use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};

use glam::{Mat4, Vec2, Vec3, Vec3Swizzles};
use serde_json::Value;

use crate::value::{flag, number, vec3};

const STEP: f32 = 1.0 / 120.0;
const MAX_STEPS: usize = 24;
const MAX_REACH: usize = 16;
const PASSES: usize = 12;
const GRAVITY: f32 = 9.81;
const TIP: f32 = 100.0;
const TINY: f32 = 1e-4;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pull {
    stiffness: f32,
    friction: f32,
    // The part of a movement of the parent the bone does not take at once.
    lag: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rope {
    stretches: bool,
    free: bool,
    friction: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Reach {
    depth: usize,
    keeps_turn: bool,
    rope: Option<Rope>,
}

// What the editor calls bone constraints. Angles are turns around the axis that looks at the viewer.
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    turn: Option<Pull>,
    shift: Option<Pull>,
    reach: Option<Reach>,
    axes: Vec3,
    farthest: f32,
    limits: (f32, f32),
    torque: f32,
    gravity: Vec3,
    tip: Vec3,
}

#[derive(Debug, Clone, Copy, Default)]
struct State {
    seen: bool,
    place: Vec3,
    tip: Vec3,
    angle: f32,
    spin: f32,
    offset: Vec3,
    speed: Vec3,
}

#[derive(Debug, Clone, Copy)]
struct Knot {
    place: Vec3,
    last: Vec3,
}

// Everything bones remember between frames, in the space of the scene: moving the whole layer swings them too.
#[derive(Debug, Clone, Default)]
pub struct Sway {
    states: BTreeMap<usize, State>,
    ropes: BTreeMap<usize, Vec<Knot>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Air {
    pub to_scene: Mat4,
    pub to_local: Mat4,
    pub seconds: f32,
}

fn present(value: &Value, fallback: bool) -> bool {
    return if value.is_null() { fallback } else { flag(value, fallback) };
}

fn known(value: &Value, fallback: f32) -> f32 {
    let found = if value.is_null() { fallback } else { number(value, fallback) };
    return if found.is_finite() { found } else { fallback };
}

fn direction(value: &Value, fallback: Vec3) -> Vec3 {
    let found = if value.is_null() { fallback } else { vec3(value, fallback) };
    return if found.is_finite() { found } else { fallback };
}

fn wrapped(angle: f32) -> f32 {
    let angle = angle.rem_euclid(TAU);
    return if angle > PI { angle - TAU } else { angle };
}

fn heading(vector: Vec3) -> Option<f32> {
    return (vector.xy().length() > TINY).then(|| vector.y.atan2(vector.x));
}

fn moved(place: Vec3, turn: f32, from: Vec3) -> Mat4 {
    return Mat4::from_translation(place) * Mat4::from_rotation_z(turn) * Mat4::from_translation(-from);
}

impl Air {
    pub fn new(to_scene: Mat4, seconds: f32) -> Self {
        let back = to_scene.inverse();
        let usable = back.is_finite() && to_scene.is_finite();
        let (to_scene, to_local) = if usable { (to_scene, back) } else { (Mat4::IDENTITY, Mat4::IDENTITY) };
        return Self { to_scene, to_local, seconds: seconds.clamp(0.0, 0.2) };
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn steps(&self) -> (usize, f32) {
        let steps = ((self.seconds / STEP).ceil() as usize).clamp(1, MAX_STEPS);
        return (steps, self.seconds / steps as f32);
    }
}

impl Rules {
    pub fn read(note: &str) -> Option<Self> {
        let note: Value = serde_json::from_str(note).ok()?;
        let (spring, rigid) = (present(&note["se"], false), present(&note["re"], false));
        let reaching = present(&note["ik"], false);
        if !spring && !rigid && !reaching {
            return None;
        }
        let pull = |stiffness: &str, friction: &str, inertia: &str| Pull {
            stiffness: if spring { known(&note[stiffness], 200.0).clamp(0.0, 5000.0) } else { 0.0 },
            friction: known(&note[friction], 20.0).clamp(0.0, 200.0),
            lag: 1.0 - (known(&note[inertia], 30.0) / 100.0).clamp(0.0, 1.0),
        };
        let swings = spring || rigid;
        let turns = swings && present(&note["r"], true) && present(&note["raz"], true);
        let rope = (reaching && note["ikm"].as_str() == Some("rope")).then(|| Rope {
            stretches: present(&note["ikse"], true),
            free: present(&note["ikfe"], false),
            friction: known(&note["tf"], 5.0).clamp(0.0, 200.0),
        });
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let depth = (known(&note["ikd"], 2.0).round().max(1.0) as usize).min(MAX_REACH);
        let axis = |name: &str| f32::from(u8::from(present(&note[name], true)));
        let limited = present(&note["la"], false);
        let (low, high) = (direction(&note["lamin"], Vec3::NEG_Z * PI).z, direction(&note["lamax"], Vec3::Z * PI).z);
        let down = direction(&note["gd"], Vec3::NEG_Y).normalize_or_zero();
        let pulled = present(&note["ge"], false) && (rigid || rope.is_some());
        let named = direction(&note["tp"], Vec3::ZERO);
        let size = known(&note["s"], 0.0);
        let made = direction(&note["a"], Vec3::X).normalize_or(Vec3::X) * if size > 0.0 { size } else { TIP };
        return Some(Self {
            turn: turns.then(|| pull("rs", "rf", "ri")),
            shift: (swings && present(&note["t"], false)).then(|| pull("ts", "tf", "ti")),
            reach: reaching.then(|| Reach { depth, keeps_turn: present(&note["ikr"], true), rope }),
            axes: Vec3::new(axis("tax"), axis("tay"), axis("taz")),
            farthest: known(&note["tm"], 100.0).max(0.0),
            limits: if limited { (low.min(high), high.max(low)) } else { (f32::NEG_INFINITY, f32::INFINITY) },
            torque: if present(&note["lt"], false) { known(&note["ltmax"], 100.0).max(0.0) } else { f32::INFINITY },
            gravity: if pulled { down * known(&note["m"], 20.0) } else { Vec3::ZERO },
            tip: if named.length() > TINY { named } else { made },
        });
    }

    // How many bones above this one turn to let it reach its place.
    pub fn depth(&self) -> Option<usize> {
        return self.reach.as_ref().map(|reach| reach.depth);
    }
}

impl State {
    fn turn(&mut self, rules: &Rules, pull: &Pull, tip: Vec3, down: Vec3, air: &Air) {
        let (steps, step) = air.steps();
        let (pointing, falling) = (heading(tip), heading(down));
        for _ in 0..steps {
            let mut force = (-pull.stiffness * self.angle).clamp(-rules.torque, rules.torque);
            if let (Some(pointing), Some(falling)) = (pointing, falling) {
                force += down.xy().length() * (falling - pointing - self.angle).sin();
            }
            self.spin += (force - pull.friction * self.spin) * step;
            self.angle += self.spin * step;
            let held = self.angle.clamp(rules.limits.0, rules.limits.1);
            if held.to_bits() != self.angle.to_bits() {
                (self.angle, self.spin) = (held, 0.0);
            }
        }
    }

    fn shift(&mut self, rules: &Rules, pull: &Pull, down: Vec3, air: &Air) {
        let (steps, step) = air.steps();
        for _ in 0..steps {
            let force = self.offset * -pull.stiffness + down * GRAVITY - self.speed * pull.friction;
            self.speed += force * step;
            self.offset = (self.offset + self.speed * step) * rules.axes;
            if self.offset.length() > rules.farthest {
                let out = self.offset.normalize_or_zero();
                self.offset = out * rules.farthest;
                self.speed -= out * self.speed.dot(out).max(0.0);
            }
        }
    }
}

impl Sway {
    pub fn reset(&mut self, bone: usize) {
        self.states.remove(&bone);
        self.ropes.remove(&bone);
    }

    pub fn push(&mut self, bone: usize, along: Vec3, spin: f32) {
        let state = self.states.entry(bone).or_default();
        state.speed += along;
        state.spin += spin;
        for knot in self.ropes.get_mut(&bone).into_iter().flatten().skip(1) {
            knot.last -= along * STEP;
        }
    }

    // Where the bone is after it has lagged behind its animated place and swung toward it.
    pub fn swing(&mut self, bone: usize, rules: &Rules, matrix: Mat4, air: &Air) -> Mat4 {
        if rules.turn.is_none() && rules.shift.is_none() {
            return matrix;
        }
        let origin = matrix.w_axis.truncate();
        let tip = matrix.transform_point3(rules.tip) - origin;
        let state = self.states.entry(bone).or_default();
        if !std::mem::replace(&mut state.seen, true) {
            (state.angle, state.offset) = (0.0_f32.clamp(rules.limits.0, rules.limits.1), Vec3::ZERO);
        } else if air.seconds > 0.0 {
            let place = |scene: Vec3| air.to_local.transform_point3(scene) - origin;
            if let (Some(pull), Some(old), Some(rest)) = (&rules.turn, heading(place(state.tip)), heading(tip)) {
                state.angle += wrapped(old - rest - state.angle) * pull.lag;
            }
            if let Some(pull) = &rules.shift {
                state.offset += (place(state.place) - state.offset) * pull.lag * rules.axes;
                state.offset = state.offset.clamp_length_max(rules.farthest);
            }
        }
        let down = air.to_local.transform_vector3(rules.gravity);
        if air.seconds > 0.0 {
            if let Some(pull) = &rules.turn {
                // A turn only needs to know where down is: a scaled layer does not swing faster.
                let down = down.normalize_or_zero() * rules.gravity.length();
                state.turn(rules, pull, tip, down, air);
            }
            if let Some(pull) = &rules.shift {
                state.shift(rules, pull, down, air);
            }
        }
        if !(state.angle.is_finite() && state.offset.is_finite()) {
            *state = State::default();
        }
        let place = origin + state.offset;
        let matrix = moved(place, state.angle, origin) * matrix;
        state.place = air.to_scene.transform_point3(place);
        state.tip = air.to_scene.transform_point3(matrix.transform_point3(rules.tip));
        return matrix;
    }

    // Turns the bones above `bone` so that together, at their drawn lengths, they reach the place it is animated to.
    // `chain` lists them from the top one to `bone` itself, and `lengths` are the distances between neighbours.
    pub fn reach(&mut self, bone: usize, rules: &Rules, chain: &[Mat4], lengths: &[f32], air: &Air) -> Vec<Mat4> {
        let places: Vec<Vec3> = chain.iter().map(|matrix| matrix.w_axis.truncate()).collect();
        let Some(reach) = &rules.reach else { return chain.to_vec() };
        let joints = match reach.rope {
            Some(rope) => self.hang(bone, rope, rules.gravity, &places, lengths, air),
            None => bent(&places, lengths),
        };
        let mut turn = 0.0;
        let mut out = Vec::with_capacity(chain.len());
        for (index, matrix) in chain.iter().enumerate() {
            if let (Some(place), Some(joint)) = (places.get(index + 1), joints.get(index + 1)) {
                let (old, new) = (heading(*place - places[index]), heading(*joint - joints[index]));
                turn = old.zip(new).map_or(turn, |(old, new)| new - old);
            } else if reach.keeps_turn && reach.rope.is_none() {
                turn = 0.0;
            }
            out.push(moved(joints[index], turn, places[index]) * *matrix);
        }
        return out;
    }

    fn hang(
        &mut self,
        bone: usize,
        rope: Rope,
        gravity: Vec3,
        places: &[Vec3],
        lengths: &[f32],
        air: &Air,
    ) -> Vec<Vec3> {
        let last = places.len() - 1;
        let (top, end) = (places[0], places[last]);
        let start = || places.iter().map(|place| Knot { place: *place, last: *place }).collect::<Vec<Knot>>();
        let kept = self.ropes.remove(&bone).filter(|knots| knots.len() == places.len());
        let mut knots = kept.map_or_else(start, |knots| {
            let place = |scene: Vec3| air.to_local.transform_point3(scene);
            return knots.iter().map(|knot| Knot { place: place(knot.place), last: place(knot.last) }).collect();
        });
        let total: f32 = lengths.iter().sum();
        let far = top.distance(end);
        let stretch = if rope.stretches && total > TINY { (far / total).max(1.0) } else { 1.0 };
        let end = if far > total * stretch { top + (end - top) * (total * stretch / far) } else { end };
        let down = air.to_local.transform_vector3(gravity * GRAVITY);
        let (steps, step) = air.steps();
        let slowed = (-rope.friction * step).exp();
        for _ in 0..if air.seconds > 0.0 { steps } else { 0 } {
            for knot in &mut knots {
                let speed = (knot.place - knot.last) * slowed;
                knot.last = knot.place;
                knot.place += speed + down * step * step;
            }
            for _ in 0..PASSES {
                knots[0].place = top;
                if !rope.free {
                    knots[last].place = end;
                }
                for (index, length) in lengths.iter().enumerate() {
                    let away = knots[index + 1].place - knots[index].place;
                    let distance = away.length();
                    if distance > TINY {
                        let fix = away * ((distance - length * stretch) / distance * 0.5);
                        knots[index].place += fix;
                        knots[index + 1].place -= fix;
                    }
                }
            }
            knots[0].place = top;
            if !rope.free {
                knots[last].place = end;
            }
        }
        if knots.iter().any(|knot| !knot.place.is_finite() || !knot.last.is_finite()) {
            knots = start();
        }
        let joints = knots.iter().map(|knot| knot.place).collect();
        let place = |local: Vec3| air.to_scene.transform_point3(local);
        let kept = knots.iter().map(|knot| Knot { place: place(knot.place), last: place(knot.last) }).collect();
        self.ropes.insert(bone, kept);
        return joints;
    }
}

fn bent(places: &[Vec3], lengths: &[f32]) -> Vec<Vec3> {
    let last = places.len() - 1;
    let (top, goal) = (places[0], places[last]);
    let total: f32 = lengths.iter().sum();
    let away = goal - top;
    if away.length() >= total - TINY {
        let along = away.normalize_or(Vec3::X);
        let mut gone = 0.0;
        return std::iter::once(top)
            .chain(lengths.iter().map(|length| {
                gone += length;
                return top + along * gone;
            }))
            .collect();
    }
    let mut joints = places.to_vec();
    // A straight chain has no side to bend to, so it is given one.
    let side = Vec2::new(-away.y, away.x).normalize_or(Vec2::Y).extend(0.0);
    if joints[1..last].iter().all(|joint| (*joint - top).dot(side).abs() < 0.01 * total) {
        joints[1..last].iter_mut().for_each(|joint| *joint += side * 0.05 * total);
    }
    for _ in 0..PASSES * 2 {
        joints[last] = goal;
        for index in (0..last).rev() {
            let along = (joints[index] - joints[index + 1]).normalize_or(Vec3::X);
            joints[index] = joints[index + 1] + along * lengths[index];
        }
        joints[0] = top;
        for index in 0..last {
            let along = (joints[index + 1] - joints[index]).normalize_or(Vec3::X);
            joints[index + 1] = joints[index] + along * lengths[index];
        }
        if joints[last].distance(goal) < 0.01 {
            break;
        }
    }
    return joints;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[allow(clippy::needless_pass_by_value)]
    fn rules(note: Value) -> Rules {
        return Rules::read(&note.to_string()).expect("rules");
    }

    fn air(place: Vec3) -> Air {
        return Air::new(Mat4::from_translation(place), 1.0 / 60.0);
    }

    fn angle(matrix: Mat4) -> f32 {
        let along = matrix.transform_vector3(Vec3::X);
        return along.y.atan2(along.x);
    }

    #[test]
    fn bones_without_physics_have_no_rules() {
        let quiet =
            json!({ "a": null, "lamax": null, "lamin": null, "rax": null, "s": null, "tm": 10.0, "tp": "1 0 0" });
        assert_eq!(Rules::read(&quiet.to_string()), None);
        assert_eq!(Rules::read(""), None);
        let bouncy = rules(json!({ "se": true, "rs": 300, "la": true, "tp": "-nan(ind) 0 0", "a": "0 1 0", "s": 5 }));
        assert_eq!(bouncy.turn, Some(Pull { stiffness: 300.0, friction: 20.0, lag: 0.7 }));
        assert_eq!((bouncy.shift, bouncy.tip), (None, Vec3::new(0.0, 5.0, 0.0)), "a damaged tip is made anew");
    }

    #[test]
    fn a_spring_lags_overshoots_and_settles() {
        let rules = rules(json!({ "se": true, "rs": 300, "rf": 8, "ri": 0, "tp": "0 -50 0" }));
        let mut sway = Sway::default();
        assert_eq!(sway.swing(0, &rules, Mat4::IDENTITY, &air(Vec3::ZERO)), Mat4::IDENTITY);
        let mut seen: Vec<f32> = Vec::new();
        for frame in 0_u16..240 {
            let place = Vec3::X * f32::from(frame.min(6)) * 5.0;
            seen.push(angle(sway.swing(0, &rules, Mat4::IDENTITY, &air(place))));
        }
        let least = seen.iter().copied().fold(f32::INFINITY, f32::min);
        let most = seen.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(least < -0.2, "the tip stays behind on the left: {least}");
        assert!(most > 0.02, "and swings past its place: {most}");
        assert!(seen[239].abs() < 1e-2, "then it rests: {}", seen[239]);
    }

    #[test]
    fn a_free_bone_falls_and_respects_its_limits() {
        let gravity = json!({ "re": true, "ge": true, "rf": 5, "m": 60, "tp": "50 0 0" });
        let (free, mut limited) = (rules(gravity.clone()), gravity);
        (limited["la"], limited["lamin"], limited["lamax"]) = (json!(true), json!("0 0 -0.5"), json!("0 0 0.5"));
        let limited = rules(limited);
        let mut sway = Sway::default();
        let mut last = (0.0, 0.0);
        for _ in 0..600 {
            last.0 = angle(sway.swing(0, &free, Mat4::IDENTITY, &air(Vec3::ZERO)));
            last.1 = angle(sway.swing(1, &limited, Mat4::IDENTITY, &air(Vec3::ZERO)));
        }
        assert!((last.0 + PI / 2.0).abs() < 0.01, "it hangs straight down: {}", last.0);
        assert!((last.1 + 0.5).abs() < 1e-5, "it stops at its limit: {}", last.1);
        let upside_down = Air::new(Mat4::from_rotation_z(PI), 1.0 / 60.0);
        for _ in 0..600 {
            last.0 = angle(sway.swing(0, &free, Mat4::IDENTITY, &upside_down));
        }
        assert!((last.0 - PI / 2.0).abs() < 0.01, "down is down in the scene: {}", last.0);
    }

    #[test]
    fn a_dragged_bone_goes_no_further_than_allowed() {
        let rules = rules(json!({ "se": true, "r": false, "t": true, "ti": 0, "tm": 10, "tay": false }));
        let mut sway = Sway::default();
        sway.swing(0, &rules, Mat4::IDENTITY, &air(Vec3::ZERO));
        let moved = sway.swing(0, &rules, Mat4::IDENTITY, &air(Vec3::new(500.0, 300.0, 0.0)));
        assert!(moved.w_axis.x < -8.0 && moved.w_axis.x >= -10.001, "{:?}", moved.w_axis);
        assert!(moved.w_axis.y.abs() < 1e-5, "one axis is held");
        for _ in 0..300 {
            sway.swing(0, &rules, Mat4::IDENTITY, &air(Vec3::new(500.0, 300.0, 0.0)));
        }
        sway.push(0, Vec3::X * 100.0, 0.0);
        assert!(sway.swing(0, &rules, Mat4::IDENTITY, &air(Vec3::new(500.0, 300.0, 0.0))).w_axis.x > 0.5);
        sway.reset(0);
        assert_eq!(sway.swing(0, &rules, Mat4::IDENTITY, &air(Vec3::ZERO)), Mat4::IDENTITY);
    }

    fn arm(hand: Vec3) -> Vec<Mat4> {
        return [Vec3::ZERO, Vec3::new(50.0, 1.0, 0.0), hand].map(Mat4::from_translation).to_vec();
    }

    #[test]
    fn an_arm_bends_to_reach_its_hand() {
        let rules = rules(json!({ "ik": true, "ikd": 2 }));
        let mut sway = Sway::default();
        for hand in [Vec3::new(60.0, 0.0, 0.0), Vec3::new(0.0, 70.0, 0.0), Vec3::new(-30.0, -40.0, 0.0)] {
            let out = sway.reach(2, &rules, &arm(hand), &[50.0, 50.0], &air(Vec3::ZERO));
            let places: Vec<Vec3> = out.iter().map(|matrix| matrix.w_axis.truncate()).collect();
            assert!(places[2].distance(hand) < 0.05, "{places:?}");
            assert!((places[0].distance(places[1]) - 50.0).abs() < 0.05 && places[0].length() < 1e-4);
            assert!(angle(out[2]).abs() < 1e-5, "the hand keeps its own turn");
            let elbow = out[0].transform_point3(Vec3::new(50.0, 1.0, 0.0));
            assert!(elbow.normalize().distance(places[1].normalize()) < 1e-3, "the bone points at the elbow");
        }
        let far = sway.reach(2, &rules, &arm(Vec3::X * 500.0), &[50.0, 50.0], &air(Vec3::ZERO));
        assert!(far[2].w_axis.truncate().distance(Vec3::X * 100.0) < 0.01, "it stretches out and stops");
    }

    #[test]
    fn a_rope_hangs_between_its_ends_or_falls() {
        let note = json!({ "ik": true, "ikm": "rope", "ikd": 4, "ge": true, "m": 600, "tf": 5, "ikse": false });
        let mut loose = note.clone();
        loose["ikfe"] = json!(true);
        let chain: Vec<Mat4> = [0.0, 20.0, 40.0, 60.0, 80.0].map(|x| Mat4::from_translation(Vec3::X * x)).to_vec();
        let mut sway = Sway::default();
        let (held, loose) = (rules(note), rules(loose));
        let (mut tied, mut fallen) = (Vec::new(), Vec::new());
        for _ in 0..400 {
            tied = sway.reach(4, &held, &chain, &[30.0; 4], &air(Vec3::ZERO));
            fallen = sway.reach(5, &loose, &chain, &[30.0; 4], &air(Vec3::ZERO));
        }
        assert!(tied[4].w_axis.truncate().distance(Vec3::X * 80.0) < 0.01, "both ends are tied");
        assert!(tied[2].w_axis.y < -25.0 && (tied[2].w_axis.x - 40.0).abs() < 1.0, "the middle hangs");
        assert!(fallen[4].w_axis.truncate().distance(Vec3::Y * -120.0) < 2.0, "{:?}", fallen[4].w_axis);
    }
}
