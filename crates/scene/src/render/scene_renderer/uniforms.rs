use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use super::camera::SceneView;
use super::frame::FrameContext;
use super::layer::LayerState;
use super::layer_scripts::time_of_day;
use super::math::{Mat4, inverse_or_identity};
use crate::render::texture::GpuTexture;
use crate::render::we_shader::ReflectedUniform;

#[derive(Clone, Copy)]
pub(super) struct DrawUniforms<'a> {
    pub(super) view: SceneView,
    pub(super) mvp: Mat4,
    pub(super) effect_mvp: Mat4,
    pub(super) model: Mat4,
    pub(super) effect_tex_proj: Mat4,
    pub(super) color: [f32; 3],
    pub(super) brightness: f32,
    pub(super) alpha: f32,
    pub(super) viewport: [f32; 2],
    pub(super) texel_viewport: [f32; 2],
    pub(super) tex0_translation: [f32; 2],
    pub(super) tex0_rotation: [f32; 4],
    pub(super) bones_std140: Option<&'a [u8]>,
    pub(super) bone_alphas: Option<&'a [f32]>,
    pub(super) blend_weights: &'a [f32],
}

impl DrawUniforms<'_> {
    pub(super) fn new(view: SceneView, model: Mat4, viewport: [f32; 2]) -> Self {
        let mvp = Mat4::mul(view.vp, model);
        return Self {
            view,
            mvp,
            effect_mvp: mvp,
            model,
            effect_tex_proj: Mat4::identity(),
            color: [1.0; 3],
            brightness: 1.0,
            alpha: 1.0,
            viewport,
            texel_viewport: viewport,
            tex0_translation: [0.0; 2],
            tex0_rotation: [1.0, 0.0, 0.0, 1.0],
            bones_std140: None,
            bone_alphas: None,
            blend_weights: &[],
        };
    }

    pub(super) const fn tinted(mut self, state: &LayerState) -> Self {
        self.color = state.color.get();
        self.brightness = state.brightness.get();
        self.alpha = state.alpha.get();
        return self;
    }
}

pub(super) struct UniformEvalContext<'a> {
    pub(super) frame: &'a FrameContext<'a>,
    pub(super) draw: &'a DrawUniforms<'a>,
    pub(super) textures: &'a [Arc<GpuTexture>],
    pub(super) constants: &'a BTreeMap<String, Value>,
    pub(super) live_constants: &'a [(&'a str, [f32; 4])],
}

