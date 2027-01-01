use std::cell::RefCell;
use std::sync::Arc;

use super::SceneRenderer;
use super::layer::LayerState;
use super::math::Mat4;
use super::mesh::{MeshBuffers, SceneVertex, build_quad_from_bounds};
use super::model::{PreparedModel3D, PreparedModelSubmesh};
use super::particle_layer::PreparedParticleNode;
use super::pass::{CompiledPass, PassTarget, TextureCopy, add_resized};
use super::text_layer::PreparedTextLayer;
use super::textures::{SpriteSheetAnim, cap_rt_dimensions_to};
use crate::doc::{MaterialDefinition, MaterialPass, ModelDefinition, SceneObject, parse_vec2_str};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::puppet::PuppetRig;
use crate::render::text::TextQuadRenderer;
use crate::render::texture::GpuTexture;

pub(super) struct PreparedPuppetChannelmap {
    pub(super) submesh: PreparedModelSubmesh,
    pub(super) target_rt: Arc<GpuTexture>,
    pub(super) ortho: Mat4,
}

pub(super) struct PreparedLayer {
    pub(super) state: LayerState,
    pub(super) local_ortho: Mat4,
    pub(super) fullscreen: bool,
    pub(super) is_billboard_sprite: bool,
    pub(super) camera_relative: bool,
    pub(super) skip_when_silent: bool,
    pub(super) capture_scene_into: Option<Arc<GpuTexture>>,
    pub(super) clear_rt_before_passes: Option<(Arc<GpuTexture>, wgpu::Color)>,
    pub(super) composite_into: Option<TextureCopy>,
    pub(super) vertex_buffer: wgpu::Buffer,
    pub(super) unpadded_vertex_buffer: Option<wgpu::Buffer>,
    pub(super) rt_size: [f32; 2],
    pub(super) puppet_mesh: Option<MeshBuffers>,
    pub(super) puppet_rig: Option<PuppetRig>,
    pub(super) secondary_puppets: Vec<PreparedPuppetChannelmap>,
    pub(super) spritesheet: Option<SpriteSheetAnim>,
    pub(super) text_source: Option<(TextQuadRenderer, RefCell<Option<String>>)>,
    pub(super) passes: Vec<CompiledPass>,
}

pub(super) enum SceneNode {
    Image(Box<PreparedLayer>),
    Model3D(Box<PreparedModel3D>),
    Particle(Box<PreparedParticleNode>),
    Text(Box<PreparedTextLayer>),
    ScriptController(Box<LayerState>),
}

#[derive(Clone, Copy)]
pub(super) enum DrawItem {
    Node(usize),
    Created(u32),
}

impl SceneNode {
    pub(super) fn state(&self) -> &LayerState {
        match self {
            Self::Image(node) => return &node.state,
            Self::Model3D(node) => return &node.state,
            Self::Particle(node) => return &node.state,
            Self::Text(node) => return &node.state,
            Self::ScriptController(state) => return state,
        }
    }

    pub(super) fn state_mut(&mut self) -> &mut LayerState {
        match self {
            Self::Image(node) => return &mut node.state,
            Self::Model3D(node) => return &mut node.state,
            Self::Particle(node) => return &mut node.state,
            Self::Text(node) => return &mut node.state,
            Self::ScriptController(state) => return state,
        }
    }

    pub(super) fn puppet_rig(&self) -> Option<&PuppetRig> {
        match self {
            Self::Image(node) => return node.puppet_rig.as_ref(),
            Self::Model3D(node) => return node.puppet_rig.as_ref(),
            _ => return None,
        }
    }

    pub(super) fn show_effect(&self, index: usize, shown: bool) {
        for pass in self.passes() {
            if pass.effect.is_some_and(|(effect, _)| effect == index) {
                pass.hidden.set(!shown);
            }
        }
    }

    pub(super) fn passes(&self) -> Vec<&CompiledPass> {
        match self {
            Self::Image(node) => return node.passes.iter().collect(),
            Self::Model3D(node) => return node.submeshes.iter().map(|s| &s.pass).collect(),
            _ => return Vec::new(),
        }
    }

