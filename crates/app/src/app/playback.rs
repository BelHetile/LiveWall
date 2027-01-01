use std::path::PathBuf;

use objc2_core_foundation::CGRect;

use crate::engine::Playback;
use crate::engine::scene::{SceneFailure, SceneUiState};
use crate::model::{ItemId, ItemKind};
use crate::platform::{cancel_timer, detect, schedule_timer, system};
use crate::rules;

use super::{App, Event};

const GEOMETRY_POLL_SECONDS: f64 = 2.0;

impl App {
    pub(super) fn playback(&self) -> Playback {
        return Playback {
            paused: self.paused,
            muted: self.settings.muted,
            stop_after: self.settings.stop_after_seconds,
            verdict: self.verdict.clone(),
            reveal: self.reveals_desktop(),
            silenced: self.previewing,
            fps: self.settings.scenes.fps_limit,
            scene_assets: Some(self.scene_assets()),
        };
    }

    pub fn set_previewing(&mut self, item: Option<ItemId>) {
        if self.previewing == item {
            return;
        }
        self.previewing = item;
        let playback = self.playback();
        self.engine.refresh_playback(&self.library, &playback);
        self.media_force = true;
        self.sync_audio_demand();
        self.publish_status();
    }

    fn detect(&self) -> rules::Snapshot {
        let rect = |value: CGRect| {
            return rules::Rect::new(
                value.origin.x,
                value.origin.y,
                value.size.width,
                value.size.height,
            );
        };
        let frame = rect(self.engine.display().frame);
        let usable = rect(self.engine.usable_frame());
        let signals = detect::Signals {
            display_asleep: self.display_asleep,
            screen_locked: self.screen_locked,
            screensaver: self.screensaver,
            occluded: self.engine.occluded(),
            thermal_hot: self.thermal_hot,
            low_power: self.low_power,
        };
        return detect::snapshot(frame, usable, signals);
    }

    pub(super) fn refresh_rules(&mut self) {
        self.snapshot = self.detect();
        let config = rules::Config::from_settings(&self.settings);
        self.verdict = rules::evaluate(&self.snapshot, &config);
        let playback = self.playback();
        self.engine.refresh_playback(&self.library, &playback);
        self.media_force = true;
        self.sync_audio_demand();
        self.refresh_power();
        self.publish_status();
        self.sync_playlists();
    }

    pub(super) fn refresh_power(&mut self) {
        if self.engine.any_playing() {
            self.nap.begin();
        } else {
            self.nap.end();
        }
        self.update_geometry_timer();
    }

    fn update_geometry_timer(&mut self) {
        let needed =
            rules::geometry_poll_needed(self.engine.any_playing(), &self.verdict, &self.settings);
        match (needed, self.geometry_timer.is_some()) {
            (true, false) => self.start_geometry_timer(),
            (false, true) => cancel_timer(self.geometry_timer.take()),
            _ => {}
        }
    }

    fn start_geometry_timer(&mut self) {
        self.geometry_timer = Some(schedule_timer(GEOMETRY_POLL_SECONDS, true, || {
            Event::GeometryTick
        }));
    }

    pub(super) fn sync(&mut self, force_desktop: bool) {
        let playback = self.playback();
        self.engine.sync(&self.library, &playback);
        self.engine.refresh_desktop(&self.library, force_desktop);
        self.media_force = true;
        self.sync_audio_demand();
        crate::ui::changed();
    }

    pub(super) fn reapply(&mut self) {
        self.reapply_with(None);
    }

    pub(super) fn reapply_with(&mut self, request: Option<&proto::Transition>) {
        let playback = self.playback();
        let transition = crate::engine::transition::resolve(&self.settings.transition, request);
        self.engine
            .reapply(&self.library, &playback, Some(&transition));
        self.engine.refresh_desktop(&self.library, false);
        self.media_force = true;
        self.sync_audio_demand();
        self.refresh_power();
        self.publish_status();
    }

    pub(super) fn on_display_changed(&mut self) {
        let displays = system::online_display_count();
        let connected = displays > self.displays && displays > 1;
        self.displays = displays;
        if self.settings.privacy.lock_on_display && connected {
            self.lock();
        }
        self.sync(false);
        self.refresh_rules();
    }

    pub(super) fn on_display_asleep(&mut self, asleep: bool) {
        self.display_asleep = asleep;
        if asleep {
            self.lock_for_screen_lock();
        }
        self.refresh_rules();
        if !asleep {
            self.engine.on_wake();
        }
    }

    pub(crate) fn scene_assets(&self) -> PathBuf {
        if let Some(folder) = self.settings.scenes.assets_folder.as_deref() {
            let folder = folder.trim();
            if !folder.is_empty() {
                return PathBuf::from(folder);
            }
        }
        return self.paths.workshop_dir().join("assets");
    }

    pub(in crate::app) fn retry_scenes_without_assets(&mut self) {
        let ids: Vec<ItemId> = self
            .library
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Scene)
            .filter(|item| {
                matches!(
                    self.engine.scene_state(item.id),
                    Some(SceneUiState::Failed {
                        reason: SceneFailure::MissingShared { .. }
                    })
                )
            })
            .map(|item| item.id)
            .collect();
        for id in ids {
            self.engine.forget(id);
        }
        if self.scene_assets().is_dir() {
            self.reapply();
        }
    }

    pub(super) fn on_screensaver(&mut self, active: bool) {
        self.screensaver = active;
        if active {
            self.lock_for_screen_lock();
        }
        self.refresh_rules();
    }

    pub(super) fn on_screen_locked(&mut self) {
        self.screen_locked = true;
        self.lock_for_screen_lock();
        self.engine.on_lock();
        self.refresh_rules();
    }

    pub(super) fn on_screen_unlocked(&mut self) {
        self.screen_locked = false;
        self.engine.on_unlock(&self.library);
        self.refresh_rules();
        self.engine.on_wake();
    }
}
