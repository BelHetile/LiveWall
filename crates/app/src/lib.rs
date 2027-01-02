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
mod opening;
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
mod update_plan;
pub mod updater;

pub use app::{App, Event, install, post, settle_update, with};
pub use control::{ControlLock, Startup};
#[cfg(feature = "test-support")]
pub use engine::layer::check_detached_view;
#[cfg(feature = "test-support")]
pub use engine::page::{check_first_picture, check_forgetting};
pub use i18n::{Arg, Strings, select_language};
pub use ipc::{BindOutcome, cleanup, prepare, serve};
pub use model::Language;
pub use opening::{Notice, Refusal, Words};
pub use paths::{Paths, ordinary_start};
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
