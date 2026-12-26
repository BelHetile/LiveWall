use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use scene::bundle;
use scene::package::pack;
use scene::render::Plain;
use scene::render::gpu::Gpu;
use scene::wgpu;
use serde_json::{Value, json};

const VERTEX: &str = "uniform mat4 g_ModelViewProjectionMatrix; attribute vec3 a_Position; attribute vec2 a_TexCoord; varying vec2 v_Place;
void main() { gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix); v_Place = a_TexCoord; }";
const BOX: &str = "uniform float g_Time; uniform vec4 g_Color4; varying vec2 v_Place;
void main() { gl_FragColor = vec4(g_Color4.rgb * (0.7 + 0.3 * sin(g_Time + v_Place.x)), 0.5); }";
const PLAIN: &str = "varying vec2 v_Place;
void main() { gl_FragColor = vec4(v_Place, 0.5, 1.0); }";
const TINT: &str = "uniform sampler2D g_Texture0; varying vec2 v_Place;
uniform vec3 u_Tint; // {\"material\":\"tint\",\"type\":\"color\",\"default\":\"0.9 1 0.9\"}
void main() { vec4 sum = vec4(0.0); for (int i = 0; i < 9; i++) sum += texSample2D(g_Texture0, v_Place + vec2(float(i) * 0.001, 0.0));
gl_FragColor = vec4(sum.rgb / 9.0 * u_Tint, 1.0); }";
const WAVE: &str = "uniform sampler2D g_Texture0; uniform float g_Time; varying vec2 v_Place;
void main() { gl_FragColor = texSample2D(g_Texture0, v_Place + vec2(sin(g_Time + v_Place.y * 9.0) * 0.01, 0.0)); }";

fn scene(count: usize, model: &str, effects: &[&str]) -> Value {
    let place = |index: usize| format!("{} {} 0", 200 + index * 397 % 1500, 150 + index * 211 % 800);
    let used: Vec<Value> = effects.iter().map(|name| json!({ "file": format!("effects/{name}.json") })).collect();
    let object = |index: usize| json!({ "id": index + 1, "image": format!("models/{model}.json"), "size": "900 600", "origin": place(index), "effects": used });
    return json!({
        "general": { "orthogonalprojection": { "width": 1920, "height": 1080 }, "clearcolor": "0.1 0.1 0.2" },
        "objects": (0..count).map(object).collect::<Vec<Value>>(),
    });
}

fn files(scene: &Value) -> Vec<(String, String)> {
    let mut files = vec![
        ("scene.json".to_string(), scene.to_string()),
        ("project.json".to_string(), json!({ "type": "scene", "file": "scene.json", "title": "Bench" }).to_string()),
        ("materials/util/effectpassthrough.json".to_string(), json!({ "passes": [{ "shader": "wave" }] }).to_string()),
    ];
    for (name, code) in [("box", BOX), ("plain", PLAIN), ("tint", TINT), ("wave", WAVE)] {
        files.push((format!("models/{name}.json"), json!({ "material": format!("materials/{name}.json"), "solidlayer": true }).to_string()));
        files.push((format!("materials/{name}.json"), json!({ "passes": [{ "shader": name, "blending": "translucent" }] }).to_string()));
        files.push((format!("effects/{name}.json"), json!({ "passes": [{ "material": format!("materials/{name}.json") }] }).to_string()));
        files.push((format!("shaders/{name}.vert"), VERTEX.to_string()));
        files.push((format!("shaders/{name}.frag"), code.to_string()));
    }
    return files;
}

fn main() {
    let still = scene(20, "plain", &["tint", "tint", "tint"]);
    if let Some(folder) = std::env::args().nth(1) {
        for (name, text) in files(&still) {
            let path = std::path::Path::new(&folder).join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, text).expect("write");
        }
        return;
    }
    let gpu = Rc::new(Gpu::open().expect("gpu"));
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let target = gpu.target(2560, 1440, format);
    let path = std::env::temp_dir().join("lw-bench.pkg");
    let scenes = [
        ("150 layers that move", scene(150, "box", &[])),
        ("20 layers, two effects at rest and one that moves", scene(20, "plain", &["tint", "tint", "wave"])),
        ("20 layers at rest", still),
    ];
    for (what, scene) in scenes {
        let files = files(&scene);
        let list: Vec<(&str, &[u8])> = files.iter().map(|(name, text)| (name.as_str(), text.as_bytes())).collect();
        std::fs::write(&path, pack(&list).expect("pack")).expect("write");
        let opened = bundle::load(&path, None).expect("load");
        let mut renderer = opened.renderer(Rc::clone(&gpu), Rc::new(Plain), &BTreeMap::new());
        let (mut processor, mut whole) = (0.0, 0.0);
        for frame in 0..360 {
            let start = Instant::now();
            renderer.advance(1.0 / 30.0);
            let _ = renderer.DRAW(&target.view, format, 2560, 1440);
            let spent = start.elapsed().as_secs_f64();
            let _ = gpu.wait();
            if frame >= 60 {
                processor += spent;
                whole += start.elapsed().as_secs_f64();
            }
        }
        println!("  {what}: processor {:.2} ms, whole frame {:.2} ms; {:?}", processor / 0.3, whole / 0.3, renderer.problems());
    }
}