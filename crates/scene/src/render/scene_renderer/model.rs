use std::collections::BTreeMap;
use std::sync::Arc;

use super::layer::{LayerState, LayerValues};
use super::load::SceneLoader;
use super::mesh::MeshBuffers;
use super::node::SceneNode;
use super::pass::{
    CompiledPass, ConstantInputs, PassGeometry, PassSpec, PassTarget, animated_constants,
    blend_state_from_we, build_compiled_pass, insert_surface_map_combos, make_depth_stencil,
    material_write_mask, scripted_constants,
};
use super::resources::SceneResources;
use super::values::json_to_combo_i64;
use crate::doc::{MaterialDefinition, MaterialPass, SceneObject};
use crate::format::{MdlFile, MdlSubmesh};
use crate::render::error::{RenderError, Result};
use crate::render::puppet::PuppetRig;
use crate::render::texture::GpuTexture;
use crate::render::we_shader::{TranslatedShader, translate_we_shader_pair};

const SHADOW_MAP_SLOT: usize = 7;
const SSAO_SLOT: usize = 8;

const FALLBACK_MODEL3D_VERT_WE: &str = r"
uniform mat4 g_ModelViewProjectionMatrix;
uniform mat4 g_ModelMatrix;
uniform mat3 g_NormalModelMatrix;
#if SKINNING
uniform mat4x3 g_Bones[BONECOUNT];
#endif
attribute vec3 a_Position;
attribute vec3 a_Normal;
attribute vec2 a_TexCoord;
#if SKINNING
attribute uvec4 a_BlendIndices;
attribute vec4 a_BlendWeights;
#endif
varying vec2 v_TexCoord;
varying vec3 v_WorldNormal;
varying vec3 v_WorldPos;

