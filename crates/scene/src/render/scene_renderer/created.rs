use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;

use super::SceneRenderer;
use super::layer_scripts::apply_layer_change;
use super::load::LoadStats;
use super::math::Mat4;
use super::mesh::{
    SceneVertex, aligned_bounds, build_quad_from_bounds, mesh_vertices, upload_mesh_buffer,
    upload_vertices,
};
use super::model::{ModelFeatures, compile_model_pass};
use super::node::{DrawItem, SceneNode};
use super::pass::{
    CompiledPass, ConstantOverrides, MaterialPassSpec, PassBindings, PassTarget,
    blend_state_from_we, compile_material_pass, make_depth_stencil, set_override,
};
use super::resources::SceneResources;
use super::textures::SpriteSheetAnim;
use super::transforms::SceneTransformEntry;
use crate::doc::{
    DynamicValue, MaterialDefinition, ModelDefinition, SceneDocument, SceneObject, parse_vec2_str,
};
use crate::render::context::GpuContext;
use crate::render::particles::ParticleLayer;
use crate::render::text::TextQuadRenderer;
use crate::script::{LayerChange, MeshEdit, MeshOp, ScriptLayerOp};

pub(super) struct DynamicImageTemplate {
    pub(super) vertex_buffer: wgpu::Buffer,
    pub(super) spritesheet: Option<SpriteSheetAnim>,
    pub(super) pass: CompiledPass,
}

pub(super) enum DynamicAssetTemplate {
    Image(Box<DynamicImageTemplate>),
    Particle(Box<ParticleLayer>),
}

pub(super) struct CreatedLayer {
    pub(super) visible: bool,
    pub(super) shown: bool,
    pub(super) origin: [f32; 3],
    pub(super) scale: [f32; 3],
    pub(super) angles: [f32; 3],
    pub(super) parent_transform: Mat4,
    pub(super) color: [f32; 3],
    pub(super) alpha: f32,
    pub(super) overrides: ConstantOverrides,
    pub(super) content: CreatedContent,
}

pub(super) enum CreatedContent {
    Empty,
    Image {
        template: Rc<DynamicAssetTemplate>,
        bindings: PassBindings,
        quad: Option<wgpu::Buffer>,
    },
    Particle(Box<ParticleLayer>),
    Text {
        renderer: Box<TextQuadRenderer>,
        text: String,
    },
    Mesh {
        mesh: u32,
        parts: Vec<Option<MeshPart>>,
    },
}

pub(super) struct MeshPart {
    pub(super) template: Rc<DynamicAssetTemplate>,
    pub(super) bindings: PassBindings,
}

#[derive(Default)]
pub(super) struct ScriptMesh {
    pub(super) shapes: Vec<Option<MeshShape>>,
    dropped: bool,
}

#[derive(Default)]
pub(super) struct MeshShape {
    pub(super) template: Option<Rc<DynamicAssetTemplate>>,
    pub(super) format: String,
    pub(super) vertices: Option<wgpu::Buffer>,
    pub(super) vertex_count: u32,
    pub(super) indices: Option<wgpu::Buffer>,
    pub(super) index_count: u32,
}

impl DynamicImageTemplate {
    pub(super) fn uv_scale(&self) -> [f32; 2] {
        if self.spritesheet.is_some() {
            return [1.0, 1.0];
        }
        return self
            .pass
            .textures
            .first()
            .map_or([1.0, 1.0], |t| t.uv_scale);
    }
}

pub(super) fn normalize_asset_key(path: &str) -> String {
    return path
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase();
}

pub(super) fn collect_registered_assets(doc: &SceneDocument) -> Vec<String> {
    let mut out = Vec::new();
    let mut scan_script = |dv: Option<&DynamicValue>| {
        let Some((src, _)) = dv.and_then(DynamicValue::script_binding) else {
            return;
        };
        let mut rest = src;
        while let Some(pos) = rest.find("registerAsset") {
            rest = &rest[pos + "registerAsset".len()..];
            let trimmed = rest.trim_start();
            let Some(after_paren) = trimmed.strip_prefix('(') else {
                continue;
            };
            let arg = after_paren.trim_start();
            let Some(quote) = arg.chars().next().filter(|&c| c == '\'' || c == '"') else {
                continue;
            };
            let after_q = &arg[quote.len_utf8()..];
            if let Some(end_q) = after_q.find(quote) {
                let path = after_q[..end_q].trim();
                if !path.is_empty() && !out.iter().any(|p: &String| p.eq_ignore_ascii_case(path)) {
                    out.push(path.to_string());
                }
            }
        }
    };
    for o in &doc.objects {
        scan_script(o.visible.as_ref());
        scan_script(o.origin.as_ref());
        scan_script(o.scale.as_ref());
        scan_script(o.angles.as_ref());
        scan_script(o.alpha.as_ref());
        scan_script(o.color.as_ref());
        scan_script(o.text.as_ref());
    }
    return out;
}

