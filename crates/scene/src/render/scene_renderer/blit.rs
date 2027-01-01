use super::quality::ColorAdjustments;
use crate::render::texture::GpuTexture;

const SCENE_BLIT_WGSL: &str = r"
struct BlitColorUniform {
    // x = brightness, y = contrast, z = saturation, w = hue_rad
    bcsh: vec4<f32>,
    // x = gamma, y = enabled (> 0.5), z/w = padding
    gp: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;
@group(0) @binding(2) var<uniform> u_color: BlitColorUniform;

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

fn apply_color_grade(rgb_in: vec3<f32>) -> vec3<f32> {
    if (u_color.gp.y < 0.5) {
        return rgb_in;
    }
    var rgb = max(rgb_in, vec3<f32>(0.0));
    let inv_gamma = 1.0 / max(u_color.gp.x, 0.05);
    rgb = pow(rgb, vec3<f32>(inv_gamma));
    rgb = rgb * u_color.bcsh.x;
    rgb = (rgb - vec3<f32>(0.5)) * u_color.bcsh.y + vec3<f32>(0.5);
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, u_color.bcsh.z);
    let angle = u_color.bcsh.w;
    if (abs(angle) > 1e-4) {
        let k = vec3<f32>(0.57735027);
        let c = cos(angle);
        let s = sin(angle);
        rgb = rgb * c + cross(k, rgb) * s + k * dot(k, rgb) * (1.0 - c);
    }
    return clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_tex, src_smp, in.uv);
    return vec4<f32>(apply_color_grade(c.rgb), 1.0);
}
";

pub(super) struct SceneBlitPass {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) bind_group: wgpu::BindGroup,
    _color_buffer: wgpu::Buffer,
}

pub(super) fn create_scene_blit_pass(
    device: &wgpu::Device,
    scene_rt: &GpuTexture,
    target_format: wgpu::TextureFormat,
    color: ColorAdjustments,
) -> SceneBlitPass {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-blit-shader"),
        source: wgpu::ShaderSource::Wgsl(SCENE_BLIT_WGSL.into()),
    });
    let color_floats = color.to_uniform_f32s();
    let mut color_bytes = [0u8; 32];
    for (i, f) in color_floats.iter().enumerate() {
        color_bytes[i * 4..(i + 1) * 4].copy_from_slice(&f.to_ne_bytes());
    }
    let color_buffer = wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: Some("scene-blit-color-ub"),
            contents: &color_bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        },
    );
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-blit-bgl"),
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
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-blit-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&scene_rt.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&scene_rt.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: color_buffer.as_entire_binding(),
            },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-blit-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-blit-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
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
    return SceneBlitPass {
        pipeline,
        bind_group,
        _color_buffer: color_buffer,
    };
}
