use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::mem::size_of;
use std::sync::Arc;

use serde_json::Value;

use super::frame::FrameContext;
use super::mesh::SceneVertex;
use super::resources::SceneResources;
use super::structural::{add_json_user_refs, add_scripted_constant_refs};
use super::textures::{DEPTH_FORMAT, MAX_RT_DIM, OFFSCREEN_FORMAT};
use super::uniforms::{DrawUniforms, UniformEvalContext, pack_uniform_buffer_into};
use super::values::{json_to_combo_i64, json_value_to_vec4, resolve_maybe_dynamic};
use crate::doc::MaterialPass;
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::error::{RenderError, Result};
use crate::render::texture::GpuTexture;
use crate::render::timeline::{TimelineMode, TimelineTrack};
use crate::render::we_shader::{
    ReflectedSampler, ReflectedUniform, TranslatedShader, translate_we_shader_pair,
};
use crate::script::{SceneScriptEngine, ScriptHandle, ScriptValue};

pub(super) const FALLBACK_SPRITE_VERT_WE: &str = r"
uniform mat4 g_ModelViewProjectionMatrix;
#if SKINNING
uniform mat4x3 g_Bones[BONECOUNT];
#endif
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
#if SKINNING
attribute uvec4 a_BlendIndices;
attribute vec4 a_BlendWeights;
#endif
varying vec2 v_TexCoord;

