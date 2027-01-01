use std::collections::{BTreeMap, HashMap, HashSet};

use super::compat::{
    rewrite_hlsl_compat, rewrite_runtime_global_consts, rewrite_scalar_ternary_conditions,
    rewrite_tex_sample_calls,
};
use super::varyings::{
    rewrite_float_array_subscripts, rewrite_mutated_frag_varyings,
    rewrite_narrowing_varying_assignments,
};
use super::wgsl::{has_bare_array_identifier, inject_scalar_array_unpack_in_main};
use super::{ReflectedSampler, ReflectedUniform, WeShaderStage};

const WE_GLSL_450_PRELUDE: &str = r"#version 450

#define GLSL 1
#define HLSL 0
#define HIGHPRECISION 1
#define CAST2(x) vec2(x)
#define CAST3(x) vec3(x)
#define CAST4(x) vec4(x)
#define CAST3X3(x) mat3(x)
#define CASTF(x) float(x)
#define CASTI(x) int(x)
#define CASTU(x) uint(x)
#define float2 vec2
#define float3 vec3
#define float4 vec4
#define half2 vec2
#define half3 vec3
#define half4 vec4
#define int2 ivec2
#define int3 ivec3
#define int4 ivec4
#define uint2 uvec2
#define uint3 uvec3
#define uint4 uvec4
#define bool2 bvec2
#define bool3 bvec3
#define bool4 bvec4
#define float2x2 mat2
#define float3x3 mat3
#define float4x4 mat4
#define frac fract
#define lerp mix
#define saturate(x) clamp((x), 0.0, 1.0)
#define atan2 atan
#define ddx dFdx
#define ddy dFdy
#define fmod mod
#define rsqrt inversesqrt
#define gl_VertexID gl_VertexIndex
#define gl_InstanceID gl_InstanceIndex

vec4 mul(vec4 v, mat4 m) { return m * v; }
vec4 mul(mat4 m, vec4 v) { return m * v; }
vec3 mul(vec3 v, mat3 m) { return m * v; }
vec3 mul(mat3 m, vec3 v) { return v * m; }
vec2 mul(vec2 v, mat2 m) { return m * v; }
vec2 mul(mat2 m, vec2 v) { return v * m; }
vec3 mul(vec4 v, mat4x3 m) { return m * v; }
vec4 mul(vec3 v, mat3x4 m) { return m * v; }
mat4 mul(mat4 a, mat4 b) { return b * a; }
mat3 mul(mat3 a, mat3 b) { return b * a; }
mat2 mul(mat2 a, mat2 b) { return b * a; }
vec2 pow(vec2 a, float b) { return pow(a, vec2(b)); }
vec3 pow(vec3 a, float b) { return pow(a, vec3(b)); }
vec4 pow(vec4 a, float b) { return pow(a, vec4(b)); }
float max(float a, int b) { return max(a, float(b)); }
float max(int a, float b) { return max(float(a), b); }
vec3 max(int a, vec3 b) { return max(vec3(float(a)), b); }
vec3 max(vec3 a, int b) { return max(a, vec3(float(b))); }
float min(float a, int b) { return min(a, float(b)); }
float min(int a, float b) { return min(float(a), b); }
vec3 min(int a, vec3 b) { return min(vec3(float(a)), b); }
vec3 min(vec3 a, int b) { return min(a, vec3(float(b))); }
vec2 mix(float a, vec2 b, float t) { return mix(vec2(a), b, t); }
vec2 mix(vec2 a, float b, float t) { return mix(a, vec2(b), t); }
vec3 mix(float a, vec3 b, float t) { return mix(vec3(a), b, t); }
vec3 mix(vec3 a, float b, float t) { return mix(a, vec3(b), t); }
vec3 mix(float a, vec3 b, vec3 t) { return mix(vec3(a), b, t); }
vec3 mix(vec3 a, float b, vec3 t) { return mix(a, vec3(b), t); }
vec4 mix(float a, vec4 b, float t) { return mix(vec4(a), b, t); }
vec4 mix(vec4 a, float b, float t) { return mix(a, vec4(b), t); }

