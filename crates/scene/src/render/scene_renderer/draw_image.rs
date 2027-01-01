use std::sync::Arc;

use super::camera::{SceneCameraMode, SceneView};
use super::draw::NodeDrawer;
use super::math::Mat4;
use super::node::{PreparedLayer, SceneNode};
use super::output::{DrawGeometry, PassDraw, SceneDraw, dont_care};
use super::pass::{CompiledPass, PassGeometry, PassTarget};
use super::text_layer::sync_text;
use super::textures::WHOLE_TEXTURE;
use super::uniforms::DrawUniforms;
use crate::render::texture::GpuTexture;

impl PreparedLayer {
    pub(super) fn is_drawn(&self) -> bool {
        let is_always_run = self.fullscreen || self.passes.len() > 1;
        return self.state.is_drawn() || is_always_run && self.state.visible.get();
    }

    fn billboard_matrix(&self, view: &SceneView) -> Mat4 {
        let mut origin = self.state.origin.get();
        if self.camera_relative {
            origin = [0, 1, 2].map(|axis| origin[axis] + view.eye[axis]);
        }
        let scale = self.state.scale.get();
        let right = view.right.map(|side| side * scale[0]);
        let up = view.up.map(|side| side * scale[1]);
        let forward = view.forward.map(|side| side * scale[2]);
        let billboard = Mat4([
            right[0], right[1], right[2], 0.0, up[0], up[1], up[2], 0.0, forward[0], forward[1],
            forward[2], 0.0, origin[0], origin[1], origin[2], 1.0,
        ]);
        return Mat4::mul(self.state.parent_transform.get(), billboard);
    }

    fn geometry<'a>(
        &'a self,
        geometry: PassGeometry,
        ndc_quad: &'a wgpu::Buffer,
    ) -> DrawGeometry<'a> {
        let quad = match geometry {
            PassGeometry::NdcQuad => ndc_quad,
            PassGeometry::LayerQuadUnpadded => self
                .unpadded_vertex_buffer
                .as_ref()
                .unwrap_or(&self.vertex_buffer),
            PassGeometry::PuppetMesh => {
                if let Some(mesh) = &self.puppet_mesh {
                    return DrawGeometry::Mesh(mesh);
                }
                &self.vertex_buffer
            }
            PassGeometry::LayerQuad | PassGeometry::LocalComposeCapture => &self.vertex_buffer,
        };
        return DrawGeometry::Vertices(quad, 6);
    }
}

impl<'a> NodeDrawer<'a> {
    pub(super) fn draw_image(&mut self, layer: &'a PreparedLayer) {
        let (scene, frame) = (self.scene, self.frame);
        if layer.skip_when_silent && frame.audio.is_silent() {
            if let Some(engine) = &scene.script_engine {
                let mut engine = engine.borrow_mut();
                for constant in layer.passes.iter().flat_map(|p| &p.scripted_constants) {
                    constant.update(&mut engine);
                }
            }
            return;
        }
        if !layer.is_drawn() || !self.is_output_used(layer) {
            return;
        }
        if let Some((renderer, text)) = &layer.text_source
            && !sync_text(frame.gpu, renderer, text)
        {
            return;
        }
        if let (Some(from), Some(into)) = (&scene.scene_rt, &layer.capture_scene_into) {
            self.output.copy_same_size(from, into);
        }
        if let Some((target, color)) = &layer.clear_rt_before_passes {
            let clear = wgpu::LoadOp::Clear(*color);
            drop(
                self.output
                    .begin_pass("scene-local-compose-clear", &target.view, clear),
            );
        }

        let model = self.image_matrix(layer);
        let mut draw = DrawUniforms::new(frame.view, model, frame.viewport).tinted(&layer.state);
        if let Some(inverse) = layer.local_ortho.invert() {
            draw.effect_tex_proj = Mat4::mul(draw.mvp, inverse);
        }
        if let Some(rig) = &layer.puppet_rig {
            let blends = layer.state.scripts.blend_overrides(Some(rig));
            let mut alphas = Vec::new();
            if rig.has_bone_alpha() {
                rig.evaluate_bone_alphas(frame.time_sec, &blends, &mut alphas);
            }
            let mut weights = Vec::new();
            if !layer.secondary_puppets.is_empty() {
                rig.evaluate_blend_weights(frame.time_sec, &blends, &mut weights);
            }
            rig.evaluate_bones_std140_into(frame.time_sec, &blends, |bones| {
                let draw = DrawUniforms {
                    bones_std140: Some(bones),
                    bone_alphas: (!alphas.is_empty()).then_some(&alphas),
                    ..draw
                };
                self.draw_image_passes(layer, &draw, &weights);
            });
        } else {
            self.draw_image_passes(layer, &draw, &[]);
        }

        if let Some((from, into)) = &layer.composite_into {
            self.output.copy(from, into);
        }
    }

    fn is_output_used(&self, layer: &PreparedLayer) -> bool {
        let Some((_, shared)) = &layer.composite_into else {
            return true;
        };
        let is_shared = |texture: &Arc<GpuTexture>| Arc::ptr_eq(texture, shared);
        return self.scene.particle_image_textures.iter().any(is_shared)
            || self.scene.nodes.iter().any(|node| {
                return matches!(node, SceneNode::Image(user) if user.state.visible.get()
                    && user.passes.iter().any(|pass| pass.textures.iter().any(is_shared)));
            });
    }

