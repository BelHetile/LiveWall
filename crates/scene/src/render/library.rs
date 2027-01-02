use std::cell::{Cell, RefCell, RefMut};
use std::collections::HashMap;
use std::rc::Rc;

use glam::Vec2;

use crate::Error;
use crate::document::{Content, Document};
use crate::files::Files;
use crate::material::{Pass, Setup, Shader};
use crate::render::gpu::{Batch, Gpu, Picture, Sheet};
use crate::render::open;
use crate::render::post::Post;
use crate::render::shade::{Compiled, Frame, Stroke};
use crate::text::{Fonts, Written};
use crate::texture::Texture;

const SHADER_VERSION: i64 = 60;
const SYSTEM_FONT: &str = "systemfont_";
const SYSTEM_TEXTURE: char = '$';
const DEFAULT_FONT: &str = "fonts/NotoSans-Regular.ttf";
const SQUARE: [u32; 6] = [0, 1, 2, 2, 1, 3];
const MIN_SQUARES: u32 = 256;

pub trait Film {
    fn size(&self) -> (u32, u32);
    fn frame(&mut self, seconds: f64, show: &mut dyn FnMut(&[u8], u32));
}

pub trait Host {
    fn film(&self, _bytes: &[u8]) -> Option<Box<dyn Film>> {
        return None;
    }

    fn font(&self, _family: &str) -> Option<Vec<u8>> {
        return None;
    }

    fn spare_fonts(&self) -> Vec<Vec<u8>> {
        return Vec::new();
    }

    fn daytime(&self) -> f32 {
        return 0.5;
    }
}

pub struct Plain;

impl Host for Plain {}

#[derive(Default)]
struct PendingFrame {
    pixels: Vec<u8>,
    row: u32,
    ready: bool,
}

impl PendingFrame {
    fn replace(&mut self, pixels: &[u8], row: u32) {
        self.pixels.clear();
        self.pixels.extend_from_slice(pixels);
        self.row = row;
        self.ready = true;
    }

    fn take(&mut self) -> Option<(&[u8], u32)> {
        return std::mem::take(&mut self.ready).then_some((&self.pixels, self.row));
    }
}

struct Reel {
    film: Box<dyn Film>,
    sampled: Option<u64>,
    latest: PendingFrame,
    revision: u64,
}

pub struct Library {
    files: Files,
    pub composite_inputs: Cell<bool>,
    gpu: Rc<Gpu>,
    host: Rc<dyn Host>,
    format: wgpu::TextureFormat,
    size: Vec2,
    lights: usize,
    sheets: RefCell<HashMap<String, Rc<Sheet>>>,
    shaders: RefCell<HashMap<String, Rc<Compiled>>>,
    fonts: RefCell<HashMap<String, Rc<Fonts>>>,
    reels: RefCell<HashMap<u64, Reel>>,
    post: RefCell<Post>,
    batch: RefCell<Batch>,
    blank: Rc<Sheet>,
    zeros: wgpu::Buffer,
    squares: RefCell<Option<wgpu::Buffer>>,
    problems: RefCell<Vec<String>>,
}

pub struct Stage<'a> {
    pub library: &'a Library,
    pub frame: &'a Frame,
    pub scene: &'a Picture,
    pub backdrop: &'a Picture,
    pub format: wgpu::TextureFormat,
    pub limit: u32,
    pub clear: Cell<Option<wgpu::Color>>,
    pub strokes: RefCell<Vec<Stroke>>,
    // The painters at work in this frame, in their order, and whether any of them draws something new.
    pub painters: RefCell<Vec<u64>>,
    pub moves: Cell<bool>,
    pub film: Cell<bool>,
    pub feedback: Cell<bool>,
}

