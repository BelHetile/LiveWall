use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::Value;

use super::config::{Config, RendererKind};
use super::custom::CustomShader;
use super::math::{V3, v3};
use super::quads::{Quad, Sheet};
use crate::doc::{MaterialDefinition, MaterialPass, parse_vec3_str};
use crate::format::{TexFile, TexSpriteFrame};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::texture::{GpuTexture, normalize_texture_cache_key};

const SHADER: &str = r"
struct Uniforms {
    projection: mat4x4<f32>,
    view_right: vec4<f32>,
    view_up: vec4<f32>,
    look: vec4<f32>,
    cutout: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var color_tex: texture_2d<f32>;
@group(0) @binding(2) var color_smp: sampler;
@group(0) @binding(3) var normal_tex: texture_2d<f32>;
@group(0) @binding(4) var normal_smp: sampler;
@group(0) @binding(5) var behind_tex: texture_2d<f32>;
@group(0) @binding(6) var behind_smp: sampler;

struct QuadIn {
    @location(0) start: vec3<f32>,
    @location(1) end: vec3<f32>,
    @location(2) start_right: vec3<f32>,
    @location(3) end_right: vec3<f32>,
    @location(4) start_color: vec4<f32>,
    @location(5) end_color: vec4<f32>,
    @location(6) uv: vec4<f32>,
    @location(7) next_uv: vec4<f32>,
    @location(8) extra: vec2<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) clip: vec4<f32>,
    @location(3) tangents: vec4<f32>,
    @location(4) next_amount: f32,
};

fn unit(v: vec3<f32>) -> vec3<f32> {
    return v / max(length(v), 1e-6);
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32, quad: QuadIn) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
    );
    let corner = corners[index];
    let right = mix(quad.start_right, quad.end_right, corner.y);
    let world = mix(quad.start, quad.end, corner.y) + right * (corner.x * 2.0 - 1.0);
    let across = unit(right);
    let along = unit(quad.start - quad.end) * quad.extra.y;

    var out: VsOut;
    out.position = u.projection * vec4<f32>(world, 1.0);
    out.clip = out.position;
    out.uv = vec4<f32>(
        mix(quad.uv.xy, quad.uv.zw, corner),
        mix(quad.next_uv.xy, quad.next_uv.zw, corner),
    );
    out.color = mix(quad.start_color, quad.end_color, corner.y);
    out.tangents = vec4<f32>(
        dot(across, u.view_right.xyz),
        dot(along, u.view_right.xyz),
        dot(across, u.view_up.xyz),
        dot(along, u.view_up.xyz),
    );
    out.next_amount = quad.extra.x;
    return out;
}

fn sampled(uv: vec2<f32>) -> vec4<f32> {
    let raw = textureSample(color_tex, color_smp, uv);
    if (u.view_right.w > 1.5) {
        return raw.rrrg;
    }
    if (u.view_right.w > 0.5) {
        return vec4<f32>(1.0, 1.0, 1.0, raw.r);
    }
    return raw;
}

fn shaded(in: VsOut) -> vec4<f32> {
    let color = in.color * mix(sampled(in.uv.xy), sampled(in.uv.zw), in.next_amount);
    return vec4<f32>(color.rgb * u.look.y, color.a);
}

fn finished(color: vec4<f32>) -> vec4<f32> {
    if (u.cutout.w > 0.5) {
        return vec4<f32>(color.rgb, smoothstep(u.cutout.x, u.cutout.y, color.a) * u.cutout.z);
    }
    return color;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return finished(shaded(in));
}

@fragment
fn fs_refract(in: VsOut) -> @location(0) vec4<f32> {
    let raw = textureSample(normal_tex, normal_smp, in.uv.xy);
    var normal = vec2<f32>(0.0);
    var amount = 0.0;
    if (u.view_up.w > 1.5) {
        normal = raw.ag * 2.0 - 1.0;
        amount = raw.r;
    } else if (u.view_up.w > 0.5) {
        normal = raw.rg * 2.0 - 1.0;
        amount = raw.a;
    }
    let offset = (in.tangents.xy * normal.x + in.tangents.zw * normal.y)
        * (u.look.x * amount * in.color.a);
    let screen = in.clip.xy / in.clip.w * vec2<f32>(0.5, -0.5) + 0.5 + offset;
    let behind = textureSample(behind_tex, behind_smp, clamp(screen, vec2(0.001), vec2(0.999)));
    let color = shaded(in);
    return finished(vec4<f32>(color.rgb * behind.rgb, color.a));
}
";

