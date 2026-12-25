use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use scene::Error;
use scene::bundle::{self, Bundle};
use scene::package::Package;
use scene::render::Plain;
use scene::render::gpu::Gpu;
use scene::texture::Texture;

fn folders() -> Vec<PathBuf> {
    let Some(root) = std::env::var_os("LW_WE_WORKSHOP") else {
        return Vec::new();
    };
    let entries = std::fs::read_dir(root).expect("workshop folder").flatten().map(|entry| entry.path());
    let mut found: Vec<PathBuf> = entries.filter(|folder| bundle::is_project(folder)).collect();
    found.sort();
    return found;
}

fn is_texture(name: &str) -> bool {
    return Path::new(name).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("tex"));
}

#[test]
fn every_installed_wallpaper_is_recognised() {
    let mut problems = Vec::new();
    let (mut scenes, mut films, mut presets, mut refused, mut textures) = (0, 0, 0, 0, 0);
    for folder in folders() {
        let mut problem = |text: String| problems.push(format!("{}: {text}", folder.display()));
        let packed = match bundle::open(&folder) {
            Ok(Bundle::Scene(packed)) => packed,
            Ok(Bundle::Film { .. }) => {
                films += 1;
                continue;
            }
            Ok(Bundle::Preset(_)) => {
                presets += 1;
                continue;
            }
            Err(Error::Unsupported(_)) => {
                refused += 1;
                continue;
            }
            Err(error) => {
                problem(error.to_string());
                continue;
            }
        };
        scenes += 1;
        if packed.project.title.is_empty() || packed.size.0 < 64 || packed.size.1 < 64 {
            problem(format!("“{}” is {:?}", packed.project.title, packed.size));
        }
        let package = Package::parse(packed.bytes).expect("package");
        for name in package.names().filter(|name| is_texture(name)) {
            textures += 1;
            if let Err(error) = Texture::parse(package.get(name).unwrap_or_default()) {
                problem(format!("{name}: {error}"));
            }
        }
    }
    println!("{scenes} scenes with {textures} textures, {films} films, {presets} presets, {refused} refused");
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
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scene.pkg");
    let mut problems = Vec::new();
    for folder in folders() {
        let Ok(Bundle::Scene(packed)) = bundle::open(&folder) else { continue };
        std::fs::write(&path, &packed.bytes).expect("write");
        let cover = bundle::cover(&path).expect("cover");
        if cover.preview.is_none() || cover.project != packed.project {
            problems.push(format!("{}: the preview or the project is lost", folder.display()));
        }
        let opened = bundle::load(&path, Some(engine.clone())).expect("load");
        let mut renderer = opened.renderer(Rc::clone(&gpu), Rc::new(Plain), &BTreeMap::new());
        for _ in 0..5 {
            renderer.advance(0.1);
            renderer.draw(&target.view, format, 480, 270);
        }
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let lost = std::mem::take(&mut *failures.lock().expect("failures"));
        problems.extend(lost.iter().map(|error| format!("{}: {error}", folder.display())));
        let left_out =
            renderer.problems().into_iter().filter(|problem| !problem.contains("film") && !problem.contains("font"));
        problems.extend(left_out.map(|problem| format!("{}: {problem}", folder.display())));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
