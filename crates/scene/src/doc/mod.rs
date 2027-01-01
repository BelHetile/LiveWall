pub mod flex;
mod material;
mod scene;

pub use material::{EffectDefinition, MaterialDefinition, MaterialPass, ModelDefinition};
pub use scene::{
    CameraPathsFile, DynamicValue, SceneDocument, SceneEffect, SceneGeneral, SceneObject,
    SceneObjectKind, UserPropertyBinding, parse_vec2_str, parse_vec3_str,
};
