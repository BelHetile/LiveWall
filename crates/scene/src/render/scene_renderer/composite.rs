use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use super::structural::{obj_can_become_visible, scene_has_dynamic_layer_scripts};
use super::values::dynamic_to_bool;
use crate::doc::{DynamicValue, SceneDocument, SceneObject, SceneObjectKind};

pub(super) const COMPOSITE_KEY_PREFIX: &str = "_rt_we_composite_";

pub(super) struct CompositeSource {
    pub(super) key: String,
    pub(super) id: u64,
}

fn foreign_composite_id(texture: &str, own_id: Option<u64>) -> Option<u64> {
    let id = texture
        .strip_prefix("_rt_imageLayerComposite_")?
        .split('_')
        .next()?
        .parse()
        .ok()?;
    return (Some(id) != own_id).then_some(id);
}

pub(super) fn insert_composite_sources(
    doc: &mut SceneDocument,
    user_props: &BTreeMap<String, Value>,
) -> HashMap<usize, CompositeSource> {
    struct Inserter<'a> {
        originals: &'a [SceneObject],
        user_props: &'a BTreeMap<String, Value>,
        out: Vec<SceneObject>,
        sources: HashMap<usize, CompositeSource>,
        ready: HashMap<u64, bool>,
        next_id: u64,
    }

    impl Inserter<'_> {
        fn is_active(&self, visible: Option<&DynamicValue>) -> bool {
            return visible.is_none_or(|v| {
                return v.has_script() || dynamic_to_bool(v, self.user_props).unwrap_or(true);
            });
        }

        fn link(&mut self, obj: &mut SceneObject, own_id: Option<u64>) {
            for effect in &mut obj.effects {
                if !self.is_active(effect.visible.as_ref()) {
                    continue;
                }
                for texture in effect.passes.iter_mut().flat_map(|p| p.textures.iter_mut()) {
                    if let Some(name) = texture
                        && let Some(id) = foreign_composite_id(name, own_id)
                        && self.insert(id)
                    {
                        *name = format!("{COMPOSITE_KEY_PREFIX}{id}");
                    }
                }
            }
        }

        fn insert(&mut self, id: u64) -> bool {
            if let Some(ready) = self.ready.get(&id) {
                return *ready;
            }
            let Some(original) = self.originals.iter().find(|o| o.id == Some(id)) else {
                return false;
            };
            if original.kind() != SceneObjectKind::ImageOrModel {
                return false;
            }
            self.ready.insert(id, false);
            let mut copy = original.clone();
            self.link(&mut copy, Some(id));
            let key = format!("{COMPOSITE_KEY_PREFIX}{id}");
            copy.id = Some(self.next_id);
            self.next_id += 1;
            copy.name.clear();
            copy.visible = None;
            self.sources
                .insert(self.out.len(), CompositeSource { key, id });
            self.out.push(copy);
            self.ready.insert(id, true);
            return true;
        }
    }

    let any_can_show = scene_has_dynamic_layer_scripts(doc);
    let objects = &mut doc.objects;
    let uses_composites = objects.iter().any(|o| {
        return o.dependencies.iter().any(|dependency| {
            return dependency.kind == "emitterimage" && dependency.id.is_some();
        }) || o.effects.iter().flat_map(|e| &e.passes).any(|p| {
            return p
                .textures
                .iter()
                .flatten()
                .any(|t| foreign_composite_id(t, o.id).is_some());
        });
    });
    if !uses_composites {
        return HashMap::new();
    }

    let originals = std::mem::take(objects);
    let mut inserter = Inserter {
        originals: &originals,
        user_props,
        out: Vec::with_capacity(originals.len() + 4),
        sources: HashMap::new(),
        ready: HashMap::new(),
        next_id: originals.iter().filter_map(|o| o.id).max().unwrap_or(0) + 1,
    };
    for original in &originals {
        let mut obj = original.clone();
        if any_can_show || obj_can_become_visible(&obj) || inserter.is_active(obj.visible.as_ref())
        {
            let own_id = obj.id;
            inserter.link(&mut obj, own_id);
        }
        inserter.out.push(obj);
    }
    let image_ids: Vec<u64> = inserter
        .originals
        .iter()
        .flat_map(|object| object.dependencies.iter())
        .filter(|dependency| dependency.kind == "emitterimage")
        .filter_map(|dependency| dependency.id)
        .collect();
    for id in image_ids {
        inserter.insert(id);
    }
    let Inserter { out, sources, .. } = inserter;
    *objects = out;
    return sources;
}