#[derive(Debug, Clone, Copy)]
pub struct ParticleScene {
    pub is_3d: bool,
    pub version: i32,
    pub hdr: bool,
    pub size: [f32; 2],
    pub fov: f32,
}

pub struct ParticleLoader<'a> {
    pub gpu: &'a GpuContext,
    pub assets: &'a SceneAssetSource,
    pub user_props: &'a BTreeMap<String, Value>,
    pub target_format: wgpu::TextureFormat,
    pub depth_stencil: Option<wgpu::DepthStencilState>,
    pub fallback_white: &'a Arc<GpuTexture>,
    pub fallback_particle: &'a Arc<GpuTexture>,
    pub textures: &'a mut HashMap<String, Arc<GpuTexture>>,
    pub max_uncompressed_dim: Option<u32>,
    pub behind: Option<&'a Arc<GpuTexture>>,
    pub density: f32,
    pub scene: ParticleScene,
}

impl ParticleLoader<'_> {
    pub fn texture(&mut self, name: &str) -> Option<Arc<GpuTexture>> {
        if let Some(cached) = self.textures.get(name) {
            return Some(Arc::clone(cached));
        }
        let (resolved, bytes) = self.assets.read_texture_bytes(name)?;
        let file = TexFile::from_bytes(&bytes).ok()?;
        return self.upload(name, &resolved, &file);
    }

    fn upload(&mut self, name: &str, resolved: &str, file: &TexFile) -> Option<Arc<GpuTexture>> {
        let canonical = normalize_texture_cache_key(resolved);
        let texture = match self.textures.get(&canonical) {
            Some(cached) => Arc::clone(cached),
            None => Arc::new(
                GpuTexture::from_tex_file_capped(
                    self.gpu,
                    file,
                    resolved,
                    self.max_uncompressed_dim,
                )
                .ok()?,
            ),
        };
        self.textures.insert(canonical, Arc::clone(&texture));
        self.textures.insert(name.to_string(), Arc::clone(&texture));
        return Some(texture);
    }
}

pub struct Material {
    pub sheet: Sheet,
    pub tint: V3,
    pub alpha: f32,
    pub user_colors: Option<(V3, V3)>,
    pub channels: f32,
    pub normals: f32,
    pub refraction: f32,
    pub overbright: f32,
    pub cutout: [f32; 4],
    pub refracts: bool,
    pub compressed: bool,
    pub pipeline: wgpu::RenderPipeline,
    pub shaders: Vec<Option<CustomShader>>,
    layout: wgpu::BindGroupLayout,
    texture: Arc<GpuTexture>,
    normal: Arc<GpuTexture>,
    behind: Arc<GpuTexture>,
}