float _we_smoothstep(float e0, float e1, float x) {
    float d = e1 - e0;
    if (abs(d) < 1e-6) {
        return (e0 <= e1) ? step(e0, x) : (1.0 - step(e1, x));
    }
    float t = clamp((x - e0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}
vec2 _we_smoothstep(vec2 e0, vec2 e1, vec2 x) {
    return vec2(_we_smoothstep(e0.x, e1.x, x.x), _we_smoothstep(e0.y, e1.y, x.y));
}
vec2 _we_smoothstep(float e0, float e1, vec2 x) {
    return vec2(_we_smoothstep(e0, e1, x.x), _we_smoothstep(e0, e1, x.y));
}
vec3 _we_smoothstep(vec3 e0, vec3 e1, vec3 x) {
    return vec3(_we_smoothstep(e0.x, e1.x, x.x), _we_smoothstep(e0.y, e1.y, x.y), _we_smoothstep(e0.z, e1.z, x.z));
}
vec3 _we_smoothstep(float e0, float e1, vec3 x) {
    return vec3(_we_smoothstep(e0, e1, x.x), _we_smoothstep(e0, e1, x.y), _we_smoothstep(e0, e1, x.z));
}
vec4 _we_smoothstep(vec4 e0, vec4 e1, vec4 x) {
    return vec4(_we_smoothstep(e0.x, e1.x, x.x), _we_smoothstep(e0.y, e1.y, x.y), _we_smoothstep(e0.z, e1.z, x.z), _we_smoothstep(e0.w, e1.w, x.w));
}
vec4 _we_smoothstep(float e0, float e1, vec4 x) {
    return vec4(_we_smoothstep(e0, e1, x.x), _we_smoothstep(e0, e1, x.y), _we_smoothstep(e0, e1, x.z), _we_smoothstep(e0, e1, x.w));
}
#define smoothstep _we_smoothstep
";

pub(super) struct RewrittenGlsl {
    pub(super) glsl: String,
    pub(super) uniforms: Vec<ReflectedUniform>,
    pub(super) samplers: Vec<ReflectedSampler>,
    pub(super) varying_locations: BTreeMap<String, u32>,
    pub(super) varying_types: BTreeMap<String, String>,
    pub(super) attribute_locations: BTreeMap<String, u32>,
}

const PACKED_VARYING_BASE: u32 = 1 << 16;
const MAX_UNPACKED_VARYING_SLOTS: u32 = 28;

struct VaryingDecl {
    line: usize,
    name: String,
    ty: String,
    suffix: String,
    count: u32,
}

fn float_width(ty: &str) -> Option<u32> {
    match ty {
        "float" => return Some(1),
        "vec2" => return Some(2),
        "vec3" => return Some(3),
        "vec4" => return Some(4),
        _ => return None,
    }
}

impl VaryingDecl {
    fn stride(&self) -> Option<u32> {
        return float_width(&self.ty).map(|w| if w == 3 { return 4 } else { return w });
    }

    fn packed_slots(&self) -> u32 {
        return (self.count * self.stride().unwrap_or(4)).div_ceil(4);
    }

    fn packed(&self, slot: u32, stage: WeShaderStage, local_ty: &str) -> (String, String) {
        let stride = self.stride().unwrap_or(4);
        let width = float_width(&self.ty).unwrap_or(4);
        let local = float_width(local_ty).unwrap_or(width);
        let dir = match stage {
            WeShaderStage::Vertex => "out",
            WeShaderStage::Fragment => "in",
        };
        let mut decls = String::new();
        let mut copies = String::new();
        for s in slot..slot + self.packed_slots() {
            decls.push_str(&format!("layout(location = {s}) {dir} vec4 _we_pack{s};\n"));
            if stage == WeShaderStage::Vertex {
                copies.push_str(&format!("    _we_pack{s} = vec4(0.0);\n"));
            }
        }
        decls.push_str(&format!("{local_ty} {}{};", self.name, self.suffix));
        for i in 0..self.count {
            let first = (i * stride % 4) as usize;
            let shared = width.min(local) as usize;
            let part = format!(
                "_we_pack{}.{}",
                slot + i * stride / 4,
                &"xyzw"[first..first + shared]
            );
            let element = if self.suffix.is_empty() {
                self.name.clone()
            } else {
                format!("{}[{i}]", self.name)
            };
            copies.push_str(&match stage {
                WeShaderStage::Vertex => format!("    {part} = {element};\n"),
                WeShaderStage::Fragment if local > width => {
                    let zeros = ", 0.0".repeat((local - width) as usize);
                    format!("    {element} = {local_ty}({part}{zeros});\n")
                }
                WeShaderStage::Fragment => format!("    {element} = {part};\n"),
            });
        }
        return (decls, copies);
    }
}

struct Rewriter<'a> {
    stage: WeShaderStage,
    bind_group: u32,
    vs_locations: Option<&'a BTreeMap<String, u32>>,
    vs_types: Option<&'a BTreeMap<String, String>>,
    combos: BTreeMap<String, i64>,
    uniforms: Vec<ReflectedUniform>,
    samplers: Vec<ReflectedSampler>,
    next_binding: u32,
    next_attribute: u32,
    next_varying: u32,
    varying_locations: BTreeMap<String, u32>,
    varying_types: BTreeMap<String, String>,
    attribute_locations: BTreeMap<String, u32>,
    sampler_decls: String,
    body: Vec<String>,
    vs_varyings: Vec<VaryingDecl>,
    varying_copies: String,
}

impl<'a> Rewriter<'a> {
    fn new(
        stage: WeShaderStage,
        bind_group: u32,
        vs_locations: Option<&'a BTreeMap<String, u32>>,
        vs_types: Option<&'a BTreeMap<String, String>>,
        discovered_combos: &BTreeMap<String, i64>,
        override_combos: &BTreeMap<String, i64>,
    ) -> Self {
        let varying_locations = vs_locations.cloned().unwrap_or_default();
        let mut next_varying: u32 = 0;
        if let Some(&max_loc) = varying_locations.values().max() {
            next_varying = max_loc + 1;
        }
        let mut combos = discovered_combos.clone();
        for (k, v) in override_combos {
            combos.insert(k.clone(), *v);
        }
        return Self {
            stage,
            bind_group,
            vs_locations,
            vs_types,
            combos,
            uniforms: Vec::new(),
            samplers: Vec::new(),
            next_binding: 1,
            next_attribute: 10,
            next_varying,
            varying_locations,
            varying_types: BTreeMap::new(),
            attribute_locations: BTreeMap::new(),
            sampler_decls: String::new(),
            body: Vec::new(),
            vs_varyings: Vec::new(),
            varying_copies: String::new(),
        };
    }

    fn array_len(&self, suffix: &str) -> Option<u32> {
        let len = suffix.trim_matches(|c| c == '[' || c == ']').trim();
        return len.parse().ok().or_else(|| {
            let combo = self.combos.get(len);
            return combo.and_then(|v| u32::try_from(*v).ok());
        });
    }

    fn read(&mut self, src: &str) {
        let mut inside_block_depth: i32 = 0;
        for raw_line in src.lines() {
            let code_only = strip_line_comment(raw_line).trim();
            let top_level = inside_block_depth == 0;
            let mut taken = false;
            if top_level && let Some(rest) = code_only.strip_prefix("uniform ") {
                taken = self.uniform(rest, raw_line);
            } else if top_level
                && self.stage == WeShaderStage::Vertex
                && let Some(rest) = code_only.strip_prefix("attribute ")
            {
                taken = self.attribute(rest);
            } else if top_level && let Some(rest) = code_only.strip_prefix("varying ") {
                taken = self.varying(rest);
            }
            if taken {
                continue;
            }
            for ch in code_only.chars() {
                if ch == '{' {
                    inside_block_depth += 1;
                } else if ch == '}' {
                    inside_block_depth = (inside_block_depth - 1).max(0);
                }
            }
            self.body.push(raw_line.to_string());
        }
    }

    fn uniform(&mut self, rest: &str, raw_line: &str) -> bool {
        let Some((ty, name, arr)) = parse_simple_decl(rest) else {
            return false;
        };
        let inline_meta = parse_inline_json_comment(raw_line);
        if matches!(
            ty.as_str(),
            "sampler2D" | "samplerCube" | "sampler2DBackBuffer" | "sampler2DComparison"
        ) {
            self.sampler(name, ty == "samplerCube", inline_meta.as_ref());
            return true;
        }
        let material_key = inline_meta
            .as_ref()
            .and_then(|v| v.get("material"))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let default_value = inline_meta.as_ref().and_then(|v| v.get("default")).cloned();
        self.uniforms.push(ReflectedUniform {
            name,
            glsl_type: ty,
            array_suffix: arr,
            offset: 0,
            size: 0,
            material_key,
            default_value,
        });
        return true;
    }

    fn sampler(&mut self, name: String, is_cube: bool, meta: Option<&serde_json::Value>) {
        let tex_ty = if is_cube { "textureCube" } else { "texture2D" };
        let tb = self.next_binding;
        let sb = self.next_binding + 1;
        self.next_binding += 2;
        let bind_group = self.bind_group;
        self.sampler_decls.push_str(&format!(
            "layout(set = {bind_group}, binding = {tb}) uniform {tex_ty} {name};\n\
             layout(set = {bind_group}, binding = {sb}) uniform sampler {name}_sampler;\n"
        ));
        let default_texture = meta
            .and_then(|v| v.get("default"))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let combo_name = meta
            .and_then(|v| v.get("combo"))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        self.samplers.push(ReflectedSampler {
            name,
            group: bind_group,
            texture_binding: tb,
            sampler_binding: sb,
            is_cube,
            default_texture,
            combo_name,
        });
    }

    fn attribute(&mut self, rest: &str) -> bool {
        let Some((ty, name, arr)) = parse_simple_decl(rest) else {
            return false;
        };
        let loc = match name.as_str() {
            "a_Position" => 0,
            "a_TexCoord" => 1,
            "a_Normal" => 2,
            "a_BlendIndices" => 3,
            "a_BlendWeights" => 4,
            "a_TexCoordVec4" => 5,
            "a_Tangent4" => 6,
            "a_Color" => 7,
            "a_TexCoordC2" => 8,
            "a_TexCoordVec4C1" => 9,
            _ => {
                let l = self.next_attribute;
                self.next_attribute += 1;
                l
            }
        };
        self.attribute_locations.insert(name.clone(), loc);
        let suffix = arr.unwrap_or_default();
        self.body
            .push(format!("layout(location = {loc}) in {ty} {name}{suffix};"));
        return true;
    }

    fn varying(&mut self, rest: &str) -> bool {
        let Some((ty, mut name, arr)) = parse_simple_decl(rest) else {
            return false;
        };
        if let Some(dot) = name.find('.') {
            name.truncate(dot);
        }
        if self.stage == WeShaderStage::Fragment
            && let Some(vs_map) = self.vs_locations
            && !vs_map.contains_key(&name)
        {
            let suffix = arr.unwrap_or_default();
            self.body.push(format!("{ty} {name}{suffix};"));
            return true;
        }
        let slots = arr
            .as_deref()
            .and_then(|suffix| self.array_len(suffix))
            .unwrap_or(1)
            .max(1);
        let loc = *self
            .varying_locations
            .entry(name.clone())
            .or_insert_with(|| {
                let l = self.next_varying;
                self.next_varying += slots;
                return l;
            });
        let dir = match self.stage {
            WeShaderStage::Vertex => "out",
            WeShaderStage::Fragment => "in",
        };
        let suffix = arr.unwrap_or_default();
        self.varying_types.insert(name.clone(), ty.clone());
        if loc >= PACKED_VARYING_BASE {
            let vs_ty = self
                .vs_types
                .and_then(|m| m.get(&name))
                .unwrap_or(&ty)
                .clone();
            let decl = VaryingDecl {
                line: 0,
                name,
                ty: vs_ty,
                suffix,
                count: slots,
            };
            let (text, copies) = decl.packed(loc - PACKED_VARYING_BASE, self.stage, &ty);
            self.body.push(text);
            self.varying_copies.push_str(&copies);
            return true;
        }
        if self.stage == WeShaderStage::Vertex {
            self.vs_varyings.push(VaryingDecl {
                line: self.body.len(),
                name: name.clone(),
                ty: ty.clone(),
                suffix: suffix.clone(),
                count: slots,
            });
        }
        if self.stage == WeShaderStage::Fragment
            && suffix.is_empty()
            && let Some(vs_ty) = self.vs_types.and_then(|m| m.get(&name))
            && vs_ty != &ty
            && let Some((open, close)) = match (vs_ty.as_str(), ty.as_str()) {
                ("vec4" | "vec3", "vec2") => Some(("(", ".xy)")),
                ("vec4", "vec3") => Some(("(", ".xyz)")),
                ("vec4" | "vec3" | "vec2", "float") => Some(("(", ".x)")),
                ("vec2", "vec4") => Some(("vec4(", ", 0.0, 0.0)")),
                ("vec3", "vec4") => Some(("vec4(", ", 0.0)")),
                ("vec2", "vec3") => Some(("vec3(", ", 0.0)")),
                _ => None,
            }
        {
            let backing = format!("_we_var_{name}");
            self.body.push(format!(
                "layout(location = {loc}) {dir} {vs_ty} {backing};\n#define {name} {open}{backing}{close}"
            ));
            return true;
        }
        self.body.push(format!(
            "layout(location = {loc}) {dir} {ty} {name}{suffix};"
        ));
        return true;
    }

    fn pack_varyings(&mut self) {
        if self.stage == WeShaderStage::Vertex
            && self.next_varying > MAX_UNPACKED_VARYING_SLOTS
            && self.vs_varyings.iter().all(|v| v.stride().is_some())
        {
            let mut slot = 0;
            for v in &self.vs_varyings {
                let (text, copies) = v.packed(slot, self.stage, &v.ty);
                self.body[v.line] = text;
                self.varying_copies.push_str(&copies);
                self.varying_locations
                    .insert(v.name.clone(), PACKED_VARYING_BASE + slot);
                slot += v.packed_slots();
            }
        }
    }

    fn preamble(&self, src: &str) -> String {
        let mut glsl = String::with_capacity(src.len() + 1024);
        glsl.push_str(WE_GLSL_450_PRELUDE);
        for (k, v) in &self.combos {
            glsl.push_str(&format!("#define {k} {v}\n"));
        }
        for slot in 0..=15u8 {
            let key = format!("TEX{slot}FORMAT");
            if !self.combos.contains_key(&key)
                && src.contains(&key)
                && !src.contains(&format!("#define {key}"))
            {
                glsl.push_str(&format!("#define {key} 0\n"));
            }
        }
        for (key, default_val) in [("INSTANCECOUNT", 13i64), ("BLENDROWCOUNT", 1i64)] {
            if !self.combos.contains_key(key)
                && src.contains(key)
                && !src.contains(&format!("#define {key}"))
            {
                glsl.push_str(&format!("#define {key} {default_val}\n"));
            }
        }
        if src.contains("rotateVec2(") && !src.contains("vec2 rotateVec2(") {
            glsl.push_str(
                "vec2 rotateVec2(vec2 v, float r) { float s = sin(r); float c = cos(r); return vec2(v.x * c - v.y * s, v.x * s + v.y * c); }\n",
            );
        }
        if self.stage == WeShaderStage::Fragment {
            glsl.push_str(
                "layout(location = 0) out vec4 _we_FragColor;\n\
                 #define gl_FragColor _we_FragColor\n\
                 void clip(float x) { if (x < 0.0) discard; }\n\
                 void clip(vec2 x) { if (any(lessThan(x, vec2(0.0)))) discard; }\n\
                 void clip(vec3 x) { if (any(lessThan(x, vec3(0.0)))) discard; }\n\
                 void clip(vec4 x) { if (any(lessThan(x, vec4(0.0)))) discard; }\n",
            );
        }
        return glsl;
    }

    fn uniform_block(&self, glsl: &mut String, unpacked: &[(String, String, usize)]) {
        let unpacked_set: HashSet<&str> = unpacked.iter().map(|(n, _, _)| n.as_str()).collect();
        if !self.uniforms.is_empty() {
            let bind_group = self.bind_group;
            glsl.push_str(&format!(
                "layout(std140, set = {bind_group}, binding = 0) uniform _WeUniforms {{\n"
            ));
            for u in &self.uniforms {
                let suffix = u.array_suffix.as_deref().unwrap_or("");
                if unpacked_set.contains(u.name.as_str()) {
                    glsl.push_str(&format!(
                        "    {} _we_ubo_{}{};\n",
                        u.glsl_type, u.name, suffix
                    ));
                } else {
                    glsl.push_str(&format!("    {} {}{};\n", u.glsl_type, u.name, suffix));
                }
            }
            glsl.push_str("};\n");
            for (name, ty, len) in unpacked {
                glsl.push_str(&format!("{ty} {name}[{len}];\n"));
            }
        }
    }

    fn unpacked_arrays(&self, body: &str) -> Vec<(String, String, usize)> {
        let mut unpacked_scalar_arrays: Vec<(String, String, usize)> = Vec::new();
        for u in &self.uniforms {
            if matches!(u.glsl_type.as_str(), "float" | "int" | "uint")
                && let Some(arr) = u.array_suffix.as_deref()
                && let Ok(len) = arr
                    .trim_matches(|c| c == '[' || c == ']')
                    .trim()
                    .parse::<usize>()
                && len > 0
                && has_bare_array_identifier(body, &u.name)
            {
                unpacked_scalar_arrays.push((u.name.clone(), u.glsl_type.clone(), len));
            }
        }
        return unpacked_scalar_arrays;
    }

    fn sampler_kinds(&self, body: &str) -> HashMap<String, (String, bool)> {
        let mut sampler_kinds: HashMap<String, (String, bool)> = self
            .samplers
            .iter()
            .map(|s| (s.name.clone(), (s.name.clone(), s.is_cube)))
            .collect();
        for line in body.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("#define ") {
                let mut parts = rest.split_whitespace();
                if let (Some(alias), Some(target)) = (parts.next(), parts.next())
                    && parts.next().is_none()
                    && !alias.contains('(')
                    && let Some((canon, is_cube)) = sampler_kinds.get(target).cloned()
                {
                    sampler_kinds.insert(alias.to_string(), (canon, is_cube));
                }
            }
        }
        return sampler_kinds;
    }

    fn rewrite_body(&self, body: &str, unpacked: &[(String, String, usize)]) -> String {
        let sampler_kinds = self.sampler_kinds(body);
        let mut known_vec4_types = self.varying_types.clone();
        for u in &self.uniforms {
            known_vec4_types
                .entry(u.name.clone())
                .or_insert_with(|| u.glsl_type.clone());
        }
        let mut rewritten_body = rewrite_hlsl_compat(
            &rewrite_reserved_identifiers(&rewrite_tex_sample_calls(
                body,
                &sampler_kinds,
                &self.varying_types,
            )),
            &self.combos,
        );
        let uniform_names: HashSet<&str> = self.uniforms.iter().map(|u| u.name.as_str()).collect();
        rewritten_body = rewrite_runtime_global_consts(&rewritten_body, &uniform_names);
        rewritten_body = rewrite_narrowing_varying_assignments(&rewritten_body, &known_vec4_types);
        rewritten_body = rewrite_scalar_ternary_conditions(&rewritten_body);
        rewritten_body = rewrite_float_array_subscripts(&rewritten_body);
        if self.stage == WeShaderStage::Fragment {
            rewritten_body = rewrite_mutated_frag_varyings(&rewritten_body, &self.varying_types);
        }
        if !unpacked.is_empty() {
            rewritten_body = inject_scalar_array_unpack_in_main(&rewritten_body, unpacked);
        }
        if self.stage == WeShaderStage::Fragment {
            let alpha_out_mode = self
                .combos
                .get("FRAME_ALPHA_OUTPUT_MODE")
                .copied()
                .unwrap_or(0);
            if alpha_out_mode == 1 || alpha_out_mode == 2 {
                rewritten_body = wrap_frag_main_alpha_output(&rewritten_body, alpha_out_mode);
            }
        }
        if !self.varying_copies.is_empty() {
            rewritten_body = rewritten_body.replacen("void main", "void _we_unpacked_main", 1);
            rewritten_body.push_str(&match self.stage {
                WeShaderStage::Vertex => {
                    format!(
                        "\nvoid main() {{\n    _we_unpacked_main();\n{}}}\n",
                        self.varying_copies
                    )
                }
                WeShaderStage::Fragment => {
                    format!(
                        "\nvoid main() {{\n{}    _we_unpacked_main();\n}}\n",
                        self.varying_copies
                    )
                }
            });
        }
        return rewritten_body;
    }
}

