use crate::format::{TEX_FLAG_CLAMP_UVS, TEX_FLAG_NO_INTERPOLATION, TexFile, TexFormat};

use crate::render::context::GpuContext;
use crate::render::error::{RenderError, Result};

pub struct GpuTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    pub texture_size: (u32, u32),
    pub image_size: (u32, u32),
    pub natural_size: (u32, u32),
    pub uv_scale: [f32; 2],
    pub is_bc_compressed: bool,
    pub format: wgpu::TextureFormat,
    pub we_format_id: u32,
    pub mask_channels: u32,
    pub media_slot: u8,
}

impl GpuTexture {
    pub fn solid_rgba(gpu: &GpuContext, rgba: [u8; 4], label: &str) -> Self {
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), 0, label);
        return Self {
            texture,
            view,
            sampler,
            texture_size: (1, 1),
            image_size: (1, 1),
            natural_size: (1, 1),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba8Unorm,
            we_format_id: 0,
            mask_channels: 0,
            media_slot: 0,
        };
    }

    pub fn soft_radial_glow(gpu: &GpuContext, size: u32, label: &str) -> Self {
        let dim = size.clamp(16, 256);
        let mut rgba = vec![0u8; (dim as usize) * (dim as usize) * 4];
        let half = (dim as f32) * 0.5;
        let edge_exp = (-4.5_f32).exp();
        let norm = 1.0 / (1.0 - edge_exp);
        for y in 0..dim {
            let dy = (y as f32 + 0.5 - half) / half;
            for x in 0..dim {
                let dx = (x as f32 + 0.5 - half) / half;
                let r2 = dx * dx + dy * dy;
                let alpha = if r2 >= 1.0 {
                    0.0
                } else {
                    (((-4.5_f32 * r2).exp() - edge_exp) * norm).clamp(0.0, 1.0)
                };
                let idx = ((y * dim + x) as usize) * 4;
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (alpha * 255.0).round() as u8;
            }
        }
        return Self::from_rgba_pixels(gpu, dim, dim, &rgba, TEX_FLAG_CLAMP_UVS, label);
    }

    pub fn from_rgba_pixels(
        gpu: &GpuContext,
        width: u32,
        height: u32,
        rgba: &[u8],
        flags_raw: u32,
        label: &str,
    ) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let expected = (w as usize) * (h as usize) * 4;
        if rgba.len() >= expected {
            gpu.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba[..expected],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), flags_raw, label);
        return Self {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size: (w, h),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba8Unorm,
            we_format_id: 0,
            mask_channels: 0,
            media_slot: 0,
        };
    }

    pub fn from_tex_file_capped(
        gpu: &GpuContext,
        tex: &TexFile,
        label: &str,
        max_uncompressed_dim: Option<u32>,
    ) -> Result<Self> {
        return Self::from_tex_image_capped(gpu, tex, 0, label, max_uncompressed_dim);
    }

    pub fn from_tex_image_capped(
        gpu: &GpuContext,
        tex: &TexFile,
        image_index: usize,
        label: &str,
        max_uncompressed_dim: Option<u32>,
    ) -> Result<Self> {
        if tex.is_video_mp4 {
            return Err(RenderError::TextureUpload(format!(
                "`{label}` is an embedded MP4 video texture (not yet supported as a static GPU texture)"
            )));
        }
        let img = tex
            .images
            .get(image_index)
            .or_else(|| tex.images.first())
            .ok_or_else(|| RenderError::TextureUpload(format!("`{label}` has no images")))?;
        let mip = img.mipmaps.first().ok_or_else(|| {
            return RenderError::TextureUpload(format!("`{label}` has no mipmaps"));
        })?;

        let raw_gpu = tex.free_image_format < 0;
        let bc_ok = gpu.supports_bc_compression();
        let mip_w = mip.width.max(1);
        let mip_h = mip.height.max(1);
        let img_w = tex.header.image_width.clamp(1, mip_w);
        let img_h = tex.header.image_height.clamp(1, mip_h);

        if raw_gpu
            && bc_ok
            && mip_w.is_multiple_of(4)
            && mip_h.is_multiple_of(4)
            && let Some((wgpu_fmt, block_bytes)) = match tex.header.format {
                TexFormat::Dxt1 => Some((wgpu::TextureFormat::Bc1RgbaUnorm, 8u32)),
                TexFormat::Dxt3 => Some((wgpu::TextureFormat::Bc2RgbaUnorm, 16u32)),
                TexFormat::Dxt5 => Some((wgpu::TextureFormat::Bc3RgbaUnorm, 16u32)),
                _ => None,
            }
        {
            let blocks_x = mip_w / 4;
            let blocks_y = mip_h / 4;
            let bytes_per_row = blocks_x * block_bytes;
            let expected = (bytes_per_row as usize) * (blocks_y as usize);
            if mip.data.len() >= expected {
                let we_fmt_id = match tex.header.format {
                    TexFormat::Dxt1 => 7,
                    TexFormat::Dxt3 => 6,
                    TexFormat::Dxt5 => 4,
                    _ => 0,
                };
                let mut levels: Vec<(u32, u32, &[u8], u32, u32)> = Vec::new();
                for (lvl, m) in img.mipmaps.iter().enumerate() {
                    let exp_w = (mip_w >> lvl).max(1);
                    let exp_h = (mip_h >> lvl).max(1);
                    let mw = m.width.max(1);
                    let mh = m.height.max(1);
                    if mw != exp_w
                        || mh != exp_h
                        || mw < 4
                        || mh < 4
                        || !mw.is_multiple_of(4)
                        || !mh.is_multiple_of(4)
                    {
                        break;
                    }
                    let bx = mw / 4;
                    let by = mh / 4;
                    let bpr = bx * block_bytes;
                    let need = (bpr as usize) * (by as usize);
                    if m.data.len() < need {
                        break;
                    }
                    levels.push((mw, mh, &m.data[..need], bpr, by));
                }
                if !levels.is_empty() {
                    return Ok(upload_raw_2d_mips(
                        gpu,
                        label,
                        wgpu_fmt,
                        (mip_w, mip_h),
                        (img_w, img_h),
                        &levels,
                        tex.header.flags_raw,
                        true,
                        we_fmt_id,
                    ));
                }
            }
        }

        if raw_gpu
            && let Some((wgpu_fmt, bpp, we_fmt_id)) = match tex.header.format {
                TexFormat::Rgba8888 => Some((wgpu::TextureFormat::Rgba8Unorm, 4u32, 0u32)),
                TexFormat::Rg88 => Some((wgpu::TextureFormat::Rg8Unorm, 2u32, 8u32)),
                TexFormat::R8 => Some((wgpu::TextureFormat::R8Unorm, 1u32, 9u32)),
                _ => None,
            }
        {
            let bytes_per_row = mip_w * bpp;
            let expected = (bytes_per_row as usize) * (mip_h as usize);
            if mip.data.len() >= expected {
                let mut levels: Vec<(u32, u32, &[u8], u32, u32)> = Vec::new();
                for (lvl, m) in img.mipmaps.iter().enumerate() {
                    let exp_w = (mip_w >> lvl).max(1);
                    let exp_h = (mip_h >> lvl).max(1);
                    let mw = m.width.max(1);
                    let mh = m.height.max(1);
                    if mw != exp_w || mh != exp_h {
                        break;
                    }
                    let bpr = mw * bpp;
                    let need = (bpr as usize) * (mh as usize);
                    if m.data.len() < need {
                        break;
                    }
                    levels.push((mw, mh, &m.data[..need], bpr, mh));
                }
                if !levels.is_empty() {
                    return Ok(upload_raw_2d_mips(
                        gpu,
                        label,
                        wgpu_fmt,
                        (mip_w, mip_h),
                        (img_w, img_h),
                        &levels,
                        tex.header.flags_raw,
                        false,
                        we_fmt_id,
                    ));
                }
            }
        }

        let actual_idx = if image_index < tex.images.len() {
            image_index
        } else {
            0
        };
        let decoded = tex
            .decode_image_to_rgba(actual_idx)
            .map_err(|e| RenderError::TextureUpload(format!("decode `{label}`: {e}")))?;
        let orig_w = decoded.width.max(1);
        let orig_h = decoded.height.max(1);
        if let Some(max_dim) = max_uncompressed_dim
            && tex.spritesheet.is_none()
            && orig_w.max(orig_h) > max_dim
            && let Some(img) = image::RgbaImage::from_raw(orig_w, orig_h, decoded.pixels.clone())
        {
            let scale = max_dim as f32 / orig_w.max(orig_h) as f32;
            let new_w = ((orig_w as f32 * scale).round() as u32).max(1);
            let new_h = ((orig_h as f32 * scale).round() as u32).max(1);
            let resized = image::imageops::resize(
                &img,
                new_w,
                new_h,
                image::imageops::FilterType::CatmullRom,
            );
            let mut gpu_tex = upload_raw_2d(
                gpu,
                label,
                wgpu::TextureFormat::Rgba8Unorm,
                (new_w, new_h),
                (new_w, new_h),
                resized.as_raw(),
                new_w * 4,
                new_h,
                tex.header.flags_raw,
                false,
                0,
            );
            gpu_tex.natural_size = (orig_w, orig_h);
            return Ok(gpu_tex);
        }
        let smaller = tex.decode_embedded_mips(actual_idx, (orig_w, orig_h));
        let levels: Vec<(u32, u32, &[u8], u32, u32)> = std::iter::once(&decoded)
            .chain(&smaller)
            .map(|m| {
                (
                    m.width,
                    m.height,
                    m.pixels.as_slice(),
                    m.width * 4,
                    m.height,
                )
            })
            .collect();
        return Ok(upload_raw_2d_mips(
            gpu,
            label,
            wgpu::TextureFormat::Rgba8Unorm,
            (orig_w, orig_h),
            (orig_w, orig_h),
            &levels,
            tex.header.flags_raw,
            false,
            0,
        ));
    }

    pub fn render_target(
        gpu: &GpuContext,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        label: &str,
    ) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), TEX_FLAG_CLAMP_UVS, label);
        return Self {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size: (w, h),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format,
            we_format_id: 0,
            mask_channels: 0,
            media_slot: 0,
        };
    }

    pub const fn we_resolution_vec4(&self) -> [f32; 4] {
        return [
            self.texture_size.0 as f32,
            self.texture_size.1 as f32,
            self.image_size.0 as f32,
            self.image_size.1 as f32,
        ];
    }

    pub fn we_texel_vec4(&self) -> [f32; 4] {
        let w = self.texture_size.0.max(1) as f32;
        let h = self.texture_size.1.max(1) as f32;
        return [1.0 / w, 1.0 / h, w, h];
    }
}

