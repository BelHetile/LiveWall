use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use objc2_core_foundation::{CFData, CFDictionary};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_image_io::CGImageSource;

use crate::media::av::thumbnail_options;
use crate::media::encode_image;

use super::payload::{MAX_ARTWORK_CHARS, MAX_DATA_URL};

const THUMB_SIZES: [usize; 4] = [512, 256, 128, 64];
pub(super) type Rgb = [u8; 3];
pub(super) type ThumbInbox = Arc<Mutex<Vec<(u64, Option<ThumbArtifact>)>>>;
pub(super) const BLACK: Rgb = [0, 0, 0];
pub(super) const WHITE: Rgb = [255, 255, 255];
pub(super) const MID: Rgb = [128, 128, 128];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    pub primary: Rgb,
    pub secondary: Rgb,
    pub tertiary: Rgb,
    pub text: Rgb,
    pub high_contrast: Rgb,
}

impl Palette {
    pub const fn plain() -> Self {
        return Self {
            primary: BLACK,
            secondary: BLACK,
            tertiary: BLACK,
            text: BLACK,
            high_contrast: BLACK,
        };
    }
}

#[derive(Debug, Clone)]
pub(super) struct ThumbArtifact {
    pub png: Vec<u8>,
    pub data_url: String,
    pub palette: Palette,
}

pub(super) fn css(color: Rgb) -> String {
    return format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]);
}

pub(super) fn vec3(color: Rgb) -> [f32; 3] {
    return [
        f32::from(color[0]) / 255.0,
        f32::from(color[1]) / 255.0,
        f32::from(color[2]) / 255.0,
    ];
}

fn srgb_linear(value: f64) -> f64 {
    if value <= 0.039_28 {
        return value / 12.92;
    }
    return ((value + 0.055) / 1.055).powf(2.4);
}

fn luminance(color: [f64; 3]) -> f64 {
    return 0.2126 * srgb_linear(color[0])
        + 0.7152 * srgb_linear(color[1])
        + 0.0722 * srgb_linear(color[2]);
}

fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let la = luminance(a);
    let lb = luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    return (hi + 0.05) / (lo + 0.05);
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    return ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
}

