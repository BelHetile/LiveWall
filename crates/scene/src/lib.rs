pub mod files;
pub mod material;
pub mod package;
pub mod project;
pub mod shader;
pub mod texture;
pub mod value;

mod reader;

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
