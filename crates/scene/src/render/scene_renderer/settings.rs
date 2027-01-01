use std::collections::BTreeMap;

use serde_json::Value;

use super::camera::{SceneCameraMode, camera_object_look_at};
use super::values::{dynamic_to_f32, dynamic_to_vec3, read_bool, read_f32, read_vec3};
use crate::doc::{DynamicValue, SceneDocument, SceneGeneral, SceneObject, parse_vec3_str};

#[derive(Clone, Copy)]
pub(super) struct ParallaxSettings {
    pub(super) enabled: bool,
    pub(super) amount: f32,
    pub(super) delay: f32,
    pub(super) mouse_influence: f32,
}

#[derive(Clone, Copy)]
pub(super) struct BloomSettings {
    pub(super) enabled: bool,
    pub(super) strength: f32,
    pub(super) threshold: f32,
    pub(super) tint: [f32; 3],
}

#[derive(Clone, Copy)]
pub(super) struct SsaoSettings {
    pub(super) enabled: bool,
    pub(super) strength: f32,
    pub(super) radius_px: f32,
    pub(super) bias: f32,
}

pub(super) struct SceneSettings {
    pub(super) camera_mode: SceneCameraMode,
    pub(super) particle_fov: f32,
    pub(super) zoom: f32,
    pub(super) clear_color: wgpu::Color,
    pub(super) clear_enabled: bool,
    pub(super) ambient_color: [f32; 3],
    pub(super) skylight_color: [f32; 3],
    pub(super) fog_distance_color: [f32; 3],
    pub(super) fog_distance_params: [f32; 4],
    pub(super) parallax: ParallaxSettings,
    pub(super) bloom: BloomSettings,
    pub(super) ssao: SsaoSettings,
}

impl SceneSettings {
    pub(super) fn read(doc: &SceneDocument, user_props: &BTreeMap<String, Value>) -> Self {
        let general = &doc.general;
        let camera = active_camera_object(doc);
        let number = |value: &Option<DynamicValue>| {
            return value.as_ref().and_then(|d| dynamic_to_f32(d, user_props));
        };
        let [r, g, b] = read_vec3(general.clearcolor.as_ref(), user_props, [0.0; 3]).map(f64::from);
        let fog_start = general.fogdistancestart.unwrap_or(0.0);
        let fog_end = general.fogdistanceend.unwrap_or(500.0);
        let fog_start_density = general.fogdistancestartdensity.unwrap_or(0.0);
        let fog_end_density = general.fogdistanceenddensity.unwrap_or(1.0);
        return Self {
            camera_mode: read_camera_mode(doc, camera, user_props),
            particle_fov: number(&general.perspectiveoverridefov)
                .or_else(|| number(&general.fov))
                .unwrap_or(50.0)
                .clamp(10.0, 160.0),
            zoom: camera
                .and_then(|o| number(&o.zoom))
                .or_else(|| number(&general.zoom))
                .unwrap_or(1.0)
                .max(0.01),
            clear_color: wgpu::Color { r, g, b, a: 1.0 },
            clear_enabled: general.clearenabled.unwrap_or(true),
            ambient_color: read_vec3(general.ambientcolor.as_ref(), user_props, [0.5; 3]),
            skylight_color: read_vec3(general.skylightcolor.as_ref(), user_props, [0.5; 3]),
            fog_distance_color: read_vec3(general.fogdistancecolor.as_ref(), user_props, [0.0; 3]),
            fog_distance_params: [
                fog_start,
                (fog_end - fog_start).max(1e-3),
                fog_start_density,
                fog_end_density - fog_start_density,
            ],
            parallax: read_parallax(general, user_props),
            bloom: read_bloom(general, user_props),
            ssao: read_ssao(general, user_props),
        };
    }
}

pub(super) fn active_camera_object(doc: &SceneDocument) -> Option<&SceneObject> {
    return doc
        .objects
        .iter()
        .find(|o| o.camera.as_deref() == Some("default"))
        .or_else(|| doc.objects.iter().find(|o| o.camera.is_some()));
}

fn read_camera_mode(
    doc: &SceneDocument,
    camera: Option<&SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> SceneCameraMode {
    let general = &doc.general;
    if general.orthogonalprojection.is_some() {
        return SceneCameraMode::Ortho;
    }
    let vec3 = |value: &Option<String>, default: [f32; 3]| {
        return value.as_deref().and_then(parse_vec3_str).unwrap_or(default);
    };
    let eye = vec3(&doc.camera.eye, [0.0, 0.0, 100.0]);
    let (eye, center, up) = match camera {
        Some(camera) => {
            let origin = camera.origin.as_ref();
            camera_object_look_at(
                origin
                    .and_then(|d| dynamic_to_vec3(d, user_props))
                    .unwrap_or(eye),
                read_vec3(camera.angles.as_ref(), user_props, [0.0; 3]),
            )
        }
        None => (
            eye,
            vec3(&doc.camera.center, [0.0; 3]),
            vec3(&doc.camera.up, [0.0, 1.0, 0.0]),
        ),
    };
    return SceneCameraMode::Perspective {
        eye,
        center,
        up,
        fov_deg: camera
            .and_then(|o| o.fov.as_ref())
            .and_then(|d| dynamic_to_f32(d, user_props))
            .unwrap_or_else(|| read_f32(general.fov.as_ref(), user_props, 50.0))
            .clamp(5.0, 160.0),
        near_z: general.nearz.unwrap_or(0.01).max(1e-4),
        far_z: general.farz.unwrap_or(10000.0),
    };
}

fn read_parallax(general: &SceneGeneral, user_props: &BTreeMap<String, Value>) -> ParallaxSettings {
    return ParallaxSettings {
        enabled: read_bool(general.cameraparallax.as_ref(), user_props, false),
        amount: read_f32(general.cameraparallaxamount.as_ref(), user_props, 0.5),
        delay: read_f32(general.cameraparallaxdelay.as_ref(), user_props, 0.1).clamp(0.0, 2.0),
        mouse_influence: read_f32(
            general.cameraparallaxmouseinfluence.as_ref(),
            user_props,
            0.5,
        ),
    };
}

fn read_bloom(general: &SceneGeneral, user_props: &BTreeMap<String, Value>) -> BloomSettings {
    let strength = read_f32(general.bloomstrength.as_ref(), user_props, 0.0).clamp(0.0, 4.0);
    return BloomSettings {
        enabled: read_bool(general.bloom.as_ref(), user_props, false) && strength > 0.01,
        strength,
        threshold: read_f32(general.bloomthreshold.as_ref(), user_props, 0.65).clamp(0.0, 2.0),
        tint: read_vec3(general.bloomtint.as_ref(), user_props, [1.0; 3]),
    };
}

fn read_ssao(general: &SceneGeneral, user_props: &BTreeMap<String, Value>) -> SsaoSettings {
    return SsaoSettings {
        enabled: read_bool(general.ssao.as_ref(), user_props, false),
        strength: read_f32(general.ssaostrength.as_ref(), user_props, 1.0).clamp(0.0, 4.0),
        radius_px: (read_f32(general.ssaoradius.as_ref(), user_props, 48.0) * 0.25)
            .clamp(4.0, 24.0),
        bias: read_f32(general.ssaobias.as_ref(), user_props, 0.02).clamp(0.001, 1.0),
    };
}