void main() {
    vec3 localPos = a_Position;
#if SKINNING
    localPos = mul(vec4(localPos, 1.0),
        g_Bones[a_BlendIndices.x] * a_BlendWeights.x +
        g_Bones[a_BlendIndices.y] * a_BlendWeights.y +
        g_Bones[a_BlendIndices.z] * a_BlendWeights.z +
        g_Bones[a_BlendIndices.w] * a_BlendWeights.w);
#endif
    gl_Position = mul(vec4(localPos, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
";

pub(super) const FALLBACK_SPRITE_FRAG_WE: &str = r"
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
varying vec2 v_TexCoord;

void main() {
    gl_FragColor = texSample2D(g_Texture0, v_TexCoord) * g_Color4;
}
";

pub(super) type TextureCopy = (Arc<GpuTexture>, Arc<GpuTexture>);

#[derive(Clone)]
pub(super) enum PassTarget {
    Offscreen(Arc<GpuTexture>),
    SceneOutput,
    FinalSwapchain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PassGeometry {
    PuppetMesh,
    LayerQuad,
    LayerQuadUnpadded,
    LocalComposeCapture,
    NdcQuad,
}

struct PassStage {
    uniforms: Vec<ReflectedUniform>,
    buffer_size: u32,
    samplers: Vec<ReflectedSampler>,
    layout: wgpu::BindGroupLayout,
}

impl PassStage {
    fn new(shader: TranslatedShader, layout: wgpu::BindGroupLayout) -> Self {
        return Self {
            uniforms: shader.uniforms,
            buffer_size: shader.uniform_buffer_size,
            samplers: shader.samplers,
            layout,
        };
    }

    fn create_ubo(&self, device: &wgpu::Device) -> Option<wgpu::Buffer> {
        if self.uniforms.is_empty() {
            return None;
        }
        return Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("we-stage-ubo"),
            size: u64::from(self.buffer_size.max(16)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
}

pub(super) struct AnimatedConstant {
    pub(super) key: String,
    pub(super) track: TimelineTrack,
    pub(super) base: [f32; 4],
}

thread_local! {
    static PIPELINE_CACHE: RefCell<HashMap<u64, wgpu::RenderPipeline>> = RefCell::new(HashMap::new());
    static STAGE_LAYOUT_CACHE: RefCell<HashMap<u64, wgpu::BindGroupLayout>> = RefCell::new(HashMap::new());
}

pub(super) fn clear_pipeline_cache() {
    PIPELINE_CACHE.with(|cache| cache.borrow_mut().clear());
    STAGE_LAYOUT_CACHE.with(|cache| cache.borrow_mut().clear());
}

pub(super) struct ScriptedConstant {
    pub(super) key: String,
    pub(super) handle: ScriptHandle,
    pub(super) current: RefCell<ScriptValue>,
}

impl ScriptedConstant {
    pub(super) fn update(&self, engine: &mut SceneScriptEngine) -> [f32; 4] {
        let value = engine.update_numbers(self.handle, &self.current.borrow());
        let numbers = match value {
            ScriptValue::Vec3([x, y, z]) => [x, y, z, 1.0],
            ScriptValue::Float(v) => [v; 4],
            ScriptValue::Bool(_) | ScriptValue::String(_) => [1.0; 4],
        };
        self.current.replace(value);
        return numbers;
    }
}

pub(super) fn scripted_constant_base(value: Option<&Value>) -> ScriptValue {
    return match value {
        Some(Value::Number(n)) => ScriptValue::Float(n.as_f64().unwrap_or(1.0) as f32),
        Some(Value::Bool(b)) => ScriptValue::Float(if *b { 1.0 } else { 0.0 }),
        Some(Value::String(s)) => {
            let numbers: Vec<f32> = s
                .split_whitespace()
                .filter_map(|part| part.parse().ok())
                .collect();
            match numbers[..] {
                [x, y] => ScriptValue::Vec3([x, y, 0.0]),
                [x, y, z, ..] => ScriptValue::Vec3([x, y, z]),
                [v] => ScriptValue::Float(v),
                [] => ScriptValue::Float(1.0),
            }
        }
        _ => ScriptValue::Float(1.0),
    };
}

pub(super) struct CompiledPass {
    pub(super) pipeline: wgpu::RenderPipeline,
    vs: PassStage,
    fs: PassStage,
    pub(super) bindings: PassBindings,
    pages: Vec<Arc<GpuTexture>>,
    pub(super) textures: Vec<Arc<GpuTexture>>,
    pub(super) constants: BTreeMap<String, Value>,
    pub(super) scripted_constants: Vec<ScriptedConstant>,
    pub(super) animated_constants: Vec<AnimatedConstant>,
    pub(super) effect: Option<(usize, usize)>,
    pub(super) constant_inputs: Option<ConstantInputs>,
    pub(super) hidden: Cell<bool>,
    pub(super) hidden_copy: Option<TextureCopy>,
    pub(super) overrides: RefCell<ConstantOverrides>,
    pub(super) geometry: PassGeometry,
    pub(super) target: PassTarget,
    pub(super) pre_copies: Vec<TextureCopy>,
    media_slots: Vec<(usize, u8)>,
}

pub(super) type ConstantOverrides = Vec<(String, [f32; 4])>;

#[derive(Clone, Default)]
pub(super) struct ConstantInputs {
    pub(super) usershadervalues: BTreeMap<String, String>,
    pub(super) constantshadervalues: BTreeMap<String, Value>,
}

impl ConstantInputs {
    pub(super) fn from_material(material: &MaterialPass) -> Self {
        return Self {
            usershadervalues: material.usershadervalues.clone(),
            constantshadervalues: material.constantshadervalues.clone(),
        };
    }

    pub(super) fn resolve(&self, user_props: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
        let mut constants = BTreeMap::new();
        apply_user_shader_values(&self.usershadervalues, user_props, &mut constants);
        for (key, value) in &self.constantshadervalues {
            constants.insert(key.clone(), resolve_maybe_dynamic(value, user_props));
        }
        return constants;
    }
}

pub(super) fn set_override(overrides: &mut ConstantOverrides, name: &str, value: [f32; 4]) {
    match overrides.iter_mut().find(|(key, _)| key == name) {
        Some((_, current)) => *current = value,
        None => overrides.push((name.to_string(), value)),
    }
}

struct StageBindings {
    ubo: Option<wgpu::Buffer>,
    uploaded: RefCell<Vec<u8>>,
    groups: Vec<wgpu::BindGroup>,
}

impl StageBindings {
    fn new(
        device: &wgpu::Device,
        stage: &PassStage,
        texture_sets: &[Vec<Arc<GpuTexture>>],
        fallback_white: &GpuTexture,
    ) -> Self {
        let mut bindings = Self {
            ubo: stage.create_ubo(device),
            uploaded: RefCell::new(Vec::new()),
            groups: Vec::new(),
        };
        bindings.rebind(device, stage, texture_sets, fallback_white);
        return bindings;
    }

    fn rebind(
        &mut self,
        device: &wgpu::Device,
        stage: &PassStage,
        texture_sets: &[Vec<Arc<GpuTexture>>],
        fallback_white: &GpuTexture,
    ) {
        self.groups = texture_sets
            .iter()
            .map(|textures| {
                return create_stage_bind_group(
                    device,
                    stage,
                    self.ubo.as_ref(),
                    textures,
                    fallback_white,
                );
            })
            .collect();
    }

    fn upload(&self, queue: &wgpu::Queue, packed: &[u8]) {
        let Some(ubo) = &self.ubo else {
            return;
        };
        let mut uploaded = self.uploaded.borrow_mut();
        if uploaded.as_slice() != packed {
            uploaded.clear();
            uploaded.extend_from_slice(packed);
            queue.write_buffer(ubo, 0, packed);
        }
    }
}

pub(super) struct PassBindings {
    vs: StageBindings,
    fs: StageBindings,
}

impl PassBindings {
    pub(super) fn new(
        device: &wgpu::Device,
        pass: &CompiledPass,
        fallback_white: &GpuTexture,
    ) -> Self {
        let sets = texture_sets(&pass.textures, &pass.pages);
        return Self {
            vs: StageBindings::new(device, &pass.vs, &sets[..1], fallback_white),
            fs: StageBindings::new(device, &pass.fs, &sets, fallback_white),
        };
    }

    pub(super) fn bind(&self, rpass: &mut wgpu::RenderPass<'_>, page: usize) {
        let fs_group = self.fs.groups.get(page).unwrap_or(&self.fs.groups[0]);
        rpass.set_bind_group(0, &self.vs.groups[0], &[]);
        rpass.set_bind_group(1, fs_group, &[]);
    }

    pub(super) fn upload(
        &self,
        pass: &CompiledPass,
        frame: &FrameContext<'_>,
        draw: &DrawUniforms<'_>,
        live_constants: &[(&str, [f32; 4])],
    ) {
        let ctx = UniformEvalContext {
            frame,
            draw,
            textures: &pass.textures,
            constants: &pass.constants,
            live_constants,
        };
        let mut packed = frame.uniform_scratch.borrow_mut();
        for (bindings, stage) in [(&self.vs, &pass.vs), (&self.fs, &pass.fs)] {
            if bindings.ubo.is_some() {
                pack_uniform_buffer_into(&stage.uniforms, stage.buffer_size, &ctx, &mut packed);
                bindings.upload(frame.gpu.queue(), &packed);
            }
        }
    }
}

fn texture_sets(
    textures: &[Arc<GpuTexture>],
    pages: &[Arc<GpuTexture>],
) -> Vec<Vec<Arc<GpuTexture>>> {
    if pages.len() <= 1 {
        return vec![textures.to_vec()];
    }
    return pages
        .iter()
        .map(|page| {
            let mut textures = textures.to_vec();
            match textures.first_mut() {
                Some(first) => *first = Arc::clone(page),
                None => textures.push(Arc::clone(page)),
            }
            return textures;
        })
        .collect();
}

pub(super) fn add_resized(
    gpu: &GpuContext,
    swaps: &mut Vec<TextureCopy>,
    target: &Arc<GpuTexture>,
    from: [f32; 2],
    to: [f32; 2],
) {
    if swaps.iter().any(|(old, _)| Arc::ptr_eq(old, target)) {
        return;
    }
    let scaled = |side: u32, axis: usize| {
        return ((side as f32 * to[axis] / from[axis]).round() as u32).clamp(1, MAX_RT_DIM);
    };
    let new = GpuTexture::render_target(
        gpu,
        scaled(target.texture_size.0, 0),
        scaled(target.texture_size.1, 1),
        target.format,
        "text-rt",
    );
    swaps.push((Arc::clone(target), Arc::new(new)));
}

impl CompiledPass {
    pub(super) fn uses_uniform(&self, matches: impl Fn(&str) -> bool) -> bool {
        return self
            .vs
            .uniforms
            .iter()
            .chain(&self.fs.uniforms)
            .any(|uniform| matches(&uniform.name));
    }

    pub(super) fn uses_audio(&self) -> bool {
        return self.uses_uniform(|name| name.starts_with("g_AudioSpectrum"));
    }

    pub(super) fn live_constants<'a>(
        &'a self,
        overrides: &'a ConstantOverrides,
        frame: &FrameContext<'_>,
        engine: Option<&RefCell<SceneScriptEngine>>,
    ) -> Vec<(&'a str, [f32; 4])> {
        let mut constants = Vec::new();
        if !self.scripted_constants.is_empty()
            && let Some(engine) = engine
        {
            let mut engine = engine.borrow_mut();
            for constant in &self.scripted_constants {
                constants.push((constant.key.as_str(), constant.update(&mut engine)));
            }
        }
        constants.extend(overrides.iter().map(|(key, value)| (key.as_str(), *value)));
        for constant in &self.animated_constants {
            let value = constant.track.eval_vec4(frame.time_sec, constant.base);
            constants.push((constant.key.as_str(), value));
        }
        return constants;
    }

    pub(super) fn upload_uniforms(
        &self,
        frame: &FrameContext<'_>,
        draw: &DrawUniforms<'_>,
        engine: Option<&RefCell<SceneScriptEngine>>,
    ) {
        let overrides = self.overrides.borrow();
        let constants = self.live_constants(&overrides, frame, engine);
        self.bindings.upload(self, frame, draw, &constants);
    }

    fn rebind(&mut self, device: &wgpu::Device, fallback_white: &GpuTexture) {
        let sets = texture_sets(&self.textures, &self.pages);
        self.bindings
            .vs
            .rebind(device, &self.vs, &sets[..1], fallback_white);
        self.bindings
            .fs
            .rebind(device, &self.fs, &sets, fallback_white);
    }

    pub(super) fn swap_textures(
        &mut self,
        device: &wgpu::Device,
        swaps: &[(Arc<GpuTexture>, Arc<GpuTexture>)],
        fallback_white: &Arc<GpuTexture>,
    ) {
        let swap = |texture: &mut Arc<GpuTexture>| {
            if let Some((_, new)) = swaps.iter().find(|(old, _)| Arc::ptr_eq(old, texture)) {
                *texture = Arc::clone(new);
            }
        };
        self.textures.iter_mut().for_each(swap);
        if let PassTarget::Offscreen(target) = &mut self.target {
            swap(target);
        }
        for (from, to) in self.pre_copies.iter_mut().chain(&mut self.hidden_copy) {
            swap(from);
            swap(to);
        }
        self.rebind(device, fallback_white);
    }

    pub(super) fn refresh_media_textures(
        &mut self,
        device: &wgpu::Device,
        current: Option<&Arc<GpuTexture>>,
        previous: Option<&Arc<GpuTexture>>,
        fallback_white: &Arc<GpuTexture>,
    ) {
        if self.media_slots.is_empty() {
            return;
        }
        let mut changed = false;
        for (slot, kind) in &self.media_slots {
            let desired = match kind {
                1 => current,
                2 => previous,
                _ => None,
            }
            .unwrap_or(fallback_white);
            if *slot < self.textures.len() && !Arc::ptr_eq(&self.textures[*slot], desired) {
                self.textures[*slot] = Arc::clone(desired);
                changed = true;
            }
        }
        if !changed {
            return;
        }
        self.rebind(device, fallback_white);
    }
}

pub(super) fn constant_inputs_changed(
    inputs: &ConstantInputs,
    changed: &BTreeMap<String, Value>,
) -> bool {
    if inputs
        .usershadervalues
        .keys()
        .any(|key| changed.contains_key(key))
        || inputs
            .usershadervalues
            .values()
            .any(|value| changed.contains_key(value))
    {
        return true;
    }
    for raw in inputs.constantshadervalues.values() {
        let mut refs = HashSet::new();
        if raw.get("script").is_some() {
            add_scripted_constant_refs(raw, &mut refs);
        } else {
            add_json_user_refs(raw, &mut refs);
        }
        if refs.iter().any(|key| changed.contains_key(key)) {
            return true;
        }
    }
    return false;
}

fn extract_animated_constant(
    key: &str,
    raw_v: &Value,
    resolved: &Value,
) -> Option<AnimatedConstant> {
    let anim = raw_v.get("animation")?;
    let track = TimelineTrack::from_animation_json(anim)?;
    if track.mode() == TimelineMode::Single
        && raw_v
            .get("script")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("getAnimation"))
    {
        return None;
    }
    let base = json_value_to_vec4(resolved);
    return Some(AnimatedConstant {
        key: key.to_string(),
        track,
        base,
    });
}

pub(super) fn make_depth_stencil(
    enabled: bool,
    write: bool,
    compare: wgpu::CompareFunction,
) -> Option<wgpu::DepthStencilState> {
    if !enabled {
        return None;
    }
    return Some(wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    });
}

pub(super) struct MaterialPassSpec<'a> {
    pub(super) label: &'a str,
    pub(super) material: &'a MaterialPass,
    pub(super) textures: Vec<Arc<GpuTexture>>,
    pub(super) spritesheet_pages: &'a [Arc<GpuTexture>],
    pub(super) format: wgpu::TextureFormat,
    pub(super) blend: wgpu::BlendState,
    pub(super) depth_stencil: Option<wgpu::DepthStencilState>,
    pub(super) target: PassTarget,
    pub(super) geometry: Option<PassGeometry>,
}

pub(super) fn compile_material_pass(
    res: &mut SceneResources<'_>,
    spec: MaterialPassSpec<'_>,
) -> Result<CompiledPass> {
    let material = spec.material;
    let (vs, fs, used_we_shader, uses_mvp) = compile_pass_shader_pair(
        material,
        res.assets,
        &spec.textures,
        matches!(spec.target, PassTarget::Offscreen(_)),
        res.user_props,
    )?;
    res.stats.count_shader(used_we_shader);
    let constant_inputs = ConstantInputs::from_material(material);
    let constants = constant_inputs.resolve(res.user_props);
    let mut pass = build_compiled_pass(
        res.gpu.device(),
        &res.fallback_white,
        (vs, fs),
        PassSpec {
            label: spec.label,
            textures: spec.textures,
            spritesheet_pages: spec.spritesheet_pages,
            scripted_constants: Vec::new(),
            animated_constants: animated_constants(&constant_inputs, &constants),
            constants,
            format: spec.format,
            blend: spec.blend,
            write_mask: material_write_mask(material),
            depth_stencil: spec.depth_stencil,
            cullmode: material.cullmode.as_deref(),
            geometry: spec.geometry.unwrap_or(if uses_mvp {
                PassGeometry::LayerQuad
            } else {
                PassGeometry::NdcQuad
            }),
            target: spec.target,
            pre_copies: Vec::new(),
        },
    )?;
    pass.constant_inputs = Some(constant_inputs);
    return Ok(pass);
}

pub(super) fn material_write_mask(material: &MaterialPass) -> wgpu::ColorWrites {
    let writes_alpha = material
        .alphawriting
        .as_deref()
        .is_none_or(|mode| !mode.eq_ignore_ascii_case("disabled"));
    if writes_alpha {
        return wgpu::ColorWrites::ALL;
    }
    return wgpu::ColorWrites::COLOR;
}

pub(super) fn animated_constants(
    inputs: &ConstantInputs,
    constants: &BTreeMap<String, Value>,
) -> Vec<AnimatedConstant> {
    return inputs
        .constantshadervalues
        .iter()
        .filter_map(|(key, raw)| extract_animated_constant(key, raw, constants.get(key)?))
        .collect();
}

pub(super) fn scripted_constants(
    res: &mut SceneResources<'_>,
    label: &str,
    layer_key: u32,
    inputs: &ConstantInputs,
    constants: &BTreeMap<String, Value>,
) -> Vec<ScriptedConstant> {
    let mut out = Vec::new();
    for (key, raw) in &inputs.constantshadervalues {
        let Some(source) = raw.get("script").and_then(Value::as_str) else {
            continue;
        };
        let compiled = res.compile_script(
            &format!("{label}#{key}"),
            source,
            raw.get("scriptproperties"),
            layer_key,
            &scripted_constant_base(constants.get(key)),
        );
        if let Some((handle, value)) = compiled {
            out.push(ScriptedConstant {
                key: key.clone(),
                handle,
                current: RefCell::new(value),
            });
        }
    }
    return out;
}

pub(super) fn apply_user_shader_values(
    usershadervalues: &BTreeMap<String, String>,
    user_props: &BTreeMap<String, Value>,
    constants: &mut BTreeMap<String, Value>,
) {
    for (k, v) in usershadervalues {
        if let Some(val) = user_props.get(k) {
            constants.insert(v.clone(), val.clone());
        } else if let Some(val) = user_props.get(v) {
            constants.insert(k.clone(), val.clone());
        }
    }
}

pub(super) struct PassSpec<'a> {
    pub(super) label: &'a str,
    pub(super) textures: Vec<Arc<GpuTexture>>,
    pub(super) spritesheet_pages: &'a [Arc<GpuTexture>],
    pub(super) constants: BTreeMap<String, Value>,
    pub(super) scripted_constants: Vec<ScriptedConstant>,
    pub(super) animated_constants: Vec<AnimatedConstant>,
    pub(super) format: wgpu::TextureFormat,
    pub(super) blend: wgpu::BlendState,
    pub(super) write_mask: wgpu::ColorWrites,
    pub(super) depth_stencil: Option<wgpu::DepthStencilState>,
    pub(super) cullmode: Option<&'a str>,
    pub(super) geometry: PassGeometry,
    pub(super) target: PassTarget,
    pub(super) pre_copies: Vec<TextureCopy>,
}

impl<'a> PassSpec<'a> {
    pub(super) fn plain(
        label: &'a str,
        texture: &Arc<GpuTexture>,
        geometry: PassGeometry,
        target: PassTarget,
    ) -> Self {
        return Self {
            label,
            textures: vec![Arc::clone(texture)],
            spritesheet_pages: &[],
            constants: BTreeMap::new(),
            scripted_constants: Vec::new(),
            animated_constants: Vec::new(),
            format: OFFSCREEN_FORMAT,
            blend: wgpu::BlendState::REPLACE,
            write_mask: wgpu::ColorWrites::ALL,
            depth_stencil: None,
            cullmode: Some("nocull"),
            geometry,
            target,
            pre_copies: Vec::new(),
        };
    }
}

fn pipeline_key(
    device: &wgpu::Device,
    vs: &TranslatedShader,
    fs: &TranslatedShader,
    spec: &PassSpec<'_>,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (std::ptr::from_ref(device) as usize).hash(&mut hasher);
    vs.wgsl.hash(&mut hasher);
    fs.wgsl.hash(&mut hasher);
    stage_layout_key(vs, wgpu::ShaderStages::VERTEX).hash(&mut hasher);
    stage_layout_key(fs, wgpu::ShaderStages::FRAGMENT).hash(&mut hasher);
    vs.attribute_locations.hash(&mut hasher);
    spec.format.hash(&mut hasher);
    spec.write_mask.hash(&mut hasher);
    spec.blend.hash(&mut hasher);
    spec.depth_stencil.hash(&mut hasher);
    spec.cullmode.hash(&mut hasher);
    return hasher.finish();
}

fn create_pipeline(
    device: &wgpu::Device,
    vs: &TranslatedShader,
    fs: &TranslatedShader,
    vs_layout: &wgpu::BindGroupLayout,
    fs_layout: &wgpu::BindGroupLayout,
    spec: &PassSpec<'_>,
) -> Result<wgpu::RenderPipeline> {
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let vs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(&format!("vs-{}", spec.label)),
        source: wgpu::ShaderSource::Wgsl(vs.wgsl.clone().into()),
    });
    let fs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(&format!("fs-{}", spec.label)),
        source: wgpu::ShaderSource::Wgsl(fs.wgsl.clone().into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(&format!("pl-{}", spec.label)),
        bind_group_layouts: &[Some(vs_layout), Some(fs_layout)],
        immediate_size: 0,
    });
    let cull_mode = match spec.cullmode {
        Some("normal") => Some(wgpu::Face::Back),
        _ => None,
    };
    let vert_attrs = SceneVertex::build_attributes(&vs.attribute_locations);
    let vert_layout = wgpu::VertexBufferLayout {
        array_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &vert_attrs,
    };
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&format!("rp-{}", spec.label)),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &vs_module,
            entry_point: Some("main"),
            buffers: &[Some(vert_layout)],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &fs_module,
            entry_point: Some("main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: spec.format,
                blend: Some(spec.blend),
                write_mask: spec.write_mask,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: spec.depth_stencil.clone(),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    if let Some(err) = pollster::block_on(error_scope.pop()) {
        return Err(RenderError::ShaderCompile(err.to_string()));
    }
    return Ok(pipeline);
}

