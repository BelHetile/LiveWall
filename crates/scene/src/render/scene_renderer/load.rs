use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;

use super::SceneRenderer;
use super::blit::{SceneBlitPass, create_scene_blit_pass};
use super::bloom::{SceneBloomPass, create_scene_bloom_pass};
use super::camera::{CompiledCameraPath, SceneCameraMode};
use super::composite::{CompositeSource, insert_composite_sources};
use super::created::{
    DynamicAssetTemplate, collect_registered_assets, load_dynamic_asset_template,
    normalize_asset_key,
};
use super::layer::{LayerState, LayerValues};
use super::layer_scripts::{LayerScripts, create_script_engine};
use super::lights::read_lights;
use super::mesh::{aligned_bounds, build_ndc_quad, upload_vertices};
use super::node::{DrawItem, SceneNode};
use super::pass::{CompiledPass, clear_pipeline_cache};
use super::quality::SceneQualityConfig;
use super::resources::SceneResources;
use super::settings::{SceneSettings, active_camera_object};
use super::structural::{
    compute_structural_props, obj_can_become_visible, obj_has_any_script,
    scene_has_dynamic_layer_scripts,
};
use super::targets::{SceneTargets, TargetPlan};
use super::textures::{
    MAX_RT_DIM, OFFSCREEN_FORMAT, RenderTargetPool, preload_scene_textures_parallel,
};
use super::transforms::{SceneTransformEntry, is_ancestor_visible};
use super::values::{read_bool, read_f32};
use crate::audio::{AudioSpectrumSnapshot, SoundLayerSpec, SoundPlaybackMode};
use crate::doc::{SceneDocument, SceneEffect, SceneObject, SceneObjectKind};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::error::{RenderError, Result};
use crate::render::particles::{ParticleLayer, ParticleScene};
use crate::render::puppet::PuppetRig;
use crate::render::texture::GpuTexture;
use crate::render::video_tex::VideoTexturePlayer;
use crate::script::SceneScriptEngine;

#[derive(Debug, Clone)]
pub struct SceneLoadReport {
    pub ortho_size: (u32, u32),
    pub rendered_layers: usize,
    pub skipped_layers: Vec<String>,
    pub bc_textures: usize,
    pub uncompressed_textures: usize,
    pub we_shaders_compiled: usize,
    pub fallback_shaders_used: usize,
    pub effects_loaded: usize,
    pub effect_passes_compiled: usize,
    pub particles_loaded: usize,
    pub puppets_loaded: usize,
    pub models_3d_loaded: usize,
    pub texts_loaded: usize,
    pub scripts_loaded: usize,
    pub sounds_loaded: usize,
    pub lights_loaded: usize,
    pub effects_skipped: Vec<String>,
}

impl SceneLoadReport {
    pub fn skipped_parts(&self) -> Vec<String> {
        let mut parts = self.skipped_layers.clone();
        parts.extend(self.effects_skipped.iter().cloned());
        return parts;
    }
}

#[derive(Default)]
pub(super) struct LoadStats {
    pub(super) bc_textures: usize,
    pub(super) uncompressed_textures: usize,
    pub(super) we_shaders_compiled: usize,
    fallback_shaders_used: usize,
    pub(super) effects_loaded: usize,
    pub(super) effect_passes_compiled: usize,
    pub(super) particles_loaded: usize,
    pub(super) puppets_loaded: usize,
    pub(super) models_3d_loaded: usize,
    pub(super) texts_loaded: usize,
    pub(super) scripts_loaded: usize,
    pub(super) sounds_loaded: usize,
    pub(super) lights_loaded: usize,
    effects_skipped: Vec<String>,
    pub(super) unsupported_video_texture: Option<String>,
    pub(super) video_textures: Vec<(Arc<GpuTexture>, VideoTexturePlayer)>,
    pub(super) max_video_tex_dim: Option<u32>,
}

impl LoadStats {
    pub(super) fn count_texture(&mut self, texture: &GpuTexture) {
        if texture.is_bc_compressed {
            self.bc_textures += 1;
        } else {
            self.uncompressed_textures += 1;
        }
    }

    pub(super) fn count_particle(&mut self, layer: &ParticleLayer) {
        self.particles_loaded += 1;
        if layer.is_compressed() {
            self.bc_textures += 1;
        } else {
            self.uncompressed_textures += 1;
        }
    }

