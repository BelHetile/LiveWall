#[derive(Debug, thiserror::Error)]
pub enum PkgError {
    #[error("the file ends early at byte {offset}, in {context}")]
    UnexpectedEof {
        context: &'static str,
        offset: usize,
    },
    #[error("broken text in {context}")]
    InvalidUtf8 { context: &'static str },
    #[error("wrong size: {context}")]
    OutOfBounds { context: String },
    #[error("unknown texture {expected}: {found}")]
    UnsupportedTexMagic {
        expected: &'static str,
        found: String,
    },
    #[error("unknown texture format {format_id}")]
    UnsupportedTexFormat { format_id: u32 },
    #[error("the texture is a video")]
    EmbeddedVideoTexture,
    #[error("cannot unpack a texture: {0}")]
    Lz4Decompress(String),
    #[error("cannot decode a picture: {0}")]
    ImageCodec(String),
    #[error("the texture has no picture: {0}")]
    MissingImageData(&'static str),
    #[error("unknown model {expected}: {found}")]
    UnsupportedMdlMagic {
        expected: &'static str,
        found: String,
    },
    #[error("unknown model layout {flags:#010x} ({unknown_bits:#010x})")]
    UnsupportedMdlVertexFlags { flags: u32, unknown_bits: u32 },
}

pub type Result<T> = std::result::Result<T, PkgError>;
