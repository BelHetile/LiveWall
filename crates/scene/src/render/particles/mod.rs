mod collision;
mod config;
mod custom;
mod image;
mod material;
mod math;
mod operators;
mod path;
mod quads;
mod remap;
mod system;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

use serde_json::Value;

use self::config::{Config, ConfigLoader, Entry};
use self::custom::{CustomBuffers, Vertex, push_vertices};
use self::material::Material;
use self::math::{M4, Rng, V3};
use self::path::Path;
use self::quads::{Quad, Tint, View, pushed_projection};
use self::system::{Frame, Instance, System};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::timeline::TimelineTrack;
use crate::script::ParticleCommand;

pub use self::collision::{DynamicCollisionModel, StaticCollisionModel};

pub use self::image::{ImagePoint, ImageSample, downsample_rgba, points_from_rgba, sample_size};
pub use self::material::{ParticleLoader, ParticleScene};
pub use self::math::{M4 as ParticleM4, V3 as ParticleV3, v3 as particle_v3};
pub use self::path::Path as ParticlePath;

const PERSPECTIVE: i32 = 4;
const FIRST_FRAME: f32 = 1.0 / 60.0;
const LONGEST_STEP: f32 = 0.05;
const LONGEST_PAUSE: f32 = 0.25;
const LONGEST_CATCH_UP: f32 = 10.0;

#[derive(Debug, Clone)]
pub struct PathHandle {
    pub path: Rc<Path>,
    pub world: M4,
}

#[derive(Debug, Clone, Default)]
pub struct ParticleHandles {
    pub path: Option<PathHandle>,
    pub images: HashMap<usize, Rc<ImageSample>>,
    pub collision_models: HashMap<usize, Rc<DynamicCollisionModel>>,
    pub static_collision_models: HashMap<usize, Rc<StaticCollisionModel>>,
}

#[derive(Debug, Clone)]
pub struct ParticleFrame {
    pub model: [f32; 16],
    pub projection: [f32; 16],
    pub eye: [f32; 3],
    pub view_right: [f32; 3],
    pub view_up: [f32; 3],
    pub view_forward: [f32; 3],
    pub cursor: Option<[f32; 2]>,
    pub spectrum: [[f32; 16]; 2],
    pub time: f32,
    pub time_of_day: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub frametime: f32,
    pub scene_frame: u32,
    pub handles: Rc<ParticleHandles>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct Uniforms {
    projection: [f32; 16],
    view_right: [f32; 4],
    view_up: [f32; 4],
    look: [f32; 4],
    cutout: [f32; 4],
}

fn as_bytes<T: Copy>(items: &[T]) -> &[u8] {
    return unsafe { std::slice::from_raw_parts(items.as_ptr().cast::<u8>(), size_of_val(items)) };
}

struct Template {
    config: Rc<Config>,
    nodes: Vec<(Rc<Config>, Material)>,
    tracks: Vec<(String, V3, TimelineTrack)>,
    scene: ParticleScene,
}

struct NodeBuffers {
    uniforms: wgpu::Buffer,
    group: wgpu::BindGroup,
    written: Option<Uniforms>,
    customs: Vec<CustomBuffers>,
}

struct Draw {
    node: usize,
    custom: Option<(usize, [u32; 2])>,
    range: Range<u32>,
}

struct State {
    system: Option<System>,
    instance: Instance,
    rng: Rng,
    last_time: Option<f32>,
    commands: Vec<ParticleCommand>,
    quads: Vec<Quad>,
    vertices: Vec<Vertex>,
    quad_buffer: Option<wgpu::Buffer>,
    vertex_buffer: Option<wgpu::Buffer>,
    nodes: Vec<NodeBuffers>,
    draws: Vec<Draw>,
}

pub struct ParticleLayer {
    pub brightness: f32,
    pub fov: f32,
    template: Rc<Template>,
    state: RefCell<State>,
    reported_playing: Cell<bool>,
}

fn load_config(
    assets: &SceneAssetSource,
    props: &BTreeMap<String, Value>,
    is_3d: bool,
    scene_version: i32,
    path: &str,
) -> Option<(Rc<Config>, Vec<String>)> {
    let mut read = |path: &str| {
        return crate::json::parse::<Value>(assets.read_text(path)?.as_bytes()).ok();
    };
    let json = read(path)?;
    let mut loader = ConfigLoader::new(props, is_3d, scene_version, &mut read);
    let config = loader.load(&json);
    let skipped = loader.skipped;
    return Some((config, skipped));
}

pub fn particle_uses_refraction(
    assets: &SceneAssetSource,
    props: &BTreeMap<String, Value>,
    path: &str,
) -> bool {
    return load_config(assets, props, false, 0, path)
        .is_some_and(|(config, _)| material::uses_refraction(assets, &config.all()));
}

impl ParticleLayer {
    pub fn load(
        loader: &mut ParticleLoader,
        name: &str,
        path: &str,
        brightness: f32,
        overrides: Option<&Value>,
        seed: u64,
    ) -> Option<(Self, Vec<String>)> {
        let (config, skipped) = load_config(
            loader.assets,
            loader.user_props,
            loader.scene.is_3d,
            loader.scene.version,
            path,
        )?;
        let configs = config.all();
        if configs.iter().all(|config| config.emitters.is_empty()) {
            return None;
        }
        let nodes = configs
            .into_iter()
            .map(|config| {
                let material = Material::load(loader, name, &config);
                return (config, material);
            })
            .collect();
        let mut instance = Instance {
            density: loader.density,
            ..Instance::default()
        };
        let mut tracks = Vec::new();
        if let Some(json) = overrides
            && let Some(fields) = json.as_object()
        {
            let entry = Entry::new(json, loader.user_props);
            for (field, value) in fields {
                let base = entry.vector(field, V3::ONE);
                if entry.has_number(field) {
                    instance.set(field, base, loader.scene.hdr);
                }
                if let Some(track) = value
                    .get("animation")
                    .and_then(TimelineTrack::from_animation_json)
                {
                    tracks.push((field.clone(), base, track));
                }
            }
        }
        let template = Rc::new(Template {
            config,
            nodes,
            tracks,
            scene: loader.scene,
        });
        let layer = Self::with_template(loader.gpu, template, instance, None, seed);
        return Some((
            Self {
                brightness,
                ..layer
            },
            skipped,
        ));
    }