    pub(super) fn count_shader(&mut self, is_original: bool) {
        if is_original {
            self.we_shaders_compiled += 1;
        } else {
            self.fallback_shaders_used += 1;
        }
    }

    pub(super) fn skip_effect(&mut self, layer_name: &str, effect: &SceneEffect, reason: &str) {
        self.effects_skipped
            .push(format!("{layer_name}: `{}` ({reason})", effect.file));
    }

    fn report(
        &mut self,
        ortho_size: (u32, u32),
        rendered_layers: usize,
        skipped_layers: Vec<String>,
    ) -> SceneLoadReport {
        return SceneLoadReport {
            ortho_size,
            rendered_layers,
            skipped_layers,
            bc_textures: self.bc_textures,
            uncompressed_textures: self.uncompressed_textures,
            we_shaders_compiled: self.we_shaders_compiled,
            fallback_shaders_used: self.fallback_shaders_used,
            effects_loaded: self.effects_loaded,
            effect_passes_compiled: self.effect_passes_compiled,
            particles_loaded: self.particles_loaded,
            puppets_loaded: self.puppets_loaded,
            models_3d_loaded: self.models_3d_loaded,
            texts_loaded: self.texts_loaded,
            scripts_loaded: self.scripts_loaded,
            sounds_loaded: self.sounds_loaded,
            lights_loaded: self.lights_loaded,
            effects_skipped: std::mem::take(&mut self.effects_skipped),
        };
    }
}

struct SizeLimits {
    viewport: Option<(u32, u32)>,
    rt: u32,
    video: Option<u32>,
    uncompressed: Option<u32>,
}

impl SizeLimits {
    fn new(max_viewport: Option<(u32, u32)>, render_scale_percent: u8) -> Self {
        let scale = f32::from(render_scale_percent.clamp(50, 100)) / 100.0;
        let scaled = |side: u32| (side as f32 * scale).round() as u32;
        let viewport = max_viewport.map(|(w, h)| (scaled(w).max(256), scaled(h).max(144)));
        let longest = viewport.map(|(w, h)| w.max(h));
        let video = longest.map(|side| side.max(scaled(1920)));
        return Self {
            viewport,
            rt: longest
                .unwrap_or_else(|| scaled(MAX_RT_DIM))
                .clamp(256, MAX_RT_DIM),
            video,
            uncompressed: if render_scale_percent >= 100 {
                longest.map(|side| side.max(MAX_RT_DIM))
            } else {
                video
            },
        };
    }
}

pub(super) struct SceneLoader<'a> {
    pub(super) res: SceneResources<'a>,
    pub(super) targets: SceneTargets,
    pub(super) doc: &'a SceneDocument,
    pub(super) settings: &'a SceneSettings,
    pub(super) quality: &'a SceneQualityConfig,
    pub(super) composite_sources: &'a HashMap<usize, CompositeSource>,
    pub(super) composite_outputs: HashMap<u64, (Arc<GpuTexture>, (i32, i32))>,
    pub(super) objects: HashMap<u64, &'a SceneObject>,
    pub(super) keys: HashMap<u64, u32>,
    pub(super) skipped: Vec<String>,
    pub(super) canvas: (u32, u32),
    pub(super) target_format: wgpu::TextureFormat,
    pub(super) rt_pool: RenderTargetPool,
    pub(super) rt_max_dim: u32,
    pub(super) scripts_reach_layers: bool,
    pub(super) switch_effects: bool,
    pub(super) last_drawable: Option<u32>,
    pub(super) has_screen_pass: bool,
    composite_keys: HashMap<u32, u32>,
    nodes: Vec<SceneNode>,
    node_keys: Vec<u32>,
    sound_specs: Vec<SoundLayerSpec>,
    sound_keys: HashMap<u32, String>,
}

const fn can_be_drawn(kind: SceneObjectKind) -> bool {
    return matches!(
        kind,
        SceneObjectKind::ImageOrModel
            | SceneObjectKind::Model3D
            | SceneObjectKind::Particle
            | SceneObjectKind::Text
    );
}

