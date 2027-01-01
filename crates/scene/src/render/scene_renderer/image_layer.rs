use std::sync::Arc;

use serde_json::Value;

use super::effects::{
    EffectChain, build_layer_effect_passes, compose_capture_pass, is_compose_object,
    is_fullscreen_compose_object, is_passthrough_compose, used_effects,
};
use super::layer::LayerValues;
use super::layer_scripts::LayerScripts;
use super::load::SceneLoader;
use super::math::Mat4;
use super::mesh::{MeshBuffers, aligned_bounds, build_quad_from_bounds, upload_vertices};
use super::model::PreparedModelSubmesh;
use super::node::{
    PreparedLayer, PreparedPuppetChannelmap, SceneNode, load_object_model_and_pass,
    resolve_layer_size,
};
use super::pass::{
    CompiledPass, MaterialPassSpec, PassGeometry, PassTarget, TextureCopy,
    alpha_output_mode_for_blending, blend_state_from_we, compile_material_pass,
    effective_we_blending,
};
use super::structural::obj_has_any_script;
use super::textures::{MAX_RT_DIM, OFFSCREEN_FORMAT, SpriteSheetAnim, cap_rt_dimensions_to};
use crate::doc::{
    DynamicValue, MaterialDefinition, MaterialPass, ModelDefinition, SceneEffect, SceneObject,
};
use crate::format::{MdlFile, MdlSubmesh};
use crate::render::puppet::PuppetRig;
use crate::render::texture::GpuTexture;

struct Puppet {
    mdl: MdlFile,
    rig: Option<PuppetRig>,
}

struct ImageSource<'a> {
    key: u32,
    obj: &'a SceneObject,
    model: Option<ModelDefinition>,
    material: MaterialPass,
    textures: Vec<Arc<GpuTexture>>,
    sheet: Option<SpriteSheetAnim>,
    effects: Vec<&'a SceneEffect>,
    puppet: Option<Puppet>,
    values: LayerValues,
    size: [f32; 2],
    rt_size: (u32, u32),
    is_compose: bool,
    is_fullscreen_compose: bool,
    is_procedural_quad: bool,
    is_composite: bool,
}

#[derive(Default)]
struct ImagePasses {
    passes: Vec<CompiledPass>,
    capture_scene_into: Option<Arc<GpuTexture>>,
    clear_before: Option<(Arc<GpuTexture>, wgpu::Color)>,
    effect_output: Option<Arc<GpuTexture>>,
    channelmap: Option<Arc<GpuTexture>>,
}

impl Puppet {
    fn primary(&self) -> Option<&MdlSubmesh> {
        return self.mdl.primary_submesh();
    }

    fn extras(&self) -> impl Iterator<Item = &MdlSubmesh> {
        return extra_submeshes(&self.mdl);
    }
}

pub(super) fn extra_submeshes(mdl: &MdlFile) -> impl Iterator<Item = &MdlSubmesh> {
    let primary = mdl.primary_submesh().map(std::ptr::from_ref);
    return mdl
        .submeshes
        .iter()
        .filter(move |submesh| primary != Some(*submesh) && !submesh.is_empty());
}

