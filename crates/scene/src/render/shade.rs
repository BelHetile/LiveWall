use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};

use crate::Error;
use crate::material::{Blending, SLOTS, Shader};
use crate::render::gpu::{Batch, Gpu, Picture};
use crate::shader::emit::Module;
use crate::shader::types::{Scalar, Type};
use crate::spectrum::Levels;
use crate::value::Data;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mesh {
    Quad,
    Skinned,
    Sprite,
}

type Stream = (&'static str, wgpu::VertexFormat, u64);

const FLOAT2: wgpu::VertexFormat = wgpu::VertexFormat::Float32x2;
const FLOAT3: wgpu::VertexFormat = wgpu::VertexFormat::Float32x3;
const FLOAT4: wgpu::VertexFormat = wgpu::VertexFormat::Float32x4;
const LEAST_NUMBERS: usize = 16;

impl Mesh {
    fn streams(self) -> &'static [Stream] {
        return match self {
            Self::Quad => &[("a_Position", FLOAT3, 0), ("a_TexCoord", FLOAT2, 12)],
            Self::Skinned => &[
                ("a_Position", FLOAT3, 0),
                ("a_TexCoord", FLOAT2, 12),
                ("a_BlendIndices", wgpu::VertexFormat::Uint32x4, 20),
                ("a_BlendWeights", FLOAT4, 36),
                ("a_Normal", FLOAT3, 52),
                ("a_Tangent4", FLOAT4, 64),
            ],
            Self::Sprite => &[
                ("a_Position", FLOAT3, 0),
                ("a_TexCoordVec4", FLOAT4, 12),
                ("a_Color", FLOAT4, 28),
                ("a_TexCoordVec4C1", FLOAT4, 44),
                ("a_TexCoordC2", FLOAT2, 60),
            ],
        };
    }

    pub fn stride(self) -> u64 {
        return self.streams().last().map_or(0, |(_, format, offset)| offset + format.size());
    }

    pub fn floats(self) -> usize {
        return usize::try_from(self.stride() / 4).unwrap_or(0);
    }
}

#[derive(Debug, Clone, Default)]
pub struct Frame {
    pub time: f32,
    pub step: f32,
    pub daytime: f32,
    pub pointer: Vec2,
    pub pointer_last: Vec2,
    pub parallax: Vec2,
    pub screen: Vec2,
    pub view_projection: Mat4,
    pub perspective: Mat4,
    pub eye: Vec3,
    pub ambient: Vec3,
    pub skylight: Vec3,
    pub lights: Vec<(Vec4, Vec4)>,
    pub spectrum: Levels,
}

#[derive(Debug, Clone)]
pub struct Draw {
    pub model: Mat4,
    pub projection: Mat4,
    pub effect: Mat4,
    pub effect_texture: Mat4,
    pub unprojection: Mat4,
    pub color: Vec4,
    pub seconds: f64,
    pub rotation: Vec4,
    pub translation: Vec2,
    pub bones: Vec<Mat4>,
    pub render_vars: [Vec4; 5],
    pub resolutions: [Vec4; SLOTS],
}

