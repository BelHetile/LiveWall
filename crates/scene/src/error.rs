use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read the wallpaper: {0}")]
    Io(#[from] io::Error),
    #[error("project.json is damaged: {0}")]
    Json(#[from] serde_json::Error),
    #[error("scene.pkg is damaged: {0}")]
    Package(&'static str),
    #[error("the wallpaper has an unsafe path: {0}")]
    UnsafePath(String),
    #[error("a file is missing from the wallpaper: {0}")]
    Missing(String),
    #[error("the wallpaper is too big")]
    TooBig,
    #[error("application wallpapers are Windows programs and cannot run on a Mac")]
    Application,
    #[error("unknown wallpaper type: {0}")]
    UnknownType(String),
    #[error("this preset needs Workshop wallpaper {0}, which is not in the library")]
    MissingBase(u64),
    #[error("this preset does not name its wallpaper")]
    NoBase,
}
