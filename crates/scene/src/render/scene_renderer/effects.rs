use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::composite::COMPOSITE_KEY_PREFIX;
use super::pass::{
    CompiledPass, ConstantInputs, FALLBACK_SPRITE_FRAG_WE, FALLBACK_SPRITE_VERT_WE, PassGeometry,
    PassSpec, PassTarget, TextureCopy, alpha_output_mode_for_blending, animated_constants,
    blend_state_from_we, build_compiled_pass, scripted_constants, vert_uses_mvp_in_main,
};
use super::resources::SceneResources;
use super::textures::{OFFSCREEN_FORMAT, RenderTargetPool, apply_user_textures, resolve_rt_ref};
use super::values::{json_to_combo_i64, read_bool, read_vec3};
use crate::doc::{
    DynamicValue, EffectDefinition, MaterialDefinition, MaterialPass, SceneEffect, SceneObject,
    parse_vec2_str,
};
use crate::render::context::GpuContext;
use crate::render::error::{RenderError, Result};
use crate::render::texture::GpuTexture;
use crate::render::we_shader::{
    SamplerAnnotation, extract_sampler_annotations, translate_we_shader_pair,
};

const LOCAL_COMPOSE_CAPTURE_VERT_WE: &str = r"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec3 v_ScreenCoord;

void main() {
    v_ScreenCoord = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix).xyw;
    vec2 ndc = vec2(a_TexCoord.x * 2.0 - 1.0, (1.0 - a_TexCoord.y) * 2.0 - 1.0);
    gl_Position = vec4(ndc, 0.0, 1.0);
}
";

const LOCAL_COMPOSE_CAPTURE_FRAG_WE: &str = r"
uniform sampler2D g_Texture0;
varying vec3 v_ScreenCoord;

void main() {
    vec2 ndc = v_ScreenCoord.xy / v_ScreenCoord.z;
    vec2 uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    gl_FragColor = vec4(texSample2D(g_Texture0, uv).rgb, 1.0);
}
";

pub(super) struct EffectChain<'a> {
    pub(super) layer_name: &'a str,
    pub(super) layer_key: u32,
    pub(super) layer_effects: &'a [SceneEffect],
    pub(super) used_effects: &'a [&'a SceneEffect],
    pub(super) switch_effects: bool,
    pub(super) ping: [Arc<GpuTexture>; 2],
    pub(super) base_texture: Option<&'a Arc<GpuTexture>>,
    pub(super) scene_rt: Option<&'a Arc<GpuTexture>>,
    pub(super) rt_size: (u32, u32),
    pub(super) rt_max_dim: u32,
    pub(super) output: PassTarget,
    pub(super) output_format: wgpu::TextureFormat,
    pub(super) depth_stencil: Option<wgpu::DepthStencilState>,
    pub(super) blending: Option<&'a str>,
    pub(super) is_compose: bool,
    pub(super) copies_background: bool,
    pub(super) to_offscreen: bool,
}

pub(super) struct EffectPasses {
    pub(super) passes: Vec<CompiledPass>,
    pub(super) output: Arc<GpuTexture>,
    pub(super) used_direct_input: bool,
}

struct EffectStep<'a> {
    effect: &'a SceneEffect,
    definition: &'a EffectDefinition,
    is_last: bool,
    draws_base: bool,
    input: &'a Arc<GpuTexture>,
    output: &'a Arc<GpuTexture>,
    buffers: HashMap<String, Arc<GpuTexture>>,
}

