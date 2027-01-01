use std::collections::{BTreeMap, HashSet};

use super::glsl::{is_ident_byte, strip_line_comment};

pub(super) fn rewrite_float_array_subscripts(src: &str) -> String {
    let mut float_vars: HashSet<String> = HashSet::new();
    for line in src.lines() {
        let t = line.trim();
        let rest = t
            .strip_prefix("float ")
            .or_else(|| t.strip_prefix("const float "));
        if let Some(rest) = rest {
            let var: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let after = rest
                .trim_start()
                .strip_prefix(&var)
                .unwrap_or("")
                .trim_start();
            if !var.is_empty() && (after.starts_with('=') || after.starts_with(';')) {
                float_vars.insert(var);
            }
        }
    }
    if float_vars.is_empty() {
        return src.to_string();
    }

    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 32);
    let mut i = 0;
    while i < n {
        if bytes[i] == b'[' {
            let prev_is_expr = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b')');
            if prev_is_expr && let Some(close_rel) = src[i + 1..].find(']') {
                let inner = src[i + 1..i + 1 + close_rel].trim();
                if float_vars.contains(inner) {
                    out.push_str("[int(");
                    out.push_str(inner);
                    out.push_str(")]");
                    i += close_rel + 2;
                    continue;
                }
            }
        }
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    return out;
}

pub(super) fn rewrite_narrowing_varying_assignments(
    src: &str,
    known_types: &BTreeMap<String, String>,
) -> String {
    let mut tracked_types = known_types.clone();
    let mut out = String::with_capacity(src.len() + 64);
    for line in src.lines() {
        let trimmed = line.trim();
        let mut replaced = false;
        if let Some(stmt) = trimmed.strip_suffix(';')
            && let Some((lhs_raw, rhs_raw)) = stmt.split_once('=')
            && !rhs_raw.starts_with('=')
            && !lhs_raw.ends_with(['!', '<', '>', '+', '-', '*', '/'])
        {
            let lhs = lhs_raw.trim();
            let rhs = rhs_raw.trim();
            let indent = &line[..line.len() - line.trim_start().len()];

            let mut decl_parts = lhs.split_whitespace();
            if let (Some(decl_ty), Some(decl_name), None) =
                (decl_parts.next(), decl_parts.next(), decl_parts.next())
                && matches!(decl_ty, "vec2" | "vec3" | "vec4" | "float")
                && decl_name.bytes().all(is_ident_byte)
            {
                tracked_types.insert(decl_name.to_string(), decl_ty.to_string());
                if let Some(rhs_ty) = tracked_types.get(rhs)
                    && let Some(swizzle) = match (decl_ty, rhs_ty.as_str()) {
                        ("vec2", "vec4" | "vec3") => Some(".xy"),
                        ("vec3", "vec4") => Some(".xyz"),
                        ("float", "vec4" | "vec3" | "vec2") => Some(".x"),
                        _ => None,
                    }
                {
                    out.push_str(&format!(
                        "{indent}{decl_ty} {decl_name} = {rhs}{swizzle};\n"
                    ));
                    replaced = true;
                } else if matches!(decl_ty, "vec2" | "vec3")
                    && let Some(narrowed_rhs) =
                        narrow_wider_vars_in_vec_expr(rhs, decl_ty, &tracked_types)
                {
                    out.push_str(&format!(
                        "{indent}{decl_ty} {decl_name} = {narrowed_rhs};\n"
                    ));
                    replaced = true;
                } else if matches!(decl_ty, "vec2" | "vec3" | "vec4")
                    && !rhs.is_empty()
                    && rhs
                        .trim_start_matches(['+', '-'])
                        .trim_end_matches(['f', 'F'])
                        .parse::<f64>()
                        .is_ok()
                {
                    out.push_str(&format!(
                        "{indent}{decl_ty} {decl_name} = {decl_ty}({rhs});\n"
                    ));
                    replaced = true;
                }
            }

            if !replaced && let Some(rhs_ty) = tracked_types.get(rhs) {
                let lhs_swizzle_ty = if lhs.ends_with(".rgb") || lhs.ends_with(".xyz") {
                    Some("vec3")
                } else if lhs.ends_with(".rg") || lhs.ends_with(".xy") || lhs.ends_with(".zw") {
                    Some("vec2")
                } else {
                    tracked_types.get(lhs).map(String::as_str)
                };
                if let Some(lhs_ty) = lhs_swizzle_ty
                    && let Some(swizzle) = match (lhs_ty, rhs_ty.as_str()) {
                        ("vec2", "vec4" | "vec3") => Some(".xy"),
                        ("vec3", "vec4") => Some(".xyz"),
                        ("float", "vec4" | "vec3" | "vec2") => Some(".x"),
                        _ => None,
                    }
                {
                    out.push_str(&format!("{indent}{lhs} = {rhs}{swizzle};\n"));
                    replaced = true;
                }
            }
        }
        if !replaced {
            out.push_str(line);
            out.push('\n');
        }
    }
    return out;
}

