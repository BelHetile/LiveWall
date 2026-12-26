use std::sync::Mutex;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceAllocSize, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow, kIOSurfaceColorSpace,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_metal::{MTLDevice, MTLPixelFormat, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage};
use scene::render::gpu::Gpu;
use scene::wgpu;
use scene::wgpu::hal;

use crate::cf::cf_ref;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
const PIXEL_FORMAT: u32 = u32::from_be_bytes(*b"BGRA");
const PIXEL: usize = 4;
const MAX_PAGES: usize = 4;

type Metal = hal::api::Metal;

#[derive(Clone)]
pub struct Frame(CFRetained<IOSurfaceRef>);

// IOSurfaces are made to be shared between threads and processes; only the reference moves here.
unsafe impl Send for Frame {}

pub enum News {
    Frame(Frame),
    Problem(String),
}

pub enum Drawn {
    New(Frame),
    // The frame on the screen still shows what this one would.
    Same,
    // Every page is on the screen or on its way there.
    Nowhere,
}

#[derive(Default)]
struct Slots {
    waiting: Option<Frame>,
    shown: Option<Frame>,
    problem: Option<String>,
    grip: Option<[f32; 4]>,
}

#[derive(Default)]
pub struct Exchange(Mutex<Slots>);

struct Page {
    frame: Frame,
    view: wgpu::TextureView,
}

#[derive(Default)]
pub struct Canvas {
    size: (u32, u32),
    pages: Vec<Page>,
}

impl Frame {
    pub fn surface(&self) -> &IOSurfaceRef {
        return &self.0;
    }
}

impl Exchange {
    pub fn offer(&self, frame: Frame) -> bool {
        return self.0.lock().is_ok_and(|mut slots| slots.waiting.replace(frame).is_none());
    }

    pub fn fail(&self, problem: String) {
        if let Ok(mut slots) = self.0.lock() {
            slots.problem = Some(problem);
        }
    }

    pub fn news(&self) -> Option<News> {
        let mut slots = self.0.lock().ok()?;
        if let Some(problem) = slots.problem.take() {
            return Some(News::Problem(problem));
        }
        let frame = slots.waiting.take()?;
        slots.shown = Some(frame.clone());
        return Some(News::Frame(frame));
    }

    pub fn regrip(&self, grip: Option<[f32; 4]>) -> bool {
        return self.0.lock().is_ok_and(|mut slots| std::mem::replace(&mut slots.grip, grip) != grip);
    }

    pub fn grip(&self) -> Option<[f32; 4]> {
        return self.0.lock().ok()?.grip;
    }

    fn uses(&self, frame: &Frame) -> bool {
        let id = frame.0.id();
        let same = |slot: &Option<Frame>| slot.as_ref().is_some_and(|other| other.0.id() == id);
        return self.0.lock().is_ok_and(|slots| same(&slots.waiting) || same(&slots.shown));
    }
}

impl Page {
    fn new(gpu: &Gpu, width: u32, height: u32) -> Option<Self> {
        let surface = surface(width, height)?;
        let view = picture(gpu, &surface, width, height)?.create_view(&wgpu::TextureViewDescriptor::default());
        return Some(Self { frame: Frame(surface), view });
    }
}

impl Canvas {
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        exchange: &Exchange,
        (width, height): (u32, u32),
        paint: impl FnOnce(&wgpu::TextureView) -> bool,
    ) -> Result<Drawn, String> {
        if self.size != (width, height) {
            self.pages.clear();
            self.size = (width, height);
        }
        let free = |page: &Page| !exchange.uses(&page.frame) && !page.frame.0.is_in_use();
        let index = match self.pages.iter().position(free) {
            Some(index) => index,
            None if self.pages.len() >= MAX_PAGES => return Ok(Drawn::Nowhere),
            None => {
                self.pages.push(Page::new(gpu, width, height).ok_or("cannot allocate a picture for the scene")?);
                self.pages.len() - 1
            }
        };
        let page = &self.pages[index];
        let drawn = paint(&page.view);
        gpu.wait().map_err(|error| error.to_string())?;
        return Ok(if drawn { Drawn::New(page.frame.clone()) } else { Drawn::Same });
    }
}

