use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2_foundation::NSTimeZone;
use serde_json::Value;

use super::SceneRenderer;
use super::composite::CompositeSource;
use super::created::CreatedContent;
use super::effects::is_effect_visible;
use super::layer::LayerValues;
use super::load::SceneLoader;
use super::mesh::aligned_bounds;
use super::node::SceneNode;
use super::values::{dynamic_to_f32, read_f32, resolve_maybe_dynamic};
use crate::doc::{DynamicValue, ModelDefinition, SceneObject, parse_vec2_str, parse_vec3_str};
use crate::format::MdlFile;
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::puppet::PuppetRig;
use crate::script::{
    LayerChange, ParticleCommand, SceneScriptEngine, ScriptAttachmentInfo, ScriptBoneInfo,
    ScriptBoneWrite, ScriptHandle, ScriptLayerBones, ScriptLayerInfo, ScriptLayerOp, ScriptValue,
};

pub(super) struct ScriptedF32 {
    pub(super) handle: ScriptHandle,
    pub(super) current: Cell<f32>,
}

pub(super) struct ScriptedBool {
    pub(super) handle: ScriptHandle,
    pub(super) current: Cell<bool>,
}

pub(super) struct ScriptedField {
    pub(super) handle: ScriptHandle,
    pub(super) current: RefCell<ScriptValue>,
    sent: Cell<bool>,
}

pub(super) struct ScriptedVec3 {
    pub(super) handle: ScriptHandle,
    pub(super) current: Cell<[f32; 3]>,
}

pub(super) struct ScriptedString {
    pub(super) handle: ScriptHandle,
    pub(super) current: RefCell<String>,
}

#[derive(Default)]
pub(super) struct LayerScripts {
    pub(super) visible: Option<ScriptedBool>,
    pub(super) alpha: Option<ScriptedF32>,
    pub(super) color: Option<ScriptedVec3>,
    pub(super) origin: Option<ScriptedVec3>,
    pub(super) scale: Option<ScriptedVec3>,
    pub(super) angles: Option<ScriptedVec3>,
    pub(super) text: Option<ScriptedString>,
    puppet_blends: Vec<(usize, ScriptedF32)>,
    pub(super) effects: Vec<(usize, ScriptedBool)>,
    pub(super) instance: Vec<(String, ScriptedField)>,
}

impl LayerScripts {
    pub(super) fn blend_overrides(&self, rig: Option<&PuppetRig>) -> Vec<Option<f32>> {
        let Some(rig) = rig.filter(|_| !self.puppet_blends.is_empty()) else {
            return Vec::new();
        };
        let mut blends = vec![None; rig.layer_source_indices().len()];
        for (index, script) in &self.puppet_blends {
            if let Some(blend) = blends.get_mut(*index) {
                *blend = Some(script.current.get());
            }
        }
        return blends;
    }
}

pub(super) fn time_of_day() -> f32 {
    const DAY: i64 = 24 * 60 * 60;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let local = now + NSTimeZone::localTimeZone().secondsFromGMT() as i64;
    return local.rem_euclid(DAY) as f32 / DAY as f32;
}