impl Stage<'_> {
    pub fn show(&self, stroke: Stroke) {
        self.strokes.borrow_mut().push(stroke);
    }

    pub fn hide(&self, encoder: &mut wgpu::CommandEncoder, target: &Picture, stroke: &Stroke) {
        let mut pass = open(encoder, target, Some(wgpu::Color::TRANSPARENT));
        pass.set_vertex_buffer(1, self.library.zeros().slice(..));
        stroke.draw(&mut pass);
    }

    // Draws all that waits to be shown in one pass: each one makes the GPU read the whole screen and write it back.
    pub fn flush(&self, encoder: &mut wgpu::CommandEncoder) {
        let (clear, strokes) = (self.clear.take(), self.strokes.take());
        if clear.is_none() && strokes.is_empty() {
            return;
        }
        let mut pass = open(encoder, self.scene, clear);
        pass.set_vertex_buffer(1, self.library.zeros().slice(..));
        for stroke in &strokes {
            stroke.draw(&mut pass);
        }
    }
}

impl Library {
    pub fn new(gpu: Rc<Gpu>, files: Files, document: &Document, host: Rc<dyn Host>) -> Self {
        let general = &document.general;
        let format = if general.hdr { wgpu::TextureFormat::Rgba16Float } else { wgpu::TextureFormat::Rgba8Unorm };
        let blank = Rc::new(Sheet::single(gpu.pixels(1, 1, &[255; 4], false)));
        meter!(allocations);
        let zeros = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("zeros"),
            size: 64,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let lights = document.objects.iter().filter(|object| matches!(object.content, Content::Light(_))).count();
        let (post, batch) = (RefCell::new(Post::new(&gpu)), RefCell::new(Batch::new(&gpu)));
        return Self {
            files,
            composite_inputs: Cell::new(false),
            gpu,
            host,
            format,
            size: general.size,
            lights,
            sheets: RefCell::new(HashMap::new()),
            shaders: RefCell::new(HashMap::new()),
            fonts: RefCell::new(HashMap::new()),
            reels: RefCell::default(),
            post,
            batch,
            blank,
            zeros,
            squares: RefCell::new(None),
            problems: RefCell::new(Vec::new()),
        };
    }

    pub fn release_unused(&self) {
        let mut reels = self.reels.borrow_mut();
        self.sheets.borrow_mut().retain(|_, sheet| {
            let kept = Rc::strong_count(sheet) > 1;
            if !kept && sheet.moving {
                reels.remove(&sheet.pictures[0].key);
            }
            kept
        });
        self.fonts.borrow_mut().retain(|_, fonts| Rc::strong_count(fonts) > 1);
        self.shaders.borrow_mut().retain(|_, compiled| Rc::strong_count(compiled) > 1);
    }

    pub fn files(&self) -> &Files {
        return &self.files;
    }

    pub fn gpu(&self) -> &Gpu {
        return &self.gpu;
    }

    pub fn gpu_handle(&self) -> Rc<Gpu> {
        return Rc::clone(&self.gpu);
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        return self.format;
    }

    pub fn scene_size(&self) -> Vec2 {
        return self.size;
    }

    pub fn daytime(&self) -> f32 {
        return self.host.daytime();
    }

