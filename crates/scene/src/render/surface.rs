use std::ffi::c_void;

use crate::render::context::GpuContext;
use crate::render::error::{RenderError, Result};
use crate::render::scene_renderer::SceneRenderer;

pub struct SceneSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl SceneSurface {
    /// # Safety
    /// `layer` must point to a `CAMetalLayer` that outlives the returned surface.
    pub unsafe fn new(gpu: &GpuContext, layer: *mut c_void, size: (u32, u32)) -> Result<Self> {
        let target = wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer);
        let surface = unsafe { gpu.instance().create_surface_unsafe(target) }
            .map_err(|error| RenderError::SurfaceCreation(error.to_string()))?;
        let config = gpu.surface_config(&surface, size)?;
        surface.configure(gpu.device(), &config);
        return Ok(Self { surface, config });
    }

    pub fn resize(&mut self, gpu: &GpuContext, size: (u32, u32)) {
        let size = (size.0.max(1), size.1.max(1));
        if (self.config.width, self.config.height) == size {
            return;
        }
        (self.config.width, self.config.height) = size;
        self.surface.configure(gpu.device(), &self.config);
    }

    pub fn draw(
        &self,
        gpu: &GpuContext,
        renderer: &mut SceneRenderer,
        time: f32,
        cursor: Option<(f32, f32)>,
    ) -> Result<bool> {
        use wgpu::CurrentSurfaceTexture as Frame;
        let frame = match self.surface.get_current_texture() {
            Frame::Outdated | Frame::Lost => {
                self.surface.configure(gpu.device(), &self.config);
                self.surface.get_current_texture()
            }
            frame => frame,
        };
        let (frame, stale) = match frame {
            Frame::Success(frame) => (frame, false),
            Frame::Suboptimal(frame) => (frame, true),
            Frame::Timeout | Frame::Occluded | Frame::Outdated => return Ok(false),
            Frame::Lost | Frame::Validation => return Err(RenderError::SurfaceLost),
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        renderer.render_to_view(
            gpu,
            &view,
            self.config.width,
            self.config.height,
            time,
            cursor,
        );
        gpu.queue().present(frame);
        if stale {
            self.surface.configure(gpu.device(), &self.config);
        }
        return Ok(true);
    }
}
