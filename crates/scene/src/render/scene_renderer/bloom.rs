use std::sync::Arc;

use super::textures::OFFSCREEN_FORMAT;
use crate::render::context::GpuContext;
use crate::render::texture::GpuTexture;

const SCENE_BLOOM_WGSL: &str = r"
struct BloomParams {
    dir_step: vec2<f32>,
    threshold: f32,
    strength: f32,
    tint: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;
@group(0) @binding(2) var<uniform> params: BloomParams;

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

fn bright_sample(uv: vec2<f32>, thresh: f32) -> vec3<f32> {
    let c = textureSample(src_tex, src_smp, uv).rgb;
    let lum = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let knee = 0.25;
    let soft = clamp((lum - thresh + knee) / (2.0 * knee), 0.0, 1.0);
    let contrib = max(lum - thresh, soft * soft * knee) / max(lum, 1e-4);
    return c * contrib;
}

@fragment
fn fs_extract_h(in: VsOut) -> @location(0) vec4<f32> {
    let step = params.dir_step;
    let th = params.threshold;
    var acc = bright_sample(in.uv, th) * 0.227027;
    acc += (bright_sample(in.uv + step * 1.384615, th) + bright_sample(in.uv - step * 1.384615, th)) * 0.316216;
    acc += (bright_sample(in.uv + step * 3.230769, th) + bright_sample(in.uv - step * 3.230769, th)) * 0.070270;
    return vec4<f32>(acc, 1.0);
}

@fragment
fn fs_blur_v_add(in: VsOut) -> @location(0) vec4<f32> {
    let step = params.dir_step;
    var acc = textureSample(src_tex, src_smp, in.uv).rgb * 0.227027;
    acc += (textureSample(src_tex, src_smp, in.uv + step * 1.384615).rgb
          + textureSample(src_tex, src_smp, in.uv - step * 1.384615).rgb) * 0.316216;
    acc += (textureSample(src_tex, src_smp, in.uv + step * 3.230769).rgb
          + textureSample(src_tex, src_smp, in.uv - step * 3.230769).rgb) * 0.070270;
    return vec4<f32>(acc * params.tint.rgb * params.strength, 0.0);
}
";

pub(super) struct SceneBloomPass {
    pub(super) bloom_rt: Arc<GpuTexture>,
    h_ubo: wgpu::Buffer,
    v_ubo: wgpu::Buffer,
    pub(super) extract_h_pipeline: wgpu::RenderPipeline,
    pub(super) extract_h_bg: wgpu::BindGroup,
    pub(super) blur_v_add_pipeline: wgpu::RenderPipeline,
    pub(super) blur_v_add_bg: wgpu::BindGroup,
}

fn params(
    (width, height): (u32, u32),
    threshold: f32,
    strength: f32,
    tint: [f32; 3],
) -> [Vec<u8>; 2] {
    let strength = (strength * 0.45).clamp(0.0, 2.0);
    return [[1.5 / width as f32, 0.0], [0.0, 1.5 / height as f32]].map(|[x, y]| {
        return [x, y, threshold, strength, tint[0], tint[1], tint[2], 1.0]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
    });
}

pub(super) fn create_scene_bloom_pass(
    gpu: &GpuContext,
    scene_rt: &GpuTexture,
    target_format: wgpu::TextureFormat,
    threshold: f32,
    strength: f32,
    tint: [f32; 3],
) -> SceneBloomPass {
    use wgpu::util::DeviceExt;

    let device = gpu.device();
    let bw = (scene_rt.texture_size.0 / 4).max(16);
    let bh = (scene_rt.texture_size.1 / 4).max(16);
    let bloom_rt = Arc::new(GpuTexture::render_target(
        gpu,
        bw,
        bh,
        OFFSCREEN_FORMAT,
        "scene-bloom-quarter-rt",
    ));

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-bloom-shader"),
        source: wgpu::ShaderSource::Wgsl(SCENE_BLOOM_WGSL.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-bloom-bgl"),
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
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-bloom-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });

    let [h_params, v_params] = params((bw, bh), threshold, strength, tint);
    let h_ubo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("scene-bloom-h-ubo"),
        contents: &h_params,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    let v_ubo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("scene-bloom-v-ubo"),
        contents: &v_params,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });

    let extract_h_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-bloom-h-bg"),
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
                resource: h_ubo.as_entire_binding(),
            },
        ],
    });
    let blur_v_add_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-bloom-v-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&bloom_rt.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&bloom_rt.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: v_ubo.as_entire_binding(),
            },
        ],
    });

    let extract_h_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-bloom-h-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_extract_h"),
            targets: &[Some(wgpu::ColorTargetState {
                format: OFFSCREEN_FORMAT,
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

    let additive = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    };
    let blur_v_add_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-bloom-v-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_blur_v_add"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(additive),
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

    return SceneBloomPass {
        bloom_rt,
        h_ubo,
        v_ubo,
        extract_h_pipeline,
        extract_h_bg,
        blur_v_add_pipeline,
        blur_v_add_bg,
    };
}

impl SceneBloomPass {
    pub(super) fn update_params(
        &self,
        queue: &wgpu::Queue,
        threshold: f32,
        strength: f32,
        tint: [f32; 3],
    ) {
        let [h_params, v_params] = params(self.bloom_rt.texture_size, threshold, strength, tint);
        queue.write_buffer(&self.h_ubo, 0, &h_params);
        queue.write_buffer(&self.v_ubo, 0, &v_params);
    }
}
