use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use super::SceneRenderer;
use super::created::{
    CreatedContent, CreatedLayer, DynamicAssetTemplate, MeshPart, MeshShape, ScriptMesh,
};
use super::frame::FrameContext;
use super::layer::MIN_ALPHA;
use super::layer_scripts::time_of_day;
use super::math::{Mat4, local_matrix};
use super::model::PreparedModel3D;
use super::node::{DrawItem, SceneNode};
use super::output::{DrawGeometry, PassDraw, SceneDraw, SceneOutput};
use super::particle_layer::PreparedParticleNode;
use super::pass::PassBindings;
use super::text_layer::{PreparedTextLayer, sync_text};
use super::textures::WHOLE_TEXTURE;
use super::uniforms::DrawUniforms;
use crate::render::particles::ParticleFrame;

pub(super) struct NodeDrawer<'a> {
    pub(super) scene: &'a SceneRenderer,
    pub(super) frame: &'a FrameContext<'a>,
    pub(super) target_view: &'a wgpu::TextureView,
    pub(super) output: SceneOutput<'a>,
    created: &'a BTreeMap<u32, CreatedLayer>,
    meshes: &'a HashMap<u32, ScriptMesh>,
    particle_worlds: HashMap<u32, Mat4>,
    particle_frame: ParticleFrame,
}

impl<'a> NodeDrawer<'a> {
    pub(super) fn new(
        scene: &'a SceneRenderer,
        frame: &'a FrameContext<'a>,
        target_view: &'a wgpu::TextureView,
        output: SceneOutput<'a>,
        created: &'a BTreeMap<u32, CreatedLayer>,
        meshes: &'a HashMap<u32, ScriptMesh>,
    ) -> Self {
        let (left, right) = frame.audio.downsample_16();
        let view = &frame.view;
        return Self {
            scene,
            frame,
            target_view,
            output,
            created,
            meshes,
            particle_worlds: scene.evaluate_particle_worlds(frame.time_sec, frame.parallax),
            particle_frame: ParticleFrame {
                model: Mat4::identity().0,
                projection: view.vp.0,
                eye: view.eye,
                view_right: view.right,
                view_up: view.up,
                view_forward: view.forward,
                cursor: frame.cursor,
                spectrum: [left, right],
                time: frame.time_sec,
                time_of_day: time_of_day(),
                color: [1.0; 3],
                alpha: 1.0,
                frametime: frame.frametime,
                scene_frame: scene.particle_scene_frame,
                handles: Rc::default(),
            },
        };
    }

