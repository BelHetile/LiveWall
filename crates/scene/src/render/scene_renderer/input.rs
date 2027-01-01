use std::sync::Arc;

use super::SceneRenderer;
use super::camera::SceneCameraMode;
use super::node::SceneNode;
use super::textures::load_plain_image;
use crate::audio::MediaMetadataSnapshot;
use crate::render::context::GpuContext;

impl SceneRenderer {
    pub fn set_pointer_buttons(&self, left_down: bool, left_clicked: bool) {
        let mut st = self.pointer_state.get();
        st[0] = if left_down { 1.0 } else { 0.0 };
        if left_clicked {
            st[2] = 1.0;
        }
        self.pointer_state.set(st);
    }

    pub fn dispatch_media(&self, snapshot: &MediaMetadataSnapshot) {
        *self.media_snapshot.borrow_mut() = Some(snapshot.clone());
        if let Some(se_cell) = &self.script_engine {
            let mut se = se_cell.borrow_mut();
            se.dispatch_media(snapshot);
        }
    }

    pub(super) fn sync_media_textures(&mut self, gpu: &GpuContext) {
        let snap = {
            let snapshot = self.media_snapshot.borrow();
            let Some(snap) = snapshot.as_ref() else {
                return;
            };
            let key = (
                snap.thumbnail_rev,
                snap.has_thumbnail,
                snap.thumbnail_bytes.is_some(),
            );
            if self.media_thumb_applied == Some(key) {
                return;
            }
            snap.clone()
        };
        let key = (
            snap.thumbnail_rev,
            snap.has_thumbnail,
            snap.thumbnail_bytes.is_some(),
        );
        if snap.has_thumbnail && snap.thumbnail_bytes.is_none() {
            return;
        }
        self.media_thumb_applied = Some(key);
        let decoded = if snap.has_thumbnail {
            snap.thumbnail_bytes
                .as_deref()
                .and_then(|bytes| load_plain_image(gpu, bytes, "media-thumbnail", Some(512)))
                .map(Arc::new)
        } else {
            None
        };
        if let Some(previous) = std::mem::replace(&mut self.media_thumb, decoded) {
            self.media_prev_thumb = Some(previous);
        }
        let device = gpu.device();
        let fallback = Arc::clone(&self.fallback_white);
        let current = self.media_thumb.as_ref();
        let previous = self.media_prev_thumb.as_ref();
        for node in &mut self.nodes {
            match node {
                SceneNode::Image(layer) => {
                    for pass in &mut layer.passes {
                        pass.refresh_media_textures(device, current, previous, &fallback);
                    }
                }
                SceneNode::Model3D(model) => {
                    for submesh in &mut model.submeshes {
                        submesh
                            .pass
                            .refresh_media_textures(device, current, previous, &fallback);
                    }
                }
                SceneNode::Particle(_) | SceneNode::Text(_) | SceneNode::ScriptController(_) => {}
            }
        }
    }

    pub(super) fn cursor_world_pos(&self, norm_x: f32, norm_y: f32) -> [f32; 3] {
        match self.settings.camera_mode {
            SceneCameraMode::Ortho => {
                let [width, height] = self.visible_size.get();
                return [
                    self.ortho_width * 0.5 + (norm_x - 0.5) * width,
                    self.ortho_height * 0.5 + (0.5 - norm_y) * height,
                    0.0,
                ];
            }
            SceneCameraMode::Perspective { center, .. } => {
                return [
                    center[0] + (norm_x - 0.5) * self.ortho_width,
                    center[1] + (0.5 - norm_y) * self.ortho_height,
                    center[2],
                ];
            }
        }
    }

    pub fn dispatch_cursor_down(&self, norm_x: f32, norm_y: f32) {
        if let Some(se_cell) = &self.script_engine {
            let world = self.cursor_world_pos(norm_x, norm_y);
            let mut se = se_cell.borrow_mut();
            se.dispatch_cursor_down(world);
        }
    }

    pub fn dispatch_cursor_up(&self, norm_x: f32, norm_y: f32) {
        if let Some(se_cell) = &self.script_engine {
            let world = self.cursor_world_pos(norm_x, norm_y);
            let mut se = se_cell.borrow_mut();
            se.dispatch_cursor_up(world);
        }
    }

    pub fn dispatch_cursor_move(&self, norm_x: f32, norm_y: f32) {
        if let Some(se_cell) = &self.script_engine {
            let world = self.cursor_world_pos(norm_x, norm_y);
            let mut se = se_cell.borrow_mut();
            if !se.has_cursor_handlers() {
                return;
            }
            se.dispatch_cursor_move(world);
        }
    }
}