pub(super) fn build_compiled_pass(
    device: &wgpu::Device,
    fallback_white: &Arc<GpuTexture>,
    (vs_meta, fs_meta): (TranslatedShader, TranslatedShader),
    spec: PassSpec<'_>,
) -> Result<CompiledPass> {
    let vs_layout = stage_layout_with_cache(device, &vs_meta, wgpu::ShaderStages::VERTEX);
    let fs_layout = stage_layout_with_cache(device, &fs_meta, wgpu::ShaderStages::FRAGMENT);
    let key = pipeline_key(device, &vs_meta, &fs_meta, &spec);
    let cached = PIPELINE_CACHE.with(|cache| cache.borrow().get(&key).cloned());
    let pipeline = if let Some(pipeline) = cached {
        pipeline
    } else {
        let pipeline = create_pipeline(device, &vs_meta, &fs_meta, &vs_layout, &fs_layout, &spec)?;
        PIPELINE_CACHE.with(|cache| cache.borrow_mut().insert(key, pipeline.clone()));
        pipeline
    };
    let media_slots: Vec<(usize, u8)> = spec
        .textures
        .iter()
        .enumerate()
        .filter_map(|(slot, texture)| {
            return (texture.media_slot != 0).then_some((slot, texture.media_slot));
        })
        .collect();
    let (vs, fs) = (
        PassStage::new(vs_meta, vs_layout),
        PassStage::new(fs_meta, fs_layout),
    );
    let pages = spec.spritesheet_pages.to_vec();
    let sets = texture_sets(&spec.textures, &pages);
    let bindings = PassBindings {
        vs: StageBindings::new(device, &vs, &sets[..1], fallback_white),
        fs: StageBindings::new(device, &fs, &sets, fallback_white),
    };
    return Ok(CompiledPass {
        pipeline,
        vs,
        fs,
        bindings,
        pages,
        textures: spec.textures,
        constants: spec.constants,
        scripted_constants: spec.scripted_constants,
        animated_constants: spec.animated_constants,
        effect: None,
        constant_inputs: None,
        hidden: Cell::new(false),
        hidden_copy: None,
        overrides: RefCell::new(Vec::new()),
        geometry: spec.geometry,
        target: spec.target,
        pre_copies: spec.pre_copies,
        media_slots,
    });
}

