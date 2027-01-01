use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;

use super::SceneRenderer;
use super::layer::{LayerState, LayerValues};
use super::load::SceneLoader;
use super::math::Mat4;
use super::node::SceneNode;
use super::textures::read_texture_rgba;
use super::transforms::TransformEval;
use crate::doc::{ModelDefinition, SceneObject, SceneObjectKind};
use crate::format::{MdlFile, TexFile};
use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::particles::{
    DynamicCollisionModel, ImagePoint, ImageSample, ParticleHandles, ParticleLayer, ParticleM4,
    ParticlePath, ParticleV3, PathHandle, StaticCollisionModel, downsample_rgba, particle_v3,
    points_from_rgba, sample_size,
};
use crate::render::texture::GpuTexture;

pub(super) struct PreparedParticleNode {
    pub(super) state: LayerState,
    pub(super) bindings: ParticleBindings,
    pub(super) layer: Box<ParticleLayer>,
}

#[derive(Clone, Default)]
pub(super) struct ParticleBindings {
    pub(super) owner_idx: usize,
    pub(super) path: Option<ParticlePathSpec>,
    pub(super) images: Vec<ParticleImageSpec>,
    collisions: Vec<ParticleCollisionSpec>,
}

impl ParticleBindings {
    fn world_keys(&self) -> Vec<u32> {
        let mut keys = Vec::new();
        if let Some(path) = &self.path {
            keys.push(path.world_key);
        }
        for image in &self.images {
            keys.push(image.layer_key);
        }
        for collision in &self.collisions {
            keys.push(collision.world_key());
        }
        return keys;
    }
}

#[derive(Clone)]
pub(super) struct ParticlePathSpec {
    pub(super) path: Rc<ParticlePath>,
    world_key: u32,
}

type MaskPixels = Rc<(Vec<u8>, (u32, u32))>;

#[derive(Clone)]
pub(super) struct ParticleImageSpec {
    pub(super) emitter: usize,
    pub(super) layer_id: u64,
    layer_key: u32,
    mask: Option<String>,
    mask_pixels: Option<MaskPixels>,
    pub(super) shared: Option<Arc<GpuTexture>>,
    pub(super) logical_size: (i32, i32),
    pub(super) alignment: Option<String>,
    pub(super) offset: [f32; 2],
}

#[derive(Clone)]
enum ParticleCollisionSpec {
    Dynamic {
        index: usize,
        model_key: u32,
        minimum: ParticleV3,
        maximum: ParticleV3,
    },
    Static {
        index: usize,
        model_key: u32,
        model: Rc<StaticCollisionModel>,
    },
}

impl ParticleCollisionSpec {
    fn world_key(&self) -> u32 {
        return match self {
            Self::Dynamic { model_key, .. } | Self::Static { model_key, .. } => *model_key,
        };
    }
}

pub(super) struct ParticleImageCache {
    points: Option<Rc<Vec<ImagePoint>>>,
    pub(super) size: (i32, i32),
}

struct ParticleModelData {
    pub(super) bounds: Option<(ParticleV3, ParticleV3)>,
    triangles: Vec<[ParticleV3; 3]>,
}

impl SceneLoader<'_> {
    pub(super) fn load_particle(
        &mut self,
        key: u32,
        obj: &SceneObject,
        values: LayerValues,
    ) -> Result<SceneNode, String> {
        let path = obj
            .particle
            .as_deref()
            .ok_or_else(|| "missing particle path".to_string())?;
        let density = f32::from(self.quality.particle_density_percent.clamp(25, 100)) / 100.0;
        let seed = obj.id.unwrap_or(u64::from(key) + 1);
        let behind = self.targets.behind_particles.as_ref();
        let (layer, unsupported) = ParticleLayer::load(
            &mut self.res.particle_loader(behind, density),
            &obj.name,
            path,
            values.brightness,
            obj.instanceoverride.as_ref(),
            seed,
        )
        .ok_or_else(|| format!("particle preset `{path}` unavailable or empty"))?;
        for part in unsupported {
            self.skipped
                .push(format!("[{key}] {:?} ({part})", obj.name));
        }
        if let Some(engine) = self.res.script_engine.as_mut() {
            engine.set_layer_particle(key, &layer.instance_fields());
        }
        self.res.stats.count_particle(&layer);
        let state = self.layer_state(key, obj, values, "", None);
        let bindings = build_particle_bindings(
            self.res.assets,
            obj,
            &self.objects,
            &self.keys,
            &mut self.skipped,
            key as usize,
        );
        return Ok(SceneNode::Particle(Box::new(PreparedParticleNode {
            state,
            bindings,
            layer: Box::new(layer),
        })));
    }
}

