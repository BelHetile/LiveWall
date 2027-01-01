use std::cell::Cell;
use std::collections::BTreeMap;

use serde_json::Value;

use super::SceneRenderer;
use super::composite::insert_composite_sources;
use super::effects::is_fullscreen_compose_object;
use super::image_layer::extra_submeshes;
use super::math::Mat4;
use super::mesh::{index_bytes, mesh_vertices};
use super::pass::{
    alpha_output_mode_for_blending, apply_user_shader_values, effective_we_blending,
};
use super::quality::{ColorAdjustments, SceneQualityConfig};
use super::shadow::{SHADOW_TILE_DIM, create_shadow_map_pass};
use super::ssao::create_ssao_pass;
use super::textures::SpriteSheetAnim;
use super::transforms::default_object_origin;
use super::values::object_parallax_depth;
use crate::audio::SoundPlaybackMode;
use crate::doc::{SceneDocument, SceneObject};
use crate::format::{MdlFile, MdlSubmesh, MdlVertex, build_synthetic_tex_v3};
use crate::package::stored;
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::we_shader::translate_we_shader_pair;

fn mean_difference(a: &[u8], b: &[u8]) -> f64 {
    let sum: f64 = a
        .chunks(4)
        .zip(b.chunks(4))
        .flat_map(|(a, b)| a.iter().zip(b).take(3))
        .map(|(a, b)| f64::from(a.abs_diff(*b)))
        .sum();
    return sum / (a.len() / 4 * 3) as f64;
}

#[test]
fn headless_scene_renderer_composites_layered_pkg_scene_accurately() {
    let gpu = GpuContext::new().expect("headless GPU context");

    let green_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let red_tex = build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[200, 0, 0, 255].repeat(16));

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            {
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64",
                "scale": "1 1 1",
                "alpha": 1.0
            },
            {
                "id": 2,
                "name": "FG",
                "image": "models/fg.json",
                "origin": "32 32 0",
                "size": "32 32",
                "scale": "1 1 1",
                "alpha": 0.5
            }
        ]
    }"#;
    let bg_model = br#"{"material":"materials/bg.json"}"#;
    let fg_model = br#"{"material":"materials/fg.json"}"#;
    let bg_mat = br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#;
    let fg_mat =
        br#"{"passes":[{"shader":"fallback_test","blending":"translucent","textures":["fg"]}]}"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/bg.json", bg_model),
        ("models/fg.json", fg_model),
        ("materials/bg.json", bg_mat),
        ("materials/fg.json", fg_mat),
        ("materials/bg.tex", &green_tex),
        ("materials/fg.tex", &red_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let mut renderer = SceneRenderer::load(&gpu, &assets, wgpu::TextureFormat::Rgba8Unorm)
        .expect("load synthetic scene");
    assert_eq!(renderer.report().rendered_layers, 2);

    let rgba = renderer
        .render_to_rgba(&gpu, 64, 64, 0.0, None)
        .expect("render offscreen RGBA");
    assert_eq!(rgba.len(), 64 * 64 * 4);

    let corner_idx = (2 * 64 + 2) * 4;
    assert!(rgba[corner_idx] < 5);
    assert!((rgba[corner_idx + 1] as i32 - 200).abs() <= 2);
    assert!(rgba[corner_idx + 2] < 5);

    let center_idx = (32 * 64 + 32) * 4;
    assert!((rgba[center_idx] as i32 - 100).abs() <= 3);
    assert!((rgba[center_idx + 1] as i32 - 100).abs() <= 3);
    assert!(rgba[center_idx + 2] < 5);
}

#[test]
fn script_on_a_group_draws_moves_and_reorders_a_shape() {
    let gpu = GpuContext::new().expect("headless GPU context");
    let green_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let red_tex = build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[200, 0, 0, 255].repeat(16));
    let script = r#"
        const material = engine.registerAsset('materials/fg.json');
        let mesh, layer, frame = 0;
        const square = (x) => new Float32Array([
            x - 8, -8, 0, 0, 1, x + 8, -8, 0, 1, 1, x + 8, 8, 0, 1, 0,
            x - 8, -8, 0, 0, 1, x + 8, 8, 0, 1, 0, x - 8, 8, 0, 0, 0,
        ]);
        export function update(value) {
            frame++;
            if (frame == 1) {
                mesh = thisScene.createModelData({ shapes: [{
                    vertexBuffer: square(0),
                    vertexFormat: [IModelData.POSITION, IModelData.UV],
                    material,
                    isVertexBufferDynamic: true,
                }] });
                layer = thisScene.createLayer({ name: 'shape', model: mesh });
                layer.setParent(thisLayer);
            }
            if (frame == 2) mesh.applyData({ vertexBuffer: square(-20) });
            if (frame == 3) thisScene.sortLayer(layer, 0);
            return value;
        }
    "#;
    let scene_json = serde_json::json!({
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            { "id": 1, "name": "BG", "image": "models/bg.json", "origin": "32 32 0", "size": "64 64" },
            {
                "id": 2,
                "name": "Group",
                "origin": "32 32 0",
                "angles": { "script": script, "value": "0 0 0" }
            }
        ]
    })
    .to_string();
    let pkg = stored(&[
        ("scene.json", scene_json.as_bytes()),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
        ),
        (
            "materials/fg.json",
            br#"{"passes":[{"shader":"fallback_test","cullmode":"nocull","depthtest":"disabled","textures":["fg"]}]}"#,
        ),
        ("materials/bg.tex", &green_tex),
        ("materials/fg.tex", &red_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load(&gpu, &assets, wgpu::TextureFormat::Rgba8Unorm)
        .expect("load scripted scene");
    let mut reds = |time: f32| {
        let rgba = renderer.render_to_rgba(&gpu, 64, 64, time, None).unwrap();
        return [12, 32].map(|x| rgba[(32 * 64 + x) * 4] > 150);
    };
    assert_eq!(reds(0.1), [false, true]);
    assert_eq!(reds(0.2), [true, false]);
    assert_eq!(reds(0.3), [false, false]);
}

#[test]
fn scripted_transform_of_an_unrendered_parent_moves_its_child() {
    let gpu = GpuContext::new().expect("headless GPU context");
    let green_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let red_tex = build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[200, 0, 0, 255].repeat(16));
    let script = r#"
        let frame = 0;
        export function update(value) {
            frame++;
            const group = thisScene.getLayer('Group');
            if (group) {
                group.origin = { x: frame >= 2 ? 16 : 48, y: 32, z: 0 };
                if (frame >= 3) group.scale = { x: 0.25, y: 0.25, z: 1 };
            }
            return value;
        }
    "#;
    let scene_json = serde_json::json!({
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            { "id": 1, "name": "BG", "image": "models/bg.json", "origin": "32 32 0", "size": "64 64" },
            { "id": 2, "name": "Group", "origin": "48 32 0", "scale": "1 1 1", "angles": "0 0 0" },
            {
                "id": 3,
                "name": "FG",
                "parent": 2,
                "image": "models/fg.json",
                "origin": "0 0 0",
                "size": "16 16"
            },
            {
                "id": 4,
                "name": "Driver",
                "origin": { "script": script, "value": "0 0 0" }
            }
        ]
    })
    .to_string();
    let pkg = stored(&[
        ("scene.json", scene_json.as_bytes()),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        ("models/fg.json", br#"{"material":"materials/fg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
        ),
        (
            "materials/fg.json",
            br#"{"passes":[{"shader":"fallback_test","cullmode":"nocull","depthtest":"disabled","textures":["fg"]}]}"#,
        ),
        ("materials/bg.tex", &green_tex),
        ("materials/fg.tex", &red_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load(&gpu, &assets, wgpu::TextureFormat::Rgba8Unorm)
        .expect("load scripted parent scene");
    let mut reds = |time: f32, xs: [usize; 2]| {
        let rgba = renderer
            .render_to_rgba(&gpu, 64, 64, time, None)
            .expect("render");
        return xs.map(|x| rgba[(32 * 64 + x) * 4] > 150);
    };
    assert_eq!(reds(0.1, [12, 48]), [false, true]);
    assert_eq!(reds(0.2, [12, 48]), [true, false]);
    assert_eq!(reds(0.3, [12, 16]), [false, true]);
}

#[test]
fn mesh_vertices_follow_their_format() {
    let raw = [1.0, 2.0, 3.0, 0.5, 1.0, 0.1, 0.2, 0.3, 0.4, 9.0];
    let vertices = mesh_vertices(&raw, "position,uv,color", [0.5, 1.0]);
    assert_eq!(vertices.len(), 1);
    assert_eq!(vertices[0].pos, [1.0, 2.0, 3.0]);
    assert_eq!(vertices[0].uv, [0.25, 1.0]);
    assert_eq!(vertices[0].color, [0.1, 0.2, 0.3, 0.4]);
    assert_eq!(vertices[0].normal, [0.0, 0.0, 1.0]);
}

#[test]
fn multi_pass_effect_graph_animates_over_time_with_fbo_ping_pong() {
    let gpu = GpuContext::new().expect("headless GPU context");

    let gray_tex = build_synthetic_tex_v3(
        0,
        0,
        4,
        4,
        4,
        4,
        -1,
        false,
        &[100, 100, 100, 255].repeat(16),
    );

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "AnimatedLayer",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64",
            "effects": [{
                "file": "effects/pulse_test/effect.json",
                "visible": true,
                "passes": [{ "constantshadervalues": { "boost": 0.5 } }, {}]
            }]
        }]
    }"#;
    let effect_json = br#"{
        "passes": [
            {
                "material": "materials/effects/p0.json",
                "target": "_rt_Half",
                "bind": [{ "name": "previous", "index": 0 }]
            },
            {
                "material": "materials/effects/p1.json",
                "bind": [
                    { "name": "_rt_Half", "index": 0 },
                    { "name": "previous", "index": 1 }
                ]
            }
        ],
        "fbos": [{ "name": "_rt_Half", "scale": 2 }]
    }"#;
    let p0_mat = br#"{"passes":[{"shader":"effects/p0"}]}"#;
    let p1_mat = br#"{"passes":[{"shader":"effects/p1"}]}"#;
    let p0_vert = br#"
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = vec4(a_Position, 1.0);
v_TexCoord = a_TexCoord;
}
"#;
    let p0_frag = br#"