pub(super) fn vert_uses_mvp_in_main(vert_src: &str) -> bool {
    let Some(main_idx) = vert_src.find("void main") else {
        return true;
    };
    let body = &vert_src[main_idx..];
    return body.contains("g_ModelViewProjectionMatrix") || body.contains("M_MVP");
}

fn stage_layout_key(shader: &TranslatedShader, visibility: wgpu::ShaderStages) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    visibility.bits().0.hash(&mut h);
    (!shader.uniforms.is_empty()).hash(&mut h);
    for s in &shader.samplers {
        s.texture_binding.hash(&mut h);
        s.sampler_binding.hash(&mut h);
        s.is_cube.hash(&mut h);
    }
    return h.finish();
}

fn stage_layout_with_cache(
    device: &wgpu::Device,
    shader: &TranslatedShader,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayout {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (std::ptr::from_ref(device) as usize).hash(&mut h);
    stage_layout_key(shader, visibility).hash(&mut h);
    let key = h.finish();
    if let Some(layout) = STAGE_LAYOUT_CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return layout;
    }
    let mut layout_entries = Vec::new();
    if !shader.uniforms.is_empty() {
        layout_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
    }
    for s in &shader.samplers {
        layout_entries.push(wgpu::BindGroupLayoutEntry {
            binding: s.texture_binding,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: if s.is_cube {
                    wgpu::TextureViewDimension::Cube
                } else {
                    wgpu::TextureViewDimension::D2
                },
                multisampled: false,
            },
            count: None,
        });
        layout_entries.push(wgpu::BindGroupLayoutEntry {
            binding: s.sampler_binding,
            visibility,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("we-stage-bgl"),
        entries: &layout_entries,
    });
    STAGE_LAYOUT_CACHE.with(|cache| {
        cache.borrow_mut().insert(key, layout.clone());
    });
    return layout;
}

