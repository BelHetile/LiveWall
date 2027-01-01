use std::io::Write;

use super::SceneRenderer;
use crate::render::context::GpuContext;
use crate::render::error::{RenderError, Result};

pub(super) struct OffscreenReadback {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) format: wgpu::TextureFormat,
    pub(super) padded_bpr: u32,
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) buffer: wgpu::Buffer,
}

fn encode_png(
    rgba: &[u8],
    width: u32,
    height: u32,
    out: &mut Vec<u8>,
) -> std::result::Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;
    stream.write_all(rgba)?;
    stream.finish()?;
    return writer.finish();
}

impl SceneRenderer {
    pub fn render_to_rgba(
        &mut self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) -> Result<Vec<u8>> {
        let bgra = match self.target_format {
            wgpu::TextureFormat::Rgba8Unorm => false,
            wgpu::TextureFormat::Bgra8Unorm => true,
            other => {
                return Err(RenderError::Io(format!(
                    "render_to_rgba needs an 8-bit RGBA or BGRA target, got {other:?}"
                )));
            }
        };
        let w = width.max(1);
        let h = height.max(1);
        let unpadded_bpr = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let buf_size = u64::from(padded_bpr) * u64::from(h);
        let offscreen = match self.offscreen_readback.take() {
            Some(existing)
                if existing.width == w
                    && existing.height == h
                    && existing.format == self.target_format
                    && existing.padded_bpr == padded_bpr =>
            {
                existing
            }
            _ => {
                let extent = wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                };
                let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                    label: Some("scene-offscreen-target"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.target_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                    label: Some("scene-offscreen-readback"),
                    size: buf_size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                OffscreenReadback {
                    width: w,
                    height: h,
                    format: self.target_format,
                    padded_bpr,
                    texture,
                    view,
                    buffer,
                }
            }
        };

        self.render_to_view(gpu, &offscreen.view, w, h, time_sec, cursor_norm);

        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene-readback-encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &offscreen.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &offscreen.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue().submit(Some(encoder.finish()));

        let slice = offscreen.buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| RenderError::Io(format!("readback channel error: {e}")))?
            .map_err(|e| RenderError::Io(format!("readback buffer map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Io(format!("get_mapped_range failed: {e}")))?;
        let mut rgba = Vec::with_capacity((unpadded_bpr as usize) * (h as usize));
        for row in 0..(h as usize) {
            let start = row * (padded_bpr as usize);
            rgba.extend_from_slice(&mapped[start..start + (unpadded_bpr as usize)]);
        }
        drop(mapped);
        offscreen.buffer.unmap();
        self.offscreen_readback = Some(offscreen);
        if bgra {
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        return Ok(rgba);
    }

    pub fn render_to_png_bytes(
        &mut self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) -> Result<Vec<u8>> {
        let rgba = self.render_to_rgba(gpu, width, height, time_sec, cursor_norm)?;
        let mut out = Vec::with_capacity(rgba.len());
        encode_png(&rgba, width.max(1), height.max(1), &mut out)
            .map_err(|e| return RenderError::Io(format!("encode PNG: {e}")))?;
        return Ok(out);
    }
}
