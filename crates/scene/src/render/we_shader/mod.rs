mod compat;
mod glsl;
mod preprocess;
#[cfg(test)]
mod tests;
mod varyings;
mod wgsl;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use naga::back::wgsl as naga_wgsl;
use naga::front::glsl::{self as naga_glsl, Frontend};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use serde::{Deserialize, Serialize};

use self::glsl::rewrite_to_glsl_450;
use self::preprocess::{expand_includes, extract_combo_defaults, preprocess_conditionals};
use self::wgsl::patch_wgsl_uniform_scalar_arrays;

pub use self::preprocess::extract_sampler_annotations;

const SHADER_CACHE_VERSION: &str = "v3";
static SHADER_CACHE: OnceLock<PathBuf> = OnceLock::new();

thread_local! {
    static TRANSLATED_CACHE: RefCell<HashMap<String, TranslatedShader>> = RefCell::new(HashMap::new());
}

pub fn use_shader_cache(dir: PathBuf) {
    let _ = SHADER_CACHE.set(dir);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeShaderStage {
    Vertex,
    Fragment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReflectedUniform {
    pub name: String,
    pub glsl_type: String,
    pub array_suffix: Option<String>,
    pub offset: u32,
    pub size: u32,
    pub material_key: Option<String>,
    pub default_value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectedSampler {
    pub name: String,
    pub group: u32,
    pub texture_binding: u32,
    pub sampler_binding: u32,
    pub is_cube: bool,
    pub default_texture: Option<String>,
    pub combo_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplerAnnotation {
    pub slot: usize,
    pub combo_name: Option<String>,
    pub default_texture: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranslatedShader {
    pub wgsl: String,
    pub bind_group: u32,
    pub uniforms: Vec<ReflectedUniform>,
    pub uniform_buffer_size: u32,
    pub samplers: Vec<ReflectedSampler>,
    pub discovered_combos: BTreeMap<String, i64>,
    pub varying_locations: BTreeMap<String, u32>,
    pub varying_types: BTreeMap<String, String>,
    pub attribute_locations: BTreeMap<String, u32>,
}

impl TranslatedShader {
    pub fn provides_varyings_of(&self, fragment: &Self) -> bool {
        return fragment
            .varying_locations
            .keys()
            .all(|name| self.varying_locations.contains_key(name));
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ShaderTranslateError {
    #[error("missing include {0}")]
    MissingInclude(String),
    #[error("cannot parse: {0}")]
    Parse(String),
    #[error("invalid: {0}")]
    Validate(String),
    #[error("cannot write WGSL: {0}")]
    WgslEmit(String),
}

pub fn translate_we_shader<F>(
    source: &str,
    stage: WeShaderStage,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    include_resolver: F,
) -> Result<TranslatedShader, ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    return translate_we_shader_with_vs_types(
        source,
        stage,
        combos,
        varying_locations,
        None,
        include_resolver,
    );
}

fn translate_we_shader_with_vs_types<F>(
    source: &str,
    stage: WeShaderStage,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
    include_resolver: F,
) -> Result<TranslatedShader, ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut visited = HashSet::new();
    let expanded = expand_includes(source, &include_resolver, &mut visited, 0)?;

    let cache_path = shader_cache_file_path(
        stage,
        &expanded,
        combos,
        varying_locations,
        vs_varying_types,
    );
    let in_memory_key = cache_path
        .as_ref()
        .map(|p| return p.to_string_lossy().into_owned());
    if let Some(key) = &in_memory_key
        && let Some(cached) = TRANSLATED_CACHE.with(|cache| cache.borrow().get(key).cloned())
    {
        return Ok(cached);
    }
    if let Some(ref path) = cache_path
        && let Ok(bytes) = std::fs::read(path)
        && let Ok(cached) = serde_json::from_slice::<TranslatedShader>(&bytes)
    {
        if let Some(key) = &in_memory_key {
            TRANSLATED_CACHE.with(|cache| {
                cache.borrow_mut().insert(key.clone(), cached.clone());
            });
        }
        return Ok(cached);
    }

    let discovered_combos = extract_combo_defaults(&expanded);
    let mut defines: HashMap<String, i64> = HashMap::new();
    defines.insert("GLSL".to_string(), 1);
    defines.insert("HLSL".to_string(), 0);
    defines.insert("HIGHPRECISION".to_string(), 1);
    for (k, v) in &discovered_combos {
        defines.insert(k.clone(), *v);
    }
    for (k, v) in combos {
        defines.insert(k.clone(), *v);
    }

    let active_src = preprocess_conditionals(&expanded, &mut defines);

    let bind_group = match stage {
        WeShaderStage::Vertex => 0,
        WeShaderStage::Fragment => 1,
    };
    let rewritten = rewrite_to_glsl_450(
        &active_src,
        stage,
        bind_group,
        varying_locations,
        vs_varying_types,
        &discovered_combos,
        combos,
    );
    let glsl_450 = rewritten.glsl;
    let mut uniforms = rewritten.uniforms;
    let samplers = rewritten.samplers;
    let final_varyings = rewritten.varying_locations;
    let final_varying_types = rewritten.varying_types;
    let attribute_locations = rewritten.attribute_locations;

    let naga_stage = match stage {
        WeShaderStage::Vertex => naga::ShaderStage::Vertex,
        WeShaderStage::Fragment => naga::ShaderStage::Fragment,
    };
    let (_glsl_450, module, info) = match parse_and_validate(naga_stage, &glsl_450) {
        Ok((module, info)) => (glsl_450, module, info),
        Err(err) => {
            let retry = crate::render::hlsl_implicit::legalize(&glsl_450).and_then(|fixed| {
                return parse_and_validate(naga_stage, &fixed)
                    .map(|(module, info)| (fixed, module, info))
                    .map_err(|e| e.to_string());
            });
            match retry {
                Ok(fixed) => fixed,
                Err(why) => {
                    tracing::debug!("HLSL implicit-conversion retry failed: {why}");
                    return Err(err);
                }
            }
        }
    };

    let uniform_buffer_size = reflect_ubo_layout(&module, &mut uniforms);

    let raw_wgsl = naga_wgsl::write_string(&module, &info, naga_wgsl::WriterFlags::empty())
        .map_err(|e| ShaderTranslateError::WgslEmit(e.to_string()))?;
    let wgsl = patch_wgsl_uniform_scalar_arrays(&raw_wgsl, &uniforms);

    let translated = TranslatedShader {
        wgsl,
        bind_group,
        uniforms,
        uniform_buffer_size,
        samplers,
        discovered_combos,
        varying_locations: final_varyings,
        varying_types: final_varying_types,
        attribute_locations,
    };
    if let Some(ref path) = cache_path
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
        && let Ok(json) = serde_json::to_vec(&translated)
    {
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        if std::fs::write(&tmp, &json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
    if let Some(key) = &in_memory_key {
        TRANSLATED_CACHE.with(|cache| {
            cache.borrow_mut().insert(key.clone(), translated.clone());
        });
    }
    return Ok(translated);
}

fn parse_and_validate(
    stage: naga::ShaderStage,
    glsl_450: &str,
) -> Result<(naga::Module, naga::valid::ModuleInfo), ShaderTranslateError> {
    let module = Frontend::default()
        .parse(&naga_glsl::Options::from(stage), glsl_450)
        .map_err(|errors| {
            let messages: Vec<String> = errors
                .errors
                .iter()
                .take(3)
                .map(|error| format!("{:?}: {}", error.meta, error.kind))
                .collect();
            return ShaderTranslateError::Parse(messages.join("; "));
        })?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|error| ShaderTranslateError::Validate(error.emit_to_string(glsl_450)))?;
    return Ok((module, info));
}

fn shader_cache_file_path(
    stage: WeShaderStage,
    expanded: &str,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
) -> Option<PathBuf> {
    let dir = SHADER_CACHE.get()?;
    let (h1, h2) =
        compute_shader_cache_hash(stage, expanded, combos, varying_locations, vs_varying_types);
    let prefix = match stage {
        WeShaderStage::Vertex => "vs",
        WeShaderStage::Fragment => "fs",
    };
    return Some(dir.join(format!(
        "{SHADER_CACHE_VERSION}_{prefix}_{h1:016x}{h2:016x}.json"
    )));
}

fn compute_shader_cache_hash(
    stage: WeShaderStage,
    expanded: &str,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
) -> (u64, u64) {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b).wrapping_add(0x9e37);
        }
        h1 ^= 0xff;
        h2 ^= 0x55;
    };
    feed(SHADER_CACHE_VERSION.as_bytes());
    feed(&[match stage {
        WeShaderStage::Vertex => 1,
        WeShaderStage::Fragment => 2,
    }]);
    feed(&(expanded.len() as u64).to_le_bytes());
    feed(expanded.as_bytes());
    for (k, v) in combos {
        feed(k.as_bytes());
        feed(&v.to_le_bytes());
    }
    if let Some(vlocs) = varying_locations {
        for (k, v) in vlocs {
            feed(k.as_bytes());
            feed(&v.to_le_bytes());
        }
    }
    if let Some(vtypes) = vs_varying_types {
        for (k, v) in vtypes {
            feed(k.as_bytes());
            feed(v.as_bytes());
        }
    }
    return (h1, h2);
}

pub fn translate_we_shader_pair<F>(
    vert_source: &str,
    frag_source: &str,
    combos: &BTreeMap<String, i64>,
    include_resolver: F,
) -> Result<(TranslatedShader, TranslatedShader), ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut shared_combos = extract_combo_defaults(vert_source);
    for (k, v) in extract_combo_defaults(frag_source) {
        shared_combos.entry(k).or_insert(v);
    }
    for (k, v) in combos {
        shared_combos.insert(k.clone(), *v);
    }

    let vs = translate_we_shader(
        vert_source,
        WeShaderStage::Vertex,
        &shared_combos,
        None,
        &include_resolver,
    )?;
    let fs = translate_we_shader_with_vs_types(
        frag_source,
        WeShaderStage::Fragment,
        &shared_combos,
        Some(&vs.varying_locations),
        Some(&vs.varying_types),
        &include_resolver,
    )?;
    return Ok((vs, fs));
}

fn reflect_ubo_layout(module: &naga::Module, uniforms: &mut [ReflectedUniform]) -> u32 {
    if uniforms.is_empty() {
        return 0;
    }
    for (_, ty) in module.types.iter() {
        if ty.name.as_deref() == Some("_WeUniforms")
            && let naga::TypeInner::Struct { members, span } = &ty.inner
        {
            for member in members {
                if let Some(m_name) = member.name.as_deref()
                    && let Some(u) = uniforms.iter_mut().find(|u| {
                        return u.name == m_name
                            || m_name.strip_prefix("_we_ubo_") == Some(u.name.as_str());
                    })
                {
                    u.offset = member.offset;
                    u.size = module.types[member.ty].inner.size(module.to_ctx());
                }
            }
            return *span;
        }
    }
    return 0;
}
