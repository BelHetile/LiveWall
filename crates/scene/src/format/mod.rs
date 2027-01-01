mod dxt;
mod error;
mod mdl;
mod reader;
mod tex;

pub use mdl::{
    MdlAnimation, MdlAnimationMode, MdlAttachment, MdlBoneKeyframe, MdlFile, MdlSubmesh,
};
pub use tex::{TEX_FLAG_CLAMP_UVS, TEX_FLAG_NO_INTERPOLATION, TexFile, TexFormat, TexSpriteFrame};

#[cfg(test)]
pub use mdl::{MdlVertex, SyntheticMdlAnimation, build_synthetic_puppet_mdl};
#[cfg(test)]
pub use tex::build_synthetic_tex_v3;
