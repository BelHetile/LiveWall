use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelDefinition {
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub material: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub puppet: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f64")]
    pub width: Option<f64>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f64")]
    pub height: Option<f64>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_bool")]
    pub fullscreen: Option<bool>,
}

impl ModelDefinition {
    pub fn parse_str(json: &str) -> std::result::Result<Self, serde_json::Error> {
        return crate::json::parse(json.as_bytes());
    }

    pub fn size(&self) -> Option<[f32; 2]> {
        let (w, h) = (self.width?, self.height?);
        return (w > 0.0 && h > 0.0).then_some([w as f32, h as f32]);
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MaterialDefinition {
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub passes: Vec<MaterialPass>,
}

impl MaterialDefinition {
    pub fn parse_str(json: &str) -> std::result::Result<Self, serde_json::Error> {
        return crate::json::parse(json.as_bytes());
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MaterialPass {
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub blending: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub alphawriting: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub cullmode: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub depthtest: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub depthwrite: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub shader: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_opt_string")]
    pub textures: Vec<Option<String>>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub usertextures: Vec<Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::btreemap_lenient")]
    pub combos: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::btreemap_lenient")]
    pub constantshadervalues: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::btreemap_lenient")]
    pub usershadervalues: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EffectDefinition {
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub passes: Vec<EffectPassSpec>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub fbos: Vec<EffectFboSpec>,
}

impl EffectDefinition {
    pub fn parse_str(json: &str) -> std::result::Result<Self, serde_json::Error> {
        return crate::json::parse(json.as_bytes());
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EffectPassSpec {
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub material: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub target: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub bind: Vec<EffectPassBind>,
    #[serde(default, deserialize_with = "crate::doc::flex::btreemap_lenient")]
    pub combos: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::btreemap_lenient")]
    pub constantshadervalues: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_opt_string")]
    pub textures: Vec<Option<String>>,
    #[serde(default, deserialize_with = "crate::doc::flex::vec_lenient")]
    pub usertextures: Vec<Value>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub command: Option<String>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_string")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EffectPassBind {
    #[serde(default, deserialize_with = "crate::doc::flex::string_or_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::doc::flex::usize_or_default")]
    pub index: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EffectFboSpec {
    #[serde(default, deserialize_with = "crate::doc::flex::string_or_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_f32")]
    pub scale: Option<f32>,
    #[serde(default, deserialize_with = "crate::doc::flex::opt_u32")]
    pub fit: Option<u32>,
    #[serde(default)]
    pub unique: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_pass_effect_json_with_fbos_and_binds() {
        let json = r#"{
            "version": 1,
            "name": "shine",
            "passes": [
                {
                    "material": "materials/effects/shine_downsample2.json",
                    "target": "_rt_HalfCompoBuffer1",
                    "bind": [{ "name": "previous", "index": 0 }]
                },
                {
                    "material": "materials/effects/shine_combine.json",
                    "bind": [
                        { "name": "_rt_HalfCompoBuffer1", "index": 0 },
                        { "name": "previous", "index": 1 }
                    ]
                }
            ],
            "fbos": [
                { "name": "_rt_HalfCompoBuffer1", "scale": 2, "format": "rgba_backbuffer" }
            ]
        }"#;
        let eff = EffectDefinition::parse_str(json).expect("parse effect.json");
        assert_eq!(eff.passes.len(), 2);
        assert_eq!(
            eff.passes[0].target.as_deref(),
            Some("_rt_HalfCompoBuffer1")
        );
        assert_eq!(eff.passes[1].bind.len(), 2);
        assert_eq!(eff.passes[1].bind[1].name, "previous");
        assert_eq!(eff.passes[1].bind[1].index, 1);
        assert_eq!(eff.fbos.len(), 1);
        assert_eq!(eff.fbos[0].scale, Some(2.0));
    }

    #[test]
    fn parses_material_json_with_jsonc_line_comments() {
        let jsonc = r#"{
            "passes": [
                {
                    "blending": "translucent", // trailing comment
                    "shader": "glass",
                    // full line comment
                    "textures": ["http://example.invalid/keep_url_slashes"]
                }
            ]
        }"#;
        let mat = MaterialDefinition::parse_str(jsonc).expect("parse JSONC material");
        assert_eq!(mat.passes.len(), 1);
        assert_eq!(mat.passes[0].shader.as_deref(), Some("glass"));
        assert_eq!(
            mat.passes[0].textures[0].as_deref(),
            Some("http://example.invalid/keep_url_slashes")
        );
    }
}