uniform sampler2D g_Texture0;
uniform float g_Time;
uniform float g_Boost; // {"material":"boost","default":0.2}
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
c.r = saturate(c.r + g_Boost * abs(sin(g_Time)));
gl_FragColor = c;
}
"#;
    let p1_vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
}
"#;
    let p1_frag = br#"
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
varying vec2 v_TexCoord;
void main() {
vec4 fx = texSample2D(g_Texture0, v_TexCoord);
vec4 orig = texSample2D(g_Texture1, v_TexCoord);
gl_FragColor = mix(orig, fx, 1.0);
}
"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
        ),
        ("materials/bg.tex", &gray_tex),
        ("effects/pulse_test/effect.json", effect_json),
        ("materials/effects/p0.json", p0_mat),
        ("materials/effects/p1.json", p1_mat),
        ("shaders/effects/p0.vert", p0_vert),
        ("shaders/effects/p0.frag", p0_frag),
        ("shaders/effects/p1.vert", p1_vert),
        ("shaders/effects/p1.frag", p1_frag),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load animated scene");
    assert_eq!(renderer.report().effects_loaded, 1);
    assert_eq!(renderer.report().effect_passes_compiled, 2);

    let frame_t0 = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let frame_t1 = renderer
        .render_to_rgba(&gpu, 64, 64, std::f32::consts::FRAC_PI_2, None)
        .unwrap();

    let center = (32 * 64 + 32) * 4;
    assert!((frame_t0[center] as i32 - 100).abs() <= 3);
    assert!(frame_t1[center] > 215);

    let diff = mean_difference(&frame_t0, &frame_t1);
    assert!(diff > 30.0);
}

#[test]
fn particle_system_emits_and_moves_over_time_with_r8_swizzle() {
    let gpu = GpuContext::new().expect("headless GPU context");

    let r8_tex = build_synthetic_tex_v3(9, 0, 4, 4, 4, 4, -1, false, &[255u8; 16]);

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 10,
            "name": "SnowTest",
            "particle": "particles/snow.json",
            "origin": "32 32 0",
            "scale": "1 1 1",
            "visible": true
        }]
    }"#;
    let particle_json = br#"{
        "material": "materials/particle/snow.json",
        "maxcount": 32,
        "starttime": 0,
        "emitter": [{
            "name": "boxrandom",
            "origin": "0 0 0",
            "distancemin": "0 0 0",
            "distancemax": "12 12 0",
            "rate": 0,
            "instantaneous": 16
        }],
        "initializer": [
            { "name": "lifetimerandom", "min": 5.0, "max": 6.0 },
            { "name": "sizerandom", "min": 8.0, "max": 8.0 },
            { "name": "velocityrandom", "min": "12 -10 0", "max": "16 -12 0" }
        ],
        "operator": [
            { "name": "movement", "drag": 0.0, "gravity": "0 0 0" }
        ],
        "renderer": [{ "name": "sprite" }]
    }"#;
    let particle_mat = br#"{
        "passes": [{
            "blending": "additive",
            "textures": ["particle/snow"]
        }]
    }"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("particles/snow.json", particle_json),
        ("materials/particle/snow.json", particle_mat),
        ("materials/particle/snow.tex", &r8_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load particle scene");
    assert_eq!(renderer.report().particles_loaded, 1);

    let frame_t0 = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let frame_t1 = renderer.render_to_rgba(&gpu, 64, 64, 1.0, None).unwrap();

    let mut bright_white_pixels = 0usize;
    for px in frame_t0.as_chunks::<4>().0 {
        if px[0] > 100 {
            assert!(
                (px[0] as i32 - px[1] as i32).abs() <= 2
                    && (px[0] as i32 - px[2] as i32).abs() <= 2,
                "expected neutral white from R8 particle swizzle, got RGBA={px:?}"
            );
            bright_white_pixels += 1;
        }
    }
    assert!(
        bright_white_pixels >= 16,
        "expected visible emitted particles at t=0, got {bright_white_pixels} lit pixels"
    );

    let diff = mean_difference(&frame_t0, &frame_t1);
    assert!(
        diff > 1.0,
        "expected particle motion between t=0 and t=1, got mae={diff}"
    );
}

