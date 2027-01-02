use std::sync::atomic::{AtomicU64, Ordering};

use crate::Error;
use crate::texture::{Format, Frame, Mip, Texture};

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
const BATCH: u64 = 64 << 10;

pub fn fresh_key() -> u64 {
    return NEXT_KEY.fetch_add(1, Ordering::Relaxed);
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub compressed: bool,
    pub max_side: u32,
    samplers: [wgpu::Sampler; 4],
}

pub struct Picture {
    pub view: wgpu::TextureView,
    pub texture: wgpu::Texture,
    pub key: u64,
    pub size: [f32; 2],
    pub content: [f32; 2],
    pub smooth: bool,
    pub clamped: bool,
}

// The numbers for all passes of a frame, which travel to the GPU together: a trip for each pass would cost the processor
// more than the rest of the frame.
pub struct Batch {
    pub buffer: wgpu::Buffer,
    pub key: u64,
    bytes: Vec<u8>,
    full: Vec<(wgpu::Buffer, Vec<u8>)>,
    step: usize,
}

pub struct Sheet {
    pub pictures: Vec<Picture>,
    pub frames: Vec<Frame>,
    pub code: i64,
    // A film, whose picture changes by itself.
    pub moving: bool,
    seconds: f32,
}

impl Gpu {
    pub fn open() -> Result<Self, Error> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        return pollster::block_on(Self::new(&instance, None));
    }

    pub fn wait(&self) -> Result<(), Error> {
        let done = self.device.poll(wgpu::PollType::wait_indefinitely());
        return done.map(|_| ()).map_err(|error| Error::Gpu(error.to_string()));
    }

    pub async fn new(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Self, Error> {
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: surface,
            ..wgpu::RequestAdapterOptions::default()
        };
        let adapter = instance.request_adapter(&options).await.map_err(|error| Error::Gpu(error.to_string()))?;
        let compressed = adapter.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let limits = adapter.limits();
        let max_side = limits.max_texture_dimension_2d;
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("scene"),
            required_features: if compressed {
                wgpu::Features::TEXTURE_COMPRESSION_BC
            } else {
                wgpu::Features::empty()
            },
            required_limits: wgpu::Limits { max_texture_dimension_2d: max_side, ..wgpu::Limits::default() },
            ..wgpu::DeviceDescriptor::default()
        };
        let (device, queue) =
            adapter.request_device(&descriptor).await.map_err(|error| Error::Gpu(error.to_string()))?;
        let sampler = |smooth: bool, clamped: bool| {
            let filter = if smooth { wgpu::FilterMode::Linear } else { wgpu::FilterMode::Nearest };
            let address = if clamped { wgpu::AddressMode::ClampToEdge } else { wgpu::AddressMode::Repeat };
            return device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: address,
                address_mode_v: address,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: if smooth { wgpu::MipmapFilterMode::Linear } else { wgpu::MipmapFilterMode::Nearest },
                ..wgpu::SamplerDescriptor::default()
            });
        };
        let samplers = [sampler(false, false), sampler(false, true), sampler(true, false), sampler(true, true)];
        return Ok(Self { device, queue, compressed, max_side, samplers });
    }

    pub fn sampler(&self, smooth: bool, clamped: bool) -> &wgpu::Sampler {
        return &self.samplers[usize::from(smooth) * 2 + usize::from(clamped)];
    }

    pub fn target(&self, width: u32, height: u32, format: wgpu::TextureFormat) -> Picture {
        let (width, height) = (width.clamp(1, self.max_side), height.clamp(1, self.max_side));
        meter!(allocations);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        return Picture::new(texture, [width, height], true, true);
    }

    pub fn canvas(&self, width: u32, height: u32, limit: u32, format: wgpu::TextureFormat) -> Picture {
        let reduce = (whole(limit) / whole(width.max(height))).min(1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fitted = |length: u32| ((whole(length) * reduce).round() as u32).max(1);
        let size = [width, height].map(whole);
        return Picture { size, content: size, ..self.target(fitted(width), fitted(height), format) };
    }

    pub fn film(&self, width: u32, height: u32) -> Sheet {
        meter!(allocations);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("film"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        return Sheet { moving: true, ..Sheet::single(Picture::new(texture, [width, height], true, true)) };
    }

    pub fn refill(&self, picture: &Picture, pixels: &[u8], row: u32) {
        let size = picture.texture.size();
        self.queue.write_texture(
            picture.texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(size.height) },
            size,
        );
    }

    pub fn letters(&self, width: u32, height: u32, coverage: &[u8], finish: &mut dyn FnMut(&Picture)) -> Sheet {
        let mip = Mip { width, height, data: coverage.to_vec() };
        let picture = self.upload(Format::R8, &[mip], [width, height], (true, true, true));
        finish(&picture);
        return Sheet { code: Format::R8.code(), ..Sheet::single(picture) };
    }

    pub fn pixels(&self, width: u32, height: u32, rgba: &[u8], clamped: bool) -> Picture {
        let mip = Mip { width, height, data: rgba.to_vec() };
        return self.upload(Format::Rgba8, &[mip], [width, height], (true, clamped, false));
    }

    fn upload(&self, format: Format, mips: &[Mip], content: [u32; 2], look: (bool, bool, bool)) -> Picture {
        let (smooth, clamped, mipped) = look;
        let blocks = format.block();
        let (width, height) = mips.first().map_or((1, 1), |mip| (mip.width.max(1), mip.height.max(1)));
        let (width, height) = (width.next_multiple_of(blocks), height.next_multiple_of(blocks));
        let levels = complete_levels(mips, width, height, blocks);
        let built = mipped && levels == 1 && blocks == 1;
        let all = if built { width.max(height).ilog2() + 1 } else { u32::try_from(levels).unwrap_or(1) };
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        meter!(allocations);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: all,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: format.gpu(),
            usage: if built { usage | wgpu::TextureUsages::RENDER_ATTACHMENT } else { usage },
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for (level, mip) in mips.iter().take(levels).enumerate() {
            let (across, down) = (mip.width.div_ceil(blocks), mip.height.div_ceil(blocks));
            let row = u32::try_from(format.byte_length(mip.width, 1.max(blocks))).unwrap_or(0);
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: u32::try_from(level).unwrap_or(0),
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &mip.data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(down) },
                wgpu::Extent3d { width: across * blocks, height: down * blocks, depth_or_array_layers: 1 },
            );
        }
        let mut picture = Picture::new(texture, [width, height], smooth, clamped);
        picture.content = content.map(whole);
        return picture;
    }

    pub fn sheet(&self, texture: &Texture, finish: &mut dyn FnMut(&Picture)) -> Result<Sheet, Error> {
        if matches!(texture.format, Format::Bc1 | Format::Bc2 | Format::Bc3 | Format::Bc7) && !self.compressed {
            return Err(Error::Unsupported("block compression on this GPU".to_string()));
        }
        let mut pictures = Vec::with_capacity(texture.images.len());
        for mips in &texture.images {
            let first = mips.iter().position(|mip| mip.width.max(mip.height) <= self.max_side);
            let mips = &mips[first.ok_or(Error::Format("the texture is too large"))?..];
            let (width, height) = mips.first().map_or((1, 1), |mip| (mip.width, mip.height));
            let content = [
                used(texture.content_width, texture.width, width),
                used(texture.content_height, texture.height, height),
            ];
            let look = (texture.smooth, texture.clamped, texture.mipped);
            let picture = self.upload(texture.format, mips, content, look);
            if picture.texture.usage().contains(wgpu::TextureUsages::RENDER_ATTACHMENT) {
                finish(&picture);
            }
            pictures.push(picture);
        }
        if pictures.is_empty() {
            return Err(Error::Format("the texture has no image"));
        }
        let seconds = texture.frames.iter().map(|frame| frame.seconds.max(0.0)).sum();
        let (frames, code) = (texture.frames.clone(), texture.format.code());
        return Ok(Sheet { pictures, frames, code, moving: false, seconds });
    }
}

