use std::cell::RefCell;

use super::effects::{EffectChain, build_layer_effect_passes, used_effects};
use super::layer::{LayerState, LayerValues};
use super::load::SceneLoader;
use super::math::Mat4;
use super::mesh::{build_quad_from_bounds, upload_vertices};
use super::node::{PreparedLayer, SceneNode};
use super::pass::PassTarget;
use super::textures::cap_rt_dimensions_to;
use crate::doc::SceneObject;
use crate::render::context::GpuContext;
use crate::render::text::TextQuadRenderer;

pub(super) struct PreparedTextLayer {
    pub(super) state: LayerState,
    pub(super) runtime_text: RefCell<Option<String>>,
    pub(super) renderer: TextQuadRenderer,
}

pub(super) fn sync_text(
    gpu: &GpuContext,
    renderer: &TextQuadRenderer,
    runtime_text: &RefCell<Option<String>>,
) -> bool {
    let text = runtime_text.borrow();
    let text = text.as_deref().unwrap_or_else(|| renderer.initial_text());
    return renderer.sync_text_if_changed(gpu, text);
}

impl SceneLoader<'_> {
    pub(super) fn load_text(
        &mut self,
        key: u32,
        obj: &SceneObject,
        values: LayerValues,
    ) -> Result<SceneNode, String> {
        let text = obj
            .text
            .as_ref()
            .map(|d| d.resolve_text(self.res.user_props))
            .unwrap_or_default();
        let state = self.layer_state(key, obj, values, &text, None);
        let text = match &state.scripts.text {
            Some(script) => script.current.borrow().clone(),
            None => text,
        };
        let effects = used_effects(obj, self.res.user_props, self.switch_effects);
        let create = if effects.is_empty() {
            TextQuadRenderer::new
        } else {
            TextQuadRenderer::new_for_effects
        };
        let depth = self.res.scene_depth(wgpu::CompareFunction::LessEqual);
        let renderer = create(
            self.res.gpu,
            self.res.scene_draw_format,
            depth.clone(),
            self.res.assets,
            obj,
            text,
            self.res.user_props,
        )
        .map_err(|error| format!("Text load failed: {error}"))?;
        self.res.stats.texts_loaded += 1;

        let texture = renderer.gpu_texture();
        let (w, h) = texture.texture_size;
        let rt_size = cap_rt_dimensions_to(w, h, self.rt_max_dim);
        let passes = if effects.is_empty() {
            Vec::new()
        } else {
            let chain = EffectChain {
                layer_name: &obj.name,
                layer_key: key,
                layer_effects: &obj.effects,
                used_effects: &effects,
                switch_effects: self.switch_effects,
                ping: self.ping_targets(rt_size),
                base_texture: Some(&texture),
                scene_rt: self.targets.scene.as_ref(),
                rt_size,
                rt_max_dim: self.rt_max_dim,
                output: PassTarget::SceneOutput,
                output_format: self.res.scene_draw_format,
                depth_stencil: depth,
                blending: Some("translucent"),
                is_compose: false,
                copies_background: false,
                to_offscreen: false,
            };
            build_layer_effect_passes(&mut self.res, &mut self.rt_pool, &chain).passes
        };
        if passes.is_empty() {
            return Ok(SceneNode::Text(Box::new(PreparedTextLayer {
                state,
                runtime_text: RefCell::new(None),
                renderer,
            })));
        }

        let (x0, x1, y0, y1) = renderer.quad_bounds();
        let quad = build_quad_from_bounds(x0, x1, y0, y1, [1.0, 1.0]);
        let label = format!("text-eff-vb-{}", obj.name);
        return Ok(SceneNode::Image(Box::new(PreparedLayer {
            state,
            local_ortho: Mat4::ortho_wgpu(x0, x1, y0, y1, -10.0, 10.0),
            fullscreen: false,
            is_billboard_sprite: false,
            camera_relative: obj.camerarelative.unwrap_or(false),
            skip_when_silent: false,
            capture_scene_into: None,
            clear_rt_before_passes: None,
            composite_into: None,
            vertex_buffer: upload_vertices(self.res.gpu, &label, &quad),
            unpadded_vertex_buffer: None,
            rt_size: [rt_size.0 as f32, rt_size.1 as f32],
            puppet_mesh: None,
            puppet_rig: None,
            secondary_puppets: Vec::new(),
            spritesheet: None,
            text_source: Some((renderer, RefCell::new(None))),
            passes,
        })));
    }
}