impl EffectChain<'_> {
    fn output_blend(&self) -> wgpu::BlendState {
        if self.is_compose && self.copies_background {
            return wgpu::BlendState::REPLACE;
        }
        return blend_state_from_we(self.blending);
    }

    fn output_depth(&self) -> Option<wgpu::DepthStencilState> {
        if matches!(self.output, PassTarget::SceneOutput) {
            return self.depth_stencil.clone();
        }
        return None;
    }

    fn insert_alpha_mode(&self, combos: &mut BTreeMap<String, i64>) {
        let alpha_mode = alpha_output_mode_for_blending(self.blending);
        if !self.is_compose && alpha_mode != 0 {
            combos.insert("FRAME_ALPHA_OUTPUT_MODE".to_string(), alpha_mode);
        }
    }

    fn create_buffers(
        &self,
        gpu: &GpuContext,
        rt_pool: &mut RenderTargetPool,
        definition: &EffectDefinition,
    ) -> HashMap<String, Arc<GpuTexture>> {
        let keeps_frames = reads_before_writing(definition);
        let (w, h) = (self.rt_size.0 as f32, self.rt_size.1 as f32);
        let side = |value: f32| (value.round() as u32).clamp(1, self.rt_max_dim);
        let mut buffers = HashMap::new();
        for (index, fbo) in definition.fbos.iter().enumerate() {
            if fbo.name.is_empty() {
                continue;
            }
            let scale = match fbo.fit {
                Some(fit) if fit > 0 => {
                    (fit.min(self.rt_max_dim) as f32 / w.max(h).max(1.0)).min(1.0)
                }
                _ => 1.0 / fbo.scale.unwrap_or(1.0).max(0.25),
            };
            let (fw, fh) = (side(w * scale), side(h * scale));
            let buffer = if keeps_frames || fbo.unique == Some(true) {
                let label = format!("rt-persist-{}-{}", self.layer_name, fbo.name);
                Arc::new(GpuTexture::render_target(
                    gpu,
                    fw,
                    fh,
                    OFFSCREEN_FORMAT,
                    &label,
                ))
            } else {
                rt_pool.get_or_alloc(gpu, fw, fh, 2 + index)
            };
            buffers.insert(fbo.name.clone(), buffer);
        }
        return buffers;
    }
}

fn reads_before_writing(definition: &EffectDefinition) -> bool {
    let mut written: HashSet<&str> = HashSet::new();
    for pass in &definition.passes {
        let reads_old = pass.bind.iter().any(|bind| {
            return !bind.name.is_empty()
                && bind.name != "previous"
                && !written.contains(bind.name.as_str());
        });
        if reads_old {
            return true;
        }
        written.extend(pass.target.as_deref());
    }
    return false;
}

fn parse_effects<'a>(
    res: &mut SceneResources<'_>,
    chain: &EffectChain<'a>,
) -> Vec<(&'a SceneEffect, EffectDefinition)> {
    let mut parsed = Vec::new();
    for &effect in chain.used_effects {
        let definition = match res.assets.read_text(&effect.file) {
            None => Err("effect.json not found".to_string()),
            Some(text) => match EffectDefinition::parse_str(&text) {
                Ok(definition) if definition.passes.is_empty() => Err("0 passes".to_string()),
                Ok(definition) => Ok(definition),
                Err(error) => Err(format!("parse error: {error}")),
            },
        };
        match definition {
            Ok(definition) => parsed.push((effect, definition)),
            Err(reason) => res.stats.skip_effect(chain.layer_name, effect, &reason),
        }
    }
    return parsed;
}