fn derived(base: [f64; 3], shift: f64) -> [f64; 3] {
    let target = if luminance(base) < 0.5 { 1.0 } else { 0.0 };
    return [
        base[0] + (target - base[0]) * shift,
        base[1] + (target - base[1]) * shift,
        base[2] + (target - base[2]) * shift,
    ];
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_rgb(color: [f64; 3]) -> Rgb {
    let channel = |value: f64| -> u8 {
        return (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    };
    return [channel(color[0]), channel(color[1]), channel(color[2])];
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(super) fn palette_from_pixels(width: usize, height: usize, pixels: &[u8]) -> Palette {
    let mut buckets: Vec<(usize, [f64; 3], u64)> = vec![(0, [0.0; 3], 0); 4096];
    let needed = width.saturating_mul(height).saturating_mul(4);
    if width == 0 || height == 0 || pixels.len() < needed {
        return Palette {
            primary: BLACK,
            secondary: WHITE,
            tertiary: MID,
            text: WHITE,
            high_contrast: WHITE,
        };
    }
    for pixel in pixels[..needed].chunks_exact(4) {
        let alpha = u32::from(pixel[3]);
        if alpha < 16 {
            continue;
        }
        let unmask = |value: u8| -> f64 {
            return (f64::from(value) / f64::from(alpha)).clamp(0.0, 1.0);
        };
        let color = [unmask(pixel[0]), unmask(pixel[1]), unmask(pixel[2])];
        let qr = ((color[0] * 15.0) as usize).min(15);
        let qg = ((color[1] * 15.0) as usize).min(15);
        let qb = ((color[2] * 15.0) as usize).min(15);
        let index = (qr << 8) | (qg << 4) | qb;
        let bucket = &mut buckets[index];
        bucket.0 += 1;
        bucket.1[0] += color[0];
        bucket.1[1] += color[1];
        bucket.1[2] += color[2];
        bucket.2 += u64::from(alpha);
    }
    let mut populated: Vec<(usize, [f64; 3])> = buckets
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, sum, _)| {
            let n = count as f64;
            return (count, [sum[0] / n, sum[1] / n, sum[2] / n]);
        })
        .collect();
    if populated.is_empty() {
        return Palette {
            primary: BLACK,
            secondary: WHITE,
            tertiary: MID,
            text: WHITE,
            high_contrast: WHITE,
        };
    }
    populated.sort_by(|a, b| b.0.cmp(&a.0).then(a.1[0].total_cmp(&b.1[0])));
    let primary = populated[0].1;
    let secondary = populated[1..]
        .iter()
        .map(|(_, color)| *color)
        .find(|color| distance(*color, primary) >= 0.22)
        .unwrap_or_else(|| derived(primary, 0.62));
    let tertiary = populated
        .iter()
        .map(|(_, color)| *color)
        .find(|color| distance(*color, primary) >= 0.22 && distance(*color, secondary) >= 0.22)
        .unwrap_or_else(|| derived(primary, 0.34));
    let black = [0.0, 0.0, 0.0];
    let white = [1.0, 1.0, 1.0];
    let high = if contrast(white, primary) >= contrast(black, primary) {
        white
    } else {
        black
    };
    let text = if contrast(secondary, primary) >= 4.5 {
        secondary
    } else if contrast(tertiary, primary) >= 4.5 {
        tertiary
    } else {
        high
    };
    return Palette {
        primary: to_rgb(primary),
        secondary: to_rgb(secondary),
        tertiary: to_rgb(tertiary),
        text: to_rgb(text),
        high_contrast: to_rgb(high),
    };
}

#[allow(clippy::cast_precision_loss)]
fn palette_for_image(image: &CGImage) -> Option<Palette> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    let mut pixels = vec![0u8; width * height * 4];
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::PremultipliedLast.0;
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            info,
        )
    }?;
    let rect = objc2_core_foundation::CGRect::new(
        objc2_core_foundation::CGPoint::ZERO,
        objc2_core_foundation::CGSize::new(width as f64, height as f64),
    );
    CGContext::draw_image(Some(&context), rect, Some(image));
    return Some(palette_from_pixels(width, height, &pixels));
}

pub(super) fn build_thumbnail(data: &str) -> Option<ThumbArtifact> {
    if data.is_empty() || data.len() > MAX_ARTWORK_CHARS {
        return None;
    }
    let raw = STANDARD.decode(data.as_bytes()).ok()?;
    let cf = CFData::from_bytes(&raw);
    let source = unsafe { CGImageSource::with_data(&cf, None) }?;
    let render = |max_px: usize| -> Option<objc2_core_foundation::CFRetained<CGImage>> {
        let options = thumbnail_options(max_px);
        let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
        return unsafe { source.thumbnail_at_index(0, Some(options)) };
    };
    let probe = render(THUMB_SIZES[0])?;
    let palette = palette_for_image(&probe)?;
    for (index, max_px) in THUMB_SIZES.iter().enumerate() {
        let image = if index == 0 {
            Some(probe.clone())
        } else {
            render(*max_px)
        };
        let Some(image) = image else {
            continue;
        };
        let Ok(png) = encode_image(&image, "public.png", "media artwork") else {
            continue;
        };
        let data_url = format!("data:image/png;base64,{}", STANDARD.encode(&png));
        if data_url.len() <= MAX_DATA_URL || *max_px == THUMB_SIZES[THUMB_SIZES.len() - 1] {
            return Some(ThumbArtifact {
                png,
                data_url,
                palette,
            });
        }
    }
    return None;
}

pub(super) fn content_type(media_type: Option<&str>) -> String {
    let Some(raw) = media_type.map(str::trim).filter(|value| !value.is_empty()) else {
        return "music".to_string();
    };
    let lower = raw.to_ascii_lowercase();
    if lower.contains("music") || lower.contains("audio") {
        return "music".to_string();
    }
    if lower.contains("video") {
        return "video".to_string();
    }
    if lower.contains("image") {
        return "image".to_string();
    }
    return String::new();
}
