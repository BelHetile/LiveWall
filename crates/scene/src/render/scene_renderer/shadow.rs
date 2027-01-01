use std::mem::size_of;
use std::sync::Arc;

use super::mesh::SceneVertex;
use super::textures::{DEPTH_FORMAT, DepthTarget};
use crate::render::context::GpuContext;
use crate::render::texture::GpuTexture;

const SHADOW_DEPTH_WGSL: &str = r"
struct ShadowUniforms {
    mvp: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> u_shadow: ShadowUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u_shadow.mvp * vec4<f32>(in.pos, 1.0);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.clip_pos.z, 0.0, 0.0, 1.0);
}
";

pub(super) const SHADOW_TILE_DIM: u32 = 1024;

pub(super) const SHADOW_MAX_DRAWS: usize = 256;

pub(super) const SHADOW_UBO_STRIDE: u64 = 256;

pub(super) struct ShadowMapPass {
    pub(super) atlas_dim: u32,
    pub(super) tile_dim: u32,
    pub(super) depth_tex: Arc<GpuTexture>,
    pub(super) depth_attach: DepthTarget,
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) ubo: wgpu::Buffer,
    pub(super) bind_group: wgpu::BindGroup,
}

pub(super) fn create_shadow_map_pass(
    gpu: &GpuContext,
    shadow_light_count: usize,
    tile_dim: u32,
) -> ShadowMapPass {
    let device = gpu.device();
    let tile_dim = tile_dim.clamp(256, SHADOW_TILE_DIM);
    let atlas_dim = if shadow_light_count > 1 {
        tile_dim * 2
    } else {
        tile_dim
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene-shadow-map-rt"),
        size: wgpu::Extent3d {
            width: atlas_dim,
            height: atlas_dim,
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
        label: Some("scene-shadow-map-sampler"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    });
    let depth_tex = Arc::new(GpuTexture {
        texture,
        view,
        sampler,
        texture_size: (atlas_dim, atlas_dim),
        image_size: (atlas_dim, atlas_dim),
        natural_size: (atlas_dim, atlas_dim),
        uv_scale: [1.0, 1.0],
        is_bc_compressed: false,
        format: wgpu::TextureFormat::Rgba16Float,
        we_format_id: 0,
        mask_channels: 0,
        media_slot: 0,
    });

    let depth_attach = DepthTarget::new(device, "scene-shadow-map-depth", (atlas_dim, atlas_dim));

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-shadow-bgl"),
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
    let ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-shadow-ubo"),
        size: SHADOW_UBO_STRIDE * SHADOW_MAX_DRAWS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-shadow-bg"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &ubo,
                offset: 0,
                size: std::num::NonZeroU64::new(64),
            }),
        }],
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-shadow-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_DEPTH_WGSL.into()),
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-shadow-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let vert_attrs = [wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    }];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-shadow-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vert_attrs,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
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
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 2.0,
                clamp: 0.0,
            },
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    return ShadowMapPass {
        atlas_dim,
        tile_dim,
        depth_tex,
        depth_attach,
        pipeline,
        ubo,
        bind_group,
    };
}