fn narrow_wider_vars_in_vec_expr(
    rhs: &str,
    target_ty: &str,
    tracked_types: &BTreeMap<String, String>,
) -> Option<String> {
    let swizzle = match target_ty {
        "vec2" => ".xy",
        "vec3" => ".xyz",
        _ => return None,
    };
    if rhs.contains('(') || rhs.contains(')') {
        return None;
    }
    let bytes = rhs.as_bytes();
    let mut out = String::with_capacity(rhs.len() + 16);
    let mut i = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &rhs[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            let next_is_dot_or_index = i < bytes.len() && matches!(bytes[i], b'.' | b'[');
            out.push_str(ident);
            if !prev_is_dot
                && !next_is_dot_or_index
                && let Some(ty) = tracked_types.get(ident)
                && matches!(
                    (target_ty, ty.as_str()),
                    ("vec2", "vec4" | "vec3") | ("vec3", "vec4")
                )
            {
                out.push_str(swizzle);
                changed = true;
            }
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    return changed.then_some(out);
}

pub(super) fn rewrite_mutated_frag_varyings(
    src: &str,
    varying_types: &BTreeMap<String, String>,
) -> String {
    if varying_types.is_empty() {
        return src.to_string();
    }
    let mut mutated: Vec<String> = Vec::new();
    for line in src.lines() {
        let code = strip_line_comment(line).trim();
        if code.starts_with("layout(") || code.starts_with('#') {
            continue;
        }
        for stmt in code.split([';', '{', '}']) {
            let s = stmt.trim();
            let Some(eq_idx) = s.find('=') else {
                continue;
            };
            let after_eq = s.as_bytes().get(eq_idx + 1).copied();
            if after_eq == Some(b'=') {
                continue;
            }
            let before_eq = if eq_idx > 0 {
                s.as_bytes()[eq_idx - 1]
            } else {
                0
            };
            if matches!(before_eq, b'!' | b'<' | b'>') {
                continue;
            }
            let lhs = s[..eq_idx].trim_end_matches(['+', '-', '*', '/']).trim();
            let root = lhs.split(['.', '[']).next().unwrap_or("").trim();
            if varying_types.contains_key(root) && !mutated.iter().any(|m| m == root) {
                mutated.push(root.to_string());
            }
        }
    }
    if mutated.is_empty() {
        return src.to_string();
    }

    let mut init_stmts: Vec<String> = Vec::new();
    let mut out = String::with_capacity(src.len() + mutated.len() * 64);
    let mut skip_next_define: Option<String> = None;
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(ref target_name) = skip_next_define
            && trimmed.starts_with(&format!("#define {target_name} "))
        {
            skip_next_define = None;
            continue;
        }
        skip_next_define = None;

        let mut handled = false;
        if trimmed.starts_with("layout(") && trimmed.contains(" in ") && trimmed.ends_with(';') {
            for name in &mutated {
                let exact_tail = format!(" {name};");
                let adapted_tail = format!(" _we_var_{name};");
                if let Some(prefix) = trimmed.strip_suffix(&exact_tail) {
                    let ty = varying_types.get(name).map_or("vec4", String::as_str);
                    out.push_str(&format!("{prefix} _we_in_{name};\n{ty} {name};\n"));
                    init_stmts.push(format!("    {name} = _we_in_{name};\n"));
                    handled = true;
                    break;
                } else if trimmed.ends_with(&adapted_tail) {
                    let ty = varying_types.get(name).map_or("vec2", String::as_str);
                    let define = format!("#define {name} ");
                    let adapted = src
                        .lines()
                        .find_map(|l| l.trim().strip_prefix(&define))
                        .map_or_else(|| format!("_we_var_{name}"), ToString::to_string);
                    out.push_str(line);
                    out.push('\n');
                    out.push_str(&format!("{ty} {name};\n"));
                    init_stmts.push(format!("    {name} = {adapted};\n"));
                    skip_next_define = Some(name.clone());
                    handled = true;
                    break;
                }
            }
        }
        if !handled {
            out.push_str(line);
            out.push('\n');
        }
    }

    if init_stmts.is_empty() {
        return out;
    }

    let Some(main_pos) = out.find("void main") else {
        return out;
    };
    let Some(rel_brace) = out[main_pos..].find('{') else {
        return out;
    };
    let insert_at = main_pos + rel_brace + 1;
    let mut final_out = String::with_capacity(out.len() + init_stmts.len() * 32);
    final_out.push_str(&out[..insert_at]);
    final_out.push('\n');
    for stmt in &init_stmts {
        final_out.push_str(stmt);
    }
    final_out.push_str(&out[insert_at..]);
    return final_out;
}