pub(super) fn load_dynamic_asset_template(
    res: &mut SceneResources<'_>,
    asset_path: &str,
) -> Option<DynamicAssetTemplate> {
    const SEED: u64 = 777;
    let lower = normalize_asset_key(asset_path);
    if lower.starts_with("particles/") {
        let mut loader = res.particle_loader(None, 1.0);
        let (layer, _) = ParticleLayer::load(&mut loader, asset_path, asset_path, 1.0, None, SEED)?;
        res.stats.count_particle(&layer);
        return Some(DynamicAssetTemplate::Particle(Box::new(layer)));
    }

    let model = if lower.starts_with("materials/") {
        ModelDefinition {
            material: Some(asset_path.to_string()),
            ..ModelDefinition::default()
        }
    } else {
        ModelDefinition::parse_str(&res.assets.read_text(asset_path)?).ok()?
    };
    let material_text = res.assets.read_text(model.material.as_deref()?)?;
    let mut material = MaterialDefinition::parse_str(&material_text)
        .ok()?
        .passes
        .into_iter()
        .next()?
        .with_user_textures(res.assets, res.user_props);
    let (mut textures, spritesheet) = res.material_textures(&mut material, true);
    if textures.is_empty() {
        textures.push(Arc::clone(&res.fallback_white));
    }

    let size = model
        .size()
        .or_else(|| spritesheet.as_ref().map(SpriteSheetAnim::first_frame_size))
        .unwrap_or_else(|| {
            let (w, h) = textures[0].image_size;
            return [w.max(1) as f32, h.max(1) as f32];
        });
    let (x0, x1, y0, y1) = aligned_bounds(size[0], size[1], Some("center"));
    let uv_scale = match spritesheet {
        Some(_) => [1.0, 1.0],
        None => textures[0].uv_scale,
    };
    let quad = build_quad_from_bounds(x0, x1, y0, y1, uv_scale);
    let vertex_buffer = upload_vertices(res.gpu, &format!("dyn-tpl-vb-{asset_path}"), &quad);

    let label = format!("dyn-tpl-{asset_path}");
    let is_lit = material.shader.as_deref().is_some_and(|shader| {
        let shader = shader.to_ascii_lowercase();
        return shader.starts_with("generic") && !shader.starts_with("genericimage");
    });
    let compiled = if is_lit {
        let features = ModelFeatures::default();
        compile_model_pass(res, &label, 0, &material, textures, features, None)
    } else {
        let compare = if material.depthtest.as_deref() == Some("disabled") {
            wgpu::CompareFunction::Always
        } else {
            wgpu::CompareFunction::LessEqual
        };
        let spec = MaterialPassSpec {
            label: &label,
            material: &material,
            textures,
            spritesheet_pages: spritesheet
                .as_ref()
                .map_or(&[], |sheet| sheet.page_textures.as_slice()),
            format: res.scene_draw_format,
            blend: blend_state_from_we(material.blending.as_deref()),
            depth_stencil: res.scene_depth(compare),
            target: PassTarget::SceneOutput,
            geometry: None,
        };
        compile_material_pass(res, spec)
    };
    match compiled {
        Ok(pass) => {
            return Some(DynamicAssetTemplate::Image(Box::new(
                DynamicImageTemplate {
                    vertex_buffer,
                    spritesheet,
                    pass,
                },
            )));
        }
        Err(error) => {
            tracing::warn!("cannot prepare {asset_path} for scripts: {error}");
            return None;
        }
    }
}