#[test]
fn puppet_mesh_assembles_atlas_and_animates_via_gpu_skinning() {
    use crate::format::{
        MdlBoneKeyframe, MdlVertex, SyntheticMdlAnimation, build_synthetic_puppet_mdl,
    };

    let gpu = GpuContext::new().expect("headless GPU context");

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[220, 40, 40, 255].repeat(16));

    let mk_v = |x: f32, y: f32, u: f32, v: f32| MdlVertex {
        position: [x, y, 0.0],
        normal: [0.0, 0.0, 1.0],
        tangent: [1.0, 0.0, 0.0, 1.0],
        tex_coord: [u, v],
        tex_coord_extra: [0.0, 0.0],
        blend_indices: [0, 0, 0, 0],
        blend_weights: [1.0, 0.0, 0.0, 0.0],
    };
    let verts = vec![
        mk_v(-28.0, 8.0, 0.0, 0.0),
        mk_v(-28.0, -8.0, 0.0, 1.0),
        mk_v(-12.0, -8.0, 1.0, 1.0),
        mk_v(-12.0, 8.0, 1.0, 0.0),
    ];
    let indices = vec![0u16, 1, 2, 0, 2, 3];
    let bind_m = Mat4::translate(-20.0, 0.0, 0.0).0;
    let default_m = Mat4::translate(12.0, 0.0, 0.0).0;
    let kf_start = MdlBoneKeyframe {
        position: [12.0, 0.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    let kf_end = MdlBoneKeyframe {
        position: [-12.0, 0.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    let mdl_bytes = build_synthetic_puppet_mdl(
        "materials/cat.json",
        &verts,
        &indices,
        &[(-1, bind_m, default_m)],
        &[SyntheticMdlAnimation {
            id: 77,
            name: "Slide",
            mode: "single",
            fps: 1.0,
            frame_count: 1,
            bone_tracks: vec![vec![kf_start, kf_end]],
        }],
    );

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "PuppetCat",
            "image": "models/cat.json",
            "origin": "32 32 0",
            "size": "64 64",
            "animationlayers": [{
                "animation": 77,
                "additive": true,
                "blend": 1.0,
                "rate": 1.0,
                "visible": true
            }]
        }]
    }"#;
    let model_json = br#"{"material":"materials/cat.json","puppet":"models/cat_puppet.mdl"}"#;
    let mat_json = br#"{"passes":[{"shader":"fallback_test","textures":["cat"]}]}"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/cat.json", model_json),
        ("models/cat_puppet.mdl", &mdl_bytes),
        ("materials/cat.json", mat_json),
        ("materials/cat.tex", &red_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load puppet scene");
    assert_eq!(renderer.report().puppets_loaded, 1);

    let frame_t0 = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let px_right_t0 = (32 * 64 + 44) * 4;
    let px_left_t0 = (32 * 64 + 20) * 4;
    assert!(
        frame_t0[px_right_t0] > 200,
        "expected puppet assembled on right at t=0, got R={}",
        frame_t0[px_right_t0]
    );
    assert!(
        frame_t0[px_left_t0] < 10,
        "expected left side empty at t=0, got R={}",
        frame_t0[px_left_t0]
    );

    let frame_t1 = renderer.render_to_rgba(&gpu, 64, 64, 1.0, None).unwrap();
    assert!(
        frame_t1[px_left_t0] > 200,
        "expected puppet animated to left at t=1, got R={}",
        frame_t1[px_left_t0]
    );
    assert!(
        frame_t1[px_right_t0] < 10,
        "expected right side empty at t=1, got R={}",
        frame_t1[px_right_t0]
    );
}

#[test]
fn scripted_text_layer_renders_and_updates_when_script_changes() {
    let gpu = GpuContext::new().expect("headless gpu");
    let scene_json = br#"{
        "general": {
            "clearcolor": "0 0 0",
            "orthogonalprojection": { "width": 256, "height": 128 }
        },
        "objects": [{
            "id": 1,
            "name": "LiveClock",
            "origin": "128 64 0",
            "size": "240 100",
            "pointsize": 36.0,
            "horizontalalign": "center",
            "verticalalign": "center",
            "color": "1 1 1",
            "alpha": 1.0,
            "text": {
                "value": "00:00",
                "script": "export function update(v) { return engine.runtime < 0.5 ? '11:11' : '88:88'; }"
            }
        }]
    }"#;
    let pkg = stored(&[("scene.json", scene_json)]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load text scene");
    assert_eq!(renderer.report().texts_loaded, 1);
    assert_eq!(renderer.report().scripts_loaded, 1);

    let f0 = renderer.render_to_rgba(&gpu, 256, 128, 0.1, None).unwrap();
    let f1 = renderer.render_to_rgba(&gpu, 256, 128, 1.0, None).unwrap();

    let lit_f0 = f0
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 128)
        .count();
    let lit_f1 = f1
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 128)
        .count();
    assert!(
        lit_f0 > 50,
        "expected visible glyphs at t=0.1, lit={lit_f0}"
    );
    assert!(
        lit_f1 > 50,
        "expected visible glyphs at t=1.0, lit={lit_f1}"
    );
    assert_ne!(
        f0, f1,
        "expected rendered text pixels to change between '11:11' and '88:88'"
    );
}

#[test]
fn phase4f_effect_uniform_script_and_get_layer_drive_shader_output() {
    let gpu = GpuContext::new().expect("headless gpu");

    let dark_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[40, 40, 40, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            {
                "id": 1,
                "name": "Marker",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64",
                "alpha": 0.8
            },
            {
                "id": 2,
                "name": "ScriptedLayer",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64",
                "effects": [{
                    "file": "effects/script_u/effect.json",
                    "visible": true,
                    "passes": [{
                        "constantshadervalues": {
                            "boost": {
                                "value": 0.0,
                                "script": "export function update(v) { const m = thisScene.getLayer('Marker'); return engine.runtime < 0.5 ? 0.0 : (m ? m.alpha : 0.0); }"
                            }
                        }
                    }]
                }]
            }
        ]
    }"#;
    let effect_json = br#"{ "passes": [{ "material": "materials/eff.json" }] }"#;
    let eff_mat = br#"{ "passes": [{ "shader": "effects/su" }] }"#;
    let su_vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
}
"#;
    let su_frag = br#"
uniform sampler2D g_Texture0;
uniform float g_Boost; // {"material":"boost","default":0.0}
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
c.r = saturate(c.r + g_Boost);
gl_FragColor = c;
}
"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
        ),
        ("materials/bg.tex", &dark_tex),
        ("effects/script_u/effect.json", effect_json),
        ("materials/eff.json", eff_mat),
        ("shaders/effects/su.vert", su_vert),
        ("shaders/effects/su.frag", su_frag),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load scripted fx");
    assert_eq!(renderer.report().scripts_loaded, 1);

    let f0 = renderer.render_to_rgba(&gpu, 64, 64, 0.1, None).unwrap();
    let f1 = renderer.render_to_rgba(&gpu, 64, 64, 1.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    assert!(
        f0[center] < 55,
        "expected low red at t=0.1, got {}",
        f0[center]
    );
    assert!(
        f1[center] > 230,
        "expected boosted red from thisScene.getLayer('Marker').alpha at t=1.0, got {}",
        f1[center]
    );
}

#[test]
fn phase4f_sound_light_and_perspective_camera_scene_loads_and_renders() {
    let gpu = GpuContext::new().expect("headless gpu");

    let white_tex = build_synthetic_tex_v3(
        0,
        0,
        4,
        4,
        4,
        4,
        -1,
        false,
        &[255, 255, 255, 255].repeat(16),
    );
    let scene_json = br#"{
        "camera": {
            "eye": "0 0 100",
            "center": "0 0 0",
            "up": "0 1 0"
        },
        "general": {
            "orthogonalprojection": null,
            "fov": 60.0,
            "nearz": 0.1,
            "farz": 1000.0,
            "clearcolor": "0 0 0",
            "ambientcolor": "0.1 0.1 0.1"
        },
        "objects": [
            {
                "id": 1,
                "name": "AmbientMusic",
                "sound": ["sounds/bgm.wav"],
                "volume": 0.65,
                "playbackmode": "loop"
            },
            {
                "id": 2,
                "name": "WarmKeyLight",
                "light": "point",
                "origin": "0 0 50",
                "color": "0.9 0.3 0.1",
                "intensity": 1.0,
                "radius": 50.0
            },
            {
                "id": 3,
                "name": "LitPlane",
                "image": "models/plane.json",
                "origin": "0 0 0",
                "size": "80 80",
                "scale": "1 1 1"
            }
        ]
    }"#;
    let lit_vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec3 g_LightsPosition[4];
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
varying vec3 v_LightPos;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
v_LightPos = g_LightsPosition[0];
}
"#;
    let lit_frag = br#"