impl SceneLoader<'_> {
    pub(super) fn script_key(&self, key: u32) -> u32 {
        return self.composite_keys.get(&key).copied().unwrap_or(key);
    }

    pub(super) fn ping_targets(&mut self, (w, h): (u32, u32)) -> [Arc<GpuTexture>; 2] {
        return [0, 1].map(|slot| self.rt_pool.get_or_alloc(self.res.gpu, w, h, slot));
    }

    pub(super) fn state_with_scripts(
        &self,
        obj: &SceneObject,
        values: LayerValues,
        scripts: LayerScripts,
    ) -> LayerState {
        return LayerState::new(obj, values, scripts, &self.objects, self.res.user_props);
    }

    pub(super) fn layer_state(
        &mut self,
        key: u32,
        obj: &SceneObject,
        values: LayerValues,
        text: &str,
        rig: Option<&PuppetRig>,
    ) -> LayerState {
        let scripts = self.compile_layer_scripts(key, obj, &values, text, rig);
        return self.state_with_scripts(obj, values, scripts);
    }

    pub(super) fn load_script_controller(
        &mut self,
        key: u32,
        obj: &SceneObject,
        visible: bool,
    ) -> SceneNode {
        let values = LayerValues {
            visible,
            ..LayerValues::read(obj, (0, 0), self.res.user_props)
        };
        let state = self.layer_state(key, obj, values, "", None);
        state.parallax_depth.set([0.0; 2]);
        return SceneNode::ScriptController(Box::new(state));
    }

    fn is_shown(&self, obj: &SceneObject) -> bool {
        return read_bool(obj.visible.as_ref(), self.res.user_props, true)
            && is_ancestor_visible(obj.parent, &self.objects, self.res.user_props);
    }

    fn find_last_drawable(&self) -> Option<u32> {
        let index = self.doc.objects.iter().rposition(|obj| {
            return can_be_drawn(obj.kind()) && (self.scripts_reach_layers || self.is_shown(obj));
        })?;
        return Some(index as u32);
    }

    fn load_objects(&mut self) {
        self.last_drawable = self.find_last_drawable();
        for (index, obj) in self.doc.objects.iter().enumerate() {
            match self.load_object(index as u32, obj) {
                Ok(Some(node)) => {
                    self.node_keys.push(index as u32);
                    self.nodes.push(node);
                }
                Ok(None) => {}
                Err(reason) => {
                    self.skipped
                        .push(format!("[{index}] {:?} ({reason})", obj.name));
                }
            }
        }
    }

    fn load_object(
        &mut self,
        key: u32,
        obj: &SceneObject,
    ) -> std::result::Result<Option<SceneNode>, String> {
        let kind = obj.kind();
        let is_composite = self.composite_sources.contains_key(&(key as usize));
        let is_shown = is_composite || self.is_shown(obj);
        let visible = if self.scripts_reach_layers {
            is_composite || read_bool(obj.visible.as_ref(), self.res.user_props, true)
        } else {
            is_shown
        };
        let is_group = self.scripts_reach_layers && kind == SceneObjectKind::Other;
        let can_show = self.scripts_reach_layers || obj_can_become_visible(obj);
        let is_loaded = is_shown || can_show && can_be_drawn(kind);
        if is_group || !is_loaded {
            if is_group || obj_has_any_script(obj) {
                return Ok(Some(self.load_script_controller(key, obj, visible)));
            }
            return Err("visible=false".to_string());
        }

        let canvas = if kind == SceneObjectKind::Model3D {
            (0, 0)
        } else {
            self.canvas
        };
        let values = LayerValues {
            visible,
            ..LayerValues::read(obj, canvas, self.res.user_props)
        };
        match kind {
            SceneObjectKind::ImageOrModel => return self.load_image(key, obj, values),
            SceneObjectKind::Model3D => return self.load_model3d(key, obj, values).map(Some),
            SceneObjectKind::Particle => return self.load_particle(key, obj, values).map(Some),
            SceneObjectKind::Text => return self.load_text(key, obj, values).map(Some),
            SceneObjectKind::Sound => return self.load_sound(key, obj).map(|()| None),
            SceneObjectKind::Light => {
                self.res.stats.lights_loaded += 1;
                return Ok(None);
            }
            SceneObjectKind::Camera => return Ok(None),
            SceneObjectKind::Other if obj.path.is_some() => return Ok(None),
            SceneObjectKind::Other => return Err(format!("kind={kind:?}")),
        }
    }

    fn load_sound(&mut self, key: u32, obj: &SceneObject) -> std::result::Result<(), String> {
        let tracks: Vec<_> = obj
            .sound
            .iter()
            .filter_map(|path| self.res.assets.read_bytes(path))
            .filter(|bytes| !bytes.is_empty())
            .collect();
        if tracks.is_empty() {
            return Err("Sound files missing in archive".to_string());
        }
        let min_delay = obj.mintime.unwrap_or(1.0).max(0.0);
        let max_delay = obj.maxtime.unwrap_or(5.0).max(min_delay);
        self.sound_specs.push(SoundLayerSpec {
            name: obj.name.clone(),
            tracks,
            volume: read_f32(obj.volume.as_ref(), self.res.user_props, 1.0),
            mode: SoundPlaybackMode::parse_str(obj.playbackmode.as_deref()),
            start_silent: obj.startsilent.unwrap_or(false),
            delay_range: (min_delay, max_delay),
        });
        self.sound_keys.insert(key, obj.name.clone());
        self.res.stats.sounds_loaded += 1;
        return Ok(());
    }

    fn link_particle_images(&mut self) -> Vec<Arc<GpuTexture>> {
        let mut textures: Vec<Arc<GpuTexture>> = Vec::new();
        for node in &mut self.nodes {
            let SceneNode::Particle(particle) = node else {
                continue;
            };
            let owner = particle.bindings.owner_idx;
            for spec in &mut particle.bindings.images {
                let Some((shared, size)) = self.composite_outputs.get(&spec.layer_id) else {
                    self.skipped.push(format!(
                        "[{owner}] {:?} (emitterimage layer {} not rendered)",
                        self.doc.objects[owner].name, spec.layer_id
                    ));
                    continue;
                };
                spec.shared = Some(Arc::clone(shared));
                spec.logical_size = *size;
                let (x0, x1, y0, y1) =
                    aligned_bounds(size.0 as f32, size.1 as f32, spec.alignment.as_deref());
                spec.offset = [(x0 + x1) * 0.5, (y0 + y1) * 0.5];
                if !textures.iter().any(|t| Arc::ptr_eq(t, shared)) {
                    textures.push(Arc::clone(shared));
                }
            }
        }
        return textures;
    }

    fn transform_entries(&self) -> HashMap<u32, SceneTransformEntry> {
        let nodes: HashMap<u32, usize> = self.node_keys.iter().copied().zip(0..).collect();
        return (0..)
            .zip(&self.doc.objects)
            .map(|(key, obj)| {
                let values = LayerValues::read(obj, (0, 0), self.res.user_props);
                let entry = SceneTransformEntry {
                    parent: obj.parent.and_then(|id| self.keys.get(&id)).copied(),
                    attachment: obj.attachment.clone(),
                    node_index: nodes.get(&key).copied(),
                    origin: values.origin,
                    scale: values.scale,
                    angles: values.angles,
                    visible: values.visible,
                };
                return (key, entry);
            })
            .collect();
    }

    fn load_registered_assets(&mut self) -> HashMap<String, Option<Rc<DynamicAssetTemplate>>> {
        let script_engine = self.res.script_engine.take();
        let mut templates = HashMap::new();
        for path in collect_registered_assets(self.doc) {
            let key = normalize_asset_key(&path);
            if templates.contains_key(&key) || key.starts_with("fonts/") {
                continue;
            }
            let template = load_dynamic_asset_template(&mut self.res, &path);
            templates.insert(key, template.map(Rc::new));
        }
        self.res.script_engine = script_engine;
        return templates;
    }
}