fn create_stage_bind_group(
    device: &wgpu::Device,
    stage: &PassStage,
    ubo: Option<&wgpu::Buffer>,
    textures: &[Arc<GpuTexture>],
    fallback_white: &GpuTexture,
) -> wgpu::BindGroup {
    let mut bg_entries: Vec<wgpu::BindGroupEntry<'_>> = Vec::new();
    if let Some(buf) = ubo {
        bg_entries.push(wgpu::BindGroupEntry {
            binding: 0,
            resource: buf.as_entire_binding(),
        });
    }
    for s in &stage.samplers {
        let slot = if s.name == "g_TextureSSAO" {
            8
        } else {
            s.name
                .strip_prefix("g_Texture")
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0)
        };
        let tex = textures.get(slot).map_or(fallback_white, |t| &**t);
        bg_entries.push(wgpu::BindGroupEntry {
            binding: s.texture_binding,
            resource: wgpu::BindingResource::TextureView(&tex.view),
        });
        bg_entries.push(wgpu::BindGroupEntry {
            binding: s.sampler_binding,
            resource: wgpu::BindingResource::Sampler(&tex.sampler),
        });
    }

    return device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("we-stage-bg"),
        layout: &stage.layout,
        entries: &bg_entries,
    });
}

pub(super) fn insert_surface_map_combos(
    combos: &mut BTreeMap<String, i64>,
    pass: &MaterialPass,
    textures: &[Arc<GpuTexture>],
) {
    let has_texture = |slot: usize| {
        return pass.textures.get(slot).is_some_and(Option::is_some);
    };
    if has_texture(1) {
        combos.entry("NORMALMAP".to_string()).or_insert(1);
    }
    if !has_texture(2) {
        return;
    }
    combos.entry("PBRMASKS".to_string()).or_insert(1);
    let channels = textures.get(2).map_or(0, |texture| texture.mask_channels);
    for (bit, name) in [
        "METALLIC_MAP",
        "ROUGHNESS_MAP",
        "REFLECTION_MAP",
        "EMISSIVE_MAP",
    ]
    .into_iter()
    .enumerate()
    {
        if channels & (1 << bit) != 0 {
            combos.entry(name.to_string()).or_insert(1);
        }
    }
}