pub(super) fn rewrite_to_glsl_450(
    src: &str,
    stage: WeShaderStage,
    bind_group: u32,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
    discovered_combos: &BTreeMap<String, i64>,
    override_combos: &BTreeMap<String, i64>,
) -> RewrittenGlsl {
    let mut rewriter = Rewriter::new(
        stage,
        bind_group,
        varying_locations,
        vs_varying_types,
        discovered_combos,
        override_combos,
    );
    rewriter.read(src);
    rewriter.pack_varyings();
    let mut glsl = rewriter.preamble(src);
    let mut body = String::with_capacity(src.len());
    for line in &rewriter.body {
        body.push_str(line);
        body.push('\n');
    }
    let unpacked = rewriter.unpacked_arrays(&body);
    rewriter.uniform_block(&mut glsl, &unpacked);
    glsl.push_str(&rewriter.sampler_decls);
    let rewritten_body = rewriter.rewrite_body(&body, &unpacked);
    glsl.push_str(&rewritten_body);
    return RewrittenGlsl {
        glsl,
        uniforms: rewriter.uniforms,
        samplers: rewriter.samplers,
        varying_locations: rewriter.varying_locations,
        varying_types: rewriter.varying_types,
        attribute_locations: rewriter.attribute_locations,
    };
}