fn load_camera_path(assets: &SceneAssetSource, doc: &SceneDocument) -> Option<CompiledCameraPath> {
    let own = active_camera_object(doc)
        .and_then(|camera| camera.path.as_ref())
        .and_then(Value::as_str);
    let mut files: Vec<String> = Vec::new();
    for path in own
        .into_iter()
        .chain(doc.camera.paths.iter().map(String::as_str))
    {
        if !path.trim().is_empty() && !files.iter().any(|known| known == path) {
            files.push(path.to_string());
        }
    }
    return CompiledCameraPath::load(assets, &files);
}

struct ScriptStart<'a> {
    scene_text: &'a str,
    canvas: (u32, u32),
    user_props: &'a BTreeMap<String, Value>,
    doc: &'a SceneDocument,
    composite_sources: &'a HashMap<usize, CompositeSource>,
    keys: &'a HashMap<u64, u32>,
    assets: &'a SceneAssetSource,
    particle_scene: &'a ParticleScene,
    camera_mode: SceneCameraMode,
}

fn start_scripts(start: &ScriptStart<'_>) -> Option<SceneScriptEngine> {
    let mut script_engine = start
        .scene_text
        .contains("\"script\"")
        .then(|| {
            return create_script_engine(
                start.canvas,
                start.user_props,
                &start.doc.objects,
                start.composite_sources,
                start.keys,
                start.assets,
                start.assets.saved_storage(),
            );
        })
        .flatten();
    if let Some(engine) = script_engine.as_mut() {
        engine.set_camera_perspective(start.particle_scene.is_3d);
        if let SceneCameraMode::Perspective {
            eye, center, up, ..
        } = start.camera_mode
        {
            engine.set_initial_camera_transforms(eye, center, up);
        }
    }
    return script_engine;
}

