use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use super::config::{Config, Renderer, RendererKind};
use super::material::{ParticleLoader, blend_state, combo_value, sheet_vars};
use super::math::M4;
use super::quads::{Sheet, Tint, View, blends_frames, orientation, phase};
use super::system::System;
use crate::doc::MaterialPass;
use crate::render::context::GpuContext;
use crate::render::texture::GpuTexture;
use crate::render::we_shader::{ReflectedUniform, translate_we_shader_pair};

const BLOCK: usize = 256;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Vertex {
    position: [f32; 3],
    corner: [f32; 4],
    color: [f32; 4],
    turn: [f32; 2],
    motion: [f32; 4],
}

impl Vertex {
    const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Self>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3,
            5 => Float32x4,
            7 => Float32x4,
            8 => Float32x2,
            9 => Float32x4,
        ],
    };
}

struct Stage {
    uniforms: Vec<ReflectedUniform>,
    size: usize,
}

pub struct CustomShader {
    pipeline: wgpu::RenderPipeline,
    layouts: [wgpu::BindGroupLayout; 2],
    stages: [Stage; 2],
    samplers: Vec<(u32, u32, u32)>,
    constants: BTreeMap<String, Value>,
    textures: Vec<Arc<GpuTexture>>,
    render_vars: [[f32; 4]; 2],
}

#[derive(Default)]
pub struct CustomBuffers {
    bytes: [Vec<u8>; 2],
    bound: Option<Bound>,
}

struct Bound {
    capacity: usize,
    buffers: [Option<wgpu::Buffer>; 2],
    groups: [wgpu::BindGroup; 2],
}