    fn image_matrix(&self, layer: &PreparedLayer) -> Mat4 {
        if layer.fullscreen {
            let (width, height) = (self.scene.ortho_width, self.scene.ortho_height);
            return Mat4::translate(width * 0.5, height * 0.5, 0.0);
        }
        if layer.is_billboard_sprite {
            return layer.billboard_matrix(&self.frame.view);
        }
        return layer.state.model_matrix(self.frame.parallax);
    }

    fn draw_image_passes(
        &mut self,
        layer: &'a PreparedLayer,
        base: &DrawUniforms<'_>,
        blend_weights: &[f32],
    ) {
        let frame = self.frame;
        let sprite = layer
            .spritesheet
            .as_ref()
            .map_or(WHOLE_TEXTURE, |sheet| sheet.evaluate(frame.time_sec));
        for (index, pass) in layer.passes.iter().enumerate() {
            if pass.hidden.get() {
                if let Some((from, into)) = &pass.hidden_copy {
                    self.output.flush();
                    self.output.copy(from, into);
                }
                continue;
            }
            for (from, into) in &pass.pre_copies {
                self.output.copy_same_size(from, into);
            }
            let mut draw = self.pass_uniforms(layer, pass, base);
            let mut page = 0;
            if index == 0 {
                (draw.tex0_translation, draw.tex0_rotation, page) = sprite;
            }
            pass.upload_uniforms(frame, &draw, self.scene.script_engine.as_ref());
            self.draw_image_pass(layer, pass, page);
            if index == 0 && matches!(pass.target, PassTarget::Offscreen(_)) {
                self.draw_channel_maps(layer, blend_weights);
            }
        }
    }

    fn pass_uniforms<'d>(
        &self,
        layer: &PreparedLayer,
        pass: &CompiledPass,
        base: &DrawUniforms<'d>,
    ) -> DrawUniforms<'d> {
        let is_perspective = matches!(
            self.scene.settings.camera_mode,
            SceneCameraMode::Perspective { .. }
        );
        let mvp = match (pass.geometry, &pass.target) {
            (PassGeometry::NdcQuad, _) => Mat4::identity(),
            (PassGeometry::LocalComposeCapture, PassTarget::Offscreen(_)) => base.mvp,
            (_, PassTarget::SceneOutput) if !(layer.fullscreen && is_perspective) => base.mvp,
            _ => layer.local_ortho,
        };
        let (viewport, texel_viewport) = match &pass.target {
            PassTarget::SceneOutput => (self.frame.viewport, self.frame.viewport),
            PassTarget::FinalSwapchain => (self.frame.output_viewport, self.frame.output_viewport),
            PassTarget::Offscreen(target) => {
                let size = [target.texture_size.0 as f32, target.texture_size.1 as f32];
                let texel = if layer.fullscreen {
                    self.frame.viewport
                } else {
                    layer.rt_size
                };
                (size, texel)
            }
        };
        return DrawUniforms {
            mvp,
            viewport,
            texel_viewport,
            ..*base
        };
    }

    fn draw_image_pass(&mut self, layer: &'a PreparedLayer, pass: &'a CompiledPass, page: usize) {
        let draw = PassDraw {
            pass,
            bindings: &pass.bindings,
            page,
            geometry: layer.geometry(pass.geometry, &self.scene.ndc_quad_vb),
        };
        let mut rpass = match &pass.target {
            PassTarget::SceneOutput => {
                self.output.push(SceneDraw::Pass(draw));
                return;
            }
            PassTarget::FinalSwapchain => {
                self.output
                    .begin_pass("scene-direct-swapchain-pass", self.target_view, dont_care())
            }
            PassTarget::Offscreen(target) => {
                let covers_target = matches!(
                    pass.geometry,
                    PassGeometry::NdcQuad | PassGeometry::LocalComposeCapture
                );
                let load = if covers_target {
                    dont_care()
                } else {
                    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                };
                self.output
                    .begin_pass("scene-offscreen-pass", &target.view, load)
            }
        };
        draw.record(&mut rpass);
    }

    fn draw_channel_maps(&mut self, layer: &'a PreparedLayer, blend_weights: &[f32]) {
        if !blend_weights.iter().any(|&weight| weight > 1e-4) {
            return;
        }
        for map in &layer.secondary_puppets {
            let view = SceneView {
                vp: map.ortho,
                ..self.frame.view
            };
            let (width, height) = map.target_rt.texture_size;
            let draw = DrawUniforms {
                blend_weights,
                ..DrawUniforms::new(view, Mat4::identity(), [width as f32, height as f32])
            };
            let (pass, mesh) = (&map.submesh.pass, &map.submesh.mesh);
            pass.upload_uniforms(self.frame, &draw, None);
            let mut rpass = self.output.begin_pass(
                "scene-puppet-channelmap-pass",
                &map.target_rt.view,
                wgpu::LoadOp::Load,
            );
            PassDraw::mesh(pass, mesh).record(&mut rpass);
        }
    }
}
