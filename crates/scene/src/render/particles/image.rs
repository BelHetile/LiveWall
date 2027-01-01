use std::rc::Rc;

use super::math::{M4, V3};

pub const IMAGE_MULTIPLIES_COLOR: i32 = 0x10000;
pub const IMAGE_RESAMPLES_EVERY_SECOND: i32 = 0x20000;
pub const IMAGE_FOLLOWS_LAYER_MOTION: i32 = 0x40000;
pub const IMAGE_RANDOM_OFFSET: i32 = 0x80000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerImage {
    pub flags: i32,
    pub offset_min: V3,
    pub offset_max: V3,
}

impl LayerImage {
    pub fn new(
        has_flags: bool,
        flags: i32,
        is_3d: bool,
        offset_min: Option<V3>,
        offset_max: Option<V3>,
    ) -> Self {
        let offset = if is_3d { V3::ZERO } else { V3([5.0, 5.0, 0.0]) };
        return Self {
            flags: if has_flags {
                flags
            } else {
                IMAGE_MULTIPLIES_COLOR
            },
            offset_min: offset_min.unwrap_or(-offset),
            offset_max: offset_max.unwrap_or(offset),
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePoint {
    pub color: [u8; 3],
    pub position: [i16; 2],
    pub bone: u8,
}

#[derive(Debug, Clone)]
pub struct ImageSample {
    pub points: Rc<Vec<ImagePoint>>,
    pub world: M4,
    pub bones: Vec<M4>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoneShape {
    pub size: V3,
    pub matrix: M4,
}

pub fn sample_size(layer: (i32, i32)) -> ((i32, i32), f32) {
    let mut fitted = layer;
    if layer.0 > 3840 || layer.1 > 2160 {
        let aspect = layer.0 as f32 / layer.1 as f32;
        fitted = if aspect < 16.0 / 9.0 {
            ((aspect * 2160.0) as i32, 2160)
        } else {
            (3840, (3840.0 / aspect) as i32)
        };
    }
    let size = ((fitted.0 / 4).max(2), (fitted.1 / 4).max(2));
    return (size, layer.0 as f32 / size.0 as f32);
}

pub fn points_from_rgba(
    rgba: &[u8],
    size: (i32, i32),
    scale: f32,
    layer: (i32, i32),
) -> Vec<ImagePoint> {
    let half = (layer.0 >> 1) as f32;
    let half_y = (layer.1 >> 1) as f32;
    let center = scale * 0.5;
    let mut points = Vec::new();
    for column in 0..size.0 {
        for row in 0..size.1 {
            let offset = ((row * size.0 + column) * 4) as usize;
            if offset + 3 >= rgba.len() || rgba[offset + 3] <= 126 {
                continue;
            }
            let x = (scale * column as f32 - half + center) as i32;
            let y = (scale * row as f32 - half_y + center) as i32;
            points.push(ImagePoint {
                color: [rgba[offset], rgba[offset + 1], rgba[offset + 2]],
                position: [x as i16, y as i16],
                bone: 0xFF,
            });
        }
    }
    return points;
}

fn sample_bilinear(rgba: &[u8], size: (u32, u32), u: f32, v: f32) -> [f32; 4] {
    let w = size.0.max(1) as i32;
    let h = size.1.max(1) as i32;
    let x = u * w as f32 - 0.5;
    let y = v * h as f32 - 0.5;
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let read = |px: i32, py: i32| -> [f32; 4] {
        let cx = px.clamp(0, w - 1);
        let cy = py.clamp(0, h - 1);
        let index = ((cy * w + cx) * 4) as usize;
        return [
            rgba[index] as f32 / 255.0,
            rgba[index + 1] as f32 / 255.0,
            rgba[index + 2] as f32 / 255.0,
            rgba[index + 3] as f32 / 255.0,
        ];
    };
    let c00 = read(x0, y0);
    let c10 = read(x0 + 1, y0);
    let c01 = read(x0, y0 + 1);
    let c11 = read(x0 + 1, y0 + 1);
    return std::array::from_fn(|channel| {
        let top = c00[channel] * (1.0 - fx) + c10[channel] * fx;
        let bottom = c01[channel] * (1.0 - fx) + c11[channel] * fx;
        return top * (1.0 - fy) + bottom * fy;
    });
}

pub fn downsample_rgba(
    src: &[u8],
    src_size: (u32, u32),
    dst_size: (u32, u32),
    mask: Option<(&[u8], (u32, u32))>,
) -> Vec<u8> {
    let w = dst_size.0.max(1);
    let h = dst_size.1.max(1);
    let src_w = src_size.0.max(1) as f32;
    let src_h = src_size.1.max(1) as f32;
    let tx = 2.0 / src_w;
    let ty = 2.0 / src_h;
    let mut out = vec![0u8; (w * h * 4) as usize];
    for row in 0..h {
        for col in 0..w {
            let u = (col as f32 + 0.5) / w as f32;
            let v = (row as f32 + 0.5) / h as f32;
            let taps = [
                sample_bilinear(src, src_size, u - tx, v - ty),
                sample_bilinear(src, src_size, u + tx, v + ty),
                sample_bilinear(src, src_size, u - tx, v + ty),
                sample_bilinear(src, src_size, u + tx, v - ty),
            ];
            let mut color = [0.0f32; 4];
            for tap in taps {
                for channel in 0..4 {
                    color[channel] += tap[channel] * 0.25;
                }
            }
            if let Some((mask_data, mask_size)) = mask {
                let mask_sample = sample_bilinear(mask_data, mask_size, u, v);
                color[3] *= mask_sample[0];
            }
            let index = ((row * w + col) * 4) as usize;
            for channel in 0..4 {
                out[index + channel] = (color[channel].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_size_fits_layers_into_4k_then_quarters() {
        let cases = [
            ((2600, 1482), (650, 370), 4.0),
            ((5000, 2000), (960, 384), 5000.0 / 960.0),
            ((4000, 3000), (720, 540), 4000.0 / 720.0),
            ((5, 3), (2, 2), 2.5),
        ];
        for (layer, size, scale) in cases {
            let (computed_size, computed_scale) = sample_size(layer);
            assert_eq!(computed_size, size);
            assert!((computed_scale - scale).abs() < 1e-4);
        }
    }

    #[test]
    fn points_keep_texels_above_alpha_126_around_the_layer_center() {
        let alphas: [u8; 6] = [127, 126, 255, 0, 200, 255];
        let mut rgba = Vec::new();
        for (index, alpha) in alphas.iter().enumerate() {
            rgba.extend_from_slice(&[index as u8, (index * 2) as u8, (index * 3) as u8, *alpha]);
        }
        let points = points_from_rgba(&rgba, (3, 2), 4.0, (12, 8));
        assert_eq!(
            points,
            vec![
                ImagePoint {
                    color: [0, 0, 0],
                    position: [-4, -2],
                    bone: 0xFF
                },
                ImagePoint {
                    color: [4, 8, 12],
                    position: [0, 2],
                    bone: 0xFF
                },
                ImagePoint {
                    color: [2, 4, 6],
                    position: [4, -2],
                    bone: 0xFF
                },
                ImagePoint {
                    color: [5, 10, 15],
                    position: [4, 2],
                    bone: 0xFF
                },
            ]
        );
    }

    #[test]
    fn downsample_averages_taps_and_applies_mask_alpha() {
        let src = vec![
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let mask = vec![128u8; 16];
        let out = downsample_rgba(&src, (2, 2), (1, 1), Some((&mask, (2, 2))));
        assert!(out[0] > 120 && out[1] > 120 && out[2] > 120);
        assert!(out[3] > 120 && out[3] < 135);
    }
}
