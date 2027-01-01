#![allow(
    clippy::assigning_clones,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::fn_params_excessive_bools,
    clippy::format_push_string,
    clippy::items_after_statements,
    clippy::many_single_char_names,
    clippy::needless_pass_by_value,
    clippy::needless_range_loop,
    clippy::needless_raw_string_hashes,
    clippy::redundant_else,
    clippy::return_self_not_must_use,
    clippy::similar_names,
    clippy::struct_excessive_bools,
    clippy::too_many_arguments,
    clippy::unreadable_literal
)]

mod audio;
mod bundle;
mod doc;
mod error;
mod format;
mod json;
mod package;
mod project;
mod render;
mod script;

pub use audio::{
    AudioSpectrumSnapshot, MediaMetadataSnapshot, MediaPlaybackState, SceneSoundPlayer,
    SoundLayerSpec, SoundPlaybackMode, SpectrumAnalyzer,
};
pub use bundle::{COVER, Installed, install};
pub use error::Error;
pub use json::parse;
pub use package::Package;
pub use project::{Choice, Kind, PROJECT, Project, Property, inside};
pub use render::{
    GpuContext, RenderError, SceneAlignment, SceneAssetSource, SceneLoadReport, SceneQualityConfig,
    SceneRenderer, SceneSurface, use_shader_cache,
};
pub use wgpu;
