// Count actual scene rendering commands in tests, rather than timing the machine or estimating from object counts.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Work {
    draws: usize,
    writes: usize,
    allocations: usize,
}

#[cfg(test)]
std::thread_local! { static WORK: std::cell::Cell<Work> = std::cell::Cell::new(Work::default()); }

macro_rules! meter {
    ($field:ident) => {
        #[cfg(test)]
        crate::render::WORK.with(|stamp| {
            let mut work = stamp.get();
            work.$field += 1;
            stamp.set(work);
        });
    };
}

pub mod gpu;

mod dust;
mod layer;
mod library;
mod post;
mod shade;
mod still;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use glam::{DVec3, EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};

use crate::board::{Board, Hit};
use crate::chance::{noise, passed};
use crate::document::{Content, Document, General, Object, Playlist};
use crate::files::Files;
use crate::particles::Outside;
use crate::render::dust::Dust;
use crate::render::gpu::{Gpu, Picture};
use crate::render::layer::Layer;
pub use crate::render::library::{Film, Host, Plain};
use crate::render::library::{Library, Stage};
use crate::render::post::Bloom;
use crate::render::shade::Frame;
pub use crate::render::still::{MAX_STILL_SECONDS, Still};
use crate::script::Scripts;
use crate::spectrum::Levels;
use crate::value::Data;

const LARGEST_GRIP: f32 = 0.4;
const DEPTH: f32 = 20_000.0;
const MAX_PARENTS: usize = 64;
const SHAKE_REACH: f32 = 0.01;
const SPARE_DETAIL: u32 = 5;
/// The clock of the shaders starts again after these seconds: as `f32` it would go in steps after a few days. Almost
/// nothing jumps then: they are 2260 turns of a circle, and a whole number of times any pace in steps of 0.005.
const CLOCK_TURN: f64 = 14_200.0;
// A layer may show what another one has drawn in the frame before, so changes take a few frames to come through.
const SETTLED: u32 = 3;

struct Targets {
    scene: Picture,
    backdrop: Picture,
}

enum Node {
    Layer(Box<Layer>),
    Dust(Box<Dust>),
}

impl Node {
    fn layer(&self) -> Option<&Layer> {
        return if let Self::Layer(layer) = self { Some(layer) } else { None };
    }

    fn reads_frame(&self) -> bool {
        return match self {
            Self::Layer(layer) => layer.reads_frame(),
            Self::Dust(dust) => dust.reads_frame(),
        };
    }

    fn release(&mut self) {
        match self {
            Self::Layer(layer) => layer.release(),
            Self::Dust(dust) => dust.release(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub object: usize,
    pub files: Vec<String>,
    pub volume: f32,
    pub playlist: Playlist,
    pub pause: (f32, f32),
    pub playing: bool,
}

// What a frame was made of, apart from the numbers and pictures its painters keep an eye on themselves.
#[derive(PartialEq)]
struct Recipe {
    painters: Vec<u64>,
    clear: DVec3,
    bloom: Option<Bloom>,
}

pub struct Renderer {
    library: Library,
    scripts: Option<Scripts>,
    started: bool,
    board: Rc<RefCell<Board>>,
    nodes: BTreeMap<usize, Option<Node>>,
    node_order: Vec<usize>,
    node_revision: Option<u64>,
    targets: Option<Targets>,
    recipe: Option<Recipe>,
    calm: u32,
    fresh: Cell<bool>,
    camera: Vec2,
    pointer_last: Vec2,
}

fn open<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    target: &Picture,
    clear: Option<wgpu::Color>,
) -> wgpu::RenderPass<'e> {
    let load = clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear);
    return encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("layer"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })],
            ..wgpu::RenderPassDescriptor::default()
        })
        .forget_lifetime();
}

fn copy(encoder: &mut wgpu::CommandEncoder, source: &Picture, target: &Picture) {
    let (from, to) = (&source.texture, &target.texture);
    if from.format() != to.format() || from.size() != to.size() {
        return;
    }
    encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), from.size());
}

fn projection(size: Vec2, zoom: f32) -> Mat4 {
    let scale = (Vec2::splat(2.0 * zoom.max(0.01)) / size).extend(-0.5 / DEPTH);
    let center = (size / 2.0).extend(DEPTH);
    return Mat4::from_scale(scale) * Mat4::from_translation(-center);
}

fn perspective(size: Vec2, fov: f32) -> Mat4 {
    let zoom = 1.0 / (fov.to_radians() / 2.0).tan();
    let distance = size.y / 2.0 * zoom;
    let (near, far) = (1.0, DEPTH * 10.0);
    let depth = far / (near - far);
    let lens = Mat4::from_cols(
        Vec4::new(zoom * size.y / size.x, 0.0, 0.0, 0.0),
        Vec4::new(0.0, zoom, 0.0, 0.0),
        Vec4::new(0.0, 0.0, depth, -1.0),
        Vec4::new(0.0, 0.0, depth * near, 0.0),
    );
    return lens * Mat4::from_translation(-(size / 2.0).extend(distance));
}

fn local(object: &Object) -> Mat4 {
    let turn = Quat::from_euler(EulerRot::ZYX, object.angles.z, object.angles.y, object.angles.x);
    return Mat4::from_scale_rotation_translation(object.scale, turn, object.origin);
}