void main() {
    vec3 localPos = a_Position;
#if SKINNING
    localPos = mul(vec4(localPos, 1.0),
        g_Bones[a_BlendIndices.x] * a_BlendWeights.x +
        g_Bones[a_BlendIndices.y] * a_BlendWeights.y +
        g_Bones[a_BlendIndices.z] * a_BlendWeights.z +
        g_Bones[a_BlendIndices.w] * a_BlendWeights.w);
#endif
    vec4 wp = mul(vec4(localPos, 1.0), g_ModelMatrix);
    v_WorldPos = wp.xyz;
    v_WorldNormal = normalize(mul(a_Normal, g_NormalModelMatrix));
    gl_Position = mul(vec4(localPos, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
";

const FALLBACK_MODEL3D_FRAG_WE: &str = r"
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
uniform vec3 g_LightAmbientColor;
varying vec2 v_TexCoord;
varying vec3 v_WorldNormal;
varying vec3 v_WorldPos;

void main() {
    vec4 tex = texSample2D(g_Texture0, v_TexCoord) * g_Color4;
    vec3 n = normalize(v_WorldNormal);
    float ndl = max(dot(n, normalize(vec3(0.4, 0.8, 0.5))), 0.0);
    vec3 lit = tex.rgb * (max(g_LightAmbientColor, vec3(0.35)) + vec3(0.65) * ndl);
    gl_FragColor = vec4(lit, tex.a);
}
";

pub(super) struct PreparedModelSubmesh {
    pub(super) mesh: MeshBuffers,
    pub(super) pass: CompiledPass,
}

pub(super) struct PreparedModel3D {
    pub(super) state: LayerState,
    pub(super) reflected: bool,
    pub(super) cast_shadow: bool,
    pub(super) puppet_rig: Option<PuppetRig>,
    pub(super) submeshes: Vec<PreparedModelSubmesh>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct ModelFeatures {
    fog_distance: bool,
    pub(super) shadow_map: bool,
    pub(super) ssao: bool,
}

pub(super) fn compile_model_pass(
    res: &mut SceneResources<'_>,
    label: &str,
    layer_key: u32,
    material: &MaterialPass,
    textures: Vec<Arc<GpuTexture>>,
    features: ModelFeatures,
    rig: Option<&PuppetRig>,
) -> Result<CompiledPass> {
    let combos = model_combos(res, material, &textures, features, rig);
    let constant_inputs = ConstantInputs::from_material(material);
    let constants = constant_inputs.resolve(res.user_props);
    let shader_label = material.shader.as_deref().unwrap_or("generic4");
    let scripted_constants = scripted_constants(
        res,
        &format!("{label}.{shader_label}"),
        layer_key,
        &constant_inputs,
        &constants,
    );
    let original = translate_model_shader(res, material, &combos);
    res.stats.count_shader(original.is_some());
    let shaders = if let Some(shaders) = original {
        shaders
    } else {
        translate_we_shader_pair(
            FALLBACK_MODEL3D_VERT_WE,
            FALLBACK_MODEL3D_FRAG_WE,
            &combos,
            |_| None,
        )
        .map_err(|e| RenderError::ShaderCompile(format!("3D fallback failed: {e}")))?
    };

    let blending = material
        .blending
        .as_deref()
        .unwrap_or("normal")
        .to_ascii_lowercase();
    let is_opaque = matches!(blending.as_str(), "normal" | "opaque" | "none");
    let blend = if is_opaque {
        wgpu::BlendState {
            color: wgpu::BlendComponent::REPLACE,
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }
    } else {
        blend_state_from_we(Some(&blending))
    };
    let depth_compare = match material.depthtest.as_deref() {
        Some("disabled") => wgpu::CompareFunction::Always,
        _ => wgpu::CompareFunction::LessEqual,
    };
    let depth_write = !matches!(blending.as_str(), "translucent" | "additive")
        && match material.depthwrite.as_deref() {
            Some("disabled") => false,
            Some("enabled") => true,
            _ => is_opaque,
        };
    let mut pass = build_compiled_pass(
        res.gpu.device(),
        &res.fallback_white,
        shaders,
        PassSpec {
            label,
            textures,
            spritesheet_pages: &[],
            scripted_constants,
            animated_constants: animated_constants(&constant_inputs, &constants),
            constants,
            format: res.scene_draw_format,
            blend,
            write_mask: material_write_mask(material),
            depth_stencil: make_depth_stencil(res.has_depth, depth_write, depth_compare),
            cullmode: Some(material.cullmode.as_deref().unwrap_or("normal")),
            geometry: PassGeometry::PuppetMesh,
            target: PassTarget::SceneOutput,
            pre_copies: Vec::new(),
        },
    )?;
    pass.constant_inputs = Some(constant_inputs);
    return Ok(pass);
}

fn model_combos(
    res: &SceneResources<'_>,
    material: &MaterialPass,
    textures: &[Arc<GpuTexture>],
    features: ModelFeatures,
    rig: Option<&PuppetRig>,
) -> BTreeMap<String, i64> {
    let mut combos: BTreeMap<String, i64> = BTreeMap::new();
    for (k, v) in &material.combos {
        combos.insert(k.to_ascii_uppercase(), json_to_combo_i64(v, res.user_props));
    }
    combos.entry("LIGHTING".to_string()).or_insert(1);
    for (name, value) in [
        ("REFLECTION", 0),
        ("SCENESSAO", i64::from(features.ssao)),
        ("SOFTBLENDING", 0),
        ("LIGHTS_SHADOW_MAPPING", 0),
        ("LIGHTS_SHADOW_MAPPING_QUALITY", 0),
        ("LIGHTS_COOKIE", 0),
        ("MORPHING", 0),
        ("BLENDMODE", 0),
    ] {
        combos.insert(name.to_string(), value);
    }
    if features.shadow_map {
        combos.insert("FRAME_SHADOW_MAP".to_string(), 1);
    }

    let is_legacy_generic = material
        .shader
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("generic"));
    let has_lightmap = combos.get("LIGHTMAP").copied().unwrap_or(0) != 0;
    if !is_legacy_generic && !has_lightmap {
        insert_surface_map_combos(&mut combos, material, textures);
    }
    for (slot, tex) in textures.iter().enumerate() {
        combos
            .entry(format!("TEX{slot}FORMAT"))
            .or_insert(i64::from(tex.we_format_id));
    }
    if features.fog_distance && combos.get("FOG").copied().unwrap_or(1) != 0 {
        combos.entry("FOG_DIST".to_string()).or_insert(1);
    }
    if let Some(rig) = rig {
        combos.insert("SKINNING".to_string(), 1);
        combos.insert("BONECOUNT".to_string(), rig.bone_count() as i64);
    }
    return combos;
}

fn translate_model_shader(
    res: &SceneResources<'_>,
    material: &MaterialPass,
    combos: &BTreeMap<String, i64>,
) -> Option<(TranslatedShader, TranslatedShader)> {
    let shader_name = material.shader.as_deref()?;
    let (vert_src, frag_src) = res.assets.read_shader_pair(shader_name)?;
    let translated = translate_we_shader_pair(&vert_src, &frag_src, combos, |include| {
        return res.assets.read_shader_include(include);
    });
    match translated {
        Ok((vs, fs)) if vs.provides_varyings_of(&fs) => return Some((vs, fs)),
        Ok(_) => tracing::warn!(
            shader = %shader_name,
            "3D WE shader pair had unmatched FS varyings; using lit 3D fallback"
        ),
        Err(error) => tracing::warn!(
            shader = %shader_name,
            %error,
            "3D WE shader translation failed; using lit 3D fallback"
        ),
    }
    return None;
}

impl SceneLoader<'_> {
    pub(super) fn load_model3d(
        &mut self,
        key: u32,
        obj: &SceneObject,
        values: LayerValues,
    ) -> std::result::Result<SceneNode, String> {
        let path = obj
            .model
            .as_deref()
            .ok_or_else(|| "missing model path".to_string())?;
        let bytes = self
            .res
            .assets
            .read_bytes(path)
            .ok_or_else(|| format!("3D model `{path}` not found"))?;
        let mdl = MdlFile::from_bytes(&bytes)
            .map_err(|error| format!("3D model `{path}` parse error: {error}"))?;
        let any_skinned = mdl
            .submeshes
            .iter()
            .any(|s| s.submesh_kind == 0 && s.is_skinned());
        let puppet_rig = if any_skinned || !mdl.attachments.is_empty() {
            PuppetRig::from_mdl(&mdl, &obj.animationlayers, self.res.user_props)
        } else {
            None
        };

        let mut submeshes = Vec::new();
        for (index, submesh) in mdl.submeshes.iter().enumerate() {
            if submesh.submesh_kind > 1 || submesh.is_empty() {
                continue;
            }
            let rig = puppet_rig.as_ref().filter(|_| submesh.is_skinned());
            let label = format!("mdl3d-{}-{index}", obj.name);
            match self.load_model_submesh(key, &label, submesh, rig) {
                Ok(prepared) => submeshes.push(prepared),
                Err(error) => tracing::warn!(
                    layer = %obj.name,
                    submesh = index,
                    material = %submesh.material_path,
                    %error,
                    "failed to compile 3D model submesh pass"
                ),
            }
        }
        if submeshes.is_empty() {
            return Err(format!("3D model `{path}` had 0 renderable submeshes"));
        }

        let state = self.layer_state(key, obj, values, "", puppet_rig.as_ref());
        self.res.stats.models_3d_loaded += 1;
        return Ok(SceneNode::Model3D(Box::new(PreparedModel3D {
            state,
            reflected: obj.reflected == Some(true),
            cast_shadow: obj.castshadow.unwrap_or(true),
            puppet_rig,
            submeshes,
        })));
    }

    fn load_model_submesh(
        &mut self,
        key: u32,
        label: &str,
        submesh: &MdlSubmesh,
        rig: Option<&PuppetRig>,
    ) -> Result<PreparedModelSubmesh> {
        let material = self
            .res
            .assets
            .read_text(&submesh.material_path)
            .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
            .and_then(|mat| mat.passes.into_iter().next())
            .unwrap_or_default()
            .with_user_textures(self.res.assets, self.res.user_props);
        let mut textures = Vec::with_capacity(material.textures.len().max(1));
        for name in &material.textures {
            let is_reflection = name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case("_rt_Reflection"));
            match &self.targets.reflection {
                Some((reflection, _)) if is_reflection => textures.push(Arc::clone(reflection)),
                _ => textures.push(self.res.texture(name.as_deref())),
            }
        }
        if textures.is_empty() {
            textures.push(Arc::clone(&self.res.fallback_white));
        }
        let mesh = MeshBuffers::upload(self.res.gpu, label, submesh, textures[0].uv_scale);
        let shadow_map = self.targets.shadow_map.as_ref().map(|s| &s.depth_tex);
        let ssao = self.targets.ssao.as_ref().map(|s| &s.ao_tex);
        for (slot, texture) in [(SHADOW_MAP_SLOT, shadow_map), (SSAO_SLOT, ssao)] {
            if let Some(texture) = texture {
                let len = textures.len().max(slot + 1);
                textures.resize(len, Arc::clone(&self.res.fallback_white));
                textures[slot] = Arc::clone(texture);
            }
        }
        let features = ModelFeatures {
            fog_distance: self.doc.general.fogdistance.unwrap_or(false),
            shadow_map: shadow_map.is_some(),
            ssao: ssao.is_some(),
        };
        let pass = compile_model_pass(
            &mut self.res,
            label,
            key,
            &material,
            textures,
            features,
            rig,
        )?;
        return Ok(PreparedModelSubmesh { mesh, pass });
    }
}
