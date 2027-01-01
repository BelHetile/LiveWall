use super::*;

#[test]
fn translates_typical_we_vertex_and_fragment_shader_to_valid_wgsl() {
    let vert = r#"
// [COMBO] {"combo":"EXTRA_FX","default":0}
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;

void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;

    let frag = r#"
uniform sampler2D g_Texture0;
uniform float g_Brightness;
uniform float g_UserAlpha;
varying vec2 v_TexCoord;

void main() {
    vec4 c = texSample2D(g_Texture0, v_TexCoord);
    c.rgb = lerp(c.rgb, CAST3(saturate(g_Brightness)), smoothstep(0.5, 0.5, v_TexCoord.x));
    c.a *= g_UserAlpha;
    gl_FragColor = c;
}
"#;

    let combos = BTreeMap::new();
    let (vs, fs) = translate_we_shader_pair(vert, frag, &combos, |_| None)
        .expect("shader pair translates to valid WGSL");
    assert!(vs.wgsl.contains("@vertex"));
    assert_eq!(vs.bind_group, 0);
    assert_eq!(vs.uniforms.len(), 1);
    assert_eq!(vs.uniforms[0].offset, 0);
    assert_eq!(vs.uniforms[0].size, 64);
    assert_eq!(vs.uniform_buffer_size, 64);
    assert_eq!(vs.discovered_combos.get("EXTRA_FX"), Some(&0));

    assert!(fs.wgsl.contains("@fragment"));
    assert_eq!(fs.bind_group, 1);
    assert_eq!(fs.samplers.len(), 1);
    assert_eq!(fs.samplers[0].name, "g_Texture0");
    assert_eq!(fs.samplers[0].group, 1);
    assert_eq!(fs.uniforms.len(), 2);
    assert_eq!(fs.uniforms[0].offset, 0);
    assert_eq!(fs.uniforms[1].offset, 4);
    assert_eq!(
        vs.varying_locations.get("v_TexCoord"),
        fs.varying_locations.get("v_TexCoord")
    );
}

#[test]
fn renames_reserved_sample_keyword_and_handles_pow_and_require() {
    let frag = r#"
// [COMBO] {"combo":"USE_POW","default":1}
#include "helper.h"
#require LightingV1
uniform sampler2D g_Texture0;
uniform float g_Power;
varying vec2 v_TexCoord;

void main() {
    vec4 sample = texSample2D(g_Texture0, v_TexCoord);
#if USE_POW
    sample.rgb = pow(abs(sample.rgb), g_Power);
#endif
    gl_FragColor = helper_tint(sample);
}
"#;
    let helper = "vec4 helper_tint(vec4 c) { return c; }";
    let combos = BTreeMap::new();
    let fs = translate_we_shader(frag, WeShaderStage::Fragment, &combos, None, |inc| {
        return (inc == "helper.h").then(|| helper.to_string());
    })
    .expect("shader with sample keyword, pow(vec3, float), #include, and #require translates");
    assert!(fs.wgsl.contains("@fragment"));
}

