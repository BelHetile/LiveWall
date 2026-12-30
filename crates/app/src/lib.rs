mod app;
mod cf;
mod control;
mod download;
mod engine;
mod geometry;
mod hotkey;
mod http;
mod i18n;
mod import;
mod ipc;
mod jobs;
mod media;
mod menu;
mod model;
mod paths;
mod platform;
mod playlist;
mod process;
mod random;
mod rules;
#[cfg(feature = "staging-support")]
pub mod staging;
mod steam;
mod storage;
mod store;
mod tint;
mod tools;
pub mod ui;
mod update_identity;
pub mod updater;

#[cfg(feature = "staging-support")]
pub use app::complete_staging_install;
pub use app::{App, Event, install, post, review_production_install, with};
pub use control::{ControlLock, LegacyRecoveryRequired, Startup};
pub use i18n::{Arg, Strings, select_language};
pub use ipc::{BindOutcome, cleanup, prepare, serve};
pub use model::Language;
pub use paths::Paths;
#[cfg(feature = "test-support")]
pub use platform::hotkeys::synthesize_press;
pub use platform::sound;
pub use proto;
pub use store::{Warning, load, save};

/// Process-wide read-only guard for low-level effect boundaries. A normal
/// build never contains a staging activation path.
#[must_use]
pub fn staging_active() -> bool {
    #[cfg(feature = "staging-support")]
    {
        staging::active_profile().is_some()
    }
    #[cfg(not(feature = "staging-support"))]
    {
        false
    }
}