impl SceneRenderer {
    pub(super) fn template(
        &self,
        gpu: &GpuContext,
        path: &str,
    ) -> Option<Rc<DynamicAssetTemplate>> {
        let key = normalize_asset_key(path);
        if let Some(template) = self.dynamic_templates.borrow().get(&key) {
            return template.clone();
        }
        let mut resources = SceneResources {
            gpu,
            assets: &self.assets,
            user_props: &self.user_props,
            particle_scene: self.particle_scene,
            scene_draw_format: self.scene_draw_format,
            has_depth: self.has_depth,
            max_uncompressed_tex_dim: self.max_uncompressed_tex_dim,
            fallback_white: Arc::clone(&self.fallback_white),
            fallback_particle: Arc::clone(&self.fallback_particle),
            textures: HashMap::new(),
            script_engine: None,
            stats: LoadStats::default(),
        };
        let template = load_dynamic_asset_template(&mut resources, path).map(Rc::new);
        if template.is_none() {
            tracing::warn!("a script uses {path}, which cannot be drawn");
        }
        self.dynamic_templates
            .borrow_mut()
            .insert(key, template.clone());
        return template;
    }

    pub(super) fn apply_mesh_ops(&self, gpu: &GpuContext, ops: Vec<MeshOp>) {
        let mut meshes = self.script_meshes.borrow_mut();
        for op in ops {
            let (mesh, index, edit, vertices, indices, format, material) = match op {
                MeshOp::Drop(mesh) => {
                    if let Some(mesh) = meshes.get_mut(&mesh) {
                        mesh.dropped = true;
                    }
                    continue;
                }
                MeshOp::Shape {
                    mesh,
                    shape,
                    edit,
                    vertices,
                    indices,
                    format,
                    material,
                } => (mesh, shape, edit, vertices, indices, format, material),
            };
            let shapes = &mut meshes.entry(mesh).or_default().shapes;
            if edit == MeshEdit::Remove {
                if let Some(shape) = shapes.get_mut(index) {
                    *shape = None;
                }
                continue;
            }
            if shapes.len() <= index {
                shapes.resize_with(index + 1, || None);
            }
            let shape = shapes[index].get_or_insert_default();
            if let Some(format) = format {
                shape.format = format;
            }
            if let Some(material) = material {
                shape.template = self.template(gpu, &material);
            }
            if let Some(raw) = vertices {
                let uv_scale = match shape.template.as_deref() {
                    Some(DynamicAssetTemplate::Image(template)) => template.uv_scale(),
                    _ => [1.0, 1.0],
                };
                let vertices = mesh_vertices(&raw, &shape.format, uv_scale);
                shape.vertex_count = vertices.len() as u32;
                upload_mesh_buffer(
                    gpu,
                    &mut shape.vertices,
                    SceneVertex::slice_as_bytes(&vertices),
                    wgpu::BufferUsages::VERTEX,
                );
            }
            if let Some(indices) = indices {
                let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
                shape.index_count = indices.len() as u32;
                upload_mesh_buffer(gpu, &mut shape.indices, &bytes, wgpu::BufferUsages::INDEX);
            }
        }
    }

    fn create_content(
        &self,
        gpu: &GpuContext,
        key: u32,
        mesh: Option<u32>,
        object: Value,
        time_sec: f32,
    ) -> CreatedContent {
        if let Some(mesh) = mesh {
            return CreatedContent::Mesh {
                mesh,
                parts: Vec::new(),
            };
        }
        let obj: SceneObject = match serde_json::from_value(object) {
            Ok(obj) => obj,
            Err(error) => {
                tracing::warn!("a script created a layer that cannot be read: {error}");
                return CreatedContent::Empty;
            }
        };
        if obj.text.is_some() {
            let depth = make_depth_stencil(self.has_depth, false, wgpu::CompareFunction::LessEqual);
            match TextQuadRenderer::new(
                gpu,
                self.scene_draw_format,
                depth,
                &self.assets,
                &obj,
                String::new(),
                &self.user_props,
            ) {
                Ok(renderer) => {
                    return CreatedContent::Text {
                        renderer: Box::new(renderer),
                        text: String::new(),
                    };
                }
                Err(error) => {
                    tracing::warn!("a script created text that cannot be drawn: {error}");
                    return CreatedContent::Empty;
                }
            }
        }
        let solid = (obj.solid == Some(true)).then_some("models/util/solidlayer.json");
        let Some(path) = obj.particle.as_deref().or(obj.image.as_deref()).or(solid) else {
            return CreatedContent::Empty;
        };
        let Some(template) = self.template(gpu, path) else {
            return CreatedContent::Empty;
        };
        match &*template {
            DynamicAssetTemplate::Particle(particle) => {
                let layer = particle.spawn_instance(gpu, time_sec, u64::from(key) + 1);
                return CreatedContent::Particle(Box::new(layer));
            }
            DynamicAssetTemplate::Image(image) => {
                let mut quad = None;
                if let Some(size) = obj.size.as_deref().and_then(parse_vec2_str) {
                    let (x0, x1, y0, y1) =
                        aligned_bounds(size[0], size[1], obj.alignment.as_deref());
                    let vertices = build_quad_from_bounds(x0, x1, y0, y1, image.uv_scale());
                    quad = Some(upload_vertices(gpu, "created-quad-vb", &vertices));
                }
                let bindings = PassBindings::new(gpu.device(), &image.pass, &self.fallback_white);
                return CreatedContent::Image {
                    bindings,
                    quad,
                    template: Rc::clone(&template),
                };
            }
        }
    }

