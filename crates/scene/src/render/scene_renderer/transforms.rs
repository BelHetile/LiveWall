use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use super::SceneRenderer;
use super::created::CreatedLayer;
use super::layer::LayerValues;
use super::math::{Mat4, local_matrix};
use super::node::SceneNode;
use super::values::read_bool;
use crate::doc::SceneObject;

pub(super) struct SceneTransformEntry {
    pub(super) parent: Option<u32>,
    pub(super) attachment: Option<String>,
    pub(super) node_index: Option<usize>,
    pub(super) origin: [f32; 3],
    pub(super) scale: [f32; 3],
    pub(super) angles: [f32; 3],
    pub(super) visible: bool,
}

pub(super) struct TransformEval<'a> {
    pub(super) nodes: &'a [SceneNode],
    pub(super) entries: &'a HashMap<u32, SceneTransformEntry>,
    pub(super) created: &'a BTreeMap<u32, CreatedLayer>,
    pub(super) time_sec: f32,
    pub(super) parallax: [f32; 2],
    pub(super) done: HashMap<u32, Option<(Mat4, bool)>>,
}

impl TransformEval<'_> {
    pub(super) fn attachment(&self, parent: u32, name: Option<&str>) -> Mat4 {
        let Some(name) = name else {
            return Mat4::identity();
        };
        let Some(node) = self
            .entries
            .get(&parent)
            .and_then(|entry| entry.node_index)
            .map(|index| &self.nodes[index])
        else {
            return Mat4::identity();
        };
        let Some(rig) = node.puppet_rig().filter(|rig| rig.has_attachments()) else {
            return Mat4::identity();
        };
        let blend_overrides = node.state().scripts.blend_overrides(Some(rig));
        return rig
            .evaluate_attachment_mat4(name, self.time_sec, &blend_overrides)
            .map_or(Mat4::identity(), Mat4);
    }

    fn own(&self, key: u32) -> (Mat4, bool) {
        if let Some(layer) = self.created.get(&key) {
            let local = local_matrix(layer.origin, layer.scale, layer.angles);
            return (local, layer.visible);
        }
        let Some(entry) = self.entries.get(&key) else {
            return (Mat4::identity(), true);
        };
        let Some(index) = entry.node_index else {
            return (
                local_matrix(entry.origin, entry.scale, entry.angles),
                entry.visible,
            );
        };
        let state = self.nodes[index].state();
        let mut origin = state.origin.get();
        let parallax_depth = state.parallax_depth.get();
        origin[0] += self.parallax[0] * parallax_depth[0];
        origin[1] += self.parallax[1] * parallax_depth[1];
        let local = local_matrix(origin, state.scale.get(), state.angles.get());
        return (local, state.visible.get());
    }

    pub(super) fn world(&mut self, key: u32) -> (Mat4, bool) {
        match self.done.get(&key) {
            Some(Some(world)) => return *world,
            Some(None) => return self.own(key),
            None => {}
        }
        self.done.insert(key, None);
        let (local, visible) = self.own(key);
        let (parent, parent_visible) = self.parent(key);
        let world = (Mat4::mul(parent, local), visible && parent_visible);
        self.done.insert(key, Some(world));
        return world;
    }

    pub(super) fn parent(&mut self, key: u32) -> (Mat4, bool) {
        let entries = self.entries;
        let Some(entry) = entries.get(&key) else {
            return (Mat4::identity(), true);
        };
        let Some(parent) = entry.parent.filter(|parent| *parent != key) else {
            return (Mat4::identity(), true);
        };
        let (world, visible) = self.world(parent);
        let attachment = self.attachment(parent, entry.attachment.as_deref());
        return (Mat4::mul(world, attachment), visible);
    }
}

pub(super) fn is_ancestor_visible(
    mut parent_id: Option<u64>,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> bool {
    let mut depth = 0usize;
    while let Some(pid) = parent_id {
        if depth >= 16 {
            break;
        }
        let Some(&p) = obj_by_id.get(&pid) else {
            break;
        };
        if !read_bool(p.visible.as_ref(), user_props, true) {
            return false;
        }
        parent_id = p.parent;
        depth += 1;
    }
    return true;
}

pub(super) fn default_object_origin(obj: &SceneObject, ortho_w: f32, ortho_h: f32) -> [f32; 3] {
    if obj.parent.is_some() {
        return [0.0, 0.0, 0.0];
    }
    return [ortho_w * 0.5, ortho_h * 0.5, 0.0];
}

pub(super) fn compute_parent_transform(
    mut parent_id: Option<u64>,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> Mat4 {
    let mut chain = Vec::new();
    let mut depth = 0usize;
    while let Some(pid) = parent_id {
        if depth >= 16 {
            break;
        }
        let Some(&p) = obj_by_id.get(&pid) else {
            break;
        };
        let values = LayerValues::read(p, (0, 0), user_props);
        chain.push(local_matrix(values.origin, values.scale, values.angles));
        parent_id = p.parent;
        depth += 1;
    }
    let mut acc = Mat4::identity();
    for m in chain.into_iter().rev() {
        acc = Mat4::mul(acc, m);
    }
    return acc;
}

impl SceneRenderer {
    pub(super) fn update_parent_transforms(&self, time_sec: f32, parallax: [f32; 2]) {
        if !self.has_parented_nodes.get() {
            return;
        }
        let entries = self.transform_entries.borrow();
        let mut created = self.created_layers.borrow_mut();
        let mut eval = TransformEval {
            nodes: &self.nodes,
            entries: &entries,
            created: &created,
            time_sec,
            parallax,
            done: HashMap::new(),
        };
        for (index, key) in self.node_keys.iter().enumerate() {
            let (transform, visible) = eval.parent(*key);
            self.nodes[index].state().parent_transform.set(transform);
            let follows = self.scripts_reach_layers && !self.composite_keys.contains_key(key);
            self.node_shown[index].set(visible || !follows);
        }
        let parents: Vec<(Mat4, bool)> = created.keys().map(|key| eval.parent(*key)).collect();
        for (layer, (transform, visible)) in created.values_mut().zip(parents) {
            layer.parent_transform = transform;
            layer.shown = visible;
        }
    }
}