pub(super) fn build_layer_effect_passes(
    res: &mut SceneResources<'_>,
    rt_pool: &mut RenderTargetPool,
    chain: &EffectChain<'_>,
) -> EffectPasses {
    let parsed = parse_effects(res, chain);
    let [ping_a, ping_b] = &chain.ping;
    if parsed.is_empty() {
        return EffectPasses {
            passes: Vec::new(),
            output: Arc::clone(ping_a),
            used_direct_input: false,
        };
    }

    let has_switches = parsed
        .iter()
        .any(|(effect, _)| can_switch(effect, chain.switch_effects));
    let copied_base = chain
        .base_texture
        .filter(|_| has_switches)
        .and_then(|base| copy_pass(res, chain.layer_name, base, ping_a));
    let starts_with_copy = copied_base.is_some();
    let mut passes: Vec<CompiledPass> = copied_base.into_iter().collect();
    let direct_input = match chain.base_texture {
        Some(base) => (!starts_with_copy).then_some(base),
        None => chain.scene_rt.filter(|_| {
            return chain.is_compose
                && chain.copies_background
                && parsed.len() >= 2
                && !has_switches;
        }),
    };
    let mut input = Arc::clone(direct_input.unwrap_or(ping_a));
    let mut output = Arc::clone(if direct_input.is_some() {
        ping_a
    } else {
        ping_b
    });
    let mut reads_direct_input = direct_input.is_some();

    for (index, (effect, definition)) in parsed.iter().enumerate() {
        let step = EffectStep {
            effect,
            definition,
            is_last: index + 1 == parsed.len() && !has_switches,
            draws_base: index == 0 && direct_input.is_some() && !chain.is_compose,
            input: &input,
            output: &output,
            buffers: chain.create_buffers(res.gpu, rt_pool, definition),
        };
        let mut compiled = match compile_effect(res, rt_pool, chain, &step) {
            Ok(compiled) => compiled,
            Err(reason) => {
                res.stats.skip_effect(chain.layer_name, effect, &reason);
                continue;
            }
        };
        if compiled.is_empty() {
            continue;
        }
        res.stats.effects_loaded += 1;
        res.stats.effect_passes_compiled += compiled.len();
        res.stats.we_shaders_compiled += compiled.len();
        let wrote_output = compiled.iter().any(|pass| {
            return matches!(&pass.target, PassTarget::Offscreen(rt) if Arc::ptr_eq(rt, &output));
        });
        if can_switch(effect, chain.switch_effects) {
            let shown = is_effect_visible(effect, res.user_props);
            for pass in &compiled {
                pass.hidden.set(!shown);
            }
            if wrote_output {
                compiled[0].hidden_copy = Some((Arc::clone(&input), Arc::clone(&output)));
            }
        }
        passes.append(&mut compiled);
        if wrote_output {
            std::mem::swap(&mut input, &mut output);
            if std::mem::take(&mut reads_direct_input) {
                output = Arc::clone(ping_b);
            }
        }
    }

    let ends_offscreen = passes
        .last()
        .is_some_and(|last| matches!(last.target, PassTarget::Offscreen(_)));
    if ends_offscreen && !chain.to_offscreen {
        match final_pass(res, chain, &input) {
            Ok(pass) => passes.push(pass),
            Err(error) => tracing::warn!("{}: {error}", chain.layer_name),
        }
    }
    return EffectPasses {
        passes,
        output: input,
        used_direct_input: direct_input.is_some() || starts_with_copy,
    };
}

fn final_pass(
    res: &SceneResources<'_>,
    chain: &EffectChain<'_>,
    input: &Arc<GpuTexture>,
) -> Result<CompiledPass> {
    let mut combos = BTreeMap::new();
    chain.insert_alpha_mode(&mut combos);
    let shaders = translate_we_shader_pair(
        FALLBACK_SPRITE_VERT_WE,
        FALLBACK_SPRITE_FRAG_WE,
        &combos,
        |_| None,
    )
    .map_err(|error| RenderError::ShaderCompile(error.to_string()))?;
    let geometry = if chain.is_compose {
        PassGeometry::NdcQuad
    } else {
        PassGeometry::LayerQuad
    };
    let label = format!("eff-final-{}", chain.layer_name);
    return build_compiled_pass(
        res.gpu.device(),
        &res.fallback_white,
        shaders,
        PassSpec {
            format: chain.output_format,
            blend: chain.output_blend(),
            depth_stencil: chain.output_depth(),
            ..PassSpec::plain(&label, input, geometry, chain.output.clone())
        },
    );
}

fn compile_effect(
    res: &mut SceneResources<'_>,
    rt_pool: &mut RenderTargetPool,
    chain: &EffectChain<'_>,
    step: &EffectStep<'_>,
) -> std::result::Result<Vec<CompiledPass>, String> {
    let mut passes = Vec::new();
    let mut pending_copy = None;
    for (index, pass) in step.definition.passes.iter().enumerate() {
        let is_copy = pass
            .command
            .as_deref()
            .is_some_and(|command| command.eq_ignore_ascii_case("copy"));
        if is_copy {
            let source = pass.source.as_deref();
            let target = pass.target.as_deref();
            pending_copy = source
                .and_then(|name| resolve_rt_ref(name, step.input, chain.scene_rt, &step.buffers))
                .zip(target.and_then(|name| {
                    return resolve_rt_ref(name, step.output, chain.scene_rt, &step.buffers);
                }))
                .or(pending_copy);
            continue;
        }
        let Some(material) = pass.material.as_deref() else {
            continue;
        };
        let material = read_effect_material(res, step.effect, material)?;
        let compiled = compile_effect_pass(
            res,
            rt_pool,
            chain,
            step,
            index,
            &material,
            pending_copy.take(),
        )?;
        passes.push(compiled);
    }
    return Ok(passes);
}

