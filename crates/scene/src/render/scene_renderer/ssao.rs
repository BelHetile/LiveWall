use std::mem::size_of;
use std::sync::Arc;

use super::mesh::SceneVertex;
use super::shadow::{SHADOW_MAX_DRAWS, SHADOW_UBO_STRIDE};
use super::textures::{DEPTH_FORMAT, DepthTarget};
use crate::render::context::GpuContext;
use crate::render::texture::GpuTexture;

const SSAO_DEPTH_WGSL: &str = r"
struct SsaoDepthUniforms {
    mvp: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> u_sd: SsaoDepthUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) clip_w: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let cp = u_sd.mvp * vec4<f32>(in.pos, 1.0);
    var out: VsOut;
    out.clip_pos = cp;
    out.clip_w = max(cp.w, 0.0001);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.clip_w, 0.0, 0.0, 1.0);
}
";

const SSAO_COMPUTE_WGSL: &str = r"
struct SsaoParams {
    texel_size: vec2<f32>,
    strength: f32,
    radius_px: f32,
    bias: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var depth_tex: texture_2d<f32>;
@group(0) @binding(1) var depth_smp: sampler;
@group(0) @binding(2) var<uniform> params: SsaoParams;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let center_w = textureSampleLevel(depth_tex, depth_smp, in.uv, 0.0).r;
    if (center_w <= 0.0001 || center_w >= 99990.0) {
        return vec4<f32>(1.0, 0.0, 0.0, 1.0);
    }
    let dirs = array<vec2<f32>, 8>(
        vec2<f32>( 1.0,  0.0),
        vec2<f32>(-1.0,  0.0),
        vec2<f32>( 0.0,  1.0),
        vec2<f32>( 0.0, -1.0),
        vec2<f32>( 0.7071,  0.7071),
        vec2<f32>(-0.7071,  0.7071),
        vec2<f32>( 0.7071, -0.7071),
        vec2<f32>(-0.7071, -0.7071),
    );
    let range = max(center_w * 0.12, 0.5);
    var occ: f32 = 0.0;
    for (var i: u32 = 0u; i < 8u; i = i + 1u) {
        let scale = select(1.0, 0.5, (i & 1u) == 1u);
        let suv = clamp(in.uv + dirs[i] * params.texel_size * params.radius_px * scale, vec2<f32>(0.0), vec2<f32>(1.0));
        let sw = textureSampleLevel(depth_tex, depth_smp, suv, 0.0).r;
        if (sw > 0.0001 && sw < 99990.0) {
            let delta = center_w - sw;
            if (delta > params.bias) {
                let falloff = clamp(1.0 - (delta / range), 0.0, 1.0);
                occ = occ + falloff;
            }
        }
    }
    let visibility = clamp(1.0 - (occ / 8.0) * params.strength, 0.0, 1.0);
    return vec4<f32>(visibility, sqrt(center_w), 0.0, 1.0);
}
";

pub(super) struct SsaoPass {
    pub(super) size: (u32, u32),
    params_ubo: wgpu::Buffer,
    pub(super) depth_tex: Arc<GpuTexture>,
    pub(super) depth_attach: DepthTarget,
    pub(super) depth_pipeline: wgpu::RenderPipeline,
    pub(super) depth_ubo: wgpu::Buffer,
    pub(super) depth_bg: wgpu::BindGroup,
    pub(super) ao_tex: Arc<GpuTexture>,
    pub(super) ao_pipeline: wgpu::RenderPipeline,
    pub(super) ao_bg: wgpu::BindGroup,
}

pub(super) fn create_ssao_pass(
    gpu: &GpuContext,
    size: (u32, u32),
    strength: f32,
    radius_px: f32,
    bias: f32,
) -> SsaoPass {
    let device = gpu.device();
    let (w, h) = (size.0.max(1), size.1.max(1));

    let make_rg16_rt = |label: &str, filter: wgpu::FilterMode| -> Arc<GpuTexture> {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(&format!("{label}-sampler")),
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        return Arc::new(GpuTexture {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size: (w, h),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba16Float,
            we_format_id: 0,
            mask_channels: 0,
            media_slot: 0,
        });
    };

    let depth_tex = make_rg16_rt("scene-ssao-depth-rt", wgpu::FilterMode::Nearest);
    let ao_tex = make_rg16_rt("scene-ssao-ao-rt", wgpu::FilterMode::Linear);

    let depth_attach = DepthTarget::new(device, "scene-ssao-zbuf", (w, h));

    let depth_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-ssao-depth-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(64),
            },
            count: None,
        }],
    });
    let depth_ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-ssao-depth-ubo"),
        size: SHADOW_UBO_STRIDE * SHADOW_MAX_DRAWS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let depth_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-ssao-depth-bg"),
        layout: &depth_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &depth_ubo,
                offset: 0,
                size: std::num::NonZeroU64::new(64),
            }),
        }],
    });
    let depth_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-ssao-depth-shader"),
        source: wgpu::ShaderSource::Wgsl(SSAO_DEPTH_WGSL.into()),
    });
    let depth_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-ssao-depth-pl"),
        bind_group_layouts: &[Some(&depth_bgl)],
        immediate_size: 0,
    });
    let vert_attrs = [wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    }];
    let depth_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-ssao-depth-rp"),
        layout: Some(&depth_pl),
        vertex: wgpu::VertexState {
            module: &depth_shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vert_attrs,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &depth_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let params_data: [f32; 8] = [
        1.0 / w as f32,
        1.0 / h as f32,
        strength,
        radius_px,
        bias,
        0.0,
        0.0,
        0.0,
    ];
    let params_bytes: Vec<u8> = params_data.iter().flat_map(|v| v.to_le_bytes()).collect();
    let params_ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-ssao-params-ubo"),
        size: params_bytes.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue().write_buffer(&params_ubo, 0, &params_bytes);

    let ao_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-ssao-ao-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(32),
                },
                count: None,
            },
        ],
    });
    let ao_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-ssao-ao-bg"),
        layout: &ao_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&depth_tex.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&depth_tex.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: params_ubo.as_entire_binding(),
            },
        ],
    });
    let ao_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-ssao-ao-shader"),
        source: wgpu::ShaderSource::Wgsl(SSAO_COMPUTE_WGSL.into()),
    });
    let ao_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-ssao-ao-pl"),
        bind_group_layouts: &[Some(&ao_bgl)],
        immediate_size: 0,
    });
    let ao_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-ssao-ao-rp"),
        layout: Some(&ao_pl),
        vertex: wgpu::VertexState {
            module: &ao_shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &ao_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    return SsaoPass {
        size: (w, h),
        params_ubo,
        depth_tex,
        depth_attach,
        depth_pipeline,
        depth_ubo,
        depth_bg,
        ao_tex,
        ao_pipeline,
        ao_bg,
    };
}

impl SsaoPass {
    pub(super) fn update_params(
        &self,
        queue: &wgpu::Queue,
        strength: f32,
        radius_px: f32,
        bias: f32,
    ) {
        let w = self.size.0.max(1) as f32;
        let h = self.size.1.max(1) as f32;
        let params: [f32; 8] = [1.0 / w, 1.0 / h, strength, radius_px, bias, 0.0, 0.0, 0.0];
        let bytes: Vec<u8> = params.iter().flat_map(|v| v.to_le_bytes()).collect();
        queue.write_buffer(&self.params_ubo, 0, &bytes);
    }
}
