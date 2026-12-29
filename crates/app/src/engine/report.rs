use crate::engine::Engine;
use crate::engine::node::Node;
use crate::engine::window::desktop_icon_level;
use crate::model::{ItemId, ItemKind, Library};
use std::collections::HashSet;

#[derive(serde::Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct WindowReport {
    pub space: String,
    pub display: Option<String>,
    pub scale: f64,
    pub number: u32,
    pub level: i64,
    pub frame: [f64; 4],
    pub is_on_active_space: bool,
    pub active: bool,
    pub can_join_all: bool,
    pub item: Option<String>,
    pub rate: f64,
    pub ready: bool,
}

#[derive(serde::Serialize)]
pub struct NodeReport {
    pub item: String,
    pub kind: ItemKind,
    pub layers: usize,
    pub keys: Vec<String>,
}

// Physical windows can still show protected artwork intentionally, or retain
// its old layer during a transition. A sealed library never authorizes raw
// diagnostics to disclose the corresponding UUID, media kind or playback data.
// Allowlisting also hides a stale node no longer present in the visible model.
fn seal_reports(windows: &mut [WindowReport], nodes: &mut Vec<NodeReport>, visible: &HashSet<ItemId>) {
    let allowed = |item: &str| item.parse::<ItemId>().is_ok_and(|id| visible.contains(&id));
    for window in windows {
        if window.item.as_deref().is_some_and(|item| !allowed(item)) {
            window.item = None;
            window.rate = 0.0;
            window.ready = false;
        }
    }
    nodes.retain(|node| allowed(&node.item));
}

impl Engine {
    pub(crate) fn diagnostic_windows(&self, library: &Library, unlocked: bool) -> (Vec<WindowReport>, Vec<NodeReport>) {
        let mut windows = self.windows();
        let mut nodes = self.node_summary();
        if !unlocked {
            let visible = library.items.iter().filter(|item| !library.is_private(item)).map(|item| item.id).collect();
            seal_reports(&mut windows, &mut nodes, &visible);
        }
        (windows, nodes)
    }

    pub fn rate_ready(&self, item: ItemId) -> (f64, bool) {
        if !self.multi_live.authority_current() {
            return (0.0, false);
        }
        return match self.nodes.get(&item) {
            Some(Node::Video(video)) => (f64::from(video.rate()), video.is_ready()),
            Some(Node::Scene(scene)) => (f64::from(scene.speed()), scene.loaded()),
            Some(Node::Page(page)) => (f64::from(u8::from(page.is_playing())), page.loaded()),
            _ => (0.0, false),
        };
    }

    pub fn windows(&self) -> Vec<WindowReport> {
        if self.staging_unsupported() {
            return Vec::new();
        }
        let Some(level) = desktop_icon_level() else { return Vec::new() };
        let mut reports = Vec::new();
        let authorized = self.multi_live.authority_current();
        for (key, surface) in &self.surfaces {
            let (rate, ready) = match surface.item.filter(|_| authorized) {
                Some(item) if key.live.is_some() => {
                    let rate = self.rate_ready(item).0;
                    let ready = self.nodes.get(&item).is_some_and(|node| node.problem().is_none() && node.ready(key));
                    (rate, ready)
                }
                Some(item) => self.rate_ready(item),
                None => (0.0, false),
            };
            reports.push(WindowReport {
                space: key.space.clone(),
                display: key.live.as_ref().map(|(target, _, _)| target.display.as_str().to_owned()),
                scale: surface.scale,
                number: surface.window.window_number(),
                level,
                frame: [
                    surface.frame.origin.x,
                    surface.frame.origin.y,
                    surface.frame.size.width,
                    surface.frame.size.height,
                ],
                is_on_active_space: surface.window.is_on_active_space(),
                active: surface.active && authorized,
                can_join_all: surface.spec.can_join_all,
                item: surface.item.map(|item| item.to_string()),
                rate,
                ready,
            });
        }
        reports.sort_by(|a, b| a.display.cmp(&b.display).then(a.space.cmp(&b.space)));
        return reports;
    }

    pub fn node_summary(&self) -> Vec<NodeReport> {
        let mut reports = Vec::new();
        for (item, node) in &self.nodes {
            reports.push(NodeReport {
                item: item.to_string(),
                kind: node.kind(),
                layers: node.layers().len(),
                keys: node.layers().keys().map(|key| key.space.clone()).collect(),
            });
        }
        reports.sort_by(|a, b| a.item.cmp(&b.item));
        return reports;
    }
}

#[cfg(test)]
#[path = "report_privacy_tests.rs"]
mod privacy_tests;
