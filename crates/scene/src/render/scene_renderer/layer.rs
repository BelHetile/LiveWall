use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

use super::layer_scripts::LayerScripts;
use super::layer_timelines::LayerTimelines;
use super::math::{Mat4, local_matrix};
use super::transforms::{compute_parent_transform, default_object_origin};
use super::values::{object_parallax_depth, read_bool, read_f32, read_vec3};
use crate::doc::{DynamicValue, SceneObject};
use crate::render::timeline::TimelineTrack;

pub(super) const MIN_ALPHA: f32 = 1e-4;

#[derive(Clone, Copy)]
pub(super) struct LayerValues {
    pub(super) visible: bool,
    pub(super) origin: [f32; 3],
    pub(super) scale: [f32; 3],
    pub(super) angles: [f32; 3],
    pub(super) color: [f32; 3],
    pub(super) brightness: f32,
    pub(super) alpha: f32,
}

impl LayerValues {
    pub(super) fn read(
        obj: &SceneObject,
        canvas: (u32, u32),
        user_props: &BTreeMap<String, Value>,
    ) -> Self {
        let origin = default_object_origin(obj, canvas.0 as f32, canvas.1 as f32);
        return Self {
            visible: read_bool(obj.visible.as_ref(), user_props, true),
            origin: read_vec3(obj.origin.as_ref(), user_props, origin),
            scale: read_vec3(obj.scale.as_ref(), user_props, [1.0; 3]),
            angles: read_vec3(obj.angles.as_ref(), user_props, [0.0; 3]),
            color: read_vec3(obj.color.as_ref(), user_props, [1.0; 3]),
            brightness: read_f32(obj.brightness.as_ref(), user_props, 1.0),
            alpha: read_f32(obj.alpha.as_ref(), user_props, 1.0),
        };
    }

    pub(super) fn angles_deg(&self) -> [f32; 3] {
        return self.angles.map(f32::to_degrees);
    }
}

pub(super) struct LayerState {
    pub(super) visible: Cell<bool>,
    pub(super) origin: Cell<[f32; 3]>,
    pub(super) scale: Cell<[f32; 3]>,
    pub(super) angles: Cell<[f32; 3]>,
    pub(super) color: Cell<[f32; 3]>,
    pub(super) brightness: Cell<f32>,
    pub(super) alpha: Cell<f32>,
    pub(super) parallax_depth: Cell<[f32; 2]>,
    pub(super) parent_transform: Cell<Mat4>,
    pub(super) timelines: LayerTimelines,
    pub(super) scripts: LayerScripts,
}

impl LayerState {
    pub(super) fn new(
        obj: &SceneObject,
        mut values: LayerValues,
        scripts: LayerScripts,
        objects: &HashMap<u64, &SceneObject>,
        user_props: &BTreeMap<String, Value>,
    ) -> Self {
        if let Some(script) = &scripts.visible {
            values.visible = script.current.get();
        }
        return Self {
            visible: Cell::new(values.visible),
            origin: Cell::new(values.origin),
            scale: Cell::new(values.scale),
            angles: Cell::new(values.angles),
            color: Cell::new(values.color),
            brightness: Cell::new(values.brightness),
            alpha: Cell::new(values.alpha),
            parallax_depth: Cell::new(object_parallax_depth(obj, user_props)),
            parent_transform: Cell::new(compute_parent_transform(obj.parent, objects, user_props)),
            timelines: LayerTimelines::from_object(obj, &values),
            scripts,
        };
    }

    pub(super) fn is_drawn(&self) -> bool {
        return self.visible.get() && self.alpha.get() > MIN_ALPHA;
    }

    pub(super) fn model_matrix(&self, parallax: [f32; 2]) -> Mat4 {
        let mut origin = self.origin.get();
        let depth = self.parallax_depth.get();
        origin[0] += parallax[0] * depth[0];
        origin[1] += parallax[1] * depth[1];
        let local = local_matrix(origin, self.scale.get(), self.angles.get());
        return Mat4::mul(self.parent_transform.get(), local);
    }

    pub(super) fn apply_settings(
        &mut self,
        obj: &SceneObject,
        values: &LayerValues,
        is_visibility_changed: bool,
        is_changed: impl Fn(&Option<DynamicValue>) -> bool,
    ) -> Vec<(&'static str, Value)> {
        let mut synced = Vec::new();
        if is_visibility_changed {
            set_base(&self.visible, &mut self.timelines.visible, values.visible);
            synced.push(("visible", json!(values.visible)));
        }
        if is_changed(&obj.alpha) {
            set_base(&self.alpha, &mut self.timelines.alpha, values.alpha);
            synced.push(("alpha", json!(values.alpha)));
        }
        if is_changed(&obj.color) {
            set_base(&self.color, &mut self.timelines.color, values.color);
            synced.push(("color", json!(values.color)));
        }
        if is_changed(&obj.origin) {
            set_base(&self.origin, &mut self.timelines.origin, values.origin);
            synced.push(("origin", json!(values.origin)));
        }
        if is_changed(&obj.scale) {
            set_base(&self.scale, &mut self.timelines.scale, values.scale);
            synced.push(("scale", json!(values.scale)));
        }
        if is_changed(&obj.angles) {
            set_base(&self.angles, &mut self.timelines.angles, values.angles);
            synced.push(("angles", json!(values.angles_deg())));
        }
        if is_changed(&obj.brightness) {
            self.brightness.set(values.brightness);
        }
        return synced;
    }
}

fn set_base<T: Copy>(cell: &Cell<T>, timeline: &mut Option<(TimelineTrack, T)>, value: T) {
    cell.set(value);
    if let Some((_, base)) = timeline {
        *base = value;
    }
}
