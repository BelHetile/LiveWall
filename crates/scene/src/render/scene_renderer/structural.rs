use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::created::{collect_registered_assets, normalize_asset_key};
use super::effects::{can_switch, is_effect_visible, used_effects};
use super::node::{SceneNode, load_object_model_and_pass};
use super::pass::PassTarget;
use crate::doc::{
    DynamicValue, EffectDefinition, MaterialDefinition, MaterialPass, ModelDefinition,
    SceneDocument, SceneObject, SceneObjectKind,
};
use crate::format::MdlFile;
use crate::render::assets::SceneAssetSource;

fn add_dynamic_user_refs(dv: Option<&DynamicValue>, out: &mut HashSet<String>) {
    let Some(DynamicValue::Bound(bound)) = dv else {
        return;
    };
    let Some(binding) = &bound.user else {
        return;
    };
    match binding {
        crate::doc::UserPropertyBinding::Name(name)
        | crate::doc::UserPropertyBinding::Conditional { name, .. } => {
            out.insert(name.clone());
        }
    }
}

pub(super) fn add_json_user_refs(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(user) = map.get("user") {
                if let Some(name) = user.as_str() {
                    out.insert(name.to_string());
                } else if let Some(name) = user.get("name").and_then(Value::as_str) {
                    out.insert(name.to_string());
                }
            }
            if let Some(entries) = map.get("usertextures") {
                add_user_texture_refs(entries, out);
            }
            if let Some(Value::Object(entries)) = map.get("usershadervalues") {
                for key in entries.keys() {
                    out.insert(key.clone());
                }
            }
            for child in map.values() {
                add_json_user_refs(child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                add_json_user_refs(child, out);
            }
        }
        _ => {}
    }
}

fn add_user_texture_refs(value: &Value, out: &mut HashSet<String>) {
    for entry in value.as_array().into_iter().flatten() {
        if let Some(name) = entry.as_str() {
            out.insert(name.to_string());
        } else if let Some(name) = entry.get("name").and_then(Value::as_str) {
            out.insert(name.to_string());
        }
    }
}

fn add_user_texture_slice_refs(entries: &[Value], out: &mut HashSet<String>) {
    for entry in entries {
        if let Some(name) = entry.as_str() {
            out.insert(name.to_string());
        } else if let Some(name) = entry.get("name").and_then(Value::as_str) {
            out.insert(name.to_string());
        }
    }
}

pub(super) fn add_scripted_constant_refs(raw: &Value, out: &mut HashSet<String>) {
    let Some(map) = raw.as_object() else {
        add_json_user_refs(raw, out);
        return;
    };
    for (key, value) in map {
        if key != "script" && key != "scriptproperties" {
            add_json_user_refs(value, out);
        }
    }
}

fn collect_material_pass_structural_refs(mat_pass: &MaterialPass, out: &mut HashSet<String>) {
    for value in mat_pass.combos.values() {
        add_json_user_refs(value, out);
    }
    add_user_texture_slice_refs(&mat_pass.usertextures, out);
    for value in mat_pass.constantshadervalues.values() {
        if value.get("script").is_some() {
            add_scripted_constant_refs(value, out);
        }
    }
}

fn collect_effect_structural_refs(
    assets: &SceneAssetSource,
    obj: &SceneObject,
    user_props: &BTreeMap<String, Value>,
    switch_effects: bool,
    out: &mut HashSet<String>,
) {
    for effect in &obj.effects {
        let included = can_switch(effect, switch_effects) || is_effect_visible(effect, user_props);
        if !included {
            continue;
        }
        for pass in &effect.passes {
            for value in pass.combos.values() {
                add_json_user_refs(value, out);
            }
            add_user_texture_slice_refs(&pass.usertextures, out);
            for value in pass.constantshadervalues.values() {
                if value.get("script").is_some() {
                    add_scripted_constant_refs(value, out);
                }
            }
        }
        let Some(text) = assets.read_text(&effect.file) else {
            continue;
        };
        let Ok(def) = EffectDefinition::parse_str(&text) else {
            continue;
        };
        for pass in &def.passes {
            for value in pass.combos.values() {
                add_json_user_refs(value, out);
            }
            add_user_texture_slice_refs(&pass.usertextures, out);
            for value in pass.constantshadervalues.values() {
                if value.get("script").is_some() {
                    add_scripted_constant_refs(value, out);
                }
            }
            if let Some(mat_path) = pass.material.as_deref()
                && let Some(mat_text) = assets.read_effect_material_text(&effect.file, mat_path)
                && let Ok(mat_def) = MaterialDefinition::parse_str(&mat_text)
            {
                for mat_pass in &mat_def.passes {
                    collect_material_pass_structural_refs(mat_pass, out);
                }
            }
        }
    }
}