uniform sampler2D g_Texture0;
uniform vec4 g_LightsColorPremultiplied[3];
uniform vec3 g_LightAmbientColor;
varying vec2 v_TexCoord;
varying vec3 v_LightPos;
void main() {
vec4 base = texSample2D(g_Texture0, v_TexCoord);
float d2 = max(dot(v_LightPos, v_LightPos), 1.0);
vec3 lit = g_LightAmbientColor + g_LightsColorPremultiplied[0].rgb / d2;
gl_FragColor = vec4(saturate(base.rgb * lit), 1.0);
}
"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("sounds/bgm.wav", b"RIFFfakewavpayload"),
        (
            "models/plane.json",
            br#"{"material":"materials/plane.json"}"#,
        ),
        (
            "materials/plane.json",
            br#"{"passes":[{"shader":"lit_test","textures":["white"]}]}"#,
        ),
        ("materials/white.tex", &white_tex),
        ("shaders/lit_test.vert", lit_vert),
        ("shaders/lit_test.frag", lit_frag),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer =
        SceneRenderer::load(&gpu, &assets, wgpu::TextureFormat::Rgba8Unorm).expect("load 3D");
    assert_eq!(renderer.report().sounds_loaded, 1);
    assert_eq!(renderer.report().lights_loaded, 1);
    assert!(renderer.report().skipped_layers.is_empty());

    let specs = renderer.take_sound_specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "AmbientMusic");
    assert!((specs[0].volume - 0.65).abs() < 1e-4);
    assert_eq!(specs[0].mode, SoundPlaybackMode::Loop);
    assert_eq!(specs[0].tracks[0], b"RIFFfakewavpayload");

    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    assert!(
        rgba[center] > 235,
        "expected warm R~255, got {}",
        rgba[center]
    );
    assert!(
        rgba[center + 1] > 80 && rgba[center + 1] < 130,
        "expected warm G~102, got {}",
        rgba[center + 1]
    );
    assert!(
        rgba[center + 2] > 30 && rgba[center + 2] < 75,
        "expected warm B~51, got {}",
        rgba[center + 2]
    );
}

#[test]
fn phase4f_trailing_fullscreen_compose_eliminates_scene_blit() {
    let gpu = GpuContext::new().expect("headless gpu");

    let blue_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[20, 40, 200, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            {
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64"
            },
            {
                "id": 2,
                "name": "FinalPost",
                "image": "models/util/fullscreenlayer.json",
                "fullscreen": true,
                "effects": [{
                    "file": "effects/invert/effect.json",
                    "visible": true
                }]
            }
        ]
    }"#;
    let invert_vert = br#"
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = vec4(a_Position, 1.0);
v_TexCoord = a_TexCoord;
}
"#;
    let invert_frag = br#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
gl_FragColor = vec4(1.0 - c.rgb, 1.0);
}
"#;
    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
        ),
        ("materials/bg.tex", &blue_tex),
        (
            "effects/invert/effect.json",
            br#"{"passes":[{"material":"materials/inv.json"}]}"#,
        ),
        (
            "materials/inv.json",
            br#"{"passes":[{"shader":"effects/inv"}]}"#,
        ),
        ("shaders/effects/inv.vert", invert_vert),
        ("shaders/effects/inv.frag", invert_frag),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load compose scene");
    assert!(
        renderer.scene_rt.is_some(),
        "expected scene_rt allocated for fullscreen compose"
    );
    assert!(
        renderer.scene_blit.is_none(),
        "expected trailing fullscreen compose pass to target FinalSwapchain directly and eliminate scene_blit"
    );

    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    assert!((rgba[center] as i32 - 235).abs() <= 3);
    assert!((rgba[center + 1] as i32 - 215).abs() <= 3);
    assert!((rgba[center + 2] as i32 - 55).abs() <= 3);
}

#[test]
fn renders_3d_mdl_meshes_with_depth32float_occlusion() {
    let gpu = GpuContext::new().expect("headless gpu");

    let build_quad_mdl = |mat_path: &str| -> Vec<u8> {
        let mut b = Vec::new();
        let flags: u32 = 0x0F;
        b.extend_from_slice(b"MDLV0023\0");
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(mat_path.as_bytes());
        b.push(0);
        b.extend_from_slice(&0u32.to_le_bytes());
        for f in [-5.0f32, -5.0, 0.0, 5.0, 5.0, 0.0] {
            b.extend_from_slice(&f.to_le_bytes());
        }
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&(4u32 * 48).to_le_bytes());
        let corners = [
            (-5.0f32, -5.0f32, 0.0f32, 0.0f32, 1.0f32),
            (5.0, -5.0, 0.0, 1.0, 1.0),
            (5.0, 5.0, 0.0, 1.0, 0.0),
            (-5.0, 5.0, 0.0, 0.0, 0.0),
        ];
        for (x, y, z, u, v) in corners {
            for f in [x, y, z, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, u, v] {
                b.extend_from_slice(&f.to_le_bytes());
            }
        }
        b.extend_from_slice(&12u32.to_le_bytes());
        for idx in [0u16, 1, 2, 0, 2, 3] {
            b.extend_from_slice(&idx.to_le_bytes());
        }
        b.extend_from_slice(&[0u8; 6]);
        b.push(0);
        return b;
    };

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[240, 20, 20, 255].repeat(16));
    let blue_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[20, 40, 240, 255].repeat(16));
    let near_mdl = build_quad_mdl("materials/near.json");
    let far_mdl = build_quad_mdl("materials/far.json");

    let scene_json = br#"{
        "camera": { "eye": "0 0 10", "center": "0 0 0", "up": "0 1 0" },
        "general": {
            "orthogonalprojection": null,
            "fov": 60.0,
            "nearz": 0.1,
            "farz": 200.0,
            "clearcolor": "0 0 0",
            "ambientcolor": "0.8 0.8 0.8"
        },
        "objects": [
            {
                "id": 1,
                "name": "NearRed",
                "model": "models/near.mdl",
                "origin": "0 0 0",
                "scale": "0.5 0.5 1"
            },
            {
                "id": 2,
                "name": "FarBlue",
                "model": "models/far.mdl",
                "origin": "0 0 -5",
                "scale": "3 3 3"
            }
        ]
    }"#;
    let near_mat = br#"{"passes":[{"shader":"fallback_3d","textures":["near"]}]}"#;
    let far_mat = br#"{"passes":[{"shader":"fallback_3d","textures":["far"]}]}"#;

    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/near.mdl", &near_mdl),
        ("models/far.mdl", &far_mdl),
        ("materials/near.json", near_mat),
        ("materials/far.json", far_mat),
        ("materials/near.tex", &red_tex),
        ("materials/far.tex", &blue_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load 3d scene");
    assert!(renderer.has_depth, "3D scene must enable Depth32Float");
    assert_eq!(renderer.report().models_3d_loaded, 2);

    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    assert!(
        rgba[center] > 150 && rgba[center + 2] < 60,
        "expected nearer red 3D mesh to occlude later-drawn farther blue mesh, got rgba={:?}",
        &rgba[center..center + 4]
    );
    let corner = (4 * 64 + 4) * 4;
    assert!(
        rgba[corner + 2] > 150 && rgba[corner] < 60,
        "expected farther blue 3D mesh visible around edges, got rgba={:?}",
        &rgba[corner..corner + 4]
    );
}