fn wrap_frag_main_alpha_output(body: &str, mode: i64) -> String {
    let bytes = body.as_bytes();
    let mut main_pos = None;
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if &bytes[i..i + 4] == b"void"
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j + 4 <= bytes.len() && &bytes[j..j + 4] == b"main" {
                let mut k = j + 4;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'(' {
                    main_pos = Some((j, j + 4));
                    break;
                }
            }
        }
        i += 1;
    }
    let Some((m_start, m_end)) = main_pos else {
        return body.to_string();
    };
    let mut out = String::with_capacity(body.len() + 140);
    out.push_str(&body[..m_start]);
    out.push_str("_we_orig_main");
    out.push_str(&body[m_end..]);
    match mode {
        1 => out.push_str(
            "\nvoid main() {\n    _we_orig_main();\n    _we_FragColor.rgb *= _we_FragColor.a;\n}\n",
        ),
        2 => out.push_str(
            "\nvoid main() {\n    _we_orig_main();\n    _we_FragColor.rgb = mix(vec3(1.0), _we_FragColor.rgb, _we_FragColor.a);\n}\n",
        ),
        _ => {}
    }
    return out;
}

fn rewrite_reserved_identifiers(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let (code, comment) = match line.find("//") {
            Some(idx) => (&line[..idx], &line[idx..]),
            None => (line, ""),
        };
        let bytes = code.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                while i < bytes.len() && is_ident_byte(bytes[i]) {
                    i += 1;
                }
                let ident = &code[start..i];
                let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
                if !prev_is_dot && ident == "sample" {
                    out.push_str("_we_sample");
                } else {
                    out.push_str(ident);
                }
            } else {
                let ch = code[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out.push_str(comment);
        out.push('\n');
    }
    return out;
}