fn compile_pass_shader_pair(
    pass: &MaterialPass,
    assets: &SceneAssetSource,
    textures: &[Arc<GpuTexture>],
    is_offscreen: bool,
    user_props: &BTreeMap<String, Value>,
) -> Result<(TranslatedShader, TranslatedShader, bool, bool)> {
    let mut combos: BTreeMap<String, i64> = BTreeMap::new();
    for (k, v) in &pass.combos {
        combos.insert(k.to_ascii_uppercase(), json_to_combo_i64(v, user_props));
    }
    combos.entry("LIGHTING".to_string()).or_insert(0);
    combos.entry("REFLECTION".to_string()).or_insert(0);
    combos.insert("BLENDMODE".to_string(), 0);
    if is_offscreen && combos["LIGHTING"] != 0 {
        combos.insert("PRELIGHTING".to_string(), 1);
    }
    if combos["LIGHTING"] != 0 || combos["REFLECTION"] != 0 {
        insert_surface_map_combos(&mut combos, pass, textures);
    }

    if let Some(shader_name) = pass.shader.as_deref()
        && let Some((vert_src, frag_src)) = assets.read_shader_pair(shader_name)
    {
        match translate_we_shader_pair(&vert_src, &frag_src, &combos, |inc| {
            return assets.read_shader_include(inc);
        }) {
            Ok((vs, fs)) => {
                if vs.provides_varyings_of(&fs) {
                    return Ok((vs, fs, true, vert_uses_mvp_in_main(&vert_src)));
                }
                tracing::warn!(
                    shader = %shader_name,
                    "WE shader pair has unmatched FS varying inputs; falling back to built-in sprite shader"
                );
            }
            Err(err) => {
                tracing::warn!(
                    shader = %shader_name,
                    error = %err,
                    "WE shader translation failed; falling back to built-in sprite shader"
                );
            }
        }
    }

    let (vs, fs) = translate_we_shader_pair(
        FALLBACK_SPRITE_VERT_WE,
        FALLBACK_SPRITE_FRAG_WE,
        &combos,
        |_| None,
    )
    .map_err(|e| {
        return RenderError::ShaderCompile(format!("fallback sprite shader failed: {e}"));
    })?;
    return Ok((vs, fs, false, true));
}