fn read_effect_material(
    res: &SceneResources<'_>,
    effect: &SceneEffect,
    path: &str,
) -> std::result::Result<MaterialPass, String> {
    let text = res
        .assets
        .read_effect_material_text(&effect.file, path)
        .ok_or_else(|| format!("missing material `{path}`"))?;
    return MaterialDefinition::parse_str(&text)
        .map_err(|_| format!("invalid material JSON `{path}`"))?
        .passes
        .into_iter()
        .next()
        .ok_or_else(|| format!("material `{path}` has no passes"));
}

fn compile_effect_pass(
    res: &mut SceneResources<'_>,
    rt_pool: &mut RenderTargetPool,
    chain: &EffectChain<'_>,
    step: &EffectStep<'_>,
    index: usize,
    material: &MaterialPass,
    pending_copy: Option<TextureCopy>,
) -> std::result::Result<CompiledPass, String> {
    let pass = &step.definition.passes[index];
    let scene_pass = step.effect.passes.get(index);
    let shader_name = material
        .shader
        .as_deref()
        .ok_or_else(|| "material has no shader".to_string())?;
    let (vert_src, frag_src) = res
        .assets
        .read_shader_pair(shader_name)
        .ok_or_else(|| format!("missing shader `{shader_name}`"))?;

    let mut combos: BTreeMap<String, i64> = material
        .combos
        .iter()
        .chain(&pass.combos)
        .chain(scene_pass.iter().flat_map(|scene_pass| &scene_pass.combos))
        .map(|(key, value)| (key.clone(), json_to_combo_i64(value, res.user_props)))
        .collect();
    let samplers = extract_sampler_annotations(&vert_src, &frag_src);
    let mut textures =
        resolve_effect_textures(res, chain, step, index, material, &samplers, &mut combos);
    if chain.scene_rt.is_none() {
        combos.insert("COPYBG".to_string(), 0);
    }

    let constant_inputs = ConstantInputs {
        usershadervalues: material.usershadervalues.clone(),
        constantshadervalues: material
            .constantshadervalues
            .iter()
            .chain(&pass.constantshadervalues)
            .chain(
                scene_pass
                    .iter()
                    .flat_map(|scene_pass| &scene_pass.constantshadervalues),
            )
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    };
    let constants = constant_inputs.resolve(res.user_props);
    let script_label = format!("{}.{shader_name}", chain.layer_name);
    let scripted_constants = scripted_constants(
        res,
        &script_label,
        chain.layer_key,
        &constant_inputs,
        &constants,
    );

    let draws_output =
        step.is_last && index + 1 == step.definition.passes.len() && !chain.to_offscreen;
    if pass.target.is_none() && draws_output {
        chain.insert_alpha_mode(&mut combos);
    }
    let shaders = translate_we_shader_pair(&vert_src, &frag_src, &combos, |include| {
        return res.assets.read_shader_include(include);
    })
    .map_err(|error| format!("shader `{shader_name}`: {error}"))?;
    if !shaders.0.provides_varyings_of(&shaders.1) {
        return Err(format!("unmatched FS varyings in `{shader_name}`"));
    }

    let offscreen = (OFFSCREEN_FORMAT, wgpu::BlendState::REPLACE, None);
    let (target, (format, blend, depth_stencil)) = match pass.target.as_deref() {
        Some(name) => {
            let buffer = resolve_rt_ref(name, step.output, chain.scene_rt, &step.buffers)
                .ok_or_else(|| format!("unknown FBO target `{name}`"))?;
            (PassTarget::Offscreen(buffer), offscreen)
        }
        None if draws_output => (
            chain.output.clone(),
            (
                chain.output_format,
                chain.output_blend(),
                chain.output_depth(),
            ),
        ),
        None => (PassTarget::Offscreen(Arc::clone(step.output)), offscreen),
    };
    let geometry = if pass.target.is_some() || !vert_uses_mvp_in_main(&vert_src) {
        PassGeometry::NdcQuad
    } else if index == 0 && step.draws_base {
        PassGeometry::LayerQuad
    } else {
        PassGeometry::LayerQuadUnpadded
    };
    let drawn_into = match &target {
        PassTarget::SceneOutput => chain.scene_rt,
        PassTarget::Offscreen(rt) => Some(rt),
        PassTarget::FinalSwapchain => None,
    };
    let snapshot =
        drawn_into.and_then(|rt| replace_with_snapshot(res.gpu, rt_pool, &mut textures, rt));

    let mut pass = build_compiled_pass(
        res.gpu.device(),
        &res.fallback_white,
        shaders,
        PassSpec {
            label: &format!("eff-{}-{shader_name}", chain.layer_name),
            textures,
            spritesheet_pages: &[],
            scripted_constants,
            animated_constants: animated_constants(&constant_inputs, &constants),
            constants,
            format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
            depth_stencil,
            cullmode: Some("nocull"),
            geometry,
            target,
            pre_copies: pending_copy.into_iter().chain(snapshot).collect(),
        },
    )
    .map_err(|error| format!("wgpu pipeline `{shader_name}`: {error}"))?;
    pass.effect = chain
        .layer_effects
        .iter()
        .position(|effect| std::ptr::eq(effect, step.effect))
        .map(|effect| (effect, index));
    pass.constant_inputs = Some(constant_inputs);
    return Ok(pass);
}

