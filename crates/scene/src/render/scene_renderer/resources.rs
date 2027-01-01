use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::Value;

use super::load::LoadStats;
use super::pass::make_depth_stencil;
use super::textures::{SpriteSheetAnim, try_load_or_cache_texture};
use crate::doc::MaterialPass;
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::particles::{ParticleLoader, ParticleScene};
use crate::render::texture::GpuTexture;
use crate::script::{SceneScriptEngine, ScriptHandle, ScriptLayerInfo, ScriptValue};

pub(super) struct SceneResources<'a> {
    pub(super) gpu: &'a GpuContext,
    pub(super) assets: &'a SceneAssetSource,
    pub(super) user_props: &'a BTreeMap<String, Value>,
    pub(super) particle_scene: ParticleScene,
    pub(super) scene_draw_format: wgpu::TextureFormat,
    pub(super) has_depth: bool,
    pub(super) max_uncompressed_tex_dim: Option<u32>,
    pub(super) fallback_white: Arc<GpuTexture>,
    pub(super) fallback_particle: Arc<GpuTexture>,
    pub(super) textures: HashMap<String, Arc<GpuTexture>>,
    pub(super) script_engine: Option<SceneScriptEngine>,
    pub(super) stats: LoadStats,
}

impl<'a> SceneResources<'a> {
    pub(super) fn scene_depth(
        &self,
        compare: wgpu::CompareFunction,
    ) -> Option<wgpu::DepthStencilState> {
        return make_depth_stencil(self.has_depth, false, compare);
    }

    pub(super) fn try_texture(&mut self, name: &str) -> Option<Arc<GpuTexture>> {
        return try_load_or_cache_texture(
            self.gpu,
            self.assets,
            name,
            &mut self.textures,
            self.max_uncompressed_tex_dim,
            &mut self.stats,
        );
    }

    pub(super) fn texture(&mut self, name: Option<&str>) -> Arc<GpuTexture> {
        return name
            .and_then(|name| self.try_texture(name))
            .unwrap_or_else(|| Arc::clone(&self.fallback_white));
    }

    pub(super) fn material_textures(
        &mut self,
        material: &mut MaterialPass,
        allow_spritesheet: bool,
    ) -> (Vec<Arc<GpuTexture>>, Option<SpriteSheetAnim>) {
        let first = material.textures.first().cloned().flatten();
        let sheet = first
            .filter(|_| allow_spritesheet)
            .and_then(|name| SpriteSheetAnim::load(self, &name));
        let mut textures = Vec::with_capacity(material.textures.len());
        for (slot, name) in material.textures.iter().enumerate() {
            match &sheet {
                Some(sheet) if slot == 0 => textures.push(Arc::clone(&sheet.page_textures[0])),
                _ => textures.push(self.texture(name.as_deref())),
            }
        }
        if sheet.is_some() {
            material
                .combos
                .insert("SPRITESHEET".to_string(), Value::from(1));
        }
        return (textures, sheet);
    }

    pub(super) fn compile_script(
        &mut self,
        label: &str,
        source: &str,
        properties: Option<&Value>,
        layer_key: u32,
        base: &ScriptValue,
    ) -> Option<(ScriptHandle, ScriptValue)> {
        let engine = self.script_engine.as_mut()?;
        let layer = ScriptLayerInfo {
            key: layer_key,
            ..ScriptLayerInfo::default()
        };
        match engine.compile_property(label, source, properties, self.user_props, base, &layer) {
            Ok(compiled) => {
                self.stats.scripts_loaded += 1;
                return Some(compiled);
            }
            Err(error) => {
                tracing::warn!("{error}");
                return None;
            }
        }
    }

    pub(super) fn particle_loader<'b>(
        &'b mut self,
        behind: Option<&'b Arc<GpuTexture>>,
        density: f32,
    ) -> ParticleLoader<'b>
    where
        'a: 'b,
    {
        return ParticleLoader {
            gpu: self.gpu,
            assets: self.assets,
            user_props: self.user_props,
            target_format: self.scene_draw_format,
            depth_stencil: self.scene_depth(wgpu::CompareFunction::LessEqual),
            fallback_white: &self.fallback_white,
            fallback_particle: &self.fallback_particle,
            textures: &mut self.textures,
            max_uncompressed_dim: self.max_uncompressed_tex_dim,
            behind,
            density,
            scene: self.particle_scene,
        };
    }
}