    pub fn post(&self) -> RefMut<'_, Post> {
        return self.post.borrow_mut();
    }

    pub fn batch(&self) -> RefMut<'_, Batch> {
        return self.batch.borrow_mut();
    }

    pub fn blank(&self) -> Rc<Sheet> {
        return Rc::clone(&self.blank);
    }

    pub fn zeros(&self) -> &wgpu::Buffer {
        return &self.zeros;
    }

    pub fn problems(&self) -> Vec<String> {
        return self.problems.borrow().clone();
    }

    pub fn listens(&self) -> bool {
        return self.shaders.borrow().values().any(|shader| shader.listens);
    }

    pub fn report(&self, problem: &str) {
        let mut problems = self.problems.borrow_mut();
        if !problems.iter().any(|known| known == problem) {
            problems.push(problem.to_string());
        }
    }

    pub fn vertices(&self, data: &[f32]) -> wgpu::Buffer {
        return self.fill(None, data);
    }

    pub fn fill(&self, buffer: Option<wgpu::Buffer>, data: &[f32]) -> wgpu::Buffer {
        let bytes: &[u8] = bytemuck::cast_slice(data);
        let size = bytes.len().max(4) as u64;
        let buffer = buffer.filter(|buffer| buffer.size() >= size).unwrap_or_else(|| {
            meter!(allocations);
            return self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("vertices"),
                size: size.next_power_of_two(),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        });
        meter!(writes);
        self.gpu.queue.write_buffer(&buffer, 0, bytes);
        return buffer;
    }

    // The triangles of `count` squares given by their four corners. One buffer serves all that is made of squares.
    pub fn squares(&self, count: u32) -> wgpu::Buffer {
        let mut known = self.squares.borrow_mut();
        let size = u64::from(count) * SQUARE.len() as u64 * size_of::<u32>() as u64;
        if let Some(buffer) = known.as_ref().filter(|buffer| buffer.size() >= size) {
            return buffer.clone();
        }
        let list = 0..count.max(MIN_SQUARES).next_power_of_two();
        let buffer =
            self.indices(&list.flat_map(|index| SQUARE.map(|corner| index * 4 + corner)).collect::<Vec<u32>>());
        *known = Some(buffer.clone());
        return buffer;
    }

    pub fn indices(&self, data: &[u32]) -> wgpu::Buffer {
        let bytes: &[u8] = bytemuck::cast_slice(data);
        meter!(allocations);
        let buffer = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("indices"),
            size: bytes.len().max(4) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        meter!(writes);
        self.gpu.queue.write_buffer(&buffer, 0, bytes);
        return buffer;
    }

    pub fn sheet(&self, name: &str) -> Rc<Sheet> {
        if let Some(sheet) = self.sheets.borrow().get(name) {
            return Rc::clone(sheet);
        }
        let loaded = if name.starts_with(SYSTEM_TEXTURE) { Ok(self.clear()) } else { self.load(name) };
        let sheet = loaded.unwrap_or_else(|error| {
            if !name.starts_with("_alias_") {
                self.report(&format!("the texture “{name}” is left out: {error}"));
            }
            return self.blank();
        });
        self.sheets.borrow_mut().insert(name.to_string(), Rc::clone(&sheet));
        return sheet;
    }

    fn clear(&self) -> Rc<Sheet> {
        return Rc::new(Sheet::single(self.gpu.pixels(1, 1, &[0; 4], true)));
    }

    fn shrink(&self, picture: &Picture) {
        self.post.borrow_mut().shrink(&self.gpu, picture);
    }

    fn load(&self, name: &str) -> Result<Rc<Sheet>, Error> {
        let file = format!("materials/{name}.tex");
        let bytes = self.files.bytes(&file).ok_or(Error::Missing(file))?;
        let texture = Texture::parse(&bytes)?;
        return match &texture.video {
            Some(video) => Ok(self.film(video)),
            None => self.gpu.sheet(&texture, &mut |picture| self.shrink(picture)).map(Rc::new),
        };
    }

    pub fn letters(&self, written: &Written) -> Rc<Sheet> {
        let finish = &mut |picture: &Picture| self.shrink(picture);
        return Rc::new(self.gpu.letters(written.width, written.height, &written.coverage, finish));
    }

    fn film(&self, video: &[u8]) -> Rc<Sheet> {
        let film = self.host.film(video).filter(|film| film.size().0 > 0 && film.size().1 > 0);
        let Some(film) = film else {
            self.report("a film inside the scene cannot be played");
            return self.clear();
        };
        let (width, height) = film.size();
        if width.max(height) > self.gpu.max_side {
            self.report("a film inside the scene exceeds the GPU texture limit");
            return self.clear();
        }
        let sheet = Rc::new(self.gpu.film(width, height));
        let key = sheet.pictures[0].key;
        self.reels
            .borrow_mut()
            .insert(key, Reel { film, sampled: None, latest: PendingFrame::default(), revision: key });
        return sheet;
    }

    pub fn sample(&self, sheet: &Sheet, seconds: f64) {
        let mut reels = self.reels.borrow_mut();
        let Some(reel) = reels.get_mut(&sheet.pictures[0].key) else { return };
        if reel.sampled.replace(seconds.to_bits()) == Some(seconds.to_bits()) {
            return;
        }
        let (width, height) = reel.film.size();
        reel.film.frame(seconds, &mut |pixels, row| {
            let Some(length) = (row as usize).checked_mul(height as usize) else { return };
            if row < width.saturating_mul(4) || length > 128 << 20 {
                return;
            }
            let Some(pixels) = pixels.get(..length) else { return };
            reel.latest.replace(pixels, row);
            reel.revision = super::gpu::fresh_key();
        });
    }

    #[cfg(test)]
    pub(super) fn pending_frames(&self) -> usize {
        self.reels.borrow().values().filter(|reel| reel.latest.ready).count()
    }

    pub fn present(&self, picture: &Picture) -> u64 {
        let mut reels = self.reels.borrow_mut();
        let Some(reel) = reels.get_mut(&picture.key) else { return picture.key };
        if let Some((pixels, row)) = reel.latest.take() {
            self.gpu.refill(picture, pixels, row);
        }
        return reel.revision;
    }

    pub fn fonts(&self, name: &str) -> Result<Rc<Fonts>, Error> {
        if let Some(fonts) = self.fonts.borrow().get(name) {
            return Ok(Rc::clone(fonts));
        }
        let own = match name.strip_prefix(SYSTEM_FONT) {
            Some(family) => self.host.font(family),
            None => self.files.bytes(name).map(std::borrow::Cow::into_owned),
        };
        let spare = || {
            let host = Rc::clone(&self.host);
            return Box::new(move || host.spare_fonts());
        };
        let fonts = if let Some(fonts) = own.and_then(|bytes| Fonts::new(bytes, spare()).ok()) {
            fonts
        } else {
            self.report(&format!("the font “{name}” is replaced"));
            let bytes = self.files.bytes(DEFAULT_FONT).ok_or_else(|| Error::Missing(name.to_string()))?;
            Fonts::new(bytes.into_owned(), spare())?
        };
        let fonts = Rc::new(fonts);
        self.fonts.borrow_mut().insert(name.to_string(), Rc::clone(&fonts));
        return Ok(fonts);
    }

    pub fn compile(&self, pass: &Pass, setup: &Setup<'_>) -> Result<Rc<Compiled>, Error> {
        let mut defines = setup.defines.to_vec();
        defines.extend([
            ("HLSL", 1),
            ("SHADERVERSION", SHADER_VERSION),
            ("SCENE_ORTHO", 1),
            ("HDR", i64::from(self.format == wgpu::TextureFormat::Rgba16Float)),
            ("LIGHT_COUNT", i64::try_from(self.lights.max(1)).unwrap_or(1)),
        ]);
        let given: Vec<bool> = pass.textures.iter().map(Option::is_some).collect();
        let key = format!("{} {:?} {given:?} {defines:?} {:?}", pass.shader, pass.combos, setup.formats);
        if let Some(compiled) =
            self.shaders.borrow().get(&key).filter(|found| found.shader.textures[..] == names(pass, found))
        {
            return Ok(Rc::clone(compiled));
        }
        let shader = Shader::load(&self.files, pass, &Setup { defines: &defines, formats: setup.formats })?;
        let compiled = Rc::new(Compiled::new(&self.gpu, shader)?);
        self.shaders.borrow_mut().insert(key, Rc::clone(&compiled));
        return Ok(compiled);
    }
}

fn names(pass: &Pass, compiled: &Compiled) -> Vec<Option<String>> {
    return compiled
        .shader
        .textures
        .iter()
        .enumerate()
        .map(|(slot, known)| pass.texture(slot).map(str::to_string).or_else(|| known.clone()))
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_film_frame_waits_for_the_next_draw() {
        let mut pending = PendingFrame::default();
        for value in 0..120 {
            pending.replace(&[value; 32], 16);
        }
        assert_eq!(pending.pixels.len(), 32);
        assert_eq!(pending.take(), Some((&[119; 32][..], 16)));
        assert_eq!(pending.take(), None);
    }
}