impl Default for Draw {
    fn default() -> Self {
        return Self {
            model: Mat4::IDENTITY,
            projection: Mat4::IDENTITY,
            effect: Mat4::IDENTITY,
            effect_texture: Mat4::IDENTITY,
            unprojection: Mat4::IDENTITY,
            color: Vec4::ONE,
            seconds: 0.0,
            rotation: Vec4::new(1.0, 0.0, 0.0, 1.0),
            translation: Vec2::ZERO,
            bones: Vec::new(),
            render_vars: [Vec4::ZERO; 5],
            resolutions: [Vec4::ONE; SLOTS],
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Builtin {
    Time,
    FrameTime,
    Daytime,
    Pointer,
    PointerLast,
    Parallax,
    Screen,
    TexelSize,
    TexelSizeHalf,
    ViewProjection,
    Projection,
    ProjectionInverse,
    Model,
    ModelInverse,
    NormalModel,
    Effect,
    EffectInverse,
    EffectTexture,
    EffectTextureInverse,
    EffectModel,
    Color,
    Alpha,
    Rotation,
    Translation,
    Bones,
    BonesAlpha,
    Eye,
    Right,
    Up,
    Forward,
    Ambient,
    Skylight,
    LightPlaces,
    LightColors,
    Spectrum { bands: usize, right: bool },
    Resolution(usize),
    Texel(usize),
    RenderVar(usize),
    One,
}

fn builtin(name: &str) -> Option<Builtin> {
    let digit = |text: &str| text.parse::<usize>().ok();
    if let Some(rest) = name.strip_prefix("g_Texture") {
        if let Some(slot) = rest.strip_suffix("Resolution").and_then(digit) {
            return Some(Builtin::Resolution(slot));
        }
        if let Some(slot) = rest.strip_suffix("Texel").and_then(digit) {
            return Some(Builtin::Texel(slot));
        }
    }
    if let Some(rest) = name.strip_prefix("g_AudioSpectrum") {
        let (bands, right) = rest.strip_suffix("Left").map(|bands| (bands, false)).or_else(|| {
            return rest.strip_suffix("Right").map(|bands| (bands, true));
        })?;
        return Some(Builtin::Spectrum { bands: digit(bands).filter(|bands| *bands > 0)?, right });
    }
    if let Some(index) = name.strip_prefix("g_RenderVar").and_then(digit) {
        return Some(Builtin::RenderVar(index));
    }
    return Some(match name {
        "g_Time" => Builtin::Time,
        "g_Frametime" => Builtin::FrameTime,
        "g_Daytime" => Builtin::Daytime,
        "g_PointerPosition" => Builtin::Pointer,
        "g_PointerPositionLast" => Builtin::PointerLast,
        "g_ParallaxPosition" => Builtin::Parallax,
        "g_Screen" => Builtin::Screen,
        "g_TexelSize" => Builtin::TexelSize,
        "g_TexelSizeHalf" => Builtin::TexelSizeHalf,
        "g_ViewProjectionMatrix" | "g_AltViewProjectionMatrix" => Builtin::ViewProjection,
        "g_ModelViewProjectionMatrix" => Builtin::Projection,
        "g_ModelViewProjectionMatrixInverse" => Builtin::ProjectionInverse,
        "g_ModelMatrix" | "g_AltModelMatrix" | "g_LayerModelMatrix" => Builtin::Model,
        "g_ModelMatrixInverse" => Builtin::ModelInverse,
        "g_NormalModelMatrix" | "g_AltNormalModelMatrix" => Builtin::NormalModel,
        "g_EffectModelViewProjectionMatrix" => Builtin::Effect,
        "g_EffectModelViewProjectionMatrixInverse" => Builtin::EffectInverse,
        "g_EffectTextureProjectionMatrix" => Builtin::EffectTexture,
        "g_EffectTextureProjectionMatrixInverse" => Builtin::EffectTextureInverse,
        "g_EffectModelMatrix" => Builtin::EffectModel,
        "g_Color4" | "g_Color" => Builtin::Color,
        "g_Alpha" => Builtin::Alpha,
        "g_Texture0Rotation" => Builtin::Rotation,
        "g_Texture0Translation" => Builtin::Translation,
        "g_Bones" => Builtin::Bones,
        "g_BonesAlpha" => Builtin::BonesAlpha,
        "g_EyePosition" => Builtin::Eye,
        "g_ViewRight" | "g_OrientationRight" => Builtin::Right,
        "g_ViewUp" | "g_OrientationUp" => Builtin::Up,
        "g_ViewForward" | "g_OrientationForward" => Builtin::Forward,
        "g_LightAmbientColor" => Builtin::Ambient,
        "g_LightSkylightColor" => Builtin::Skylight,
        "g_LightPlaces" => Builtin::LightPlaces,
        "g_LightColors" => Builtin::LightColors,
        "g_TextureReductionScale" | "g_Brightness" | "g_UserAlpha" => Builtin::One,
        _ => return None,
    });
}

#[derive(Debug, Clone, PartialEq)]
enum Feed {
    Builtin(Builtin),
    Constant(usize),
    Fixed(Data),
}

#[derive(Debug, Clone)]
struct Entry {
    offset: usize,
    kind: Type,
    feed: Feed,
}

#[derive(Debug, Clone, Default)]
struct Plan {
    entries: Vec<Entry>,
    size: usize,
}

#[derive(Debug, Clone)]
pub struct Constant {
    pub name: String,
    pub value: Data,
}

fn floats(value: Builtin, frame: &Frame, draw: &Draw, out: &mut Vec<f32>) {
    let mut matrix = |matrix: Mat4| out.extend(matrix.to_cols_array());
    match value {
        Builtin::ViewProjection => return matrix(frame.view_projection),
        Builtin::Projection => return matrix(draw.projection),
        Builtin::ProjectionInverse => return matrix(draw.unprojection),
        Builtin::Model | Builtin::EffectModel => return matrix(draw.model),
        Builtin::ModelInverse => return matrix(draw.model.inverse()),
        Builtin::Effect => return matrix(draw.effect),
        Builtin::EffectInverse => return matrix(draw.effect.inverse()),
        Builtin::EffectTexture => return matrix(draw.effect_texture),
        Builtin::EffectTextureInverse => return matrix(draw.effect_texture.inverse()),
        _ => {}
    }
    match value {
        Builtin::NormalModel => out.extend(Mat3::from_mat4(draw.model).to_cols_array()),
        Builtin::Bones => {
            for bone in &draw.bones {
                let [x, y, z, w] = [bone.x_axis, bone.y_axis, bone.z_axis, bone.w_axis];
                for column in [x, y, z, w] {
                    out.extend(column.truncate().to_array());
                }
            }
        }
        Builtin::BonesAlpha => out.extend(draw.bones.iter().map(|_| 1.0)),
        Builtin::LightPlaces => out.extend(frame.lights.iter().flat_map(|(place, _)| place.to_array())),
        Builtin::LightColors => out.extend(frame.lights.iter().flat_map(|(_, color)| color.to_array())),
        Builtin::Spectrum { bands, right } => out.extend(frame.spectrum.grouped(bands, right)),
        _ => {
            let vector = short(value, frame, draw);
            out.extend(vector.to_array());
        }
    }
}

fn short(value: Builtin, frame: &Frame, draw: &Draw) -> Vec4 {
    let pair = |pair: Vec2| pair.extend(0.0).extend(0.0);
    let texel = |size: Vec2| pair(Vec2::ONE / size.max(Vec2::ONE));
    return match value {
        Builtin::Time => Vec4::splat(frame.time),
        Builtin::FrameTime => Vec4::splat(frame.step),
        Builtin::Daytime => Vec4::splat(frame.daytime),
        Builtin::Pointer => pair(frame.pointer),
        Builtin::PointerLast => pair(frame.pointer_last),
        Builtin::Parallax => pair(frame.parallax),
        Builtin::Screen => frame.screen.extend(frame.screen.x / frame.screen.y.max(1.0)).extend(0.0),
        Builtin::TexelSize => texel(frame.screen),
        Builtin::TexelSizeHalf => texel(frame.screen) * 0.5,
        Builtin::Color => draw.color,
        Builtin::Alpha => Vec4::splat(draw.color.w),
        Builtin::Rotation => draw.rotation,
        Builtin::Translation => pair(draw.translation),
        Builtin::Eye => frame.eye.extend(0.0),
        Builtin::Right => Vec4::X,
        Builtin::Up => Vec4::Y,
        Builtin::Forward => Vec4::new(0.0, 0.0, -1.0, 0.0),
        Builtin::Ambient => frame.ambient.extend(0.0),
        Builtin::Skylight => frame.skylight.extend(0.0),
        Builtin::Resolution(slot) => draw.resolutions.get(slot).copied().unwrap_or(Vec4::ONE),
        Builtin::Texel(slot) => {
            let size = draw.resolutions.get(slot).copied().unwrap_or(Vec4::ONE).max(Vec4::ONE);
            Vec4::new(1.0 / size.x, 1.0 / size.y, size.x, size.y)
        }
        Builtin::RenderVar(index) => draw.render_vars.get(index).copied().unwrap_or(Vec4::ZERO),
        _ => Vec4::ONE,
    };
}

fn write(kind: &Type, values: &mut std::slice::Iter<'_, f32>, out: &mut [u8]) {
    let mut put = |offset: usize, scalar: Scalar, value: f32| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bytes = match scalar {
            Scalar::Float => value.to_le_bytes(),
            Scalar::Uint => (value as u32).to_le_bytes(),
            Scalar::Bool => i32::from(value != 0.0).to_le_bytes(),
            Scalar::Int => (value as i32).to_le_bytes(),
        };
        if let Some(slot) = out.get_mut(offset..offset + 4) {
            slot.copy_from_slice(&bytes);
        }
    };
    match kind {
        Type::Scalar(scalar) => put(0, *scalar, values.next().copied().unwrap_or(0.0)),
        Type::Vector(scalar, size) => {
            for index in 0..*size {
                put(index * 4, *scalar, values.next().copied().unwrap_or(0.0));
            }
        }
        Type::Matrix { columns, rows } => {
            let stride = if *rows == 2 { 8 } else { 16 };
            for column in 0..*columns {
                for row in 0..*rows {
                    put(column * stride + row * 4, Scalar::Float, values.next().copied().unwrap_or(0.0));
                }
            }
        }
        _ => {}
    }
}

impl Plan {
    fn new(module: &Module, shader: &Shader, constants: &mut Vec<Constant>, given: &[Constant]) -> Self {
        let mut entries = Vec::new();
        for uniform in &module.uniforms {
            let parameter = shader.parameters.iter().find(|parameter| parameter.uniform == uniform.name);
            let named = parameter.and_then(|parameter| parameter.material.clone());
            let feed = match (&named, builtin(&uniform.name)) {
                (Some(name), builtin) => {
                    let value = given.iter().find(|constant| constant.name == *name || constant.name == uniform.name);
                    let value = value.map(|constant| constant.value.clone());
                    match (value, builtin) {
                        (None, Some(builtin)) => Feed::Builtin(builtin),
                        (value, _) => {
                            let fallback = parameter.and_then(|parameter| parameter.default.clone());
                            let value = value.or(fallback).unwrap_or(Data::Number(0.0));
                            let known = constants.iter().position(|constant| constant.name == *name);
                            Feed::Constant(known.unwrap_or_else(|| {
                                constants.push(Constant { name: name.clone(), value });
                                return constants.len() - 1;
                            }))
                        }
                    }
                }
                (None, Some(builtin)) => Feed::Builtin(builtin),
                (None, None) => {
                    let value = given.iter().find(|constant| constant.name == uniform.name);
                    let value = value.map(|constant| constant.value.clone());
                    let fallback = parameter.and_then(|parameter| parameter.default.clone());
                    Feed::Fixed(value.or(fallback).unwrap_or(Data::Number(0.0)))
                }
            };
            entries.push(Entry { offset: uniform.offset, kind: uniform.kind.clone(), feed });
        }
        return Self { entries, size: module.uniform_size };
    }

    fn fill(&self, constants: &[Constant], frame: &Frame, draw: &Draw, bytes: &mut Vec<u8>) {
        bytes.clear();
        bytes.resize(self.size, 0);
        let mut values: Vec<f32> = Vec::new();
        for entry in &self.entries {
            values.clear();
            match &entry.feed {
                Feed::Builtin(builtin) => floats(*builtin, frame, draw, &mut values),
                Feed::Constant(index) => {
                    let value = constants.get(*index).map_or(Vec4::ZERO, |constant| constant.value.vector());
                    values.extend(value.to_array());
                }
                Feed::Fixed(value) => values.extend(value.vector().to_array()),
            }
            let out = &mut bytes[entry.offset..];
            let Type::Array(item, count) = &entry.kind else {
                if let (Type::Matrix { columns, rows }, 16) = (&entry.kind, values.len()) {
                    let cells: Vec<f32> =
                        (0..columns * rows).map(|cell| values[cell / rows * 4 + cell % rows]).collect();
                    write(&entry.kind, &mut cells.iter(), out);
                } else {
                    write(&entry.kind, &mut values.iter(), out);
                }
                continue;
            };
            let stride = item.uniform_size().next_multiple_of(16);
            let mut source = values.iter();
            for index in 0..*count {
                if source.len() == 0 {
                    break;
                }
                write(item, &mut source, &mut out[index * stride..]);
            }
        }
    }
}

type PipelineKey = (wgpu::TextureFormat, Blending, Mesh, bool);

// Everything one draw needs. It can wait for the pass it belongs to.
pub struct Stroke {
    pub pipeline: Rc<wgpu::RenderPipeline>,
    pub numbers: (wgpu::BindGroup, [u32; 2]),
    pub pictures: wgpu::BindGroup,
    pub vertices: wgpu::Buffer,
    pub indices: Option<wgpu::Buffer>,
    pub range: Range<u32>,
}

impl Stroke {
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        meter!(draws);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.numbers.0, &self.numbers.1);
        pass.set_bind_group(1, &self.pictures, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        match &self.indices {
            Some(indices) => {
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(self.range.clone(), 0, 0..1);
            }
            None => pass.draw(self.range.clone(), 0..1),
        }
    }
}

pub struct Compiled {
    pub shader: Shader,
    vertex: wgpu::ShaderModule,
    fragment: wgpu::ShaderModule,
    uniforms: wgpu::BindGroupLayout,
    textures: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    pipelines: RefCell<HashMap<PipelineKey, Rc<wgpu::RenderPipeline>>>,
    numbers: RefCell<Option<(u64, wgpu::BindGroup)>>,
    slots: Vec<Option<usize>>,
    pub listens: bool,
}

fn slot(name: &str) -> Option<usize> {
    return name.strip_prefix("g_Texture").and_then(|slot| slot.parse().ok()).filter(|slot| *slot < SLOTS);
}

impl Compiled {
    pub fn new(gpu: &Gpu, shader: Shader) -> Result<Self, Error> {
        if !shader.program.vertex.textures.is_empty() {
            return Err(Error::Unsupported("a texture in a vertex shader".to_string()));
        }
        let most = shader.program.vertex.uniform_size.max(shader.program.fragment.uniform_size);
        if most as u64 > gpu.device.limits().max_uniform_buffer_binding_size {
            return Err(Error::Unsupported("a shader with so many numbers".to_string()));
        }
        let guard = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = |label: &str, code: &str| {
            return gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(code.into()),
            });
        };
        let vertex = module("vertex", &shader.program.vertex.code);
        let fragment = module("fragment", &shader.program.fragment.code);
        let numbers = |binding: u32, visibility: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: None,
            },
            count: None,
        };
        let entries = [numbers(0, wgpu::ShaderStages::VERTEX), numbers(1, wgpu::ShaderStages::FRAGMENT)];
        let group = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            let descriptor = wgpu::BindGroupLayoutDescriptor { label: Some(label), entries };
            return gpu.device.create_bind_group_layout(&descriptor);
        };
        let uniforms = group("uniforms", &entries);
        let mut entries = Vec::new();
        for index in 0..u32::try_from(shader.program.fragment.textures.len()).unwrap_or(0) {
            let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty,
                count: None,
            };
            entries.push(entry(
                index * 2,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            ));
            entries.push(entry(index * 2 + 1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)));
        }
        let textures = group("textures", &entries);
        let layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene"),
            bind_group_layouts: &[Some(&uniforms), Some(&textures)],
            immediate_size: 0,
        });
        if let Some(error) = pollster::block_on(guard.pop()) {
            return Err(Error::Gpu(error.to_string()));
        }
        let slots = shader.program.fragment.textures.iter().map(|name| slot(name)).collect();
        let (pipelines, numbers) = (RefCell::new(HashMap::new()), RefCell::new(None));
        let mut named = shader.program.vertex.uniforms.iter().chain(&shader.program.fragment.uniforms);
        let listens = named.any(|uniform| matches!(builtin(&uniform.name), Some(Builtin::Spectrum { .. })));
        return Ok(Self { shader, vertex, fragment, uniforms, textures, layout, pipelines, numbers, slots, listens });
    }

    pub fn slots(&self) -> &[Option<usize>] {
        return &self.slots;
    }

    pub fn pipeline(&self, gpu: &Gpu, key: PipelineKey) -> Rc<wgpu::RenderPipeline> {
        if let Some(pipeline) = self.pipelines.borrow().get(&key) {
            return Rc::clone(pipeline);
        }
        let (format, blending, mesh, premultiplied) = key;
        let mut attributes = Vec::new();
        let mut missing = Vec::new();
        for slot in &self.shader.program.vertex.attributes {
            match mesh.streams().iter().find(|(name, ..)| *name == slot.name) {
                Some((_, format, offset)) => attributes.push(wgpu::VertexAttribute {
                    format: *format,
                    offset: *offset,
                    shader_location: slot.location,
                }),
                None => missing.push(wgpu::VertexAttribute {
                    format: if slot.kind.scalar() == Some(Scalar::Uint) {
                        wgpu::VertexFormat::Uint32x4
                    } else {
                        FLOAT4
                    },
                    offset: 0,
                    shader_location: slot.location,
                }),
            }
        }
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: mesh.stride(),
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 0,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &missing,
            }),
        ];
        let targets = [Some(wgpu::ColorTargetState {
            format,
            blend: blend(blending, premultiplied),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.vertex,
                entry_point: Some("vertex_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &buffers[..if missing.is_empty() { 1 } else { 2 }],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.fragment,
                entry_point: Some("fragment_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        let pipeline = Rc::new(pipeline);
        self.pipelines.borrow_mut().insert(key, Rc::clone(&pipeline));
        return pipeline;
    }

    // Every pass finds its numbers in the same buffer, only in other places.
    pub fn numbers(&self, gpu: &Gpu, batch: &Batch) -> wgpu::BindGroup {
        let mut known = self.numbers.borrow_mut();
        if let Some((_, group)) = known.as_ref().filter(|(key, _)| *key == batch.key) {
            return group.clone();
        }
        let part = |binding: u32, size: usize| {
            let size = wgpu::BufferSize::new(size.max(LEAST_NUMBERS) as u64);
            let part = wgpu::BufferBinding { buffer: &batch.buffer, offset: 0, size };
            return wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::Buffer(part) };
        };
        let program = &self.shader.program;
        let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniforms"),
            layout: &self.uniforms,
            entries: &[part(0, program.vertex.uniform_size), part(1, program.fragment.uniform_size)],
        });
        *known = Some((batch.key, group.clone()));
        return group;
    }

    pub fn bind(&self, gpu: &Gpu, pictures: &[&Picture], clamped: bool) -> wgpu::BindGroup {
        let mut entries = Vec::new();
        for (index, picture) in pictures.iter().enumerate() {
            let binding = u32::try_from(index * 2).unwrap_or(0);
            entries.push(wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(&picture.view) });
            entries.push(wgpu::BindGroupEntry {
                binding: binding + 1,
                resource: wgpu::BindingResource::Sampler(gpu.sampler(picture.smooth, picture.clamped || clamped)),
            });
        }
        return gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("textures"),
            layout: &self.textures,
            entries: &entries,
        });
    }
}