    fn with_template(
        gpu: &GpuContext,
        template: Rc<Template>,
        instance: Instance,
        start: Option<f32>,
        seed: u64,
    ) -> Self {
        let nodes = template
            .nodes
            .iter()
            .map(|(_, material)| {
                let uniforms = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                    label: Some("we-particle-ubo"),
                    size: size_of::<Uniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                return NodeBuffers {
                    group: material.bind(gpu, &uniforms),
                    uniforms,
                    written: None,
                    customs: material
                        .shaders
                        .iter()
                        .map(|_| CustomBuffers::default())
                        .collect(),
                };
            })
            .collect();
        return Self {
            brightness: 1.0,
            fov: template.scene.fov,
            reported_playing: Cell::new(true),
            template,
            state: RefCell::new(State {
                system: None,
                instance,
                rng: Rng::new((seed ^ (seed >> 32)) as u32),
                last_time: start,
                commands: Vec::new(),
                quads: Vec::new(),
                vertices: Vec::new(),
                quad_buffer: None,
                vertex_buffer: None,
                nodes,
                draws: Vec::new(),
            }),
        };
    }

    pub fn spawn_instance(&self, gpu: &GpuContext, start: f32, seed: u64) -> Self {
        let instance = self.state.borrow().instance.clone();
        let template = Rc::clone(&self.template);
        return Self {
            brightness: self.brightness,
            fov: self.fov,
            ..Self::with_template(gpu, template, instance, Some(start), seed)
        };
    }

    pub fn is_compressed(&self) -> bool {
        return self.template.nodes[0].1.compressed;
    }

    pub fn needs_scene_capture(&self) -> bool {
        return self
            .template
            .nodes
            .iter()
            .any(|(_, material)| material.refracts);
    }

    pub fn take_stale_images(&self) -> Vec<usize> {
        let mut state = self.state.borrow_mut();
        return state
            .system
            .as_mut()
            .map(System::take_stale_images)
            .unwrap_or_default();
    }