    pub(super) fn passes_mut(&mut self) -> Vec<&mut CompiledPass> {
        match self {
            Self::Image(node) => return node.passes.iter_mut().collect(),
            Self::Model3D(node) => return node.submeshes.iter_mut().map(|s| &mut s.pass).collect(),
            _ => return Vec::new(),
        }
    }
}

pub(super) fn load_object_model_and_pass(
    obj: &SceneObject,
    assets: &SceneAssetSource,
) -> (Option<ModelDefinition>, MaterialPass) {
    let model = obj
        .image
        .as_deref()
        .and_then(|p| assets.read_text(p))
        .and_then(|txt| ModelDefinition::parse_str(&txt).ok());
    let pass = model
        .as_ref()
        .and_then(|m| m.material.as_deref())
        .or(obj.sprite.as_deref())
        .and_then(|p| assets.read_text(p))
        .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
        .and_then(|mat| mat.passes.into_iter().next())
        .unwrap_or_default();
    return (model, pass);
}

pub(super) fn resolve_layer_size(
    obj: &SceneObject,
    model: Option<&ModelDefinition>,
    sheet: Option<&SpriteSheetAnim>,
    texture: &GpuTexture,
    canvas: (u32, u32),
) -> [f32; 2] {
    let is_bare_quad = obj.image.is_none()
        && obj
            .shape
            .as_deref()
            .is_some_and(|shape| shape.eq_ignore_ascii_case("quad"));
    if sheet.is_none() && obj.fullscreen == Some(true) {
        return [canvas.0 as f32, canvas.1 as f32];
    }
    if let Some([w, h]) = obj.size.as_deref().and_then(parse_vec2_str)
        && w > 0.0
        && h > 0.0
    {
        return [w, h];
    }
    if sheet.is_none() && obj.sprite.is_some() {
        return [1.0, 1.0];
    }
    if sheet.is_none() && is_bare_quad {
        return [canvas.1 as f32; 2];
    }
    if let Some(size) = model.and_then(ModelDefinition::size) {
        return size;
    }
    if let Some(sheet) = sheet {
        return sheet.first_frame_size();
    }
    let (w, h) = texture.natural_size;
    return [w as f32, h as f32];
}

impl SceneRenderer {
    pub(super) fn fit_texts(&mut self, gpu: &GpuContext) {
        let limit = self.rt_max_dim;
        for node in &mut self.nodes {
            let SceneNode::Image(layer) = node else {
                continue;
            };
            let Some((renderer, text)) = &layer.text_source else {
                continue;
            };
            let old = renderer.gpu_texture();
            let text = text.borrow();
            let text = text.as_deref().unwrap_or_else(|| renderer.initial_text());
            if !renderer.fit(gpu, text) {
                continue;
            }
            let new = renderer.gpu_texture();
            let (x0, x1, y0, y1) = renderer.quad_bounds();
            let size = cap_rt_dimensions_to(new.texture_size.0, new.texture_size.1, limit);
            let old_size = layer.rt_size;
            layer.rt_size = [size.0 as f32, size.1 as f32];
            layer.local_ortho = Mat4::ortho_wgpu(x0, x1, y0, y1, -10.0, 10.0);
            let quad = build_quad_from_bounds(x0, x1, y0, y1, [1.0, 1.0]);
            gpu.queue()
                .write_buffer(&layer.vertex_buffer, 0, SceneVertex::slice_as_bytes(&quad));
            let mut swaps = vec![(old, new)];
            for pass in &layer.passes {
                if let PassTarget::Offscreen(target) = &pass.target {
                    add_resized(gpu, &mut swaps, target, old_size, layer.rt_size);
                }
            }
            for pass in &layer.passes {
                for (from, to) in pass.pre_copies.iter().chain(&pass.hidden_copy) {
                    if swaps.iter().any(|(old, _)| Arc::ptr_eq(old, from)) {
                        add_resized(gpu, &mut swaps, to, old_size, layer.rt_size);
                    }
                }
            }
            for pass in &mut layer.passes {
                pass.swap_textures(gpu.device(), &swaps, &self.fallback_white);
            }
        }
    }
}