    pub(super) fn into_output(self) -> SceneOutput<'a> {
        return self.output;
    }

    pub(super) fn draw(&mut self, item: DrawItem) {
        let index = match item {
            DrawItem::Node(index) => index,
            DrawItem::Created(key) => {
                if let Some(layer) = self.created.get(&key) {
                    self.draw_created(layer);
                }
                return;
            }
        };
        let node = &self.scene.nodes[index];
        let is_shown = self.scene.node_shown[index].get();
        match node {
            SceneNode::Particle(particle) if !is_shown || !particle.state.visible.get() => {
                particle.layer.hide();
            }
            _ if !is_shown => {}
            SceneNode::ScriptController(_) => {}
            SceneNode::Particle(particle) => self.draw_particle(particle),
            SceneNode::Text(text) => self.draw_text(text),
            SceneNode::Model3D(model) => self.draw_model(model),
            SceneNode::Image(layer) => self.draw_image(layer),
        }
    }

    fn draw_particle(&mut self, node: &'a PreparedParticleNode) {
        let (scene, gpu) = (self.scene, self.frame.gpu);
        if node.layer.needs_scene_capture()
            && let (Some(from), Some(into)) = (&scene.scene_rt, &scene.refract_bg_rt)
        {
            self.output.copy_same_size(from, into);
        }
        let frame = ParticleFrame {
            model: node.state.model_matrix(self.frame.parallax).0,
            color: node.state.color.get(),
            alpha: node.state.alpha.get(),
            handles: scene.particle_handles(
                gpu,
                &node.bindings,
                &self.particle_worlds,
                scene.particle_scene_frame,
            ),
            ..self.particle_frame.clone()
        };
        if node.layer.update(gpu, &frame) {
            self.output.push(SceneDraw::Particle(&node.layer));
        }
        let stale = node.layer.take_stale_images();
        if !stale.is_empty() {
            scene.mark_particle_images_stale(&node.bindings, &stale);
        }
    }

    fn draw_text(&mut self, text: &'a PreparedTextLayer) {
        let gpu = self.frame.gpu;
        if self.scene.quality.skip_text
            || !text.state.is_drawn()
            || !sync_text(gpu, &text.renderer, &text.runtime_text)
        {
            return;
        }
        let model = text.state.model_matrix(self.frame.parallax);
        text.renderer.upload_uniforms(
            gpu,
            Mat4::mul(self.frame.view.vp, model).0,
            text.state.color.get(),
            text.state.brightness.get(),
            text.state.alpha.get(),
        );
        self.output.push(SceneDraw::Text(&text.renderer));
    }

    fn draw_model(&mut self, model: &'a PreparedModel3D) {
        if !model.state.is_drawn() {
            return;
        }
        let frame = self.frame;
        let engine = self.scene.script_engine.as_ref();
        let matrix = model.state.model_matrix(frame.parallax);
        let draw = DrawUniforms::new(frame.view, matrix, frame.viewport).tinted(&model.state);
        let upload = |draw: &DrawUniforms<'_>| {
            for submesh in &model.submeshes {
                submesh.pass.upload_uniforms(frame, draw, engine);
            }
        };
        if let Some(rig) = &model.puppet_rig {
            let blends = model.state.scripts.blend_overrides(Some(rig));
            rig.evaluate_bones_std140_into(frame.time_sec, &blends, |bones| {
                upload(&DrawUniforms {
                    bones_std140: Some(bones),
                    ..draw
                });
            });
        } else {
            upload(&draw);
        }
        for submesh in &model.submeshes {
            let draw = PassDraw::mesh(&submesh.pass, &submesh.mesh);
            self.output.push(SceneDraw::Pass(draw));
        }
    }

    fn draw_created(&mut self, layer: &'a CreatedLayer) {
        if !layer.visible || !layer.shown {
            if let CreatedContent::Particle(particle) = &layer.content {
                particle.hide();
            }
            return;
        }
        if layer.alpha <= MIN_ALPHA {
            return;
        }
        let gpu = self.frame.gpu;
        let local = local_matrix(layer.origin, layer.scale, layer.angles);
        let model = Mat4::mul(layer.parent_transform, local);
        match &layer.content {
            CreatedContent::Empty => {}
            CreatedContent::Particle(particle) => {
                let frame = ParticleFrame {
                    model: model.0,
                    color: layer.color,
                    alpha: layer.alpha,
                    ..self.particle_frame.clone()
                };
                if particle.update(gpu, &frame) {
                    self.output.push(SceneDraw::Particle(particle));
                }
            }
            CreatedContent::Text { renderer, text } => {
                if self.scene.quality.skip_text || !renderer.sync_text_if_changed(gpu, text) {
                    return;
                }
                let mvp = Mat4::mul(self.frame.view.vp, model).0;
                renderer.upload_uniforms(gpu, mvp, layer.color, 1.0, layer.alpha);
                self.output.push(SceneDraw::Text(renderer));
            }
            CreatedContent::Image {
                template,
                bindings,
                quad,
            } => {
                if let DynamicAssetTemplate::Image(image) = &**template {
                    let vertices = quad.as_ref().unwrap_or(&image.vertex_buffer);
                    let geometry = DrawGeometry::Vertices(vertices, 6);
                    self.draw_created_pass(layer, template, bindings, model, geometry);
                }
            }
            CreatedContent::Mesh { mesh, parts } => {
                let Some(mesh) = self.meshes.get(mesh) else {
                    return;
                };
                for (shape, part) in mesh.shapes.iter().zip(parts) {
                    if let (Some(shape), Some(part)) = (shape, part) {
                        self.draw_created_shape(layer, shape, part, model);
                    }
                }
            }
        }
    }

    fn draw_created_shape(
        &mut self,
        layer: &'a CreatedLayer,
        shape: &'a MeshShape,
        part: &'a MeshPart,
        model: Mat4,
    ) {
        let Some(vertices) = shape.vertices.as_ref().filter(|_| shape.vertex_count > 0) else {
            return;
        };
        let geometry = match &shape.indices {
            Some(indices) if shape.index_count > 0 => DrawGeometry::Indexed {
                vertices,
                indices,
                count: shape.index_count,
            },
            _ => DrawGeometry::Vertices(vertices, shape.vertex_count),
        };
        self.draw_created_pass(layer, &part.template, &part.bindings, model, geometry);
    }

    fn draw_created_pass(
        &mut self,
        layer: &'a CreatedLayer,
        template: &'a DynamicAssetTemplate,
        bindings: &'a PassBindings,
        model: Mat4,
        geometry: DrawGeometry<'a>,
    ) {
        let DynamicAssetTemplate::Image(template) = template else {
            return;
        };
        let frame = self.frame;
        let (tex0_translation, tex0_rotation, page) = template
            .spritesheet
            .as_ref()
            .map_or(WHOLE_TEXTURE, |sheet| sheet.evaluate(frame.time_sec));
        let draw = DrawUniforms {
            color: layer.color,
            alpha: layer.alpha,
            tex0_translation,
            tex0_rotation,
            ..DrawUniforms::new(frame.view, model, frame.viewport)
        };
        let constants = template.pass.live_constants(&layer.overrides, frame, None);
        bindings.upload(&template.pass, frame, &draw, &constants);
        self.output.push(SceneDraw::Pass(PassDraw {
            pass: &template.pass,
            bindings,
            page,
            geometry,
        }));
    }
}