pub(crate) fn upload_raw_2d(
    gpu: &GpuContext,
    label: &str,
    format: wgpu::TextureFormat,
    texture_size: (u32, u32),
    image_size: (u32, u32),
    data: &[u8],
    bytes_per_row: u32,
    rows_per_image: u32,
    tex_flags: u32,
    is_bc_compressed: bool,
    we_format_id: u32,
) -> GpuTexture {
    let single = [(
        texture_size.0,
        texture_size.1,
        data,
        bytes_per_row,
        rows_per_image,
    )];
    return upload_raw_2d_mips(
        gpu,
        label,
        format,
        texture_size,
        image_size,
        &single,
        tex_flags,
        is_bc_compressed,
        we_format_id,
    );
}

fn upload_raw_2d_mips(
    gpu: &GpuContext,
    label: &str,
    format: wgpu::TextureFormat,
    texture_size: (u32, u32),
    image_size: (u32, u32),
    levels: &[(u32, u32, &[u8], u32, u32)],
    tex_flags: u32,
    is_bc_compressed: bool,
    we_format_id: u32,
) -> GpuTexture {
    let mip_level_count = (levels.len() as u32).max(1);
    let extent = wgpu::Extent3d {
        width: texture_size.0,
        height: texture_size.1,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut staged_bytes: usize = 0;
    for (lvl, &(mw, mh, data, bytes_per_row, rows_per_image)) in levels.iter().enumerate() {
        staged_bytes = staged_bytes.saturating_add(data.len());
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: lvl as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(rows_per_image),
            },
            wgpu::Extent3d {
                width: mw,
                height: mh,
                depth_or_array_layers: 1,
            },
        );
    }
    gpu.record_texture_upload_bytes(staged_bytes);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = create_sampler(gpu.device(), tex_flags, label);
    let uv_scale = [
        image_size.0 as f32 / texture_size.0 as f32,
        image_size.1 as f32 / texture_size.1 as f32,
    ];
    return GpuTexture {
        media_slot: 0,
        texture,
        view,
        sampler,
        texture_size,
        image_size,
        natural_size: image_size,
        uv_scale,
        is_bc_compressed,
        format,
        we_format_id,
        mask_channels: (tex_flags >> 20) & 0xF,
    };
}

