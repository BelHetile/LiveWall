use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use glam::{Mat4, Vec2, Vec3, Vec4};
use serde_json::Value;

use crate::Error;
use crate::document::{AnimationLayer, Content, EffectUse, ImageObject, Object, TextObject};
use crate::material::{self, Blending, Buffer, Effect, Pass, SLOTS, Setup, Step};
use crate::puppet::Puppet;
use crate::render::copy;
use crate::render::gpu::{Gpu, Picture, Sheet, fresh_key};
use crate::render::library::{Library, Stage};
use crate::render::shade::{Compiled, Constant, Draw, Mesh, Stroke, Uniforms};
use crate::sway::{Air, Sway};
use crate::text::Fonts;
use crate::value::{self, Data};

pub const FRAME_BUFFER: &str = "_rt_FullFrameBuffer";
const MIPPED_BUFFER: &str = "_rt_MipMappedFrameBuffer";
const COMPOSITE: &str = "_rt_imageLayerComposite_";
const PASSTHROUGH: &str = "materials/util/effectpassthrough.json";
const LETTERS: &str = "materials/fonts/basefont.json";
const LARGEST_TEXT: f32 = 4096.0;
const CALM: u32 = 300;

pub type Shape = (Mesh, wgpu::Buffer, Range<u32>, Option<wgpu::Buffer>);
pub type Find<'f, 'p> = &'f dyn Fn(&Input) -> Option<&'p Picture>;

#[derive(Clone)]
pub enum Input {
    Sheet(Rc<Sheet>),
    Previous,
    FrameBuffer,
    Buffer(String),
    Layer(i64),
}

impl Input {
    fn picture<'p, 'o: 'p>(&'p self, seconds: f64, find: Find<'_, 'o>, blank: &'p Sheet) -> &'p Picture {
        return match self {
            Self::Sheet(sheet) => sheet.at(seconds).0,
            other => find(other).unwrap_or(&blank.pictures[0]),
        };
    }
}

pub struct Painter {
    compiled: Rc<Compiled>,
    uniforms: Uniforms,
    inputs: Vec<Input>,
    blending: Blending,
    bound: Option<Bound>,
    key: u64,
    seen: Option<Vec<u64>>,
    same: bool,
}

// The pictures of the last pass. The next one mostly uses the same.
struct Bound {
    keys: Vec<u64>,
    clamped: bool,
    group: wgpu::BindGroup,
}

enum Move {
    Draw { painter: Box<Painter>, target: Option<String> },
    Copy { source: String, target: String },
}

impl Move {
    fn painter(&mut self) -> Option<&mut Painter> {
        return match self {
            Self::Draw { painter, .. } => Some(painter),
            Self::Copy { .. } => None,
        };
    }

    // The buffers it reads, and the one it fills.
    fn uses(&self) -> (Vec<&str>, Option<&str>) {
        return match self {
            Self::Draw { painter, target } => {
                let read = painter.inputs.iter().filter_map(|input| match input {
                    Input::Buffer(name) => Some(name.as_str()),
                    _ => None,
                });
                (read.collect(), target.as_deref())
            }
            Self::Copy { source, target } => (vec![source.as_str()], Some(target.as_str())),
        };
    }
}

// Whether an effect goes on from the last frame, and how many of its first steps fill a buffer nothing else touches.
fn habits(steps: &[(Vec<&str>, Option<&str>)], buffers: &[Buffer]) -> (bool, usize) {
    let known = |name: &str| buffers.iter().any(|buffer| buffer.name == name);
    let filled = |name: &str, until: usize| steps[..until].iter().filter(|(_, target)| *target == Some(name)).count();
    let old = |(place, (read, _)): (usize, &(Vec<&str>, Option<&str>))| {
        return read.iter().any(|name| known(name) && filled(name, place) == 0);
    };
    if steps.iter().enumerate().any(old) {
        return (true, 0);
    }
    let alone = |(_, target): &&(Vec<&str>, Option<&str>)| target.is_some_and(|name| filled(name, steps.len()) == 1);
    return (false, steps.iter().take_while(alone).count());
}

struct Chain {
    moves: Vec<Move>,
    visible: bool,
    plans: Vec<Buffer>,
    buffers: BTreeMap<String, Picture>,
    // It goes on from what it has drawn in the last frame.
    remembers: bool,
    // The first moves that fill a buffer nothing else touches: it holds what they have drawn until the next frame.
    lasting: usize,
    // How many of these would draw the same again.
    still: usize,
}

// The slot with the picture after the first effects, for as long as they would draw the same again.
#[derive(Clone, Copy)]
struct Kept {
    slot: usize,
    effects: usize,
}

struct Skin {
    puppet: Puppet,
    sway: Sway,
    placed: Vec<Mat4>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
}

struct Writing {
    text: TextObject,
    fonts: Rc<Fonts>,
}

struct Plan<'a> {
    pass: Pass,
    sheet: Option<Rc<Sheet>>,
    writing: Option<Writing>,
    puppet: Option<(&'a str, &'a [AnimationLayer])>,
    size: Vec2,
    inner: Vec2,
    blend_mode: i64,
    passthrough: bool,
    fullscreen: bool,
    referenced: bool,
}

#[allow(clippy::struct_excessive_bools)]
pub struct Layer {
    pub id: i64,
    pub inner: Vec2,
    pub referenced: bool,
    size: Vec2,
    seconds: f64,
    writing: Option<Writing>,
    skin: Option<Skin>,
    base: Painter,
    chains: Vec<Chain>,
    finish: Option<Painter>,
    slots: Vec<Picture>,
    current: usize,
    kept: Option<Kept>,
    active: Vec<usize>,
    calm: u32,
    limit: u32,
    footprint: Footprint,
    unit: wgpu::Buffer,
    quad: wgpu::Buffer,
    base_quad: wgpu::Buffer,
    passthrough: bool,
    fullscreen: bool,
    blended: bool,
    blending: Blending,
}

