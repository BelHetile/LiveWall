use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::Value;

use super::created::{collect_registered_assets, normalize_asset_key};
use super::load::LoadStats;
use super::resources::SceneResources;
use super::structural::obj_can_become_visible;
use super::transforms::is_ancestor_visible;
use super::values::dynamic_to_bool;
use crate::doc::{
    EffectDefinition, MaterialDefinition, MaterialPass, ModelDefinition, SceneDocument, SceneObject,
};
use crate::format::{TEX_FLAG_CLAMP_UVS, TexFile, TexSpriteFrame};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::texture::{GpuTexture, upload_raw_2d};
use crate::render::video_tex::{Movie, VideoTexturePlayer};

pub(super) const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub(super) const MAX_RT_DIM: u32 = 4096;

pub(super) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

#[derive(Default)]
pub(super) struct RenderTargetPool {
    pub(super) slots: HashMap<(u32, u32), Vec<Arc<GpuTexture>>>,
}

impl RenderTargetPool {
    pub(super) fn get_or_alloc(
        &mut self,
        gpu: &GpuContext,
        w: u32,
        h: u32,
        slot: usize,
    ) -> Arc<GpuTexture> {
        let key = (w.max(1), h.max(1));
        let entry = self.slots.entry(key).or_default();
        while entry.len() <= slot {
            let idx = entry.len();
            entry.push(Arc::new(GpuTexture::render_target(
                gpu,
                key.0,
                key.1,
                OFFSCREEN_FORMAT,
                &format!("rt-pool-{}x{}-{idx}", key.0, key.1),
            )));
        }
        return Arc::clone(&entry[slot]);
    }
}

const DEFAULT_FRAME_TIME: f32 = 1.0 / 30.0;

fn frame_duration(frame: &TexSpriteFrame) -> f32 {
    if frame.frame_time > 1e-4 {
        return frame.frame_time;
    }
    return DEFAULT_FRAME_TIME;
}

type SpriteFrame = ([f32; 2], [f32; 4], usize);

pub(super) const WHOLE_TEXTURE: SpriteFrame = ([0.0, 0.0], [1.0, 0.0, 0.0, 1.0], 0);

pub(super) struct SpriteSheetAnim {
    pub(super) frames: Vec<TexSpriteFrame>,
    pub(super) total_duration: f32,
    pub(super) page_sizes: Vec<(u32, u32)>,
    pub(super) frame_override: Cell<Option<usize>>,
    pub(super) page_textures: Vec<Arc<GpuTexture>>,
}

impl SpriteSheetAnim {
    pub(super) fn load(res: &mut SceneResources<'_>, name: &str) -> Option<Self> {
        let (resolved, bytes) = res.assets.read_texture_bytes(name)?;
        let file = TexFile::from_bytes(&bytes).ok()?;
        let frames = file.spritesheet.as_ref()?.frames.clone();
        let last_page = frames.iter().map(|f| f.image_id as usize).max()?;
        let mut pages = Vec::with_capacity(last_page + 1);
        for page in 0..=last_page.min(file.images.len().saturating_sub(1)) {
            let label = format!("{resolved}#page{page}");
            match GpuTexture::from_tex_image_capped(res.gpu, &file, page, &label, None) {
                Ok(texture) => pages.push(Arc::new(texture)),
                Err(error) => tracing::warn!("cannot load {label}: {error}"),
            }
        }
        res.stats.count_texture(pages.first()?);
        let total_duration: f32 = frames.iter().map(frame_duration).sum();
        return Some(Self {
            frames,
            total_duration: total_duration.max(DEFAULT_FRAME_TIME),
            page_sizes: pages.iter().map(|page| page.texture_size).collect(),
            frame_override: Cell::new(None),
            page_textures: pages,
        });
    }

    pub(super) fn first_frame_size(&self) -> [f32; 2] {
        let frame = &self.frames[0];
        return [
            frame.width.abs().max(frame.width_y.abs()).max(1.0),
            frame.height.abs().max(frame.height_x.abs()).max(1.0),
        ];
    }