#[test]
fn user_shader_values_maps_prop_key_to_material_key() {
    let mut usv = BTreeMap::new();
    usv.insert("schemecolor".to_string(), "tint".to_string());
    usv.insert("bgcolor".to_string(), "tint2".to_string());
    let mut user_props = BTreeMap::new();
    user_props.insert("schemecolor".to_string(), Value::from("1 0.2 0.05"));
    user_props.insert("bgcolor".to_string(), Value::from("0.1 0.05 0.0"));
    let mut constants = BTreeMap::new();

    apply_user_shader_values(&usv, &user_props, &mut constants);
    assert_eq!(
        constants.get("tint").and_then(Value::as_str),
        Some("1 0.2 0.05")
    );
    assert_eq!(
        constants.get("tint2").and_then(Value::as_str),
        Some("0.1 0.05 0.0")
    );
}

#[test]
fn spritesheet_anim_evaluates_multipage_uv_rects() {
    let anim = SpriteSheetAnim {
        frames: vec![
            crate::format::TexSpriteFrame {
                image_id: 0,
                frame_time: 0.5,
                x: 0.0,
                y: 0.0,
                width: 512.0,
                width_y: 0.0,
                height_x: 0.0,
                height: 256.0,
            },
            crate::format::TexSpriteFrame {
                image_id: 1,
                frame_time: 0.5,
                x: 512.0,
                y: 256.0,
                width: 512.0,
                width_y: 0.0,
                height_x: 0.0,
                height: 256.0,
            },
        ],
        total_duration: 1.0,
        page_sizes: vec![(1024, 512), (1024, 512)],
        frame_override: Cell::new(None),
        page_textures: Vec::new(),
    };

    let (t0, r0, p0) = anim.evaluate(0.1);
    assert_eq!(p0, 0);
    assert!((t0[0] - 0.0).abs() < 1e-5 && (t0[1] - 0.0).abs() < 1e-5);
    assert!((r0[0] - 0.5).abs() < 1e-5 && (r0[3] - 0.5).abs() < 1e-5);

    let (t1, r1, p1) = anim.evaluate(0.6);
    assert_eq!(p1, 1);
    assert!((t1[0] - 0.5).abs() < 1e-5 && (t1[1] - 0.5).abs() < 1e-5);
    assert!((r1[0] - 0.5).abs() < 1e-5 && (r1[3] - 0.5).abs() < 1e-5);
}

#[test]
fn shadow_map_pass_and_lighting_v1_shadow_shader_compile_cleanly() {
    let gpu = GpuContext::new().expect("headless gpu");
    let sm1 = create_shadow_map_pass(&gpu, 1, SHADOW_TILE_DIM);
    assert_eq!(
        sm1.depth_tex.texture_size,
        (SHADOW_TILE_DIM, SHADOW_TILE_DIM)
    );
    let sm4 = create_shadow_map_pass(&gpu, 3, SHADOW_TILE_DIM);
    assert_eq!(
        sm4.depth_tex.texture_size,
        (SHADOW_TILE_DIM * 2, SHADOW_TILE_DIM * 2)
    );
    let ssao = create_ssao_pass(&gpu, (320, 180), 1.0, 12.0, 0.02);
    assert_eq!(ssao.ao_tex.texture_size, (320, 180));

    let vert = r#"
uniform mat4 g_ModelMatrix;
uniform mat4 g_ViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec3 a_Normal;
varying vec3 v_WorldPos;
varying vec3 v_Normal;
void main() {
vec4 wp = mul(vec4(a_Position, 1.0), g_ModelMatrix);
v_WorldPos = wp.xyz;
v_Normal = a_Normal;
gl_Position = mul(wp, g_ViewProjectionMatrix);
}
"#;
    let frag = r#"
#require LightingV1
uniform vec3 g_EyePosition;
varying vec3 v_WorldPos;
varying vec3 v_Normal;
void main() {
vec3 lit = PerformLighting_V1(v_WorldPos, vec3(1.0), v_Normal, g_EyePosition - v_WorldPos, vec3(1.0), vec3(0.04), 0.5, 0.0);
gl_FragColor = vec4(lit, 1.0);
}
"#;
    let mut combos = BTreeMap::new();
    combos.insert("LIGHTING".to_string(), 1);
    combos.insert("FRAME_SHADOW_MAP".to_string(), 1);
    let (_vs, fs) =
        translate_we_shader_pair(vert, frag, &combos, |_| None).expect("shadow shader compiles");
    assert!(
        fs.uniforms.iter().any(|u| u.name == "g_ShadowMatrices"),
        "g_ShadowMatrices uniform should be reflected"
    );
    assert!(
        fs.uniforms.iter().any(|u| u.name == "g_ShadowAtlasInfo"),
        "g_ShadowAtlasInfo uniform should be reflected"
    );
    assert!(
        fs.samplers.iter().any(|s| s.name == "g_Texture7"),
        "g_Texture7 shadow atlas sampler should be reflected"
    );
}

#[test]
fn puppet_channelmap_shader_and_blend_weights_pack_cleanly() {
    let vert = r#"
// [COMBO] {"combo":"BLENDROWCOUNT","default":1}
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec4 g_BlendMap[BLENDROWCOUNT];
attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
attribute uint4 a_BlendIndices;
varying vec3 v_TexCoordBlend;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoordBlend = vec3(a_TexCoordVec4.xy, g_BlendMap[0].x);
}
"#;
    let frag = r#"
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
varying vec3 v_TexCoordBlend;
void main() {
vec4 albedo = texSample2D(g_Texture0, v_TexCoordBlend.xy);
albedo.rgb *= g_Color4 * max(1.0, v_TexCoordBlend.z);
gl_FragColor = albedo;
}
"#;
    let mut combos = BTreeMap::new();
    combos.insert("BLENDROWCOUNT".to_string(), 1);
    let (vs, fs) = translate_we_shader_pair(vert, frag, &combos, |_| None)
        .expect("puppettexturechannels-like shader compiles");
    assert!(
        vs.uniforms.iter().any(|u| u.name == "g_BlendMap"),
        "g_BlendMap uniform should be reflected"
    );
    assert!(
        fs.samplers.iter().any(|s| s.name == "g_Texture0"),
        "g_Texture0 sampler should be reflected"
    );
}

#[test]
fn scaled_down_composelayer_is_not_treated_as_fullscreen() {
    let scaled: SceneObject = serde_json::from_str(
        r#"{
            "image": "models/util/composelayer.json",
            "name": "Green",
            "size": "1920 1080",
            "scale": "0.10610 0.72040 0.62471"
        }"#,
    )
    .expect("scaled composelayer parses");
    assert!(
        !is_fullscreen_compose_object(&scaled, 1672, 941),
        "scaled-down composelayer must not be treated as fullscreen"
    );

    let unscaled: SceneObject = serde_json::from_str(
        r#"{
            "image": "models/util/composelayer.json",
            "name": "FullScreenFx",
            "size": "1920 1080",
            "scale": "1.0 1.0 1.0"
        }"#,
    )
    .expect("unscaled composelayer parses");
    assert!(
        is_fullscreen_compose_object(&unscaled, 1920, 1080),
        "full-size composelayer should be treated as fullscreen"
    );

    assert_eq!(alpha_output_mode_for_blending(Some("screen")), 1);
    assert_eq!(alpha_output_mode_for_blending(Some("multiply")), 1);
    assert_eq!(alpha_output_mode_for_blending(Some("lighten")), 1);
    assert_eq!(alpha_output_mode_for_blending(Some("darken")), 2);
    assert_eq!(alpha_output_mode_for_blending(Some("translucent")), 0);
    assert_eq!(alpha_output_mode_for_blending(Some("additive")), 0);
    assert_eq!(alpha_output_mode_for_blending(None), 0);

    assert_eq!(
        effective_we_blending(Some(31), Some("translucent")),
        Some("additive")
    );
    assert_eq!(effective_we_blending(Some(8), None), Some("additive"));
    assert_eq!(
        effective_we_blending(Some(0), Some("translucent")),
        Some("translucent")
    );
}