#[derive(Default, Clone, Copy)]
struct Footprint {
    bounded: bool,
    uniform: bool,
}

impl Footprint {
    fn inspect(base: &Painter, chains: &[Chain], finish: Option<&Painter>) -> Self {
        // A final untargeted pass is drawn on the screen. Only preceding intermediate passes need uniform pixels.
        let final_draw = chains
            .last()
            .and_then(|c| c.moves.iter().rfind(|s| matches!(s, Move::Draw { target: None, .. })))
            .and_then(|s| match s {
                Move::Draw { painter, .. } => Some(&**painter),
                Move::Copy { .. } => None,
            });
        let density_independent = |painter: &Painter| {
            let program = &painter.compiled.shader.program;
            [&program.vertex, &program.fragment].into_iter().all(|module| {
                !module.code.contains("textureDimensions(")
                    && !module.uniforms.iter().any(|u| {
                        u.name.starts_with("g_Texture") && (u.name.ends_with("Resolution") || u.name.ends_with("Texel"))
                    })
            })
        };
        let steps = chains.iter().flat_map(|chain| &chain.moves).filter_map(|step| match step {
            Move::Draw { painter, .. } => Some(&**painter),
            Move::Copy { .. } => None,
        });
        let mut bounded = true;
        let mut uniform = true;
        for painter in std::iter::once(base).chain(steps) {
            let program = &painter.compiled.shader.program;
            bounded &= program.vertex.projected_quad;
            uniform &= (program.fragment.uniform_pixels || final_draw.is_some_and(|p| std::ptr::eq(p, painter)))
                && density_independent(painter);
        }
        if let Some(finish) = finish {
            let program = &finish.compiled.shader.program;
            bounded &= program.vertex.projected_quad;
            uniform &= density_independent(finish);
        }
        return Self { bounded, uniform };
    }

    // Return zero only when all four corners lie outside the same edge. Unknown projections always keep native detail.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn limit(self, mvp: Mat4, size: Vec2, screen: Vec2, full: u32) -> u32 {
        if !self.bounded
            || !screen.is_finite()
            || screen.min_element() <= 0.0
            || !size.is_finite()
            || size.min_element() <= 0.0
        {
            return full;
        }
        let corners = [Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(-1.0, 1.0), Vec2::ONE];
        let corners = corners.map(|uv| mvp * (uv * size * 0.5).extend(0.0).extend(1.0));
        if !corners.iter().all(|p| p.is_finite() && (p.w - 1.0).abs() <= f32::EPSILON) {
            return full;
        }
        let corners = corners.map(|p| p.truncate().truncate());
        let low = corners.into_iter().fold(Vec2::INFINITY, Vec2::min);
        let high = corners.into_iter().fold(Vec2::NEG_INFINITY, Vec2::max);
        let margin = Vec2::ONE + Vec2::splat(2.0) / screen;
        if low.cmpgt(margin).any() || high.cmplt(-margin).any() {
            return 0;
        }
        if !self.uniform {
            return full;
        }
        let dx = ((corners[1] - corners[0]) * screen * 0.5).length() / size.x;
        let dy = ((corners[2] - corners[0]) * screen * 0.5).length() / size.y;
        let wanted = size.max_element() * dx.max(dy) * 1.125;
        if !wanted.is_finite() {
            return full;
        }
        return (wanted.ceil() as u32).max(1).min(full).next_multiple_of(64).min(full);
    }
}

pub fn input(library: &Library, name: &str) -> Input {
    if name == "previous" {
        return Input::Previous;
    }
    if name == FRAME_BUFFER || name == MIPPED_BUFFER {
        return Input::FrameBuffer;
    }
    if let Some(rest) = name.strip_prefix(COMPOSITE)
        && let Some(id) = rest.split('_').next().and_then(|id| id.parse().ok())
    {
        library.composite_inputs.set(true);
        return Input::Layer(id);
    }
    if name.starts_with("_rt_") {
        return Input::Buffer(name.to_string());
    }
    return Input::Sheet(library.sheet(name));
}

fn constants(pass: &Pass) -> Vec<Constant> {
    let read = |(name, value): (&String, &Value)| Some(Constant { name: name.clone(), value: Data::read(value)? });
    return pass.constants.iter().filter_map(read).collect();
}

impl Bound {
    fn renew<'b>(
        known: &'b mut Option<Self>,
        gpu: &Gpu,
        compiled: &Compiled,
        pictures: &[&Picture],
        clamped: bool,
    ) -> &'b wgpu::BindGroup {
        let keys = || pictures.iter().map(|picture| picture.key);
        *known = known.take().filter(|bound| bound.clamped == clamped && bound.keys.iter().copied().eq(keys()));
        let fresh = || Self { keys: keys().collect(), clamped, group: compiled.bind(gpu, pictures, clamped) };
        return &known.get_or_insert_with(fresh).group;
    }
}

impl Painter {
    pub fn new(
        library: &Library,
        pass: &Pass,
        binds: &[(usize, Input)],
        defines: &[(&str, i64)],
    ) -> Result<Self, Error> {
        return Self::with(library, pass, binds, defines, &|name| input(library, name));
    }

    fn with(
        library: &Library,
        pass: &Pass,
        binds: &[(usize, Input)],
        defines: &[(&str, i64)],
        find: &dyn Fn(&str) -> Input,
    ) -> Result<Self, Error> {
        let mut inputs: Vec<Option<Input>> = vec![None; SLOTS];
        for (slot, name) in pass.textures.iter().enumerate().take(SLOTS) {
            inputs[slot] = name.as_deref().map(find);
        }
        let mut pass = pass.clone();
        for (slot, bound) in binds {
            if pass.texture(*slot).is_none() {
                pass.bind(*slot, "_rt_bound");
            }
            inputs[*slot] = Some(bound.clone());
        }
        let formats: Vec<Option<i64>> = inputs
            .iter()
            .map(|input| match input {
                Some(Input::Sheet(sheet)) => Some(sheet.code),
                Some(_) => Some(0),
                None => None,
            })
            .collect();
        let compiled = library.compile(&pass, &Setup { defines, formats: &formats })?;
        let sources = compiled.slots().iter().map(|slot| {
            let slot = slot.unwrap_or(SLOTS);
            let given = inputs.get(slot).cloned().flatten();
            let fallback = || compiled.shader.textures.get(slot).cloned().flatten().map(|name| find(&name));
            return given.or_else(fallback).unwrap_or_else(|| Input::Sheet(library.blank()));
        });
        let sources = sources.collect();
        let uniforms = Uniforms::new(&compiled, &constants(&pass));
        let (key, blending) = (fresh_key(), pass.blending);
        return Ok(Self { compiled, uniforms, inputs: sources, blending, bound: None, key, seen: None, same: false });
    }