    pub(super) fn evaluate(&self, time_sec: f32) -> SpriteFrame {
        if self.frames.is_empty() {
            return WHOLE_TEXTURE;
        }
        let chosen = if let Some(forced) = self.frame_override.get() {
            &self.frames[forced.min(self.frames.len() - 1)]
        } else {
            let t = if self.total_duration > 1e-5 {
                time_sec.rem_euclid(self.total_duration)
            } else {
                0.0
            };
            let mut acc = 0.0f32;
            let mut picked = &self.frames[0];
            for f in &self.frames {
                acc += frame_duration(f);
                if t < acc {
                    picked = f;
                    break;
                }
            }
            picked
        };
        let page_idx = (chosen.image_id as usize).min(self.page_sizes.len().saturating_sub(1));
        let (pw, ph) = self.page_sizes.get(page_idx).copied().unwrap_or((1, 1));
        let tw = pw.max(1) as f32;
        let th = ph.max(1) as f32;
        let trans = [chosen.x / tw, chosen.y / th];
        let rot = [
            chosen.width / tw,
            chosen.width_y / th,
            chosen.height_x / tw,
            chosen.height / th,
        ];
        return (trans, rot, page_idx);
    }
}

pub(super) struct DepthTarget {
    pub(super) size: (u32, u32),
    pub(super) view: wgpu::TextureView,
}

impl DepthTarget {
    pub(super) fn new(device: &wgpu::Device, label: &str, size: (u32, u32)) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        return Self {
            size,
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
        };
    }
}

pub(super) fn read_texture_rgba(gpu: &GpuContext, texture: &GpuTexture) -> Option<Vec<u8>> {
    if texture.format != wgpu::TextureFormat::Rgba8Unorm {
        return None;
    }
    let (width, height) = texture.texture_size;
    let unpadded_bpr = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("particle-image-readback"),
        size: u64::from(padded_bpr) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("particle-image-readback-encoder"),
        });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue().submit(Some(encoder.finish()));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
    rx.recv().ok()?.ok()?;
    let mapped = slice.get_mapped_range().ok()?;
    let mut rgba = Vec::with_capacity((unpadded_bpr as usize) * (height as usize));
    for row in 0..(height as usize) {
        let start = row * (padded_bpr as usize);
        rgba.extend_from_slice(&mapped[start..start + (unpadded_bpr as usize)]);
    }
    drop(mapped);
    buffer.unmap();
    return Some(rgba);
}

pub(super) fn resolve_rt_ref(
    name: &str,
    prev_or_next_rt: &Arc<GpuTexture>,
    scene_rt: Option<&Arc<GpuTexture>>,
    fbo_map: &HashMap<String, Arc<GpuTexture>>,
) -> Option<Arc<GpuTexture>> {
    if name.eq_ignore_ascii_case("previous") || name.starts_with("_rt_imageLayerComposite") {
        return Some(Arc::clone(prev_or_next_rt));
    }
    if name == "_rt_FullFrameBuffer" || name == "_rt_MipMappedFrameBuffer" {
        return scene_rt
            .map(Arc::clone)
            .or_else(|| Some(Arc::clone(prev_or_next_rt)));
    }
    return fbo_map.get(name).map(Arc::clone);
}

