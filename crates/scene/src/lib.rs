pub mod bundle;
pub mod condition;
pub mod curve;
pub mod document;
pub mod files;
pub mod material;
pub mod package;
pub mod page;
pub mod particles;
pub mod project;
pub mod puppet;
pub mod render;
pub mod shader;
pub mod spectrum;
pub mod sway;
pub mod text;
pub mod texture;
pub mod value;

mod board;
mod chance;
mod reader;
mod script;

pub use wgpu;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("the file ends too early")]
    Truncated,
    #[error("{0}")]
    Format(&'static str),
    #[error("{0} is not supported")]
    Unsupported(String),
    #[error("“{0}” is missing")]
    Missing(String),
    #[error("“{0}” is damaged: {1}")]
    Json(String, serde_json::Error),
    #[error("cannot decode an image: {0}")]
    Image(#[from] image::ImageError),
    #[error("{0}")]
    Shader(String),
    #[error("{0}")]
    Script(String),
    #[error("the graphics device failed: {0}")]
    Gpu(String),
}