fn surface(width: u32, height: u32) -> Option<CFRetained<IOSurfaceRef>> {
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let (row_key, size_key) = unsafe { (kIOSurfaceBytesPerRow, kIOSurfaceAllocSize) };
    let row = IOSurfaceRef::align_property(row_key, width * PIXEL);
    let size = IOSurfaceRef::align_property(size_key, row * height);
    let keys = unsafe {
        [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, row_key, size_key, kIOSurfacePixelFormat]
    };
    let format = usize::try_from(PIXEL_FORMAT).ok()?;
    let numbers = [width, height, PIXEL, row, size, format]
        .map(|number| CFNumber::new_i64(i64::try_from(number).unwrap_or(i64::MAX)));
    let values: Vec<&CFType> = numbers.iter().map(|number| cf_ref(&**number)).collect();
    let properties = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let properties: &CFDictionary = unsafe { (*properties).cast_unchecked() };
    let surface = unsafe { IOSurfaceRef::new(properties) }?;
    unsafe { surface.set_value(kIOSurfaceColorSpace, cf_ref(kCGColorSpaceSRGB)) };
    return Some(surface);
}

fn picture(gpu: &Gpu, surface: &IOSurfaceRef, width: u32, height: u32) -> Option<wgpu::Texture> {
    let device = unsafe { gpu.device.as_hal::<Metal>() }?;
    let note = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::BGRA8Unorm,
            usize::try_from(width).ok()?,
            usize::try_from(height).ok()?,
            false,
        )
    };
    note.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    let raw = device.raw_device().newTextureWithDescriptor_iosurface_plane(&note, surface, 0)?;
    let extent = hal::CopyExtent { width, height, depth: 1 };
    let wrapped =
        unsafe { hal::metal::Device::texture_from_raw(raw, FORMAT, MTLTextureType::Type2D, 1, 1, extent, None) };
    let descriptor = wgpu::TextureDescriptor {
        label: Some("page"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    };
    let state = wgpu::wgt::TextureUses::UNINITIALIZED;
    return Some(unsafe { gpu.device.create_texture_from_hal::<Metal>(wrapped, &descriptor, state, false) });
}

#[cfg(test)]
pub mod tests {
    use objc2_io_surface::IOSurfaceLockOptions;

    use super::*;

    pub fn first_pixel(frame: &Frame) -> [u8; 4] {
        let surface = frame.surface();
        unsafe { surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
        let pixel = unsafe { *surface.base_address().cast::<[u8; 4]>().as_ptr() };
        unsafe { surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
        return pixel;
    }

    fn fill(gpu: &Gpu, target: &wgpu::TextureView, color: wgpu::Color) {
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(color), store: wgpu::StoreOp::Store },
            })],
            ..wgpu::RenderPassDescriptor::default()
        }));
        gpu.queue.submit([encoder.finish()]);
    }

    #[test]
    fn pages_are_drawn_handed_over_and_reused() {
        let Ok(gpu) = Gpu::open() else { return };
        let (mut canvas, exchange) = (Canvas::default(), Exchange::default());
        let mut draw = |color: wgpu::Color| {
            let paint = |target: &wgpu::TextureView| {
                fill(&gpu, target, color);
                return true;
            };
            let Ok(Drawn::New(page)) = canvas.draw(&gpu, &exchange, (64, 32), paint) else { panic!("a free page") };
            return page;
        };
        let first = draw(wgpu::Color::RED);
        assert_eq!(first_pixel(&first), [0, 0, 255, 255], "blue, green, red, alpha");
        assert_eq!((first.surface().width(), first.surface().height()), (64, 32));
        assert!(exchange.offer(first.clone()), "the main thread hears about the first frame");
        assert!(!exchange.offer(first.clone()), "but not again until it has taken it");
        let second = draw(wgpu::Color::GREEN);
        assert_ne!(second.0.id(), first.0.id(), "a waiting frame is left alone");
        assert!(matches!(exchange.news(), Some(News::Frame(frame)) if frame.0.id() == first.0.id()));
        assert!(exchange.news().is_none());
        assert_eq!(draw(wgpu::Color::BLUE).0.id(), second.0.id(), "a page nobody shows is used again");
        assert_eq!(first_pixel(&first), [0, 0, 255, 255], "the shown frame stays as it was");
        assert!(matches!(canvas.draw(&gpu, &exchange, (64, 32), |_| false), Ok(Drawn::Same)));
        exchange.fail("broken".to_string());
        assert!(matches!(exchange.news(), Some(News::Problem(problem)) if problem == "broken"));
    }
}