#[test]
fn parented_object_defaults_omitted_origin_to_zero() {
    let root: SceneObject = serde_json::from_str(r#"{"id": 1, "name": "root"}"#).unwrap();
    let child: SceneObject = serde_json::from_str(
        r#"{"id": 2, "parent": 1, "attachment": "Attachment", "name": "child"}"#,
    )
    .unwrap();
    assert_eq!(
        default_object_origin(&root, 3840.0, 2160.0),
        [1920.0, 1080.0, 0.0]
    );
    assert_eq!(
        default_object_origin(&child, 3840.0, 2160.0),
        [0.0, 0.0, 0.0]
    );
}

#[test]
fn composite_sources_are_inserted_before_their_first_user() {
    let scene = r#"{"objects":[
        {"id":1,"name":"body","image":"a.json","effects":[
            {"file":"effects/blend/effect.json","visible":{"user":"v2","value":false},
             "passes":[{"textures":[null,"_rt_imageLayerComposite_2_a","_rt_imageLayerComposite_1_a"]}]}]},
        {"id":2,"name":"outfit","image":"b.json","visible":false,"effects":[
            {"file":"effects/blend/effect.json","passes":[{"textures":[null,"_rt_imageLayerComposite_3_a"]}]}]},
        {"id":3,"name":"extra","image":"c.json","visible":false}]}"#;
    let load = |v2: bool| {
        let mut doc = SceneDocument::parse_str(scene).expect("scene");
        let props = BTreeMap::from([("v2".to_string(), Value::from(v2))]);
        let sources = insert_composite_sources(&mut doc, &props);
        return (doc.objects, sources);
    };

    let (objects, sources) = load(true);
    let names: Vec<&str> = objects.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        names,
        ["", "", "body", "outfit", "extra"],
        "scripts must not see the copies"
    );
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[&0].key, "_rt_we_composite_3");
    assert_eq!(sources[&1].key, "_rt_we_composite_2");
    assert_eq!(sources[&1].id, 2);
    let slots = &objects[2].effects[0].passes[0].textures;
    assert_eq!(slots[1].as_deref(), Some("_rt_we_composite_2"));
    assert_eq!(slots[2].as_deref(), Some("_rt_imageLayerComposite_1_a"));
    assert!(objects[0].visible.is_none() && objects[3].visible.is_some());
    let ids: std::collections::HashSet<_> = objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), objects.len());

    let (objects, sources) = load(false);
    assert_eq!((objects.len(), sources.len()), (3, 0));
}

#[test]
fn composite_reference_cycles_terminate() {
    let scene = r#"{"objects":[
        {"id":1,"name":"a","image":"a.json","effects":[{"file":"e","passes":[{"textures":["_rt_imageLayerComposite_2_a"]}]}]},
        {"id":2,"name":"b","image":"b.json","effects":[{"file":"e","passes":[{"textures":["_rt_imageLayerComposite_1_a"]}]}]}]}"#;
    let mut doc = SceneDocument::parse_str(scene).expect("scene");
    let sources = insert_composite_sources(&mut doc, &BTreeMap::new());
    assert_eq!(doc.objects.len(), 2 + sources.len());
    assert!(sources.len() <= 2);
}

#[test]
fn color_adjustments_apply_grayscale_and_brightness_in_gpu_blit() {
    let gpu = GpuContext::new().expect("headless gpu");

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[220, 40, 20, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64"
        }]
    }"#;
    let pkg = stored(&[
        ("scene.json", scene_json),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"genericimage2","textures":["bg"]}]}"#,
        ),
        ("materials/bg.tex", &red_tex),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let gray_quality = SceneQualityConfig {
        color: ColorAdjustments {
            saturation: 0.0,
            ..ColorAdjustments::default()
        },
        ..SceneQualityConfig::default()
    };
    let mut renderer = SceneRenderer::load_offscreen_for_viewport_with_quality(
        &gpu,
        &assets,
        Some((64, 64)),
        gray_quality,
    )
    .expect("load grayscale");
    assert!(renderer.scene_blit.is_some());
    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let c = (32 * 64 + 32) * 4;
    assert!(
        (rgba[c] as i16 - rgba[c + 1] as i16).abs() <= 2
            && (rgba[c + 1] as i16 - rgba[c + 2] as i16).abs() <= 2,
        "expected grayscale R≈G≈B, got {:?}",
        &rgba[c..c + 3]
    );
    assert!(
        rgba[c] > 60 && rgba[c] < 95,
        "expected Rec.709 luma ~77, got {}",
        rgba[c]
    );
}

fn center(renderer: &mut SceneRenderer, gpu: &GpuContext, time: f32) -> [u8; 3] {
    let rgba = renderer.render_to_rgba(gpu, 64, 64, time, None).unwrap();
    let at = (32 * 64 + 32) * 4;
    return [rgba[at], rgba[at + 1], rgba[at + 2]];
}

fn is_near(found: [u8; 3], wanted: [u8; 3]) -> bool {
    return found
        .iter()
        .zip(wanted)
        .all(|(found, wanted)| found.abs_diff(wanted) <= 12);
}

#[test]
fn scripts_switch_effects_on_and_off() {
    let gpu = GpuContext::new().expect("headless gpu");
    let red = build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[200, 0, 0, 255].repeat(16));
    let scene = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64",
            "visible": {
                "value": true,
                "script": "export function update(v) { thisLayer.getEffect('blue').visible = engine.runtime < 2; return v; }"
            },
            "effects": [
                {
                    "file": "effects/turn/effect.json",
                    "name": "turn",
                    "visible": {
                        "value": false,
                        "script": "export function update(v) { return engine.runtime >= 1; }"
                    }
                },
                { "file": "effects/blue/effect.json", "name": "blue", "visible": true }
            ]
        }]
    }"#;
    let vert = br#"
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = vec4(a_Position, 1.0);
v_TexCoord = a_TexCoord;
}
"#;
    let turn = br#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
gl_FragColor = texSample2D(g_Texture0, v_TexCoord).brga;
}
"#;
    let blue = br#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
gl_FragColor = vec4(c.r, c.g, 0.5, c.a);
}
"#;
    let pkg = stored(&[
        ("scene.json", scene),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"genericimage2","textures":["bg"]}]}"#,
        ),
        ("materials/bg.tex", &red),
        (
            "effects/turn/effect.json",
            br#"{"passes":[{"material":"materials/effects/turn.json"}]}"#,
        ),
        (
            "effects/blue/effect.json",
            br#"{"passes":[{"material":"materials/effects/blue.json"}]}"#,
        ),
        (
            "materials/effects/turn.json",
            br#"{"passes":[{"shader":"effects/turn"}]}"#,
        ),
        (
            "materials/effects/blue.json",
            br#"{"passes":[{"shader":"effects/blue"}]}"#,
        ),
        ("shaders/effects/turn.vert", vert),
        ("shaders/effects/turn.frag", turn),
        ("shaders/effects/blue.vert", vert),
        ("shaders/effects/blue.frag", blue),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load scene");
    for (time, wanted) in [
        (0.0, [200, 0, 128]),
        (1.0, [0, 200, 128]),
        (2.0, [0, 200, 0]),
    ] {
        let found = center(&mut renderer, &gpu, time);
        assert!(is_near(found, wanted), "{found:?} at {time} s");
    }
}