    pub(super) fn apply_layer_ops(&self, gpu: &GpuContext, ops: Vec<ScriptLayerOp>, time_sec: f32) {
        for op in ops {
            match op {
                ScriptLayerOp::Create { key, mesh, object } => {
                    let content = self.create_content(gpu, key, mesh, object, time_sec);
                    self.created_layers.borrow_mut().insert(
                        key,
                        CreatedLayer {
                            visible: true,
                            shown: true,
                            origin: [0.0; 3],
                            scale: [1.0; 3],
                            angles: [0.0; 3],
                            parent_transform: Mat4::identity(),
                            color: [1.0; 3],
                            alpha: 1.0,
                            overrides: Vec::new(),
                            content,
                        },
                    );
                }
                ScriptLayerOp::Destroy { key } => {
                    if self.created_layers.borrow_mut().remove(&key).is_some() {
                        self.transform_entries.borrow_mut().remove(&key);
                    }
                }
                ScriptLayerOp::Parent {
                    key,
                    parent,
                    attachment,
                } => {
                    let mut entries = self.transform_entries.borrow_mut();
                    let entry = entries.entry(key).or_insert_with(|| {
                        return SceneTransformEntry {
                            parent: None,
                            attachment: None,
                            node_index: None,
                            origin: [0.0; 3],
                            scale: [1.0; 3],
                            angles: [0.0; 3],
                            visible: true,
                        };
                    });
                    entry.parent = parent;
                    entry.attachment = attachment;
                    self.has_parented_nodes.set(true);
                }
                ScriptLayerOp::Material {
                    key,
                    effect,
                    pass,
                    name,
                    value,
                } => {
                    if let Some(layer) = self.created_layers.borrow_mut().get_mut(&key) {
                        set_override(&mut layer.overrides, &name, value);
                        continue;
                    }
                    for (node, node_key) in self.nodes.iter().zip(&self.node_keys) {
                        if *node_key != key && self.composite_keys.get(node_key) != Some(&key) {
                            continue;
                        }
                        for compiled in node.passes() {
                            let matches = match (effect, compiled.effect) {
                                (None, None) => true,
                                (Some(effect), Some((index, step))) => {
                                    effect == index && pass.is_none_or(|pass| pass == step)
                                }
                                _ => false,
                            };
                            if matches {
                                set_override(&mut compiled.overrides.borrow_mut(), &name, value);
                            }
                        }
                    }
                }
                ScriptLayerOp::Effect {
                    key,
                    effect,
                    visible,
                } => {
                    for (node, node_key) in self.nodes.iter().zip(&self.node_keys) {
                        if *node_key == key || self.composite_keys.get(node_key) == Some(&key) {
                            node.show_effect(effect, visible);
                        }
                    }
                }
                ScriptLayerOp::Particle { key, command } => {
                    if let Some(CreatedContent::Particle(layer)) =
                        self.created_layers.borrow().get(&key).map(|l| &l.content)
                    {
                        layer.command(command);
                        continue;
                    }
                    for (node, node_key) in self.nodes.iter().zip(&self.node_keys) {
                        if let SceneNode::Particle(node) = node
                            && *node_key == key
                        {
                            node.layer.command(command.clone());
                        }
                    }
                }
                ScriptLayerOp::Video { video, time } => {
                    if let Some((_, player)) = self.video_textures.get(video) {
                        player.set_time(time);
                    }
                }
            }
        }
    }