pub(super) fn apply_layer_change(node: &SceneNode, change: LayerChange) {
    let state = node.state();
    if let Some(visible) = change.visible {
        state.visible.set(visible);
    }
    if let Some(origin) = change.origin {
        state.origin.set(origin);
    }
    if let Some(scale) = change.scale {
        state.scale.set(scale);
    }
    if let Some(angles) = change.angles {
        state.angles.set(angles.map(f32::to_radians));
    }
    if let Some(alpha) = change.alpha {
        state.alpha.set(alpha);
    }
    if let Some(color) = change.color {
        state.color.set(color);
    }
    if let (Some(frame), SceneNode::Image(layer)) = (change.tex_frame, node)
        && let Some(sheet) = &layer.spritesheet
    {
        sheet.frame_override.set(Some(frame));
    }
    if let Some(text) = change.text {
        if let Some(s) = &state.scripts.text {
            s.current.borrow_mut().clone_from(&text);
        }
        match node {
            SceneNode::Text(layer) => *layer.runtime_text.borrow_mut() = Some(text),
            SceneNode::Image(layer) => {
                if let Some((_, runtime_text)) = &layer.text_source {
                    *runtime_text.borrow_mut() = Some(text);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn create_script_engine(
    canvas_size: (u32, u32),
    user_props: &BTreeMap<String, Value>,
    objects: &[SceneObject],
    composites: &HashMap<usize, CompositeSource>,
    key_by_id: &HashMap<u64, u32>,
    assets: &SceneAssetSource,
    storage: Option<&str>,
) -> Option<SceneScriptEngine> {
    let mut se = match SceneScriptEngine::new_with_property_kinds(
        canvas_size,
        user_props,
        assets.property_kinds(),
    ) {
        Ok(se) => se,
        Err(err) => {
            tracing::warn!("Failed to initialize SceneScriptEngine: {err}");
            return None;
        }
    };
    if let Some(storage) = storage {
        se.restore_storage(storage);
    }
    let mut parents = Vec::new();
    for (idx, obj) in objects.iter().enumerate() {
        if composites.contains_key(&idx) {
            continue;
        }
        if let Some(parent) = obj.parent.and_then(|id| key_by_id.get(&id)) {
            parents.push((idx as u32, *parent, obj.attachment.clone()));
        }
        let values = LayerValues::read(obj, canvas_size, user_props);
        let text = obj
            .text
            .as_ref()
            .map(|d| d.resolve_text(user_props))
            .unwrap_or_default();
        let effects: Vec<Value> = obj
            .effects
            .iter()
            .map(|effect| {
                let passes: Vec<BTreeMap<&String, Value>> = effect
                    .passes
                    .iter()
                    .map(|pass| {
                        return pass
                            .constantshadervalues
                            .iter()
                            .map(|(k, v)| (k, resolve_maybe_dynamic(v, user_props)))
                            .collect();
                    })
                    .collect();
                return serde_json::json!({
                    "name": effect.name,
                    "visible": is_effect_visible(effect, user_props),
                    "passes": passes,
                });
            })
            .collect();
        let (bone_count, bones, attachments) = object_rig_metadata(assets, obj);
        se.register_layer_snapshot(&ScriptLayerInfo {
            key: idx as u32,
            id: obj.id,
            name: obj.name.clone(),
            origin: values.origin,
            scale: values.scale,
            angles: values.angles_deg(),
            alpha: values.alpha,
            visible: values.visible,
            color: values.color,
            volume: read_f32(obj.volume.as_ref(), user_props, 1.0),
            size: obj.size.as_deref().and_then(parse_vec2_str),
            solid: obj.solid == Some(true),
            bone_count,
            bones,
            attachments,
            is_camera: obj.kind() == crate::doc::SceneObjectKind::Camera,
            bounds: obj.size.as_deref().and_then(parse_vec2_str).map(|size| {
                let (x0, x1, y0, y1) = aligned_bounds(size[0], size[1], obj.alignment.as_deref());
                return [x0, x1, y0, y1];
            }),
            clickable: obj.solid != Some(false),
            effects: Value::from(effects),
            config: object_layer_config(obj, &values, &text, user_props),
            text,
        });
    }
    se.link_parents(&parents);
    return Some(se);
}

fn object_layer_config(
    obj: &SceneObject,
    values: &LayerValues,
    text: &str,
    user_props: &BTreeMap<String, Value>,
) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("name".to_string(), serde_json::json!(obj.name));
    map.insert("origin".to_string(), serde_json::json!(values.origin));
    map.insert("scale".to_string(), serde_json::json!(values.scale));
    map.insert("angles".to_string(), serde_json::json!(values.angles_deg()));
    map.insert("alpha".to_string(), serde_json::json!(values.alpha));
    map.insert("visible".to_string(), serde_json::json!(values.visible));
    map.insert("color".to_string(), serde_json::json!(values.color));
    if obj.text.is_some() {
        map.insert("text".to_string(), serde_json::json!(text));
    }
    if let Some(image) = obj.image.as_deref() {
        map.insert("image".to_string(), serde_json::json!(image));
    }
    if let Some(model) = obj.model.as_deref() {
        map.insert("model".to_string(), serde_json::json!(model));
    }
    if let Some(particle) = obj.particle.as_deref() {
        map.insert("particle".to_string(), serde_json::json!(particle));
    }
    if let Some(size) = obj.size.as_deref() {
        map.insert("size".to_string(), serde_json::json!(size));
    }
    if let Some(font) = obj.font.as_deref() {
        map.insert("font".to_string(), serde_json::json!(font));
    }
    if let Some(pointsize) = obj
        .pointsize
        .as_ref()
        .and_then(|d| dynamic_to_f32(d, user_props))
    {
        map.insert("pointsize".to_string(), serde_json::json!(pointsize));
    }
    if let Some(solid) = obj.solid {
        map.insert("solid".to_string(), serde_json::json!(solid));
    }
    if let Some(alignment) = obj.alignment.as_deref() {
        map.insert("alignment".to_string(), serde_json::json!(alignment));
    }
    return Value::Object(map);
}

fn mdl_script_metadata(mdl: &MdlFile) -> (usize, Vec<ScriptBoneInfo>, Vec<ScriptAttachmentInfo>) {
    let Some(skel) = mdl.skeleton.as_ref() else {
        return (0, Vec::new(), Vec::new());
    };
    let bones = skel
        .bones
        .iter()
        .map(|b| {
            return ScriptBoneInfo {
                name: b.name.clone(),
                parent: b.parent,
                local: b.bind_local_matrix,
            };
        })
        .collect::<Vec<_>>();
    let attachments = mdl
        .attachments
        .iter()
        .map(|a| {
            return ScriptAttachmentInfo {
                name: a.name.clone(),
                bone: a.bone_index as usize,
                local: a.local_matrix,
            };
        })
        .collect::<Vec<_>>();
    return (bones.len(), bones, attachments);
}

fn object_rig_metadata(
    assets: &SceneAssetSource,
    obj: &SceneObject,
) -> (usize, Vec<ScriptBoneInfo>, Vec<ScriptAttachmentInfo>) {
    if let Some(image) = obj.image.as_deref() {
        let Some(mdl) = assets
            .read_text(image)
            .and_then(|txt| ModelDefinition::parse_str(&txt).ok())
            .and_then(|model| model.puppet)
            .and_then(|puppet| assets.read_bytes(&puppet))
            .and_then(|bytes| MdlFile::from_bytes(&bytes).ok())
        else {
            return (0, Vec::new(), Vec::new());
        };
        return mdl_script_metadata(&mdl);
    }
    if let Some(model) = obj.model.as_deref() {
        let Some(mdl) = assets
            .read_bytes(model)
            .and_then(|bytes| MdlFile::from_bytes(&bytes).ok())
        else {
            return (0, Vec::new(), Vec::new());
        };
        return mdl_script_metadata(&mdl);
    }
    return (0, Vec::new(), Vec::new());
}

impl ScriptedBool {
    fn new((handle, value): (ScriptHandle, ScriptValue)) -> Self {
        return Self {
            handle,
            current: Cell::new(matches!(value, ScriptValue::Bool(true))),
        };
    }
}

impl ScriptedF32 {
    fn new((handle, value): (ScriptHandle, ScriptValue), base: f32) -> Self {
        let value = match value {
            ScriptValue::Float(value) => value,
            _ => base,
        };
        return Self {
            handle,
            current: Cell::new(value),
        };
    }
}

impl ScriptedVec3 {
    fn new((handle, value): (ScriptHandle, ScriptValue), base: [f32; 3]) -> Self {
        let value = match value {
            ScriptValue::Vec3(value) => value,
            _ => base,
        };
        return Self {
            handle,
            current: Cell::new(value),
        };
    }
}

impl ScriptedString {
    fn new((handle, value): (ScriptHandle, ScriptValue), base: &str) -> Self {
        let value = match value {
            ScriptValue::String(value) => value,
            _ => base.to_string(),
        };
        return Self {
            handle,
            current: RefCell::new(value),
        };
    }
}

fn instance_field_base(value: &Value) -> ScriptValue {
    if let Some(vector) = value.as_str().and_then(parse_vec3_str) {
        return ScriptValue::Vec3(vector);
    }
    return ScriptValue::Float(match value {
        Value::String(text) => text.trim().parse().unwrap_or(1.0),
        _ => value.as_f64().unwrap_or(1.0) as f32,
    });
}

impl SceneLoader<'_> {
    pub(super) fn compile_layer_scripts(
        &mut self,
        key: u32,
        obj: &SceneObject,
        values: &LayerValues,
        text: &str,
        rig: Option<&PuppetRig>,
    ) -> LayerScripts {
        let name = &obj.name;
        let user_props = self.res.user_props;
        let res = &mut self.res;
        let mut compile = |label: &str, value: Option<&DynamicValue>, base: ScriptValue| {
            let (source, properties) = value?.script_binding()?;
            let label = format!("{name}{label}");
            return res.compile_script(&label, source, properties, key, &base);
        };
        let mut scripts = LayerScripts {
            visible: compile(
                ".visible",
                obj.visible.as_ref(),
                ScriptValue::Bool(values.visible),
            )
            .map(ScriptedBool::new),
            ..LayerScripts::default()
        };
        for (index, effect) in obj.effects.iter().enumerate() {
            let base = ScriptValue::Bool(is_effect_visible(effect, user_props));
            let compiled = compile(&format!("#effect{index}"), effect.visible.as_ref(), base);
            scripts
                .effects
                .extend(compiled.map(|compiled| (index, ScriptedBool::new(compiled))));
        }
        scripts.alpha = compile(
            ".alpha",
            obj.alpha.as_ref(),
            ScriptValue::Float(values.alpha),
        )
        .map(|compiled| ScriptedF32::new(compiled, values.alpha));
        let mut vector = |label: &str, value: Option<&DynamicValue>, base: [f32; 3]| {
            return compile(label, value, ScriptValue::Vec3(base))
                .map(|compiled| ScriptedVec3::new(compiled, base));
        };
        scripts.color = vector(".color", obj.color.as_ref(), values.color);
        scripts.origin = vector(".origin", obj.origin.as_ref(), values.origin);
        scripts.scale = vector(".scale", obj.scale.as_ref(), values.scale);
        scripts.angles = vector(".angles", obj.angles.as_ref(), values.angles_deg());
        scripts.text = compile(
            ".text",
            obj.text.as_ref(),
            ScriptValue::String(text.to_string()),
        )
        .map(|compiled| ScriptedString::new(compiled, text));
        self.compile_instance_scripts(key, obj, &mut scripts);
        if let Some(rig) = rig {
            self.compile_blend_scripts(key, obj, rig, &mut scripts);
        }
        return scripts;
    }

    fn compile_instance_scripts(
        &mut self,
        key: u32,
        obj: &SceneObject,
        scripts: &mut LayerScripts,
    ) {
        let fields = obj.instanceoverride.as_ref().and_then(Value::as_object);
        for (field, value) in fields.into_iter().flatten() {
            let Some(source) = value.get("script").and_then(Value::as_str) else {
                continue;
            };
            let compiled = self.res.compile_script(
                &format!("{}.instance.{field}", obj.name),
                source,
                value.get("scriptproperties"),
                key,
                &instance_field_base(value.get("value").unwrap_or(&Value::Null)),
            );
            if let Some((handle, value)) = compiled {
                let scripted = ScriptedField {
                    handle,
                    current: RefCell::new(value),
                    sent: Cell::new(false),
                };
                scripts.instance.push((field.clone(), scripted));
            }
        }
    }

    fn compile_blend_scripts(
        &mut self,
        key: u32,
        obj: &SceneObject,
        rig: &PuppetRig,
        scripts: &mut LayerScripts,
    ) {
        for (index, source_index) in rig.layer_source_indices().into_iter().enumerate() {
            let Some(layer) = obj.animationlayers.get(source_index) else {
                continue;
            };
            let Some(blend) = layer.get("blend") else {
                continue;
            };
            let Some(source) = blend.get("script").and_then(Value::as_str) else {
                continue;
            };
            let name = layer.get("name").and_then(Value::as_str).unwrap_or("anim");
            let base = blend.get("value").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            let compiled = self.res.compile_script(
                &format!("{}.{name}.blend", obj.name),
                source,
                blend.get("scriptproperties"),
                key,
                &ScriptValue::Float(base),
            );
            scripts
                .puppet_blends
                .extend(compiled.map(|compiled| (index, ScriptedF32::new(compiled, base))));
        }
    }
}

impl SceneRenderer {
    fn sync_script_bones(&self, se: &mut SceneScriptEngine, time_sec: f32) {
        if !se.uses_bones() {
            return;
        }
        let mut entries: Vec<ScriptLayerBones> = Vec::new();
        for (node, key) in self.nodes.iter().zip(&self.node_keys) {
            if !se.reads_bones_of(*key) {
                continue;
            }
            let Some(rig) = node.puppet_rig() else {
                continue;
            };
            let blends = node.state().scripts.blend_overrides(Some(rig));
            rig.clear_script_writes();
            let (locals, worlds) = rig.animation_pose(time_sec, &blends);
            entries.push((*key, locals, worlds));
        }
        if !entries.is_empty() {
            se.sync_layer_bones(&entries);
        }
    }

    fn apply_script_bone_overrides(&self, se: &mut SceneScriptEngine) {
        if !se.uses_bones() {
            return;
        }
        let taken = se.take_bone_overrides();
        if taken.is_empty() {
            for node in &self.nodes {
                if let Some(rig) = node.puppet_rig() {
                    rig.clear_script_writes();
                }
            }
            return;
        }
        let mut by_key: HashMap<u32, Vec<ScriptBoneWrite>> = HashMap::new();
        for (key, writes) in taken {
            by_key.insert(key, writes);
        }
        for (node, key) in self.nodes.iter().zip(&self.node_keys) {
            let Some(rig) = node.puppet_rig() else {
                continue;
            };
            if let Some(writes) = by_key.remove(key) {
                rig.set_script_writes(&writes);
            } else {
                rig.clear_script_writes();
            }
        }
    }

    pub(super) fn step_layer_scripts(
        &self,
        gpu: &GpuContext,
        se: &mut SceneScriptEngine,
        time_sec: f32,
    ) {
        self.sync_script_bones(se, time_sec);
        for (node, key) in self.nodes.iter().zip(&self.node_keys) {
            if let SceneNode::Particle(node) = node
                && let Some(playing) = node.layer.playing_change()
            {
                se.set_layer_playing(*key, playing);
            }
        }
        for (key, layer) in self.created_layers.borrow().iter() {
            if let CreatedContent::Particle(layer) = &layer.content
                && let Some(playing) = layer.playing_change()
            {
                se.set_layer_playing(*key, playing);
            }
        }
        for node in &self.nodes {
            let state = node.state();
            let scripts = &state.scripts;
            if let Some(s) = &scripts.visible {
                let v = se.update_bool(s.handle, state.visible.get());
                s.current.set(v);
                state.visible.set(v);
            }
            if let Some(s) = &scripts.alpha {
                let v = se.update_f32(s.handle, state.alpha.get());
                s.current.set(v);
                state.alpha.set(v);
            }
            if let Some(s) = &scripts.color {
                let v = se.update_vec3(s.handle, state.color.get());
                s.current.set(v);
                state.color.set(v);
            }
            if let Some(s) = &scripts.origin {
                let v = se.update_vec3(s.handle, state.origin.get());
                s.current.set(v);
                state.origin.set(v);
            }
            if let Some(s) = &scripts.scale {
                let v = se.update_vec3(s.handle, state.scale.get());
                s.current.set(v);
                state.scale.set(v);
            }
            if let Some(s) = &scripts.angles {
                let v = se.update_vec3(s.handle, state.angles.get().map(f32::to_degrees));
                s.current.set(v);
                state.angles.set(v.map(f32::to_radians));
            }
            for (index, s) in &scripts.effects {
                let shown = se.update_bool(s.handle, s.current.get());
                if s.current.replace(shown) != shown {
                    node.show_effect(*index, shown);
                }
            }
            for (field, s) in &scripts.instance {
                let value = se.update_numbers(s.handle, &s.current.borrow());
                let numbers = match value {
                    ScriptValue::Float(v) => [v; 3],
                    ScriptValue::Vec3(v) => v,
                    _ => continue,
                };
                let is_changed = s.current.replace(value.clone()) != value;
                if (is_changed || !s.sent.replace(true))
                    && let SceneNode::Particle(node) = node
                {
                    node.layer
                        .command(ParticleCommand::Set(field.clone(), numbers));
                }
            }
            for (_, s) in &scripts.puppet_blends {
                let v = se.update_f32(s.handle, s.current.get());
                s.current.set(v);
            }
            if let Some(s) = &scripts.text {
                let runtime_text = match node {
                    SceneNode::Text(layer) => Some(&layer.runtime_text),
                    SceneNode::Image(layer) => layer.text_source.as_ref().map(|(_, text)| text),
                    _ => None,
                };
                let current = s.current.borrow().clone();
                let next = se.update_string(s.handle, &current);
                s.current.borrow_mut().clone_from(&next);
                if let Some(runtime_text) = runtime_text {
                    *runtime_text.borrow_mut() = Some(next);
                }
            }
        }
        let ops = se.take_scene_ops();
        self.pending_sound_triggers
            .borrow_mut()
            .extend(ops.sound_triggers);
        self.apply_mesh_ops(gpu, se.take_mesh_ops());
        let created: Vec<u32> = ops
            .layer_ops
            .iter()
            .filter_map(|op| match op {
                ScriptLayerOp::Create { key, .. } => Some(*key),
                _ => None,
            })
            .collect();
        self.apply_layer_ops(gpu, ops.layer_ops, time_sec);
        for key in created {
            if let Some(CreatedContent::Particle(layer)) =
                self.created_layers.borrow().get(&key).map(|l| &l.content)
            {
                se.set_layer_particle(key, &layer.instance_fields());
            }
        }
        self.sync_mesh_layers(gpu);
        self.apply_layer_changes(se.take_layer_mutations());
        if let Some(order) = ops.order {
            self.apply_layer_order(&order);
        }
        if let Some(camera) = se.take_camera_transforms() {
            *self.script_camera.borrow_mut() = Some(camera);
        }
        self.apply_script_bone_overrides(se);
    }
}