pub(crate) fn normalize_texture_cache_key(path: &str) -> String {
    return path
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase();
}

fn create_sampler(device: &wgpu::Device, tex_flags: u32, label: &str) -> wgpu::Sampler {
    let (filter, mipmap_filter) = if (tex_flags & TEX_FLAG_NO_INTERPOLATION) != 0 {
        (wgpu::FilterMode::Nearest, wgpu::MipmapFilterMode::Nearest)
    } else {
        (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Linear)
    };
    let address = if (tex_flags & TEX_FLAG_CLAMP_UVS) != 0 {
        wgpu::AddressMode::ClampToEdge
    } else {
        wgpu::AddressMode::Repeat
    };
    return device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter,
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{TEX_FLAG_CLAMP_UVS, TexFile, build_synthetic_tex_v3};

    #[test]
    fn texture_cache_key_normalizes_slashes_case_and_leading_slash() {
        assert_eq!(
            normalize_texture_cache_key(" /Materials\\Effects\\Noise.TEX "),
            "materials/effects/noise.tex"
        );
        assert_eq!(
            normalize_texture_cache_key("materials/effects/noise.tex"),
            "materials/effects/noise.tex"
        );
    }

    #[test]
    fn uploads_dxt5_tex_directly_as_bc3_or_fallback_rgba() {
        let gpu = GpuContext::new().expect("headless GPU context");

        let dxt5_bytes = [255, 0, 0, 0, 0, 0, 0, 0, 0x00, 0xF8, 0x00, 0x00, 0, 0, 0, 0].repeat(4);
        let raw_tex =
            build_synthetic_tex_v3(4, TEX_FLAG_CLAMP_UVS, 8, 8, 6, 6, -1, true, &dxt5_bytes);
        let parsed = TexFile::from_bytes(&raw_tex).expect("parse synthetic DXT5 .tex");
        let uploaded = GpuTexture::from_tex_file_capped(&gpu, &parsed, "test-dxt5", None)
            .expect("upload DXT5 .tex to GPU");

        if gpu.supports_bc_compression() {
            assert!(uploaded.is_bc_compressed);
            assert_eq!(uploaded.format, wgpu::TextureFormat::Bc3RgbaUnorm);
            assert_eq!(uploaded.texture_size, (8, 8));
            assert_eq!(uploaded.image_size, (6, 6));
            assert!((uploaded.uv_scale[0] - 0.75).abs() < 1e-6);
        } else {
            assert!(!uploaded.is_bc_compressed);
            assert_eq!(uploaded.format, wgpu::TextureFormat::Rgba8Unorm);
        }
        gpu.flush_uploads();
    }
}
