use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use super::effects::{
    is_compose_object, is_fullscreen_compose_object, is_passthrough_compose, used_effects,
};
use super::quality::SceneQualityConfig;
use super::settings::SceneSettings;
use super::shadow::{ShadowMapPass, create_shadow_map_pass};
use super::ssao::{SsaoPass, create_ssao_pass};
use super::textures::{DepthTarget, OFFSCREEN_FORMAT, cap_rt_dimensions_to};
use super::values::read_bool;
use crate::doc::{SceneDocument, SceneObject, SceneObjectKind};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::particles::particle_uses_refraction;
use crate::render::texture::GpuTexture;

pub(super) struct TargetPlan<'a> {
    pub(super) gpu: &'a GpuContext,
    pub(super) assets: &'a SceneAssetSource,
    pub(super) doc: &'a SceneDocument,
    pub(super) settings: &'a SceneSettings,
    pub(super) quality: &'a SceneQualityConfig,
    pub(super) user_props: &'a BTreeMap<String, Value>,
    pub(super) canvas: (u32, u32),
    pub(super) viewport: Option<(u32, u32)>,
    pub(super) rt_max_dim: u32,
    pub(super) has_depth: bool,
    pub(super) scripts_reach_layers: bool,
    pub(super) switch_effects: bool,
}

pub(super) struct SceneTargets {
    pub(super) scene: Option<Arc<GpuTexture>>,
    pub(super) behind_particles: Option<Arc<GpuTexture>>,
    pub(super) reflection: Option<(Arc<GpuTexture>, DepthTarget)>,
    pub(super) shadow_map: Option<ShadowMapPass>,
    pub(super) ssao: Option<SsaoPass>,
}

impl TargetPlan<'_> {
    pub(super) fn create(&self) -> SceneTargets {
        let objects = &self.doc.objects;
        let needs_reflection = self.quality.reflections_enabled
            && objects
                .iter()
                .any(|o| o.kind() == SceneObjectKind::Model3D && o.reflected == Some(true));
        let needs_refraction = objects.iter().any(|obj| self.refracts(obj));
        let needs_scene = self.quality.bloom_enabled && self.settings.bloom.enabled
            || !self.quality.color.is_identity()
            || needs_reflection
            || needs_refraction
            || objects.iter().any(|obj| self.composes_scene(obj));

        let scene = needs_scene.then(|| {
            let size = self.scene_size();
            return self.render_target(size, "scene-full-framebuffer");
        });
        let behind_particles = scene
            .as_ref()
            .filter(|_| needs_refraction)
            .map(|rt| self.render_target(rt.texture_size, "scene-refract-bg-snapshot"));
        let reflection = scene.as_ref().filter(|_| needs_reflection).map(|rt| {
            let (w, h) = rt.texture_size;
            return self.reflection_target(((w / 2).max(256), (h / 2).max(144)));
        });
        return SceneTargets {
            scene,
            behind_particles,
            reflection,
            shadow_map: self.shadow_map(),
            ssao: self.ssao(),
        };
    }

    fn is_shown(&self, obj: &SceneObject) -> bool {
        return read_bool(obj.visible.as_ref(), self.user_props, true);
    }

    fn refracts(&self, obj: &SceneObject) -> bool {
        return obj.kind() == SceneObjectKind::Particle
            && self.is_shown(obj)
            && obj.particle.as_deref().is_some_and(|path| {
                return particle_uses_refraction(self.assets, self.user_props, path);
            });
    }

    fn composes_scene(&self, obj: &SceneObject) -> bool {
        return obj.kind() == SceneObjectKind::ImageOrModel
            && (self.scripts_reach_layers || self.is_shown(obj))
            && (is_fullscreen_compose_object(obj, self.canvas.0, self.canvas.1)
                || is_compose_object(obj) && is_passthrough_compose(obj))
            && !used_effects(obj, self.user_props, self.switch_effects).is_empty();
    }

    fn scene_size(&self) -> (u32, u32) {
        const WIDEST_ASPECT: f32 = 2.4;
        let (w, h) = self.canvas;
        if let Some((w, h)) = self.viewport {
            return cap_rt_dimensions_to(w, h, self.rt_max_dim);
        }
        if w as f32 / h as f32 > WIDEST_ASPECT {
            let w = (h as f32 * (16.0 / 9.0)).round() as u32;
            return cap_rt_dimensions_to(w.max(64), h, self.rt_max_dim);
        }
        return cap_rt_dimensions_to(w, h, self.rt_max_dim);
    }

    fn render_target(&self, (w, h): (u32, u32), label: &str) -> Arc<GpuTexture> {
        return Arc::new(GpuTexture::render_target(
            self.gpu,
            w,
            h,
            OFFSCREEN_FORMAT,
            label,
        ));
    }

    fn reflection_target(&self, size: (u32, u32)) -> (Arc<GpuTexture>, DepthTarget) {
        let depth = DepthTarget::new(self.gpu.device(), "scene-reflection-depth", size);
        return (self.render_target(size, "scene-planar-reflection"), depth);
    }

    fn shadow_map(&self) -> Option<ShadowMapPass> {
        let lights = self
            .doc
            .objects
            .iter()
            .filter(|o| o.kind() == SceneObjectKind::Light && o.castshadow == Some(true))
            .count();
        let tile = self.quality.shadow_tile_dim;
        if !self.has_depth || lights == 0 || tile == 0 {
            return None;
        }
        return Some(create_shadow_map_pass(self.gpu, lights, tile));
    }

    fn ssao(&self) -> Option<SsaoPass> {
        let ssao = &self.settings.ssao;
        if !self.has_depth || !self.quality.ssao_enabled || !ssao.enabled {
            return None;
        }
        let (w, h) = self.viewport.unwrap_or(self.canvas);
        let size = ((w / 2).clamp(64, 960), (h / 2).clamp(64, 540));
        return Some(create_ssao_pass(
            self.gpu,
            size,
            ssao.strength,
            ssao.radius_px,
            ssao.bias,
        ));
    }
}
