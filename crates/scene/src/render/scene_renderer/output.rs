use super::frame::FrameContext;
use super::mesh::MeshBuffers;
use super::pass::{CompiledPass, PassBindings};
use crate::render::context::GpuContext;
use crate::render::particles::ParticleLayer;
use crate::render::text::TextQuadRenderer;
use crate::render::texture::GpuTexture;

pub(super) enum DrawGeometry<'a> {
    Mesh(&'a MeshBuffers),
    Vertices(&'a wgpu::Buffer, u32),
    Indexed {
        vertices: &'a wgpu::Buffer,
        indices: &'a wgpu::Buffer,
        count: u32,
    },
}

pub(super) struct PassDraw<'a> {
    pub(super) pass: &'a CompiledPass,
    pub(super) bindings: &'a PassBindings,
    pub(super) page: usize,
    pub(super) geometry: DrawGeometry<'a>,
}

impl<'a> PassDraw<'a> {
    pub(super) const fn mesh(pass: &'a CompiledPass, mesh: &'a MeshBuffers) -> Self {
        return Self {
            pass,
            bindings: &pass.bindings,
            page: 0,
            geometry: DrawGeometry::Mesh(mesh),
        };
    }

    pub(super) fn record(&self, rpass: &mut wgpu::RenderPass<'_>) {
        rpass.set_pipeline(&self.pass.pipeline);
        self.bindings.bind(rpass, self.page);
        match self.geometry {
            DrawGeometry::Mesh(mesh) => mesh.draw(rpass),
            DrawGeometry::Vertices(vertices, count) => {
                rpass.set_vertex_buffer(0, vertices.slice(..));
                rpass.draw(0..count, 0..1);
            }
            DrawGeometry::Indexed {
                vertices,
                indices,
                count,
            } => {
                rpass.set_vertex_buffer(0, vertices.slice(..));
                rpass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                rpass.draw_indexed(0..count, 0, 0..1);
            }
        }
    }
}

pub(super) enum SceneDraw<'a> {
    Particle(&'a ParticleLayer),
    Text(&'a TextQuadRenderer),
    Pass(PassDraw<'a>),
}

pub(super) struct SceneOutput<'a> {
    encoder: wgpu::CommandEncoder,
    scene_view: &'a wgpu::TextureView,
    depth_view: Option<&'a wgpu::TextureView>,
    clear_color: wgpu::Color,
    pending: Vec<SceneDraw<'a>>,
    is_cleared: bool,
    is_depth_cleared: bool,
}

impl<'a> SceneOutput<'a> {
    pub(super) fn new(
        frame: &FrameContext<'_>,
        scene_view: &'a wgpu::TextureView,
        depth_view: Option<&'a wgpu::TextureView>,
    ) -> Self {
        return Self {
            encoder: create_encoder(frame.gpu, "scene-render-encoder"),
            scene_view,
            depth_view,
            clear_color: frame.settings.clear_color,
            pending: Vec::new(),
            is_cleared: !frame.settings.clear_enabled,
            is_depth_cleared: false,
        };
    }

    pub(super) fn push(&mut self, draw: SceneDraw<'a>) {
        self.pending.push(draw);
    }

    pub(super) fn flush(&mut self) {
        if self.pending.is_empty() && self.is_cleared {
            return;
        }
        let load = if std::mem::replace(&mut self.is_cleared, true) {
            wgpu::LoadOp::Load
        } else {
            wgpu::LoadOp::Clear(self.clear_color)
        };
        let depth = self.depth_view.map(|view| {
            let load = if std::mem::replace(&mut self.is_depth_cleared, true) {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(1.0)
            };
            return depth_attachment(view, load, wgpu::StoreOp::Store);
        });
        let mut rpass = color_pass(
            &mut self.encoder,
            "scene-batched-pass",
            self.scene_view,
            load,
            depth,
        );
        for draw in self.pending.drain(..) {
            match draw {
                SceneDraw::Particle(layer) => layer.record_draw(&mut rpass),
                SceneDraw::Text(renderer) => renderer.record_draw(&mut rpass),
                SceneDraw::Pass(draw) => draw.record(&mut rpass),
            }
        }
    }

    pub(super) fn begin_pass(
        &mut self,
        label: &str,
        view: &wgpu::TextureView,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPass<'_> {
        self.flush();
        return color_pass(&mut self.encoder, label, view, load, None);
    }

    pub(super) fn copy(&mut self, from: &GpuTexture, to: &GpuTexture) {
        self.encoder.copy_texture_to_texture(
            from.texture.as_image_copy(),
            to.texture.as_image_copy(),
            from.texture.size(),
        );
    }

    pub(super) fn copy_same_size(&mut self, from: &GpuTexture, into: &GpuTexture) {
        if from.texture_size == into.texture_size {
            self.flush();
            self.copy(from, into);
        }
    }

    pub(super) fn finish(self) -> wgpu::CommandBuffer {
        return self.encoder.finish();
    }
}

pub(super) fn create_encoder(gpu: &GpuContext, label: &str) -> wgpu::CommandEncoder {
    return gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
}

pub(super) fn dont_care() -> wgpu::LoadOp<wgpu::Color> {
    return wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
}

pub(super) const fn depth_attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<f32>,
    store: wgpu::StoreOp,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    return wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations { load, store }),
        stencil_ops: None,
    };
}

pub(super) fn color_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    depth_stencil_attachment: Option<wgpu::RenderPassDepthStencilAttachment<'_>>,
) -> wgpu::RenderPass<'e> {
    return encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}
