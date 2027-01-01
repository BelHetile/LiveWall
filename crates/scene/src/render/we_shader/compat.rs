use std::collections::{BTreeMap, HashMap, HashSet};

use super::glsl::{is_ident_byte, strip_line_comment};

pub(super) fn rewrite_runtime_global_consts(src: &str, uniform_names: &HashSet<&str>) -> String {
    if uniform_names.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len() + 32);
    let mut depth = 0i32;
    for line in src.lines() {
        let code = strip_line_comment(line);
        let trimmed = code.trim();
        let mut rewritten = false;
        if depth == 0
            && let Some(rest) = trimmed.strip_prefix("const ")
            && let Some(stmt) = rest.strip_suffix(';')
            && let Some((lhs_raw, rhs_raw)) = stmt.split_once('=')
        {
            let mut parts = lhs_raw.split_whitespace();
            if let (Some(_ty), Some(name), None) = (parts.next(), parts.next(), parts.next())
                && name.bytes().all(is_ident_byte)
                && !name.contains('[')
            {
                let rhs = rhs_raw.trim();
                let refs_uniform = rhs
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|tok| !tok.is_empty() && uniform_names.contains(tok));
                if refs_uniform {
                    out.push_str(&format!("#define {name} ({rhs})\n"));
                    rewritten = true;
                }
            }
        }
        if !rewritten {
            out.push_str(line);
            out.push('\n');
        }
        for ch in code.chars() {
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth = (depth - 1).max(0);
            }
        }
    }
    return out;
}