fn build_particle_bindings(
    assets: &SceneAssetSource,
    object: &SceneObject,
    objects: &HashMap<u64, &SceneObject>,
    keys: &HashMap<u64, u32>,
    issues: &mut Vec<String>,
    idx: usize,
) -> ParticleBindings {
    let mut bindings = ParticleBindings {
        owner_idx: idx,
        ..ParticleBindings::default()
    };
    for dependency in &object.dependencies {
        let kind = dependency.kind.as_str();
        if !matches!(
            kind,
            "path" | "emitterimage" | "collisionmodel" | "collisionmodelstatic"
        ) {
            continue;
        }
        if kind == "path" && dependency.index.unwrap_or(0) != 0 {
            continue;
        }
        if kind == "path" && bindings.path.is_some() {
            continue;
        }
        let Some(id) = dependency.id else {
            issues.push(format!(
                "[{idx}] {:?} (dependency {kind} has no id)",
                object.name
            ));
            continue;
        };
        let Some(&key) = keys.get(&id) else {
            issues.push(format!(
                "[{idx}] {:?} (dependency {kind} id={id} not found)",
                object.name
            ));
            continue;
        };
        let Some(source) = objects.get(&id) else {
            issues.push(format!(
                "[{idx}] {:?} (dependency {kind} id={id} not found)",
                object.name
            ));
            continue;
        };
        match kind {
            "path" => {
                let Some(value) = source.path.as_ref() else {
                    issues.push(format!(
                        "[{idx}] {:?} (path id={id} has no path data)",
                        object.name
                    ));
                    continue;
                };
                let quality = source.pathquality.unwrap_or(1).clamp(0, 2);
                let path = match value {
                    Value::String(text) => ParticlePath::from_text(text, quality),
                    other => ParticlePath::from_json(other, quality),
                };
                bindings.path = Some(ParticlePathSpec {
                    path: Rc::new(path),
                    world_key: key,
                });
            }
            "emitterimage" => {
                let Some(emitter) = dependency.index.filter(|index| *index >= 0) else {
                    issues.push(format!(
                        "[{idx}] {:?} (dependency emitterimage id={id} has no index)",
                        object.name
                    ));
                    continue;
                };
                if source.kind() != SceneObjectKind::ImageOrModel {
                    issues.push(format!(
                        "[{idx}] {:?} (emitterimage layer id={id} is not an image)",
                        object.name
                    ));
                    continue;
                }
                let mask_pixels = dependency
                    .mask
                    .as_deref()
                    .and_then(|name| return load_mask_pixels(assets, name));
                if dependency.mask.is_some() && mask_pixels.is_none() {
                    issues.push(format!(
                        "[{idx}] {:?} (emitterimage mask {:?} not found)",
                        object.name,
                        dependency.mask.as_deref().unwrap_or("")
                    ));
                }
                let alignment = source.alignment.clone();
                bindings.images.push(ParticleImageSpec {
                    emitter: emitter as usize,
                    layer_id: id,
                    layer_key: key,
                    mask: dependency.mask.clone(),
                    mask_pixels,
                    shared: None,
                    logical_size: (0, 0),
                    alignment,
                    offset: [0.0, 0.0],
                });
            }
            "collisionmodel" | "collisionmodelstatic" => {
                let Some(index) = dependency.index.filter(|index| *index >= 0) else {
                    issues.push(format!(
                        "[{idx}] {:?} (dependency {kind} id={id} has no index)",
                        object.name
                    ));
                    continue;
                };
                let Some(data) = load_particle_model_data(assets, source) else {
                    issues.push(format!(
                        "[{idx}] {:?} ({kind} model id={id} data not found)",
                        object.name
                    ));
                    continue;
                };
                if kind == "collisionmodel" {
                    let (minimum, maximum) = data
                        .bounds
                        .unwrap_or((ParticleV3::splat(-131_072.0), ParticleV3::splat(131_072.0)));
                    bindings.collisions.push(ParticleCollisionSpec::Dynamic {
                        index: index as usize,
                        model_key: key,
                        minimum,
                        maximum,
                    });
                } else {
                    if data.triangles.is_empty() {
                        issues.push(format!(
                            "[{idx}] {:?} (collisionmodelstatic model id={id} has no triangles)",
                            object.name
                        ));
                    }
                    let model = StaticCollisionModel::from_triangles(data.triangles);
                    bindings.collisions.push(ParticleCollisionSpec::Static {
                        index: index as usize,
                        model_key: key,
                        model: Rc::new(model),
                    });
                }
            }
            _ => {}
        }
    }
    return bindings;
}

