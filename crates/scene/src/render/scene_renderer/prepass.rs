use super::SceneRenderer;
use super::camera::{CameraTransforms, SceneView, camera_object_look_at};
use super::frame::FrameContext;
use super::lights::SceneLight;
use super::math::Mat4;
use super::mesh::MeshBuffers;
use super::model::PreparedModel3D;
use super::node::SceneNode;
use super::output::{PassDraw, color_pass, create_encoder, depth_attachment, dont_care};
use super::shadow::{SHADOW_MAX_DRAWS, SHADOW_UBO_STRIDE, ShadowMapPass};
use super::ssao::SsaoPass;
use super::textures::DepthTarget;
use super::uniforms::DrawUniforms;
use crate::render::texture::GpuTexture;

struct DepthDraws<'a> {
    ubo: &'a wgpu::Buffer,
    draws: Vec<(&'a MeshBuffers, u32)>,
}

impl<'a> DepthDraws<'a> {
    const fn new(ubo: &'a wgpu::Buffer) -> Self {
        return Self {
            ubo,
            draws: Vec::new(),
        };
    }

    fn push(&mut self, queue: &wgpu::Queue, model: &'a PreparedModel3D, mvp: &Mat4) {
        for submesh in &model.submeshes {
            if self.draws.len() >= SHADOW_MAX_DRAWS {
                return;
            }
            let offset = self.draws.len() as u64 * SHADOW_UBO_STRIDE;
            queue.write_buffer(self.ubo, offset, mvp.as_bytes());
            self.draws.push((&submesh.mesh, offset as u32));
        }
    }
}

fn record_depth_draws(
    rpass: &mut wgpu::RenderPass<'_>,
    bind_group: &wgpu::BindGroup,
    draws: &[(&MeshBuffers, u32)],
) {
    for (mesh, offset) in draws {
        rpass.set_bind_group(0, bind_group, &[*offset]);
        mesh.draw(rpass);
    }
}