fn replace_with_snapshot(
    gpu: &GpuContext,
    rt_pool: &mut RenderTargetPool,
    textures: &mut [Arc<GpuTexture>],
    target: &Arc<GpuTexture>,
) -> Option<TextureCopy> {
    if !textures.iter().any(|t| Arc::ptr_eq(t, target)) {
        return None;
    }
    let (w, h) = target.texture_size;
    let snapshot = (0..32)
        .map(|slot| rt_pool.get_or_alloc(gpu, w, h, slot))
        .find(|candidate| {
            return !Arc::ptr_eq(candidate, target)
                && !textures.iter().any(|t| Arc::ptr_eq(t, candidate));
        })?;
    for texture in textures {
        if Arc::ptr_eq(texture, target) {
            *texture = Arc::clone(&snapshot);
        }
    }
    return Some((Arc::clone(target), snapshot));
}

fn resolve_effect_textures(
    res: &mut SceneResources<'_>,
    chain: &EffectChain<'_>,
    step: &EffectStep<'_>,
    index: usize,
    material: &MaterialPass,
    samplers: &[SamplerAnnotation],
    combos: &mut BTreeMap<String, i64>,
) -> Vec<Arc<GpuTexture>> {
    let pass = &step.definition.passes[index];
    let scene_pass = step.effect.passes.get(index);
    let find_buffer = |name: &str| resolve_rt_ref(name, step.input, chain.scene_rt, &step.buffers);

    let mut names: Vec<Option<String>> = Vec::new();
    for list in [Some(&material.textures), Some(&pass.textures)]
        .into_iter()
        .chain([scene_pass.map(|scene_pass| &scene_pass.textures)])
        .flatten()
    {
        names.resize(names.len().max(list.len()), None);
        for (slot, name) in list.iter().enumerate() {
            if name.is_some() {
                names[slot].clone_from(name);
            }
        }
    }
    for user in [Some(&material.usertextures), Some(&pass.usertextures)]
        .into_iter()
        .chain([scene_pass.map(|scene_pass| &scene_pass.usertextures)])
        .flatten()
    {
        apply_user_textures(&mut names, user, res.assets, res.user_props);
    }

    let slots = samplers
        .iter()
        .map(|sampler| sampler.slot + 1)
        .chain(pass.bind.iter().map(|bind| bind.index + 1))
        .max()
        .unwrap_or(1)
        .max(names.len());
    let mut textures: Vec<Option<Arc<GpuTexture>>> = vec![None; slots];
    for (slot, name) in names.iter().enumerate() {
        let Some(name) = name else {
            continue;
        };
        textures[slot] = find_buffer(name)
            .or_else(|| res.try_texture(name))
            .or_else(|| {
                return name
                    .starts_with(COMPOSITE_KEY_PREFIX)
                    .then(|| Arc::clone(step.input));
            });
    }
    for bind in &pass.bind {
        if let Some(buffer) = find_buffer(&bind.name) {
            textures[bind.index] = Some(buffer);
        }
    }
    textures[0].get_or_insert_with(|| Arc::clone(step.input));

    for sampler in samplers {
        let slot = &mut textures[sampler.slot];
        let mut is_bound = slot.is_some();
        if slot.is_none()
            && let Some(name) = sampler.default_texture.as_deref()
        {
            *slot = find_buffer(name);
            is_bound = slot.is_some();
            if slot.is_none() {
                *slot = res.try_texture(name);
            }
        }
        if let Some(combo) = &sampler.combo_name {
            combos.entry(combo.clone()).or_insert(i64::from(is_bound));
        }
    }
    return textures
        .into_iter()
        .map(|texture| texture.unwrap_or_else(|| Arc::clone(&res.fallback_white)))
        .collect();
}