fn load_mask_pixels(assets: &SceneAssetSource, name: &str) -> Option<MaskPixels> {
    let (_resolved, bytes) = assets.read_texture_bytes(name)?;
    let texture = TexFile::from_bytes(&bytes).ok()?;
    let image = texture.decode_image_to_rgba(0).ok()?;
    return Some(Rc::new((image.pixels, (image.width, image.height))));
}

fn load_particle_model_data(
    assets: &SceneAssetSource,
    object: &SceneObject,
) -> Option<ParticleModelData> {
    let mdl_path = if let Some(path) = object.model.as_deref() {
        path.to_string()
    } else {
        let image = object.image.as_deref()?;
        let text = assets.read_text(image)?;
        let definition = ModelDefinition::parse_str(&text).ok()?;
        definition.puppet?
    };
    let bytes = assets.read_bytes(&mdl_path)?;
    let mdl = MdlFile::from_bytes(&bytes).ok()?;
    let mut minimum = [f32::INFINITY; 3];
    let mut maximum = [f32::NEG_INFINITY; 3];
    let mut any = false;
    let mut triangles = Vec::new();
    for submesh in &mdl.submeshes {
        for vertex in &submesh.vertices {
            if vertex.position.iter().all(|value| value.is_finite()) {
                any = true;
                for axis in 0..3 {
                    minimum[axis] = minimum[axis].min(vertex.position[axis]);
                    maximum[axis] = maximum[axis].max(vertex.position[axis]);
                }
            }
        }
        let count = if submesh.indices.is_empty() {
            submesh.vertices.len()
        } else {
            submesh.indices.len()
        };
        let mut corner = 0usize;
        while corner + 2 < count {
            let index = |position: usize| {
                return if submesh.indices.is_empty() {
                    Some(position)
                } else {
                    submesh.indices.get(position).map(|value| *value as usize)
                };
            };
            let positions: Vec<[f32; 3]> = (corner..corner + 3)
                .filter_map(|position| {
                    return index(position)
                        .and_then(|slot| submesh.vertices.get(slot))
                        .map(|vertex| vertex.position);
                })
                .collect();
            corner += 3;
            if positions.len() != 3 {
                continue;
            }
            let points: [ParticleV3; 3] = std::array::from_fn(|axis| {
                return particle_v3(positions[axis][0], positions[axis][1], positions[axis][2]);
            });
            let normal = (points[1] - points[0]).cross(points[2] - points[0]);
            if points.iter().all(|point| point.is_finite()) && normal != ParticleV3::ZERO {
                triangles.push(points);
            }
        }
    }
    let bounds = any.then(|| {
        return (
            particle_v3(minimum[0], minimum[1], minimum[2]),
            particle_v3(maximum[0], maximum[1], maximum[2]),
        );
    });
    return Some(ParticleModelData { bounds, triangles });
}

fn sample_particle_image(
    gpu: &GpuContext,
    shared: &GpuTexture,
    spec: &ParticleImageSpec,
) -> Option<Rc<Vec<ImagePoint>>> {
    let (width, height) = shared.texture_size;
    if width == 0 || height == 0 {
        return None;
    }
    let rgba = read_texture_rgba(gpu, shared)?;
    let layer = spec.logical_size;
    let (size, scale) = sample_size(layer);
    let mask = spec
        .mask_pixels
        .as_ref()
        .map(|pixels| return (pixels.0.as_slice(), pixels.1));
    let downsampled = downsample_rgba(&rgba, (width, height), (size.0 as u32, size.1 as u32), mask);
    return Some(Rc::new(points_from_rgba(&downsampled, size, scale, layer)));
}

