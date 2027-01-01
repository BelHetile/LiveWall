use scene::MediaMetadataSnapshot;

use crate::engine::Engine;
use crate::engine::node::Node;
use crate::engine::page::rules::MediaSlot;

impl Engine {
    pub fn media_demand(&self) -> bool {
        return self.nodes.values().any(|node| match node {
            Node::Scene(scene) => {
                scene.usage.media && scene.is_playing() && !node.layers().is_empty()
            }
            Node::Page(page) => page.media_demand(),
            _ => false,
        });
    }

    pub fn deliver_scene_media(&mut self, snapshot: &MediaMetadataSnapshot) {
        for node in self.nodes.values_mut() {
            if let Node::Scene(scene) = node
                && scene.usage.media
            {
                scene.dispatch_media(snapshot);
            }
        }
    }

    pub fn broadcast_page_media(&mut self, slot: MediaSlot, payload: &serde_json::Value) -> bool {
        let mut delivered = false;
        for node in self.nodes.values_mut() {
            if let Node::Page(page) = node
                && page.deliver_media(slot, payload)
            {
                delivered = true;
            }
        }
        return delivered;
    }
}