    pub fn uses_audio(&self) -> bool {
        return self.template.config.uses_audio();
    }

    pub fn command(&self, command: ParticleCommand) {
        self.state.borrow_mut().commands.push(command);
    }

    pub fn playing_change(&self) -> Option<bool> {
        let playing = self.state.borrow().system.as_ref()?.is_playing();
        return (self.reported_playing.replace(playing) != playing).then_some(playing);
    }

    pub fn instance_fields(&self) -> HashMap<String, Vec<f32>> {
        return self.state.borrow().instance.fields(&self.template.config);
    }

    pub fn set_fov(&mut self, fov: f32) {
        self.fov = fov;
    }

    pub fn hide(&self) {
        if let Some(system) = &mut self.state.borrow_mut().system
            && system.live_count() > 0
        {
            system.reset();
        }
    }

    pub fn update(&self, gpu: &GpuContext, frame: &ParticleFrame) -> bool {
        let state = &mut *self.state.borrow_mut();
        self.simulate(state, frame);
        self.build(state, frame);
        upload(gpu, &mut state.quad_buffer, &state.quads);
        upload(gpu, &mut state.vertex_buffer, &state.vertices);
        self.write_uniforms(gpu, state, frame);
        return !state.draws.is_empty();
    }

    fn simulate(&self, state: &mut State, frame: &ParticleFrame) {
        let mut elapsed = match state.last_time.replace(frame.time) {
            None => frame.time.clamp(0.0, LONGEST_CATCH_UP),
            Some(last) => (frame.time - last).clamp(0.0, LONGEST_PAUSE),
        };
        if state.system.is_none() {
            elapsed = elapsed.max(FIRST_FRAME);
        }
        let steps = (elapsed / LONGEST_STEP).ceil().max(1.0);
        let step = elapsed / steps;
        let matrix = M4(frame.model);
        let mut now = Frame {
            time: frame.time - elapsed,
            step,
            previous_step: step,
            cursor: frame.cursor,
            view_projection: M4(frame.projection),
            matrix,
            layer_origin: matrix.origin(),
            time_of_day: frame.time_of_day,
            spectrum: frame.spectrum,
            camera_eye: V3(frame.eye),
            scene_size: self.template.scene.size,
            handles: Rc::clone(&frame.handles),
            frametime: Some(frame.frametime),
            scene_index: frame.scene_frame,
        };
        for (field, base, track) in &self.template.tracks {
            let value = track.eval_vec3(frame.time, base.0);
            state
                .instance
                .set(field, V3(value), self.template.scene.hdr);
        }
        for command in &state.commands {
            if let ParticleCommand::Set(field, value) = command {
                state
                    .instance
                    .set(field, V3(*value), self.template.scene.hdr);
            }
        }
        let system = state.system.get_or_insert_with(|| {
            let config = Rc::clone(&self.template.config);
            return System::new(config, &state.instance, &now, &mut state.rng);
        });
        system.set_instance(&state.instance);
        for command in state.commands.drain(..) {
            match command {
                ParticleCommand::Play => system.play(),
                ParticleCommand::Pause => system.pause(),
                ParticleCommand::Stop => system.stop(),
                ParticleCommand::Emit(count) => {
                    system.emit_particles(count, &now, &mut state.rng);
                }
                ParticleCommand::Set(..) => {}
            }
        }
        if step <= 0.0 {
            return;
        }
        for _ in 0..steps as usize {
            now.time += step;
            system.advance(step, &now, &mut state.rng);
        }
    }

    fn view(&self, frame: &ParticleFrame, config: &Config) -> View {
        let flat = M4(frame.projection);
        return View {
            projection: if config.flags & PERSPECTIVE != 0 {
                pushed_projection(&flat, self.fov)
            } else {
                flat
            },
            eye: V3(frame.eye),
            right: V3(frame.view_right),
            up: V3(frame.view_up),
            forward: V3(frame.view_forward),
        };
    }

