mod blit;
mod bloom;
mod camera;
mod composite;
mod created;
mod draw;
mod draw_image;
mod effects;
mod frame;
mod image_layer;
mod input;
mod layer;
mod layer_scripts;
mod layer_timelines;
mod lights;
mod load;
mod math;
mod mesh;
mod model;
mod node;
mod offscreen;
mod output;
mod particle_layer;
mod pass;
mod prepass;
mod properties;
mod quality;
mod resources;
mod settings;
mod shadow;
mod ssao;
mod structural;
mod targets;
#[cfg(test)]
mod tests;
mod text_layer;
mod textures;
mod transforms;
mod uniforms;
mod values;

pub use load::SceneLoadReport;
pub use quality::{SceneAlignment, SceneQualityConfig};

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;

use crate::audio::{AudioSpectrumSnapshot, MediaMetadataSnapshot, SoundLayerSpec};
use crate::doc::SceneDocument;
use crate::render::assets::SceneAssetSource;
use crate::render::particles::ParticleScene;
use crate::render::texture::GpuTexture;
use crate::render::video_tex::VideoTexturePlayer;
use crate::script::SceneScriptEngine;
use blit::SceneBlitPass;
use bloom::SceneBloomPass;
use camera::{CameraTransforms, CompiledCameraPath};
use created::{CreatedLayer, DynamicAssetTemplate, ScriptMesh};
use lights::SceneLight;
use node::{DrawItem, SceneNode};
use offscreen::OffscreenReadback;
use particle_layer::ParticleImageCache;
use settings::SceneSettings;
use shadow::ShadowMapPass;
use ssao::SsaoPass;
use textures::DepthTarget;
use transforms::SceneTransformEntry;

pub struct SceneRenderer {
    offscreen_readback: Option<OffscreenReadback>,
    ortho_width: f32,
    ortho_height: f32,
    quality: SceneQualityConfig,
    settings: SceneSettings,
    camera_path: Option<CompiledCameraPath>,
    script_camera: RefCell<Option<CameraTransforms>>,
    lights: Vec<SceneLight>,
    parallax_cursor: Cell<[f32; 2]>,
    visible_size: Cell<[f32; 2]>,
    target_format: wgpu::TextureFormat,
    has_depth: bool,
    depth_target: RefCell<Option<DepthTarget>>,
    reflection_target: Option<(Arc<GpuTexture>, DepthTarget)>,
    shadow_map: Option<ShadowMapPass>,
    ssao_pass: Option<SsaoPass>,
    video_textures: Vec<(Arc<GpuTexture>, VideoTexturePlayer)>,
    ndc_quad_vb: wgpu::Buffer,
    scene_rt: Option<Arc<GpuTexture>>,
    refract_bg_rt: Option<Arc<GpuTexture>>,
    scene_blit: Option<SceneBlitPass>,
    scene_bloom: Option<SceneBloomPass>,
    nodes: Vec<SceneNode>,
    node_keys: Vec<u32>,
    node_shown: Vec<Cell<bool>>,
    composite_keys: HashMap<u32, u32>,
    scripts_reach_layers: bool,
    transform_entries: RefCell<HashMap<u32, SceneTransformEntry>>,
    has_parented_nodes: Cell<bool>,
    draw_order: RefCell<Vec<DrawItem>>,
    assets: SceneAssetSource,
    doc: SceneDocument,
    default_props: BTreeMap<String, Value>,
    structural_props: HashSet<String>,
    user_props: BTreeMap<String, Value>,
    particle_scene: ParticleScene,
    scene_draw_format: wgpu::TextureFormat,
    max_uncompressed_tex_dim: Option<u32>,
    rt_max_dim: u32,
    fallback_white: Arc<GpuTexture>,
    fallback_particle: Arc<GpuTexture>,
    dynamic_templates: RefCell<HashMap<String, Option<Rc<DynamicAssetTemplate>>>>,
    created_layers: RefCell<BTreeMap<u32, CreatedLayer>>,
    script_meshes: RefCell<HashMap<u32, ScriptMesh>>,
    pending_sound_triggers: RefCell<Vec<String>>,
    pending_sound_volumes: RefCell<Vec<(String, f32)>>,
    sound_keys: HashMap<u32, String>,
    sound_specs: Vec<SoundLayerSpec>,
    uses_audio: bool,
    uses_media: bool,
    uses_pointer_buttons: bool,
    audio_spectrum: RefCell<AudioSpectrumSnapshot>,
    media_snapshot: RefCell<Option<MediaMetadataSnapshot>>,
    media_thumb: Option<Arc<GpuTexture>>,
    media_prev_thumb: Option<Arc<GpuTexture>>,
    media_thumb_applied: Option<(u64, bool, bool)>,
    script_engine: Option<RefCell<SceneScriptEngine>>,
    last_time_sec: Cell<Option<f32>>,
    last_pointer: Cell<Option<[f32; 2]>>,
    pointer_state: Cell<[f32; 4]>,
    ubo_scratch: RefCell<Vec<u8>>,
    particle_images: RefCell<HashMap<(u64, Option<String>), ParticleImageCache>>,
    particle_image_textures: Vec<Arc<GpuTexture>>,
    particle_scene_frame: u32,
    canvas_size: (u32, u32),
    script_viewport: Cell<Option<(u32, u32)>>,
    report: SceneLoadReport,
}

