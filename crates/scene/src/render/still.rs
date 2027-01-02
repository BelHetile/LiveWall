use crate::Error;
use crate::render::Renderer;
use crate::render::gpu::Gpu;

const STEP: f32 = 1.0 / 30.0;
pub const MAX_STILL_SECONDS: f32 = 120.0;
const PIXEL: u32 = 4;

pub struct Still {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn read(gpu: &Gpu, texture: &wgpu::Texture) -> Result<Vec<u8>, Error> {
    let (width, height) = (texture.width(), texture.height());
    let line = width * PIXEL;
    let row = line.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    meter!(allocations);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("still"),
        size: u64::from(row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("still") });
    let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buffer, layout },
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    gpu.wait()?;
    let mapped = buffer.slice(..).get_mapped_range().map_err(|error| Error::Gpu(error.to_string()))?;
    let mut pixels = Vec::with_capacity(mapped.len());
    for bytes in mapped.chunks(row as usize) {
        pixels.extend_from_slice(&bytes[..line as usize]);
    }
    return Ok(pixels);
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn still_steps(seconds: f32) -> Result<u32, Error> {
    if !seconds.is_finite() || !(0.0..=MAX_STILL_SECONDS).contains(&seconds) {
        return Err(Error::Format("scene snapshot time must be between 0 and 120 seconds"));
    }
    return Ok((seconds / STEP).ceil() as u32);
}

impl Renderer {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn still(&mut self, gpu: &Gpu, seconds: f32, longest: u32) -> Result<Still, Error> {
        let steps = still_steps(seconds)?;
        let [width, height] = self.size();
        let scale = longest.min(gpu.max_side) as f32 / width.max(height);
        let fitted = |side: f32| ((side * scale).round() as u32).max(1);
        let (width, height) = (fitted(width), fitted(height));
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = gpu.target(width, height, format);
        for _ in 0..steps {
            self.advance(STEP);
        }
        self.draw(&target.view, format, width, height);
        return Ok(Still { width, height, pixels: read(gpu, &target.texture)? });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;
    use crate::bundle;
    use crate::package::pack;
    use crate::render::Plain;

    #[test]
    fn absurd_scene_snapshot_time_is_rejected_without_allocating_or_simulating() {
        for seconds in [f32::NAN, f32::INFINITY, -1.0, 121.0, f32::MAX] {
            assert!(still_steps(seconds).is_err());
        }
        assert_eq!(still_steps(0.0).expect("zero"), 0);
        assert!(still_steps(120.0).expect("at limit") <= 3_600);
    }

    #[test]
    fn a_still_has_the_shape_and_the_colors_of_the_scene() {
        let Ok(gpu) = Gpu::open().map(Rc::new) else { return };
        let scene = br#"{"general":{"clearcolor":"1 0.5 0","orthogonalprojection":{"width":320,"height":180}}}"#;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plain.pkg");
        std::fs::write(&path, pack(&[("scene.json", scene)]).expect("pack")).expect("write");
        let opened = bundle::load(&path, None).expect("load");
        let mut renderer = opened.renderer(Rc::clone(&gpu), Rc::new(Plain), &BTreeMap::new());
        let still = renderer.still(&gpu, 0.5, 100).expect("still");
        assert_eq!((still.width, still.height, still.pixels.len()), (100, 56, 100 * 56 * 4));
        let near = |pixel: &[u8]| pixel.iter().zip([255_u8, 128, 0, 255]).all(|(have, want)| have.abs_diff(want) <= 1);
        assert!(still.pixels.chunks(4).all(near), "{:?}", &still.pixels[..4]);
    }
}
