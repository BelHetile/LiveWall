use std::collections::{BTreeMap, HashMap, HashSet};

use super::glsl::{parse_inline_json_comment, parse_simple_decl, strip_line_comment};
use super::{SamplerAnnotation, ShaderTranslateError};

pub fn extract_sampler_annotations(vert_source: &str, frag_source: &str) -> Vec<SamplerAnnotation> {
    let mut by_slot: BTreeMap<usize, SamplerAnnotation> = BTreeMap::new();
    for src in [vert_source, frag_source] {
        for raw_line in src.lines() {
            let code_only = strip_line_comment(raw_line).trim();
            if let Some(rest) = code_only.strip_prefix("uniform ")
                && let Some((ty, name, _)) = parse_simple_decl(rest)
                && matches!(
                    ty.as_str(),
                    "sampler2D" | "samplerCube" | "sampler2DBackBuffer" | "sampler2DComparison"
                )
                && let Some(slot) = name
                    .strip_prefix("g_Texture")
                    .and_then(|s| s.parse::<usize>().ok())
            {
                let meta = parse_inline_json_comment(raw_line);
                let combo_name = meta
                    .as_ref()
                    .and_then(|v| v.get("combo"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let default_texture = meta
                    .as_ref()
                    .and_then(|v| v.get("default"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let entry = by_slot.entry(slot).or_insert_with(|| {
                    return SamplerAnnotation {
                        slot,
                        combo_name: None,
                        default_texture: None,
                    };
                });
                if entry.combo_name.is_none() {
                    entry.combo_name = combo_name;
                }
                if entry.default_texture.is_none() {
                    entry.default_texture = default_texture;
                }
            }
        }
    }
    return by_slot.into_values().collect();
}

pub(super) fn expand_includes<F>(
    source: &str,
    resolver: &F,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Result<String, ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    if depth > 16 {
        return Ok(String::new());
    }
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#include") {
            let inc = rest
                .trim()
                .trim_matches('"')
                .trim_matches('<')
                .trim_matches('>');
            if !inc.is_empty() && visited.insert(inc.to_string()) {
                let inc_src = resolver(inc)
                    .ok_or_else(|| ShaderTranslateError::MissingInclude(inc.to_string()))?;
                let expanded = expand_includes(&inc_src, resolver, visited, depth + 1)?;
                out.push_str("// --- begin include ");
                out.push_str(inc);
                out.push_str(" ---\n");
                out.push_str(&expanded);
                out.push_str("\n// --- end include ");
                out.push_str(inc);
                out.push_str(" ---\n");
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    return Ok(out);
}

pub(super) fn extract_combo_defaults(source: &str) -> BTreeMap<String, i64> {
    let mut combos = BTreeMap::new();
    for line in source.lines() {
        if let Some(idx) = line.find("[COMBO]") {
            let after = &line[idx + "[COMBO]".len()..];
            if let Some(brace) = after.find('{')
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&after[brace..])
                && let Some(name) = val.get("combo").and_then(|v| v.as_str())
            {
                let default_val = val
                    .get("default")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                combos.entry(name.to_string()).or_insert(default_val);
            }
        }
    }
    return combos;
}

struct CondFrame {
    parent_active: bool,
    branch_taken: bool,
    currently_active: bool,
}

fn strip_directive<'a>(line: &'a str, directive: &str) -> Option<&'a str> {
    return line
        .strip_prefix(directive)
        .filter(|rest| rest.starts_with([' ', '\t', '(', '!']));
}

pub(super) fn preprocess_conditionals(source: &str, defines: &mut HashMap<String, i64>) -> String {
    let mut stack: Vec<CondFrame> = Vec::new();
    let mut out = String::with_capacity(source.len());

    for line in source.lines() {
        let trimmed = line.trim();
        let active = stack.last().is_none_or(|f| f.currently_active);

        if let Some(rest) = trimmed.strip_prefix("#ifdef ") {
            let sym = rest.split_whitespace().next().unwrap_or("");
            let cond = defines.contains_key(sym);
            stack.push(CondFrame {
                parent_active: active,
                branch_taken: active && cond,
                currently_active: active && cond,
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#ifndef ") {
            let sym = rest.split_whitespace().next().unwrap_or("");
            let cond = !defines.contains_key(sym);
            stack.push(CondFrame {
                parent_active: active,
                branch_taken: active && cond,
                currently_active: active && cond,
            });
            continue;
        }
        if let Some(rest) = strip_directive(trimmed, "#if") {
            let cond = active && eval_pp_expr(rest, defines) != 0;
            stack.push(CondFrame {
                parent_active: active,
                branch_taken: cond,
                currently_active: cond,
            });
            continue;
        }
        if let Some(rest) = strip_directive(trimmed, "#elif") {
            if let Some(top) = stack.last_mut() {
                if top.parent_active && !top.branch_taken {
                    let clean_expr = rest.trim().trim_end_matches(';').trim();
                    let cond = eval_pp_expr(clean_expr, defines) != 0;
                    top.currently_active = cond;
                    if cond {
                        top.branch_taken = true;
                    }
                } else {
                    top.currently_active = false;
                }
            }
            continue;
        }
        if trimmed == "#else" || trimmed.starts_with("#else ") || trimmed.starts_with("#else/") {
            if let Some(top) = stack.last_mut() {
                top.currently_active = top.parent_active && !top.branch_taken;
                if top.currently_active {
                    top.branch_taken = true;
                }
            }
            continue;
        }
        if trimmed == "#endif" || trimmed.starts_with("#endif ") || trimmed.starts_with("#endif/") {
            let _ = stack.pop();
            continue;
        }

        if !active {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("#define ") {
            let mut parts = rest.split_whitespace();
            if let Some(name) = parts.next()
                && !name.contains('(')
            {
                let val = parts
                    .next()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(1);
                defines.insert(name.to_string(), val);
            }
        } else if let Some(rest) = trimmed.strip_prefix("#undef ")
            && let Some(name) = rest.split_whitespace().next()
        {
            defines.remove(name);
        }

        if let Some(req) = trimmed.strip_prefix("#require ") {
            if req.trim() == "LightingV1" && defines.get("LIGHTING").copied().unwrap_or(0) != 0 {
                out.push_str(CLEAN_ROOM_LIGHTING_V1_GLSL);
                out.push('\n');
            }
            continue;
        }

        if trimmed.starts_with("#version ")
            || trimmed.starts_with("precision ")
            || trimmed.starts_with("#region")
            || trimmed.starts_with("#endregion")
        {
            continue;
        }

        out.push_str(line);
        out.push('\n');
    }

    return out;
}

const CLEAN_ROOM_LIGHTING_V1_GLSL: &str = r"
uniform vec3 g_LightsPosition[4];
uniform vec4 g_LightsColorPremultiplied[4];
#if FRAME_SHADOW_MAP
uniform mat4 g_ShadowMatrices[4];
uniform vec4 g_ShadowAtlasInfo;
uniform sampler2D g_Texture7;

float ComputeShadowFactor(int lightIdx, vec3 worldPos, vec3 normal, vec3 lightDir) {
    int mask = int(g_ShadowAtlasInfo.z + 0.5);
    if ((mask & (1 << lightIdx)) == 0) return 1.0;
    vec4 ls = mul(vec4(worldPos + normal * 0.05, 1.0), g_ShadowMatrices[lightIdx]);
    if (ls.w <= 0.0001) return 1.0;
    vec3 proj = ls.xyz / ls.w;
    vec2 uv = vec2(proj.x * 0.5 + 0.5, 0.5 - proj.y * 0.5);
    float z = proj.z;
    if (uv.x <= 0.002 || uv.x >= 0.998 || uv.y <= 0.002 || uv.y >= 0.998 || z <= 0.0 || z >= 1.0) {
        return 1.0;
    }
    vec2 tileScale = g_ShadowAtlasInfo.xy;
    vec2 tileOff = vec2(float(lightIdx & 1), float((lightIdx >> 1) & 1)) * tileScale;
    vec2 tileMin = tileOff + vec2(g_ShadowAtlasInfo.w);
    vec2 tileMax = tileOff + tileScale - vec2(g_ShadowAtlasInfo.w);
    vec2 atlasUv = clamp(tileOff + uv * tileScale, tileMin, tileMax);
    float bias = max(0.004 * (1.0 - max(dot(normal, lightDir), 0.0)), 0.001);
    vec2 texel = vec2(g_ShadowAtlasInfo.w);
    float lit = 0.0;
    for (int dy = -1; dy <= 1; ++dy) {
        for (int dx = -1; dx <= 1; ++dx) {
            vec2 sUv = clamp(atlasUv + vec2(float(dx), float(dy)) * texel, tileMin, tileMax);
            float depth = texSample2D(g_Texture7, sUv).r;
            lit += ((z - bias) <= depth) ? 1.0 : 0.0;
        }
    }
    return lit / 9.0;
}
#endif

vec3 PerformLighting_V1(vec3 worldPos, vec3 albedo, vec3 normal, vec3 viewDir, vec3 specMask, vec3 f0, float roughness, float metallic) {
    vec3 acc = vec3(0.0);
    float r = clamp(roughness, 0.05, 1.0);
    vec3 N = normalize(normal);
    vec3 V = normalize(viewDir);
    float NdotV = max(dot(N, V), 0.001);
    for (int i = 0; i < 4; ++i) {
        vec3 lightRgb = g_LightsColorPremultiplied[i].rgb;
        float lightRadius = max(g_LightsColorPremultiplied[i].w, 0.001);
        vec3 toLight = g_LightsPosition[i] - worldPos;
        float distSq = max(dot(toLight, toLight), 0.0001);
        float dist = sqrt(distSq);
        vec3 L = toLight / dist;
        float NdotL = max(dot(N, L), 0.0);
        float atten = 1.0 / (1.0 + distSq * 0.25);
        float smoothCut = clamp(1.0 - (dist / (lightRadius * 2.0)), 0.0, 1.0);
        vec3 radiance = (lightRgb / (lightRadius * lightRadius)) * (atten * smoothCut * smoothCut);
#if FRAME_SHADOW_MAP
        radiance *= ComputeShadowFactor(i, worldPos, N, L);
#endif
        vec3 H = normalize(V + L);
        float NdotH = max(dot(N, H), 0.0);
        float HdotV = max(dot(H, V), 0.0);
        float alpha = r * r;
        float alpha2 = alpha * alpha;
        float denom = NdotH * NdotH * (alpha2 - 1.0) + 1.0;
        float D = alpha2 / (3.14159265 * denom * denom + 0.0001);
        vec3 F = f0 + (vec3(1.0) - f0) * pow(clamp(1.0 - HdotV, 0.0, 1.0), 5.0);
        float k = ((r + 1.0) * (r + 1.0)) / 8.0;
        float G = (NdotV / (NdotV * (1.0 - k) + k)) * (NdotL / (NdotL * (1.0 - k) + k));
        vec3 spec = (D * G * F) / max(4.0 * NdotV * NdotL, 0.001) * specMask;
        vec3 kD = (vec3(1.0) - F) * (1.0 - metallic);
        acc += (kD * albedo / 3.14159265 + spec) * radiance * NdotL;
    }
    return acc;
}
";

fn eval_pp_expr(expr: &str, defines: &HashMap<String, i64>) -> i64 {
    let expr_no_comment = expr.split("//").next().unwrap_or(expr);
    let tokens = tokenize_pp(expr_no_comment);
    let mut pos = 0;
    return parse_or(&tokens, &mut pos, defines);
}

#[derive(Debug, PartialEq, Eq)]
enum PpTok {
    Ident(String),
    Num(i64),
    LParen,
    RParen,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Not,
    Plus,
    Minus,
    BitOr,
    BitAnd,
}

fn tokenize_pp(s: &str) -> Vec<PpTok> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(PpTok::Ident(s[start..i].to_string()));
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'x') {
                i += 1;
            }
            let txt = &s[start..i];
            let num = if let Some(hex) = txt.strip_prefix("0x") {
                i64::from_str_radix(hex, 16).unwrap_or(0)
            } else {
                txt.parse::<i64>().unwrap_or(0)
            };
            out.push(PpTok::Num(num));
            continue;
        }
        let next = bytes.get(i + 1).copied();
        match (b, next) {
            (b'|', Some(b'|')) => {
                out.push(PpTok::Or);
                i += 2;
            }
            (b'&', Some(b'&')) => {
                out.push(PpTok::And);
                i += 2;
            }
            (b'=', Some(b'=')) => {
                out.push(PpTok::Eq);
                i += 2;
            }
            (b'!', Some(b'=')) => {
                out.push(PpTok::Ne);
                i += 2;
            }
            (b'<', Some(b'=')) => {
                out.push(PpTok::Le);
                i += 2;
            }
            (b'>', Some(b'=')) => {
                out.push(PpTok::Ge);
                i += 2;
            }
            (b'(', _) => {
                out.push(PpTok::LParen);
                i += 1;
            }
            (b')', _) => {
                out.push(PpTok::RParen);
                i += 1;
            }
            (b'!', _) => {
                out.push(PpTok::Not);
                i += 1;
            }
            (b'<', _) => {
                out.push(PpTok::Lt);
                i += 1;
            }
            (b'>', _) => {
                out.push(PpTok::Gt);
                i += 1;
            }
            (b'+', _) => {
                out.push(PpTok::Plus);
                i += 1;
            }
            (b'-', _) => {
                out.push(PpTok::Minus);
                i += 1;
            }
            (b'|', _) => {
                out.push(PpTok::BitOr);
                i += 1;
            }
            (b'&', _) => {
                out.push(PpTok::BitAnd);
                i += 1;
            }
            _ => i += 1,
        }
    }
    return out;
}

fn parse_or(t: &[PpTok], p: &mut usize, d: &HashMap<String, i64>) -> i64 {
    let mut lhs = parse_and(t, p, d);
    while matches!(t.get(*p), Some(PpTok::Or | PpTok::BitOr)) {
        *p += 1;
        let rhs = parse_and(t, p, d);
        lhs = i64::from(lhs != 0 || rhs != 0);
    }
    return lhs;
}

fn parse_and(t: &[PpTok], p: &mut usize, d: &HashMap<String, i64>) -> i64 {
    let mut lhs = parse_cmp(t, p, d);
    while matches!(t.get(*p), Some(PpTok::And | PpTok::BitAnd)) {
        *p += 1;
        let rhs = parse_cmp(t, p, d);
        lhs = i64::from(lhs != 0 && rhs != 0);
    }
    return lhs;
}

fn parse_cmp(t: &[PpTok], p: &mut usize, d: &HashMap<String, i64>) -> i64 {
    let mut lhs = parse_add(t, p, d);
    while let Some(op) = t.get(*p) {
        match op {
            PpTok::Eq => {
                *p += 1;
                lhs = i64::from(lhs == parse_add(t, p, d));
            }
            PpTok::Ne => {
                *p += 1;
                lhs = i64::from(lhs != parse_add(t, p, d));
            }
            PpTok::Lt => {
                *p += 1;
                lhs = i64::from(lhs < parse_add(t, p, d));
            }
            PpTok::Le => {
                *p += 1;
                lhs = i64::from(lhs <= parse_add(t, p, d));
            }
            PpTok::Gt => {
                *p += 1;
                lhs = i64::from(lhs > parse_add(t, p, d));
            }
            PpTok::Ge => {
                *p += 1;
                lhs = i64::from(lhs >= parse_add(t, p, d));
            }
            _ => break,
        }
    }
    return lhs;
}

fn parse_add(t: &[PpTok], p: &mut usize, d: &HashMap<String, i64>) -> i64 {
    let mut lhs = parse_unary(t, p, d);
    while let Some(op) = t.get(*p) {
        match op {
            PpTok::Plus => {
                *p += 1;
                lhs = lhs.saturating_add(parse_unary(t, p, d));
            }
            PpTok::Minus => {
                *p += 1;
                lhs = lhs.saturating_sub(parse_unary(t, p, d));
            }
            _ => break,
        }
    }
    return lhs;
}

fn parse_unary(t: &[PpTok], p: &mut usize, d: &HashMap<String, i64>) -> i64 {
    match t.get(*p) {
        Some(PpTok::Not) => {
            *p += 1;
            return i64::from(parse_unary(t, p, d) == 0);
        }
        Some(PpTok::Minus) => {
            *p += 1;
            return -parse_unary(t, p, d);
        }
        Some(PpTok::LParen) => {
            *p += 1;
            let v = parse_or(t, p, d);
            if matches!(t.get(*p), Some(PpTok::RParen)) {
                *p += 1;
            }
            return v;
        }
        Some(PpTok::Num(n)) => {
            *p += 1;
            return *n;
        }
        Some(PpTok::Ident(id)) if id == "defined" => {
            *p += 1;
            let has_paren = matches!(t.get(*p), Some(PpTok::LParen));
            if has_paren {
                *p += 1;
            }
            let exists = match t.get(*p) {
                Some(PpTok::Ident(sym)) => {
                    *p += 1;
                    d.contains_key(sym)
                }
                _ => false,
            };
            if has_paren && matches!(t.get(*p), Some(PpTok::RParen)) {
                *p += 1;
            }
            return i64::from(exists);
        }
        Some(PpTok::Ident(id)) => {
            *p += 1;
            return d.get(id).copied().unwrap_or(0);
        }
        _ => return 0,
    }
}