impl ImageSource<'_> {
    fn blending(&self) -> Option<&str> {
        return effective_we_blending(self.obj.color_blend_mode, self.material.blending.as_deref());
    }

    fn effect_blending(&self) -> Option<&str> {
        let is_additive = self.is_procedural_quad
            && self.obj.color_blend_mode.is_none()
            && self.material.blending.is_none()
            && self.effects.iter().any(|effect| draws_directly(effect));
        if is_additive {
            return Some("additive");
        }
        return self.blending();
    }

    fn has_channelmaps(&self) -> bool {
        return self
            .puppet
            .as_ref()
            .is_some_and(|puppet| puppet.extras().next().is_some());
    }

    fn sheet_pages(&self) -> &[Arc<GpuTexture>] {
        return self
            .sheet
            .as_ref()
            .map_or(&[], |sheet| sheet.page_textures.as_slice());
    }

    fn is_fullscreen(&self) -> bool {
        let model_fullscreen = self.model.as_ref().and_then(|m| m.fullscreen);
        return self.is_fullscreen_compose
            || self.obj.fullscreen == Some(true)
            || model_fullscreen == Some(true);
    }

    fn can_skip_base_pass(&self) -> bool {
        let is_one = |value: f32| (value - 1.0).abs() < 1e-3;
        let has_script = |value: &Option<DynamicValue>| {
            return value.as_ref().is_some_and(DynamicValue::has_script);
        };
        let is_plain_shader = self.material.shader.as_deref().is_none_or(|shader| {
            return shader.eq_ignore_ascii_case("genericimage2")
                || shader.eq_ignore_ascii_case("genericimage4");
        });
        return !self.is_compose
            && !self.has_channelmaps()
            && self.sheet.is_none()
            && is_plain_shader
            && self.values.color.into_iter().all(is_one)
            && is_one(self.values.brightness)
            && is_one(self.values.alpha)
            && !has_script(&self.obj.color)
            && !has_script(&self.obj.alpha)
            && self.textures[0]
                .uv_scale
                .iter()
                .all(|scale| (scale - 1.0).abs() < 1e-4)
            && self.material.constantshadervalues.is_empty();
    }

    fn material_with_alpha_mode(&self) -> MaterialPass {
        let mut material = self.material.clone();
        let alpha_mode = alpha_output_mode_for_blending(self.blending());
        if alpha_mode != 0 {
            material.combos.insert(
                "FRAME_ALPHA_OUTPUT_MODE".to_string(),
                Value::from(alpha_mode),
            );
        }
        return material;
    }
}

fn draws_directly(effect: &SceneEffect) -> bool {
    return effect
        .passes
        .iter()
        .flat_map(|pass| &pass.combos)
        .any(|(name, value)| {
            return name.eq_ignore_ascii_case("DIRECTDRAW")
                && match value {
                    Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                    Value::Bool(b) => *b,
                    Value::String(s) => s.trim().parse::<i64>().unwrap_or(0) != 0,
                    _ => false,
                };
        });
}

fn apply_instance_overrides(material: &mut MaterialPass, instance: &Value) {
    let names = instance.get("textures").and_then(Value::as_array);
    for (slot, name) in names.into_iter().flatten().enumerate() {
        if material.textures.len() <= slot {
            material.textures.push(None);
        }
        if let Some(name) = name.as_str().filter(|name| !name.is_empty()) {
            material.textures[slot] = Some(name.to_string());
        }
    }
    if let Some(user) = instance.get("usertextures").and_then(Value::as_array) {
        material.usertextures.clone_from(user);
    }
    let entries = |field: &str| {
        return instance
            .get(field)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.clone(), value.clone()));
    };
    material.combos.extend(entries("combos"));
    material
        .constantshadervalues
        .extend(entries("constantshadervalues"));
}

fn only_shows_scene(material: &MaterialPass) -> bool {
    return material.shader.as_deref().is_none_or(|shader| {
        return matches!(
            shader.to_ascii_lowercase().as_str(),
            "" | "genericimage"
                | "genericimage2"
                | "genericimage3"
                | "genericimage4"
                | "passthrough"
                | "solidlayer"
        );
    });
}

