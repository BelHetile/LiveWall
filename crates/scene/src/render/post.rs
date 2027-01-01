use std::collections::HashMap;

use crate::render::gpu::{Gpu, Picture};

const CODE: &str = "
struct Corner {
  @builtin(position) place: vec4<f32>,
  @location(0) uv: vec2<f32>,
}

struct Settings {
  tint: vec3<f32>,
  threshold: f32,
  step: vec2<f32>,
  strength: f32,
  unused: f32,
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var smoothly: sampler;
@group(0) @binding(2) var<uniform> settings: Settings;

@vertex fn corner(@builtin(vertex_index) index: u32) -> Corner {
  let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
  var out: Corner;
  out.uv = uv;
  out.place = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
  return out;
}

@fragment fn show(in: Corner) -> @location(0) vec4<f32> {
  return vec4<f32>(textureSample(picture, smoothly, in.uv).rgb, 1.0);
}

@fragment fn copy(in: Corner) -> @location(0) vec4<f32> {
  return textureSample(picture, smoothly, in.uv);
}

@fragment fn bright(in: Corner) -> @location(0) vec4<f32> {
  let offset = settings.step * 1.0;
  var color = textureSample(picture, smoothly, in.uv + vec2<f32>(-offset.x, -offset.y)).rgb;
  color += textureSample(picture, smoothly, in.uv + vec2<f32>(offset.x, -offset.y)).rgb;
  color += textureSample(picture, smoothly, in.uv + vec2<f32>(-offset.x, offset.y)).rgb;
  color += textureSample(picture, smoothly, in.uv + offset).rgb;
  color *= 0.25;
  let peak = max(color.r, max(color.g, color.b));
  return vec4<f32>(color * saturate((peak - settings.threshold) / max(peak, 0.001)), 1.0);
}

@fragment fn blur(in: Corner) -> @location(0) vec4<f32> {
  var color = textureSample(picture, smoothly, in.uv).rgb * 0.196;
  for (var index = 1; index <= 4; index++) {
    let place = settings.step * (f32(index) * 2.0 - 0.5);
    let weight = array<f32, 5>(0.0, 0.176, 0.126, 0.071, 0.029)[index];
    color += textureSample(picture, smoothly, in.uv + place).rgb * weight;
    color += textureSample(picture, smoothly, in.uv - place).rgb * weight;
  }
  return vec4<f32>(color, 1.0);
}

@fragment fn glow(in: Corner) -> @location(0) vec4<f32> {
  return vec4<f32>(textureSample(picture, smoothly, in.uv).rgb * settings.tint * settings.strength, 0.0);
}
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Work {
    Show,
    Copy,
    Bright,
    Blur,
    Glow,
}

impl Work {
    fn entry(self) -> &'static str {
        return match self {
            Self::Show => "show",
            Self::Copy => "copy",
            Self::Bright => "bright",
            Self::Blur => "blur",
            Self::Glow => "glow",
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bloom {
    pub strength: f32,
    pub threshold: f32,
    pub tint: [f32; 3],
}

// What a step was given last. It mostly gets the same in the next frame.
struct Slot {
    buffer: wgpu::Buffer,
    settings: Option<[f32; 8]>,
    group: Option<(u64, wgpu::BindGroup)>,
}

pub struct Post {
    module: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    pipelines: HashMap<(Work, wgpu::TextureFormat), wgpu::RenderPipeline>,
    slots: Vec<Slot>,
    halves: Option<[Picture; 2]>,
}

const STEPS: usize = 5;
const DIVISOR: u32 = 4;

fn from(picture: &Picture) -> (&wgpu::TextureView, Option<u64>) {
    return (&picture.view, Some(picture.key));
}

impl Post {
    pub fn new(gpu: &Gpu) -> Self {
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post"),
            source: wgpu::ShaderSource::Wgsl(CODE.into()),
        });
        let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                entry(
                    2,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let slot = |_| {
            meter!(allocations);
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("post"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            return Slot { buffer, settings: None, group: None };
        };
        return Self { module, layout, pipelines: HashMap::new(), slots: (0..STEPS).map(slot).collect(), halves: None };
    }

    fn pipeline(&mut self, gpu: &Gpu, work: Work, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let (module, layout) = (&self.module, &self.layout);
        return self.pipelines.entry((work, format)).or_insert_with(|| {
            let layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("post"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            let one = |operation| wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation,
            };
            let add = wgpu::BlendState { color: one(wgpu::BlendOperation::Add), alpha: one(wgpu::BlendOperation::Max) };
            return gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("post"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("corner"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(work.entry()),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: (work == Work::Glow).then_some(add),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        work: Work,
        number: usize,
        (source, key): (&wgpu::TextureView, Option<u64>),
        target: (&wgpu::TextureView, wgpu::TextureFormat),
        settings: [f32; 8],
    ) {
        let slot = &mut self.slots[number];
        if slot.settings.replace(settings) != Some(settings) {
            meter!(writes);
            gpu.queue.write_buffer(&slot.buffer, 0, bytemuck::cast_slice(&settings));
        }
        let known = slot.group.take().filter(|(known, _)| Some(*known) == key).map(|(_, group)| group);
        let group = known.unwrap_or_else(|| {
            let sampler = wgpu::BindingResource::Sampler(gpu.sampler(true, true));
            return gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("post"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                    wgpu::BindGroupEntry { binding: 1, resource: sampler },
                    wgpu::BindGroupEntry { binding: 2, resource: slot.buffer.as_entire_binding() },
                ],
            });
        });
        slot.group = key.map(|key| (key, group.clone()));
        let load = if work == Work::Glow { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) };
        let pipeline = self.pipeline(gpu, work, target.1);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("post"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.0,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })],
            ..wgpu::RenderPassDescriptor::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        meter!(draws);
        pass.draw(0..3, 0..1);
    }

    pub fn bloom(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, scene: &Picture, bloom: Bloom) {
        let format = scene.texture.format();
        let (width, height) = (scene.texture.width().div_ceil(DIVISOR), scene.texture.height().div_ceil(DIVISOR));
        let fits = |pair: &[Picture; 2]| pair[0].texture.width() == width && pair[0].texture.height() == height;
        let halves = match self.halves.take().filter(fits) {
            Some(halves) => halves,
            None => [gpu.target(width, height, format), gpu.target(width, height, format)],
        };
        let tint = bloom.tint;
        let settings = |across: f32, down: f32| {
            return [tint[0], tint[1], tint[2], bloom.threshold, across, down, bloom.strength, 0.0];
        };
        let (across, down) = (1.0 / halves[0].size[0], 1.0 / halves[0].size[1]);
        let [first, second] = &halves;
        let bright = settings(1.0 / scene.size[0], 1.0 / scene.size[1]);
        self.run(gpu, encoder, Work::Bright, 0, from(scene), (&first.view, format), bright);
        self.run(gpu, encoder, Work::Blur, 1, from(first), (&second.view, format), settings(across, 0.0));
        self.run(gpu, encoder, Work::Blur, 2, from(second), (&first.view, format), settings(0.0, down));
        self.run(gpu, encoder, Work::Glow, 3, from(first), (&scene.view, format), settings(0.0, 0.0));
        self.halves = Some(halves);
    }

    pub fn shrink(&mut self, gpu: &Gpu, picture: &Picture) {
        let format = picture.texture.format();
        let view = |level: u32| {
            return picture.texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..wgpu::TextureViewDescriptor::default()
            });
        };
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mips") });
        for level in 1..picture.texture.mip_level_count() {
            self.run(gpu, &mut encoder, Work::Copy, 0, (&view(level - 1), None), (&view(level), format), [0.0; 8]);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    pub fn show(
        &mut self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        scene: &Picture,
        target: (&wgpu::TextureView, wgpu::TextureFormat),
    ) {
        self.run(gpu, encoder, Work::Show, 4, from(scene), target, [0.0; 8]);
    }
}
