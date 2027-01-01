use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use super::transforms::is_ancestor_visible;
use super::values::{read_bool, read_f32, read_vec3};
use crate::doc::{SceneDocument, SceneObject, SceneObjectKind};

const MAX_LIGHTS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub(super) struct SceneLight {
    pub(super) position: [f32; 3],
    pub(super) angles: [f32; 3],
    pub(super) color: [f32; 3],
    pub(super) intensity: f32,
    pub(super) radius: f32,
    pub(super) cast_shadow: bool,
}

impl SceneLight {
    fn read(obj: &SceneObject, user_props: &BTreeMap<String, Value>) -> Self {
        return Self {
            position: read_vec3(obj.origin.as_ref(), user_props, [0.0, 0.0, 100.0]),
            angles: read_vec3(obj.angles.as_ref(), user_props, [0.0; 3]),
            color: read_vec3(obj.color.as_ref(), user_props, [1.0; 3]),
            intensity: read_f32(obj.intensity.as_ref(), user_props, 1.0).max(0.0),
            radius: read_f32(obj.radius.as_ref(), user_props, 500.0).max(1.0),
            cast_shadow: obj.castshadow == Some(true),
        };
    }
}

pub(super) fn read_lights(
    doc: &SceneDocument,
    objects: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> Vec<SceneLight> {
    let mut lights: Vec<SceneLight> = Vec::new();
    for obj in &doc.objects {
        let is_lit = obj.kind() == SceneObjectKind::Light
            && read_bool(obj.visible.as_ref(), user_props, true)
            && is_ancestor_visible(obj.parent, objects, user_props);
        if !is_lit {
            continue;
        }
        let light = SceneLight::read(obj, user_props);
        if lights.len() < MAX_LIGHTS {
            lights.push(light);
        } else if light.cast_shadow && !lights[0].cast_shadow {
            lights[0] = light;
        }
    }
    lights.sort_by_key(|light| !light.cast_shadow);
    return lights;
}