fn parallax(general: &General, top: &Object, camera: Vec2) -> Vec3 {
    if !general.parallax {
        return Vec3::ZERO;
    }
    let look = (Vec2::splat(0.5) - camera) * Vec2::new(1.0, -1.0) * general.size * general.parallax_mouse;
    let away = top.origin.truncate() - general.size / 2.0 + look;
    return (away * top.parallax * general.parallax_amount).extend(0.0);
}

#[allow(clippy::cast_possible_truncation)]
fn shader_time(clock: f64) -> f32 {
    return (clock % CLOCK_TURN) as f32;
}

fn shake(general: &General, clock: f64) -> Vec3 {
    if !general.shake {
        return Vec3::ZERO;
    }
    let pace = general.shake_speed * 0.5;
    let wave = |channel: u64| {
        let slow = noise(Vec3::new(passed(clock, pace), 0.5, 0.5), channel);
        let quick = noise(Vec3::new(passed(clock, pace * 3.0), 0.5, 0.5), channel + 2);
        return slow + quick * 0.3 * general.shake_roughness;
    };
    return Vec3::new(wave(11), wave(12), 0.0) * general.shake_amplitude * general.size.y * SHAKE_REACH;
}

impl Renderer {
    pub fn new(gpu: Rc<Gpu>, files: Files, document: Document, host: Rc<dyn Host>) -> Self {
        let mut board = Board::new(document);
        board.names = files.names().map(|name| name.replace('\\', "/").to_ascii_lowercase()).collect();
        let library = Library::new(gpu, files, &board.document, host);
        let mut renderer = Self {
            library,
            scripts: None,
            started: false,
            board: Rc::new(RefCell::new(board)),
            nodes: BTreeMap::new(),
            node_order: Vec::new(),
            node_revision: None,
            targets: None,
            recipe: None,
            calm: 0,
            fresh: Cell::new(false),
            camera: Vec2::splat(0.5),
            pointer_last: Vec2::splat(0.5),
        };
        renderer.grow();
        return renderer;
    }

    pub fn problems(&self) -> Vec<String> {
        let mut problems = self.library.problems();
        problems.extend(self.board.borrow().notes.iter().cloned());
        return problems;
    }

    pub fn size(&self) -> [f32; 2] {
        return self.library.scene_size().to_array();
    }

    pub fn set_property(&mut self, name: &str, data: &Data) {
        self.board.borrow_mut().set_property(name, data);
    }

    pub fn point(&mut self, pointer: [f32; 2], pressed: bool) {
        let mut board = self.board.borrow_mut();
        board.pointer = Vec2::from_array(pointer).clamp(Vec2::ZERO, Vec2::ONE);
        board.pressed = pressed;
    }

    // Whether anything in the scene moves to the sound of the computer.
    pub fn listens(&self) -> bool {
        let dust = |node: &Option<Node>| matches!(node, Some(Node::Dust(dust)) if dust.listens());
        return self.library.listens() || self.board.borrow().listens || self.nodes.values().any(dust);
    }

    pub fn hear(&mut self, levels: &Levels) {
        self.board.borrow_mut().levels = *levels;
    }

    pub fn sounds(&self) -> Vec<Sound> {
        let board = self.board.borrow();
        let sound = |index: usize| {
            let Content::Sound(sound) = &board.document.objects[index].content else { return None };
            return Some(Sound {
                object: index,
                files: sound.files.clone(),
                volume: sound.volume,
                playlist: sound.playlist,
                pause: sound.pause,
                playing: sound.playing && self.world(&board.document, index).1,
            });
        };
        return board.document.order.iter().filter_map(|index| sound(*index)).collect();
    }

    pub fn file(&self, name: &str) -> Option<Vec<u8>> {
        return self.library.files().bytes(name).map(std::borrow::Cow::into_owned);
    }

    fn grow(&mut self) {
        let mut board = self.board.borrow_mut();
        let document = &mut board.document;
        if self.node_revision.replace(document.objects.revision) == Some(document.objects.revision) {
            return;
        }
        let previous = self.nodes.len();
        self.nodes.retain(|index, _| document.objects.get(*index).is_some());
        if self.nodes.len() < previous {
            self.library.release_unused();
        }
        let wanted: BTreeSet<i64> =
            document.objects.iter().flat_map(|object| object.dependencies.iter().copied()).collect();
        self.node_order = document.objects.entries().map(|(index, _)| index).collect();
        for &index in &self.node_order {
            let object = &document.objects[index];
            let referenced = wanted.contains(&object.id);
            if let Some(node) = self.nodes.get_mut(&index) {
                if let Some(Node::Layer(layer)) = node
                    && let Err(error) = layer.set_reference(&self.library, object, referenced)
                {
                    self.library.report(&error.to_string());
                }
                continue;
            }
            let layer = |layer: Layer| Some(Node::Layer(Box::new(layer)));
            let node = match &object.content {
                Content::Image(image) => Layer::image(&self.library, object, image, referenced).map(layer),
                Content::Text(text) => Layer::text(&self.library, object, text, referenced).map(layer),
                Content::Particles(particles) => {
                    Dust::new(&self.library, particles, index as u64 + 1).map(|dust| Some(Node::Dust(Box::new(dust))))
                }
                _ => Ok(None),
            };
            let node = node.unwrap_or_else(|error| {
                self.library.report(&format!("“{}” is left out: {error}", object.name));
                return None;
            });
            if let Some(layer) = node.as_ref().and_then(Node::layer) {
                let object = &mut document.objects[index];
                object.size = layer.inner;
                if let Content::Image(image) = &mut object.content {
                    layer.describe(image);
                }
            }
            self.nodes.insert(index, node);
        }
    }