pub(super) fn preload_scene_textures_parallel(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    doc: &SceneDocument,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
    has_dynamic_layer_scripts: bool,
    max_uncompressed_dim: Option<u32>,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    stats: &mut LoadStats,
) {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut refs: Vec<String> = Vec::new();
    let mut push_ref = |r: &str| {
        if !r.is_empty() && !r.starts_with("_rt_") && seen.insert(r.to_string()) {
            refs.push(r.to_string());
        }
    };

    for obj in &doc.objects {
        let vis = has_dynamic_layer_scripts
            || obj_can_become_visible(obj)
            || (obj
                .visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, user_props))
                .unwrap_or(true)
                && is_ancestor_visible(obj.parent, obj_by_id, user_props));
        if !vis {
            continue;
        }
        if let Some(model_path) = obj
            .image
            .as_deref()
            .or(obj.model.as_deref())
            .or(obj.sprite.as_deref())
            && let Some(model_txt) = assets.read_text(model_path)
            && let Ok(model_def) = ModelDefinition::parse_str(&model_txt)
            && let Some(mat_path) = model_def.material.as_deref()
            && let Some(mat_txt) = assets.read_text(mat_path)
            && let Ok(mat_def) = MaterialDefinition::parse_str(&mat_txt)
        {
            for pass in &mat_def.passes {
                for t in pass.textures.iter().flatten() {
                    push_ref(t);
                }
            }
        }
        for eff in &obj.effects {
            let eff_vis = eff
                .visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, user_props))
                .unwrap_or(true);
            if !eff_vis {
                continue;
            }
            for pass in &eff.passes {
                for t in pass.textures.iter().flatten() {
                    push_ref(t);
                }
            }
            if let Some(eff_text) = assets.read_text(&eff.file)
                && let Ok(eff_def) = EffectDefinition::parse_str(&eff_text)
            {
                for pass in &eff_def.passes {
                    for t in pass.textures.iter().flatten() {
                        push_ref(t);
                    }
                    if let Some(mat_path) = pass.material.as_deref()
                        && let Some(mat_text) =
                            assets.read_effect_material_text(&eff.file, mat_path)
                        && let Ok(mat_def) = MaterialDefinition::parse_str(&mat_text)
                    {
                        for mat_pass in &mat_def.passes {
                            for t in mat_pass.textures.iter().flatten() {
                                push_ref(t);
                            }
                        }
                    }
                }
            }
        }
    }
    for asset_path in collect_registered_assets(doc) {
        let lower = normalize_asset_key(&asset_path);
        if lower.starts_with("fonts/") || lower.starts_with("particles/") {
            continue;
        }
        let mat_path = if lower.starts_with("materials/") {
            Some(asset_path.clone())
        } else {
            assets
                .read_text(&asset_path)
                .and_then(|text| ModelDefinition::parse_str(&text).ok())
                .and_then(|model| return model.material)
        };
        let Some(mat_path) = mat_path else {
            continue;
        };
        let Some(mat_text) = assets.read_text(&mat_path) else {
            continue;
        };
        let Ok(mat_def) = MaterialDefinition::parse_str(&mat_text) else {
            continue;
        };
        for mat_pass in &mat_def.passes {
            for t in mat_pass.textures.iter().flatten() {
                push_ref(t);
            }
        }
    }

    if refs.len() < 2 {
        return;
    }

    let mut job_idx_by_resolved: HashMap<String, usize> = HashMap::new();
    let mut jobs: Vec<(Vec<String>, String, String)> = Vec::new();
    for tex_ref in refs {
        let Some(resolved) = assets.resolve_texture_path(&tex_ref) else {
            continue;
        };
        let canonical = crate::render::texture::normalize_texture_cache_key(&resolved);
        if let Some(&existing_idx) = job_idx_by_resolved.get(&canonical) {
            jobs[existing_idx].0.push(tex_ref);
        } else {
            let idx = jobs.len();
            job_idx_by_resolved.insert(canonical.clone(), idx);
            jobs.push((vec![tex_ref], canonical, resolved));
        }
    }
    if jobs.len() < 2 {
        return;
    }

    let worker_count = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .min(8)
        .min(jobs.len());
    type PreloadedTex = (Vec<String>, String, Arc<GpuTexture>);
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<PreloadedTex>> =
        std::sync::Mutex::new(Vec::with_capacity(jobs.len()));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= jobs.len() {
                        break;
                    }
                    let (ref aliases, ref canonical, ref resolved) = jobs[i];
                    let tf = {
                        let Some(bytes) = assets.read_bytes(resolved) else {
                            continue;
                        };
                        let Ok(tf) = TexFile::from_bytes(&bytes) else {
                            continue;
                        };
                        tf
                    };
                    if tf.video_mp4_bytes().is_some()
                        || tf.images.len() > 1
                        || tf.spritesheet.is_some()
                    {
                        continue;
                    }
                    if let Ok(gpu_tex) =
                        GpuTexture::from_tex_file_capped(gpu, &tf, resolved, max_uncompressed_dim)
                        && let Ok(mut guard) = results.lock()
                    {
                        guard.push((aliases.clone(), canonical.clone(), Arc::new(gpu_tex)));
                    }
                }
            });
        }
    });

    if let Ok(decoded) = results.into_inner() {
        for (aliases, canonical, arc) in decoded {
            if arc.is_bc_compressed {
                stats.bc_textures += 1;
            } else {
                stats.uncompressed_textures += 1;
            }
            tex_cache.insert(canonical, Arc::clone(&arc));
            for tex_ref in aliases {
                tex_cache.insert(tex_ref, Arc::clone(&arc));
            }
        }
    }
}

