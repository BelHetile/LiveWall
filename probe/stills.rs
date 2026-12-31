// Draws every scene of a Workshop folder off the screen. The small raw pictures are compared by numbers only.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use scene::bundle::{self, Bundle};
use scene::render::Plain;
use scene::render::gpu::Gpu;

const WIDE: u32 = 3024;
const HIGH: u32 = 1964;
const STEP: f32 = 1.0 / 30.0;

fn place(name: &str) -> PathBuf {
    return PathBuf::from(std::env::var_os(name).expect(name));
}

#[test]
fn stills() {
    let (root, engine, out) = (place("LW_WE_WORKSHOP"), place("LW_WE_ASSETS"), place("LW_OUT"));
    std::fs::create_dir_all(&out).expect("out");
    let gpu = Rc::new(Gpu::open().expect("gpu"));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&failures);
    gpu.device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        seen.lock().expect("failures").push(error.to_string());
    }));
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let target = gpu.target(WIDE, HIGH, format);
    let mut folders: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("workshop")
        .flatten()
        .map(|entry| entry.path())
        .filter(|folder| bundle::is_project(folder))
        .collect();
    folders.sort();
    let pkg = out.join("scene.pkg");
    for folder in folders {
        let id = folder.file_name().expect("name").to_string_lossy().into_owned();
        let done = catch_unwind(AssertUnwindSafe(|| {
            let started = Instant::now();
            let packed = match bundle::open(&folder) {
                Ok(Bundle::Scene(packed)) => packed,
                Ok(Bundle::Film { .. }) => return "film".to_owned(),
                Ok(Bundle::Page(_)) => return "page".to_owned(),
                Ok(Bundle::Preset(_)) => return "preset".to_owned(),
                Err(error) => return format!("refused: {error}"),
            };
            std::fs::write(&pkg, &packed.bytes).expect("write");
            let open = || {
                let opened = bundle::load(&pkg, Some(engine.clone())).expect("load");
                return opened.renderer(Rc::clone(&gpu), Rc::new(Plain), &packed.chosen);
            };
            let mut renderer = open();
            let [width, height] = renderer.size();
            let mut frames = |count: usize| {
                for _ in 0..count {
                    renderer.advance(STEP);
                    renderer.draw(&target.view, format, WIDE, HIGH);
                    gpu.wait().expect("wait");
                }
            };
            frames(1);
            let first = started.elapsed().as_millis();
            frames(30);
            let timer = Instant::now();
            frames(60);
            let frame = timer.elapsed().as_secs_f64() * 1000.0 / 60.0;
            let problems = renderer.problems();
            drop(renderer);
            let still = open().still(&gpu, 2.0, 256).expect("still");
            let mut raw = Vec::with_capacity(still.pixels.len() + 8);
            raw.extend_from_slice(&still.width.to_le_bytes());
            raw.extend_from_slice(&still.height.to_le_bytes());
            raw.extend_from_slice(&still.pixels);
            std::fs::write(out.join(format!("{id}.raw")), raw).expect("raw");
            return format!("scene {width}x{height} | first {first} ms | frame {frame:.2} ms | {}", problems.join("; "));
        }));
        let errors = std::mem::take(&mut *failures.lock().expect("failures"));
        let errors: String = errors.iter().map(|error| format!(" | GPU {}", error.replace('\n', " "))).collect();
        println!("{id}: {}{errors}", done.unwrap_or_else(|_| "PANIC".to_owned()));
    }
}