    pub(super) fn apply_layer_order(&self, order: &[u32]) {
        let index_by_key: HashMap<u32, usize> = self
            .node_keys
            .iter()
            .enumerate()
            .map(|(index, key)| (*key, index))
            .collect();
        let created = self.created_layers.borrow();
        let is_copy = |index: usize| self.composite_keys.contains_key(&self.node_keys[index]);
        let mut placed = vec![false; self.nodes.len()];
        let mut items = Vec::with_capacity(order.len() + self.composite_keys.len());
        for key in order {
            if created.contains_key(key) {
                items.push(DrawItem::Created(*key));
                continue;
            }
            let Some(&index) = index_by_key.get(key) else {
                continue;
            };
            let mut first = index;
            while first > 0 && is_copy(first - 1) {
                first -= 1;
            }
            for (offset, placed) in placed[first..=index].iter_mut().enumerate() {
                *placed = true;
                items.push(DrawItem::Node(first + offset));
            }
        }
        let orphans: Vec<DrawItem> = (0..self.nodes.len())
            .filter(|index| !placed[*index] && is_copy(*index))
            .map(DrawItem::Node)
            .collect();
        items.splice(0..0, orphans);
        *self.draw_order.borrow_mut() = items;
    }

    pub(super) fn sync_mesh_layers(&self, gpu: &GpuContext) {
        let mut created = self.created_layers.borrow_mut();
        let mut meshes = self.script_meshes.borrow_mut();
        let mut used = Vec::new();
        for layer in created.values_mut() {
            let CreatedContent::Mesh { mesh, parts } = &mut layer.content else {
                continue;
            };
            used.push(*mesh);
            let Some(mesh) = meshes.get(mesh) else {
                parts.clear();
                continue;
            };
            parts.resize_with(mesh.shapes.len(), || None);
            for (part, shape) in parts.iter_mut().zip(&mesh.shapes) {
                let Some(template) = shape.as_ref().and_then(|s| s.template.as_ref()) else {
                    *part = None;
                    continue;
                };
                if part
                    .as_ref()
                    .is_some_and(|part| Rc::ptr_eq(&part.template, template))
                {
                    continue;
                }
                *part = match &**template {
                    DynamicAssetTemplate::Image(image) => Some(MeshPart {
                        template: Rc::clone(template),
                        bindings: PassBindings::new(
                            gpu.device(),
                            &image.pass,
                            &self.fallback_white,
                        ),
                    }),
                    DynamicAssetTemplate::Particle(_) => None,
                };
            }
        }
        meshes.retain(|key, mesh| !mesh.dropped || used.contains(key));
    }

    pub(super) fn apply_layer_changes(&self, changes: Vec<LayerChange>) {
        let mut created = self.created_layers.borrow_mut();
        let mut entries = self.transform_entries.borrow_mut();
        for change in changes {
            if let Some(volume) = change.volume
                && let Some(name) = self.sound_keys.get(&change.key)
            {
                self.pending_sound_volumes
                    .borrow_mut()
                    .push((name.clone(), volume));
            }
            let Some(layer) = created.get_mut(&change.key) else {
                let Some(entry) = entries.get_mut(&change.key) else {
                    continue;
                };
                if let Some(index) = entry.node_index {
                    apply_layer_change(&self.nodes[index], change);
                    continue;
                }
                if let Some(visible) = change.visible {
                    entry.visible = visible;
                }
                if let Some(origin) = change.origin {
                    entry.origin = origin;
                }
                if let Some(scale) = change.scale {
                    entry.scale = scale;
                }
                if let Some(angles) = change.angles {
                    entry.angles = angles.map(f32::to_radians);
                }
                continue;
            };
            layer.visible = change.visible.unwrap_or(layer.visible);
            layer.origin = change.origin.unwrap_or(layer.origin);
            layer.scale = change.scale.unwrap_or(layer.scale);
            layer.angles = change
                .angles
                .map_or(layer.angles, |a| a.map(f32::to_radians));
            layer.color = change.color.unwrap_or(layer.color);
            layer.alpha = change.alpha.unwrap_or(layer.alpha);
            if let CreatedContent::Text { text, .. } = &mut layer.content
                && let Some(changed) = change.text
            {
                *text = changed;
            }
        }
    }
}
