use super::math::{Mat4, camera_axes, normalize_vec3};
use crate::doc::{CameraPathsFile, parse_vec3_str};
use crate::render::assets::SceneAssetSource;

#[derive(Debug, Clone, Copy)]
pub(super) enum SceneCameraMode {
    Ortho,
    Perspective {
        eye: [f32; 3],
        center: [f32; 3],
        up: [f32; 3],
        fov_deg: f32,
        near_z: f32,
        far_z: f32,
    },
}

#[derive(Debug, Clone)]
struct CompiledCameraKeyframe {
    timestamp: f32,
    pub(super) eye: [f32; 3],
    pub(super) center: [f32; 3],
    pub(super) up: [f32; 3],
}

#[derive(Debug, Clone)]
pub(super) struct CompiledCameraTrack {
    pub(super) duration: f32,
    keyframes: Vec<CompiledCameraKeyframe>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledCameraPath {
    pub(super) tracks: Vec<CompiledCameraTrack>,
    pub(super) total_duration: f32,
}

impl CompiledCameraPath {
    pub(super) fn load(assets: &SceneAssetSource, path_files: &[String]) -> Option<Self> {
        let mut tracks = Vec::new();
        for rel in path_files {
            let Some(txt) = assets.read_text(rel) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<CameraPathsFile>(&txt) else {
                continue;
            };
            for tr in parsed.paths {
                let mut keyframes: Vec<CompiledCameraKeyframe> = tr
                    .transforms
                    .iter()
                    .filter_map(|kf| {
                        let eye = parse_vec3_str(&kf.eye)?;
                        let center = parse_vec3_str(&kf.center)?;
                        return Some(CompiledCameraKeyframe {
                            timestamp: kf.timestamp,
                            eye,
                            center,
                            up: parse_vec3_str(&kf.up).unwrap_or([0.0, 1.0, 0.0]),
                        });
                    })
                    .collect();
                if keyframes.is_empty() {
                    continue;
                }
                keyframes.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp));
                let last_ts = keyframes.last().map_or(0.0, |k| k.timestamp);
                let dur = if tr.duration > 1e-3 {
                    tr.duration
                } else {
                    last_ts.max(1.0)
                };
                tracks.push(CompiledCameraTrack {
                    duration: dur,
                    keyframes,
                });
            }
        }
        if tracks.is_empty() {
            return None;
        }
        let total_duration: f32 = tracks.iter().map(|t| t.duration).sum();
        return Some(Self {
            tracks,
            total_duration: total_duration.max(1.0),
        });
    }

    pub(super) fn evaluate(&self, time_sec: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let mut t = time_sec.rem_euclid(self.total_duration);
        let mut chosen = &self.tracks[0];
        for tr in &self.tracks {
            if t <= tr.duration {
                chosen = tr;
                break;
            }
            t -= tr.duration;
        }
        let kfs = &chosen.keyframes;
        if kfs.len() == 1 || t <= kfs[0].timestamp {
            return (kfs[0].eye, kfs[0].center, normalize_vec3(kfs[0].up));
        }
        let last = &kfs[kfs.len() - 1];
        if t >= last.timestamp {
            return (last.eye, last.center, normalize_vec3(last.up));
        }
        for pair in kfs.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if t >= a.timestamp && t <= b.timestamp {
                let span = (b.timestamp - a.timestamp).max(1e-5);
                let raw_u = ((t - a.timestamp) / span).clamp(0.0, 1.0);
                let u = raw_u * raw_u * (3.0 - 2.0 * raw_u);
                let lerp3 = |p: [f32; 3], q: [f32; 3]| -> [f32; 3] {
                    return [
                        p[0] + (q[0] - p[0]) * u,
                        p[1] + (q[1] - p[1]) * u,
                        p[2] + (q[2] - p[2]) * u,
                    ];
                };
                return (
                    lerp3(a.eye, b.eye),
                    lerp3(a.center, b.center),
                    normalize_vec3(lerp3(a.up, b.up)),
                );
            }
        }
        return (last.eye, last.center, normalize_vec3(last.up));
    }
}

pub(super) fn camera_object_look_at(
    origin: [f32; 3],
    angles: [f32; 3],
) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let rot = Mat4::rotate_euler_xyz(angles[0], angles[1], angles[2]);
    let forward = normalize_vec3([-rot.0[8], -rot.0[9], -rot.0[10]]);
    let up = normalize_vec3([rot.0[4], rot.0[5], rot.0[6]]);
    let center = [
        origin[0] + forward[0],
        origin[1] + forward[1],
        origin[2] + forward[2],
    ];
    return (origin, center, up);
}

pub(super) type CameraTransforms = ([f32; 3], [f32; 3], [f32; 3]);

#[derive(Clone, Copy)]
pub(super) struct SceneView {
    pub(super) vp: Mat4,
    pub(super) eye: [f32; 3],
    pub(super) right: [f32; 3],
    pub(super) up: [f32; 3],
    pub(super) forward: [f32; 3],
    pub(super) camera: Option<(Mat4, CameraTransforms)>,
}

impl SceneView {
    pub(super) fn ortho(center: [f32; 2], size: [f32; 2]) -> Self {
        let [x, y] = center;
        let (half_w, half_h) = (size[0] * 0.5, size[1] * 0.5);
        return Self {
            vp: Mat4::ortho_wgpu(
                x - half_w,
                x + half_w,
                y - half_h,
                y + half_h,
                -10000.0,
                10000.0,
            ),
            eye: [x, y, 2000.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            camera: None,
        };
    }

    pub(super) fn perspective(projection: Mat4, camera: CameraTransforms) -> Self {
        let (eye, center, camera_up) = camera;
        let (right, up, forward) = camera_axes(camera);
        return Self {
            vp: Mat4::mul(projection, Mat4::look_at_rh(eye, center, camera_up)),
            eye,
            right,
            up,
            forward,
            camera: Some((projection, camera)),
        };
    }
}