fn final_passes(
    gpu: &GpuContext,
    targets: &SceneTargets,
    target_format: wgpu::TextureFormat,
    quality: &SceneQualityConfig,
    has_screen_pass: bool,
    settings: &SceneSettings,
) -> (Option<SceneBlitPass>, Option<SceneBloomPass>) {
    let scene_blit = targets
        .scene
        .as_ref()
        .filter(|_| !has_screen_pass)
        .map(|rt| create_scene_blit_pass(gpu.device(), rt, target_format, quality.color));
    let bloom = &settings.bloom;
    let scene_bloom = targets
        .scene
        .as_ref()
        .filter(|_| quality.bloom_enabled && bloom.enabled)
        .map(|rt| {
            return create_scene_bloom_pass(
                gpu,
                rt,
                target_format,
                bloom.threshold,
                bloom.strength,
                bloom.tint,
            );
        });
    return (scene_blit, scene_bloom);
}

struct SceneUses {
    audio: bool,
    media: bool,
    pointer_buttons: bool,
}

impl SceneUses {
    fn of(nodes: &[SceneNode], script_engine: Option<&SceneScriptEngine>) -> Self {
        let shader_uses = |matches: fn(&str) -> bool| {
            return nodes
                .iter()
                .flat_map(SceneNode::passes)
                .any(|pass| pass.uses_uniform(matches));
        };
        let particle_uses = |uses: fn(&ParticleLayer) -> bool| {
            return nodes
                .iter()
                .any(|node| matches!(node, SceneNode::Particle(p) if uses(&p.layer)));
        };
        let audio = nodes
            .iter()
            .flat_map(SceneNode::passes)
            .any(CompiledPass::uses_audio)
            || particle_uses(ParticleLayer::uses_audio)
            || script_engine.is_some_and(SceneScriptEngine::uses_audio);
        let media = script_engine.is_some_and(SceneScriptEngine::uses_media);
        let pointer_buttons = shader_uses(|name| name == "g_PointerState");
        return Self {
            audio,
            media,
            pointer_buttons,
        };
    }
}

impl SceneRenderer {
    pub fn load_offscreen(gpu: &GpuContext, assets: &SceneAssetSource) -> Result<Self> {
        return Self::load_offscreen_for_viewport(gpu, assets, None);
    }

    pub fn load_offscreen_for_viewport(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        max_viewport: Option<(u32, u32)>,
    ) -> Result<Self> {
        return Self::load_offscreen_for_viewport_with_quality(
            gpu,
            assets,
            max_viewport,
            SceneQualityConfig::default(),
        );
    }

    pub fn load_offscreen_for_viewport_with_quality(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        max_viewport: Option<(u32, u32)>,
        quality: SceneQualityConfig,
    ) -> Result<Self> {
        let mut renderer = Self::load_for_viewport_with_quality(
            gpu,
            assets,
            wgpu::TextureFormat::Rgba8Unorm,
            max_viewport,
            quality,
        )?;
        renderer.sound_specs.clear();
        renderer.sound_specs.shrink_to_fit();
        renderer.sound_keys.clear();
        return Ok(renderer);
    }

    pub fn load(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        target_format: wgpu::TextureFormat,
    ) -> Result<Self> {
        return Self::load_for_viewport(gpu, assets, target_format, None);
    }

    pub fn load_for_viewport(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        target_format: wgpu::TextureFormat,
        max_viewport: Option<(u32, u32)>,
    ) -> Result<Self> {
        return Self::load_for_viewport_with_quality(
            gpu,
            assets,
            target_format,
            max_viewport,
            SceneQualityConfig::default(),
        );
    }