impl CustomShader {
    pub fn load(
        loader: &mut ParticleLoader,
        name: &str,
        pass: &MaterialPass,
        config: &Config,
        renderer: &Renderer,
        texture: &Arc<GpuTexture>,
        sheet: &Sheet,
    ) -> Option<Self> {
        let shader = pass.shader.as_deref()?;
        let is_stock = ["particle", "genericparticle", "genericropeparticle"]
            .iter()
            .any(|stock| shader.eq_ignore_ascii_case(stock));
        if is_stock && !loader.assets.has_project_shader(shader) {
            return None;
        }
        let (vertex, fragment) = loader.assets.read_shader_pair(shader)?;

        let is_trail = renderer.kind == RendererKind::SpriteTrail;
        let has_sheet = !sheet.frames.is_empty();
        let mut combos: BTreeMap<String, i64> = [
            ("HLSL_GS40_DISABLED", false),
            ("GS_ENABLED", false),
            ("THICKFORMAT", is_trail || has_sheet),
            ("TRAILRENDERER", is_trail),
            ("SPRITESHEET", has_sheet),
            ("SPRITESHEETBLEND", has_sheet && blends_frames(config)),
            ("SPRITESHEETBLENDNPOT", sheet.whole[2] != 1.0),
        ]
        .into_iter()
        .map(|(name, on)| (name.to_string(), i64::from(on)))
        .collect();
        combos.insert("TEX0FORMAT".to_string(), i64::from(texture.we_format_id));
        for (key, value) in &pass.combos {
            combos.insert(key.clone(), combo_value(value));
        }

        let (vertex, fragment) = translate_we_shader_pair(&vertex, &fragment, &combos, |include| {
            return loader.assets.read_shader_include(include);
        })
        .ok()?;
        if !fragment
            .varying_locations
            .keys()
            .all(|key| vertex.varying_locations.contains_key(key))
        {
            return None;
        }

        let mut textures = vec![Arc::clone(texture)];
        for slot in pass.textures.iter().skip(1) {
            let texture = slot
                .as_deref()
                .and_then(|name| loader.texture(name))
                .unwrap_or_else(|| Arc::clone(loader.fallback_white));
            textures.push(texture);
        }

        let device = loader.gpu.device();
        let uniform_entry = |size: u32, visibility| {
            return (size > 0).then_some(wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            });
        };
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            return device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(&format!("we-particle-custom-bgl-{name}")),
                entries,
            });
        };
        let vertex_entries: Vec<_> =
            uniform_entry(vertex.uniform_buffer_size, wgpu::ShaderStages::VERTEX)
                .into_iter()
                .collect();
        let mut fragment_entries: Vec<_> =
            uniform_entry(fragment.uniform_buffer_size, wgpu::ShaderStages::FRAGMENT)
                .into_iter()
                .collect();
        let mut samplers = Vec::new();
        for sampler in &fragment.samplers {
            let slot = sampler
                .name
                .strip_prefix("g_Texture")
                .and_then(|slot| slot.parse().ok())
                .unwrap_or(0);
            samplers.push((sampler.texture_binding, sampler.sampler_binding, slot));
            fragment_entries.push(wgpu::BindGroupLayoutEntry {
                binding: sampler.texture_binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
            fragment_entries.push(wgpu::BindGroupLayoutEntry {
                binding: sampler.sampler_binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let layouts = [layout(&vertex_entries), layout(&fragment_entries)];
        let module = |wgsl: String| {
            return device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&format!("we-particle-custom-{name}")),
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            });
        };
        let (vertex_module, fragment_module) = (module(vertex.wgsl), module(fragment.wgsl));
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&format!("we-particle-custom-pl-{name}")),
            bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1])],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&format!("we-particle-custom-rp-{name}")),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vertex_module,
                entry_point: Some("main"),
                buffers: &[Some(Vertex::LAYOUT)],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment_module,
                entry_point: Some("main"),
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
        return Some(Self {
            pipeline,
            layouts,
            stages: [
                Stage {
                    uniforms: vertex.uniforms,
                    size: vertex.uniform_buffer_size as usize,
                },
                Stage {
                    uniforms: fragment.uniforms,
                    size: fragment.uniform_buffer_size as usize,
                },
            ],
            samplers,
            constants: pass.constantshadervalues.clone(),
            textures,
            render_vars: [
                if is_trail {
                    [
                        renderer.length,
                        renderer.max_length,
                        renderer.min_length,
                        0.0,
                    ]
                } else {
                    [0.0, 1.0, 0.0, 0.0]
                },
                sheet_vars(sheet),
            ],
        });
    }

    fn pack(
        &self,
        stage: &Stage,
        renderer: &Renderer,
        model: &M4,
        view: &View,
        time: f32,
        out: &mut Vec<u8>,
    ) {
        if stage.size == 0 {
            return;
        }
        let base = out.len();
        out.resize(base + stage.size.next_multiple_of(BLOCK), 0);
        let block = &mut out[base..];
        let screen = orientation(renderer, model, view).0;
        for uniform in &stage.uniforms {
            let mut write = |values: &[f32]| {
                let offset = uniform.offset as usize;
                for (index, value) in values.iter().enumerate() {
                    let at = offset + index * 4;
                    if let Some(slot) = block.get_mut(at..at + 4) {
                        slot.copy_from_slice(&value.to_le_bytes());
                    }
                }
            };
            match uniform.name.as_str() {
                "g_ModelViewProjectionMatrix" => write(&view.projection.mul(model).0),
                "g_ModelMatrix" => write(&model.0),
                "g_ModelMatrixInverse" => write(&model.inverse().0),
                "g_ViewProjectionMatrix" => write(&view.projection.0),
                "g_EyePosition" => write(&view.eye.0),
                "g_OrientationRight" => write(&screen[0].0),
                "g_OrientationUp" => write(&screen[1].0),
                "g_OrientationForward" => write(&screen[2].0),
                "g_ViewRight" => write(&view.right.0),
                "g_ViewUp" => write(&view.up.0),
                "g_ViewForward" => write(&view.forward.0),
                "g_Time" => write(&[time]),
                "g_RenderVar0" => write(&self.render_vars[0]),
                "g_RenderVar1" => write(&self.render_vars[1]),
                name => {
                    let slot = name
                        .strip_prefix("g_Texture")
                        .and_then(|rest| rest.strip_suffix("Resolution"))
                        .and_then(|slot| slot.parse::<usize>().ok());
                    if let Some(slot) = slot {
                        let texture = self.textures.get(slot);
                        write(&texture.map_or([1.0; 4], |t| t.we_resolution_vec4()));
                    } else if let Some(value) = self.constant(uniform) {
                        let mut values = numbers(value);
                        values.truncate(uniform.size as usize / 4);
                        write(&values);
                    }
                }
            }
        }
    }

    fn constant<'a>(&'a self, uniform: &'a ReflectedUniform) -> Option<&'a Value> {
        let short = uniform
            .name
            .strip_prefix("g_")
            .or_else(|| uniform.name.strip_prefix("u_"));
        return uniform
            .material_key
            .as_deref()
            .and_then(|key| self.constants.get(key))
            .or_else(|| self.constants.get(&uniform.name))
            .or_else(|| {
                let short = short?;
                let (_, value) = self
                    .constants
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(short))?;
                return Some(value);
            })
            .or(uniform.default_value.as_ref());
    }

    fn bind(&self, gpu: &GpuContext, bytes: &[Vec<u8>; 2]) -> Bound {
        let capacity = bytes[0].capacity().max(bytes[1].capacity()).max(BLOCK);
        let device = gpu.device();
        let buffers = [0, 1].map(|stage| {
            return (self.stages[stage].size > 0).then(|| {
                return device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("we-particle-custom-ubo"),
                    size: capacity as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            });
        });
        let groups = [0, 1].map(|stage| {
            let mut entries = Vec::new();
            if let Some(buffer) = &buffers[stage] {
                entries.push(wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(self.stages[stage].size as u64),
                    }),
                });
            }
            if stage == 1 {
                for (texture_binding, sampler_binding, slot) in &self.samplers {
                    let texture = self
                        .textures
                        .get(*slot as usize)
                        .unwrap_or(&self.textures[0]);
                    entries.push(wgpu::BindGroupEntry {
                        binding: *texture_binding,
                        resource: wgpu::BindingResource::TextureView(&texture.view),
                    });
                    entries.push(wgpu::BindGroupEntry {
                        binding: *sampler_binding,
                        resource: wgpu::BindingResource::Sampler(&texture.sampler),
                    });
                }
            }
            return device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("we-particle-custom-bg"),
                layout: &self.layouts[stage],
                entries: &entries,
            });
        });
        return Bound {
            capacity,
            buffers,
            groups,
        };
    }
}