    pub fn set(&mut self, name: &str, value: &Data) {
        self.uniforms.set(name, value);
    }

    pub fn reads_frame(&self) -> bool {
        return self.inputs.iter().any(|input| matches!(input, Input::FrameBuffer));
    }

    fn own(&mut self, id: i64) {
        for input in self.inputs.iter_mut().filter(|input| matches!(input, Input::Layer(other) if *other == id)) {
            *input = Input::Previous;
        }
    }

    pub fn sample_films(&self, library: &Library, seconds: f64) {
        for input in &self.inputs {
            if let Input::Sheet(sheet) = input
                && sheet.moving
            {
                library.sample(sheet, seconds);
            }
        }
    }

    pub fn first_sheet(&self) -> Option<&Rc<Sheet>> {
        let index = self.compiled.slots().iter().position(|slot| *slot == Some(0))?;
        return match &self.inputs[index] {
            Input::Sheet(sheet) => Some(sheet),
            _ => None,
        };
    }

    pub fn replace(&mut self, slot: usize, sheet: &Rc<Sheet>) {
        if let Some(index) = self.compiled.slots().iter().position(|found| *found == Some(slot)) {
            self.inputs[index] = Input::Sheet(Rc::clone(sheet));
        }
    }

    // Lets go of pictures that may have been replaced.
    pub fn release(&mut self) {
        self.bound = None;
    }

    fn forget(&mut self) {
        self.seen = None;
    }

    // Prepares the numbers for `stroke`, and tells whether it would draw the same as the last time. That the pictures
    // the layer itself has made are the same is for the layer to know.
    pub fn repeats(&mut self, stage: &Stage<'_>, draw: &Draw, find: Find<'_, '_>) -> bool {
        let blank = stage.library.blank();
        let mut draw = draw.clone();
        let (mut keys, mut alone) = (Vec::with_capacity(self.inputs.len()), true);
        for (input, slot) in self.inputs.iter().zip(self.compiled.slots()) {
            let picture = input.picture(draw.seconds, find, &blank);
            if let Some(slot) = slot {
                draw.resolutions[*slot] = Vec4::from_array(picture.resolution());
            }
            match input {
                Input::Sheet(sheet) => {
                    keys.push(if sheet.moving {
                        stage.film.set(true);
                        stage.library.present(picture)
                    } else {
                        picture.key
                    });
                }
                Input::FrameBuffer | Input::Layer(_) => {
                    stage.feedback.set(true);
                    alone = false;
                }
                Input::Previous | Input::Buffer(_) => {}
            }
        }
        for (slot, name) in self.compiled.shader.textures.iter().enumerate() {
            let read = self.compiled.slots().contains(&Some(slot));
            if let (false, Some(name)) = (read, name)
                && !name.starts_with("_rt_")
            {
                draw.resolutions[slot] = Vec4::from_array(stage.library.sheet(name).pictures[0].resolution());
            }
        }
        let same = self.uniforms.fill(stage.frame, &draw);
        let known = self.seen.replace(keys);
        self.same = same && known == self.seen;
        return self.same && alone;
    }

    pub fn draw(
        &mut self,
        stage: &Stage<'_>,
        draw: &Draw,
        mesh: Shape,
        find: Find<'_, '_>,
        look: (Option<Blending>, bool, bool),
    ) -> Stroke {
        self.repeats(stage, draw, find);
        return self.stroke(stage, stage.format, draw.seconds, mesh, find, look);
    }

    fn stroke(
        &mut self,
        stage: &Stage<'_>,
        format: wgpu::TextureFormat,
        seconds: f64,
        mesh: Shape,
        find: Find<'_, '_>,
        look: (Option<Blending>, bool, bool),
    ) -> Stroke {
        let blank = stage.library.blank();
        let pictures: Vec<&Picture> = self.inputs.iter().map(|input| input.picture(seconds, find, &blank)).collect();
        let (blending, clamped, premultiplied) = look;
        stage.painters.borrow_mut().push(self.key);
        stage.moves.set(stage.moves.get() || !self.same);
        let gpu = stage.library.gpu();
        let mut batch = stage.library.batch();
        let places = self.uniforms.send(gpu, &mut batch);
        let numbers = self.compiled.numbers(gpu, &batch);
        drop(batch);
        let (kind, vertices, range, indices) = mesh;
        let blending = blending.unwrap_or(self.blending);
        return Stroke {
            pipeline: self.compiled.pipeline(gpu, (format, blending, kind, premultiplied)),
            numbers: (numbers, places),
            pictures: Bound::renew(&mut self.bound, gpu, &self.compiled, &pictures, clamped).clone(),
            vertices,
            indices,
            range,
        };
    }
}

pub fn finder<'p, F: Fn(&Input) -> Option<&'p Picture>>(find: F) -> F {
    return find;
}

