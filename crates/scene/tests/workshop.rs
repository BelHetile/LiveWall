use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use scene::document::Document;
use scene::files::Files;
use scene::package::Package;
use scene::project::Project;
use scene::render::gpu::Gpu;
use scene::render::{Plain, Renderer};
use scene::texture::Texture;

fn packages() -> Vec<PathBuf> {
    let Some(root) = std::env::var_os("LW_WE_WORKSHOP") else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = std::fs::read_dir(root)
        .expect("workshop folder")
        .flatten()
        .map(|entry| entry.path().join("scene.pkg"))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    return found;
}

fn is_texture(name: &str) -> bool {
    return Path::new(name).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("tex"));
}

#[test]
fn every_installed_scene_unpacks() {
    let mut problems = Vec::new();
    let (mut scenes, mut textures) = (0, 0);
    for path in packages() {
        let package = match Package::open(&path) {
            Ok(package) => package,
            Err(error) => {
                problems.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        scenes += 1;
        if package.get("scene.json").is_none() {
            problems.push(format!("{}: no scene.json", path.display()));
        }
        for name in package.names().filter(|name| is_texture(name)) {
            textures += 1;
            if let Err(error) = Texture::parse(package.get(name).unwrap_or_default()) {
                problems.push(format!("{}: {name}: {error}", path.display()));
            }
        }
    }
    println!("{scenes} scenes, {textures} textures");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_installed_scene_draws() {
    let Some(engine) = std::env::var_os("LW_WE_ASSETS").map(PathBuf::from) else {
        return;
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(gpu) = pollster::block_on(Gpu::new(&instance, None)).map(Rc::new) else {
        return;
    };
    let failures = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&failures);
    gpu.device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        seen.lock().expect("failures").push(error.to_string());
    }));
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = gpu.target(480, 270, format);
    let mut problems = Vec::new();
    for path in packages() {
        let files = Files::new(Package::open(&path).expect("package"), Some(engine.clone()));
        let document = Document::parse(&files.json("scene.json").expect("scene.json"));
        let mut renderer = Renderer::new(Rc::clone(&gpu), files, document, Rc::new(Plain));
        let project = std::fs::read(path.with_file_name("project.json")).ok();
        for property in project.and_then(|bytes| Project::parse(&bytes)).unwrap_or_default().properties {
            renderer.set_property(&property.name, &property.data(&property.value));
        }
        for _ in 0..5 {
            renderer.advance(0.1);
            renderer.draw(&target.view, format, 480, 270);
        }
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let lost = std::mem::take(&mut *failures.lock().expect("failures"));
        problems.extend(lost.iter().map(|error| format!("{}: {error}", path.display())));
        let left_out =
            renderer.problems().into_iter().filter(|problem| !problem.contains("film") && !problem.contains("font"));
        problems.extend(left_out.map(|problem| format!("{}: {problem}", path.display())));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