#[test]
fn translates_hlsl_workshop_idioms_bool_mul_mix_vec4_truncation() {
    let frag = r#"
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
uniform float g_Strength;
varying vec2 v_TexCoord;

const mat3 ToneMat = mat3(
    vec3(0.59719, 0.35458, 0.04823),
    vec3(0.07600, 0.90834, 0.01566),
    vec3(0.02840, 0.13383, 0.83777)
);

vec3 ToneMap(vec3 c) {
    return saturate(mul(ToneMat, c));
}

void main() {
    float mask = texSample2D(g_Texture1, v_TexCoord);
    float depth = mask;
    depth *= (depth < 0.6) * 6.0;
    vec3 graded = mix(0.5, ToneMap(texSample2D(g_Texture0, v_TexCoord) * g_Strength), saturate(depth));
    gl_FragColor = vec4(graded, 1.0);
}
"#;
    let fs = translate_we_shader(
        frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("Workshop HLSL idioms translate cleanly to valid WGSL");
    assert!(fs.wgsl.contains("@fragment"));
}

#[test]
fn patches_uniform_scalar_arrays_to_vec4_for_wgsl_uniform_stride_compliance() {
    let frag = r#"
uniform sampler2D g_Texture0;
uniform float g_AudioSpectrum64Left[64];
uniform float g_AudioSpectrum64Right[64];
varying vec2 v_TexCoord;

void main() {
    int idx = int(clamp(v_TexCoord.x * 63.0, 0.0, 63.0));
    float amp = (g_AudioSpectrum64Left[idx] + g_AudioSpectrum64Right[idx]) * 0.5;
    vec4 base = texSample2D(g_Texture0, v_TexCoord);
    gl_FragColor = vec4(base.rgb + vec3(amp), 1.0);
}
"#;
    let fs = translate_we_shader(
        frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("audio spectrum shader translates cleanly");
    assert!(
        fs.wgsl
            .contains("g_AudioSpectrum64Left: array<vec4<f32>, 64>"),
        "expected vec4 uniform array in WGSL:\n{}",
        fs.wgsl
    );
    assert!(
        fs.wgsl.contains("].x"),
        "expected .x swizzle on uniform array read in WGSL:\n{}",
        fs.wgsl
    );
}

#[test]
fn resolves_sampler_define_aliases_unpacks_audio_array_args_and_rewrites_uint_modulo() {
    let frag_alias = r#"
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
#define g_NormalMapSampler g_Texture1
varying vec2 v_TexCoord;
void main() {
    vec4 a = texSample2D(g_Texture0, v_TexCoord);
    vec4 n = texSample2D(g_NormalMapSampler, v_TexCoord);
    gl_FragColor = vec4(a.rgb * n.rgb, 1.0);
}
"#;
    let fs_alias = translate_we_shader(
        frag_alias,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("sampler #define alias translates cleanly");
    assert!(fs_alias.wgsl.contains("@fragment"));

    let vert_audio = r#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform float g_AudioSpectrum16Left[16];
uniform float g_AudioSpectrum16Right[16];
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying float v_Pulse;
float CreateAudioResponse(float l[16], float r[16]) {
    return (l[0] + r[0]) * 0.5;
}
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_Pulse = CreateAudioResponse(g_AudioSpectrum16Left, g_AudioSpectrum16Right);
}
"#;
    let vs_audio = translate_we_shader(
        vert_audio,
        WeShaderStage::Vertex,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("audio array passed to helper function translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&vs_audio.wgsl).is_ok(),
        "unpacked audio WGSL must parse cleanly:\n{}",
        vs_audio.wgsl
    );

    let frag_mod = r#"
#define RESOLUTION 16
uniform float g_AudioSpectrum16Left[16];
varying vec2 v_TexCoord;
void main() {
    float frequency = floor(v_TexCoord.x * 16.0);
    uint barFreq1 = frequency % RESOLUTION;
    uint barFreq2 = (barFreq1 + 1) % RESOLUTION;
    float v = (g_AudioSpectrum16Left[barFreq1] + g_AudioSpectrum16Left[barFreq2]) * 0.5;
    gl_FragColor = vec4(vec3(v), 1.0);
}
"#;
    let fs_mod = translate_we_shader(
        frag_mod,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("HLSL uint modulo translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_mod.wgsl).is_ok(),
        "uint modulo WGSL must parse cleanly:\n{}",
        fs_mod.wgsl
    );

    let part_vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec3 g_Color1; // {"material":"color1","default":"1 1 1"}
uniform vec3 g_Color2; // {"material":"color2","default":"0 0 1"}
attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
attribute vec4 a_Color;
attribute vec2 a_TexCoordC2;
varying vec2 v_TexCoord;
varying vec4 v_Color;
varying float v_Blur;
void main() {
    v_Blur = smoothstep(-1.0, 1.0, a_Position.z);
    v_TexCoord = a_TexCoordVec4.xy;
    v_Color = vec4(mix(g_Color1, g_Color2, a_Color.r), a_Color.a * 0.5);
    gl_Position = mul(vec4(a_Position + vec3(a_TexCoordC2, 0.0), 1.0), g_ModelViewProjectionMatrix);
}
"#;
    let part_frag = r#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
varying vec4 v_Color;
varying float v_Blur;
void main() {
    float a = texSample2D(g_Texture0, v_TexCoord).r;
    float blur = v_Blur * 0.4;
    a = smoothstep(0.4 - blur, 0.5 + blur, a);
    gl_FragColor = v_Color * a;
}
"#;
    let (pvs, pfs) = translate_we_shader_pair(part_vert, part_frag, &BTreeMap::new(), |_| None)
        .expect("custom particle shader pair translates cleanly");
    assert!(pvs.wgsl.contains("@location(5)"));
    assert!(pvs.wgsl.contains("@location(7)"));
    assert!(pvs.wgsl.contains("@location(8)"));
    assert!(pfs.wgsl.contains("@fragment"));

    let narrow_vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec4 v_TexCoord;
varying vec2 v_NoiseCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = vec4(a_TexCoord, 0.0, 0.0);
    v_NoiseCoord = v_TexCoord;
}
"#;
    let vs_narrow = translate_we_shader(
        narrow_vert,
        WeShaderStage::Vertex,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("HLSL vec2 = vec4 narrowing varying assignment translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&vs_narrow.wgsl).is_ok(),
        "narrowing varying WGSL must parse cleanly:\n{}",
        vs_narrow.wgsl
    );

    let float_idx_frag = r#"
uniform float g_AudioSpectrum32Left[32];
varying vec2 v_TexCoord;
void main() {
#if AUDIOSAMPLES == 16
    float v = 0.0;
#elif AUDIOSAMPLES == 32;
    float i = floor(v_TexCoord.x * 32.0);
    float v = g_AudioSpectrum32Left[i];
#endif
    gl_FragColor = vec4(vec3(v), 1.0);
}
"#;
    let mut combos = BTreeMap::new();
    combos.insert("AUDIOSAMPLES".to_string(), 32);
    let fs_fidx = translate_we_shader(
        float_idx_frag,
        WeShaderStage::Fragment,
        &combos,
        None,
        |_| None,
    )
    .expect("float array subscript + #elif semicolon translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_fidx.wgsl).is_ok(),
        "float subscript WGSL must parse cleanly:\n{}",
        fs_fidx.wgsl
    );

    let fxaa_frag = r#"
uniform sampler2D g_Texture0;
uniform float u_spanMax;
varying vec4 v_TexCoord;
void main() {
    float mask = texSample2D(g_Texture0, v_TexCoord - vec2(0.0, v_TexCoord.w)).r;
    float span = CAST2(mask * u_spanMax);
    gl_FragColor = vec4(vec3(span), 1.0);
}
"#;
    let fs_fxaa = translate_we_shader(
        fxaa_frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("FXAA vec4 UV narrowing + float = CAST2(...) translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_fxaa.wgsl).is_ok(),
        "FXAA WGSL must parse cleanly:\n{}",
        fs_fxaa.wgsl
    );

    let hlsl_alias_frag = r#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
static const float GAIN = 1.25;
void main() {
    float2 uv = v_TexCoord;
    half3 tint = half3(1.0, 0.9, 0.8);
    float4 col = texSample2D(g_Texture0, uv);
    gl_FragColor = float4(col.rgb * tint * GAIN, col.a);
}
"#;
    let fs_alias = translate_we_shader(
        hlsl_alias_frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("HLSL floatN/halfN aliases + static const translate cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_alias.wgsl).is_ok(),
        "HLSL alias WGSL must parse cleanly:\n{}",
        fs_alias.wgsl
    );

    let int_bool_frag = r#"
varying vec2 v_TexCoord;
void main() {
    bool isLeft = v_TexCoord.x < 0.5;
    int bar = step(v_TexCoord.y, 0.5);
    bar *= isLeft;
    gl_FragColor = vec4(vec3(float(bar)), 1.0);
}
"#;
    let fs_ib = translate_we_shader(
        int_bool_frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("HLSL int=step() + int*=bool translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_ib.wgsl).is_ok(),
        "int=step() + int*=bool WGSL must parse cleanly:\n{}",
        fs_ib.wgsl
    );
}

#[test]
fn frame_alpha_output_mode_wraps_main_with_early_return() {
    let frag = r#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
    vec4 col = texSample2D(g_Texture0, v_TexCoord);
    if (col.a < 0.01) {
        gl_FragColor = vec4(1.0, 0.8, 0.0, 0.0);
        return;
    }
    gl_FragColor = col;
}
"#;
    let mut combos = BTreeMap::new();
    combos.insert("FRAME_ALPHA_OUTPUT_MODE".to_string(), 1);
    let fs_premul = translate_we_shader(frag, WeShaderStage::Fragment, &combos, None, |_| None)
        .expect("FRAME_ALPHA_OUTPUT_MODE=1 translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_premul.wgsl).is_ok(),
        "Mode 1 WGSL must parse cleanly:\n{}",
        fs_premul.wgsl
    );
    assert!(
        fs_premul.wgsl.contains("_we_orig_main"),
        "Mode 1 should wrap original main so early returns still weight RGB by alpha:\n{}",
        fs_premul.wgsl
    );

    combos.insert("FRAME_ALPHA_OUTPUT_MODE".to_string(), 2);
    let fs_darken = translate_we_shader(frag, WeShaderStage::Fragment, &combos, None, |_| None)
        .expect("FRAME_ALPHA_OUTPUT_MODE=2 translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_darken.wgsl).is_ok(),
        "Mode 2 WGSL must parse cleanly:\n{}",
        fs_darken.wgsl
    );
    assert!(
        fs_darken.wgsl.contains("_we_orig_main") && fs_darken.wgsl.contains("mix("),
        "Mode 2 should wrap original main with mix(1.0, rgb, a):\n{}",
        fs_darken.wgsl
    );
}

#[test]
fn translates_issue7_workshop_hlsl_patterns() {
    let runtime_const_frag = r#"
uniform sampler2D g_Texture0;
uniform float u_Feather;
varying vec2 v_TexCoord;
const float FEATHER = u_Feather * 0.5;
void main() {
    vec4 col = texSample2D(g_Texture0, v_TexCoord);
    gl_FragColor = vec4(col.rgb * FEATHER, col.a);
}
"#;
    let fs_const = translate_we_shader(
        runtime_const_frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("global runtime const referencing uniform translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_const.wgsl).is_ok(),
        "runtime const WGSL must parse cleanly:\n{}",
        fs_const.wgsl
    );

    let scalar_ternary_frag = r#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
    vec4 a = texSample2D(g_Texture0, v_TexCoord);
    vec4 b = vec4(0.0, 0.0, 0.0, 1.0);
    float outside = step(0.5, v_TexCoord.x);
    vec4 final = outside ? a : b;
    gl_FragColor = final;
}
"#;
    let fs_tern = translate_we_shader(
        scalar_ternary_frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("HLSL scalar ternary condition translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_tern.wgsl).is_ok(),
        "scalar ternary WGSL must parse cleanly:\n{}",
        fs_tern.wgsl
    );

    let mutated_varying_frag = r#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
    v_TexCoord.y += 0.1;
    v_TexCoord.x = fract(v_TexCoord.x);
    gl_FragColor = texSample2D(g_Texture0, v_TexCoord);
}
"#;
    let fs_mut = translate_we_shader(
        mutated_varying_frag,
        WeShaderStage::Fragment,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("mutated fragment varying translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&fs_mut.wgsl).is_ok(),
        "mutated fragment varying WGSL must parse cleanly:\n{}",
        fs_mut.wgsl
    );

    let narrow_local_vert = r#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec2 g_CursorScale;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    vec4 transformedCursorPosition = vec4(a_Position, 1.0);
    vec2 da = transformedCursorPosition * g_CursorScale * 0.001;
    v_TexCoord = a_TexCoord + da;
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
}
"#;
    let vs_narrow_local = translate_we_shader(
        narrow_local_vert,
        WeShaderStage::Vertex,
        &BTreeMap::new(),
        None,
        |_| None,
    )
    .expect("local vec4 narrowed inside vec2 expression translates cleanly");
    assert!(
        naga::front::wgsl::parse_str(&vs_narrow_local.wgsl).is_ok(),
        "local vec4 narrowing WGSL must parse cleanly:\n{}",
        vs_narrow_local.wgsl
    );
}

fn frag(src: &str) -> Result<TranslatedShader, ShaderTranslateError> {
    return translate_we_shader(src, WeShaderStage::Fragment, &BTreeMap::new(), None, |_| {
        return None;
    });
}

#[test]
fn retries_hlsl_implicit_conversions() {
    let cases = [
        "uniform vec2 g_P;\nuniform sampler2D g_Texture0;\nvarying vec4 v_T;\nvoid main() {\n float p = g_P * 0.5;\n vec4 t = texSample2D(g_Texture0, v_T.xy - (0.1 * v_T + p));\n vec3 c = vec4(t.r, t.g, t.b, 0.1);\n gl_FragColor = vec4(c, 1.0);\n}",
        "varying vec2 v_T;\nfloat f(float a) { if (a > 1.0) { return 0; } return a; }\nvoid main() {\n vec2 r = 0.0, q = 1;\n float c[2], k;\n k = f(v_T.x);\n c[0] = k; c[1] = 0;\n gl_FragColor = vec4(r + q, c[0], c[1]);\n}",
        "uniform float g_A[16];\nvarying vec2 v_T;\nvoid main() {\n float a[] = g_A;\n int bar = int(step(1 - v_T.y, a[3]));\n bar *= step(v_T.x, 0.5);\n gl_FragColor = vec4(bar);\n}",
        "varying vec4 v_T;\nvoid main() {\n vec3 m = mix(v_T, v_T.xyz, step(0, v_T.x));\n m *= mul(2, v_T.y);\n gl_FragColor = vec4(max(m, v_T), 1);\n}",
    ];
    for src in cases {
        if let Err(err) = frag(src) {
            panic!("{err}\n{src}");
        }
    }
}

#[test]
fn retry_keeps_original_error_for_broken_shaders() {
    assert!(frag("void main() { gl_FragColor = undefined_fn(1.0); }").is_err());
}

#[test]
fn directives_without_space_are_evaluated() {
    let src = "#define A 1\nvoid main() {\n#if(A == 1)\n gl_FragColor = vec4(1.0);\n#else\n broken\n#endif\n}";
    assert!(frag(src).is_ok());
}

#[test]
fn packs_varyings_beyond_the_register_limit() {
    let vert = "uniform mat4 g_M;\nattribute vec3 a_Position;\nattribute vec2 a_TexCoord;\nvarying vec2 v_T;\nvarying vec2 v_K[49];\nvoid main() {\n gl_Position = mul(vec4(a_Position, 1.0), g_M);\n v_T = a_TexCoord;\n for (int i = 0; i < 49; i++) { v_K[i] = a_TexCoord + float(i); }\n}";
    let frag = "varying vec2 v_T;\nvarying vec2 v_K[49];\nvoid main() {\n vec2 s = v_T;\n for (int i = 0; i < 49; i++) { s += v_K[i]; }\n gl_FragColor = vec4(s, 0.0, 1.0);\n}";
    let (vs, fs) = translate_we_shader_pair(vert, frag, &BTreeMap::new(), |_| None)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(vs.wgsl.contains("@location(25)") && !vs.wgsl.contains("@location(26)"));
    assert!(fs.wgsl.contains("@location(25)") && !fs.wgsl.contains("@location(26)"));
}

#[test]
fn widens_vertex_outputs_narrower_than_the_fragment_input() {
    let vert = "attribute vec3 a_Position;\nvarying vec2 v_T;\nvoid main() {\n gl_Position = vec4(a_Position, 1.0);\n v_T = a_Position.xy;\n}";
    let frag = "varying vec4 v_T;\nvoid main() { v_T.x += 0.5; gl_FragColor = v_T; }";
    let (_, fs) = translate_we_shader_pair(vert, frag, &BTreeMap::new(), |_| None)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(fs.wgsl.contains("vec2<f32>"));
}