pub fn quad(size: Vec2, uv: Vec2) -> Vec<f32> {
    let corner = |across: f32, down: f32| {
        return [(across - 0.5) * size.x, (0.5 - down) * size.y, 0.0, across * uv.x, down * uv.y];
    };
    let corners = [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
    return corners.iter().flat_map(|(across, down)| corner(*across, *down)).collect();
}

pub fn flat(size: Vec2) -> Mat4 {
    return Mat4::from_scale(Vec3::new(2.0 / size.x.max(1e-3), 2.0 / size.y.max(1e-3), 1.0));
}

pub fn alignment(name: &str, size: Vec2) -> Vec3 {
    let word = name.to_ascii_lowercase();
    let toward = |low: &str, high: &str| f32::from(i8::from(word.contains(low)) - i8::from(word.contains(high)));
    return Vec3::new(toward("left", "right") * size.x / 2.0, toward("bottom", "top") * size.y / 2.0, 0.0);
}

impl Skin {
    fn new(library: &Library, name: &str, layers: &[AnimationLayer], uv: Vec2) -> Result<Self, Error> {
        let bytes = library.files().bytes(name).ok_or_else(|| Error::Missing(name.to_string()))?;
        let puppet = Puppet::parse(&bytes)?;
        let mut data = Vec::with_capacity(puppet.vertices.len() * Mesh::Skinned.floats());
        for vertex in &puppet.vertices {
            data.extend(vertex.place.to_array());
            data.extend((vertex.uv * uv).to_array());
            data.extend(vertex.bones.map(f32::from_bits));
            data.extend(vertex.weights.to_array());
            data.extend([0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0]);
        }
        return Ok(Self {
            placed: puppet.placed(layers),
            sway: Sway::default(),
            vertices: library.vertices(&data),
            indices: library.indices(&puppet.indices),
            count: u32::try_from(puppet.indices.len()).unwrap_or(0),
            puppet,
        });
    }

    fn settle(&mut self, image: &mut ImageObject, air: &Air) {
        let orders = std::mem::take(&mut image.orders);
        let (locals, placed) = self.puppet.settled(&image.layers, &orders, &mut self.sway, air);
        for ((note, local), placed) in image.bones.iter_mut().zip(locals).zip(&placed) {
            (note.local, note.placed) = (local, air.to_scene * *placed);
        }
        self.placed = placed;
    }

    fn defines(&self) -> Vec<(&'static str, i64)> {
        let count = i64::try_from(self.puppet.bone_count()).unwrap_or(0);
        return if count > 0 { vec![("SKINNING", 1), ("BONECOUNT", count)] } else { Vec::new() };
    }
}

fn write(library: &Library, fonts: &Fonts, text: &TextObject) -> (Rc<Sheet>, Vec2) {
    let written = fonts.write(text, LARGEST_TEXT);
    return (library.letters(&written), written.size);
}

impl Layer {
    pub fn image(library: &Library, object: &Object, image: &ImageObject, referenced: bool) -> Result<Self, Error> {
        let model = library.files().json(&image.model)?;
        let flag = |name: &str| value::flag(&model[name], false);
        let material =
            model["material"].as_str().ok_or_else(|| Error::Missing(format!("{}: material", image.model)))?;
        let mut pass = material::passes(library.files(), material)?.swap_remove(0);
        if let Some(instance) = &image.instance {
            pass.adjust(instance);
        }
        let sheet = pass.texture(0).filter(|name| !name.starts_with("_rt_")).map(|name| library.sheet(name));
        let scene = library.scene_size();
        let fullscreen = flag("fullscreen") || flag("projectlayer");
        let natural = sheet.as_ref().map(|sheet| Vec2::from_array(sheet.size()));
        let written = Vec2::new(value::number(&model["width"], 0.0), value::number(&model["height"], 0.0));
        let size = if fullscreen {
            scene
        } else {
            image.size.or(Some(written).filter(|size| size.min_element() > 0.0)).or(natural).unwrap_or(scene)
        };
        let plan = Plan {
            pass,
            sheet,
            writing: None,
            puppet: model["puppet"].as_str().map(|name| (name, &image.layers[..])),
            size,
            inner: size,
            blend_mode: image.blend_mode,
            passthrough: flag("passthrough") || image.passthrough,
            fullscreen,
            referenced,
        };
        return Self::build(library, object, plan);
    }

    pub fn text(library: &Library, object: &Object, text: &TextObject, referenced: bool) -> Result<Self, Error> {
        let pass = material::passes(library.files(), LETTERS)?.swap_remove(0);
        let fonts = library.fonts(&text.font)?;
        let (sheet, size) = write(library, &fonts, text);
        let plan = Plan {
            pass,
            sheet: Some(sheet),
            writing: Some(Writing { text: text.clone(), fonts }),
            puppet: None,
            size,
            inner: size - 2.0 * text.padding,
            blend_mode: text.blend_mode,
            passthrough: false,
            fullscreen: false,
            referenced,
        };
        return Self::build(library, object, plan);
    }

    fn build(library: &Library, object: &Object, plan: Plan<'_>) -> Result<Self, Error> {
        let Plan { pass, sheet, writing, size, blend_mode, passthrough, referenced, .. } = plan;
        let animated = sheet.as_ref().is_some_and(|sheet| !sheet.frames.is_empty());
        let mut defines: Vec<(&str, i64)> = vec![("SPRITESHEET", i64::from(animated))];
        let uv = match &sheet {
            Some(sheet) if !animated => {
                let picture = &sheet.pictures[0];
                Vec2::from_array(picture.content) / Vec2::from_array(picture.size)
            }
            _ => Vec2::ONE,
        };
        let general = pass.shader.starts_with("genericimage");
        let direct =
            object.effects.is_empty() && !referenced && (general || (blend_mode == 0 && plan.puppet.is_none()));
        let skin = plan.puppet.and_then(|(name, layers)| {
            let skin = Skin::new(library, name, layers, if direct { uv } else { Vec2::ONE });
            return skin.map_err(|error| library.report(&format!("the puppet “{name}” is left out: {error}"))).ok();
        });
        let mut last = skin.as_ref().map(Skin::defines).unwrap_or_default();
        if blend_mode > 0 {
            last.push(("BLENDMODE", blend_mode));
        }
        if direct {
            defines.append(&mut last);
        }
        let letters: Vec<(usize, Input)> =
            sheet.iter().filter(|_| writing.is_some()).map(|sheet| (0, Input::Sheet(Rc::clone(sheet)))).collect();
        let base = Painter::new(library, &pass, &letters, &defines)?;
        let chains: Vec<_> = object.effects.iter().map(|effect| Chain::new(library, effect, object.id)).collect();
        let blending = pass.blending;
        let finish = if direct {
            None
        } else {
            let mut pass = material::passes(library.files(), PASSTHROUGH)?.swap_remove(0);
            pass.blending = blending;
            Some(Painter::new(library, &pass, &[(0, Input::Previous)], &last)?)
        };
        let footprint = Footprint::inspect(&base, &chains, finish.as_ref());
        return Ok(Self {
            id: object.id,
            footprint,
            inner: plan.inner,
            referenced,
            size,
            seconds: 0.0,
            writing,
            skin,
            base,
            chains,
            finish,
            slots: Vec::new(),
            current: 0,
            kept: None,
            active: Vec::new(),
            calm: 0,
            limit: 0,
            unit: library.vertices(&quad(Vec2::splat(2.0), Vec2::ONE)),
            quad: library.vertices(&quad(size, Vec2::ONE)),
            base_quad: library.vertices(&if passthrough { quad(Vec2::splat(2.0), Vec2::ONE) } else { quad(size, uv) }),
            passthrough,
            fullscreen: plan.fullscreen,
            blended: blend_mode > 0,
            blending,
        });
    }

    pub fn set_reference(&mut self, library: &Library, object: &Object, referenced: bool) -> Result<(), Error> {
        if self.referenced == referenced {
            return Ok(());
        }
        // A direct-only layer has no shader for its offscreen result. Prepare it before replacing a working layer.
        if referenced && self.finish.is_none() {
            let mut next = match &object.content {
                Content::Image(image) => Self::image(library, object, image, true)?,
                Content::Text(text) => Self::text(library, object, text, true)?,
                _ => return Ok(()),
            };
            next.seconds = self.seconds;
            if let (Some(old), Some(new)) = (&mut self.skin, &mut next.skin) {
                std::mem::swap(&mut old.sway, &mut new.sway);
                std::mem::swap(&mut old.placed, &mut new.placed);
            }
            *self = next;
        } else {
            self.referenced = referenced;
            self.kept = None;
            if !referenced && self.chains.is_empty() {
                self.release();
                self.slots.clear();
                self.current = 0;
                self.limit = 0;
            }
        }
        Ok(())
    }

    pub fn hidden_needs_sync(&self, object: &Object) -> bool {
        self.skin.is_some()
            || self
                .writing
                .as_ref()
                .is_some_and(|writing| matches!(&object.content, Content::Text(t) if writing.text != **t))
    }

    pub fn sync(&mut self, library: &Library, object: &mut Object, world: Mat4, seconds: f32) {
        let world = world * self.place(object);
        for (chain, effect) in self.chains.iter_mut().zip(&object.effects) {
            chain.visible = effect.visible && !chain.moves.is_empty();
            if effect.changed {
                chain.retune(&effect.constants);
            }
        }
        match &mut object.content {
            Content::Image(image) => {
                self.seconds = image.film.seconds;
                if let Some(skin) = &mut self.skin {
                    skin.settle(image, &Air::new(world, seconds));
                }
            }
            Content::Text(text) => self.rewrite(library, text),
            _ => {}
        }
    }

    pub fn sample_films(&self, library: &Library, seconds: f64) {
        self.base.sample_films(library, seconds);
        for chain in self.chains.iter().filter(|chain| chain.visible) {
            for step in &chain.moves {
                if let Move::Draw { painter, .. } = step {
                    painter.sample_films(library, seconds);
                }
            }
        }
        if let Some(painter) = &self.finish {
            painter.sample_films(library, seconds);
        }
    }

    fn rewrite(&mut self, library: &Library, text: &TextObject) {
        let Some(writing) = self.writing.as_mut().filter(|writing| writing.text != *text) else { return };
        if writing.text.font != text.font
            && let Ok(fonts) = library.fonts(&text.font)
        {
            writing.fonts = fonts;
        }
        writing.text = text.clone();
        let (sheet, size) = write(library, &writing.fonts, text);
        self.base.replace(0, &sheet);
        self.inner = size - 2.0 * text.padding;
        if size != self.size {
            self.size = size;
            self.quad = library.vertices(&quad(size, Vec2::ONE));
            self.base_quad = self.quad.clone();
            self.limit = 0;
        }
    }

    pub fn place(&self, object: &Object) -> Mat4 {
        let offset = match &object.content {
            Content::Text(text) => {
                alignment(&format!("{}{}", text.vertical.word(), text.horizontal.word()), self.inner)
            }
            _ => alignment(&object.alignment, self.size),
        };
        return Mat4::from_translation(offset);
    }

    pub fn describe(&self, image: &mut ImageObject) {
        if let Some(skin) = &self.skin {
            image.bones = skin.puppet.notes();
            for layer in &mut image.layers {
                layer.reel = skin.puppet.clip(layer).map_or(layer.reel, |clip| (clip.rate, clip.length));
            }
        }
        if let Some(sheet) = self.base.first_sheet() {
            image.reel = sheet.reel();
        }
    }

    pub fn release(&mut self) {
        let steps = self.chains.iter_mut().flat_map(|chain| &mut chain.moves).filter_map(Move::painter);
        steps.chain(&mut self.finish).chain([&mut self.base]).for_each(Painter::release);
    }

    pub fn anchor(&self, name: &str) -> Option<Mat4> {
        let skin = self.skin.as_ref()?;
        return skin.puppet.anchor(name, &skin.placed);
    }

    pub fn fullscreen(&self) -> bool {
        return self.fullscreen;
    }

    pub fn reads_frame(&self) -> bool {
        let chained = self.chains.iter().filter(|chain| chain.visible).flat_map(|chain| &chain.moves);
        return self.base.reads_frame()
            || self.finish.as_ref().is_some_and(Painter::reads_frame)
            || chained.into_iter().any(|step| matches!(step, Move::Draw { painter, .. } if painter.reads_frame()));
    }

    pub fn result(&self) -> Option<&Picture> {
        return self.slots.get(self.current);
    }

    #[allow(clippy::too_many_lines)]
    pub fn paint<'o>(
        &mut self,
        stage: &Stage<'o>,
        encoder: &mut wgpu::CommandEncoder,
        world: Mat4,
        color: Vec4,
        visible: bool,
        others: &dyn Fn(i64) -> Option<&'o Picture>,
    ) {
        if !visible && !self.referenced {
            return;
        }
        let mvp = stage.frame.view_projection * world;
        let independent = !self.referenced
            && !self.passthrough
            && !self.reads_frame()
            && !self.blended
            && self.skin.is_none()
            && !stage.library.composite_inputs.get()
            && !self.chains.iter().any(|chain| chain.visible && chain.remembers);
        let limit = if independent {
            self.footprint.limit(mvp, self.size, stage.frame.screen, stage.limit)
        } else {
            stage.limit
        };
        if limit == 0 {
            return;
        }
        let effect_texture = mvp * Mat4::from_scale((self.size / 2.0).extend(1.0));
        let mut draw = Draw {
            model: world,
            projection: mvp,
            effect: mvp,
            effect_texture,
            unprojection: (mvp * Mat4::from_scale(Vec3::new(0.5, 0.5, 1.0))).inverse(),
            color,
            seconds: self.seconds,
            bones: self.skin.as_ref().map(|skin| skin.puppet.skin(&skin.placed)).unwrap_or_default(),
            ..Draw::default()
        };
        if let Some(sheet) = self.base.first_sheet()
            && let (picture, Some(frame)) = sheet.at(self.seconds)
        {
            let size = Vec2::from_array(picture.size).max(Vec2::ONE);
            draw.translation = Vec2::from_array(frame.origin) / size;
            let (x, y) = (Vec2::from_array(frame.x_axis) / size, Vec2::from_array(frame.y_axis) / size);
            draw.rotation = Vec4::new(x.x, x.y, y.x, y.y);
        }
        let outside = finder(|input| match input {
            Input::FrameBuffer => Some(stage.backdrop),
            Input::Layer(id) => others(*id),
            _ => None,
        });
        let shape = |flat: &'_ wgpu::Buffer| match &self.skin {
            Some(skin) => (Mesh::Skinned, skin.vertices.clone(), 0..skin.count, Some(skin.indices.clone())),
            None => (Mesh::Quad, flat.clone(), 0..6, None),
        };
        let active = self.chains.iter().any(|chain| chain.visible);
        let plain = !active && !self.referenced && !self.blended && self.skin.is_none();
        if self.finish.is_none() || plain {
            if visible && !self.passthrough {
                let mesh = shape(&self.base_quad);
                stage.show(self.base.draw(stage, &draw, mesh, &outside, (None, true, false)));
            }
            return;
        }
        let gpu = stage.library.gpu();
        let (width, height) = pixels(self.size, 1.0);
        let canvas = || gpu.canvas(width, height, limit, stage.format);
        if self.limit != limit {
            self.limit = limit;
            self.slots = vec![canvas()];
            self.kept = None;
            self.chains.iter_mut().for_each(|chain| chain.buffers.clear());
        }
        for chain in self.chains.iter_mut().filter(|chain| chain.visible) {
            chain.prepare(stage, self.size, limit);
        }
        let projection = if self.passthrough { draw.effect_texture } else { flat(self.size) };
        let inner = Draw { projection, ..draw.clone() };
        let copied = Draw { projection: Mat4::IDENTITY, effect: effect_texture, color: Vec4::ONE, ..draw.clone() };
        let shown = Draw { color: Vec4::ONE, ..draw.clone() };
        let straight = visible && !self.referenced && !self.blended && self.skin.is_none();
        let active: Vec<usize> = (0..self.chains.len()).filter(|number| self.chains[*number].visible).collect();
        let end = active.last().copied().filter(|_| straight).map(|number| {
            let closes = |step: &Move| matches!(step, Move::Draw { target: None, .. });
            return (number, self.chains[number].moves.iter().rposition(closes));
        });
        let last = |number: usize| end.filter(|(end, _)| *end == number).and_then(|(_, position)| position);
        // How many effects, counted from the first, would draw the same as in the last frame.
        let same_effects = std::mem::replace(&mut self.active, active.clone()) == active;
        let mut steady = (self.base.repeats(stage, &inner, &outside) && same_effects).then_some(0);
        for (place, number) in active.iter().enumerate() {
            let chain = &mut self.chains[*number];
            let same = chain.repeats(stage, (&copied, &shown), &self.slots[0], &outside, last(*number));
            if same && steady == Some(place) && last(*number).is_none() {
                steady = Some(place + 1);
            }
        }
        self.kept = self.kept.filter(|kept| steady.is_some_and(|steady| kept.effects <= steady));
        let begin = if let Some(kept) = self.kept {
            self.current = kept.slot;
            kept.effects
        } else {
            let mesh = (Mesh::Quad, self.base_quad.clone(), 0..6, None);
            let look = (Some(Blending::Normal), true, false);
            let stroke = self.base.stroke(stage, stage.format, self.seconds, mesh, &outside, look);
            stage.hide(encoder, &self.slots[0], &stroke);
            self.current = 0;
            self.kept = steady.map(|_| Kept { slot: 0, effects: 0 });
            0
        };
        let mut done = false;
        for (place, number) in active.into_iter().enumerate().skip(begin) {
            let last = last(number);
            let chain = &mut self.chains[number];
            let count = chain.moves.len();
            stage.moves.set(stage.moves.get() || chain.remembers);
            stage.feedback.set(stage.feedback.get() || chain.remembers);
            let skipped = if steady.is_some_and(|steady| place <= steady) { chain.still } else { 0 };
            for (position, step) in chain.moves.iter_mut().enumerate().skip(skipped) {
                let (painter, target) = match step {
                    Move::Draw { painter, target } => (painter, target),
                    Move::Copy { source, target } => {
                        if let (Some(source), Some(target)) = (chain.buffers.get(source), chain.buffers.get(target)) {
                            copy(encoder, source, target);
                        }
                        continue;
                    }
                };
                let closes = Some(position) == last;
                let next = if closes || target.is_some() {
                    self.current
                } else {
                    spare(&mut self.slots, [Some(self.current), self.kept.map(|kept| kept.slot)], &canvas)
                };
                let previous = &self.slots[self.current];
                let find = finder(|input| match input {
                    Input::Previous => Some(previous),
                    Input::Buffer(name) => chain.buffers.get(name.as_str()),
                    other => outside(other),
                });
                if closes {
                    let mesh = (Mesh::Quad, self.quad.clone(), 0..6, None);
                    let look = (Some(self.blending), true, false);
                    stage.show(painter.stroke(stage, stage.format, self.seconds, mesh, &find, look));
                    done = true;
                    if position + 1 < count {
                        // The next steps may draw into a buffer this one reads.
                        stage.flush(encoder);
                    }
                    continue;
                }
                let output = target.as_ref().map_or(Some(&self.slots[next]), |name| chain.buffers.get(name.as_str()));
                let Some(output) = output else { continue };
                let mesh = (Mesh::Quad, self.unit.clone(), 0..6, None);
                let look = (Some(Blending::Normal), false, false);
                let stroke = painter.stroke(stage, output.texture.format(), self.seconds, mesh, &find, look);
                stage.hide(encoder, output, &stroke);
                self.current = next;
            }
            if steady.is_some_and(|steady| place < steady) {
                self.kept = Some(Kept { slot: self.current, effects: place + 1 });
            }
        }
        if let Some(finish) = self.finish.as_mut().filter(|_| visible && !done) {
            let previous = &self.slots[self.current];
            let find = finder(|input| if matches!(input, Input::Previous) { Some(previous) } else { outside(input) });
            stage.show(finish.draw(stage, &shown, shape(&self.quad), &find, (Some(self.blending), true, false)));
        }
        self.rest();
    }

    // When nothing has changed for a while, only the kept picture is worth its memory.
    fn rest(&mut self) {
        let resting = self.kept.filter(|kept| kept.slot == self.current);
        self.calm = if resting.is_some() { self.calm.saturating_add(1) } else { 0 };
        if let Some(kept) = resting.filter(|_| self.calm == CALM) {
            self.release();
            self.slots.swap(0, kept.slot);
            self.slots.truncate(1);
            (self.current, self.kept) = (0, Some(Kept { slot: 0, ..kept }));
        }
    }
}