impl CustomBuffers {
    pub fn clear(&mut self) {
        self.bytes[0].clear();
        self.bytes[1].clear();
    }

    pub fn add(
        &mut self,
        shader: &CustomShader,
        renderer: &Renderer,
        model: &M4,
        view: &View,
        time: f32,
    ) -> [u32; 2] {
        return [0, 1].map(|stage| {
            let bytes = &mut self.bytes[stage];
            let offset = bytes.len() as u32;
            shader.pack(&shader.stages[stage], renderer, model, view, time, bytes);
            return offset;
        });
    }

    pub fn upload(&mut self, gpu: &GpuContext, shader: &CustomShader) {
        let needed = self.bytes[0].len().max(self.bytes[1].len());
        if self
            .bound
            .as_ref()
            .is_none_or(|bound| bound.capacity < needed)
        {
            self.bound = Some(shader.bind(gpu, &self.bytes));
        }
        for (buffer, bytes) in self.bound.iter().flat_map(|b| &b.buffers).zip(&self.bytes) {
            if let Some(buffer) = buffer {
                gpu.queue().write_buffer(buffer, 0, bytes);
            }
        }
    }

    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass,
        shader: &CustomShader,
        offsets: [u32; 2],
        vertices: &wgpu::Buffer,
        range: std::ops::Range<u32>,
    ) {
        let Some(bound) = &self.bound else {
            return;
        };
        pass.set_pipeline(&shader.pipeline);
        for stage in 0..2 {
            let used = usize::from(shader.stages[stage].size > 0);
            pass.set_bind_group(
                stage as u32,
                &bound.groups[stage],
                &offsets[stage..][..used],
            );
        }
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.draw(range, 0..1);
    }
}

pub fn push_vertices(out: &mut Vec<Vertex>, system: &System, tint: &Tint) {
    const CORNERS: [[f32; 2]; 6] = [
        [0.0, 0.0],
        [0.0, 1.0],
        [1.0, 1.0],
        [0.0, 0.0],
        [1.0, 1.0],
        [1.0, 0.0],
    ];
    for (_, p) in system.live_particles() {
        if p.alpha <= 0.0 || p.size <= 0.0 {
            continue;
        }
        let color = tint.apply(p);
        let [x, y, z] = p.velocity.0;
        let motion = [x, y, z, phase(p, system.config())];
        out.extend(CORNERS.map(|[u, v]| Vertex {
            position: p.position.0,
            corner: [u, v, p.rotation[2], p.size],
            color,
            turn: [p.rotation[0], p.rotation[1]],
            motion,
        }));
    }
}

fn numbers(value: &Value) -> Vec<f32> {
    return match value {
        Value::Number(number) => vec![number.as_f64().unwrap_or(0.0) as f32],
        Value::Bool(flag) => vec![f32::from(u8::from(*flag))],
        Value::String(text) => text
            .split_whitespace()
            .filter_map(|part| part.parse().ok())
            .collect(),
        _ => Vec::new(),
    };
}