fn load_with_user_file(gpu: &GpuContext, name: &str, file: &[u8], script: &str) -> SceneRenderer {
    let dir = tempfile::tempdir().expect("scratch folder");
    if !file.is_empty() {
        std::fs::write(dir.path().join(name), file).expect("write the picked file");
    }
    let green = build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let scene = serde_json::json!({
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64",
            "visible": { "value": true, "script": script }
        }]
    })
    .to_string();
    let pkg = stored(&[
        ("scene.json", scene.as_bytes()),
        ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
        (
            "materials/bg.json",
            br#"{"passes":[{"shader":"genericimage2","textures":["bg"],"usertextures":["picked"]}]}"#,
        ),
        ("materials/bg.tex", &green),
    ]);
    let picked = BTreeMap::from([("picked".to_string(), Value::from(name))]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None)
        .with_property_files(dir.path().to_path_buf())
        .with_user_property_overrides(picked);
    return SceneRenderer::load_offscreen(gpu, &assets).expect("load scene");
}

const STILL: &str = "export function update(v) { return v; }";
const RED_BLUE: &[u8] = include_bytes!("../../../fixtures/red-blue.mp4");

#[test]
fn a_picked_video_replaces_the_texture_and_plays() {
    let gpu = GpuContext::new().expect("headless gpu");
    for (time, wanted) in [(0.3, [254, 0, 0]), (1.5, [0, 0, 254]), (2.3, [254, 0, 0])] {
        let mut renderer = load_with_user_file(&gpu, "clip.mp4", RED_BLUE, STILL);
        let found = center(&mut renderer, &gpu, time);
        assert!(is_near(found, wanted), "{found:?} at {time} s");
    }
}

#[test]
fn a_picked_gif_replaces_the_texture_and_plays() {
    let gpu = GpuContext::new().expect("headless gpu");
    let mut gif = Vec::new();
    let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
    for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let picture = image::RgbaImage::from_pixel(8, 8, image::Rgba(color));
        let delay = image::Delay::from_numer_denom_ms(500, 1);
        encoder
            .encode_frame(image::Frame::from_parts(picture, 0, 0, delay))
            .expect("encode a frame");
    }
    drop(encoder);
    for (time, wanted) in [(0.2, [255, 0, 0]), (0.7, [0, 0, 255]), (1.2, [255, 0, 0])] {
        let mut renderer = load_with_user_file(&gpu, "clip.gif", &gif, STILL);
        let found = center(&mut renderer, &gpu, time);
        assert!(is_near(found, wanted), "{found:?} at {time} s");
    }
}

#[test]
fn a_missing_picked_file_keeps_the_texture() {
    let gpu = GpuContext::new().expect("headless gpu");
    let mut renderer = load_with_user_file(&gpu, "gone.png", b"", STILL);
    let found = center(&mut renderer, &gpu, 0.0);
    assert!(is_near(found, [0, 200, 0]), "{found:?}");
}

#[test]
fn a_script_pauses_and_moves_a_video() {
    let gpu = GpuContext::new().expect("headless gpu");
    let script = "export function init(v) { const t = thisLayer.getVideoTexture(); \
                  if (Math.abs(t.duration - 2) < 0.1) { t.pause(); t.setCurrentTime(1.5); } \
                  return v; }";
    let mut renderer = load_with_user_file(&gpu, "clip.mp4", RED_BLUE, script);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let found = center(&mut renderer, &gpu, 0.2);
        if is_near(found, [0, 0, 254]) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{found:?}");
    }
}

fn load_particles(gpu: &GpuContext, system: &Value, script: &str) -> SceneRenderer {
    let white = build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[255; 64]);
    let scene = serde_json::json!({
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "Sparks",
            "particle": "particles/main.json",
            "origin": "32 32 0",
            "visible": { "value": true, "script": script }
        }]
    });
    let burst = serde_json::json!({
        "material": "materials/dot.json",
        "maxcount": 1,
        "emitter": [{ "name": "boxrandom", "distancemax": "0 0 0", "instantaneous": 1, "rate": 0 }],
        "initializer": [
            { "name": "lifetimerandom", "min": 9, "max": 9 },
            { "name": "sizerandom", "min": 40, "max": 40 },
            { "name": "colorrandom", "min": "0 0 255", "max": "0 0 255" }
        ]
    });
    let pkg = stored(&[
        ("scene.json", scene.to_string().as_bytes()),
        ("particles/main.json", system.to_string().as_bytes()),
        ("particles/burst.json", burst.to_string().as_bytes()),
        (
            "materials/dot.json",
            br#"{"passes":[{"blending":"translucent","shader":"genericparticle","textures":["dot"]}]}"#,
        ),
        ("materials/dot.tex", &white),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    return SceneRenderer::load_offscreen(gpu, &assets).expect("load particles");
}

#[test]
fn a_dying_particle_starts_its_burst() {
    let gpu = GpuContext::new().expect("headless gpu");
    let system = serde_json::json!({
        "material": "materials/dot.json",
        "maxcount": 1,
        "emitter": [{ "name": "boxrandom", "distancemax": "0 0 0", "instantaneous": 1, "rate": 0 }],
        "initializer": [
            { "name": "lifetimerandom", "min": 0.5, "max": 0.5 },
            { "name": "sizerandom", "min": 40, "max": 40 },
            { "name": "colorrandom", "min": "255 0 0", "max": "255 0 0" }
        ],
        "children": [{ "name": "particles/burst.json", "type": "eventdeath" }]
    });
    let mut renderer = load_particles(&gpu, &system, STILL);
    for (time, wanted) in [(0.1, [255, 0, 0]), (0.3, [255, 0, 0]), (0.8, [0, 0, 255])] {
        let found = center(&mut renderer, &gpu, time);
        assert!(is_near(found, wanted), "{found:?} at {time} s");
    }
}

#[test]
fn a_script_emits_and_stops_particles() {
    let gpu = GpuContext::new().expect("headless gpu");
    let system = serde_json::json!({
        "material": "materials/dot.json",
        "maxcount": 4,
        "emitter": [{ "name": "boxrandom", "distancemax": "0 0 0", "rate": 0 }],
        "initializer": [
            { "name": "lifetimerandom", "min": 9, "max": 9 },
            { "name": "sizerandom", "min": 40, "max": 40 }
        ]
    });
    let script = "let frames = 0; export function update(v) { frames += 1; \
                  if (frames === 2) { thisLayer.instance.colorn = new Vec3(0, 1, 0); \
                  thisLayer.emitParticles(1); } \
                  if (frames === 4) { thisLayer.stop(); } return v; }";
    let mut renderer = load_particles(&gpu, &system, script);
    let seen: Vec<_> = (1..=4)
        .map(|frame| center(&mut renderer, &gpu, frame as f32 * 0.1))
        .collect();
    let green = [0, 255, 0];
    let wanted = [[0, 0, 0], green, green, [0, 0, 0]];
    for (found, wanted) in seen.iter().zip(wanted) {
        assert!(is_near(*found, wanted), "{seen:?}");
    }
}

#[test]
fn a_text_with_effects_grows_with_its_text() {
    let gpu = GpuContext::new().expect("headless gpu");
    let scene = br#"{
        "general": {
            "orthogonalprojection": { "width": 256, "height": 256 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "Clock",
            "origin": "128 128 0",
            "size": "40 40",
            "padding": 4,
            "pointsize": 6,
            "text": {
                "value": "H",
                "script": "export function update(v) { return engine.runtime < 1 ? 'H' : 'H H H H'; }"
            },
            "effects": [{ "file": "effects/copy/effect.json", "visible": true }]
        }]
    }"#;
    let vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
}
"#;
    let frag = br#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