fn blend(blending: Blending, premultiplied: bool) -> Option<wgpu::BlendState> {
    let source = if premultiplied { wgpu::BlendFactor::One } else { wgpu::BlendFactor::SrcAlpha };
    let part =
        |src_factor, dst_factor| wgpu::BlendComponent { src_factor, dst_factor, operation: wgpu::BlendOperation::Add };
    return match blending {
        Blending::Normal => None,
        Blending::Translucent => Some(wgpu::BlendState {
            color: part(source, wgpu::BlendFactor::OneMinusSrcAlpha),
            alpha: part(wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrcAlpha),
        }),
        Blending::Additive => Some(wgpu::BlendState {
            color: part(source, wgpu::BlendFactor::One),
            alpha: part(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
        }),
    };
}

pub struct Uniforms {
    pub constants: Vec<Constant>,
    plans: [Plan; 2],
    bytes: [Vec<u8>; 2],
    last: [Vec<u8>; 2],
}

impl Uniforms {
    pub fn new(compiled: &Compiled, given: &[Constant]) -> Self {
        let mut constants = Vec::new();
        let program = &compiled.shader.program;
        let plans = [&program.vertex, &program.fragment]
            .map(|module| Plan::new(module, &compiled.shader, &mut constants, given));
        return Self { constants, plans, bytes: Default::default(), last: Default::default() };
    }

    pub fn set(&mut self, name: &str, value: &Data) {
        for constant in self.constants.iter_mut().filter(|constant| constant.name == name) {
            constant.value = value.clone();
        }
    }

    // Writes the numbers down, and tells whether they are the same as the last time.
    pub fn fill(&mut self, frame: &Frame, draw: &Draw) -> bool {
        std::mem::swap(&mut self.bytes, &mut self.last);
        for (plan, bytes) in self.plans.iter().zip(&mut self.bytes) {
            plan.fill(&self.constants, frame, draw, bytes);
        }
        return self.bytes == self.last;
    }

    pub fn send(&self, gpu: &Gpu, batch: &mut Batch) -> [u32; 2] {
        return batch.add(gpu, [&self.bytes[0], &self.bytes[1]]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::types::{FLOAT, vector};

    fn numbers(bytes: &[u8]) -> Vec<f32> {
        return bytes.chunks_exact(4).map(|cell| f32::from_le_bytes([cell[0], cell[1], cell[2], cell[3]])).collect();
    }

    fn filled(kind: Type, feed: Feed, frame: &Frame, draw: &Draw) -> Vec<f32> {
        let size = kind.uniform_size().next_multiple_of(16);
        let plan = Plan { entries: vec![Entry { offset: 0, kind, feed }], size };
        let mut bytes = Vec::new();
        plan.fill(&[Constant { name: "speed".into(), value: Data::Number(2.0) }], frame, draw, &mut bytes);
        return numbers(&bytes);
    }

    #[test]
    fn engine_names_are_recognized() {
        assert_eq!(builtin("g_Texture3Resolution"), Some(Builtin::Resolution(3)));
        assert_eq!(builtin("g_AudioSpectrum16Right"), Some(Builtin::Spectrum { bands: 16, right: true }));
        assert_eq!(builtin("g_RenderVar1"), Some(Builtin::RenderVar(1)));
        assert_eq!(builtin("g_AudioSpectrum0Left"), None);
        assert_eq!(builtin("u_Speed"), None);
    }

    #[test]
    fn values_land_where_the_shader_reads_them() {
        let mut spectrum = Levels::default();
        spectrum.0.iter_mut().zip(0_u8..).for_each(|(level, band)| *level = f32::from(band));
        let frame = Frame { time: 3.0, spectrum, ..Frame::default() };
        let bones = vec![Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)); 2];
        let draw = Draw { bones, ..Draw::default() };
        assert_eq!(filled(FLOAT, Feed::Builtin(Builtin::Time), &frame, &draw)[..1], [3.0]);
        assert_eq!(filled(vector(2), Feed::Constant(0), &frame, &draw)[..2], [2.0, 2.0]);
        let bands = Type::Array(Box::new(FLOAT), 16);
        let list = filled(bands, Feed::Builtin(Builtin::Spectrum { bands: 16, right: true }), &frame, &draw);
        assert_eq!((list.len(), list[0], list[4], list[60]), (64, 67.0, 71.0, 127.0));
        let bones = Type::Array(Box::new(Type::Matrix { columns: 4, rows: 3 }), 4);
        let list = filled(bones, Feed::Builtin(Builtin::Bones), &frame, &draw);
        assert_eq!(list[12..16], [1.0, 2.0, 3.0, 0.0]);
        assert_eq!(list[28..31], [1.0, 2.0, 3.0]);
        let small = filled(Type::Matrix { columns: 3, rows: 3 }, Feed::Builtin(Builtin::Model), &frame, &draw);
        assert_eq!(small, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn strides_cover_every_stream() {
        assert_eq!(Mesh::Quad.stride(), 20);
        assert_eq!((Mesh::Skinned.stride(), Mesh::Skinned.floats()), (80, 20));
        assert_eq!(Mesh::Sprite.stride(), 68);
    }
}
