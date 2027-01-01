use super::{Instance, Parent, System};
use crate::render::particles::config::{Emitter, Initializer};
use crate::render::particles::math::{M4, V3};

#[derive(Debug, Clone, Copy)]
pub struct Particle {
    pub position: V3,
    pub velocity: V3,
    pub rotation: V3,
    pub angular_velocity: V3,
    pub color: V3,
    pub initial_color: V3,
    pub alpha: f32,
    pub initial_alpha: f32,
    pub size: f32,
    pub initial_size: f32,
    pub age: f32,
    pub lifetime: f32,
    pub birth_u: f32,
    pub frame: f32,
    pub previous_position: V3,
    pub(crate) older: Option<u32>,
    pub(crate) newer: Option<u32>,
    pub(crate) trail_count: u32,
    pub(crate) trail_head: u32,
}

impl Particle {
    pub(crate) const EMPTY: Self = Self {
        position: V3::ZERO,
        velocity: V3::ZERO,
        rotation: V3::ZERO,
        angular_velocity: V3::ZERO,
        color: V3::ZERO,
        initial_color: V3::ZERO,
        alpha: 0.0,
        initial_alpha: 0.0,
        size: 0.0,
        initial_size: 0.0,
        age: 0.0,
        lifetime: 0.0,
        birth_u: 0.0,
        frame: 0.0,
        previous_position: V3::ZERO,
        older: None,
        newer: None,
        trail_count: 0,
        trail_head: 0,
    };

    pub fn is_live(&self) -> bool {
        return self.lifetime != 0.0;
    }
}

#[derive(Debug, Clone)]
pub(super) struct ImagePose {
    pub(super) world: M4,
    pub(super) bones: Vec<M4>,
}

#[derive(Debug, Clone)]
pub(super) struct EmitterState {
    pub(super) accumulator: f32,
    pub(super) delay_left: f32,
    pub(super) duration_left: f32,
    pub(super) disabled: bool,
    pub(super) burst_pending: bool,
    pub(super) period_timer: f32,
    pub(super) emitted_this_period: usize,
    pub(super) path_sequence: f64,
    pub(super) path_step: f32,
    pub(super) image_pose: Option<ImagePose>,
    pub(super) image_resample_timer: f32,
}

impl EmitterState {
    pub(super) fn new(emitter: &Emitter) -> Self {
        return Self {
            accumulator: 0.0,
            delay_left: emitter.delay,
            duration_left: emitter.duration,
            disabled: false,
            burst_pending: emitter.instantaneous > 0,
            period_timer: 0.0,
            emitted_this_period: 0,
            path_sequence: 0.0,
            path_step: 1.0,
            image_pose: None,
            image_resample_timer: 0.0,
        };
    }

    pub(super) fn restart(emitter: &Emitter, keep_disabled: bool, keep_timer: f32) -> Self {
        let mut state = Self::new(emitter);
        state.image_resample_timer = keep_timer;
        if keep_disabled {
            state.disabled = true;
        }
        return state;
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct MovementPathState {
    pub(super) t: Vec<f32>,
    pub(super) speed: Vec<f32>,
    pub(super) last_path: Vec<V3>,
    pub(super) flags: Vec<u32>,
    pub(super) saved: Vec<V3>,
}

impl MovementPathState {
    pub(super) fn grow(&mut self, count: usize) {
        self.t.resize(count, 0.0);
        self.speed.resize(count, 0.0);
        self.last_path.resize(count, V3::ZERO);
        self.flags.resize(count, 0);
        self.saved.resize(count, V3::ZERO);
    }

    pub(super) fn clear(&mut self) {
        self.t.fill(0.0);
        self.speed.fill(0.0);
        self.last_path.fill(V3::ZERO);
        self.flags.fill(0);
        self.saved.fill(V3::ZERO);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Sequence {
    pub(super) t: f32,
    pub(super) step: f32,
}

impl Sequence {
    pub(super) fn new(initializer: &Initializer) -> Self {
        let divisor = match initializer {
            Initializer::SequenceAround(field) => field.count,
            Initializer::SequenceBetween(field) => field.count - 1.0,
            _ => return Self::default(),
        };
        return Self {
            t: 0.0,
            step: 1.0 / divisor.max(1e-4),
        };
    }

    pub(super) fn advance(&mut self, mirror: bool, keep_remainder: bool) {
        self.t += self.step;
        if self.t > 1.0 {
            if mirror {
                self.t = 2.0 - self.t;
                self.step = -self.step;
            } else {
                self.t = if keep_remainder { self.t % 1.0 } else { 0.0 };
            }
        } else if self.t < 0.0 {
            self.t = -self.t;
            self.step = -self.step;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Event {
    pub(super) child: Option<usize>,
    pub(super) position: V3,
    pub(super) slot: usize,
}

#[derive(Debug, Default)]
pub(super) struct EventGroup {
    pub(super) active: Vec<System>,
    pub(super) finished: Vec<System>,
}

pub(super) struct Birth<'a> {
    pub(super) instance: &'a Instance,
    pub(super) transform: M4,
    pub(super) parent: Parent,
    pub(super) parent_slot: Option<usize>,
    pub(super) parent_sample: Option<Particle>,
    pub(super) bulk_start: Option<usize>,
    pub(super) root_tinted: Option<bool>,
    pub(super) object_time: f32,
    pub(super) paused: bool,
    pub(super) stacked: bool,
}