pub(super) fn rewrite_scalar_ternary_conditions(src: &str) -> String {
    let mut scalar_types: HashMap<String, &'static str> = HashMap::new();
    let mut out = String::with_capacity(src.len() + 32);
    for line in src.lines() {
        let code = strip_line_comment(line);
        let trimmed = code.trim();
        let decl_kind = trimmed
            .strip_prefix("float ")
            .map(|rest| ("float", rest))
            .or_else(|| {
                return trimmed.strip_prefix("int ").map(|rest| ("int", rest));
            })
            .or_else(|| {
                return trimmed.strip_prefix("uint ").map(|rest| ("uint", rest));
            });
        if let Some((ty, rest)) = decl_kind
            && rest.ends_with(';')
        {
            let stmt = rest.trim_end_matches(';');
            let mut paren_depth = 0i32;
            let mut part_start = 0usize;
            for (idx, ch) in stmt.char_indices() {
                match ch {
                    '(' => paren_depth += 1,
                    ')' => paren_depth = (paren_depth - 1).max(0),
                    ',' if paren_depth == 0 => {
                        let lhs = stmt[part_start..idx].split('=').next().unwrap_or("").trim();
                        if !lhs.is_empty() && lhs.bytes().all(is_ident_byte) {
                            scalar_types.insert(lhs.to_string(), ty);
                        }
                        part_start = idx + 1;
                    }
                    _ => {}
                }
            }
            let lhs = stmt[part_start..].split('=').next().unwrap_or("").trim();
            if !lhs.is_empty() && lhs.bytes().all(is_ident_byte) {
                scalar_types.insert(lhs.to_string(), ty);
            }
        }

        if code.contains('?') && !scalar_types.is_empty() {
            let mut rebuilt = String::with_capacity(line.len() + 16);
            let bytes = line.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'?' {
                    let mut j = rebuilt.len();
                    while j > 0 && rebuilt.as_bytes()[j - 1].is_ascii_whitespace() {
                        j -= 1;
                    }
                    let ident_end = j;
                    while j > 0 && is_ident_byte(rebuilt.as_bytes()[j - 1]) {
                        j -= 1;
                    }
                    let ident_start = j;
                    let ident = &rebuilt[ident_start..ident_end];
                    let mut k = ident_start;
                    while k > 0 && rebuilt.as_bytes()[k - 1].is_ascii_whitespace() {
                        k -= 1;
                    }
                    let prev_ok = k == 0
                        || matches!(
                            rebuilt.as_bytes()[k - 1],
                            b'=' | b'(' | b',' | b':' | b'?' | b'&' | b'|'
                        );
                    let prev_not_dot =
                        ident_start == 0 || rebuilt.as_bytes()[ident_start - 1] != b'.';
                    if prev_ok
                        && prev_not_dot
                        && let Some(&ty) = scalar_types.get(ident)
                    {
                        let cmp = if ty == "float" { "!= 0.0" } else { "!= 0" };
                        let ws_tail = rebuilt[ident_end..].to_string();
                        let ident_owned = ident.to_string();
                        rebuilt.truncate(ident_start);
                        rebuilt.push_str(&format!("({ident_owned} {cmp}){ws_tail}?"));
                        i += 1;
                        continue;
                    }
                }
                rebuilt.push(bytes[i] as char);
                i += 1;
            }
            out.push_str(&rebuilt);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    return out;
}

pub(super) fn rewrite_tex_sample_calls(
    src: &str,
    sampler_kinds: &HashMap<String, (String, bool)>,
    varying_types: &BTreeMap<String, String>,
) -> String {
    const CALLS: &[(&str, &str, bool)] = &[
        ("texSample2DBackBuffer", "texture", true),
        ("texLoad2D", "texture", true),
        ("texSample2DGrad", "textureGrad", false),
        ("texSample2DLod", "textureLod", false),
        ("texSample2DBias", "texture", false),
        ("texSample2DCompare", "texture", false),
        ("texSample2D", "texture", false),
        ("texSampleCube", "texture", false),
        ("texture2D", "texture", false),
        ("texture", "texture", false),
    ];
    let vec4_varyings: HashSet<&str> = varying_types
        .iter()
        .filter_map(|(k, v)| (v == "vec4").then_some(k.as_str()))
        .collect();
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 256);
    let mut i = 0;

    while i < bytes.len() {
        let mut matched = None;
        let prev_is_ident = i > 0 && is_ident_byte(bytes[i - 1]);
        if !prev_is_ident {
            for &(we_name, glsl_fn, drop_third_arg) in CALLS {
                if src[i..].starts_with(we_name) {
                    let after = i + we_name.len();
                    let next_is_ident = after < bytes.len() && is_ident_byte(bytes[after]);
                    if !next_is_ident {
                        let mut k = after;
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < bytes.len() && bytes[k] == b'(' {
                            matched = Some((glsl_fn, k, drop_third_arg));
                            break;
                        }
                    }
                }
            }
        }

        if let Some((glsl_fn, lparen, drop_third_arg)) = matched {
            let arg_start = lparen + 1;
            let mut k = arg_start;
            let mut depth = 0usize;
            let mut first_comma = None;
            while k < bytes.len() {
                match bytes[k] {
                    b'(' => depth += 1,
                    b')' => {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                    b',' if depth == 0 => {
                        first_comma = Some(k);
                        break;
                    }
                    _ => {}
                }
                k += 1;
            }
            if let Some(comma) = first_comma {
                let first_arg = src[arg_start..comma].trim();
                let sampler_hit = sampler_kinds.get(first_arg);
                if sampler_hit.is_some() || !src[i..lparen].trim().eq("texture") {
                    out.push_str(glsl_fn);
                    out.push('(');
                    let is_2d_sampler = if let Some((canon, is_cube)) = sampler_hit {
                        let ctor = if *is_cube { "samplerCube" } else { "sampler2D" };
                        out.push_str(ctor);
                        out.push('(');
                        out.push_str(canon);
                        out.push_str(", ");
                        out.push_str(canon);
                        out.push_str("_sampler)");
                        !*is_cube
                    } else {
                        out.push_str(first_arg);
                        false
                    };
                    if drop_third_arg || (is_2d_sampler && !vec4_varyings.is_empty()) {
                        let mut end_k = comma + 1;
                        let mut d = 0usize;
                        while end_k < bytes.len() {
                            match bytes[end_k] {
                                b'(' => d += 1,
                                b')' => {
                                    if d == 0 {
                                        break;
                                    }
                                    d -= 1;
                                }
                                b',' if d == 0 => break,
                                _ => {}
                            }
                            end_k += 1;
                        }
                        let uv_arg = &src[comma + 1..end_k];
                        let fixed_uv = if is_2d_sampler && !vec4_varyings.is_empty() {
                            narrow_bare_vec4_idents_to_xy(uv_arg, &vec4_varyings)
                        } else {
                            uv_arg.to_string()
                        };
                        out.push(',');
                        out.push_str(&fixed_uv);
                        if drop_third_arg && end_k < bytes.len() && bytes[end_k] == b',' {
                            let mut close_k = end_k + 1;
                            let mut cd = 0usize;
                            while close_k < bytes.len() {
                                match bytes[close_k] {
                                    b'(' => cd += 1,
                                    b')' => {
                                        if cd == 0 {
                                            break;
                                        }
                                        cd -= 1;
                                    }
                                    _ => {}
                                }
                                close_k += 1;
                            }
                            i = close_k;
                            continue;
                        }
                        i = end_k;
                        continue;
                    }
                    i = comma;
                    continue;
                }
            }
        }

        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    return out;
}

fn narrow_bare_vec4_idents_to_xy(expr: &str, vec4_idents: &HashSet<&str>) -> String {
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 16);
    let mut i = 0;
    while i < n {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < n && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &expr[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            let mut next_non_ws = i;
            while next_non_ws < n && bytes[next_non_ws].is_ascii_whitespace() {
                next_non_ws += 1;
            }
            let next_is_dot = next_non_ws < n && bytes[next_non_ws] == b'.';
            out.push_str(ident);
            if !prev_is_dot && !next_is_dot && vec4_idents.contains(ident) {
                out.push_str(".xy");
            }
        } else {
            let ch = expr[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    return out;
}

pub(super) fn rewrite_hlsl_compat(src: &str, combos: &BTreeMap<String, i64>) -> String {
    let mut vec3_helpers: Vec<String> = Vec::new();
    let mut existing_vec4_helpers: HashSet<String> = HashSet::new();
    let mut bool_vars: HashSet<String> = HashSet::new();
    let mut int_vars: HashSet<String> = HashSet::new();
    let mut uint_vars: HashSet<String> = HashSet::new();
    let mut out = String::with_capacity(src.len() + 256);

    for raw_line in src.lines() {
        let (code, comment) = match raw_line.find("//") {
            Some(idx) => (&raw_line[..idx], &raw_line[idx..]),
            None => (raw_line, ""),
        };

        collect_local_scalar_decls(code, &mut bool_vars, &mut int_vars, &mut uint_vars);

        let trimmed = code.trim();
        if let Some(after_ret) = trimmed.strip_prefix("vec3 ")
            && let Some(lparen) = after_ret.find('(')
            && let Some(rparen) = after_ret[lparen + 1..].find(')')
        {
            let fn_name = after_ret[..lparen].trim();
            let params = after_ret[lparen + 1..lparen + 1 + rparen].trim();
            if !fn_name.is_empty()
                && fn_name.bytes().all(is_ident_byte)
                && !params.contains(',')
                && (after_ret[lparen + 1 + rparen + 1..].contains('{') || !trimmed.ends_with(';'))
            {
                let first_ty = params.split_whitespace().find(|tok| {
                    return !matches!(*tok, "in" | "const" | "highp" | "mediump" | "lowp");
                });
                if first_ty == Some("vec3") && !vec3_helpers.iter().any(|h| h == fn_name) {
                    vec3_helpers.push(fn_name.to_string());
                } else if first_ty == Some("vec4") {
                    existing_vec4_helpers.insert(fn_name.to_string());
                }
            }
        }

        if trimmed.starts_with("void main") {
            for fn_name in vec3_helpers.drain(..) {
                if !existing_vec4_helpers.contains(&fn_name) {
                    out.push_str(&format!(
                        "vec3 {fn_name}(vec4 _we_v4) {{ return {fn_name}(_we_v4.rgb); }}\n"
                    ));
                }
            }
            if src.contains("rotateVec2(") && !src.contains("rotateVec2(vec4") {
                out.push_str("vec2 rotateVec2(vec4 _we_v4, float _we_r) { return rotateVec2(_we_v4.xy, _we_r); }\n");
            }
        }

        let mut line = rewrite_bool_arith_in_line(code);
        line = rewrite_static_const_in_line(&line);
        line = rewrite_bool_var_mul_assign_in_line(&line, &bool_vars, &int_vars, &uint_vars);
        line = rewrite_vec3_mul_vec4_uniform_in_line(&line);
        line = rewrite_combo_ternary_in_line(&line, combos);
        line = rewrite_float_texture_init(&line);
        line = rewrite_int_float_builtin_init(&line);
        line = rewrite_int_for_loop_float_bounds(&line);
        line = rewrite_uint_modulo_in_line(&line);
        out.push_str(&line);
        out.push_str(comment);
        out.push('\n');
    }

    return out;
}

fn collect_local_scalar_decls(
    code: &str,
    bool_vars: &mut HashSet<String>,
    int_vars: &mut HashSet<String>,
    uint_vars: &mut HashSet<String>,
) {
    for stmt in code.split(';') {
        let s = stmt.trim();
        let (target_set, rest) = if let Some(r) = s.strip_prefix("bool ") {
            (&mut *bool_vars, r)
        } else if let Some(r) = s.strip_prefix("int ") {
            (&mut *int_vars, r)
        } else if let Some(r) = s.strip_prefix("uint ") {
            (&mut *uint_vars, r)
        } else {
            continue;
        };
        if rest.contains('(') && !rest.contains('=') {
            continue;
        }
        let mut depth = 0usize;
        let mut start = 0usize;
        let bytes = rest.as_bytes();
        for (idx, &b) in bytes.iter().enumerate() {
            match b {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    if let Some(name) = extract_decl_ident(&rest[start..idx]) {
                        target_set.insert(name);
                    }
                    start = idx + 1;
                }
                _ => {}
            }
        }
        if let Some(name) = extract_decl_ident(&rest[start..]) {
            target_set.insert(name);
        }
    }
}

fn extract_decl_ident(part: &str) -> Option<String> {
    let lhs = part.split('=').next()?.trim();
    let ident = lhs
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()?;
    if !ident.is_empty()
        && (ident.as_bytes()[0].is_ascii_alphabetic() || ident.as_bytes()[0] == b'_')
    {
        return Some(ident.to_string());
    }
    return None;
}

fn rewrite_bool_var_mul_assign_in_line(
    code: &str,
    bool_vars: &HashSet<String>,
    int_vars: &HashSet<String>,
    uint_vars: &HashSet<String>,
) -> String {
    if bool_vars.is_empty() || !code.contains("*=") {
        return code.to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    for raw_stmt in code.split(';') {
        if let Some((lhs_raw, rhs_raw)) = raw_stmt.split_once("*=") {
            let rhs_trim = rhs_raw.trim();
            if bool_vars.contains(rhs_trim) {
                let lhs_ident = lhs_raw
                    .trim()
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                let cast = if int_vars.contains(lhs_ident) {
                    "int"
                } else if uint_vars.contains(lhs_ident) {
                    "uint"
                } else {
                    "float"
                };
                parts.push(format!("{lhs_raw}*= {cast}({rhs_trim})"));
                continue;
            }
        }
        parts.push(raw_stmt.to_string());
    }
    return parts.join(";");
}

fn rewrite_vec3_mul_vec4_uniform_in_line(code: &str) -> String {
    if !code.contains("g_Color4") || code.contains("g_Color4.") {
        return code.to_string();
    }
    if let Some((lhs, _)) = code.split_once("*=") {
        let lhs_trim = lhs.trim();
        if lhs_trim.ends_with(".rgb") || lhs_trim.ends_with(".xyz") {
            return code.replace("g_Color4", "g_Color4.rgb");
        }
    }
    return code.to_string();
}

fn rewrite_static_const_in_line(code: &str) -> String {
    let trimmed = code.trim_start();
    if let Some(rest) = trimmed.strip_prefix("static const ") {
        let indent = &code[..code.len() - trimmed.len()];
        return format!("{indent}const {rest}");
    }
    return code.to_string();
}

fn rewrite_int_for_loop_float_bounds(code: &str) -> String {
    let trimmed = code.trim_start();
    if !trimmed.starts_with("for") {
        return code.to_string();
    }
    let Some(open) = code.find('(') else {
        return code.to_string();
    };
    let Some(close) = code.rfind(')') else {
        return code.to_string();
    };
    if close <= open {
        return code.to_string();
    }
    let header = &code[open + 1..close];
    let parts: Vec<&str> = header.split(';').collect();
    if parts.len() != 3 {
        return code.to_string();
    }
    let init_trim = parts[0].trim();
    if !init_trim.starts_with("int ") {
        return code.to_string();
    }
    let cast_if_uniform = |expr: &str| -> String {
        let e = expr.trim();
        let is_plain_uniform =
            (e.starts_with("u_") || e.starts_with("g_")) && e.bytes().all(is_ident_byte);
        if is_plain_uniform {
            return format!("int({e})");
        }
        return e.to_string();
    };
    let new_init = if let Some((lhs, rhs)) = init_trim.split_once('=') {
        format!("{} = {}", lhs.trim(), cast_if_uniform(rhs))
    } else {
        init_trim.to_string()
    };
    let cond_trim = parts[1].trim();
    let new_cond = if let Some((lhs, op, rhs)) = ["<=", ">=", "<", ">"]
        .iter()
        .find_map(|&op| cond_trim.split_once(op).map(|(l, r)| (l, op, r)))
    {
        format!("{} {op} {}", lhs.trim(), cast_if_uniform(rhs))
    } else {
        cond_trim.to_string()
    };
    return format!(
        "{}({}; {}; {}){}",
        &code[..open],
        new_init,
        new_cond,
        parts[2].trim(),
        &code[close + 1..]
    );
}

fn rewrite_combo_ternary_in_line(code: &str, combos: &BTreeMap<String, i64>) -> String {
    if combos.is_empty() || !code.contains('?') {
        return code.to_string();
    }
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &code[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            if !prev_is_dot && combos.contains_key(ident) {
                let mut after = i;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if bytes.get(after) == Some(&b'?') {
                    out.push_str("((");
                    out.push_str(ident);
                    out.push_str(") != 0)");
                    continue;
                }
            }
            out.push_str(ident);
        } else {
            let ch = code[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    return out;
}

fn rewrite_int_float_builtin_init(code: &str) -> String {
    let trimmed = code.trim();
    let is_int = trimmed.starts_with("int ");
    let is_uint = trimmed.starts_with("uint ");
    if (!is_int && !is_uint) || !trimmed.ends_with(");") {
        return code.to_string();
    }
    let Some(eq_idx) = code.find('=') else {
        return code.to_string();
    };
    let rhs = code[eq_idx + 1..].trim();
    let is_float_builtin = [
        "step(",
        "smoothstep(",
        "floor(",
        "ceil(",
        "round(",
        "trunc(",
        "fract(",
        "frac(",
        "saturate(",
        "mix(",
        "lerp(",
    ]
    .iter()
    .any(|prefix| rhs.starts_with(prefix));
    if !is_float_builtin {
        return code.to_string();
    }
    let Some(semi_idx) = code.rfind(';') else {
        return code.to_string();
    };
    let cast = if is_uint { "uint" } else { "int" };
    let expr = code[eq_idx + 1..semi_idx].trim();
    return format!(
        "{} = {cast}({expr});{}",
        code[..eq_idx].trim_end(),
        &code[semi_idx + 1..]
    );
}

fn rewrite_float_texture_init(code: &str) -> String {
    let trimmed = code.trim();
    if !trimmed.ends_with(");") {
        return code.to_string();
    }
    let tex_suffix = if trimmed.starts_with("float ") {
        ".r"
    } else if trimmed.starts_with("vec2 ") {
        ".rg"
    } else if trimmed.starts_with("vec3 ") {
        ".rgb"
    } else {
        return code.to_string();
    };
    let Some(eq_idx) = code.find('=') else {
        return code.to_string();
    };
    let rhs = code[eq_idx + 1..].trim();
    let suffix = if rhs.starts_with("texture(")
        || rhs.starts_with("textureLod(")
        || rhs.starts_with("textureGrad(")
    {
        tex_suffix
    } else if trimmed.starts_with("float ")
        && (rhs.starts_with("CAST2(")
            || rhs.starts_with("CAST3(")
            || rhs.starts_with("CAST4(")
            || rhs.starts_with("vec2(")
            || rhs.starts_with("vec3(")
            || rhs.starts_with("vec4("))
    {
        ".x"
    } else {
        return code.to_string();
    };
    if let Some(open_rel) = rhs.find('(') {
        let mut depth = 0usize;
        let mut closes_at_end = false;
        for (idx, b) in rhs.bytes().enumerate().skip(open_rel) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        closes_at_end = idx + 2 == rhs.len() && rhs.ends_with(");");
                        break;
                    }
                }
                _ => {}
            }
        }
        if closes_at_end && let Some(semi_idx) = code.rfind(';') {
            let mut fixed = String::with_capacity(code.len() + suffix.len());
            fixed.push_str(&code[..semi_idx]);
            fixed.push_str(suffix);
            fixed.push_str(&code[semi_idx..]);
            return fixed;
        }
    }
    return code.to_string();
}

fn rewrite_bool_arith_in_line(code: &str) -> String {
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len() + 16);
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'(' {
            let mut prev = i;
            while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                prev -= 1;
            }
            let prev_is_ident = prev > 0 && is_ident_byte(bytes[prev - 1]);
            let prev_is_arith = prev > 0 && matches!(bytes[prev - 1], b'*' | b'/' | b'+' | b'-');

            if !prev_is_ident {
                let mut depth = 0usize;
                let mut close = None;
                let mut has_cmp = false;
                let mut has_disallowed = false;
                let mut k = i + 1;
                while k < bytes.len() {
                    match bytes[k] {
                        b'(' => depth += 1,
                        b')' => {
                            if depth == 0 {
                                close = Some(k);
                                break;
                            }
                            depth -= 1;
                        }
                        b'<' | b'>' if depth == 0 => {
                            has_cmp = true;
                        }
                        b'=' | b'!' if depth == 0 && bytes.get(k + 1) == Some(&b'=') => {
                            has_cmp = true;
                            k += 1;
                        }
                        b'?' | b',' | b';' if depth == 0 => {
                            has_disallowed = true;
                        }
                        _ => {}
                    }
                    k += 1;
                }

                if let Some(close_idx) = close
                    && has_cmp
                    && !has_disallowed
                {
                    let mut after = close_idx + 1;
                    while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                        after += 1;
                    }
                    let next_ch = bytes.get(after).copied();
                    let next_is_arith = matches!(next_ch, Some(b'*' | b'/' | b'+' | b'-'));
                    let next_is_ternary = next_ch == Some(b'?');
                    if (prev_is_arith || next_is_arith) && !next_is_ternary {
                        out.push_str("float(");
                        out.push_str(&code[i + 1..close_idx]);
                        out.push(')');
                        i = close_idx + 1;
                        continue;
                    }
                }
            }
        }
        let ch = code[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    return out;
}