pub(super) fn pack_uniform_buffer_into(
    uniforms: &[ReflectedUniform],
    total_size: u32,
    ctx: &UniformEvalContext<'_>,
    buf: &mut Vec<u8>,
) {
    let buf_len = (total_size as usize).max(16);
    buf.clear();
    buf.resize(buf_len, 0);

    for u in uniforms {
        let off = u.offset as usize;
        if off >= buf.len() {
            continue;
        }
        match u.name.as_str() {
            "g_ModelViewProjectionMatrix" => write_bytes(buf, off, ctx.draw.mvp.as_bytes()),
            "g_EffectModelViewProjectionMatrix" => {
                write_bytes(buf, off, ctx.draw.effect_mvp.as_bytes());
            }
            "g_EffectTextureProjectionMatrix" => {
                write_bytes(buf, off, ctx.draw.effect_tex_proj.as_bytes());
            }
            "g_EffectTextureProjectionMatrixInverse" => {
                write_bytes(
                    buf,
                    off,
                    inverse_or_identity(&ctx.draw.effect_tex_proj).as_bytes(),
                );
            }
            "g_ModelViewProjectionMatrixInverse" | "g_EffectModelViewProjectionMatrixInverse" => {
                write_bytes(
                    buf,
                    off,
                    inverse_or_identity(&ctx.draw.effect_mvp).as_bytes(),
                );
            }
            "g_ModelMatrixInverse" => {
                write_bytes(buf, off, inverse_or_identity(&ctx.draw.model).as_bytes());
            }
            "g_LayerModelMatrix" | "g_EffectModelMatrix" | "g_ModelMatrix" | "g_AltModelMatrix" => {
                write_bytes(buf, off, ctx.draw.model.as_bytes());
            }
            "g_NormalModelMatrix" | "g_AltNormalModelMatrix" => {
                write_f32s(buf, off, &ctx.draw.model.normal_mat3_std140());
            }
            "g_ViewProjectionMatrix" | "g_AltViewProjectionMatrix" => {
                write_bytes(buf, off, ctx.draw.view.vp.as_bytes());
            }
            "g_ShadowMatrix" => write_bytes(buf, off, ctx.frame.shadow_matrices[0].as_bytes()),
            "g_ShadowMatrices" => {
                let slots = (u.size as usize / 64).min(4);
                for (i, mat) in ctx.frame.shadow_matrices.iter().enumerate().take(slots) {
                    write_bytes(buf, off + i * 64, mat.as_bytes());
                }
            }
            "g_ShadowAtlasInfo" => write_f32s(buf, off, &ctx.frame.shadow_atlas_info),
            "g_TextureSSAOTexel" => write_f32s(buf, off, &ctx.frame.ssao_texel),
            "g_BlendMap" => {
                let cap = (u.size as usize / 4).min(ctx.draw.blend_weights.len());
                if cap > 0 {
                    write_f32s(buf, off, &ctx.draw.blend_weights[..cap]);
                }
            }
            "g_EyePosition" => write_f32s(buf, off, &ctx.draw.view.eye),
            "g_ViewRight" | "g_OrientationRight" => write_f32s(buf, off, &ctx.draw.view.right),
            "g_ViewUp" | "g_OrientationUp" => write_f32s(buf, off, &ctx.draw.view.up),
            "g_ViewForward" | "g_OrientationForward" => {
                write_f32s(buf, off, &ctx.draw.view.forward);
            }
            "g_LightAmbientColor" => write_f32s(buf, off, &ctx.frame.settings.ambient_color),
            "g_LightSkylightColor" => write_f32s(buf, off, &ctx.frame.settings.skylight_color),
            "g_FogDistanceColor" => write_f32s(buf, off, &ctx.frame.settings.fog_distance_color),
            "g_FogDistanceParams" => write_f32s(buf, off, &ctx.frame.settings.fog_distance_params),
            "g_LightsPosition" => {
                let slots = (u.size as usize / 16).min(4);
                for i in 0..slots {
                    let pos = ctx
                        .frame
                        .lights
                        .get(i)
                        .map_or([0.0, 0.0, 1000.0], |l| l.position);
                    write_f32s(buf, off + i * 16, &pos);
                }
            }
            "g_LightsColorRadius" => {
                let slots = (u.size as usize / 16).min(4);
                for i in 0..slots {
                    let val = ctx.frame.lights.get(i).map_or([0.0, 0.0, 0.0, 1.0], |l| {
                        return [
                            l.color[0] * l.intensity,
                            l.color[1] * l.intensity,
                            l.color[2] * l.intensity,
                            l.radius.max(0.01),
                        ];
                    });
                    write_f32s(buf, off + i * 16, &val);
                }
            }
            "g_LightsColorPremultiplied" => {
                let premul = |idx: usize| -> [f32; 3] {
                    return ctx.frame.lights.get(idx).map_or([0.0, 0.0, 0.0], |l| {
                        let scale = l.intensity * l.radius * l.radius;
                        return [l.color[0] * scale, l.color[1] * scale, l.color[2] * scale];
                    });
                };
                if u.size as usize >= 64 {
                    for i in 0..4 {
                        let c = premul(i);
                        let rad = ctx.frame.lights.get(i).map_or(1.0, |l| l.radius);
                        write_f32s(buf, off + i * 16, &[c[0], c[1], c[2], rad]);
                    }
                } else {
                    let l0 = premul(0);
                    let l1 = premul(1);
                    let l2 = premul(2);
                    let l3 = premul(3);
                    write_f32s(buf, off, &[l0[0], l0[1], l0[2], l3[0]]);
                    write_f32s(buf, off + 16, &[l1[0], l1[1], l1[2], l3[1]]);
                    write_f32s(buf, off + 32, &[l2[0], l2[1], l2[2], l3[2]]);
                }
            }
            "g_Bones" => {
                if let Some(bones) = ctx.draw.bones_std140 {
                    let len = bones.len().min(u.size as usize);
                    write_bytes(buf, off, &bones[..len]);
                }
            }
            "g_BonesAlpha" => {
                let count = (u.size as usize) / 16;
                for i in 0..count {
                    let a = ctx
                        .draw
                        .bone_alphas
                        .and_then(|arr| arr.get(i).copied())
                        .unwrap_or(1.0);
                    write_f32s(buf, off + i * 16, &[a]);
                }
            }
            "g_AudioSpectrum16Left" => {
                let (l, _) = ctx.frame.audio.downsample_16();
                write_std140_float_array(buf, off, u.size as usize, &l);
            }
            "g_AudioSpectrum16Right" => {
                let (_, r) = ctx.frame.audio.downsample_16();
                write_std140_float_array(buf, off, u.size as usize, &r);
            }
            "g_AudioSpectrum32Left" => {
                let (l, _) = ctx.frame.audio.downsample_32();
                write_std140_float_array(buf, off, u.size as usize, &l);
            }
            "g_AudioSpectrum32Right" => {
                let (_, r) = ctx.frame.audio.downsample_32();
                write_std140_float_array(buf, off, u.size as usize, &r);
            }
            "g_AudioSpectrum64Left" => {
                write_std140_float_array(buf, off, u.size as usize, &ctx.frame.audio.left_64);
            }
            "g_AudioSpectrum64Right" => {
                write_std140_float_array(buf, off, u.size as usize, &ctx.frame.audio.right_64);
            }
            "g_Texture0Rotation" => write_f32s(buf, off, &ctx.draw.tex0_rotation),
            "g_Texture0Translation" => write_f32s(buf, off, &ctx.draw.tex0_translation),
            "g_Color4" => write_f32s(
                buf,
                off,
                &[
                    ctx.draw.color[0] * ctx.draw.brightness,
                    ctx.draw.color[1] * ctx.draw.brightness,
                    ctx.draw.color[2] * ctx.draw.brightness,
                    ctx.draw.alpha,
                ],
            ),
            "g_Color" | "g_Color3" => write_f32s(
                buf,
                off,
                &[
                    ctx.draw.color[0] * ctx.draw.brightness,
                    ctx.draw.color[1] * ctx.draw.brightness,
                    ctx.draw.color[2] * ctx.draw.brightness,
                ],
            ),
            "g_Brightness" => write_f32s(buf, off, &[ctx.draw.brightness]),
            "g_UserAlpha" | "g_Alpha" => write_f32s(buf, off, &[ctx.draw.alpha]),
            "g_Time" => write_f32s(buf, off, &[ctx.frame.time_sec]),
            "g_Daytime" => write_f32s(buf, off, &[time_of_day()]),
            "g_Frametime" => write_f32s(buf, off, &[ctx.frame.frametime]),
            "g_Screen" => write_f32s(
                buf,
                off,
                &[
                    ctx.draw.viewport[0],
                    ctx.draw.viewport[1],
                    ctx.draw.viewport[0] / ctx.draw.viewport[1].max(1.0),
                ],
            ),
            "g_TexelSize" => write_f32s(
                buf,
                off,
                &[
                    1.0 / ctx.draw.texel_viewport[0].max(1.0),
                    1.0 / ctx.draw.texel_viewport[1].max(1.0),
                ],
            ),
            "g_TexelSizeHalf" => write_f32s(
                buf,
                off,
                &[
                    0.5 / ctx.draw.texel_viewport[0].max(1.0),
                    0.5 / ctx.draw.texel_viewport[1].max(1.0),
                ],
            ),
            "g_TextureReductionScale" => write_f32s(buf, off, &[1.0]),
            "g_ParallaxPosition" => write_f32s(buf, off, &ctx.frame.parallax_position),
            "g_PointerPosition" => write_f32s(buf, off, &ctx.frame.pointer),
            "g_PointerPositionLast" => write_f32s(buf, off, &ctx.frame.pointer_last),
            "g_PointerState" => write_f32s(buf, off, &ctx.frame.pointer_state),
            name if name.starts_with("g_Texture") && name.ends_with("Resolution") => {
                let slot = name
                    .trim_start_matches("g_Texture")
                    .trim_end_matches("Resolution")
                    .parse::<usize>()
                    .unwrap_or(0);
                if let Some(tex) = ctx.textures.get(slot) {
                    write_f32s(buf, off, &tex.we_resolution_vec4());
                } else {
                    write_f32s(buf, off, &[1.0, 1.0, 1.0, 1.0]);
                }
            }
            name if name.starts_with("g_Texture") && name.ends_with("Texel") => {
                let slot = name
                    .trim_start_matches("g_Texture")
                    .trim_end_matches("Texel")
                    .parse::<usize>()
                    .unwrap_or(0);
                if let Some(tex) = ctx.textures.get(slot) {
                    write_f32s(buf, off, &tex.we_texel_vec4());
                } else {
                    write_f32s(buf, off, &[1.0, 1.0, 1.0, 1.0]);
                }
            }
            _ => write_material_uniform(buf, u, ctx),
        }
    }
}