impl SceneRenderer {
    pub(super) fn evaluate_particle_worlds(
        &self,
        time_sec: f32,
        parallax: [f32; 2],
    ) -> HashMap<u32, Mat4> {
        let keys: Vec<u32> = self
            .nodes
            .iter()
            .filter_map(|node| match node {
                SceneNode::Particle(particle) => return Some(particle.bindings.world_keys()),
                _ => return None,
            })
            .flatten()
            .collect();
        if keys.is_empty() {
            return HashMap::new();
        }
        let entries = self.transform_entries.borrow();
        let created = self.created_layers.borrow();
        let mut eval = TransformEval {
            nodes: &self.nodes,
            entries: &entries,
            created: &created,
            time_sec,
            parallax,
            done: HashMap::new(),
        };
        let mut worlds = HashMap::new();
        for key in keys {
            worlds
                .entry(key)
                .or_insert_with(|| return eval.world(key).0);
        }
        return worlds;
    }

    pub(super) fn particle_handles(
        &self,
        gpu: &GpuContext,
        bindings: &ParticleBindings,
        worlds: &HashMap<u32, Mat4>,
        scene_frame: u32,
    ) -> Rc<ParticleHandles> {
        let mut handles = ParticleHandles::default();
        if let Some(spec) = &bindings.path
            && let Some(world) = worlds.get(&spec.world_key)
        {
            handles.path = Some(PathHandle {
                path: Rc::clone(&spec.path),
                world: ParticleM4(world.0),
            });
        }
        if !bindings.images.is_empty() {
            let mut cache = self.particle_images.borrow_mut();
            for spec in &bindings.images {
                let Some(shared) = &spec.shared else {
                    continue;
                };
                let key = (spec.layer_id, spec.mask.clone());
                let stale = cache.get(&key).is_none_or(|entry| {
                    return entry.points.is_none() || entry.size != spec.logical_size;
                });
                if stale
                    && scene_frame > 0
                    && let Some(points) = sample_particle_image(gpu, shared, spec)
                {
                    cache.insert(
                        key.clone(),
                        ParticleImageCache {
                            points: Some(points),
                            size: spec.logical_size,
                        },
                    );
                }
                let Some(entry) = cache.get(&key) else {
                    continue;
                };
                let Some(points) = &entry.points else {
                    continue;
                };
                let Some(world) = worlds.get(&spec.layer_key) else {
                    continue;
                };
                let aligned =
                    Mat4::mul(*world, Mat4::translate(spec.offset[0], spec.offset[1], 0.0));
                handles.images.insert(
                    spec.emitter,
                    Rc::new(ImageSample {
                        points: Rc::clone(points),
                        world: ParticleM4(aligned.0),
                        bones: Vec::new(),
                    }),
                );
            }
        }
        for spec in &bindings.collisions {
            match spec {
                ParticleCollisionSpec::Dynamic {
                    index,
                    model_key,
                    minimum,
                    maximum,
                } => {
                    let Some(world) = worlds.get(model_key) else {
                        continue;
                    };
                    let mut model = DynamicCollisionModel::new(
                        ParticleV3(minimum.0),
                        ParticleV3(maximum.0),
                        Vec::new(),
                    );
                    model.world = ParticleM4(world.0);
                    handles.collision_models.insert(*index, Rc::new(model));
                }
                ParticleCollisionSpec::Static {
                    index,
                    model_key,
                    model,
                } => {
                    let Some(world) = worlds.get(model_key) else {
                        continue;
                    };
                    handles
                        .static_collision_models
                        .insert(*index, Rc::new(model.with_world(ParticleM4(world.0))));
                }
            }
        }
        return Rc::new(handles);
    }

    pub(super) fn mark_particle_images_stale(
        &self,
        bindings: &ParticleBindings,
        emitters: &[usize],
    ) {
        if bindings.images.is_empty() {
            return;
        }
        let mut cache = self.particle_images.borrow_mut();
        for spec in &bindings.images {
            if emitters.contains(&spec.emitter)
                && let Some(entry) = cache.get_mut(&(spec.layer_id, spec.mask.clone()))
            {
                entry.points = None;
            }
        }
    }
}