gl_FragColor = texSample2D(g_Texture0, v_TexCoord);
}
"#;
    let pkg = stored(&[
        ("scene.json", scene),
        (
            "effects/copy/effect.json",
            br#"{"passes":[{"material":"materials/effects/copy.json"},{"material":"materials/effects/copy.json"}]}"#,
        ),
        (
            "materials/effects/copy.json",
            br#"{"passes":[{"shader":"effects/copy"}]}"#,
        ),
        ("shaders/effects/copy.vert", vert),
        ("shaders/effects/copy.frag", frag),
    ]);
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load scene");
    let mut extent = |time: f32| {
        let rgba = renderer.render_to_rgba(&gpu, 256, 256, time, None).unwrap();
        let lit: Vec<(usize, usize)> = (0..256 * 256)
            .filter(|at| rgba[at * 4] > 100)
            .map(|at| (at % 256, at / 256))
            .collect();
        let span = |axis: fn(&(usize, usize)) -> usize| {
            let low = lit.iter().map(axis).min().expect("the text is drawn");
            return lit.iter().map(axis).max().expect("the text is drawn") - low + 1;
        };
        return (span(|at| at.0), span(|at| at.1));
    };
    let short = extent(0.0);
    let long = extent(1.0);
    assert_eq!(short.1, long.1, "the text must stay on one line");
    assert!(long.0 > short.0 * 4, "{short:?} {long:?}");
    assert_eq!(extent(0.0), short);
}

#[test]
fn resolves_object_parallax_depth_from_dynamic_binding() {
    let json = r#"{
        "objects": [{
            "id": 1,
            "name": "depth",
            "image": "models/x.json",
            "parallaxDepth": { "user": "depth", "value": "0.1 0.2" }
        }]
    }"#;
    let doc = SceneDocument::parse_str(json).expect("parse parallax scene");
    let mut props = BTreeMap::new();
    assert_eq!(object_parallax_depth(&doc.objects[0], &props), [0.1, 0.2]);
    props.insert("depth".to_string(), Value::String("0.3 0.4".to_string()));
    assert_eq!(object_parallax_depth(&doc.objects[0], &props), [0.3, 0.4]);
}

fn assert_live_change_matches_a_fresh_load(scene_json: &[u8], props: BTreeMap<String, Value>) {
    let gpu = GpuContext::new().expect("headless gpu");
    let green_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let make_pkg = || {
        return stored(&[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &green_tex),
        ]);
    };
    let mut live = SceneRenderer::load_offscreen(
        &gpu,
        &SceneAssetSource::from_parts(Some(make_pkg()), None, None),
    )
    .expect("load live renderer");
    let _ = live.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();
    assert!(live.set_user_property_overrides(&gpu, &props));
    let live_frame = live.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();

    let fresh_assets = SceneAssetSource::from_parts(Some(make_pkg()), None, None)
        .with_user_property_overrides(props);
    let mut fresh =
        SceneRenderer::load_offscreen(&gpu, &fresh_assets).expect("load fresh renderer");
    let _ = fresh.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();
    let fresh_frame = fresh.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();
    let left = (32 * 64 + 16) * 4;
    let right = (32 * 64 + 48) * 4;
    assert!(fresh_frame[left + 1] < 5);
    assert!((fresh_frame[right + 1] as i32 - 200).abs() <= 2);
    assert!(live_frame == fresh_frame, "live and fresh frames differ");
}

#[test]
fn live_property_change_matches_a_fresh_load() {
    assert_live_change_matches_a_fresh_load(
        br#"{
            "general": {
                "orthogonalprojection": { "width": 64, "height": 64 },
                "clearcolor": "0 0 0"
            },
            "objects": [{
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": { "user": "x", "value": "16 32 0" },
                "size": "16 16"
            }]
        }"#,
        BTreeMap::from([("x".to_string(), Value::from("48 32 0"))]),
    );
}

fn submesh_of_kind(submesh_kind: u32, indices: Vec<u32>) -> MdlSubmesh {
    return MdlSubmesh {
        material_path: String::new(),
        submesh_kind,
        vertex_flags: 0,
        vertices: vec![MdlVertex::default()],
        indices,
        wide_indices: submesh_kind == 1,
    };
}

#[test]
fn meshes_keep_indices_above_the_16_bit_range() {
    let (bytes, format) = index_bytes(&submesh_of_kind(1, vec![70_000]));
    assert_eq!(format, wgpu::IndexFormat::Uint32);
    assert_eq!(bytes, 70_000u32.to_le_bytes());
}

#[test]
fn a_puppet_draws_its_main_mesh_once_when_it_is_not_the_first() {
    let mdl = MdlFile {
        submeshes: vec![submesh_of_kind(1, vec![0]), submesh_of_kind(0, vec![0])],
        skeleton: None,
        attachments: Vec::new(),
        animations: Vec::new(),
    };
    let extras: Vec<u32> = extra_submeshes(&mdl).map(|s| s.submesh_kind).collect();
    assert_eq!(extras, [1]);
}

#[test]
fn a_slider_scales_a_layer_on_every_axis() {
    assert_live_change_matches_a_fresh_load(
        br#"{
            "general": {
                "orthogonalprojection": { "width": 64, "height": 64 },
                "clearcolor": "0 0 0"
            },
            "objects": [{
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": "40 32 0",
                "scale": { "user": "size", "value": "1 1 1" },
                "size": "4 4"
            }]
        }"#,
        BTreeMap::from([("size".to_string(), Value::from(8))]),
    );
}

#[test]
fn scripts_read_a_live_angle_setting_in_degrees() {
    assert_live_change_matches_a_fresh_load(
        br#"{
            "general": {
                "orthogonalprojection": { "width": 64, "height": 64 },
                "clearcolor": "0 0 0"
            },
            "objects": [{
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": {
                    "value": "16 32 0",
                    "script": "export function update(v) { return new Vec3(16 + thisLayer.angles.z * 32 / 90, 32, 0); }"
                },
                "angles": { "user": "turn", "value": "0 0 0" },
                "size": "16 16"
            }]
        }"#,
        BTreeMap::from([("turn".to_string(), Value::from("0 0 1.5707963"))]),
    );
}

#[test]
fn live_fov_change_matches_a_fresh_load_without_a_camera_object() {
    let gpu = GpuContext::new().expect("headless gpu");
    let green_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let scene_json = br#"{
        "camera": { "eye": "0 0 100", "center": "0 0 0", "up": "0 1 0" },
        "general": {
            "orthogonalprojection": null,
            "fov": { "user": "fov", "value": 30.0 },
            "nearz": 0.1,
            "farz": 1000.0,
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "20 0 0",
            "size": "40 40"
        }]
    }"#;
    let make_pkg = || {
        return stored(&[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &green_tex),
        ]);
    };
    let mut live = SceneRenderer::load_offscreen(
        &gpu,
        &SceneAssetSource::from_parts(Some(make_pkg()), None, None),
    )
    .expect("load live renderer");
    let default_frame = live.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();
    let override_props = BTreeMap::from([("fov".to_string(), Value::from(90.0))]);
    assert!(live.set_user_property_overrides(&gpu, &override_props));
    let live_frame = live.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();

    let fresh_assets = SceneAssetSource::from_parts(Some(make_pkg()), None, None)
        .with_user_property_overrides(override_props);
    let mut fresh =
        SceneRenderer::load_offscreen(&gpu, &fresh_assets).expect("load fresh renderer");
    let fresh_frame = fresh.render_to_rgba(&gpu, 64, 64, 0.5, None).unwrap();
    assert_eq!(live_frame, fresh_frame);
    assert_ne!(default_frame, live_frame);
}
