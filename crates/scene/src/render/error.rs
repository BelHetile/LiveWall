#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("no usable graphics card: {0}")]
    Adapter(String),
    #[error("cannot start the graphics card: {0}")]
    Device(String),
    #[error("cannot draw on this screen: {0}")]
    SurfaceCreation(String),
    #[error("lost access to the screen")]
    SurfaceLost,
    #[error("cannot read the scene: {0}")]
    SceneAsset(String),
    #[error("cannot load a texture: {0}")]
    TextureUpload(String),
    #[error("cannot build a shader: {0}")]
    ShaderCompile(String),
    #[error("cannot read the picture: {0}")]
    Io(String),
}

pub type Result<T> = std::result::Result<T, RenderError>;