pub(super) fn effective_we_blending(
    color_blend_mode: Option<i32>,
    mat_blending: Option<&str>,
) -> Option<&str> {
    match color_blend_mode {
        Some(1 | 5) => return Some("darken"),
        Some(2) => return Some("multiply"),
        Some(6 | 10) => return Some("lighten"),
        Some(7) => return Some("screen"),
        Some(8 | 9 | 31) => return Some("additive"),
        _ => return mat_blending,
    }
}

pub(super) fn alpha_output_mode_for_blending(blending: Option<&str>) -> i64 {
    match blending
        .unwrap_or("translucent")
        .to_ascii_lowercase()
        .as_str()
    {
        "screen" | "multiply" | "lighten" => return 1,
        "darken" => return 2,
        _ => return 0,
    }
}

pub(super) fn blend_state_from_we(blending: Option<&str>) -> wgpu::BlendState {
    match blending
        .unwrap_or("translucent")
        .to_ascii_lowercase()
        .as_str()
    {
        "additive" => {
            return wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            };
        }
        "multiply" => {
            return wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Dst,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            };
        }
        "screen" => {
            return wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrc,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            };
        }
        "lighten" => {
            return wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Max,
                },
                alpha: wgpu::BlendComponent::OVER,
            };
        }
        "darken" => {
            return wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Min,
                },
                alpha: wgpu::BlendComponent::OVER,
            };
        }
        _ => return wgpu::BlendState::ALPHA_BLENDING,
    }
}