#[allow(clippy::cast_precision_loss)]
fn whole(side: u32) -> f32 {
    return side as f32;
}

fn used(content: u32, padded: u32, actual: u32) -> u32 {
    if content == 0 || padded == 0 || content >= padded || actual == content {
        return actual;
    }
    let part = u64::from(content) * u64::from(actual) / u64::from(padded);
    return u32::try_from(part).unwrap_or(actual).clamp(1, actual.max(1));
}

fn complete_levels(mips: &[Mip], width: u32, height: u32, blocks: u32) -> usize {
    let mut levels = 0;
    for (level, mip) in mips.iter().enumerate() {
        let expected = [width, height].map(|side| (side >> level).max(1).next_multiple_of(blocks));
        let given = [mip.width, mip.height].map(|side| side.max(1).next_multiple_of(blocks));
        if expected != given || (level > 0 && (width >> level == 0 || height >> level == 0)) {
            break;
        }
        levels = level + 1;
    }
    return levels.max(1);
}

impl Batch {
    pub fn new(gpu: &Gpu) -> Self {
        let step = gpu.device.limits().min_uniform_buffer_offset_alignment as usize;
        return Self { buffer: Self::buffer(gpu, BATCH), key: 0, bytes: Vec::new(), full: Vec::new(), step };
    }