fn component_count(glsl_type: &str) -> usize {
    return match glsl_type {
        "vec2" => 2,
        "vec3" => 3,
        "vec4" => 4,
        _ => 1,
    };
}

fn write_material_uniform(buf: &mut [u8], u: &ReflectedUniform, ctx: &UniformEvalContext<'_>) {
    let off = u.offset as usize;
    let name = u.name.as_str();
    let material_key = u.material_key.as_deref();
    let stripped = name
        .strip_prefix("u_")
        .or_else(|| return name.strip_prefix("g_"));
    let live = ctx.live_constants.iter().find(|(key, _)| {
        return material_key == Some(*key)
            || *key == name
            || stripped.is_some_and(|s| s.eq_ignore_ascii_case(key));
    });
    if let Some((_, value)) = live {
        write_f32s(buf, off, &value[..component_count(&u.glsl_type)]);
        return;
    }
    let value = material_key
        .and_then(|key| ctx.constants.get(key))
        .or_else(|| return ctx.constants.get(name))
        .or_else(|| return ctx.constants.get(stripped?))
        .or_else(|| return ctx.constants.get(&stripped?.to_ascii_lowercase()))
        .or(u.default_value.as_ref());
    if let Some(value) = value {
        write_json_uniform(buf, off, &u.glsl_type, value);
    }
}