impl Material {
    pub fn load(loader: &mut ParticleLoader, name: &str, config: &Config) -> Self {
        let mut pass = config
            .material
            .as_deref()
            .and_then(|path| loader.assets.read_text(path))
            .and_then(|text| MaterialDefinition::parse_str(&text).ok())
            .and_then(|material| material.passes.into_iter().next())
            .unwrap_or_default()
            .with_user_textures(loader.assets, loader.user_props);
        for (property, key) in &pass.usershadervalues {
            if let Some(value) = loader.user_props.get(property) {
                pass.constantshadervalues.insert(key.clone(), value.clone());
            }
        }

        let mut frames = Vec::new();
        let mut frame_aspect = None;
        let first = pass.textures.first().cloned().flatten();
        let loaded = first.and_then(|name| {
            let (resolved, bytes) = loader.assets.read_texture_bytes(&name)?;
            let file = TexFile::from_bytes(&bytes).ok()?;
            if let Some(sheet) = &file.spritesheet {
                let size = [file.header.texture_width, file.header.texture_height]
                    .map(|side| side.max(1) as f32);
                frames.extend(sheet.frames.iter().map(|frame| frame_rect(frame, size)));
                frame_aspect = sheet.frames.first().map(|frame| {
                    let (width, height) = frame_size(frame);
                    return height.max(1.0) / width.max(1.0);
                });
            }
            return loader.upload(&name, &resolved, &file);
        });
        let is_fallback = loaded.is_none();
        let texture = loaded.unwrap_or_else(|| Arc::clone(loader.fallback_particle));
        let sheet = Sheet {
            whole: [0.0, 0.0, texture.uv_scale[0], texture.uv_scale[1]],
            frames,
            aspect: frame_aspect.unwrap_or_else(|| {
                return texture.image_size.1 as f32 / texture.image_size.0.max(1) as f32;
            }),
        };

        let behind = loader.behind.cloned();
        let refracts = has_combo(&pass, "REFRACT") && behind.is_some();
        let normal = refracts
            .then(|| pass.textures.get(1).cloned().flatten())
            .flatten()
            .and_then(|name| loader.texture(&name));
        let normals = match &normal {
            None => 0.0,
            Some(texture) if texture.format == wgpu::TextureFormat::Rg8Unorm => 1.0,
            Some(_) => 2.0,
        };
        let color = |key: &str| {
            let (name, _) = pass
                .usershadervalues
                .iter()
                .find(|(_, target)| target.eq_ignore_ascii_case(key))?;
            return parse_vec3_str(loader.user_props.get(name)?.as_str()?).map(V3);
        };
        let tint = color("tint").unwrap_or(V3::ONE) * color("color").unwrap_or(V3::ONE);
        let (first_color, second_color) = (color("color1"), color("color2"));
        let blends_user_colors =
            has_combo(&pass, "USERCOLORBLEND") || (first_color.is_some() && second_color.is_some());
        let is_additive = pass
            .blending
            .as_deref()
            .is_some_and(|blending| blending.eq_ignore_ascii_case("additive"));

        let layout = bind_group_layout(loader.gpu);
        let pipeline = pipeline(loader, name, &layout, &pass, refracts);
        let shaders = config
            .renderers
            .iter()
            .map(|renderer| {
                if !matches!(
                    renderer.kind,
                    RendererKind::Sprite | RendererKind::SpriteTrail
                ) {
                    return None;
                }
                return CustomShader::load(loader, name, &pass, config, renderer, &texture, &sheet);
            })
            .collect();
        return Self {
            sheet,
            tint,
            alpha: match (is_fallback, is_additive) {
                (false, _) => 1.0,
                (true, true) => 0.12,
                (true, false) => 0.25,
            },
            user_colors: blends_user_colors.then(|| {
                return (
                    first_color.unwrap_or(V3::ONE),
                    second_color.unwrap_or(V3::ONE),
                );
            }),
            channels: match texture.format {
                wgpu::TextureFormat::R8Unorm => 1.0,
                wgpu::TextureFormat::Rg8Unorm => 2.0,
                _ => 0.0,
            },
            normals,
            refraction: constant(&pass, "refract_amount", "refractamount", 0.05).clamp(-1.0, 1.0),
            overbright: constant(&pass, "overbright", "overbright", 1.0).clamp(0.0, 5.0),
            cutout: [
                constant(&pass, "cutout_start", "cutoutstart", 0.1),
                constant(&pass, "cutout_end", "cutoutend", 0.2),
                constant(&pass, "cutout_opacity", "cutoutopacity", 1.0),
                f32::from(u8::from(has_combo(&pass, "CUTOUT"))),
            ],
            refracts,
            compressed: texture.is_bc_compressed,
            pipeline,
            shaders,
            layout,
            texture,
            normal: normal.unwrap_or_else(|| Arc::clone(loader.fallback_white)),
            behind: behind.unwrap_or_else(|| Arc::clone(loader.fallback_white)),
        };
    }

    pub fn bind(&self, gpu: &GpuContext, uniforms: &wgpu::Buffer) -> wgpu::BindGroup {
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: uniforms.as_entire_binding(),
        }];
        let textures = [&self.texture, &self.normal, &self.behind];
        for (texture, binding) in textures.into_iter().zip([1, 3, 5]) {
            entries.push(wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&texture.view),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: binding + 1,
                resource: wgpu::BindingResource::Sampler(&texture.sampler),
            });
        }
        return gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("we-particle-bg"),
            layout: &self.layout,
            entries: &entries,
        });
    }
}