fn light_camera(light: &SceneLight, focus: [f32; 3]) -> CameraTransforms {
    let eye = light.position;
    if light.angles.iter().any(|angle| angle.abs() > 1e-4) {
        return camera_object_look_at(eye, light.angles);
    }
    let is_above = (focus[0] - eye[0]).abs() + (focus[2] - eye[2]).abs() < 1e-3;
    let up = if is_above {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    return (eye, focus, up);
}

fn light_matrix(light: &SceneLight, focus: [f32; 3]) -> Mat4 {
    let far_z = (light.radius * 2.5).clamp(25.0, 5000.0);
    let near_z = (far_z * 0.002).clamp(0.05, 2.0);
    let projection = Mat4::perspective_wgpu_rh(90.0_f32.to_radians(), 1.0, near_z, far_z);
    let (eye, center, up) = light_camera(light, focus);
    return Mat4::mul(projection, Mat4::look_at_rh(eye, center, up));
}

impl SceneRenderer {
    fn models(&self) -> impl Iterator<Item = &PreparedModel3D> {
        return self.nodes.iter().filter_map(|node| match node {
            SceneNode::Model3D(model) if model.state.is_drawn() => return Some(&**model),
            _ => return None,
        });
    }

    pub(super) fn render_prepasses(&self, frame: &mut FrameContext<'_>) {
        if self.shadow_map.is_none() && self.ssao_pass.is_none() && self.reflection_target.is_none()
        {
            return;
        }
        let mut encoder = create_encoder(frame.gpu, "scene-prepass-encoder");
        if let Some(shadow) = &self.shadow_map {
            self.render_shadow_map(frame, &mut encoder, shadow);
        }
        if let Some(ssao) = &self.ssao_pass {
            self.render_ssao(frame, &mut encoder, ssao);
        }
        if let Some((target, depth)) = &self.reflection_target {
            self.render_reflection(frame, &mut encoder, target, depth);
        }
        frame.gpu.queue().submit(Some(encoder.finish()));
    }

    fn render_shadow_map(
        &self,
        frame: &mut FrameContext<'_>,
        encoder: &mut wgpu::CommandEncoder,
        shadow: &ShadowMapPass,
    ) {
        let focus = frame
            .view
            .camera
            .map_or([0.0; 3], |(_, (_, center, _))| center);
        let mut active_mask = 0u32;
        let mut depth = DepthDraws::new(&shadow.ubo);
        let mut lights = Vec::new();
        for (index, light) in self.lights.iter().take(4).enumerate() {
            if !light.cast_shadow {
                continue;
            }
            let matrix = light_matrix(light, focus);
            frame.shadow_matrices[index] = matrix;
            active_mask |= 1 << index;
            let start = depth.draws.len();
            for model in self.models().filter(|model| model.cast_shadow) {
                let mvp = Mat4::mul(matrix, model.state.model_matrix([0.0; 2]));
                depth.push(frame.gpu.queue(), model, &mvp);
            }
            lights.push((index as u32, start..depth.draws.len()));
        }
        let tile_scale = shadow.tile_dim as f32 / shadow.atlas_dim as f32;
        frame.shadow_atlas_info = [
            tile_scale,
            tile_scale,
            active_mask as f32,
            1.0 / shadow.atlas_dim as f32,
        ];
        if active_mask == 0 {
            return;
        }
        let mut rpass = color_pass(
            encoder,
            "scene-shadow-map-pass",
            &shadow.depth_tex.view,
            wgpu::LoadOp::Clear(wgpu::Color::WHITE),
            Some(shadow.depth_attach.transient_attachment()),
        );
        rpass.set_pipeline(&shadow.pipeline);
        let tile = shadow.tile_dim;
        for (index, range) in lights {
            let (x, y) = ((index & 1) * tile, (index >> 1 & 1) * tile);
            rpass.set_viewport(x as f32, y as f32, tile as f32, tile as f32, 0.0, 1.0);
            rpass.set_scissor_rect(x, y, tile, tile);
            record_depth_draws(&mut rpass, &shadow.bind_group, &depth.draws[range]);
        }
    }

    fn render_ssao(
        &self,
        frame: &mut FrameContext<'_>,
        encoder: &mut wgpu::CommandEncoder,
        ssao: &SsaoPass,
    ) {
        let mut depth = DepthDraws::new(&ssao.depth_ubo);
        for model in self.models() {
            let mvp = Mat4::mul(frame.view.vp, model.state.model_matrix(frame.parallax));
            depth.push(frame.gpu.queue(), model, &mvp);
        }
        let far = wgpu::Color {
            r: 100_000.0,
            ..wgpu::Color::BLACK
        };
        let mut rpass = color_pass(
            encoder,
            "scene-ssao-depth-pass",
            &ssao.depth_tex.view,
            wgpu::LoadOp::Clear(far),
            Some(ssao.depth_attach.transient_attachment()),
        );
        rpass.set_pipeline(&ssao.depth_pipeline);
        record_depth_draws(&mut rpass, &ssao.depth_bg, &depth.draws);
        drop(rpass);

        let mut rpass = color_pass(
            encoder,
            "scene-ssao-compute-pass",
            &ssao.ao_tex.view,
            dont_care(),
            None,
        );
        rpass.set_pipeline(&ssao.ao_pipeline);
        rpass.set_bind_group(0, &ssao.ao_bg, &[]);
        rpass.draw(0..3, 0..1);

        let (width, height) = (ssao.size.0 as f32, ssao.size.1 as f32);
        frame.ssao_texel = [
            width,
            height,
            frame.viewport[0] / width.max(1.0),
            frame.viewport[1] / height.max(1.0),
        ];
    }

    fn render_reflection(
        &self,
        frame: &FrameContext<'_>,
        encoder: &mut wgpu::CommandEncoder,
        target: &GpuTexture,
        depth: &DepthTarget,
    ) {
        let Some((mut projection, camera)) = frame.view.camera else {
            return;
        };
        projection.0[5] = -projection.0[5];
        let view = SceneView::perspective(projection, camera);
        let mirror = Mat4::scale(1.0, -1.0, 1.0);
        let viewport = [target.texture_size.0 as f32, target.texture_size.1 as f32];
        let mut rpass = color_pass(
            encoder,
            "scene-reflection-pass",
            &target.view,
            wgpu::LoadOp::Clear(self.settings.clear_color),
            Some(depth.transient_attachment()),
        );
        for model in self.models().filter(|model| model.reflected) {
            let matrix = Mat4::mul(mirror, model.state.model_matrix([0.0; 2]));
            let draw = DrawUniforms::new(view, matrix, viewport).tinted(&model.state);
            for submesh in &model.submeshes {
                submesh.pass.upload_uniforms(frame, &draw, None);
                PassDraw::mesh(&submesh.pass, &submesh.mesh).record(&mut rpass);
            }
        }
    }
}

impl DepthTarget {
    const fn transient_attachment(&self) -> wgpu::RenderPassDepthStencilAttachment<'_> {
        return depth_attachment(&self.view, wgpu::LoadOp::Clear(1.0), wgpu::StoreOp::Discard);
    }
}
