use super::*;

#[test]
fn widens_vec2_to_vec3_with_zero_components() {
    let src = "#version 450\nlayout(location=0) in vec2 uv;\nlayout(location=0) out vec4 o;\nvoid main() {\n  vec3 c = uv;\n  o = vec4(c, 1.0);\n}\n";
    let fixed = legalize(src).expect("legalize vec2 to vec3 assignment");
    assert!(fixed.contains("vec3(uv, 0.0)"), "{fixed}");
}