fn rewrite_uint_modulo_in_line(code: &str) -> String {
    let trimmed = code.trim_start();
    let indent_len = code.len() - trimmed.len();
    let indent = &code[..indent_len];
    let Some(rest) = trimmed.strip_prefix("uint ") else {
        return code.to_string();
    };
    let Some(eq_idx) = rest.find('=') else {
        return code.to_string();
    };
    let lhs_decl = rest[..eq_idx].trim();
    if lhs_decl.is_empty() || !lhs_decl.bytes().all(is_ident_byte) {
        return code.to_string();
    }
    let rhs_with_semi = rest[eq_idx + 1..].trim();
    let Some(rhs) = rhs_with_semi.strip_suffix(';') else {
        return code.to_string();
    };
    let mut depth = 0usize;
    let mut mod_idx = None;
    for (idx, b) in rhs.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'%' if depth == 0 => {
                mod_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let Some(pct) = mod_idx else {
        return code.to_string();
    };
    let left_expr = rewrite_bare_int_literals_to_uint(rhs[..pct].trim());
    let right_expr = rewrite_bare_int_literals_to_uint(rhs[pct + 1..].trim());
    return format!("{indent}uint {lhs_decl} = uint({left_expr}) % uint({right_expr});");
}

fn rewrite_bare_int_literals_to_uint(expr: &str) -> String {
    let bytes = expr.as_bytes();
    let mut out = String::with_capacity(expr.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || (!is_ident_byte(bytes[i - 1]) && bytes[i - 1] != b'.'))
        {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let is_float_or_suffixed = i < bytes.len()
                && matches!(bytes[i], b'.' | b'e' | b'E' | b'u' | b'U' | b'f' | b'F');
            if is_float_or_suffixed {
                out.push_str(&expr[start..i]);
            } else {
                out.push_str("uint(");
                out.push_str(&expr[start..i]);
                out.push(')');
            }
            continue;
        }
        let ch = expr[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    return out;
}