// A picture to draw into, other than the busy ones.
fn spare(slots: &mut Vec<Picture>, busy: [Option<usize>; 2], canvas: &dyn Fn() -> Picture) -> usize {
    let free = (0..=busy.len()).find(|slot| !busy.contains(&Some(*slot))).unwrap_or(0);
    while slots.len() <= free {
        slots.push(canvas());
    }
    return free;
}
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pixels(size: Vec2, divisor: f32) -> (u32, u32) {
    let whole = |length: f32| (length / divisor).round().clamp(1.0, 16_384.0) as u32;
    return (whole(size.x), whole(size.y));
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn shrunk(limit: u32, buffer: &Buffer, size: Vec2) -> u32 {
    let reduce = (limit as f32 / size.max_element().max(1.0)).min(1.0);
    return buffer.fit.unwrap_or_else(|| (size.max_element() / buffer.scale * reduce).ceil().max(1.0) as u32);
}

fn buffer_format(name: &str, scene: wgpu::TextureFormat) -> wgpu::TextureFormat {
    return match name {
        "r8" => wgpu::TextureFormat::R8Unorm,
        "rg88" => wgpu::TextureFormat::Rg8Unorm,
        "r16f" => wgpu::TextureFormat::R16Float,
        "rg1616f" => wgpu::TextureFormat::Rg16Float,
        "rgba16161616f" | "rgba16f" => wgpu::TextureFormat::Rgba16Float,
        "rgba_backbuffer" => scene,
        _ => wgpu::TextureFormat::Rgba8Unorm,
    };
}

impl Chain {
    fn new(library: &Library, effect: &EffectUse, layer: i64) -> Self {
        let mut chain = Self {
            moves: Vec::new(),
            visible: effect.visible,
            plans: Vec::new(),
            buffers: BTreeMap::new(),
            remembers: false,
            lasting: 0,
            still: 0,
        };
        if let Err(error) = chain.fill(library, effect, layer) {
            library.report(&format!("the effect “{}” is left out: {error}", effect.file));
            chain.moves.clear();
        }
        chain.visible &= !chain.moves.is_empty();
        let steps: Vec<(Vec<&str>, Option<&str>)> = chain.moves.iter().map(Move::uses).collect();
        let (remembers, lasting) = habits(&steps, &chain.plans);
        (chain.remembers, chain.lasting) = (remembers, lasting);
        return chain;
    }

    // Prepares every pass, and tells whether all of them would draw the same as in the last frame.
    fn repeats(
        &mut self,
        stage: &Stage<'_>,
        (copied, shown): (&Draw, &Draw),
        previous: &Picture,
        outside: Find<'_, '_>,
        last: Option<usize>,
    ) -> bool {
        let mut same = true;
        self.still = 0;
        for (position, step) in self.moves.iter_mut().enumerate() {
            if let Some(painter) = step.painter() {
                let find = finder(|input| match input {
                    Input::Previous => Some(previous),
                    Input::Buffer(name) => self.buffers.get(name.as_str()),
                    other => outside(other),
                });
                same &= painter.repeats(stage, if Some(position) == last { shown } else { copied }, &find);
            }
            self.still += usize::from(same && position < self.lasting);
        }
        return same && !self.remembers;
    }

    fn retune(&mut self, constants: &[BTreeMap<String, Data>]) {
        for (painter, list) in self.moves.iter_mut().filter_map(Move::painter).zip(constants) {
            for (name, value) in list {
                painter.set(name, value);
            }
        }
    }

    fn prepare(&mut self, stage: &Stage<'_>, size: Vec2, layer_limit: u32) {
        if self.plans.iter().all(|buffer| self.buffers.contains_key(&buffer.name)) {
            return;
        }
        self.moves.iter_mut().filter_map(Move::painter).for_each(Painter::forget);
        for buffer in &self.plans {
            let (width, height) = match buffer.fit {
                #[allow(clippy::cast_precision_loss)]
                Some(fit) => pixels(size * (fit as f32 / size.max_element().max(1.0)), 1.0),
                None => pixels(size, buffer.scale),
            };
            let format = buffer_format(&buffer.format, stage.format);
            let limit = shrunk(layer_limit, buffer, size);
            self.buffers.insert(buffer.name.clone(), stage.library.gpu().canvas(width, height, limit, format));
        }
    }

    fn fill(&mut self, library: &Library, used: &EffectUse, layer: i64) -> Result<(), Error> {
        let effect = Effect::load(library.files(), &used.file)?;
        self.plans.clone_from(&effect.buffers);
        let names: Vec<String> = effect.buffers.iter().map(|buffer| buffer.name.clone()).collect();
        let find = |name: &str| {
            let own = names.iter().any(|known| known == name);
            return if own { Input::Buffer(name.to_string()) } else { input(library, name) };
        };
        let mut number = 0;
        for step in effect.steps {
            match step {
                Step::Copy { source, target } => self.moves.push(Move::Copy { source, target }),
                Step::Draw { mut pass, target, binds } => {
                    if let Some(change) = used.passes.get(number) {
                        pass.adjust(change);
                    }
                    number += 1;
                    let mut binds: Vec<(usize, Input)> = binds.iter().map(|(slot, name)| (*slot, find(name))).collect();
                    if !binds.iter().any(|(slot, _)| *slot == 0) && pass.texture(0).is_none() {
                        binds.push((0, Input::Previous));
                    }
                    let mut painter = Box::new(Painter::with(library, &pass, &binds, &[], &find)?);
                    painter.own(layer);
                    self.moves.push(Move::Draw { painter, target });
                }
            }
        }
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_proven_quad_can_be_culled_or_reduced() {
        let simple = Footprint { bounded: true, uniform: true };
        let size = Vec2::new(3840.0, 2160.0);
        let screen = Vec2::new(1280.0, 720.0);
        let mvp = flat(size);
        assert_eq!(simple.limit(mvp, size, screen, 3840), 1472);
        let off = Mat4::from_translation(Vec3::new(4.0, 0.0, 0.0)) * mvp;
        assert_eq!(simple.limit(off, size, screen, 3840), 0);
        assert_eq!(Footprint::default().limit(off, size, screen, 3840), 3840);
        assert_eq!(Footprint { uniform: false, ..simple }.limit(mvp, size, screen, 3840), 3840);
        assert!(simple.limit(Mat4::from_translation(Vec3::X) * mvp, size, screen, 3840) > 0);
    }

    #[test]
    fn layers_are_aligned_by_the_side_they_name() {
        let size = Vec2::new(100.0, 40.0);
        assert_eq!(alignment("center", size), Vec3::ZERO);
        assert_eq!(alignment("topleft", size), Vec3::new(50.0, -20.0, 0.0));
        assert_eq!(alignment("bottomright", size), Vec3::new(-50.0, 20.0, 0.0));
    }

    #[test]
    fn the_quad_starts_at_the_top_left_of_the_picture() {
        let list = quad(Vec2::new(4.0, 2.0), Vec2::new(0.5, 1.0));
        assert_eq!(list[..5], [-2.0, 1.0, 0.0, 0.0, 0.0]);
        assert_eq!(list[25..], [2.0, -1.0, 0.0, 0.5, 1.0]);
        let corner = flat(Vec2::new(4.0, 2.0)) * Vec4::new(-2.0, 1.0, 0.0, 1.0);
        assert_eq!(corner, Vec4::new(-1.0, 1.0, 0.0, 1.0));
    }

    #[test]
    fn effects_are_repeated_only_when_they_have_to_be() {
        let buffer = |name: &str| Buffer { name: name.into(), scale: 1.0, format: String::new(), fit: None };
        let buffers = ["half", "blurred"].map(buffer);
        let blur = [(vec![], Some("half")), (vec!["half"], Some("blurred")), (vec!["blurred"], None)];
        assert_eq!(habits(&blur, &buffers), (false, 2), "both buffers still hold what was drawn");
        let twice = [(vec![], Some("half")), (vec!["half"], Some("blurred")), (vec!["blurred"], Some("half"))];
        assert_eq!(habits(&twice, &buffers), (false, 0), "the first picture is painted over");
        let trail = [(vec!["half"], Some("blurred")), (vec!["blurred"], Some("half")), (vec!["half"], None)];
        assert_eq!(habits(&trail, &buffers), (true, 0), "it goes on from the last frame");
        assert_eq!(habits(&[(vec!["gone"], None)], &buffers), (false, 0), "a buffer that is not there tells nothing");
    }

    #[test]
    fn buffers_shrink_with_the_layer() {
        assert_eq!(pixels(Vec2::new(1920.0, 1080.0), 2.0), (960, 540));
        assert_eq!(pixels(Vec2::ZERO, 2.0), (1, 1));
        let half = Buffer { name: String::new(), scale: 2.0, format: String::new(), fit: None };
        let fitted = Buffer { fit: Some(512), ..half.clone() };
        let size = Vec2::new(4000.0, 1000.0);
        assert_eq!([4000, 2000].map(|limit| shrunk(limit, &half, size)), [2000, 1000]);
        assert_eq!(shrunk(2000, &fitted, size), 512);
        assert_eq!(
            buffer_format("rgba_backbuffer", wgpu::TextureFormat::Rgba16Float),
            wgpu::TextureFormat::Rgba16Float
        );
    }
}
