use scene::AudioSpectrumSnapshot;

use crate::engine::Engine;
use crate::engine::node::Node;

impl Engine {
    pub fn audio_demand(&self) -> bool {
        return self.nodes.values().any(|node| match node {
            Node::Scene(scene) => {
                scene.usage.audio && scene.is_playing() && !node.layers().is_empty()
            }
            Node::Page(page) => page.audio_demand(),
            _ => false,
        });
    }

    pub fn deliver_audio(&mut self, snapshot: &AudioSpectrumSnapshot) {
        let web = snapshot.to_we_web_128();
        for node in self.nodes.values_mut() {
            match node {
                Node::Page(page) => {
                    page.deliver_audio(&web);
                }
                Node::Scene(scene) => {
                    scene.set_audio_spectrum(snapshot);
                }
                _ => {}
            }
        }
    }
}