fn collect_json_asset_refs(
    value: &Value,
    assets: &SceneAssetSource,
    visited: &mut HashSet<String>,
    out: &mut HashSet<String>,
) {
    add_json_user_refs(value, out);
    match value {
        Value::Object(map) => {
            for child in map.values() {
                collect_json_asset_refs(child, assets, visited, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_json_asset_refs(child, assets, visited, out);
            }
        }
        Value::String(text) => {
            if text.len() > 256 || text.contains('\n') || !text.ends_with(".json") {
                return;
            }
            let key = normalize_asset_key(text);
            if !visited.insert(key) {
                return;
            }
            let Some(file_text) = assets.read_text(text) else {
                return;
            };
            let Ok(parsed) = crate::json::parse::<Value>(file_text.as_bytes()) else {
                return;
            };
            collect_json_asset_refs(&parsed, assets, visited, out);
        }
        _ => {}
    }
}

fn collect_file_tree_structural_refs(
    assets: &SceneAssetSource,
    path: &str,
    visited: &mut HashSet<String>,
    out: &mut HashSet<String>,
) {
    let key = normalize_asset_key(path);
    if !visited.insert(key) {
        return;
    }
    let Some(text) = assets.read_text(path) else {
        return;
    };
    let Ok(parsed) = crate::json::parse::<Value>(text.as_bytes()) else {
        return;
    };
    collect_json_asset_refs(&parsed, assets, visited, out);
}

pub(super) fn compute_structural_props(
    assets: &SceneAssetSource,
    doc: &SceneDocument,
    user_props: &BTreeMap<String, Value>,
    switch_effects: bool,
    has_composites: bool,
    node_keys: &[u32],
    nodes: &[SceneNode],
) -> HashSet<String> {
    let mut out = HashSet::new();
    let obj_by_id: HashMap<u64, &SceneObject> = doc
        .objects
        .iter()
        .filter_map(|o| o.id.map(|id| (id, o)))
        .collect();
    let node_set: HashSet<usize> = node_keys.iter().map(|key| *key as usize).collect();
    let node_by_idx: HashMap<usize, &SceneNode> = node_keys
        .iter()
        .zip(nodes.iter())
        .map(|(key, node)| (*key as usize, node))
        .collect();
    for (idx, obj) in doc.objects.iter().enumerate() {
        let mut visibility_refs = HashSet::new();
        add_dynamic_user_refs(obj.visible.as_ref(), &mut visibility_refs);
        let mut parent_id = obj.parent;
        let mut depth = 0usize;
        while let Some(pid) = parent_id {
            if depth >= 16 {
                break;
            }
            let Some(parent) = obj_by_id.get(&pid).copied() else {
                break;
            };
            add_dynamic_user_refs(parent.visible.as_ref(), &mut visibility_refs);
            parent_id = parent.parent;
            depth += 1;
        }
        if !visibility_refs.is_empty() {
            let has_node = node_set.contains(&idx);
            let direct_swapchain = node_by_idx.get(&idx).is_some_and(|node| {
                return node
                    .passes()
                    .iter()
                    .any(|pass| matches!(pass.target, PassTarget::FinalSwapchain));
            });
            let kind = obj.kind();
            let always_structural =
                has_composites || (kind != SceneObjectKind::Light && !has_node) || direct_swapchain;
            if always_structural {
                out.extend(visibility_refs);
            }
        }
        for layer in &obj.animationlayers {
            add_json_user_refs(layer, &mut out);
        }
        match obj.kind() {
            SceneObjectKind::Particle => {
                if let Some(path) = obj.particle.as_deref() {
                    let mut visited = HashSet::new();
                    collect_file_tree_structural_refs(assets, path, &mut visited, &mut out);
                }
                if let Some(over) = obj.instanceoverride.as_ref() {
                    add_json_user_refs(over, &mut out);
                }
            }
            SceneObjectKind::Model3D => {
                if let Some(path) = obj.model.as_deref()
                    && let Some(bytes) = assets.read_bytes(path)
                    && let Ok(mdl) = MdlFile::from_bytes(&bytes)
                {
                    for sub in &mdl.submeshes {
                        if let Some(text) = assets.read_text(&sub.material_path)
                            && let Ok(mat) = MaterialDefinition::parse_str(&text)
                        {
                            for pass in &mat.passes {
                                collect_material_pass_structural_refs(pass, &mut out);
                            }
                        }
                    }
                }
            }
            SceneObjectKind::Text => {
                let visible_effects = used_effects(obj, user_props, switch_effects);
                collect_effect_structural_refs(assets, obj, user_props, switch_effects, &mut out);
                if !visible_effects.is_empty() {
                    add_dynamic_user_refs(obj.text.as_ref(), &mut out);
                    add_dynamic_user_refs(obj.pointsize.as_ref(), &mut out);
                    add_dynamic_user_refs(obj.backgroundcolor.as_ref(), &mut out);
                    add_dynamic_user_refs(obj.backgroundbrightness.as_ref(), &mut out);
                }
            }
            SceneObjectKind::ImageOrModel => {
                collect_effect_structural_refs(assets, obj, user_props, switch_effects, &mut out);
                let (_model, mat_pass) = load_object_model_and_pass(obj, assets);
                collect_material_pass_structural_refs(&mat_pass, &mut out);
                if let Some(instance) = obj.instance.as_ref().and_then(Value::as_object) {
                    if let Some(combos) = instance.get("combos").and_then(Value::as_object) {
                        for value in combos.values() {
                            add_json_user_refs(value, &mut out);
                        }
                    }
                    if let Some(user) = instance.get("usertextures") {
                        add_user_texture_refs(user, &mut out);
                    }
                    if let Some(constants) = instance
                        .get("constantshadervalues")
                        .and_then(Value::as_object)
                    {
                        for value in constants.values() {
                            if value.get("script").is_some() {
                                add_scripted_constant_refs(value, &mut out);
                            }
                        }
                    }
                }
                if let Some(image) = obj.image.as_deref()
                    && let Some(text) = assets.read_text(image)
                    && let Ok(model) = ModelDefinition::parse_str(&text)
                    && let Some(mat_path) = model.material.as_deref()
                    && let Some(mat_text) = assets.read_text(mat_path)
                    && let Ok(mat) = MaterialDefinition::parse_str(&mat_text)
                {
                    for pass in &mat.passes {
                        collect_material_pass_structural_refs(pass, &mut out);
                    }
                }
            }
            _ => {}
        }
        for effect in &obj.effects {
            if has_composites || !can_switch(effect, switch_effects) {
                add_dynamic_user_refs(effect.visible.as_ref(), &mut out);
            }
        }
    }
    let mut visited = HashSet::new();
    for asset_path in collect_registered_assets(doc) {
        collect_file_tree_structural_refs(assets, &asset_path, &mut visited, &mut out);
    }
    return out;
}

pub(super) fn scene_has_dynamic_layer_scripts(doc: &SceneDocument) -> bool {
    let check = |dv: Option<&DynamicValue>| -> bool {
        return dv
            .and_then(DynamicValue::script_binding)
            .is_some_and(|(src, _)| {
                return [
                    "getLayer",
                    "applyUserProperties",
                    "createLayer",
                    "enumerateLayers",
                    "sortLayer",
                    "getParent",
                    "getChildren",
                ]
                .iter()
                .any(|call| src.contains(call));
            });
    };
    return doc.objects.iter().any(|o| {
        return check(o.visible.as_ref())
            || check(o.origin.as_ref())
            || check(o.scale.as_ref())
            || check(o.angles.as_ref())
            || check(o.alpha.as_ref())
            || check(o.color.as_ref())
            || check(o.text.as_ref());
    });
}

pub(super) fn obj_can_become_visible(obj: &SceneObject) -> bool {
    return obj
        .visible
        .as_ref()
        .is_some_and(|d| d.has_script() || d.has_animation());
}

pub(super) fn obj_has_any_script(obj: &SceneObject) -> bool {
    return obj.visible.as_ref().is_some_and(DynamicValue::has_script)
        || obj.origin.as_ref().is_some_and(DynamicValue::has_script)
        || obj.scale.as_ref().is_some_and(DynamicValue::has_script)
        || obj.angles.as_ref().is_some_and(DynamicValue::has_script)
        || obj.alpha.as_ref().is_some_and(DynamicValue::has_script)
        || obj.color.as_ref().is_some_and(DynamicValue::has_script)
        || obj.text.as_ref().is_some_and(DynamicValue::has_script)
        || obj.effects.iter().any(|eff| {
            return eff.visible.as_ref().is_some_and(DynamicValue::has_script)
                || eff.passes.iter().any(|p| {
                    return p
                        .constantshadervalues
                        .values()
                        .any(|v| v.get("script").and_then(Value::as_str).is_some());
                });
        });
}