    fn buffer(gpu: &Gpu, size: u64) -> wgpu::Buffer {
        meter!(allocations);
        return gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("numbers"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
    }

    // Both parts end up in the same buffer, and the answer is where. Even an empty part has a place of its own.
    pub fn add(&mut self, gpu: &Gpu, parts: [&[u8]; 2]) -> [u32; 2] {
        let [first, second] = parts.map(|part| part.len().max(1).next_multiple_of(self.step));
        if (self.bytes.len() + first + second) as u64 > self.buffer.size() {
            let larger = Self::buffer(gpu, (self.buffer.size() * 2).max((first + second) as u64));
            self.full.push((std::mem::replace(&mut self.buffer, larger), std::mem::take(&mut self.bytes)));
            self.key += 1;
        }
        let start = self.bytes.len();
        let places = [start, start + first];
        self.bytes.resize(start + first + second, 0);
        for (place, part) in places.into_iter().zip(parts) {
            self.bytes[place..place + part.len()].copy_from_slice(part);
        }
        return places.map(|place| u32::try_from(place).unwrap_or(u32::MAX));
    }

    pub fn send(&mut self, gpu: &Gpu) {
        for (buffer, bytes) in self.full.drain(..) {
            meter!(writes);
            gpu.queue.write_buffer(&buffer, 0, &bytes);
        }
        meter!(writes);
        gpu.queue.write_buffer(&self.buffer, 0, &self.bytes);
        self.bytes.clear();
    }

    pub fn clear(&mut self) {
        self.full.clear();
        self.bytes.clear();
    }
}

impl Picture {
    fn new(texture: wgpu::Texture, size: [u32; 2], smooth: bool, clamped: bool) -> Self {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let size = size.map(whole);
        return Self { view, texture, key: fresh_key(), size, content: size, smooth, clamped };
    }

    pub fn resolution(&self) -> [f32; 4] {
        return [self.size[0], self.size[1], self.content[0], self.content[1]];
    }
}

impl Sheet {
    pub fn single(picture: Picture) -> Self {
        return Self { pictures: vec![picture], frames: Vec::new(), code: 0, moving: false, seconds: 0.0 };
    }

    pub fn reel(&self) -> (f32, f32) {
        #[allow(clippy::cast_precision_loss)]
        let count = self.frames.len() as f32;
        return if self.seconds > 0.0 { (count / self.seconds, count) } else { (30.0, count) };
    }

    pub fn size(&self) -> [f32; 2] {
        if let Some(frame) = self.frames.first() {
            let side = |axis: [f32; 2]| axis[0].hypot(axis[1]);
            return [side(frame.x_axis), side(frame.y_axis)];
        }
        return self.pictures[0].content;
    }

    pub fn at(&self, seconds: f64) -> (&Picture, Option<&Frame>) {
        if self.frames.is_empty() {
            return (&self.pictures[0], None);
        }
        let mut left = if self.seconds > 0.0 { seconds.max(0.0) % f64::from(self.seconds) } else { 0.0 };
        let mut current = &self.frames[0];
        for frame in &self.frames {
            current = frame;
            left -= f64::from(frame.seconds.max(0.0));
            if left < 0.0 {
                break;
            }
        }
        return (self.pictures.get(current.image).unwrap_or(&self.pictures[0]), Some(current));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mip(width: u32, height: u32) -> Mip {
        return Mip { width, height, data: Vec::new() };
    }

    #[test]
    fn padding_only_counts_when_the_pixels_have_it() {
        assert_eq!(used(1080, 2048, 2048), 1080, "stored with padding");
        assert_eq!(used(1080, 2048, 1080), 1080, "stored as a plain picture");
        assert_eq!(used(1080, 2048, 1024), 540, "a smaller mip");
        assert_eq!(used(0, 0, 64), 64);
    }

    #[test]
    fn only_mips_the_gpu_accepts_are_used() {
        let chain = [mip(8, 8), mip(4, 4), mip(2, 2), mip(1, 1)];
        assert_eq!(complete_levels(&chain, 8, 8, 1), 4);
        assert_eq!(complete_levels(&chain, 8, 8, 4), 4);
        assert_eq!(complete_levels(&[mip(8, 8), mip(3, 3)], 8, 8, 1), 1);
        assert_eq!(complete_levels(&[mip(8, 2), mip(4, 1), mip(2, 1)], 8, 2, 1), 2);
        assert_eq!(complete_levels(&[], 1, 1, 1), 1);
    }
}