pub(super) fn is_effect_visible(
    effect: &SceneEffect,
    user_props: &BTreeMap<String, Value>,
) -> bool {
    return read_bool(effect.visible.as_ref(), user_props, true);
}

pub(super) fn can_switch(effect: &SceneEffect, switch_effects: bool) -> bool {
    return switch_effects
        || effect
            .visible
            .as_ref()
            .is_some_and(DynamicValue::has_script);
}

pub(super) fn used_effects<'a>(
    obj: &'a SceneObject,
    user_props: &BTreeMap<String, Value>,
    switch_effects: bool,
) -> Vec<&'a SceneEffect> {
    return obj
        .effects
        .iter()
        .filter(|effect| {
            return !effect.file.is_empty()
                && (can_switch(effect, switch_effects) || is_effect_visible(effect, user_props));
        })
        .collect();
}

fn copy_pass(
    res: &SceneResources<'_>,
    layer_name: &str,
    source: &Arc<GpuTexture>,
    target: &Arc<GpuTexture>,
) -> Option<CompiledPass> {
    let shaders = translate_we_shader_pair(
        FALLBACK_SPRITE_VERT_WE,
        FALLBACK_SPRITE_FRAG_WE,
        &BTreeMap::new(),
        |_| None,
    )
    .ok()?;
    let label = format!("eff-base-{layer_name}");
    let target = PassTarget::Offscreen(Arc::clone(target));
    return build_compiled_pass(
        res.gpu.device(),
        &res.fallback_white,
        shaders,
        PassSpec::plain(&label, source, PassGeometry::LayerQuad, target),
    )
    .ok();
}

pub(super) fn compose_capture_pass(
    res: &SceneResources<'_>,
    layer_name: &str,
    scene_rt: &Arc<GpuTexture>,
    target: &Arc<GpuTexture>,
) -> Option<CompiledPass> {
    let shaders = translate_we_shader_pair(
        LOCAL_COMPOSE_CAPTURE_VERT_WE,
        LOCAL_COMPOSE_CAPTURE_FRAG_WE,
        &BTreeMap::new(),
        |_| None,
    )
    .ok()?;
    let label = format!("compose-cap-{layer_name}");
    let target = PassTarget::Offscreen(Arc::clone(target));
    return build_compiled_pass(
        res.gpu.device(),
        &res.fallback_white,
        shaders,
        PassSpec::plain(&label, scene_rt, PassGeometry::LocalComposeCapture, target),
    )
    .ok();
}

pub(super) fn is_compose_object(obj: &SceneObject) -> bool {
    return obj.image.as_deref().is_some_and(|p| {
        let low = p.to_ascii_lowercase();
        return low.contains("composelayer")
            || low.contains("fullscreenlayer")
            || low.contains("projectlayer");
    });
}

pub(super) fn is_fullscreen_compose_object(obj: &SceneObject, ortho_w: u32, ortho_h: u32) -> bool {
    if !is_compose_object(obj) {
        return false;
    }
    if obj.fullscreen == Some(true) {
        return true;
    }
    let low = obj.image.as_deref().unwrap_or("").to_ascii_lowercase();
    if low.contains("fullscreenlayer") || low.contains("projectlayer") {
        return true;
    }
    if let Some([w, h]) = obj.size.as_deref().and_then(parse_vec2_str) {
        let empty_props = BTreeMap::new();
        let [sx, sy, _] = read_vec3(obj.scale.as_ref(), &empty_props, [1.0; 3]);
        let eff_w = w * sx.abs();
        let eff_h = h * sy.abs();
        return eff_w >= ortho_w as f32 * 0.9 && eff_h >= ortho_h as f32 * 0.9;
    }
    return true;
}

pub(super) fn is_passthrough_compose(obj: &SceneObject) -> bool {
    return obj.copybackground != Some(false)
        && obj
            .config
            .as_ref()
            .and_then(|config| config.get("passthrough"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
}