pub(super) fn is_ident_byte(b: u8) -> bool {
    return b.is_ascii_alphanumeric() || b == b'_';
}

pub(super) fn strip_line_comment(line: &str) -> &str {
    return line.split("//").next().unwrap_or(line);
}

pub(super) fn parse_inline_json_comment(line: &str) -> Option<serde_json::Value> {
    let idx = line.find("//")?;
    let comment = line[idx + 2..].trim();
    let brace = comment.find('{')?;
    return serde_json::from_str(&comment[brace..]).ok();
}

pub(super) fn parse_simple_decl(rest: &str) -> Option<(String, String, Option<String>)> {
    let before_semi = rest.split(';').next()?.trim();
    let before_eq = before_semi.split('=').next()?.trim();
    let mut parts = before_eq.split_whitespace();
    let mut first = parts.next()?;
    while matches!(
        first,
        "highp" | "mediump" | "lowp" | "flat" | "centroid" | "noperspective"
    ) {
        first = parts.next()?;
    }
    let glsl_type = first.to_string();
    let name_and_arr = parts.next()?;
    if let Some(bracket) = name_and_arr.find('[') {
        let name = name_and_arr[..bracket].to_string();
        let arr = name_and_arr[bracket..].to_string();
        return Some((glsl_type, name, Some(arr)));
    }
    return Some((glsl_type, name_and_arr.to_string(), None));
}
