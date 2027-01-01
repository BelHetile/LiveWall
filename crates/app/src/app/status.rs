use jiff::Timestamp;
use proto::{ApplyTarget, FillMode};
use serde::Serialize;

use crate::i18n;
use crate::model::ItemKind;
use crate::playlist::{Change, Clock, Run};
use crate::rules;

use super::App;
use super::playlists::local_now;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Still,
    Playing,
    Paused,
    Unloaded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    On,
    AllMuted,
    ItemMuted,
    Preview { here: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallpaperStatus {
    pub state: PlayState,
    pub reason: Option<PauseReason>,
    pub sound: Option<Sound>,
    pub scene: Option<crate::engine::scene::SceneUiState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseReason {
    key: &'static str,
    brief: &'static str,
    arg: Option<String>,
}

impl PauseReason {
    fn new(key: &'static str, brief: &'static str, arg: Option<String>) -> Self {
        return Self { key, brief, arg };
    }

    fn from_cause(cause: &rules::Cause) -> Self {
        let (key, brief) = match cause {
            rules::Cause::DisplayAsleep => {
                (i18n::key("Display asleep"), i18n::key("display asleep"))
            }
            rules::Cause::ScreenLocked => (i18n::key("Screen locked"), i18n::key("screen locked")),
            rules::Cause::Screensaver => (
                i18n::key("Screen saver is running"),
                i18n::key("screen saver"),
            ),
            rules::Cause::Occluded => (i18n::key("Desktop is hidden"), i18n::key("desktop hidden")),
            rules::Cause::Thermal => (i18n::key("Mac is running hot"), i18n::key("Mac is hot")),
            rules::Cause::LowPower => (
                i18n::key("Low Power Mode is on"),
                i18n::key("Low Power Mode"),
            ),
            rules::Cause::Fullscreen => (
                i18n::key("An app is in fullscreen"),
                i18n::key("full screen"),
            ),
            rules::Cause::Coverage => (
                i18n::key("Desktop covered by windows"),
                i18n::key("covered"),
            ),
            rules::Cause::Focus => (
                i18n::key("Another app is focused"),
                i18n::key("app focused"),
            ),
            rules::Cause::App(bundle) => {
                return Self::new(i18n::key("App rule: %@"), "", Some(app_name(bundle)));
            }
        };
        return Self::new(key, brief, None);
    }

    pub fn brief(&self) -> String {
        return self.arg.clone().unwrap_or_else(|| i18n::tr(self.brief));
    }

    fn args(&self) -> Vec<i18n::Arg> {
        return self.arg.iter().cloned().map(i18n::Arg::Text).collect();
    }

    pub fn english(&self) -> String {
        return i18n::english(self.key, &self.args());
    }

    pub fn localized(&self) -> String {
        return i18n::trf(self.key, &self.args());
    }

    pub fn text(&self) -> String {
        return i18n::trf("Paused: %@", &[i18n::Arg::Text(self.localized())]);
    }
}

fn app_name(bundle: &str) -> String {
    return objc2_app_kit::NSWorkspace::sharedWorkspace()
        .runningApplications()
        .to_vec()
        .into_iter()
        .find(|application| {
            application
                .bundleIdentifier()
                .is_some_and(|id| id.to_string() == bundle)
        })
        .and_then(|application| application.localizedName())
        .map_or_else(|| bundle.to_string(), |name| name.to_string());
}

impl App {
    pub(super) fn state(&self) -> StateReport {
        return StateReport {
            paused: self.paused,
            muted: self.settings.muted,
        };
    }

    fn paused_by(&self) -> Vec<String> {
        let mut by = Vec::new();
        if self.paused {
            by.push("user".to_string());
        }
        if let Some(cause) = &self.verdict.cause {
            by.push(format!("rule:{}", cause.label()));
        }
        return by;
    }

    pub(super) fn pause_reason(&self) -> Option<PauseReason> {
        let animated = self
            .showing_item()
            .and_then(|id| self.library.item(id))
            .is_some_and(|item| item.kind.is_animated());
        if !animated {
            return None;
        }
        if self.paused {
            return Some(PauseReason::new(
                i18n::key("Paused by you"),
                i18n::key("by you"),
                None,
            ));
        }
        if self.verdict.action == rules::Action::KeepRunning {
            return None;
        }
        return self.verdict.cause.as_ref().map(PauseReason::from_cause);
    }

    pub fn wallpaper_status(&self) -> Option<WallpaperStatus> {
        let id = self.showing_item()?;
        let item = self.library.item(id)?;
        let preview = self.previewing.map(|previewing| Sound::Preview {
            here: previewing == id,
        });
        if !item.kind.is_animated() {
            return Some(WallpaperStatus {
                state: PlayState::Still,
                reason: None,
                sound: preview,
                scene: None,
            });
        }
        let scene = if item.kind == ItemKind::Scene {
            self.engine.scene_state(id).cloned()
        } else {
            None
        };
        let reason = self.pause_reason();
        let state = if self.engine.unloaded(id) {
            PlayState::Unloaded
        } else if reason.is_some() {
            PlayState::Paused
        } else {
            PlayState::Playing
        };
        let sound = if self.settings.muted {
            Sound::AllMuted
        } else if item.muted || item.volume <= 0.0 {
            Sound::ItemMuted
        } else {
            Sound::On
        };
        let audible = match item.kind {
            ItemKind::Scene | ItemKind::Web => true,
            ItemKind::Video => item.audio_codec.is_some(),
            ItemKind::Image | ItemKind::Gif => false,
        };
        let sound = preview.or(audible.then_some(sound));
        return Some(WallpaperStatus {
            state,
            reason,
            sound,
            scene,
        });
    }

    pub(super) fn publish_status(&mut self) {
        let status = self.wallpaper_status();
        if status != self.shown_status {
            self.shown_status = status;
            self.sync_menu();
            crate::ui::changed();
        }
    }

    pub(super) fn rules_report(&self) -> RulesReport<'_> {
        return RulesReport {
            snapshot: &self.snapshot,
            action: &self.verdict,
            geometry_polling: self.geometry_timer.is_some(),
            app_nap_token: self.nap.active(),
        };
    }

    pub(super) fn current_report(&self) -> CurrentReport {
        let item = self.current_item().and_then(|id| self.library.item(id));
        let (rate, ready) = item.map_or((0.0, false), |entry| self.engine.rate_ready(entry.id));
        return CurrentReport {
            item: item.map(|entry| entry.id.to_string()),
            title: item.map(|entry| entry.title.clone()),
            kind: item.map(|entry| entry.kind),
            mode: item.map(|entry| entry.mode),
            paused: self.paused,
            muted: self.settings.muted,
            rate,
            ready,
            surfaces: self.engine.windows().len(),
        };
    }

    pub(super) fn status_report(&self) -> StatusReport {
        return StatusReport {
            version: env!("CARGO_PKG_VERSION"),
            paused: self.paused,
            muted: self.settings.muted,
            current: self.current_item().map(|id| id.to_string()),
            surfaces: self.engine.windows().len(),
            playing: self.engine.playing_count(),
            max_pixels: self.max_display_px(),
            app_nap_token: self.nap.active(),
            paused_by: self.paused_by(),
            pause_reason: self.pause_reason().map(|reason| reason.english()),
            locked: !self.unlocked,
            playlists: self.playlist_reports(),
        };
    }

    fn playlist_reports(&self) -> Vec<PlaylistReport> {
        let (zoned, _) = local_now();
        let placement = &self.library.placement;
        let runs = placement
            .run
            .iter()
            .map(|run| (ApplyTarget::Default, run))
            .chain(placement.runs.iter().map(|(space, run)| {
                return (
                    ApplyTarget::Space {
                        space: space.clone(),
                    },
                    run,
                );
            }));
        return runs
            .filter_map(|(target, run): (ApplyTarget, &Run)| {
                let playlist = self.library.playlist(run.playlist)?;
                let next_change = match (playlist.change, run.clock) {
                    (Change::Timer, Clock::Due { at }) => Some(at),
                    (Change::TimeOfDay | Change::DayOfWeek, _) => playlist.next_change(&zoned),
                    _ => None,
                };
                return Some(PlaylistReport {
                    target,
                    playlist: playlist.id.to_string(),
                    name: playlist.name.clone(),
                    entry: run.entry.to_string(),
                    next_change,
                });
            })
            .collect();
    }
}

#[derive(Serialize)]
pub(super) struct PlaylistReport {
    target: ApplyTarget,
    playlist: String,
    name: String,
    entry: String,
    next_change: Option<Timestamp>,
}

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub(super) struct StatusReport {
    version: &'static str,
    paused: bool,
    muted: bool,
    current: Option<String>,
    surfaces: usize,
    playing: usize,
    max_pixels: u32,
    app_nap_token: bool,
    paused_by: Vec<String>,
    pause_reason: Option<String>,
    locked: bool,
    playlists: Vec<PlaylistReport>,
}

#[derive(Serialize)]
pub(super) struct RulesReport<'a> {
    snapshot: &'a rules::Snapshot,
    action: &'a rules::Verdict,
    geometry_polling: bool,
    app_nap_token: bool,
}

#[derive(Serialize)]
pub(super) struct StateReport {
    paused: bool,
    muted: bool,
}

#[derive(Serialize)]
pub(super) struct CurrentReport {
    item: Option<String>,
    title: Option<String>,
    kind: Option<ItemKind>,
    mode: Option<FillMode>,
    paused: bool,
    muted: bool,
    rate: f64,
    ready: bool,
    surfaces: usize,
}
