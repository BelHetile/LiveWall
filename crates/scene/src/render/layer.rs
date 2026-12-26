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
use crate::render::gpu::{Gpu, Picture, Sheet};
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

pub type Shape = (Mesh, wgpu::Buffer, Range<u32>, Option<wgpu::Buffer>);

#[derive(Clone)]
pub enum Input {
    Sheet(Rc<Sheet>),
    Previous,
    FrameBuffer,
    Buffer(String),
    Layer(i64),
}

pub struct Painter {
    compiled: Rc<Compiled>,
    uniforms: Uniforms,
    inputs: Vec<Input>,
    blending: Blending,
    bound: Option<Bound>,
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
}

struct Chain {
    moves: Vec<Move>,
    visible: bool,
    plans: Vec<Buffer>,
    buffers: BTreeMap<String, Picture>,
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
    composite: Option<[Picture; 2]>,
    limit: u32,
    current: usize,
    unit: wgpu::Buffer,
    quad: wgpu::Buffer,
    base_quad: wgpu::Buffer,
    passthrough: bool,
    fullscreen: bool,
    blended: bool,
    blending: Blending,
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
        return Ok(Self { compiled, uniforms, inputs: sources, blending: pass.blending, bound: None });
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

    pub fn stroke<'p>(
        &mut self,
        stage: &Stage<'_>,
        format: wgpu::TextureFormat,
        draw: &Draw,
        mesh: Shape,
        find: &dyn Fn(&Input) -> Option<&'p Picture>,
        look: (Option<Blending>, bool, bool),
    ) -> Stroke {
        let blank = stage.library.blank();
        let mut draw = draw.clone();
        let mut pictures: Vec<&Picture> = Vec::with_capacity(self.inputs.len());
        for (input, slot) in self.inputs.iter().zip(self.compiled.slots()) {
            let picture = match input {
                Input::Sheet(sheet) => sheet.at(draw.seconds).0,
                other => find(other).unwrap_or(&blank.pictures[0]),
            };
            if let Some(slot) = slot {
                draw.resolutions[*slot] = Vec4::from_array(picture.resolution());
            }
            pictures.push(picture);
        }
        for (slot, name) in self.compiled.shader.textures.iter().enumerate() {
            let read = self.compiled.slots().contains(&Some(slot));
            if let (false, Some(name)) = (read, name)
                && !name.starts_with("_rt_")
            {
                draw.resolutions[slot] = Vec4::from_array(stage.library.sheet(name).pictures[0].resolution());
            }
        }
        let (blending, clamped, premultiplied) = look;
        let gpu = stage.library.gpu();
        let mut batch = stage.library.batch();
        let places = self.uniforms.write(gpu, &mut batch, stage.frame, &draw);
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
        let chains = object.effects.iter().map(|effect| Chain::new(library, effect, object.id)).collect();
        let blending = pass.blending;
        let finish = if direct {
            None
        } else {
            let mut pass = material::passes(library.files(), PASSTHROUGH)?.swap_remove(0);
            pass.blending = blending;
            Some(Painter::new(library, &pass, &[(0, Input::Previous)], &last)?)
        };
        return Ok(Self {
            id: object.id,
            inner: plan.inner,
            referenced,
            size,
            seconds: 0.0,
            writing,
            skin,
            base,
            chains,
            finish,
            composite: None,
            limit: 0,
            current: 0,
            unit: library.vertices(&quad(Vec2::splat(2.0), Vec2::ONE)),
            quad: library.vertices(&quad(size, Vec2::ONE)),
            base_quad: library.vertices(&if passthrough { quad(Vec2::splat(2.0), Vec2::ONE) } else { quad(size, uv) }),
            passthrough,
            fullscreen: plan.fullscreen,
            blended: blend_mode > 0,
            blending,
        });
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
        return self.composite.as_ref().map(|pair| &pair[self.current]);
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
        let mvp = stage.frame.view_projection * world;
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
                stage.show(self.base.stroke(stage, stage.format, &draw, mesh, &outside, (None, true, false)));
            }
            return;
        }
        if !visible && !self.referenced {
            return;
        }
        let gpu = stage.library.gpu();
        if self.limit != stage.limit {
            self.limit = stage.limit;
            self.composite = None;
            self.chains.iter_mut().for_each(|chain| chain.buffers.clear());
        }
        for chain in self.chains.iter_mut().filter(|chain| chain.visible) {
            chain.prepare(stage, self.size);
        }
        let pair = self.composite.get_or_insert_with(|| {
            let (width, height) = pixels(self.size, 1.0);
            return [(); 2].map(|()| gpu.canvas(width, height, stage.limit, stage.format));
        });
        let projection = if self.passthrough { draw.effect_texture } else { flat(self.size) };
        let inner = Draw { projection, ..draw.clone() };
        let mesh = (Mesh::Quad, self.base_quad.clone(), 0..6, None);
        let look = (Some(Blending::Normal), true, false);
        let stroke = self.base.stroke(stage, stage.format, &inner, mesh, &outside, look);
        stage.hide(encoder, &pair[0], &stroke);
        self.current = 0;
        let copied = Draw { projection: Mat4::IDENTITY, effect: effect_texture, color: Vec4::ONE, ..draw.clone() };
        let shown = Draw { color: Vec4::ONE, ..draw.clone() };
        let straight = visible && !self.referenced && !self.blended && self.skin.is_none();
        let end = self.chains.iter().rposition(|chain| chain.visible).filter(|_| straight);
        let mut done = false;
        for (number, chain) in self.chains.iter_mut().enumerate().filter(|(_, chain)| chain.visible) {
            let end = Some(number) == end;
            let last = chain.moves.iter().rposition(|step| matches!(step, Move::Draw { target: None, .. }));
            for (position, step) in chain.moves.iter_mut().enumerate() {
                let (painter, target) = match step {
                    Move::Draw { painter, target } => (painter, target),
                    Move::Copy { source, target } => {
                        if let (Some(source), Some(target)) = (chain.buffers.get(source), chain.buffers.get(target)) {
                            copy(encoder, source, target);
                        }
                        continue;
                    }
                };
                let previous = &pair[self.current];
                let find = finder(|input| match input {
                    Input::Previous => Some(previous),
                    Input::Buffer(name) => chain.buffers.get(name.as_str()),
                    other => outside(other),
                });
                if end && Some(position) == last {
                    let mesh = (Mesh::Quad, self.quad.clone(), 0..6, None);
                    let look = (Some(self.blending), true, false);
                    stage.show(painter.stroke(stage, stage.format, &shown, mesh, &find, look));
                    done = true;
                    continue;
                }
                let output = match target {
                    Some(name) => chain.buffers.get(name.as_str()),
                    None => Some(&pair[1 - self.current]),
                };
                let Some(output) = output else { continue };
                let mesh = (Mesh::Quad, self.unit.clone(), 0..6, None);
                let look = (Some(Blending::Normal), false, false);
                let stroke = painter.stroke(stage, output.texture.format(), &copied, mesh, &find, look);
                stage.hide(encoder, output, &stroke);
                if target.is_none() {
                    self.current = 1 - self.current;
                }
            }
        }
        if !visible || done {
            return;
        }
        let mesh = shape(&self.quad);
        let previous = &pair[self.current];
        let find = finder(|input| if matches!(input, Input::Previous) { Some(previous) } else { outside(input) });
        if let Some(finish) = &mut self.finish {
            let look = (Some(self.blending), true, false);
            stage.show(finish.stroke(stage, stage.format, &shown, mesh, &find, look));
        }
    }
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
        let mut chain =
            Self { moves: Vec::new(), visible: effect.visible, plans: Vec::new(), buffers: BTreeMap::new() };
        if let Err(error) = chain.fill(library, effect, layer) {
            library.report(&format!("the effect “{}” is left out: {error}", effect.file));
            chain.moves.clear();
            chain.buffers.clear();
        }
        chain.visible &= !chain.moves.is_empty();
        return chain;
    }

    fn retune(&mut self, constants: &[BTreeMap<String, Data>]) {
        for (painter, list) in self.moves.iter_mut().filter_map(Move::painter).zip(constants) {
            for (name, value) in list {
                painter.set(name, value);
            }
        }
    }

    fn prepare(&mut self, stage: &Stage<'_>, size: Vec2) {
        if self.buffers.len() >= self.plans.len() {
            return;
        }
        for buffer in &self.plans {
            let (width, height) = match buffer.fit {
                #[allow(clippy::cast_precision_loss)]
                Some(fit) => pixels(size * (fit as f32 / size.max_element().max(1.0)), 1.0),
                None => pixels(size, buffer.scale),
            };
            let format = buffer_format(&buffer.format, stage.format);
            let limit = shrunk(stage.limit, buffer, size);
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
