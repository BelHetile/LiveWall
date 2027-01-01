use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use crate::format::{MdlAnimation, MdlAnimationMode, MdlAttachment, MdlBoneKeyframe, MdlFile};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoneTrs {
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for BoneTrs {
    fn default() -> Self {
        return Self {
            pos: [0.0; 3],
            rot: [0.0; 3],
            scale: [1.0; 3],
        };
    }
}

#[derive(Debug, Clone)]
enum BlendCurve {
    Constant(f32),
    Timeline {
        fps: f32,
        length: f32,
        mode: MdlAnimationMode,
        keys: Vec<(f32, f32)>,
    },
}

impl BlendCurve {
    fn eval(&self, time_sec: f32) -> f32 {
        match self {
            Self::Constant(v) => return *v,
            Self::Timeline {
                fps,
                length,
                mode,
                keys,
            } => {
                if keys.is_empty() {
                    return 0.0;
                }
                if keys.len() == 1 || *length <= 0.0 || *fps <= 0.0 {
                    return keys[0].1;
                }
                let frame = wrap_frame(time_sec * fps, *length, *mode);
                if frame <= keys[0].0 {
                    return keys[0].1;
                }
                if let Some(last) = keys.last()
                    && frame >= last.0
                {
                    return last.1;
                }
                for pair in keys.windows(2) {
                    let (f0, v0) = pair[0];
                    let (f1, v1) = pair[1];
                    if frame >= f0 && frame <= f1 {
                        let span = (f1 - f0).max(1e-6);
                        let t = ((frame - f0) / span).clamp(0.0, 1.0);
                        return v0 + (v1 - v0) * t;
                    }
                }
                return keys[0].1;
            }
        }
    }
}

#[derive(Debug, Clone)]
struct PuppetAnimLayer {
    source_index: usize,
    animation_id: u32,
    additive: bool,
    rate: f32,
    blend: BlendCurve,
}

#[derive(Debug, Clone, Copy)]
struct ScriptBoneWrite {
    local: bool,
    bone: usize,
    matrix: [f32; 16],
}

#[derive(Debug, Clone)]
struct PuppetScratch {
    cur_trs: Vec<BoneTrs>,
    base_local_mats: Vec<[f32; 16]>,
    local_mats: Vec<[f32; 16]>,
    world_pose: Vec<[f32; 16]>,
    moved: Vec<bool>,
    out_bytes: Vec<u8>,
    cached_pose_time_bits: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct PuppetRig {
    parents: Vec<i32>,
    order: Vec<usize>,
    inv_bind_world: Vec<[f32; 16]>,
    default_local_trs: Vec<BoneTrs>,
    attachments: Vec<MdlAttachment>,
    animations: HashMap<u32, MdlAnimation>,
    layers: Vec<PuppetAnimLayer>,
    script_writes: RefCell<Vec<ScriptBoneWrite>>,
    scratch: RefCell<PuppetScratch>,
}

impl PuppetRig {
    pub fn from_mdl(
        mdl: &MdlFile,
        anim_layers_json: &[Value],
        user_props: &BTreeMap<String, Value>,
    ) -> Option<Self> {
        let skel = mdl.skeleton.as_ref()?;
        let bone_count = skel.bones.len();
        if bone_count == 0 {
            return None;
        }

        let parents: Vec<i32> = skel.bones.iter().map(|b| b.parent).collect();
        let order = bone_order(&parents);
        let bind_locals: Vec<[f32; 16]> = skel.bones.iter().map(|b| b.bind_local_matrix).collect();
        let mut bind_world = vec![identity_mat4(); bone_count];
        compute_world_matrices(&parents, &order, &bind_locals, &mut bind_world);
        let inv_bind_world: Vec<[f32; 16]> = bind_world.iter().map(invert_mat4).collect();

        let default_locals = skel
            .default_local_poses
            .as_ref()
            .filter(|poses| poses.len() == bone_count)
            .unwrap_or(&bind_locals);
        let default_local_trs: Vec<BoneTrs> =
            default_locals.iter().map(decompose_mat4_trs).collect();

        let mut animations = HashMap::with_capacity(mdl.animations.len());
        for anim in &mdl.animations {
            animations.insert(anim.id, anim.clone());
        }

        let mut layers = Vec::new();
        for (source_index, entry) in anim_layers_json.iter().enumerate() {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let visible = obj
                .get("visible")
                .is_none_or(|v| resolve_bool_val(v, user_props, true));
            if !visible {
                continue;
            }
            let Some(anim_id) = obj
                .get("animation")
                .and_then(Value::as_u64)
                .map(|id| id as u32)
            else {
                continue;
            };
            let additive = obj
                .get("additive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rate = obj
                .get("rate")
                .map_or(1.0, |v| resolve_f32_val(v, user_props, 1.0));
            let blend = obj.get("blend").map_or(BlendCurve::Constant(1.0), |v| {
                return parse_blend_curve(v, user_props);
            });
            layers.push(PuppetAnimLayer {
                source_index,
                animation_id: anim_id,
                additive,
                rate,
                blend,
            });
        }

        return Some(Self {
            parents,
            order,
            inv_bind_world,
            default_local_trs,
            attachments: mdl.attachments.clone(),
            animations,
            layers,
            script_writes: RefCell::new(Vec::new()),
            scratch: RefCell::new(PuppetScratch {
                cur_trs: vec![BoneTrs::default(); bone_count],
                base_local_mats: vec![identity_mat4(); bone_count],
                local_mats: vec![identity_mat4(); bone_count],
                world_pose: vec![identity_mat4(); bone_count],
                moved: vec![false; bone_count],
                out_bytes: vec![0u8; bone_count * 64],
                cached_pose_time_bits: None,
            }),
        });
    }

    pub fn bone_count(&self) -> usize {
        return self.parents.len();
    }

    pub fn has_attachments(&self) -> bool {
        return !self.attachments.is_empty();
    }

    pub fn set_script_writes(&self, writes: &[(bool, usize, [f32; 16])]) {
        let mut out = self.script_writes.borrow_mut();
        out.clear();
        for &(local, bone, matrix) in writes {
            if bone < self.parents.len() && matrix.iter().all(|v| v.is_finite()) {
                out.push(ScriptBoneWrite {
                    local,
                    bone,
                    matrix,
                });
            }
        }
        drop(out);
        self.scratch.borrow_mut().cached_pose_time_bits = None;
    }

    pub fn clear_script_writes(&self) {
        let had = {
            let mut writes = self.script_writes.borrow_mut();
            let had = !writes.is_empty();
            writes.clear();
            had
        };
        if had {
            self.scratch.borrow_mut().cached_pose_time_bits = None;
        }
    }

    pub fn animation_pose(
        &self,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
    ) -> (Vec<[f32; 16]>, Vec<[f32; 16]>) {
        let mut sc = self.scratch.borrow_mut();
        self.fill_animation(&mut sc, time_sec, blend_overrides);
        let bone_count = self.parents.len();
        let PuppetScratch {
            base_local_mats,
            local_mats,
            world_pose,
            ..
        } = &mut *sc;
        local_mats[..bone_count].copy_from_slice(&base_local_mats[..bone_count]);
        compute_world_matrices(&self.parents, &self.order, local_mats, world_pose);
        sc.cached_pose_time_bits = if blend_overrides.iter().any(Option::is_some) {
            None
        } else {
            Some(time_sec.to_bits())
        };
        return (sc.base_local_mats.clone(), sc.world_pose.clone());
    }

    pub fn evaluate_attachment_mat4(
        &self,
        name: &str,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
    ) -> Option<[f32; 16]> {
        let att = self
            .attachments
            .iter()
            .find(|a| a.name == name)
            .or_else(|| {
                return self
                    .attachments
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(name));
            })?;
        let mut sc = self.scratch.borrow_mut();
        self.ensure_world_pose(&mut sc, time_sec, blend_overrides);
        let bi = att.bone_index as usize;
        if bi < sc.world_pose.len() {
            return Some(mul_mat4(&sc.world_pose[bi], &att.local_matrix));
        }
        return Some(att.local_matrix);
    }

    fn fill_animation(
        &self,
        sc: &mut PuppetScratch,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
    ) {
        let bone_count = self.parents.len();
        sc.cur_trs.copy_from_slice(&self.default_local_trs);

        for (layer_idx, layer) in self.layers.iter().enumerate() {
            let Some(clip) = self.animations.get(&layer.animation_id) else {
                continue;
            };
            if clip.bone_tracks.is_empty() {
                continue;
            }
            let raw_weight = blend_overrides
                .get(layer_idx)
                .copied()
                .flatten()
                .unwrap_or_else(|| layer.blend.eval(time_sec));
            let weight = raw_weight.clamp(0.0, 1.0);
            if weight <= 1e-5 {
                continue;
            }

            let raw_frame = time_sec * layer.rate * clip.fps.max(0.0);
            let frame = if clip.frame_count > 0 {
                wrap_frame(raw_frame, clip.frame_count as f32, clip.mode)
            } else {
                0.0
            };

            let track_limit = bone_count.min(clip.bone_tracks.len());
            for bi in 0..track_limit {
                let track = &clip.bone_tracks[bi];
                let Some(kf) = sample_track(track, frame) else {
                    continue;
                };
                let base = self.default_local_trs[bi];
                let dst = &mut sc.cur_trs[bi];
                if layer.additive {
                    for k in 0..3 {
                        dst.pos[k] += (kf.position[k] - base.pos[k]) * weight;
                        dst.rot[k] += (kf.rotation[k] - base.rot[k]) * weight;
                        dst.scale[k] += (kf.scale[k] - base.scale[k]) * weight;
                    }
                } else {
                    for k in 0..3 {
                        dst.pos[k] = dst.pos[k] + (kf.position[k] - dst.pos[k]) * weight;
                        dst.rot[k] = dst.rot[k] + (kf.rotation[k] - dst.rot[k]) * weight;
                        dst.scale[k] = dst.scale[k] + (kf.scale[k] - dst.scale[k]) * weight;
                    }
                }
            }
        }

        for i in 0..bone_count {
            sc.base_local_mats[i] = compose_mat4_trs(&sc.cur_trs[i]);
        }
    }

    fn ensure_world_pose(
        &self,
        sc: &mut PuppetScratch,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
    ) {
        let has_overrides = blend_overrides.iter().any(Option::is_some);
        let has_script = !self.script_writes.borrow().is_empty();
        let time_bits = time_sec.to_bits();
        if !has_overrides && !has_script && sc.cached_pose_time_bits == Some(time_bits) {
            return;
        }

        self.fill_animation(sc, time_sec, blend_overrides);
        let bone_count = self.parents.len();
        let PuppetScratch {
            base_local_mats,
            local_mats,
            world_pose,
            ..
        } = sc;
        local_mats[..bone_count].copy_from_slice(&base_local_mats[..bone_count]);
        compute_world_matrices(&self.parents, &self.order, local_mats, world_pose);
        self.apply_script_writes(sc);
        sc.cached_pose_time_bits = if has_overrides || has_script {
            None
        } else {
            Some(time_bits)
        };
    }

    fn apply_script_writes(&self, sc: &mut PuppetScratch) {
        let writes = self.script_writes.borrow();
        for write in writes.iter() {
            if write.local {
                sc.local_mats[write.bone] = write.matrix;
                sc.moved[write.bone] = true;
            } else {
                self.update_moved_bones(sc);
                sc.world_pose[write.bone] = write.matrix;
            }
        }
        self.update_moved_bones(sc);
    }

    fn update_moved_bones(&self, sc: &mut PuppetScratch) {
        if !sc.moved.contains(&true) {
            return;
        }
        for &bone in &self.order {
            let parent = parent_of(&self.parents, bone);
            if sc.moved[bone] || parent.is_some_and(|parent| sc.moved[parent]) {
                sc.moved[bone] = true;
                sc.world_pose[bone] = match parent {
                    Some(parent) => mul_mat4(&sc.world_pose[parent], &sc.local_mats[bone]),
                    None => sc.local_mats[bone],
                };
            }
        }
        sc.moved.fill(false);
    }

    pub fn has_bone_alpha(&self) -> bool {
        return self.animations.values().any(|a| {
            return a
                .bone_alpha_tracks
                .iter()
                .any(|t| t.iter().any(|&v| (v - 1.0).abs() > 1e-3));
        });
    }

    pub fn evaluate_bone_alphas(
        &self,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
        out: &mut Vec<f32>,
    ) {
        let bone_count = self.parents.len();
        out.clear();
        out.resize(bone_count, 1.0);
        if !self.has_bone_alpha() {
            return;
        }
        for (layer_idx, layer) in self.layers.iter().enumerate() {
            let Some(clip) = self.animations.get(&layer.animation_id) else {
                continue;
            };
            if clip.bone_alpha_tracks.is_empty() {
                continue;
            }
            let weight = blend_overrides
                .get(layer_idx)
                .copied()
                .flatten()
                .unwrap_or_else(|| layer.blend.eval(time_sec))
                .clamp(0.0, 1.0);
            if weight <= 1e-5 {
                continue;
            }
            let raw_frame = time_sec * layer.rate * clip.fps.max(0.0);
            let frame = if clip.frame_count > 0 {
                wrap_frame(raw_frame, clip.frame_count as f32, clip.mode)
            } else {
                0.0
            };
            let limit = bone_count.min(clip.bone_alpha_tracks.len());
            #[allow(clippy::needless_range_loop)]
            for bi in 0..limit {
                let track = &clip.bone_alpha_tracks[bi];
                if track.is_empty() {
                    continue;
                }
                let idx0 = (frame.floor().max(0.0) as usize).min(track.len() - 1);
                let idx1 = (idx0 + 1).min(track.len() - 1);
                let frac = (frame - frame.floor()).clamp(0.0, 1.0);
                let sample = (track[idx0] + (track[idx1] - track[idx0]) * frac).clamp(0.0, 1.0);
                if layer.additive {
                    out[bi] = (out[bi] + (sample - 1.0) * weight).clamp(0.0, 1.0);
                } else {
                    out[bi] = (out[bi] + (sample - out[bi]) * weight).clamp(0.0, 1.0);
                }
            }
        }
    }

    pub fn layer_source_indices(&self) -> Vec<usize> {
        return self.layers.iter().map(|l| l.source_index).collect();
    }

    pub fn evaluate_blend_weights(
        &self,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
        out: &mut Vec<f32>,
    ) {
        let max_channels = self
            .animations
            .values()
            .map(|a| a.extra_tracks.len())
            .max()
            .unwrap_or(0);
        let padded = max_channels.max(1).div_ceil(4) * 4;
        out.clear();
        out.resize(padded, 0.0);

        for (layer_idx, layer) in self.layers.iter().enumerate() {
            let Some(clip) = self.animations.get(&layer.animation_id) else {
                continue;
            };
            if clip.extra_tracks.is_empty() {
                continue;
            }
            let weight = blend_overrides
                .get(layer_idx)
                .copied()
                .flatten()
                .unwrap_or_else(|| layer.blend.eval(time_sec))
                .clamp(0.0, 1.0);
            if weight <= 1e-5 {
                continue;
            }
            let raw_frame = time_sec * layer.rate * clip.fps.max(0.0);
            let frame = if clip.frame_count > 0 {
                wrap_frame(raw_frame, clip.frame_count as f32, clip.mode)
            } else {
                0.0
            };
            for (ch_idx, track) in clip.extra_tracks.iter().enumerate() {
                if track.is_empty() || ch_idx >= out.len() {
                    continue;
                }
                let idx0 = (frame.floor().max(0.0) as usize).min(track.len() - 1);
                let idx1 = (idx0 + 1).min(track.len() - 1);
                let frac = (frame - frame.floor()).clamp(0.0, 1.0);
                let sample = track[idx0] + (track[idx1] - track[idx0]) * frac;
                if layer.additive {
                    out[ch_idx] += sample * weight;
                } else {
                    out[ch_idx] = out[ch_idx] + (sample - out[ch_idx]) * weight;
                }
            }
        }
    }

    pub fn evaluate_bones_std140_into<F: FnOnce(&[u8])>(
        &self,
        time_sec: f32,
        blend_overrides: &[Option<f32>],
        f: F,
    ) {
        let bone_count = self.parents.len();
        let mut sc = self.scratch.borrow_mut();
        self.ensure_world_pose(&mut sc, time_sec, blend_overrides);

        let PuppetScratch {
            world_pose,
            out_bytes,
            ..
        } = &mut *sc;

        #[allow(clippy::needless_range_loop)]
        for i in 0..bone_count {
            let skin = mul_mat4(&world_pose[i], &self.inv_bind_world[i]);
            let base = i * 64;
            write_vec3_pad(&mut out_bytes[base..base + 16], [skin[0], skin[1], skin[2]]);
            write_vec3_pad(
                &mut out_bytes[base + 16..base + 32],
                [skin[4], skin[5], skin[6]],
            );
            write_vec3_pad(
                &mut out_bytes[base + 32..base + 48],
                [skin[8], skin[9], skin[10]],
            );
            write_vec3_pad(
                &mut out_bytes[base + 48..base + 64],
                [skin[12], skin[13], skin[14]],
            );
        }
        f(out_bytes);
    }
}

fn write_vec3_pad(dst: &mut [u8], v: [f32; 3]) {
    dst[0..4].copy_from_slice(&v[0].to_le_bytes());
    dst[4..8].copy_from_slice(&v[1].to_le_bytes());
    dst[8..12].copy_from_slice(&v[2].to_le_bytes());
    dst[12..16].copy_from_slice(&0.0f32.to_le_bytes());
}

fn wrap_frame(raw: f32, length: f32, mode: MdlAnimationMode) -> f32 {
    if length <= 0.0 || !raw.is_finite() {
        return 0.0;
    }
    match mode {
        MdlAnimationMode::Loop => return raw.rem_euclid(length),
        MdlAnimationMode::Mirror => {
            let period = length * 2.0;
            let m = raw.rem_euclid(period);
            if m <= length {
                return m;
            }
            return period - m;
        }
        MdlAnimationMode::Single => return raw.clamp(0.0, length),
    }
}

fn sample_track(track: &[MdlBoneKeyframe], frame: f32) -> Option<MdlBoneKeyframe> {
    if track.is_empty() {
        return None;
    }
    let last = track.len() - 1;
    if last == 0 || frame <= 0.0 {
        return Some(track[0]);
    }
    let f = frame.clamp(0.0, last as f32);
    let i0 = (f.floor() as usize).min(last);
    let i1 = (i0 + 1).min(last);
    let t = (f - i0 as f32).clamp(0.0, 1.0);
    let a = track[i0];
    let b = track[i1];
    return Some(MdlBoneKeyframe {
        position: [
            a.position[0] + (b.position[0] - a.position[0]) * t,
            a.position[1] + (b.position[1] - a.position[1]) * t,
            a.position[2] + (b.position[2] - a.position[2]) * t,
        ],
        rotation: [
            a.rotation[0] + (b.rotation[0] - a.rotation[0]) * t,
            a.rotation[1] + (b.rotation[1] - a.rotation[1]) * t,
            a.rotation[2] + (b.rotation[2] - a.rotation[2]) * t,
        ],
        scale: [
            a.scale[0] + (b.scale[0] - a.scale[0]) * t,
            a.scale[1] + (b.scale[1] - a.scale[1]) * t,
            a.scale[2] + (b.scale[2] - a.scale[2]) * t,
        ],
    });
}

fn parse_blend_curve(val: &Value, user_props: &BTreeMap<String, Value>) -> BlendCurve {
    if let Some(f) = val.as_f64() {
        return BlendCurve::Constant(f as f32);
    }
    if let Some(obj) = val.as_object() {
        if let Some(anim) = obj.get("animation").and_then(Value::as_object)
            && let Some(c0) = anim.get("c0").and_then(Value::as_array)
        {
            let opts = anim.get("options").and_then(Value::as_object);
            let fps = opts
                .and_then(|o| o.get("fps"))
                .and_then(Value::as_f64)
                .unwrap_or(30.0) as f32;
            let length = opts
                .and_then(|o| o.get("length"))
                .and_then(Value::as_f64)
                .unwrap_or(60.0) as f32;
            let mode = match opts
                .and_then(|o| o.get("mode"))
                .and_then(Value::as_str)
                .unwrap_or("loop")
                .to_ascii_lowercase()
                .as_str()
            {
                "mirror" => MdlAnimationMode::Mirror,
                "single" => MdlAnimationMode::Single,
                _ => MdlAnimationMode::Loop,
            };
            let mut keys: Vec<(f32, f32)> = c0
                .iter()
                .filter_map(|k| {
                    let f = k.get("frame")?.as_f64()? as f32;
                    let v = k.get("value")?.as_f64()? as f32;
                    return Some((f, v));
                })
                .collect();
            keys.sort_by(|a, b| a.0.total_cmp(&b.0));
            if !keys.is_empty() {
                return BlendCurve::Timeline {
                    fps,
                    length,
                    mode,
                    keys,
                };
            }
        }
        return BlendCurve::Constant(resolve_f32_val(val, user_props, 1.0));
    }
    return BlendCurve::Constant(1.0);
}

fn resolve_f32_val(val: &Value, user_props: &BTreeMap<String, Value>, default: f32) -> f32 {
    if let Some(f) = val.as_f64() {
        return f as f32;
    }
    if let Some(obj) = val.as_object() {
        if let Some(user_name) = obj.get("user").and_then(Value::as_str)
            && let Some(pv) = user_props.get(user_name)
            && let Some(f) = pv.as_f64()
        {
            return f as f32;
        }
        if let Some(v) = obj.get("value").and_then(Value::as_f64) {
            return v as f32;
        }
    }
    return default;
}

fn resolve_bool_val(val: &Value, user_props: &BTreeMap<String, Value>, default: bool) -> bool {
    if let Some(b) = val.as_bool() {
        return b;
    }
    if let Some(obj) = val.as_object() {
        if let Some(user_name) = obj.get("user").and_then(Value::as_str)
            && let Some(pv) = user_props.get(user_name)
            && let Some(b) = pv.as_bool()
        {
            return b;
        }
        if let Some(b) = obj.get("value").and_then(Value::as_bool) {
            return b;
        }
    }
    return default;
}

fn bone_order(parents: &[i32]) -> Vec<usize> {
    let n = parents.len();
    let mut visited = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut stack = Vec::new();
    for start in 0..n {
        if visited[start] {
            continue;
        }
        stack.clear();
        let mut cur = start as i32;
        while cur >= 0 && (cur as usize) < n && !visited[cur as usize] {
            let index = cur as usize;
            visited[index] = true;
            stack.push(index);
            let parent = parents[index];
            if parent == cur {
                break;
            }
            cur = parent;
        }
        while let Some(index) = stack.pop() {
            order.push(index);
        }
    }
    return order;
}

fn parent_of(parents: &[i32], bone: usize) -> Option<usize> {
    return usize::try_from(parents[bone])
        .ok()
        .filter(|parent| *parent < parents.len() && *parent != bone);
}

pub fn compose_mat4_trs(trs: &BoneTrs) -> [f32; 16] {
    let (sx, cx) = trs.rot[0].sin_cos();
    let (sy, cy) = trs.rot[1].sin_cos();
    let (sz, cz) = trs.rot[2].sin_cos();

    let r00 = cy * cz;
    let r10 = cy * sz;
    let r20 = -sy;

    let r01 = cz * sy * sx - sz * cx;
    let r11 = sz * sy * sx + cz * cx;
    let r21 = cy * sx;

    let r02 = cz * sy * cx + sz * sx;
    let r12 = sz * sy * cx - cz * sx;
    let r22 = cy * cx;

    return [
        r00 * trs.scale[0],
        r10 * trs.scale[0],
        r20 * trs.scale[0],
        0.0,
        r01 * trs.scale[1],
        r11 * trs.scale[1],
        r21 * trs.scale[1],
        0.0,
        r02 * trs.scale[2],
        r12 * trs.scale[2],
        r22 * trs.scale[2],
        0.0,
        trs.pos[0],
        trs.pos[1],
        trs.pos[2],
        1.0,
    ];
}

pub fn decompose_mat4_trs(m: &[f32; 16]) -> BoneTrs {
    let pos = [m[12], m[13], m[14]];
    let mut sx = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
    let mut sy = (m[4] * m[4] + m[5] * m[5] + m[6] * m[6]).sqrt();
    let mut sz = (m[8] * m[8] + m[9] * m[9] + m[10] * m[10]).sqrt();

    let det3 = m[0] * (m[5] * m[10] - m[6] * m[9]) - m[4] * (m[1] * m[10] - m[2] * m[9])
        + m[8] * (m[1] * m[6] - m[2] * m[5]);
    if det3 < 0.0 {
        sx = -sx;
    }

    let inv_sx = if sx.abs() > 1e-6 { 1.0 / sx } else { 0.0 };
    let inv_sy = if sy.abs() > 1e-6 { 1.0 / sy } else { 0.0 };
    let inv_sz = if sz.abs() > 1e-6 { 1.0 / sz } else { 0.0 };
    if sx.abs() <= 1e-6 {
        sx = 1.0;
    }
    if sy.abs() <= 1e-6 {
        sy = 1.0;
    }
    if sz.abs() <= 1e-6 {
        sz = 1.0;
    }

    let r00 = m[0] * inv_sx;
    let r10 = m[1] * inv_sx;
    let r20 = m[2] * inv_sx;
    let r11 = m[5] * inv_sy;
    let r21 = m[6] * inv_sy;
    let r12 = m[9] * inv_sz;
    let r22 = m[10] * inv_sz;

    let ry = (-r20).clamp(-1.0, 1.0).asin();
    let (rx, rz) = if ry.cos().abs() > 1e-5 {
        (r21.atan2(r22), r10.atan2(r00))
    } else {
        ((-r12).atan2(r11), 0.0)
    };

    return BoneTrs {
        pos,
        rot: [rx, ry, rz],
        scale: [sx, sy, sz],
    };
}

fn compute_world_matrices(
    parents: &[i32],
    order: &[usize],
    locals: &[[f32; 16]],
    world: &mut [[f32; 16]],
) {
    for &bone in order {
        world[bone] = match parent_of(parents, bone) {
            Some(parent) => mul_mat4(&world[parent], &locals[bone]),
            None => locals[bone],
        };
    }
}

const fn identity_mat4() -> [f32; 16] {
    return [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
}

fn mul_mat4(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0f32;
            for k in 0..4 {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = sum;
        }
    }
    return out;
}

pub(crate) fn invert_mat4(m: &[f32; 16]) -> [f32; 16] {
    let mut aug = [[0.0f64; 8]; 4];
    for r in 0..4 {
        for c in 0..4 {
            aug[r][c] = f64::from(m[c * 4 + r]);
        }
        aug[r][4 + r] = 1.0;
    }

    for i in 0..4 {
        let mut pivot_row = i;
        let mut max_val = aug[i][i].abs();
        for (r, row) in aug.iter().enumerate().skip(i + 1) {
            if row[i].abs() > max_val {
                max_val = row[i].abs();
                pivot_row = r;
            }
        }
        if max_val < 1e-12 {
            return identity_mat4();
        }
        if pivot_row != i {
            aug.swap(i, pivot_row);
        }
        let piv = aug[i][i];
        for val in &mut aug[i] {
            *val /= piv;
        }
        for r in 0..4 {
            if r != i {
                let factor = aug[r][i];
                #[allow(clippy::needless_range_loop)]
                for c in 0..8 {
                    aug[r][c] -= factor * aug[i][c];
                }
            }
        }
    }

    let mut out = [0.0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = aug[r][4 + c] as f32;
        }
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translate_matrix(x: f32, y: f32, z: f32) -> [f32; 16] {
        let mut m = identity_mat4();
        m[12] = x;
        m[13] = y;
        m[14] = z;
        return m;
    }

    #[test]
    fn trs_compose_decompose_and_invert_round_trip() {
        let trs = BoneTrs {
            pos: [120.5, -44.25, 3.0],
            rot: [0.15, -0.22, 0.37],
            scale: [1.25, 0.85, 1.0],
        };
        let mat = compose_mat4_trs(&trs);
        let back = decompose_mat4_trs(&mat);
        for k in 0..3 {
            assert!((trs.pos[k] - back.pos[k]).abs() < 1e-4);
            assert!((trs.rot[k] - back.rot[k]).abs() < 1e-4);
            assert!((trs.scale[k] - back.scale[k]).abs() < 1e-4);
        }

        let inv = invert_mat4(&mat);
        let prod = mul_mat4(&mat, &inv);
        let id = identity_mat4();
        for i in 0..16 {
            assert!((prod[i] - id[i]).abs() < 1e-4);
        }
    }

    #[test]
    fn evaluate_blend_weights_samples_extra_tracks_with_interpolation() {
        let mut anims = HashMap::new();
        anims.insert(
            100,
            MdlAnimation {
                id: 100,
                mode: MdlAnimationMode::Loop,
                fps: 10.0,
                frame_count: 2,
                bone_tracks: Vec::new(),
                extra_tracks: vec![vec![1.0, 0.5, 0.0]],
                bone_alpha_tracks: Vec::new(),
            },
        );
        let rig = PuppetRig {
            parents: vec![-1],
            order: vec![0],
            inv_bind_world: vec![identity_mat4()],
            default_local_trs: vec![BoneTrs::default()],
            attachments: Vec::new(),
            animations: anims,
            layers: vec![PuppetAnimLayer {
                source_index: 0,
                animation_id: 100,
                additive: false,
                rate: 1.0,
                blend: BlendCurve::Constant(1.0),
            }],
            script_writes: RefCell::new(Vec::new()),
            scratch: RefCell::new(PuppetScratch {
                cur_trs: vec![BoneTrs::default()],
                base_local_mats: vec![identity_mat4()],
                local_mats: vec![identity_mat4()],
                world_pose: vec![identity_mat4()],
                moved: vec![false],
                out_bytes: vec![0; 64],
                cached_pose_time_bits: None,
            }),
        };

        let mut weights = Vec::new();
        rig.evaluate_blend_weights(0.0, &[], &mut weights);
        assert_eq!(weights.len(), 4);
        assert!((weights[0] - 1.0).abs() < 1e-5);

        rig.evaluate_blend_weights(0.05, &[], &mut weights);
        assert!((weights[0] - 0.75).abs() < 1e-5);

        rig.evaluate_blend_weights(0.1, &[Some(0.5)], &mut weights);
        assert!((weights[0] - 0.25).abs() < 1e-5);
    }

    #[test]
    fn evaluate_bone_alphas_interpolates_mdla0006_tracks() {
        let mut anims = HashMap::new();
        anims.insert(
            200,
            MdlAnimation {
                id: 200,
                mode: MdlAnimationMode::Loop,
                fps: 10.0,
                frame_count: 2,
                bone_tracks: Vec::new(),
                extra_tracks: Vec::new(),
                bone_alpha_tracks: vec![vec![1.0, 0.6, 0.2]],
            },
        );
        let rig = PuppetRig {
            parents: vec![-1],
            order: vec![0],
            inv_bind_world: vec![identity_mat4()],
            default_local_trs: vec![BoneTrs::default()],
            attachments: Vec::new(),
            animations: anims,
            layers: vec![PuppetAnimLayer {
                source_index: 0,
                animation_id: 200,
                additive: false,
                rate: 1.0,
                blend: BlendCurve::Constant(1.0),
            }],
            script_writes: RefCell::new(Vec::new()),
            scratch: RefCell::new(PuppetScratch {
                cur_trs: vec![BoneTrs::default()],
                base_local_mats: vec![identity_mat4()],
                local_mats: vec![identity_mat4()],
                world_pose: vec![identity_mat4()],
                moved: vec![false],
                out_bytes: vec![0; 64],
                cached_pose_time_bits: None,
            }),
        };
        assert!(rig.has_bone_alpha());
        let mut alphas = Vec::new();
        rig.evaluate_bone_alphas(0.05, &[], &mut alphas);
        assert_eq!(alphas.len(), 1);
        assert!((alphas[0] - 0.8).abs() < 1e-5);
    }

    #[test]
    fn script_bone_writes_combine_with_animation_and_attachments_follow() {
        let mut anims = HashMap::new();
        anims.insert(
            400,
            MdlAnimation {
                id: 400,
                mode: MdlAnimationMode::Loop,
                fps: 10.0,
                frame_count: 1,
                bone_tracks: vec![vec![MdlBoneKeyframe {
                    position: [100.0, 0.0, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                }]],
                extra_tracks: Vec::new(),
                bone_alpha_tracks: Vec::new(),
            },
        );
        let mut hand = identity_mat4();
        hand[14] = 5.0;
        let rig = PuppetRig {
            parents: vec![-1, 0],
            order: vec![0, 1],
            inv_bind_world: vec![identity_mat4(); 2],
            default_local_trs: vec![
                BoneTrs::default(),
                BoneTrs {
                    pos: [0.0, 10.0, 0.0],
                    ..BoneTrs::default()
                },
            ],
            attachments: vec![MdlAttachment {
                bone_index: 1,
                name: "hand".into(),
                local_matrix: hand,
            }],
            animations: anims,
            layers: vec![PuppetAnimLayer {
                source_index: 0,
                animation_id: 400,
                additive: false,
                rate: 1.0,
                blend: BlendCurve::Constant(1.0),
            }],
            script_writes: RefCell::new(Vec::new()),
            scratch: RefCell::new(PuppetScratch {
                cur_trs: vec![BoneTrs::default(); 2],
                base_local_mats: vec![identity_mat4(); 2],
                local_mats: vec![identity_mat4(); 2],
                world_pose: vec![identity_mat4(); 2],
                moved: vec![false; 2],
                out_bytes: vec![0; 128],
                cached_pose_time_bits: None,
            }),
        };
        let posed = rig
            .evaluate_attachment_mat4("hand", 0.1, &[])
            .expect("animated attachment");
        assert!((posed[12] - 100.0).abs() < 1e-4);
        assert!((posed[13] - 10.0).abs() < 1e-4);
        assert!((posed[14] - 5.0).abs() < 1e-4);

        let root_local = translate_matrix(200.0, 0.0, 0.0);
        rig.set_script_writes(&[(true, 0, root_local)]);
        let moved = rig
            .evaluate_attachment_mat4("hand", 0.1, &[])
            .expect("script root attachment");
        assert!((moved[12] - 200.0).abs() < 1e-4);
        assert!((moved[13] - 10.0).abs() < 1e-4);
        assert!((moved[14] - 5.0).abs() < 1e-4);

        rig.set_script_writes(&[(true, 1, translate_matrix(0.0, 30.0, 0.0))]);
        let child_local = rig
            .evaluate_attachment_mat4("hand", 0.1, &[])
            .expect("script child attachment");
        assert!((child_local[12] - 100.0).abs() < 1e-4);
        assert!((child_local[13] - 30.0).abs() < 1e-4);
        assert!((child_local[14] - 5.0).abs() < 1e-4);

        rig.set_script_writes(&[(false, 1, translate_matrix(300.0, 300.0, 0.0))]);
        let world = rig
            .evaluate_attachment_mat4("hand", 0.1, &[])
            .expect("script world attachment");
        assert!((world[12] - 300.0).abs() < 1e-4);
        assert!((world[13] - 300.0).abs() < 1e-4);
        assert!((rig.animation_pose(0.1, &[]).1[0][12] - 100.0).abs() < 1e-4);

        rig.clear_script_writes();
        let cleared = rig
            .evaluate_attachment_mat4("hand", 0.1, &[])
            .expect("cleared attachment");
        assert!((cleared[12] - 100.0).abs() < 1e-4);
        assert!((cleared[13] - 10.0).abs() < 1e-4);
        assert!((cleared[14] - 5.0).abs() < 1e-4);
    }

    #[test]
    fn evaluate_attachment_combines_animated_bone_chain_and_local_offset() {
        let mut anims = HashMap::new();
        anims.insert(
            300,
            MdlAnimation {
                id: 300,
                mode: MdlAnimationMode::Single,
                fps: 10.0,
                frame_count: 1,
                bone_tracks: vec![
                    vec![
                        MdlBoneKeyframe {
                            position: [0.0, 100.0, 0.0],
                            rotation: [0.0; 3],
                            scale: [1.0; 3],
                        },
                        MdlBoneKeyframe {
                            position: [10.0, 120.0, 0.0],
                            rotation: [0.0; 3],
                            scale: [1.0; 3],
                        },
                    ],
                    vec![
                        MdlBoneKeyframe {
                            position: [5.0, 150.0, 0.0],
                            rotation: [0.0; 3],
                            scale: [1.0; 3],
                        },
                        MdlBoneKeyframe {
                            position: [5.0, 150.0, 0.0],
                            rotation: [0.0; 3],
                            scale: [1.0; 3],
                        },
                    ],
                ],
                extra_tracks: Vec::new(),
                bone_alpha_tracks: Vec::new(),
            },
        );
        let mut att_mat = identity_mat4();
        att_mat[12] = -30.0;
        att_mat[13] = 115.0;
        let rig = PuppetRig {
            parents: vec![-1, 0],
            order: vec![0, 1],
            inv_bind_world: vec![identity_mat4(); 2],
            default_local_trs: vec![
                BoneTrs {
                    pos: [0.0, 100.0, 0.0],
                    ..BoneTrs::default()
                },
                BoneTrs {
                    pos: [5.0, 150.0, 0.0],
                    ..BoneTrs::default()
                },
            ],
            attachments: vec![MdlAttachment {
                bone_index: 1,
                name: "head".to_string(),
                local_matrix: att_mat,
            }],
            animations: anims,
            layers: vec![PuppetAnimLayer {
                source_index: 0,
                animation_id: 300,
                additive: false,
                rate: 1.0,
                blend: BlendCurve::Constant(1.0),
            }],
            script_writes: RefCell::new(Vec::new()),
            scratch: RefCell::new(PuppetScratch {
                cur_trs: vec![BoneTrs::default(); 2],
                base_local_mats: vec![identity_mat4(); 2],
                local_mats: vec![identity_mat4(); 2],
                world_pose: vec![identity_mat4(); 2],
                moved: vec![false; 2],
                out_bytes: vec![0; 128],
                cached_pose_time_bits: None,
            }),
        };

        let m0 = rig
            .evaluate_attachment_mat4("head", 0.0, &[])
            .expect("head attachment at t=0");
        assert!((m0[12] - (-25.0)).abs() < 1e-4);
        assert!((m0[13] - 365.0).abs() < 1e-4);

        let m1 = rig
            .evaluate_attachment_mat4("head", 0.1, &[])
            .expect("head attachment at t=0.1");
        assert!((m1[12] - (-15.0)).abs() < 1e-4);
        assert!((m1[13] - 385.0).abs() < 1e-4);
    }
}