    fn build(&self, state: &mut State, frame: &ParticleFrame) {
        let State {
            system,
            quads,
            vertices,
            nodes,
            draws,
            ..
        } = state;
        quads.clear();
        vertices.clear();
        draws.clear();
        for custom in nodes.iter_mut().flat_map(|node| &mut node.customs) {
            custom.clear();
        }
        let Some(system) = system else {
            return;
        };
        let looks: Vec<(View, Tint)> = self
            .template
            .nodes
            .iter()
            .map(|(config, material)| {
                let tint = Tint {
                    color: V3(frame.color) * material.tint * self.brightness,
                    alpha: frame.alpha * material.alpha,
                    user_colors: material.user_colors,
                };
                return (self.view(frame, config), tint);
            })
            .collect();
        system.visit(&M4::IDENTITY, &mut |system, model| {
            if system.live_count() == 0 {
                return;
            }
            let node = system.config().index;
            let material = &self.template.nodes[node].1;
            let (view, tint) = &looks[node];
            for (index, renderer) in system.config().renderers.iter().enumerate() {
                if let Some(shader) = &material.shaders[index] {
                    let first = vertices.len() as u32;
                    push_vertices(vertices, system, tint);
                    let range = first..vertices.len() as u32;
                    if !range.is_empty() {
                        let buffers = &mut nodes[node].customs[index];
                        let offsets = buffers.add(shader, renderer, model, view, frame.time);
                        draws.push(Draw {
                            node,
                            custom: Some((index, offsets)),
                            range,
                        });
                    }
                    continue;
                }
                let first = quads.len() as u32;
                quads::push(quads, system, renderer, model, view, &material.sheet, tint);
                let last = quads.len() as u32;
                match draws.last_mut() {
                    _ if first == last => {}
                    Some(draw) if draw.node == node && draw.custom.is_none() => {
                        draw.range.end = last;
                    }
                    _ => draws.push(Draw {
                        node,
                        custom: None,
                        range: first..last,
                    }),
                }
            }
        });
    }

    fn write_uniforms(&self, gpu: &GpuContext, state: &mut State, frame: &ParticleFrame) {
        let with = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
        for (buffers, (config, material)) in state.nodes.iter_mut().zip(&self.template.nodes) {
            let uniforms = Uniforms {
                projection: self.view(frame, config).projection.0,
                view_right: with(frame.view_right, material.channels),
                view_up: with(frame.view_up, material.normals),
                look: [material.refraction, material.overbright, 0.0, 0.0],
                cutout: material.cutout,
            };
            if buffers.written != Some(uniforms) {
                gpu.queue()
                    .write_buffer(&buffers.uniforms, 0, as_bytes(&[uniforms]));
                buffers.written = Some(uniforms);
            }
            for (custom, shader) in buffers.customs.iter_mut().zip(&material.shaders) {
                if let Some(shader) = shader {
                    custom.upload(gpu, shader);
                }
            }
        }
    }

    pub fn record_draw(&self, pass: &mut wgpu::RenderPass) {
        let state = self.state.borrow();
        for draw in &state.draws {
            let material = &self.template.nodes[draw.node].1;
            let buffers = &state.nodes[draw.node];
            if let Some((index, offsets)) = draw.custom {
                if let (Some(shader), Some(vertices)) =
                    (&material.shaders[index], &state.vertex_buffer)
                {
                    let range = draw.range.clone();
                    buffers.customs[index].draw(pass, shader, offsets, vertices, range);
                }
            } else if let Some(quads) = &state.quad_buffer {
                pass.set_pipeline(&material.pipeline);
                pass.set_bind_group(0, &buffers.group, &[]);
                pass.set_vertex_buffer(0, quads.slice(..));
                pass.draw(0..6, draw.range.clone());
            }
        }
    }
}

fn upload<T: Copy>(gpu: &GpuContext, buffer: &mut Option<wgpu::Buffer>, items: &[T]) {
    let bytes = as_bytes(items);
    if bytes.is_empty() {
        return;
    }
    let limit = gpu.device().limits().max_buffer_size;
    let needed = bytes.len() as u64;
    let target = match buffer {
        Some(buffer) if buffer.size() >= needed => buffer,
        _ => buffer.insert(gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("we-particle-vertices"),
            size: needed.next_power_of_two().min(limit).max(needed),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })),
    };
    gpu.queue().write_buffer(target, 0, bytes);
}