    pub fn load_for_viewport_with_quality(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        target_format: wgpu::TextureFormat,
        max_viewport: Option<(u32, u32)>,
        quality: SceneQualityConfig,
    ) -> Result<Self> {
        clear_pipeline_cache();
        crate::render::text::clear_font_cache();
        let limits = SizeLimits::new(max_viewport, quality.render_scale_percent);
        let scene_text = assets
            .read_scene_json()
            .ok_or_else(|| RenderError::SceneAsset("scene.json not found".to_string()))?;
        let mut doc = SceneDocument::parse_str(&scene_text)
            .map_err(|e| RenderError::SceneAsset(format!("parse scene.json: {e}")))?;
        let user_props = assets.load_user_property_defaults();
        let composite_sources = insert_composite_sources(&mut doc, &user_props);
        let doc = doc;
        let settings = SceneSettings::read(&doc, &user_props);
        let canvas = doc
            .general
            .orthogonalprojection
            .as_ref()
            .map_or((1920, 1080), |o| (o.width.max(1), o.height.max(1)));
        let particle_scene = ParticleScene {
            is_3d: matches!(settings.camera_mode, SceneCameraMode::Perspective { .. }),
            version: doc.version as i32,
            hdr: doc.general.hdr == Some(true),
            size: [canvas.0 as f32, canvas.1 as f32],
            fov: settings.particle_fov,
        };
        let has_depth = doc
            .objects
            .iter()
            .any(|o| o.kind() == SceneObjectKind::Model3D);
        let scripts_reach_layers = scene_has_dynamic_layer_scripts(&doc);
        let switch_effects = scene_text.contains("getEffect") && scene_text.contains(".visible");

        let targets = TargetPlan {
            gpu,
            assets,
            doc: &doc,
            settings: &settings,
            quality: &quality,
            user_props: &user_props,
            canvas,
            viewport: limits.viewport,
            rt_max_dim: limits.rt,
            has_depth,
            scripts_reach_layers,
            switch_effects,
        }
        .create();
        let objects: HashMap<u64, &SceneObject> = doc
            .objects
            .iter()
            .filter_map(|o| o.id.map(|id| (id, o)))
            .collect();
        let keys: HashMap<u64, u32> = (0..)
            .zip(&doc.objects)
            .filter_map(|(key, o)| o.id.map(|id| (id, key)))
            .collect();
        let composite_keys = composite_sources
            .iter()
            .filter_map(|(index, source)| Some((*index as u32, *keys.get(&source.id)?)))
            .collect();

        let mut textures = HashMap::new();
        let mut stats = LoadStats {
            max_video_tex_dim: limits.video,
            ..LoadStats::default()
        };
        preload_scene_textures_parallel(
            gpu,
            assets,
            &doc,
            &objects,
            &user_props,
            scripts_reach_layers,
            limits.uncompressed,
            &mut textures,
            &mut stats,
        );
        let script_engine = start_scripts(&ScriptStart {
            scene_text: &scene_text,
            canvas,
            user_props: &user_props,
            doc: &doc,
            composite_sources: &composite_sources,
            keys: &keys,
            assets,
            particle_scene: &particle_scene,
            camera_mode: settings.camera_mode,
        });

        let mut loader = SceneLoader {
            res: SceneResources {
                gpu,
                assets,
                user_props: &user_props,
                particle_scene,
                scene_draw_format: match targets.scene {
                    Some(_) => OFFSCREEN_FORMAT,
                    None => target_format,
                },
                has_depth,
                max_uncompressed_tex_dim: limits.uncompressed,
                fallback_white: Arc::new(GpuTexture::solid_rgba(
                    gpu,
                    [255; 4],
                    "we-fallback-white",
                )),
                fallback_particle: Arc::new(GpuTexture::soft_radial_glow(
                    gpu,
                    64,
                    "we-fallback-particle",
                )),
                textures,
                script_engine,
                stats,
            },
            targets,
            doc: &doc,
            settings: &settings,
            quality: &quality,
            composite_sources: &composite_sources,
            composite_outputs: HashMap::new(),
            objects,
            keys,
            skipped: Vec::new(),
            canvas,
            target_format,
            rt_pool: RenderTargetPool::default(),
            rt_max_dim: limits.rt,
            scripts_reach_layers,
            switch_effects,
            last_drawable: None,
            has_screen_pass: false,
            composite_keys,
            nodes: Vec::new(),
            node_keys: Vec::new(),
            sound_specs: Vec::new(),
            sound_keys: HashMap::new(),
        };
        loader.load_objects();
        let particle_image_textures = loader.link_particle_images();
        let transform_entries = loader.transform_entries();
        let dynamic_templates = loader.load_registered_assets();
        let lights = read_lights(&doc, &loader.objects, &user_props);

        let SceneLoader {
            res,
            targets,
            skipped,
            has_screen_pass,
            composite_keys,
            nodes,
            node_keys,
            sound_specs,
            sound_keys,
            ..
        } = loader;
        let SceneResources {
            scene_draw_format,
            fallback_white,
            fallback_particle,
            script_engine,
            mut stats,
            ..
        } = res;
        if let Some(error) = stats.unsupported_video_texture {
            return Err(RenderError::TextureUpload(error));
        }
        let structural_props = compute_structural_props(
            assets,
            &doc,
            &user_props,
            switch_effects,
            !composite_sources.is_empty(),
            &node_keys,
            &nodes,
        );
        let mut script_engine = script_engine.filter(|_| stats.scripts_loaded > 0);
        if let Some(engine) = script_engine.as_mut() {
            engine.apply_user_properties();
        }
        gpu.flush_uploads();

        let (scene_blit, scene_bloom) = final_passes(
            gpu,
            &targets,
            target_format,
            &quality,
            has_screen_pass,
            &settings,
        );
        let uses = SceneUses::of(&nodes, script_engine.as_ref());

        return Ok(Self {
            offscreen_readback: None,
            rt_max_dim: limits.rt,
            ortho_width: canvas.0 as f32,
            ortho_height: canvas.1 as f32,
            quality,
            camera_path: load_camera_path(assets, &doc),
            settings,
            script_camera: RefCell::new(None),
            lights,
            parallax_cursor: Cell::new([0.5, 0.5]),
            visible_size: Cell::new([canvas.0 as f32, canvas.1 as f32]),
            target_format,
            has_depth,
            depth_target: RefCell::new(None),
            reflection_target: targets.reflection,
            shadow_map: targets.shadow_map,
            ssao_pass: targets.ssao,
            report: stats.report(canvas, nodes.len(), skipped),
            video_textures: stats.video_textures,
            ndc_quad_vb: upload_vertices(gpu, "scene-ndc-quad-vb", &build_ndc_quad()),
            scene_rt: targets.scene,
            refract_bg_rt: targets.behind_particles,
            scene_blit,
            scene_bloom,
            node_shown: vec![Cell::new(true); node_keys.len()],
            node_keys,
            composite_keys,
            scripts_reach_layers,
            has_parented_nodes: Cell::new(transform_entries.values().any(|e| e.parent.is_some())),
            transform_entries: RefCell::new(transform_entries),
            draw_order: RefCell::new((0..nodes.len()).map(DrawItem::Node).collect()),
            nodes,
            assets: assets.clone(),
            default_props: assets.load_project_property_defaults(),
            doc,
            structural_props,
            user_props,
            particle_scene,
            scene_draw_format,
            max_uncompressed_tex_dim: limits.uncompressed,
            fallback_white,
            fallback_particle,
            dynamic_templates: RefCell::new(dynamic_templates),
            created_layers: RefCell::new(BTreeMap::new()),
            script_meshes: RefCell::new(HashMap::new()),
            pending_sound_triggers: RefCell::new(Vec::new()),
            pending_sound_volumes: RefCell::new(Vec::new()),
            sound_keys,
            sound_specs,
            uses_audio: uses.audio,
            uses_media: uses.media,
            uses_pointer_buttons: uses.pointer_buttons,
            audio_spectrum: RefCell::new(AudioSpectrumSnapshot::SILENT),
            media_snapshot: RefCell::new(None),
            media_thumb: None,
            media_prev_thumb: None,
            media_thumb_applied: None,
            script_engine: script_engine.map(RefCell::new),
            last_time_sec: Cell::new(None),
            last_pointer: Cell::new(None),
            pointer_state: Cell::new([0.0; 4]),
            ubo_scratch: RefCell::new(Vec::with_capacity(2048)),
            particle_images: RefCell::new(HashMap::new()),
            particle_image_textures,
            particle_scene_frame: 0,
            canvas_size: canvas,
            script_viewport: Cell::new(None),
        });
    }
}