impl Drop for SceneRenderer {
    fn drop(&mut self) {
        self.destroy();
    }
}

impl SceneRenderer {
    pub const fn uses_audio(&self) -> bool {
        return self.uses_audio;
    }

    pub const fn uses_media(&self) -> bool {
        return self.uses_media;
    }

    pub fn take_storage(&self) -> Option<String> {
        return self.script_engine.as_ref()?.borrow_mut().take_storage();
    }

    pub fn apply_general_settings(&self, changed: &Value) {
        if let Some(se_cell) = &self.script_engine {
            se_cell.borrow_mut().dispatch_general_settings(changed);
        }
    }

    pub fn destroy(&self) {
        if let Some(se_cell) = &self.script_engine {
            se_cell.borrow_mut().destroy();
        }
    }

    fn is_video_shown(&self, video: &Arc<GpuTexture>) -> bool {
        let mut layers = self
            .nodes
            .iter()
            .filter_map(|node| match node {
                SceneNode::Image(layer) => return Some(layer),
                _ => return None,
            })
            .filter(|layer| {
                return layer.passes.iter().any(|pass| {
                    return pass.textures.iter().any(|t| Arc::ptr_eq(t, video));
                });
            })
            .peekable();
        return layers.peek().is_none() || layers.any(|layer| layer.is_drawn());
    }

    pub fn is_strictly_static(&self) -> bool {
        if self.script_engine.is_some()
            || !self.video_textures.is_empty()
            || self.settings.parallax.enabled
            || self.camera_path.is_some()
            || self.uses_audio
            || self.uses_media
            || self.uses_pointer_buttons
            || self.reflection_target.is_some()
            || self.shadow_map.is_some()
            || self.ssao_pass.is_some()
            || self.scene_bloom.is_some()
        {
            return false;
        }
        let is_dynamic_uniform = |name: &str| {
            return matches!(
                name,
                "g_Time"
                    | "g_TimeOfDay"
                    | "g_Daytime"
                    | "g_Frametime"
                    | "g_PointerPosition"
                    | "g_PointerPositionLast"
                    | "g_PointerState"
            ) || name.starts_with("g_AudioSpectrum");
        };
        return self.nodes.iter().all(|node| {
            let SceneNode::Image(layer) = node else {
                return false;
            };
            if layer.puppet_rig.is_some()
                || !layer.secondary_puppets.is_empty()
                || layer.spritesheet.is_some()
                || layer.text_source.is_some()
                || layer.state.timelines.has_any()
                || layer.passes.len() > 1
            {
                return false;
            }
            return layer.passes.iter().all(|pass| {
                return pass.animated_constants.is_empty()
                    && pass.scripted_constants.is_empty()
                    && !pass.uses_uniform(is_dynamic_uniform);
            });
        });
    }

    pub fn take_sound_triggers(&self) -> Vec<String> {
        return std::mem::take(&mut *self.pending_sound_triggers.borrow_mut());
    }

    pub fn take_sound_specs(&mut self) -> Vec<SoundLayerSpec> {
        return std::mem::take(&mut self.sound_specs);
    }

    pub fn take_sound_volumes(&self) -> Vec<(String, f32)> {
        return std::mem::take(&mut *self.pending_sound_volumes.borrow_mut());
    }

    pub fn set_audio_spectrum(&self, snapshot: AudioSpectrumSnapshot) {
        *self.audio_spectrum.borrow_mut() = snapshot;
    }

    pub const fn report(&self) -> &SceneLoadReport {
        return &self.report;
    }

    pub const fn target_format(&self) -> wgpu::TextureFormat {
        return self.target_format;
    }
}