    fn world(&self, document: &Document, index: usize) -> (Mat4, bool) {
        let object = &document.objects[index];
        let (mut matrix, mut visible) = (local(object), object.visible);
        let mut below = object;
        for _ in 0..MAX_PARENTS {
            let found = below.parent.and_then(|id| document.position(id)).filter(|found| *found != index);
            let Some(found) = found else { break };
            let above = &document.objects[found];
            let anchor = below.attachment.as_deref().and_then(|name| {
                return self.nodes.get(&found)?.as_ref().and_then(Node::layer)?.anchor(name);
            });
            matrix = local(above) * anchor.unwrap_or(Mat4::IDENTITY) * matrix;
            visible &= above.visible;
            below = above;
        }
        let shift = parallax(&document.general, below, self.camera);
        return (Mat4::from_translation(shift) * matrix, visible);
    }

    fn follow(&mut self, seconds: f32) {
        let board = self.board.borrow();
        let delay = board.document.general.parallax_delay.max(1e-3);
        self.camera += (board.pointer - self.camera) * (1.0 - (-seconds / delay).exp());
    }

    // The part of the picture under the pointer that takes clicks: left, top, right and bottom, as fractions of it.
    // A layer that covers most of the scene is not one, or nothing else on the desktop could be clicked.
    pub fn grip(&self) -> Option<[f32; 4]> {
        let board = self.board.borrow();
        let size = board.document.general.size;
        let bounds = |hit: &Hit| {
            let object = board.document.objects.get(hit.object)?;
            let layer = self.nodes.get(&hit.object)?.as_ref().and_then(Node::layer)?;
            let place = self.world(&board.document, hit.object).0 * layer.place(object);
            let corner = |x: f32, y: f32| place.transform_point3((layer.inner / 2.0 * Vec2::new(x, y)).extend(0.0));
            let corners = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(-1.0, 1.0), corner(1.0, 1.0)];
            let corners = corners.map(|corner| corner.truncate() / size);
            let low = corners.into_iter().fold(Vec2::INFINITY, Vec2::min).max(Vec2::ZERO);
            let high = corners.into_iter().fold(Vec2::NEG_INFINITY, Vec2::max).min(Vec2::ONE);
            return Some([low.x, 1.0 - high.y, high.x, 1.0 - low.y]);
        };
        let area = |[left, top, right, bottom]: &[f32; 4]| (right - left) * (bottom - top);
        let small = board.hits.iter().filter_map(bounds).filter(|bounds| area(bounds) < LARGEST_GRIP);
        return small.min_by(|left, right| area(left).total_cmp(&area(right)));
    }

    fn touch(&self, board: &Board) -> Vec<Hit> {
        let pointer = board.pointer_place().extend(0.0);
        let hit = |index: usize| {
            let object = board.document.objects.get(index).filter(|object| object.solid)?;
            let layer = self.nodes.get(&index)?.as_ref().and_then(Node::layer)?;
            let (world, visible) = self.world(&board.document, index);
            let place = (world * layer.place(object)).inverse().transform_point3(pointer);
            let inside = place.truncate().abs().cmple(layer.inner / 2.0).all();
            return (visible && inside).then_some(Hit { object: index, place });
        };
        return board.watched.iter().filter_map(|index| hit(*index)).collect();
    }

    fn run_scripts(&mut self) {
        if !std::mem::replace(&mut self.started, true) {
            self.scripts = Scripts::start(&self.board).unwrap_or_else(|error| {
                self.library.report(&format!("the scripts are left out: {error}"));
                return None;
            });
        }
        if let Some(scripts) = &mut self.scripts {
            scripts.frame(self.library.daytime());
        }
    }

    pub fn advance(&mut self, seconds: f32) {
        self.follow(seconds);
        let mut board = self.board.borrow_mut();
        board.clock += f64::from(seconds);
        board.step = seconds;
        board.document.advance(seconds);
        let hits = self.touch(&board);
        board.hits = hits;
        drop(board);
        self.run_scripts();
        self.grow();
        let mut board = self.board.borrow_mut();
        let (pointer, levels, clock) = (board.pointer_place().extend(0.0), board.levels, board.clock);
        for &index in &self.node_order {
            let (world, visible) = self.world(&board.document, index);
            let object = &mut board.document.objects[index];
            match (self.nodes.get_mut(&index).and_then(Option::as_mut), &object.content) {
                (Some(Node::Layer(layer)), _) if visible || layer.referenced || layer.hidden_needs_sync(object) => {
                    layer.sync(&self.library, object, world, seconds);
                    if visible || layer.referenced {
                        layer.sample_films(&self.library, clock);
                    }
                    object.size = layer.inner;
                    object.effects.iter_mut().for_each(|effect| effect.changed = false);
                }
                (Some(Node::Dust(dust)), Content::Particles(particles)) if visible => {
                    let place = world.inverse().transform_point3(pointer);
                    let pointer = if place.is_finite() { place } else { Vec3::ZERO };
                    dust.advance(seconds, particles, &Outside { pointer, levels });
                    dust.sample_films(&self.library, clock);
                }
                _ => {}
            }
        }
    }

    fn lights(&self, document: &Document) -> Vec<(Vec4, Vec4)> {
        let light = |index: usize, object: &Object| {
            let Content::Light(light) = &object.content else { return None };
            let (world, visible) = self.world(document, index);
            let strength = if visible { light.intensity } else { 0.0 };
            let color = (light.color * strength).extend(light.exponent);
            return Some((world.w_axis.truncate().extend(light.radius), color));
        };
        return document.objects.entries().filter_map(|(index, object)| light(index, object)).collect();
    }

    fn frame(&self, board: &Board, screen: Vec2) -> Frame {
        let general = &board.document.general;
        let moved = Mat4::from_translation(shake(general, board.clock));
        return Frame {
            time: shader_time(board.clock),
            step: board.step,
            daytime: self.library.daytime(),
            pointer: board.pointer,
            pointer_last: self.pointer_last,
            parallax: if general.parallax {
                (self.camera - 0.5) * general.parallax_mouse + 0.5
            } else {
                Vec2::splat(0.5)
            },
            screen,
            view_projection: projection(general.size, general.zoom) * moved,
            perspective: perspective(general.size, general.fov) * moved,
            eye: (general.size / 2.0).extend(DEPTH),
            ambient: general.ambient,
            skylight: general.skylight,
            lights: self.lights(&board.document),
            spectrum: board.levels,
        };
    }

    fn targets(&mut self, width: u32, height: u32) -> Targets {
        let fits = |targets: &Targets| {
            return targets.scene.texture.width() == width && targets.scene.texture.height() == height;
        };
        return self.targets.take().filter(fits).unwrap_or_else(|| {
            self.nodes.values_mut().flatten().for_each(Node::release);
            self.recipe = None;
            let target = || self.library.gpu().target(width, height, self.library.format());
            return Targets { scene: target(), backdrop: target() };
        });
    }

    pub fn draw(&mut self, target: &wgpu::TextureView, format: wgpu::TextureFormat, width: u32, height: u32) {
        self.paint(target, format, (width, height), true);
    }

    // Draws only what looks different from the last frame, and tells whether it did: a scene where nothing moves lets the
    // GPU rest.
    pub fn redraw(&mut self, target: &wgpu::TextureView, format: wgpu::TextureFormat, width: u32, height: u32) -> bool {
        return self.paint(target, format, (width, height), false);
    }

    fn paint(
        &mut self,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        always: bool,
    ) -> bool {
        let targets = self.targets(width, height);
        let shared = Rc::clone(&self.board);
        let mut board = shared.borrow_mut();
        board.screen = Vec2::from_array(targets.scene.size);
        let (frame, document) = (self.frame(&board, board.screen), &board.document);
        let general = &document.general;
        let clear = general.clear.unwrap_or(Vec3::ZERO).as_dvec3();
        let gpu = self.library.gpu_handle();
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("scene") });
        let stage = Stage {
            library: &self.library,
            frame: &frame,
            scene: &targets.scene,
            backdrop: &targets.backdrop,
            format: self.library.format(),
            limit: (width.max(height) * SPARE_DETAIL / 4).next_multiple_of(256),
            clear: Cell::new(Some(wgpu::Color { r: clear.x, g: clear.y, b: clear.z, a: 1.0 })),
            strokes: RefCell::default(),
            painters: RefCell::default(),
            moves: Cell::new(false),
            film: Cell::new(false),
            feedback: Cell::new(false),
        };
        self.fresh.set(false);
        for index in document.order.iter().copied() {
            let Some(mut node) = self.nodes.get_mut(&index).and_then(Option::take) else { continue };
            let (world, visible) = self.world(document, index);
            let needed = visible || node.layer().is_some_and(|layer| layer.referenced);
            if needed && node.reads_frame() && !self.fresh.replace(true) {
                stage.flush(&mut encoder);
                copy(&mut encoder, &targets.scene, &targets.backdrop);
            }
            let object = &document.objects[index];
            match (&mut node, &object.content) {
                (Node::Layer(layer), _) => {
                    let world = if layer.fullscreen() {
                        Mat4::from_translation((general.size / 2.0).extend(0.0))
                    } else {
                        world * layer.place(object)
                    };
                    let color = (object.color * object.brightness).extend(object.alpha);
                    let nodes = &self.nodes;
                    let others = |id: i64| {
                        let mut layers = nodes.values().flatten().filter_map(Node::layer);
                        return layers.find(|layer| layer.id == id).and_then(Layer::result);
                    };
                    layer.paint(&stage, &mut encoder, world, color, visible, &others);
                }
                (Node::Dust(dust), Content::Particles(particles)) if visible => {
                    dust.paint(&stage, world, &particles.tuning);
                }
                _ => {}
            }
            if visible {
                self.fresh.set(false);
            }
            self.nodes.insert(index, Some(node));
        }
        let bloom = general.bloom.then(|| Bloom {
            strength: general.bloom_strength,
            threshold: general.bloom_threshold,
            tint: general.bloom_tint.to_array(),
        });
        let recipe = Recipe { painters: stage.painters.take(), clear, bloom };
        let same = !stage.moves.get() && self.recipe.as_ref() == Some(&recipe);
        self.calm = if same { self.calm.saturating_add(1) } else { 0 };
        self.recipe = Some(recipe);
        let settle = if stage.film.get() && !stage.feedback.get() { 1 } else { SETTLED };
        let shows = always || self.calm < settle;
        if shows {
            stage.flush(&mut encoder);
            let mut post = self.library.post();
            if let Some(bloom) = bloom {
                post.bloom(&gpu, &mut encoder, &targets.scene, bloom);
            }
            post.show(&gpu, &mut encoder, &targets.scene, (target, format));
            drop(post);
            self.library.batch().send(&gpu);
            gpu.queue.submit([encoder.finish()]);
        } else {
            self.library.batch().clear();
        }
        self.targets = Some(targets);
        self.pointer_last = board.pointer;
        return shows;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::bundle;
    use crate::package::pack;

    // Long enough for a layer to give back the pictures it does not need while it rests.
    const CALM_FRAMES: usize = 320;
    const DRAG: &str = "let held = false, offset;
        export function cursorDown(event) { held = true; offset = thisLayer.origin.subtract(event.worldPosition); }
        export function cursorUp() { held = false; }
        export function cursorMove(event) { if (held) thisLayer.origin = event.worldPosition.add(offset); }";

    #[test]
    fn the_clock_of_the_shaders_stays_fine_after_weeks() {
        assert_eq!(shader_time(3.5).to_bits(), 3.5_f32.to_bits());
        let (late, frame) = (2_000_000.0, 1.0 / 120.0);
        assert!((shader_time(late + frame) - shader_time(late) - 1.0 / 120.0).abs() < 0.001);
        for pace in [0.05, 0.35, 1.0, 2.5] {
            let (before, after) = (CLOCK_TURN * pace, 0.0_f64);
            assert!((before.sin() - after.sin()).abs() < 0.01 && (before.cos() - after.cos()).abs() < 0.01, "{pace}");
            assert!((before - before.round()).abs() < 1e-6, "{pace}");
        }
    }

    #[test]
    fn a_pressed_layer_follows_the_pointer() {
        let Ok(gpu) = Gpu::open().map(Rc::new) else { return };
        let scene = json!({
            "general": { "clearcolor": "0 0 0", "orthogonalprojection": { "width": 1600, "height": 900 } },
            "objects": [{
                "id": 1, "image": "models/box.json", "size": "320 180", "color": "1 0 0",
                "origin": { "value": "400 450 0", "script": DRAG },
            }],
        });
        let vertex = "uniform mat4 g_ModelViewProjectionMatrix; attribute vec3 a_Position;
            void main() { gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix); }";
        let fragment = "uniform vec3 g_Color; void main() { gl_FragColor = vec4(g_Color, 1.0); }";
        let files: [(&str, &str); 5] = [
            ("scene.json", &scene.to_string()),
            ("models/box.json", r#"{"material":"materials/box.json","solidlayer":true}"#),
            ("materials/box.json", r#"{"passes":[{"shader":"box","blending":"normal","cullmode":"nocull"}]}"#),
            ("shaders/box.vert", vertex),
            ("shaders/box.frag", fragment),
        ];
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("box.pkg");
        let files = files.map(|(name, text)| (name, text.as_bytes()));
        std::fs::write(&path, pack(&files).expect("pack")).expect("write");
        let opened = bundle::load(&path, None).expect("load");
        let mut renderer = opened.renderer(Rc::clone(&gpu), Rc::new(Plain), &std::collections::BTreeMap::new());
        let step = |renderer: &mut Renderer, place: [f32; 2], pressed: bool| {
            renderer.point(place, pressed);
            renderer.advance(1.0 / 30.0);
        };
        step(&mut renderer, [0.8, 0.8], false);
        assert_eq!(renderer.grip(), None, "nothing answers there");
        step(&mut renderer, [0.25, 0.5], false);
        let grip = renderer.grip().expect("the box answers");
        assert!(grip.iter().zip([0.15, 0.4, 0.35, 0.6]).all(|(have, want)| (have - want).abs() < 1e-3), "{grip:?}");
        for (place, pressed) in [([0.25, 0.5], true), ([0.5, 0.4], true), ([0.7, 0.3], true), ([0.7, 0.3], false)] {
            step(&mut renderer, place, pressed);
        }
        step(&mut renderer, [0.1, 0.9], false);
        let still = renderer.still(&gpu, 0.0, 160).expect("still");
        let red = |x: usize, y: usize| still.pixels[(y * 160 + x) * 4] > 200;
        assert!(red(112, 27) && !red(40, 45), "the box moved and stayed: {:?}", renderer.problems());
    }

    const VERTEX: &str = "uniform mat4 g_ModelViewProjectionMatrix; attribute vec3 a_Position;
        attribute vec2 a_TexCoord; varying vec2 v_Place;
        void main() { gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix); v_Place = a_TexCoord; }";
    const TINT: &str = "uniform sampler2D g_Texture0; varying vec2 v_Place;
        uniform vec3 u_Tint; // {\"material\":\"tint\",\"type\":\"color\",\"default\":\"1 1 1\"}
        void main() { gl_FragColor = vec4(texSample2D(g_Texture0, v_Place).rgb * u_Tint, 1.0); }";

    fn generated_scene(gpu: &Rc<Gpu>, state: &mut u32, moving: bool) -> (Renderer, usize) {
        use crate::package::Package;
        let mut next = || {
            *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *state >> 16
        };
        let count = 2 + next() as usize % 5;
        let mut objects = Vec::new();
        for index in 0..count {
            let at = format!("{} {} 0", next() % 54 + 5, next() % 26 + 3);
            let mut item = json!({"id":index+1, "image":"box.json", "size":"8 8", "origin":at});
            if moving && index == 0 {
                item["alpha"] = json!({"value":1, "animation":{"c0":[{"frame":0,"value":0.1},{"frame":9,"value":1}],
                    "options":{"fps":1,"length":10,"mode":"loop"}}});
                item["brightness"] = json!({"value":1,"script":"export function update(v){return 1;}"});
                item["effects"] = json!([{"file":"effect.json"}]);
            }
            objects.push(item);
        }
        if moving {
            objects.push(json!({"id":91,"particle":"dust.json","origin":"32 16 0"}));
        }
        let root = json!({"general":{"orthogonalprojection":{"width":64,"height":32}},"objects":objects});
        let dust = r#"{"material":"m.json","maxcount":6,"emitter":[{"name":"sphererandom","rate":1}],"initializer":[{"name":"lifetimerandom","min":1,"max":2}]}"#;
        let doc = Document::parse(&root);
        let entries = [
            ("dust.json", dust),
            ("box.json", r#"{"material":"m.json","solidlayer":true}"#),
            ("effect.json", r#"{"passes":[{"material":"m.json"}]}"#),
            ("m.json", r#"{"passes":[{"shader":"box","textures":["$white"],"blending":"normal"}]}"#),
            ("materials/util/effectpassthrough.json", r#"{"passes":[{"shader":"box"}]}"#),
            ("shaders/box.vert", VERTEX),
            ("shaders/box.frag", "uniform vec4 g_Color4; void main(){gl_FragColor=g_Color4;}"),
        ]
        .map(|(name, data)| (name, data.as_bytes()));
        let files = Files::new(Package::parse(pack(&entries).unwrap()).unwrap(), None);
        (Renderer::new(Rc::clone(gpu), files, doc, Rc::new(Plain)), objects.len())
    }

    #[test]
    fn hidden_layer_tracks_a_dependency_created_and_removed_by_script() {
        let Ok(gpu) = Gpu::open().map(Rc::new) else {
            eprintln!("SKIP: no GPU adapter");
            return;
        };
        let (mut scene, _) = generated_scene(&gpu, &mut 12, false);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = gpu.target(64, 32, format);
        scene.board.borrow_mut().document.objects[0].visible = false;
        let sample = |scene: &mut Renderer| {
            scene.advance(1.0 / 30.0);
            scene.draw(&target.view, format, 64, 32);
            scene.nodes[&0].as_ref().unwrap().layer().unwrap().result().is_some()
        };
        assert!(!sample(&mut scene));
        let id = scene.board.borrow().document.objects[0].id;
        let consumer = scene.board.borrow_mut().document.create(&json!({"dependencies":[id]})).unwrap();
        assert!(sample(&mut scene), "a new consumer needs its hidden source rendered into a picture");
        assert!(scene.board.borrow_mut().document.remove(consumer));
        assert!(!sample(&mut scene), "the last consumer left; the hidden source no longer needs a picture");
        assert!(scene.problems().is_empty(), "{:?}", scene.problems());
        eprintln!("ran GPU runtime dependency regression");
    }

    #[test]
    fn seeded_scenes_spend_only_bounded_work_through_a_simulated_hour() {
        let seed = std::env::var("LIVEWALL_QA_SEED").map_or(17_734_u32, |s| s.parse().expect("u32 seed"));
        eprintln!("LIVEWALL_QA_SEED={seed}");
        let Ok(gpu) = Gpu::open().map(Rc::new) else {
            eprintln!("SKIP: no GPU adapter");
            return;
        };
        let mut state = seed;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let targets = [(64, 32), (96, 48)].map(|(w, h)| (gpu.target(w, h, format), w, h));
        for moving in [false, true] {
            let (mut scene, count) = generated_scene(&gpu, &mut state, moving);
            let weak = Rc::downgrade(&scene.board);
            let mut elapsed = 0;
            let mut intervals = 0;
            let mut frames = 0;
            while elapsed < 3600 {
                // A suspended player sends no tick; resume must not inject time spent asleep.
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                intervals += 1;
                if state >> 29 == 0 {
                    assert_eq!(scene.board.borrow().clock.to_bits(), f64::from(elapsed).to_bits());
                    continue;
                }
                scene.advance(1.0);
                elapsed += 1;
                let board = scene.board.borrow();
                assert_eq!(board.clock.to_bits(), f64::from(elapsed).to_bits());
                assert!(board.document.objects.iter().all(|obj| obj.origin.is_finite()
                    && obj.size.is_finite()
                    && obj.alpha.is_finite()
                    && obj.brightness.is_finite()));
                assert_eq!((scene.nodes.len(), scene.node_order.len()), (count, count));
                drop(board);
                if elapsed % 97 != 0 {
                    continue;
                }
                let index = usize::from(elapsed >= 1800);
                let (target, w, h) = &targets[index];
                WORK.with(|v| v.set(Work::default()));
                let drawn = scene.redraw(&target.view, format, *w, *h);
                let work = WORK.with(Cell::get);
                assert!(
                    work.draws <= 5 * count + 6 && work.writes <= 4 * count + 8 && work.allocations <= 6 * count + 20,
                    "seed={seed}, moving={moving}, t={elapsed}, {work:?}"
                );
                if !moving && ((600..1800).contains(&elapsed) || elapsed >= 2400) {
                    assert!(!drawn, "static scene submitted a frame at {elapsed}");
                    assert_eq!(work, Work::default(), "seed={seed}, idle t={elapsed}");
                }
                frames += usize::from(drawn);
            }
            assert!(intervals > elapsed && frames >= 2, "seed={seed}, frames={frames}");
            assert!(scene.problems().is_empty(), "{:?}", scene.problems());
            drop(scene);
            assert!(weak.upgrade().is_none(), "scene retained after teardown");
            gpu.wait().unwrap();
        }
        eprintln!("ran GPU scene budgets and two simulated hours");
    }

    #[test]
    fn a_scene_rests_until_something_changes() {
        let Ok(gpu) = Gpu::open().map(Rc::new) else { return };
        let tint = |name: &str, value: &str| {
            let pass = json!({ "constantshadervalues": { "tint": { "user": name, "value": value } } });
            return json!({ "file": "effects/tint.json", "passes": [pass] });
        };
        let scene = json!({
            "general": { "orthogonalprojection": { "width": 320, "height": 180 } },
            "objects": [{
                "id": 1, "image": "models/box.json", "size": "320 180", "origin": "160 90 0",
                "effects": [tint("first", "1 0.5 1"), tint("second", "0.5 1 1"), tint("third", "1 1 1")],
            }],
        });
        let files: [(&str, &str); 8] = [
            ("scene.json", &scene.to_string()),
            ("models/box.json", r#"{"material":"materials/box.json","solidlayer":true}"#),
            ("materials/box.json", r#"{"passes":[{"shader":"box","blending":"normal"}]}"#),
            ("materials/tint.json", r#"{"passes":[{"shader":"tint"}]}"#),
            ("materials/util/effectpassthrough.json", r#"{"passes":[{"shader":"tint"}]}"#),
            ("effects/tint.json", r#"{"passes":[{"material":"materials/tint.json"}]}"#),
            ("shaders/box.frag", "void main() { gl_FragColor = vec4(1.0); }"),
            ("shaders/tint.frag", TINT),
        ];
        let mut files = files.map(|(name, text)| (name, text.as_bytes())).to_vec();
        files.extend([("shaders/box.vert", VERTEX.as_bytes()), ("shaders/tint.vert", VERTEX.as_bytes())]);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tints.pkg");
        std::fs::write(&path, pack(&files).expect("pack")).expect("write");
        let opened = bundle::load(&path, None).expect("load");
        let mut renderer = opened.renderer(Rc::clone(&gpu), Rc::new(Plain), &std::collections::BTreeMap::new());
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = gpu.target(160, 90, format);
        let mut show = |change: Option<(&str, Vec3)>, expected: [u8; 3]| {
            if let Some((name, color)) = change {
                renderer.set_property(name, &Data::Vector(color.extend(0.0), 3));
            }
            let drawn: Vec<bool> = (0..CALM_FRAMES)
                .map(|_| {
                    renderer.advance(1.0 / 30.0);
                    return renderer.redraw(&target.view, format, 160, 90);
                })
                .collect();
            assert!(drawn[0], "a change is seen at once");
            assert!(!drawn[10] && !drawn[CALM_FRAMES - 1], "then nothing is drawn");
            let still = renderer.still(&gpu, 0.0, 160).expect("still");
            let near = |have: &u8, want: &u8| have.abs_diff(*want) <= 1;
            let pixel = &still.pixels[(45 * 160 + 80) * 4..][..3];
            assert!(pixel.iter().zip(&expected).all(|(have, want)| near(have, want)), "{pixel:?} {expected:?}");
        };
        show(None, [128, 128, 255]);
        show(Some(("third", Vec3::new(1.0, 1.0, 0.2))), [128, 128, 51]);
        show(Some(("second", Vec3::ONE)), [255, 128, 51]);
        show(Some(("first", Vec3::new(0.0, 1.0, 1.0))), [0, 255, 51]);
        show(Some(("third", Vec3::ONE)), [0, 255, 255]);
        assert_eq!(renderer.problems(), Vec::<String>::new());
    }

    #[derive(Clone, Default)]
    struct TestFilm {
        polls: Rc<Cell<usize>>,
        supply: Rc<Cell<bool>>,
    }

    impl Host for TestFilm {
        fn film(&self, bytes: &[u8]) -> Option<Box<dyn Film>> {
            (bytes == b"ftyp").then(|| Box::new(self.clone()) as Box<dyn Film>)
        }
    }

    impl Film for TestFilm {
        fn size(&self) -> (u32, u32) {
            (2, 2)
        }
        fn frame(&mut self, _: f64, show: &mut dyn FnMut(&[u8], u32)) {
            self.polls.set(self.polls.get() + 1);
            if self.supply.get() {
                show(&[255; 16], 8);
            }
        }
    }

    #[test]
    fn embedded_film_demand_coalesces_before_a_still_and_rests_without_new_samples() {
        let Ok(gpu) = Gpu::open().map(Rc::new) else {
            eprintln!("no graphics adapter: film rendering was not exercised");
            return;
        };
        let film = TestFilm::default();
        film.supply.set(true);
        let scene = json!({"general":{"orthogonalprojection":{"width":64,"height":64}},"objects":[
            {"id":1,"image":"model.json","origin":"32 32 0","size":"64 64","visible":{"user":"shown","value":true}}
        ]})
        .to_string();
        let texture = [
            b"TEXV0005\0TEXI0001\0".to_vec(),
            [0_i32, 34, 2, 2, 2, 1, 0].into_iter().flat_map(i32::to_le_bytes).collect(),
            b"TEXB0003\0".to_vec(),
            [1_i32, -1, 1, 2, 2, 0, 0, 4].into_iter().flat_map(i32::to_le_bytes).collect(),
            b"ftyp".to_vec(),
        ]
        .concat();
        let files: [(&str,&[u8]);6] = [
            ("scene.json",scene.as_bytes()),("model.json", br#"{"material":"material.json"}"#),
            ("material.json",br#"{"passes":[{"shader":"film","blending":"normal","textures":["movie"]}]}"#),
            ("shaders/film.vert",VERTEX.as_bytes()),("shaders/film.frag",b"uniform sampler2D g_Texture0; varying vec2 v_Place; void main(){gl_FragColor=texSample2D(g_Texture0,v_Place);}"),
            ("materials/movie.tex",&texture)];
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("film.pkg");
        std::fs::write(&path, pack(&files).expect("pack")).expect("write");
        let opened = bundle::load(&path, None).expect("load");
        let mut renderer = opened.renderer(Rc::clone(&gpu), Rc::new(film.clone()), &BTreeMap::new());
        for _ in 0..120 {
            renderer.advance(1.0 / 30.0);
        }
        assert_eq!(film.polls.get(), 120, "{:?}", renderer.problems());
        assert_eq!(renderer.library.pending_frames(), 1);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = gpu.target(64, 64, format);
        assert!(renderer.redraw(&target.view, format, 64, 64));
        assert_eq!(renderer.library.pending_frames(), 0);
        film.supply.set(false);
        renderer.advance(1.0 / 30.0);
        assert!(!renderer.redraw(&target.view, format, 64, 64), "an unchanged movie needs no GPU submit");
        film.supply.set(true);
        renderer.advance(1.0 / 30.0);
        assert!(renderer.redraw(&target.view, format, 64, 64), "a new decoded sample is shown");
        renderer.set_property("shown", &Data::Flag(false));
        let before = film.polls.get();
        for _ in 0..10 {
            renderer.advance(1.0 / 30.0);
        }
        assert_eq!(film.polls.get(), before, "a hidden movie must not reach the decoder");
        renderer.set_property("shown", &Data::Flag(true));
        renderer.advance(1.0 / 30.0);
        assert_eq!(film.polls.get(), before + 1);
        assert!(renderer.board.borrow_mut().document.remove(0));
        renderer.advance(1.0 / 30.0);
        assert!(renderer.nodes.is_empty());
        assert_eq!(renderer.library.pending_frames(), 0, "the deleted movie is not retained");
    }

    #[test]
    fn the_projection_covers_the_scene_from_corner_to_corner() {
        let size = Vec2::new(1920.0, 1080.0);
        let place = |x: f32, y: f32, zoom: f32| projection(size, zoom).project_point3(Vec3::new(x, y, 0.0));
        assert!(place(0.0, 0.0, 1.0).abs_diff_eq(Vec3::new(-1.0, -1.0, 0.5), 1e-5));
        assert!(place(1920.0, 1080.0, 1.0).abs_diff_eq(Vec3::new(1.0, 1.0, 0.5), 1e-5));
        assert!(place(960.0, 540.0, 2.0).abs_diff_eq(Vec3::new(0.0, 0.0, 0.5), 1e-5));
        assert!(place(1440.0, 540.0, 2.0).abs_diff_eq(Vec3::new(1.0, 0.0, 0.5), 1e-5));
    }

    #[test]
    fn both_cameras_agree_on_the_plane_of_the_scene() {
        let size = Vec2::new(1920.0, 1080.0);
        for (x, y) in [(0.0, 0.0), (1920.0, 1080.0), (300.0, 900.0)] {
            let place = Vec3::new(x, y, 0.0);
            let (flat, deep) =
                (projection(size, 1.0).project_point3(place), perspective(size, 50.0).project_point3(place));
            assert!(flat.truncate().abs_diff_eq(deep.truncate(), 1e-3), "{flat} {deep}");
        }
        let near = perspective(size, 50.0).project_point3(Vec3::new(1920.0, 540.0, 300.0));
        assert!(near.x > 1.0 && near.z < perspective(size, 50.0).project_point3(Vec3::ZERO).z);
    }

    #[test]
    fn near_layers_move_further_than_far_ones() {
        let document = Document::parse(&json!({
            "general": { "cameraparallax": true, "cameraparallaxamount": 0.5, "cameraparallaxmouseinfluence": 0.1 },
            "objects": [
                { "origin": "960 540 0", "parallaxDepth": "1 1" }, { "origin": "960 540 0", "parallaxDepth": "0.1 0.1" },
            ],
        }));
        let at = |index: usize, x: f32| parallax(&document.general, &document.objects[index], Vec2::new(x, 0.5));
        assert_eq!(at(0, 0.5), Vec3::ZERO);
        assert!(at(0, 1.0).x < at(1, 1.0).x && at(1, 1.0).x < 0.0);
        let still = General { parallax: false, ..document.general.clone() };
        assert_eq!(parallax(&still, &document.objects[0], Vec2::ZERO), Vec3::ZERO);
    }

    #[test]
    fn the_camera_shakes_only_when_asked() {
        let document = Document::parse(&json!({ "general": { "camerashake": true } }));
        let list: Vec<Vec3> = (0..20).map(|step| shake(&document.general, f64::from(step) * 0.3)).collect();
        assert!(list.iter().any(|shift| shift.length() > 0.5) && list.iter().all(|shift| shift.length() < 30.0));
        assert_eq!(shake(&General { shake: false, ..document.general }, 1.0), Vec3::ZERO);
    }
}
