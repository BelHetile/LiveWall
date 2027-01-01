pub mod annotation;
pub mod emit;
pub mod preprocess;
pub mod types;

mod builtin;
mod parse;
mod token;

use std::collections::BTreeMap;

use crate::Error;
use crate::shader::emit::{Module, Stage};
use crate::shader::preprocess::Include;

pub struct Source<'a> {
    pub name: &'a str,
    pub vertex: &'a str,
    pub fragment: &'a str,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub vertex: Module,
    pub fragment: Module,
}

pub fn translate(source: &Source<'_>, defines: &BTreeMap<String, i64>, include: Include<'_>) -> Result<Program, Error> {
    let unit = |suffix: &str, text: &str| {
        let tokens = preprocess::run(&format!("{}.{suffix}", source.name), text, defines, include)?;
        return parse::run(tokens);
    };
    let vertex = emit::run(&unit("vert", source.vertex)?, Stage::Vertex, None)?;
    let fragment = emit::run(&unit("frag", source.fragment)?, Stage::Fragment, Some(&vertex.varyings))?;
    return Ok(Program { vertex, fragment });
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERTEX: &str = "
        uniform mat4 g_ModelViewProjectionMatrix;
        attribute vec3 a_Position;
        attribute vec2 a_TexCoord;
        varying vec4 v_TexCoord;
        varying vec2 v_Steps[2];
        void main() {
            gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
            v_TexCoord.xy = a_TexCoord;
            v_TexCoord.zw = a_TexCoord.yx * 2;
            for (int i = 0; i < 2; i++) v_Steps[i] = CAST2(i);
        }";

    fn check(module: &Module) {
        let parsed = naga::front::wgsl::parse_str(&module.code)
            .unwrap_or_else(|error| panic!("{}\n{}", error.emit_to_string(&module.code), module.code));
        let mut validator =
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty());
        if let Err(error) = validator.validate(&parsed) {
            panic!("{}\n{}", error.emit_to_string(&module.code), module.code);
        }
    }

    fn program(vertex: &str, fragment: &str, defines: &[(&str, i64)]) -> Result<Program, Error> {
        let defines = defines.iter().map(|(name, value)| ((*name).to_string(), *value)).collect();
        return translate(&Source { name: "test", vertex, fragment }, &defines, &|_| None);
    }

    fn fragment(body: &str) -> Module {
        let source = format!(
            "uniform sampler2D g_Texture0;\nuniform float g_Time;\nuniform float g_Bars[16];\nuniform mat4 g_M;\n\
             varying vec4 v_TexCoord;\nvarying vec2 v_Steps[2];\n{body}"
        );
        let program = program(VERTEX, &source, &[]).unwrap_or_else(|error| panic!("{error}"));
        check(&program.vertex);
        check(&program.fragment);
        return program.fragment;
    }

    #[test]
    fn each_nested_overload_is_selected_once() {
        emit::OVERLOAD_CALLS.with(|count| count.set(0));
        fragment(
            "float pick(float x){return x;} vec2 pick(vec2 x){return x;} void main(){float v=1.0;gl_FragColor=vec4(pick(pick(pick(v++))));}",
        );
        emit::OVERLOAD_CALLS.with(|count| assert_eq!(count.get(), 3));
    }

    #[test]
    fn seeded_valid_shader_sequences_translate_deterministically_with_linear_dispatch() {
        use std::fmt::Write as _;
        let seed = std::env::var("LIVEWALL_QA_SEED").map_or(478_273_u32, |s| s.parse().expect("u32 seed"));
        eprintln!("LIVEWALL_QA_SEED={seed}");
        let mut state = seed;
        for count in [8, 32, 96] {
            let mut source =
                String::from("float pick(float x){return x;} vec2 pick(vec2 x){return x;} void main(){float v=0.1;");
            for _ in 0..count {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                writeln!(source, "v=pick(v*0.{}+0.{});", (state >> 8) % 9 + 1, state % 9 + 1).unwrap();
            }
            source.push_str("gl_FragColor=vec4(v,v,v,1.0);}");
            let once = || {
                emit::OVERLOAD_CALLS.with(|n| n.set(0));
                let module = fragment(&source);
                emit::OVERLOAD_CALLS.with(|n| assert_eq!(n.get(), count, "seed={seed}, calls={count}"));
                assert!(module.code.len() <= 8192 + 96 * count, "seed={seed}, bytes={}", module.code.len());
                module.code
            };
            assert_eq!(once(), once(), "seed={seed}, calls={count}");
        }
    }

    #[test]
    fn projected_bounds_need_an_unmodified_quad_and_density_needs_uniform_pixels() {
        let flat = "uniform mat4 g_ModelViewProjectionMatrix; attribute vec3 a_Position; varying vec2 uv; void main(){gl_Position=mul(vec4(a_Position,1),g_ModelViewProjectionMatrix);uv=a_Position.xy;}";
        let color = "varying vec2 uv; void main(){gl_FragColor=vec4(1);}";
        let fixed = program(flat, color, &[]).expect("constant");
        assert!(fixed.vertex.projected_quad && fixed.fragment.uniform_pixels);
        let moved = flat.replace("vec4(a_Position,1)", "vec4(a_Position*2,1)");
        assert!(!program(&moved, color, &[]).expect("displaced").vertex.projected_quad);
        assert!(
            !program(flat, &color.replace("vec4(1)", "vec4(uv,0,1)"), &[]).expect("varying").fragment.uniform_pixels
        );
    }

    #[test]
    fn both_stages_agree_on_what_travels_between_them() {
        let module = fragment("void main() { gl_FragColor = vec4(v_TexCoord.xy, v_Steps[1]); }");
        let places: Vec<(u32, &str)> = module.varyings.iter().map(|slot| (slot.location, slot.name.as_str())).collect();
        assert_eq!(places, [(0, "v_TexCoord"), (1, "v_Steps")]);
        assert!(module.uniforms.is_empty() && module.textures.is_empty());
    }

    #[test]
    fn stages_may_disagree_on_the_size_of_a_varying() {
        let narrow = "varying vec2 v_TexCoord;\nvarying vec3 v_Nowhere;\n\
                      void main() { gl_FragColor = vec4(v_TexCoord, v_Nowhere.xy); }";
        let program = program(VERTEX, narrow, &[]).expect("program");
        check(&program.fragment);
    }

    #[test]
    fn values_convert_the_way_authors_expect() {
        fragment(
            "float wave(float x) { return sin(x); }
             void main() {
                vec4 color = texSample2D(g_Texture0, v_TexCoord);
                vec3 tint = color;
                float gray = dot(tint, vec4(1, 2, 3, 4));
                int count = 3.7;
                float half_ = 1 / 2.0 + count;
                tint *= gray * 2;
                tint = mix(tint, 1, g_Time > 1);
                if (gray) tint.xz = tint.zx + wave(v_TexCoord);
                bool lit = gray;
                gl_FragColor = vec4(tint, lit ? 1 : half_);
             }",
        );
    }

    #[test]
    fn values_can_be_changed_inside_expressions() {
        let module = fragment(
            "void main() {
                float a, b;
                a = b = 2.0;
                int i = 0;
                while (i++ < 4) { a += i; if (i == 2) continue; b -= a; }
                do { a *= 0.5; } while (a > 1.0);
                vec2 p = (a += 1.0) > 2.0 ? v_TexCoord.xy : vec2(b);
                gl_FragColor = vec4(p, a, b);
             }",
        );
        assert!(module.code.contains("continuing"));
    }

    #[test]
    fn parameters_can_return_values() {
        fragment(
            "void split(in vec4 c, out vec3 rgb, inout float a) { rgb = c.rgb; a *= c.a; if (a > 2.0) return; a = 1.0; }
             vec4 blur(sampler2D s, vec2 uv) { return texture2D(s, uv) + texSample2DLod(s, uv, 1); }
             void main() {
                vec4 result = vec4(0.0);
                split(blur(g_Texture0, v_TexCoord.xy), result.xyz, result.a);
                gl_FragColor = result;
             }",
        );
    }

    #[test]
    fn the_best_overload_is_called() {
        let module = fragment(
            "vec3 lift(vec3 v) { return v + 1.0; }
             float lift(float v) { return v - 1.0; }
             void main() { gl_FragColor = vec4(lift(v_TexCoord.xyz), lift(g_Time)); }",
        );
        assert!(module.code.contains("v - 1.0") || module.code.contains("- 1.0"));
    }

    #[test]
    fn arrays_constants_and_structs_work() {
        fragment(
            "const int COUNT = 2 * 2;
             const float weights[COUNT] = { 0.1, 0.2, 0.3, 0.4 };
             const vec2 taps[2] = vec2[2](vec2(0.0, 1.0), vec2(1.0));
             float total = 0.5;
             struct Light { vec3 color; float power; };
             float sum(float list[16]) { float s = 0; for (int i = 0; i < 16; ++i) s += list[i]; return s; }
             void main() {
                Light light;
                light.color = vec3(1.0, 0.5, 0.0);
                light.power = g_Bars[int(v_TexCoord.x * 15.0)] + sum(g_Bars);
                for (int i = 0; i < COUNT; i++) total += weights[i] * taps[i % 2].x;
                gl_FragColor = vec4(light.color * light.power, total);
             }",
        );
    }

    #[test]
    fn matrices_multiply_like_the_engine_does() {
        fragment(
            "void main() {
                mat3 turn = CAST3X3(g_M);
                mat2 small = mat2(1.0, 0.0, 0.0, 1.0);
                vec3 n = mul(v_TexCoord.xyz, turn);
                vec4 p = mul(vec4(n, 1.0), inverse(g_M));
                small *= 2.0;
                gl_FragColor = vec4(mul(p.xy, small), g_M[0][1], transpose(turn)[1].x);
             }",
        );
    }

    #[test]
    fn branches_follow_the_combos() {
        let source = "uniform sampler2D g_Texture0;\nvarying vec4 v_TexCoord;\nvoid main() {\n#if MASK\n\
                      gl_FragColor = texSample2D(g_Texture0, v_TexCoord.xy);\n#else\ngl_FragColor = vec4(1.0);\n#endif\n}";
        let plain = program(VERTEX, source, &[]).expect("plain").fragment;
        let masked = program(VERTEX, source, &[("MASK", 1)]).expect("masked").fragment;
        check(&masked);
        assert!(plain.textures.is_empty());
        assert_eq!(masked.textures, ["g_Texture0"]);
    }

    #[test]
    fn uniforms_report_where_they_live() {
        let module = fragment("void main() { gl_FragColor = vec4(g_Time + g_Bars[3]) * g_M; }");
        let places: Vec<(&str, usize)> =
            module.uniforms.iter().map(|uniform| (uniform.name.as_str(), uniform.offset)).collect();
        assert_eq!(places, [("g_Bars", 0), ("g_M", 256), ("g_Time", 320)]);
        assert_eq!(module.uniform_size, 336);
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |body: &str| program(VERTEX, body, &[]).map(|_| ()).expect_err("broken").to_string();
        assert!(error("void main() { gl_FragColor = vec4(missing); }").contains("missing"));
        assert!(error("void main() { gl_FragColor = nothing(1.0); }").contains("nothing"));
        assert!(error("float x;").contains("main"));
        assert!(error("void main() { mat3 m; vec3 v = m; }").contains("test.frag:1"));
    }
}
