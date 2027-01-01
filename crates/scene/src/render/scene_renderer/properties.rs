use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::SceneRenderer;
use super::created::CreatedContent;
use super::effects::is_effect_visible;
use super::layer::LayerValues;
use super::lights::read_lights;
use super::node::SceneNode;
use super::pass::{CompiledPass, constant_inputs_changed, scripted_constant_base};
use super::settings::SceneSettings;
use super::structural::add_scripted_constant_refs;
use super::transforms::is_ancestor_visible;
use super::values::{json_value_to_vec4, object_parallax_depth, read_f32};
use crate::doc::{DynamicValue, SceneObject, SceneObjectKind};
use crate::render::context::GpuContext;

const MAX_PARENTS: usize = 16;

impl SceneRenderer {
    pub fn set_user_property_overrides(
        &mut self,
        gpu: &GpuContext,
        overrides: &BTreeMap<String, Value>,
    ) -> bool {
        let mut new_props = self.default_props.clone();
        new_props.extend(overrides.clone());
        if new_props == self.user_props {
            return true;
        }
        let changed = changed_properties(&self.user_props, &new_props);
        if changed
            .keys()
            .any(|key| self.structural_props.contains(key))
        {
            return false;
        }
        let dv_changed = |value: &Option<DynamicValue>| reads_any(value.as_ref(), &changed);
        let settings = SceneSettings::read(&self.doc, &new_props);
        let active_bloom = self.quality.bloom_enabled && settings.bloom.enabled;
        let active_ssao = self.has_depth && self.quality.ssao_enabled && settings.ssao.enabled;
        if active_bloom != self.scene_bloom.is_some() || active_ssao != self.ssao_pass.is_some() {
            return false;
        }
        if let Some(pass) = &self.scene_bloom {
            let bloom = &settings.bloom;
            pass.update_params(gpu.queue(), bloom.threshold, bloom.strength, bloom.tint);
        }
        if let Some(pass) = &self.ssao_pass {
            let ssao = &settings.ssao;
            pass.update_params(gpu.queue(), ssao.strength, ssao.radius_px, ssao.bias);
        }
        let particle_fov = settings.particle_fov;
        let fov_changed = particle_fov != self.particle_scene.fov;
        self.particle_scene.fov = particle_fov;
        self.settings = settings;

        let mut layer_sync: Vec<(u32, &'static str, Value)> = Vec::new();
        self.update_sounds(&new_props, &changed, &mut layer_sync);

        let obj_by_id: HashMap<u64, &SceneObject> = self
            .doc
            .objects
            .iter()
            .filter_map(|o| o.id.map(|id| (id, o)))
            .collect();
        self.lights = read_lights(&self.doc, &obj_by_id, &new_props);

        {
            let doc = &self.doc;
            let node_keys = &self.node_keys;
            let scripts_reach_layers = self.scripts_reach_layers;
            let composite_keys = &self.composite_keys;
            for (node, key) in self.nodes.iter_mut().zip(node_keys.iter()) {
                let key_idx = *key as usize;
                let Some(obj) = doc.objects.get(key_idx) else {
                    continue;
                };
                let composite = composite_keys.contains_key(key);
                let visibility_changed = is_visibility_changed(obj, &obj_by_id, &changed);
                let text_changed = dv_changed(&obj.text);
                let style_changed = dv_changed(&obj.pointsize)
                    || dv_changed(&obj.backgroundcolor)
                    || dv_changed(&obj.backgroundbrightness);
                let is_controller = matches!(node, SceneNode::ScriptController(_));
                let canvas = match node {
                    SceneNode::Model3D(_) | SceneNode::ScriptController(_) => (0, 0),
                    _ => self.canvas_size,
                };
                let mut values = LayerValues::read(obj, canvas, &new_props);
                values.visible = composite
                    || values.visible
                        && (scripts_reach_layers
                            || is_ancestor_visible(obj.parent, &obj_by_id, &new_props));
                let state = node.state_mut();
                let synced = state.apply_settings(obj, &values, visibility_changed, dv_changed);
                layer_sync.extend(
                    synced
                        .into_iter()
                        .map(|(field, value)| (*key, field, value)),
                );
                if !is_controller
                    && (dv_changed(&obj.parallax_depth) || dv_changed(&obj.parallax_depth_camel))
                {
                    state
                        .parallax_depth
                        .set(object_parallax_depth(obj, &new_props));
                }
                let live_text = if text_changed {
                    Some(
                        obj.text
                            .as_ref()
                            .map(|d| d.resolve_text(&new_props))
                            .unwrap_or_default(),
                    )
                } else {
                    None
                };
                if let Some(text) = &live_text
                    && !obj.text.as_ref().is_some_and(DynamicValue::has_script)
                {
                    layer_sync.push((*key, "text", Value::String(text.clone())));
                }
                match node {
                    SceneNode::Image(layer) => {
                        if let Some((renderer, _)) = &mut layer.text_source {
                            if let Some(text) = &live_text {
                                renderer.set_initial_text(text);
                            }
                            if style_changed {
                                renderer.update_style(obj, &new_props);
                            }
                        }
                    }
                    SceneNode::Particle(pn) => {
                        pn.layer.brightness = values.brightness;
                        if fov_changed {
                            pn.layer.set_fov(particle_fov);
                        }
                    }
                    SceneNode::Text(tl) => {
                        if let Some(text) = &live_text {
                            tl.renderer.set_initial_text(text);
                        }
                        if style_changed {
                            tl.renderer.update_style(obj, &new_props);
                        }
                    }
                    SceneNode::Model3D(_) | SceneNode::ScriptController(_) => {}
                }
                for pass in node.passes_mut() {
                    if let Some((effect_idx, _)) = pass.effect
                        && let Some(effect) = obj.effects.get(effect_idx)
                        && dv_changed(&effect.visible)
                    {
                        pass.hidden.set(!is_effect_visible(effect, &new_props));
                    }
                    update_constants(pass, &new_props, &changed);
                }
            }
        }
        self.update_unrendered_transforms(&new_props, &changed);
        if fov_changed {
            for layer in self.created_layers.borrow_mut().values_mut() {
                if let CreatedContent::Particle(particle) = &mut layer.content {
                    particle.set_fov(particle_fov);
                }
            }
        }
        self.user_props = new_props;
        if let Some(se_cell) = &self.script_engine {
            let mut se = se_cell.borrow_mut();
            for (key, field, value) in &layer_sync {
                se.sync_layer_field(*key, field, value);
            }
            se.apply_user_properties_changed(&self.user_props, &changed);
        }
        return true;
    }

    fn update_sounds(
        &mut self,
        props: &BTreeMap<String, Value>,
        changed: &BTreeMap<String, Value>,
        layer_sync: &mut Vec<(u32, &'static str, Value)>,
    ) {
        let mut sound_updates: Vec<(String, f32)> = Vec::new();
        for (idx, obj) in self.doc.objects.iter().enumerate() {
            if obj.kind() != SceneObjectKind::Sound {
                continue;
            }
            if !reads_any(obj.volume.as_ref(), changed) {
                continue;
            }
            let Some(name) = self.sound_keys.get(&(idx as u32)) else {
                continue;
            };
            let volume = read_f32(obj.volume.as_ref(), props, 1.0);
            sound_updates.push((name.clone(), volume));
            layer_sync.push((idx as u32, "volume", Value::from(f64::from(volume))));
            if let Some(spec) = self.sound_specs.iter_mut().find(|s| s.name == *name) {
                spec.volume = volume;
            }
        }
        if !sound_updates.is_empty() {
            self.pending_sound_volumes
                .borrow_mut()
                .extend(sound_updates);
        }
    }

    fn update_unrendered_transforms(
        &self,
        props: &BTreeMap<String, Value>,
        changed: &BTreeMap<String, Value>,
    ) {
        let dv_changed = |value: &Option<DynamicValue>| reads_any(value.as_ref(), changed);
        let mut entries = self.transform_entries.borrow_mut();
        for (doc_idx, obj) in self.doc.objects.iter().enumerate() {
            let Some(entry) = entries.get_mut(&(doc_idx as u32)) else {
                continue;
            };
            if entry.node_index.is_some() {
                continue;
            }
            let values = LayerValues::read(obj, (0, 0), props);
            if dv_changed(&obj.origin) {
                entry.origin = values.origin;
            }
            if dv_changed(&obj.scale) {
                entry.scale = values.scale;
            }
            if dv_changed(&obj.angles) {
                entry.angles = values.angles;
            }
            if dv_changed(&obj.visible) {
                entry.visible = values.visible;
            }
        }
    }
}

fn changed_properties(
    old: &BTreeMap<String, Value>,
    new: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let removed = old
        .keys()
        .filter(|key| !new.contains_key(*key))
        .map(|key| (key.clone(), Value::Null));
    return new
        .iter()
        .filter(|(key, value)| old.get(*key) != Some(value))
        .map(|(key, value)| (key.clone(), value.clone()))
        .chain(removed)
        .collect();
}

fn reads_any(value: Option<&DynamicValue>, changed: &BTreeMap<String, Value>) -> bool {
    return value
        .and_then(DynamicValue::user_reference)
        .is_some_and(|name| changed.contains_key(name));
}

fn is_visibility_changed(
    object: &SceneObject,
    objects: &HashMap<u64, &SceneObject>,
    changed: &BTreeMap<String, Value>,
) -> bool {
    return std::iter::successors(Some(object), |object| {
        return objects.get(&object.parent?).copied();
    })
    .take(MAX_PARENTS + 1)
    .any(|object| reads_any(object.visible.as_ref(), changed));
}

fn update_constants(
    pass: &mut CompiledPass,
    props: &BTreeMap<String, Value>,
    changed: &BTreeMap<String, Value>,
) {
    let Some(inputs) = &pass.constant_inputs else {
        return;
    };
    if !constant_inputs_changed(inputs, changed) {
        return;
    }
    let constants = inputs.resolve(props);
    for ac in &mut pass.animated_constants {
        if let Some(value) = constants.get(&ac.key) {
            ac.base = json_value_to_vec4(value);
        }
    }
    for constant in &pass.scripted_constants {
        let Some(raw) = inputs.constantshadervalues.get(&constant.key) else {
            continue;
        };
        if raw.get("script").is_none() {
            continue;
        }
        let mut refs = HashSet::new();
        add_scripted_constant_refs(raw, &mut refs);
        if refs.iter().any(|k| changed.contains_key(k))
            && let Some(value) = constants.get(&constant.key)
        {
            *constant.current.borrow_mut() = scripted_constant_base(Some(value));
        }
    }
    pass.constants = constants;
}