pub fn uses_refraction(assets: &SceneAssetSource, configs: &[std::rc::Rc<Config>]) -> bool {
    return configs.iter().any(|config| {
        return config
            .material
            .as_deref()
            .and_then(|path| assets.read_text(path))
            .and_then(|text| MaterialDefinition::parse_str(&text).ok())
            .and_then(|material| material.passes.into_iter().next())
            .is_some_and(|pass| has_combo(&pass, "REFRACT"));
    });
}

fn has_combo(pass: &MaterialPass, name: &str) -> bool {
    return pass
        .combos
        .iter()
        .any(|(key, value)| key.eq_ignore_ascii_case(name) && combo_value(value) != 0);
}

pub fn combo_value(value: &Value) -> i64 {
    return match value {
        Value::Number(number) => number.as_i64().unwrap_or(0),
        Value::Bool(flag) => i64::from(*flag),
        Value::String(text) => text.trim().parse().unwrap_or(0),
        _ => 0,
    };
}

fn constant(pass: &MaterialPass, part: &str, exact: &str, fallback: f32) -> f32 {
    return pass
        .constantshadervalues
        .iter()
        .find(|(key, _)| {
            let key = key.to_ascii_lowercase();
            return key.contains(part) || key == exact;
        })
        .and_then(|(_, value)| match value {
            Value::Number(number) => number.as_f64().map(|value| value as f32),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        })
        .unwrap_or(fallback);
}

fn frame_size(frame: &TexSpriteFrame) -> (f32, f32) {
    return (
        frame.width.abs().max(frame.width_y.abs()),
        frame.height.abs().max(frame.height_x.abs()),
    );
}

fn frame_rect(frame: &TexSpriteFrame, texture: [f32; 2]) -> [f32; 4] {
    let (width, height) = frame_size(frame);
    let u = (frame.x / texture[0]).clamp(0.0, 1.0);
    let v = (frame.y / texture[1]).clamp(0.0, 1.0);
    return [
        u,
        v,
        (u + (width / texture[0]).max(1e-4)).min(1.0),
        (v + (height / texture[1]).max(1e-4)).min(1.0),
    ];
}

fn bind_group_layout(gpu: &GpuContext) -> wgpu::BindGroupLayout {
    let mut entries = vec![wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }];
    for binding in [1, 3, 5] {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: binding + 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    return gpu
        .device()
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("we-particle-bgl"),
            entries: &entries,
        });
}

fn pipeline(
    loader: &ParticleLoader,
    name: &str,
    layout: &wgpu::BindGroupLayout,
    pass: &MaterialPass,
    refracts: bool,
) -> wgpu::RenderPipeline {
    let device = loader.gpu.device();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("we-particle-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("we-particle-pl"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    return device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&format!("we-particle-rp-{name}")),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(Quad::LAYOUT)],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(if refracts { "fs_refract" } else { "fs_main" }),
            targets: &[Some(wgpu::ColorTargetState {
                format: loader.target_format,
                blend: Some(blend_state(pass.blending.as_deref())),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: loader.depth_stencil.clone(),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
}

pub fn blend_state(blending: Option<&str>) -> wgpu::BlendState {
    let component = |src_factor, dst_factor| wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation: wgpu::BlendOperation::Add,
    };
    return match blending.map(str::to_ascii_lowercase).as_deref() {
        Some("additive") => wgpu::BlendState {
            color: component(wgpu::BlendFactor::SrcAlpha, wgpu::BlendFactor::One),
            alpha: component(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
        },
        Some("screen") => wgpu::BlendState {
            color: component(wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrc),
            alpha: wgpu::BlendComponent::OVER,
        },
        _ => wgpu::BlendState::ALPHA_BLENDING,
    };
}

pub fn sheet_vars(sheet: &Sheet) -> [f32; 4] {
    let size = sheet.frames.first().map_or(v3(1.0, 1.0, 1.0), |rect| {
        return v3(
            rect[2] - rect[0],
            rect[3] - rect[1],
            sheet.frames.len() as f32,
        );
    });
    return [size[0], size[1], size[2], sheet.aspect];
}
