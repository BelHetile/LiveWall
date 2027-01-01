use super::ReflectedUniform;
use super::glsl::is_ident_byte;

pub(super) fn has_bare_array_identifier(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let needle = ident.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let prev_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let after = i + needle.len();
            let next_ok = after == bytes.len() || !is_ident_byte(bytes[after]);
            if prev_ok && next_ok {
                let mut k = after;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k >= bytes.len() || bytes[k] != b'[' {
                    return true;
                }
            }
            i = after;
            continue;
        }
        i += 1;
    }
    return false;
}

pub(super) fn inject_scalar_array_unpack_in_main(
    src: &str,
    arrays: &[(String, String, usize)],
) -> String {
    let Some(main_pos) = src.find("void main") else {
        return src.to_string();
    };
    let Some(rel_brace) = src[main_pos..].find('{') else {
        return src.to_string();
    };
    let insert_at = main_pos + rel_brace + 1;
    let mut init_code = String::new();
    init_code.push('\n');
    for (idx, (name, _, len)) in arrays.iter().enumerate() {
        init_code.push_str(&format!(
            "    for (int _we_ai{idx} = 0; _we_ai{idx} < {len}; ++_we_ai{idx}) {{ {name}[_we_ai{idx}] = _we_ubo_{name}[_we_ai{idx}]; }}\n"
        ));
    }
    let mut out = String::with_capacity(src.len() + init_code.len());
    out.push_str(&src[..insert_at]);
    out.push_str(&init_code);
    out.push_str(&src[insert_at..]);
    return out;
}

pub(super) fn patch_wgsl_uniform_scalar_arrays(
    wgsl: &str,
    uniforms: &[ReflectedUniform],
) -> String {
    let mut scalar_arrays: Vec<(String, &str, &str)> = Vec::new();
    for u in uniforms {
        if u.array_suffix.is_none() {
            continue;
        }
        let info = match u.glsl_type.as_str() {
            "float" => Some(("f32", "vec4<f32>", ".x")),
            "int" => Some(("i32", "vec4<i32>", ".x")),
            "uint" => Some(("u32", "vec4<u32>", ".x")),
            "vec2" => Some(("vec2<f32>", "vec4<f32>", ".xy")),
            _ => None,
        };
        if let Some((from_ty, _to_ty, swizzle)) = info {
            scalar_arrays.push((u.name.clone(), from_ty, swizzle));
            scalar_arrays.push((format!("_we_ubo_{}", u.name), from_ty, swizzle));
        }
    }
    if scalar_arrays.is_empty() {
        return wgsl.to_string();
    }

    let mut uniform_var = String::from("global");
    for line in wgsl.lines() {
        if let Some(after) = line.split("var<uniform>").nth(1)
            && let Some(colon) = after.find(':')
        {
            let rest = after[colon + 1..].trim();
            if rest.starts_with("_WeUniforms") {
                uniform_var = after[..colon].trim().to_string();
                break;
            }
        }
    }

    let mut out = wgsl.to_string();
    for (name, from_ty, swizzle) in scalar_arrays {
        let to_ty = match from_ty {
            "i32" => "vec4<i32>",
            "u32" => "vec4<u32>",
            _ => "vec4<f32>",
        };
        if let Some(struct_start) = out.find("struct _WeUniforms")
            && let Some(rel_end) = out[struct_start..].find('}')
        {
            let struct_end = struct_start + rel_end;
            let decl_needle = format!(" {name}: array<{from_ty},");
            let decl_repl = format!(" {name}: array<{to_ty},");
            let patched_struct = out[struct_start..struct_end].replace(&decl_needle, &decl_repl);
            out.replace_range(struct_start..struct_end, &patched_struct);
        }

        let access_needle = format!("{uniform_var}.{name}[");
        let mut patched = String::with_capacity(out.len() + 64);
        let bytes = out.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if out[i..].starts_with(&access_needle) {
                let bracket_start = i + access_needle.len() - 1;
                let mut depth = 0usize;
                let mut j = bracket_start;
                while j < bytes.len() {
                    match bytes[j] {
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b']' {
                    patched.push_str(&out[i..=j]);
                    patched.push_str(swizzle);
                    i = j + 1;
                    continue;
                }
            }
            let ch = out[i..].chars().next().unwrap();
            patched.push(ch);
            i += ch.len_utf8();
        }
        out = patched;
    }
    return out;
}