pub(super) fn try_load_or_cache_texture(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    tex_ref: &str,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    max_uncompressed_dim: Option<u32>,
    stats: &mut LoadStats,
) -> Option<Arc<GpuTexture>> {
    let media_slot = media_ref_slot(tex_ref);
    if media_slot != 0 {
        return Some(media_placeholder(gpu, media_slot));
    }
    if let Some(cached) = tex_cache.get(tex_ref) {
        return Some(Arc::clone(cached));
    }
    let (resolved_path, bytes) = assets.read_texture_bytes(tex_ref)?;
    let canonical_key = crate::render::texture::normalize_texture_cache_key(&resolved_path);
    if let Some(cached) = tex_cache.get(&canonical_key) {
        let arc = Arc::clone(cached);
        tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
        return Some(arc);
    }
    let is_mp4 = bytes.get(4..8) == Some(b"ftyp");
    let is_gif = bytes.starts_with(b"GIF8");
    if !is_mp4
        && !is_gif
        && let Some(texture) = load_plain_image(gpu, &bytes, &resolved_path, max_uncompressed_dim)
    {
        stats.uncompressed_textures += 1;
        let arc = Arc::new(texture);
        tex_cache.insert(canonical_key, Arc::clone(&arc));
        tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
        return Some(arc);
    }
    let parsed = if is_mp4 || is_gif {
        None
    } else {
        match TexFile::from_bytes(&bytes) {
            Ok(tf) => Some(tf),
            Err(err) => {
                tracing::warn!(texture = %tex_ref, error = %err, "failed to parse texture");
                return None;
            }
        }
    };
    let movie = match &parsed {
        None if is_gif => Some(Movie::Gif(&bytes)),
        None => Some(Movie::Mp4(&bytes)),
        Some(tf) => tf.video_mp4_bytes().map(Movie::Mp4),
    };
    let flags = parsed
        .as_ref()
        .map_or(TEX_FLAG_CLAMP_UVS, |tf| tf.header.flags_raw);
    if let Some(movie) = movie {
        match VideoTexturePlayer::open(
            gpu,
            &movie,
            flags,
            &resolved_path,
            stats.max_video_tex_dim.or(max_uncompressed_dim),
        ) {
            Ok((player, gpu_tex)) => {
                stats.uncompressed_textures += 1;
                let arc = Arc::new(gpu_tex);
                tex_cache.insert(canonical_key, Arc::clone(&arc));
                tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
                stats.video_textures.push((Arc::clone(&arc), player));
                return Some(arc);
            }
            Err(err) => {
                {
                    stats.unsupported_video_texture = Some(format!("{tex_ref}: {err}"));
                }
                tracing::warn!(
                    texture = %tex_ref,
                    error = %err,
                    "failed to decode embedded MP4 .tex video stream"
                );
                return None;
            }
        }
    }
    let tf = parsed?;
    match GpuTexture::from_tex_file_capped(gpu, &tf, &resolved_path, max_uncompressed_dim) {
        Ok(gpu_tex) => {
            if gpu_tex.is_bc_compressed {
                stats.bc_textures += 1;
            } else {
                stats.uncompressed_textures += 1;
            }
            let arc = Arc::new(gpu_tex);
            tex_cache.insert(canonical_key, Arc::clone(&arc));
            tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
            return Some(arc);
        }
        Err(err) => {
            tracing::warn!(texture = %tex_ref, error = %err, "failed to upload texture");
            return None;
        }
    }
}