impl SceneLoader<'_> {
    pub(super) fn load_image(
        &mut self,
        key: u32,
        obj: &SceneObject,
        values: LayerValues,
    ) -> Result<Option<SceneNode>, String> {
        let (model, mut material) = load_object_model_and_pass(obj, self.res.assets);
        let effects = used_effects(obj, self.res.user_props, self.switch_effects);
        let is_empty_solid = obj.solid == Some(true)
            && obj.image.is_none()
            && obj.sprite.is_none()
            && obj.size.is_none();
        let samples_scene = material
            .textures
            .first()
            .and_then(Option::as_deref)
            .is_some_and(|name| name.starts_with("_rt_") || name.starts_with("_alias_"));
        let is_compose = is_compose_object(obj) || samples_scene;
        let is_empty_compose =
            is_compose_object(obj) || samples_scene && only_shows_scene(&material);
        if effects.is_empty() && (is_empty_solid || is_empty_compose) {
            if obj_has_any_script(obj) {
                return Ok(Some(self.load_script_controller(key, obj, values.visible)));
            }
            if is_empty_solid {
                return Ok(None);
            }
            return Err("empty composition layer with no active effects".to_string());
        }

        if let Some(instance) = &obj.instance {
            apply_instance_overrides(&mut material, instance);
        }
        let mut material = material.with_user_textures(self.res.assets, self.res.user_props);
        let (mut textures, sheet) = self.res.material_textures(&mut material, !is_compose);
        let is_procedural_quad = obj
            .shape
            .as_deref()
            .is_some_and(|shape| shape.eq_ignore_ascii_case("quad"))
            && obj.image.is_none()
            && obj.sprite.is_none()
            && obj.solid != Some(true);
        if textures.is_empty() {
            textures.push(if is_procedural_quad {
                let clear = GpuTexture::solid_rgba(self.res.gpu, [0; 4], "we-fallback-transparent");
                Arc::new(clear)
            } else {
                Arc::clone(&self.res.fallback_white)
            });
        }

        let is_composite = self.composite_sources.contains_key(&(key as usize));
        let puppet = model
            .as_ref()
            .and_then(|model| model.puppet.as_deref())
            .filter(|_| !is_compose && !is_composite)
            .and_then(|path| self.read_puppet(obj, path));
        let is_fullscreen_compose =
            is_compose && is_fullscreen_compose_object(obj, self.canvas.0, self.canvas.1);
        let size = if is_fullscreen_compose {
            [self.canvas.0 as f32, self.canvas.1 as f32]
        } else {
            resolve_layer_size(
                obj,
                model.as_ref(),
                sheet.as_ref(),
                &textures[0],
                self.canvas,
            )
        };
        let rt_size = match &self.targets.scene {
            Some(scene) if is_fullscreen_compose => scene.texture_size,
            _ => cap_rt_dimensions_to(
                size[0].round().max(1.0) as u32,
                size[1].round().max(1.0) as u32,
                if puppet.is_some() {
                    MAX_RT_DIM
                } else {
                    self.rt_max_dim
                },
            ),
        };
        let source = ImageSource {
            key,
            obj,
            model,
            material,
            textures,
            sheet,
            effects,
            puppet,
            values,
            size,
            rt_size,
            is_compose,
            is_fullscreen_compose,
            is_procedural_quad,
            is_composite,
        };
        return self.build_image(source);
    }

    fn read_puppet(&self, obj: &SceneObject, path: &str) -> Option<Puppet> {
        let bytes = self.res.assets.read_bytes(path)?;
        let mdl = match MdlFile::from_bytes(&bytes) {
            Ok(mdl) => mdl,
            Err(error) => {
                tracing::warn!(
                    layer = %obj.name,
                    mdl = %path,
                    %error,
                    "failed to parse .mdl puppet mesh; falling back to flat quad"
                );
                return None;
            }
        };
        let primary = mdl.primary_submesh().filter(|s| !s.is_empty())?;
        let rig = if primary.is_skinned() || !mdl.attachments.is_empty() {
            PuppetRig::from_mdl(&mdl, &obj.animationlayers, self.res.user_props)
        } else {
            None
        };
        return Some(Puppet { mdl, rig });
    }

    fn build_image(&mut self, mut source: ImageSource<'_>) -> Result<Option<SceneNode>, String> {
        let gpu = self.res.gpu;
        let obj = source.obj;
        let key = source.key;
        let (x0, x1, y0, y1) =
            aligned_bounds(source.size[0], source.size[1], obj.alignment.as_deref());
        let uv_scale = match source.sheet {
            Some(_) => [1.0, 1.0],
            None => source.textures[0].uv_scale,
        };
        let quad = build_quad_from_bounds(x0, x1, y0, y1, uv_scale);
        let vertex_buffer = upload_vertices(gpu, &format!("layer-vb-{}", obj.name), &quad);
        let is_padded = uv_scale.iter().any(|scale| (scale - 1.0).abs() > 1e-4);
        let unpadded_vertex_buffer = is_padded.then(|| {
            let quad = build_quad_from_bounds(x0, x1, y0, y1, [1.0, 1.0]);
            return upload_vertices(gpu, &format!("layer-vb-unpadded-{}", obj.name), &quad);
        });

        let mut built = self.effect_passes(&source)?;
        if source.has_channelmaps() && built.channelmap.is_none() {
            let [target, _] = self.ping_targets(source.rt_size);
            let base = self.base_pass(&source, &target)?;
            built.passes.insert(0, base);
            built.channelmap = Some(Arc::clone(&target));
            built.effect_output = Some(target);
        }

        let mut composite_into = None;
        if source.is_composite {
            composite_into = self.share_composite(&source, &mut built)?;
            if composite_into.is_none() {
                return Ok(None);
            }
        }

        let mut puppet_mesh = None;
        let mut puppet_rig = None;
        let mut secondary_puppets = Vec::new();
        if let Some(puppet) = source.puppet.take() {
            let (mesh, pass) = self.puppet_pass(&source, &puppet, built.effect_output.as_ref())?;
            built.passes.push(pass);
            puppet_mesh = Some(mesh);
            if let Some(target) = &built.channelmap {
                secondary_puppets = self.channelmap_passes(&source, &puppet, target);
            }
            puppet_rig = puppet.rig;
            self.res.stats.puppets_loaded += 1;
        } else if built.passes.is_empty() {
            built.passes.push(self.scene_pass(&source)?);
        }

        self.register_video(key, &built.passes);
        let scripts = if source.is_composite {
            LayerScripts::default()
        } else {
            self.compile_layer_scripts(key, obj, &source.values, "", puppet_rig.as_ref())
        };
        if let (Some(sheet), Some(engine)) = (&source.sheet, self.res.script_engine.as_mut()) {
            engine.set_layer_texture_animation(key, sheet.frames.len(), sheet.total_duration);
        }
        let fullscreen = source.is_fullscreen();
        let uses_audio = built.passes.iter().any(CompiledPass::uses_audio);
        return Ok(Some(SceneNode::Image(Box::new(PreparedLayer {
            state: self.state_with_scripts(obj, source.values, scripts),
            local_ortho: Mat4::ortho_wgpu(x0, x1, y0, y1, -1000.0, 1000.0),
            fullscreen,
            is_billboard_sprite: obj.sprite.is_some(),
            camera_relative: obj.camerarelative.unwrap_or(false),
            skip_when_silent: source.is_compose && !fullscreen && uses_audio,
            capture_scene_into: built.capture_scene_into,
            clear_rt_before_passes: built.clear_before,
            composite_into,
            vertex_buffer,
            unpadded_vertex_buffer,
            rt_size: [source.rt_size.0 as f32, source.rt_size.1 as f32],
            puppet_mesh,
            puppet_rig,
            secondary_puppets,
            spritesheet: source.sheet,
            text_source: None,
            passes: built.passes,
        }))));
    }

    fn draws_to_screen(&self, source: &ImageSource<'_>) -> bool {
        let has_script = |value: &Option<DynamicValue>| {
            return value.as_ref().is_some_and(DynamicValue::has_script);
        };
        return self.targets.scene.is_some()
            && !(self.quality.bloom_enabled && self.settings.bloom.enabled)
            && self.quality.color.is_identity()
            && source.values.visible
            && !self.scripts_reach_layers
            && self.last_drawable == Some(source.key)
            && source.is_fullscreen_compose
            && source.puppet.is_none()
            && !has_script(&source.obj.visible)
            && !has_script(&source.obj.alpha);
    }

    fn effect_passes(&mut self, source: &ImageSource<'_>) -> Result<ImagePasses, String> {
        let mut built = ImagePasses::default();
        if source.effects.is_empty() {
            return Ok(built);
        }
        let obj = source.obj;
        let ping = self.ping_targets(source.rt_size);
        let first = Arc::clone(&ping[0]);
        let (output, output_format) = if self.draws_to_screen(source) {
            (PassTarget::FinalSwapchain, self.target_format)
        } else {
            (PassTarget::SceneOutput, self.res.scene_draw_format)
        };
        let compare = if source.is_fullscreen_compose {
            wgpu::CompareFunction::Always
        } else {
            wgpu::CompareFunction::LessEqual
        };
        let chain = EffectChain {
            layer_name: &obj.name,
            layer_key: self.script_key(source.key),
            layer_effects: &obj.effects,
            used_effects: &source.effects,
            switch_effects: self.switch_effects,
            ping,
            base_texture: source.can_skip_base_pass().then_some(&source.textures[0]),
            scene_rt: self.targets.scene.as_ref(),
            rt_size: source.rt_size,
            rt_max_dim: self.rt_max_dim,
            output,
            output_format,
            depth_stencil: self.res.scene_depth(compare),
            blending: source.effect_blending(),
            is_compose: source.is_fullscreen_compose,
            copies_background: source.is_fullscreen_compose && obj.copybackground != Some(false),
            to_offscreen: source.puppet.is_some() || source.is_composite,
        };
        let effects = build_layer_effect_passes(&mut self.res, &mut self.rt_pool, &chain);
        let Some(last) = effects.passes.last() else {
            if source.is_compose {
                return Err("composition layer had no compilable effect passes".to_string());
            }
            return Ok(built);
        };
        self.has_screen_pass |= matches!(last.target, PassTarget::FinalSwapchain);

        let cleared = Some((Arc::clone(&first), wgpu::Color::TRANSPARENT));
        if source.is_fullscreen_compose {
            if !effects.used_direct_input && chain.copies_background {
                built.capture_scene_into = Some(first);
            } else if !effects.used_direct_input {
                built.clear_before = cleared;
            }
        } else if source.is_compose {
            let capture = self
                .targets
                .scene
                .as_ref()
                .filter(|_| is_passthrough_compose(obj))
                .and_then(|scene| compose_capture_pass(&self.res, &obj.name, scene, &first));
            if capture.is_none() {
                built.clear_before = cleared;
            }
            built.passes.extend(capture);
        } else if !effects.used_direct_input {
            built.passes.push(self.base_pass(source, &first)?);
            if source.has_channelmaps() {
                built.channelmap = Some(first);
            }
        }
        built.passes.extend(effects.passes);
        built.effect_output = Some(effects.output);
        return Ok(built);
    }

    fn base_pass(
        &mut self,
        source: &ImageSource<'_>,
        target: &Arc<GpuTexture>,
    ) -> Result<CompiledPass, String> {
        let mut material = source.material.clone();
        if source.puppet.is_some() {
            material
                .combos
                .insert("LIGHTING".to_string(), Value::from(0));
        }
        return compile_material_pass(
            &mut self.res,
            MaterialPassSpec {
                label: &format!("base-{}", source.obj.name),
                material: &material,
                textures: source.textures.clone(),
                spritesheet_pages: source.sheet_pages(),
                format: OFFSCREEN_FORMAT,
                blend: wgpu::BlendState::REPLACE,
                depth_stencil: None,
                target: PassTarget::Offscreen(Arc::clone(target)),
                geometry: None,
            },
        )
        .map_err(|error| format!("base compile: {error}"));
    }

    fn scene_pass(&mut self, source: &ImageSource<'_>) -> Result<CompiledPass, String> {
        let ignores_depth =
            source.is_fullscreen() || source.material.depthtest.as_deref() == Some("disabled");
        let compare = if ignores_depth {
            wgpu::CompareFunction::Always
        } else {
            wgpu::CompareFunction::LessEqual
        };
        let depth_stencil = self.res.scene_depth(compare);
        let format = self.res.scene_draw_format;
        return compile_material_pass(
            &mut self.res,
            MaterialPassSpec {
                label: &format!("base-{}", source.obj.name),
                material: &source.material_with_alpha_mode(),
                textures: source.textures.clone(),
                spritesheet_pages: source.sheet_pages(),
                format,
                blend: blend_state_from_we(source.blending()),
                depth_stencil,
                target: PassTarget::SceneOutput,
                geometry: None,
            },
        )
        .map_err(|error| format!("base compile: {error}"));
    }

    fn share_composite(
        &mut self,
        source: &ImageSource<'_>,
        built: &mut ImagePasses,
    ) -> Result<Option<TextureCopy>, String> {
        let sources = self.composite_sources;
        let Some(composite) = sources.get(&(source.key as usize)) else {
            return Ok(None);
        };
        let output = match built.effect_output.take() {
            Some(output) => output,
            None if source.is_compose => return Ok(None),
            None => {
                let [target, _] = self.ping_targets(source.rt_size);
                built.passes.push(self.base_pass(source, &target)?);
                target
            }
        };
        let (w, h) = output.texture_size;
        let shared = Arc::new(GpuTexture::render_target(
            self.res.gpu,
            w,
            h,
            OFFSCREEN_FORMAT,
            &composite.key,
        ));
        self.res
            .textures
            .insert(composite.key.clone(), Arc::clone(&shared));
        let size = source.size.map(|side| side.round().max(1.0) as i32);
        self.composite_outputs
            .insert(composite.id, (Arc::clone(&shared), (size[0], size[1])));
        return Ok(Some((output, shared)));
    }

    fn puppet_pass(
        &mut self,
        source: &ImageSource<'_>,
        puppet: &Puppet,
        effect_output: Option<&Arc<GpuTexture>>,
    ) -> Result<(MeshBuffers, CompiledPass), String> {
        let label = format!("puppet-{}", source.obj.name);
        let submesh = puppet
            .primary()
            .ok_or_else(|| "puppet has no mesh".to_string())?;
        let mut textures = source.textures.clone();
        let uv_scale = match effect_output {
            Some(output) => {
                textures[0] = Arc::clone(output);
                [1.0, 1.0]
            }
            None => textures[0].uv_scale,
        };
        let mut material = source.material_with_alpha_mode();
        material.cullmode = Some("nocull".to_string());
        if let Some(rig) = &puppet.rig {
            let combos = &mut material.combos;
            combos.insert("SKINNING".to_string(), Value::from(1));
            combos.insert("BONECOUNT".to_string(), Value::from(rig.bone_count()));
            if rig.has_bone_alpha() {
                combos.insert("SKINNING_ALPHA".to_string(), Value::from(1));
            }
        }
        let depth_stencil = self.res.scene_depth(wgpu::CompareFunction::LessEqual);
        let format = self.res.scene_draw_format;
        let pass = compile_material_pass(
            &mut self.res,
            MaterialPassSpec {
                label: &label,
                material: &material,
                textures,
                spritesheet_pages: &[],
                format,
                blend: blend_state_from_we(source.blending()),
                depth_stencil,
                target: PassTarget::SceneOutput,
                geometry: Some(PassGeometry::PuppetMesh),
            },
        )
        .map_err(|error| format!("puppet compile: {error}"))?;
        let mesh = MeshBuffers::upload(self.res.gpu, &label, submesh, uv_scale);
        return Ok((mesh, pass));
    }

    fn channelmap_passes(
        &mut self,
        source: &ImageSource<'_>,
        puppet: &Puppet,
        target: &Arc<GpuTexture>,
    ) -> Vec<PreparedPuppetChannelmap> {
        let [w, h] = source.size;
        let mut prepared = Vec::new();
        for (index, submesh) in puppet.extras().enumerate() {
            let material = self
                .res
                .assets
                .read_text(&submesh.material_path)
                .and_then(|text| MaterialDefinition::parse_str(&text).ok())
                .and_then(|material| material.passes.into_iter().next());
            let Some(mut material) = material else {
                continue;
            };
            material.cullmode = Some("nocull".to_string());
            let (mut textures, _) = self.res.material_textures(&mut material, false);
            if textures.is_empty() {
                textures.push(Arc::clone(&self.res.fallback_white));
            }
            if textures.len() < 2 {
                textures.push(Arc::clone(&source.textures[0]));
            }
            let uv_scale = textures[0].uv_scale;
            let label = format!("puppet-sub-{}-{index}", source.obj.name);
            let pass = compile_material_pass(
                &mut self.res,
                MaterialPassSpec {
                    label: &label,
                    material: &material,
                    textures,
                    spritesheet_pages: &[],
                    format: OFFSCREEN_FORMAT,
                    blend: blend_state_from_we(material.blending.as_deref()),
                    depth_stencil: None,
                    target: PassTarget::Offscreen(Arc::clone(target)),
                    geometry: Some(PassGeometry::PuppetMesh),
                },
            );
            match pass {
                Ok(pass) => prepared.push(PreparedPuppetChannelmap {
                    submesh: PreparedModelSubmesh {
                        mesh: MeshBuffers::upload(self.res.gpu, &label, submesh, uv_scale),
                        pass,
                    },
                    target_rt: Arc::clone(target),
                    ortho: Mat4::ortho_wgpu(0.0, w, 0.0, h, -1000.0, 1000.0),
                }),
                Err(error) => tracing::warn!(
                    layer = %source.obj.name,
                    submesh = index + 1,
                    material = %submesh.material_path,
                    %error,
                    "failed to compile secondary puppet submesh"
                ),
            }
        }
        return prepared;
    }

    fn register_video(&mut self, key: u32, passes: &[CompiledPass]) {
        let videos = &self.res.stats.video_textures;
        let used = passes
            .iter()
            .flat_map(|pass| &pass.textures)
            .find_map(|used| {
                videos
                    .iter()
                    .position(|(video, _)| Arc::ptr_eq(video, used))
            });
        let key = self.script_key(key);
        if let (Some(index), Some(engine)) = (used, self.res.script_engine.as_mut()) {
            let duration = self.res.stats.video_textures[index].1.duration();
            engine.set_layer_video(key, index, duration);
        }
    }
}