fn write_bytes(dst: &mut [u8], offset: usize, src: &[u8]) {
    let end = (offset + src.len()).min(dst.len());
    if end > offset {
        dst[offset..end].copy_from_slice(&src[..end - offset]);
    }
}

fn write_f32s(dst: &mut [u8], offset: usize, vals: &[f32]) {
    for (i, v) in vals.iter().enumerate() {
        write_bytes(dst, offset + i * 4, &v.to_le_bytes());
    }
}

fn write_std140_float_array(dst: &mut [u8], offset: usize, max_bytes: usize, vals: &[f32]) {
    let slots = (max_bytes / 16).min(vals.len());
    for (i, &v) in vals.iter().take(slots).enumerate() {
        write_bytes(dst, offset + i * 16, &v.to_le_bytes());
    }
}

fn write_json_uniform(dst: &mut [u8], offset: usize, glsl_type: &str, val: &Value) {
    match val {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                let f32_v = f as f32;
                write_f32s(dst, offset, &[f32_v; 4][..component_count(glsl_type)]);
            }
        }
        Value::Bool(b) => {
            write_f32s(dst, offset, &[if *b { 1.0 } else { 0.0 }]);
        }
        Value::String(s) => {
            let nums: Vec<f32> = s
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse::<f32>().ok())
                .collect();
            if !nums.is_empty() {
                let cap = match glsl_type {
                    "float" | "vec2" | "vec3" | "vec4" => component_count(glsl_type),
                    _ => nums.len(),
                };
                write_f32s(dst, offset, &nums[..nums.len().min(cap)]);
            }
        }
        _ => {}
    }
}