impl MaterialPass {
    pub fn with_user_textures(
        mut self,
        assets: &SceneAssetSource,
        user_props: &BTreeMap<String, Value>,
    ) -> Self {
        apply_user_textures(&mut self.textures, &self.usertextures, assets, user_props);
        return self;
    }
}

const MEDIA_THUMB_REF: &str = "\u{1}$mediaThumbnail";

const MEDIA_PREV_REF: &str = "\u{1}$mediaPreviousThumbnail";

fn media_ref_slot(tex_ref: &str) -> u8 {
    return match tex_ref {
        MEDIA_THUMB_REF => 1,
        MEDIA_PREV_REF => 2,
        _ => 0,
    };
}

fn media_placeholder(gpu: &GpuContext, slot: u8) -> Arc<GpuTexture> {
    let mut texture = GpuTexture::solid_rgba(gpu, [255, 255, 255, 255], "media-placeholder");
    texture.media_slot = slot;
    return Arc::new(texture);
}

pub(super) fn apply_user_textures(
    textures: &mut Vec<Option<String>>,
    user_textures: &[Value],
    assets: &SceneAssetSource,
    user_props: &BTreeMap<String, Value>,
) {
    for (slot, entry) in user_textures.iter().enumerate() {
        let name = entry
            .as_str()
            .or_else(|| entry.get("name")?.as_str())
            .unwrap_or_default();
        let system = match name {
            "$mediaThumbnail" => Some(MEDIA_THUMB_REF),
            "$mediaPreviousThumbnail" => Some(MEDIA_PREV_REF),
            _ => None,
        };
        if let Some(marker) = system {
            if textures.len() <= slot {
                textures.resize(slot + 1, None);
            }
            textures[slot] = Some(marker.to_string());
            continue;
        }
        let picked = user_props
            .get(name)
            .and_then(Value::as_str)
            .filter(|file| !file.is_empty() && assets.resolve_texture_path(file).is_some());
        if let Some(file) = picked {
            if textures.len() <= slot {
                textures.resize(slot + 1, None);
            }
            textures[slot] = Some(file.to_string());
        }
    }
}

pub(super) fn load_plain_image(
    gpu: &GpuContext,
    bytes: &[u8],
    label: &str,
    max_dim: Option<u32>,
) -> Option<GpuTexture> {
    let image = image::load_from_memory(bytes).ok()?;
    let natural_size = (image.width(), image.height());
    let max_dim = max_dim
        .unwrap_or(u32::MAX)
        .min(gpu.device().limits().max_texture_dimension_2d);
    let image = if image.width().max(image.height()) > max_dim {
        image.resize(max_dim, max_dim, image::imageops::FilterType::CatmullRom)
    } else {
        image
    }
    .into_rgba8();
    let size = image.dimensions();
    let mut texture = upload_raw_2d(
        gpu,
        label,
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        size,
        image.as_raw(),
        size.0 * 4,
        size.1,
        TEX_FLAG_CLAMP_UVS,
        false,
        0,
    );
    texture.natural_size = natural_size;
    return Some(texture);
}

pub(super) fn cap_rt_dimensions_to(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
    let w = w.max(1);
    let h = h.max(1);
    let cap = max_dim.clamp(64, MAX_RT_DIM);
    let max_side = w.max(h);
    if max_side <= cap {
        return (w, h);
    }
    let scale = cap as f32 / max_side as f32;
    return (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
}
