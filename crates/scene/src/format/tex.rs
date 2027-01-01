use crate::format::dxt::{decode_dxt1, decode_dxt3, decode_dxt5};
use crate::format::error::{PkgError, Result};
use crate::format::reader::BinReader;

const MAX_MAGIC_STRING: usize = 16;
const MAX_JSON_LEN: usize = 64 * 1024;
const MAX_IMAGES: u32 = 4096;
const MAX_MIPMAPS: u32 = 32;
const MAX_SPRITE_FRAMES: u32 = 16_384;
const MAX_DECOMPRESSED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexFormat {
    Rgba8888,
    Dxt5,
    Dxt3,
    Dxt1,
    Rg88,
    R8,
    Unsupported(u32),
}

impl TexFormat {
    pub const fn from_id(id: u32) -> Self {
        match id {
            0 => return Self::Rgba8888,
            4 => return Self::Dxt5,
            6 => return Self::Dxt3,
            7 => return Self::Dxt1,
            8 => return Self::Rg88,
            9 => return Self::R8,
            other => return Self::Unsupported(other),
        }
    }
}

pub const TEX_FLAG_NO_INTERPOLATION: u32 = 0x01;
pub const TEX_FLAG_CLAMP_UVS: u32 = 0x02;
pub const TEX_FLAG_IS_VIDEO_TEXTURE: u32 = 0x20;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexContainerVersion {
    V1,
    V2,
    V3,
    V4,
}

#[derive(Debug, Clone)]
pub struct TexHeader {
    pub format: TexFormat,
    pub flags_raw: u32,
    pub texture_width: u32,
    pub texture_height: u32,
    pub image_width: u32,
    pub image_height: u32,
}

impl TexHeader {
    pub const fn is_video_flag(&self) -> bool {
        return (self.flags_raw & TEX_FLAG_IS_VIDEO_TEXTURE) != 0;
    }
}

#[derive(Debug, Clone)]
pub struct TexMipmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct TexImage {
    pub mipmaps: Vec<TexMipmap>,
}

#[derive(Debug, Clone)]
pub struct TexSpriteFrame {
    pub image_id: u32,
    pub frame_time: f32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub width_y: f32,
    pub height_x: f32,
    pub height: f32,
}

#[derive(Debug, Clone)]
pub struct TexSpritesheet {
    pub frames: Vec<TexSpriteFrame>,
}

#[derive(Debug, Clone)]
pub struct DecodedRgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct TexFile {
    pub header: TexHeader,
    pub free_image_format: i32,
    pub is_video_mp4: bool,
    pub images: Vec<TexImage>,
    pub spritesheet: Option<TexSpritesheet>,
}

impl TexFile {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = BinReader::new(bytes);

        let version_magic = r.read_nul_string(MAX_MAGIC_STRING, "tex_version_magic")?;
        if !matches!(
            version_magic.as_str(),
            "TEXV0001" | "TEXV0002" | "TEXV0003" | "TEXV0004" | "TEXV0005"
        ) {
            return Err(PkgError::UnsupportedTexMagic {
                expected: "TEXV",
                found: version_magic,
            });
        }

        let info_magic = r.read_nul_string(MAX_MAGIC_STRING, "tex_info_magic")?;
        if info_magic != "TEXI0001" {
            return Err(PkgError::UnsupportedTexMagic {
                expected: "TEXI",
                found: info_magic,
            });
        }

        let format_id = r.read_u32("texi_format")?;
        let flags_raw = r.read_u32("texi_flags")?;
        let texture_width = r.read_u32("texi_texture_width")?;
        let texture_height = r.read_u32("texi_texture_height")?;
        let image_width = r.read_u32("texi_image_width")?;
        let image_height = r.read_u32("texi_image_height")?;
        let _unk_int0 = r.read_u32("texi_unk_int0")?;

        let header = TexHeader {
            format: TexFormat::from_id(format_id),
            flags_raw,
            texture_width,
            texture_height,
            image_width,
            image_height,
        };

        let container_magic = r.read_nul_string(MAX_MAGIC_STRING, "texb_magic")?;
        let container_version = match container_magic.as_str() {
            "TEXB0001" => TexContainerVersion::V1,
            "TEXB0002" => TexContainerVersion::V2,
            "TEXB0003" => TexContainerVersion::V3,
            "TEXB0004" => TexContainerVersion::V4,
            _ => {
                return Err(PkgError::UnsupportedTexMagic {
                    expected: "TEXB",
                    found: container_magic,
                });
            }
        };

        let image_count = r.read_u32("texb_image_count")?;
        if image_count > MAX_IMAGES {
            return Err(PkgError::OutOfBounds {
                context: format!("texb image_count {image_count} exceeds cap {MAX_IMAGES}"),
            });
        }

        let free_image_format = match container_version {
            TexContainerVersion::V1 | TexContainerVersion::V2 => -1,
            TexContainerVersion::V3 | TexContainerVersion::V4 => {
                r.read_i32("texb_free_image_fmt")?
            }
        };

        let is_video_mp4 = header.is_video_flag() && free_image_format == -1;
        let conditional_variants = match container_version {
            TexContainerVersion::V4 => {
                let count = r.read_u32("texb_conditional_count")? as usize;
                if count > 4096 {
                    return Err(PkgError::OutOfBounds {
                        context: format!("texb conditional count {count} exceeds cap 4096"),
                    });
                }
                for _ in 0..count {
                    let _group = r.read_u32("texb_conditional_group")?;
                    let _id = r.read_u32("texb_conditional_id")?;
                    let _flags = r.read_u32("texb_conditional_flags")?;
                    let _condition = r.read_nul_string(MAX_JSON_LEN, "texb_conditional_json")?;
                }
                count
            }
            _ => 0,
        };

        let mut images = Vec::with_capacity(image_count as usize);
        for _ in 0..image_count {
            let mipmap_count = r.read_u32("tex_mipmap_count")?;
            if mipmap_count > MAX_MIPMAPS {
                return Err(PkgError::OutOfBounds {
                    context: format!("tex mipmap_count {mipmap_count} exceeds cap {MAX_MIPMAPS}"),
                });
            }
            let mut mipmaps = Vec::with_capacity(mipmap_count as usize);
            for _ in 0..mipmap_count {
                let width = r.read_u32("mip_width")?;
                let height = r.read_u32("mip_height")?;

                let (was_lz4_compressed, decompressed_size) = match container_version {
                    TexContainerVersion::V1 => (false, 0usize),
                    TexContainerVersion::V2 | TexContainerVersion::V3 | TexContainerVersion::V4 => {
                        let lz4_flag = r.read_u32("mip_is_lz4")?;
                        let decomp = r.read_u32("mip_decompressed_bytes")? as usize;
                        (lz4_flag != 0, decomp)
                    }
                };

                let byte_count = r.read_u32("mip_byte_count")? as usize;
                let raw_slice = r.read_exact(byte_count, "mip_payload")?;

                let data = if was_lz4_compressed {
                    if decompressed_size > MAX_DECOMPRESSED_BYTES {
                        return Err(PkgError::OutOfBounds {
                            context: format!(
                                "LZ4 decompressed size {decompressed_size} exceeds safety cap"
                            ),
                        });
                    }
                    lz4_flex::block::decompress(raw_slice, decompressed_size)
                        .map_err(|e| PkgError::Lz4Decompress(e.to_string()))?
                } else {
                    raw_slice.to_vec()
                };

                mipmaps.push(TexMipmap {
                    width,
                    height,
                    data,
                });

                if conditional_variants > 0 {
                    let group_count = r.read_u32("texb_conditional_group_count")? as usize;
                    if group_count > 4096 {
                        return Err(PkgError::OutOfBounds {
                            context: format!(
                                "texb conditional group count {group_count} exceeds cap 4096"
                            ),
                        });
                    }
                    for _ in 0..group_count {
                        let record_count = r.read_u32("texb_conditional_record_count")? as usize;
                        if record_count > 4096 {
                            return Err(PkgError::OutOfBounds {
                                context: format!(
                                    "texb conditional record count {record_count} exceeds cap 4096"
                                ),
                            });
                        }
                        for _ in 0..record_count {
                            let _word = r.read_u32("texb_conditional_mip_word")?;
                            let _id = r.read_u32("texb_conditional_mip_id")?;
                            let _x = r.read_u32("texb_conditional_mip_x")?;
                            let _y = r.read_u32("texb_conditional_mip_y")?;
                            let _w = r.read_u32("texb_conditional_mip_w")?;
                            let _h = r.read_u32("texb_conditional_mip_h")?;
                            let _format = r.read_i32("texb_conditional_mip_format")?;
                            let payload_bytes = r.read_u32("texb_conditional_mip_size")? as usize;
                            let _payload =
                                r.read_exact(payload_bytes, "texb_conditional_mip_payload")?;
                        }
                    }
                }
            }
            images.push(TexImage { mipmaps });
        }

        let spritesheet = if r.remaining() >= 9 && r.peek_slice(4) == Some(b"TEXS") {
            Some(parse_spritesheet(&mut r)?)
        } else {
            None
        };

        let _trailing_bytes = r.remaining();

        return Ok(Self {
            header,
            free_image_format,
            is_video_mp4,
            images,
            spritesheet,
        });
    }

    pub fn video_mp4_bytes(&self) -> Option<&[u8]> {
        let mip = self.images.first()?.mipmaps.first()?;
        if mip.data.is_empty() {
            return None;
        }
        if self.is_video_mp4
            || (self.header.is_video_flag()
                && self.free_image_format < 0
                && looks_like_mp4(&mip.data))
            || looks_like_mp4(&mip.data)
        {
            return Some(&mip.data);
        }
        return None;
    }

    fn decode_embedded(&self, data: &[u8]) -> Result<DecodedRgbaImage> {
        let dyn_img = image::load_from_memory(data)
            .or_else(|first_err| {
                if self.free_image_format == 17 {
                    return image::load_from_memory_with_format(data, image::ImageFormat::Tga);
                }
                return Err(first_err);
            })
            .map_err(|e| {
                return PkgError::ImageCodec(format!("embedded codec decode failed: {e}"));
            })?;
        let rgba = dyn_img.to_rgba8();
        let (width, height) = rgba.dimensions();
        return Ok(DecodedRgbaImage {
            width,
            height,
            pixels: rgba.into_raw(),
        });
    }

    pub fn decode_embedded_mips(
        &self,
        image_index: usize,
        size: (u32, u32),
    ) -> Vec<DecodedRgbaImage> {
        let Some(image) = self.images.get(image_index) else {
            return Vec::new();
        };
        return image
            .mipmaps
            .iter()
            .enumerate()
            .skip(1)
            .map_while(|(level, mip)| {
                if self.free_image_format < 0 && !looks_like_encoded_image(&mip.data) {
                    return None;
                }
                let expected = ((size.0 >> level).max(1), (size.1 >> level).max(1));
                let decoded = self.decode_embedded(&mip.data).ok()?;
                return ((decoded.width, decoded.height) == expected).then_some(decoded);
            })
            .collect();
    }

    pub fn decode_image_to_rgba(&self, image_index: usize) -> Result<DecodedRgbaImage> {
        if self.is_video_mp4
            || (self.header.is_video_flag() && self.free_image_format < 0)
            || self.video_mp4_bytes().is_some()
        {
            return Err(PkgError::EmbeddedVideoTexture);
        }

        let img = self
            .images
            .get(image_index)
            .ok_or(PkgError::MissingImageData("image index out of range"))?;
        let mip = img
            .mipmaps
            .first()
            .ok_or(PkgError::MissingImageData("image contains zero mipmaps"))?;

        if self.free_image_format >= 0 || looks_like_encoded_image(&mip.data) {
            return self.decode_embedded(&mip.data);
        }

        let mip_w = mip.width;
        let mip_h = mip.height;
        let full_rgba = match self.header.format {
            TexFormat::Rgba8888 => {
                let expected = (mip_w as usize)
                    .checked_mul(mip_h as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| {
                        return PkgError::OutOfBounds {
                            context: "RGBA8888 dimensions overflow".to_string(),
                        };
                    })?;
                if mip.data.len() < expected {
                    return Err(PkgError::OutOfBounds {
                        context: format!(
                            "RGBA8888 mipmap too small: {} < {expected}",
                            mip.data.len()
                        ),
                    });
                }
                mip.data[..expected].to_vec()
            }
            TexFormat::Dxt1 => decode_dxt1(&mip.data, mip_w, mip_h)?,
            TexFormat::Dxt3 => decode_dxt3(&mip.data, mip_w, mip_h)?,
            TexFormat::Dxt5 => decode_dxt5(&mip.data, mip_w, mip_h)?,
            TexFormat::Rg88 => {
                let expected = (mip_w as usize)
                    .checked_mul(mip_h as usize)
                    .and_then(|n| n.checked_mul(2))
                    .ok_or_else(|| {
                        return PkgError::OutOfBounds {
                            context: "RG88 dimensions overflow".to_string(),
                        };
                    })?;
                if mip.data.len() < expected {
                    return Err(PkgError::OutOfBounds {
                        context: format!("RG88 mipmap too small: {} < {expected}", mip.data.len()),
                    });
                }
                let mut out = Vec::with_capacity(expected * 2);
                for pair in mip.data[..expected].as_chunks::<2>().0 {
                    out.extend_from_slice(&[pair[0], pair[1], 0, 255]);
                }
                out
            }
            TexFormat::R8 => {
                let expected = (mip_w as usize)
                    .checked_mul(mip_h as usize)
                    .ok_or_else(|| {
                        return PkgError::OutOfBounds {
                            context: "R8 dimensions overflow".to_string(),
                        };
                    })?;
                if mip.data.len() < expected {
                    return Err(PkgError::OutOfBounds {
                        context: format!("R8 mipmap too small: {} < {expected}", mip.data.len()),
                    });
                }
                let mut out = Vec::with_capacity(expected * 4);
                for &v in &mip.data[..expected] {
                    out.extend_from_slice(&[v, v, v, 255]);
                }
                out
            }
            TexFormat::Unsupported(format_id) => {
                return Err(PkgError::UnsupportedTexFormat { format_id });
            }
        };

        let target_w = if self.header.image_width > 0 && self.header.image_width <= mip_w {
            self.header.image_width
        } else {
            mip_w
        };
        let target_h = if self.header.image_height > 0 && self.header.image_height <= mip_h {
            self.header.image_height
        } else {
            mip_h
        };

        if target_w == mip_w && target_h == mip_h {
            return Ok(DecodedRgbaImage {
                width: mip_w,
                height: mip_h,
                pixels: full_rgba,
            });
        } else {
            let mut cropped = Vec::with_capacity((target_w * target_h * 4) as usize);
            let src_stride = (mip_w * 4) as usize;
            let dst_stride = (target_w * 4) as usize;
            for row in 0..target_h as usize {
                let start = row * src_stride;
                cropped.extend_from_slice(&full_rgba[start..start + dst_stride]);
            }
            return Ok(DecodedRgbaImage {
                width: target_w,
                height: target_h,
                pixels: cropped,
            });
        }
    }
}

fn parse_spritesheet(r: &mut BinReader<'_>) -> Result<TexSpritesheet> {
    let magic = r.read_nul_string(MAX_MAGIC_STRING, "texs_magic")?;
    let is_v1 = match magic.as_str() {
        "TEXS0001" => true,
        "TEXS0002" | "TEXS0003" => false,
        _ => {
            return Err(PkgError::UnsupportedTexMagic {
                expected: "TEXS",
                found: magic,
            });
        }
    };

    let frame_count = r.read_u32("texs_frame_count")?;
    if frame_count > MAX_SPRITE_FRAMES {
        return Err(PkgError::OutOfBounds {
            context: format!("texs frame_count {frame_count} exceeds cap {MAX_SPRITE_FRAMES}"),
        });
    }

    let (_gif_width, _gif_height) = if magic == "TEXS0003" {
        (
            Some(r.read_u32("texs3_gif_width")?),
            Some(r.read_u32("texs3_gif_height")?),
        )
    } else {
        (None, None)
    };

    let mut frames = Vec::with_capacity(frame_count as usize);
    for _ in 0..frame_count {
        let image_id = r.read_u32("texs_frame_image_id")?;
        let frame_time = r.read_f32("texs_frame_time")?;
        let (x, y, width, width_y, height_x, height) = if is_v1 {
            (
                r.read_i32("texs1_x")? as f32,
                r.read_i32("texs1_y")? as f32,
                r.read_i32("texs1_w")? as f32,
                r.read_i32("texs1_wy")? as f32,
                r.read_i32("texs1_hx")? as f32,
                r.read_i32("texs1_h")? as f32,
            )
        } else {
            (
                r.read_f32("texs_x")?,
                r.read_f32("texs_y")?,
                r.read_f32("texs_w")?,
                r.read_f32("texs_wy")?,
                r.read_f32("texs_hx")?,
                r.read_f32("texs_h")?,
            )
        };
        frames.push(TexSpriteFrame {
            image_id,
            frame_time,
            x,
            y,
            width,
            width_y,
            height_x,
            height,
        });
    }

    return Ok(TexSpritesheet { frames });
}

fn looks_like_mp4(bytes: &[u8]) -> bool {
    return bytes.len() >= 12 && &bytes[4..8] == b"ftyp";
}

fn looks_like_encoded_image(bytes: &[u8]) -> bool {
    return bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"BM")
        || bytes.starts_with(b"II*\x00")
        || bytes.starts_with(b"MM\x00*")
        || bytes.starts_with(b"#?RADIANCE")
        || bytes.starts_with(b"#?RGBE");
}

#[cfg(test)]
pub fn build_synthetic_tex_v3(
    format_id: u32,
    flags: u32,
    tex_w: u32,
    tex_h: u32,
    img_w: u32,
    img_h: u32,
    free_image_format: i32,
    lz4_compress: bool,
    raw_mip0: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"TEXV0005\0");
    out.extend_from_slice(b"TEXI0001\0");
    out.extend_from_slice(&format_id.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&tex_w.to_le_bytes());
    out.extend_from_slice(&tex_h.to_le_bytes());
    out.extend_from_slice(&img_w.to_le_bytes());
    out.extend_from_slice(&img_h.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    out.extend_from_slice(b"TEXB0003\0");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&free_image_format.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&tex_w.to_le_bytes());
    out.extend_from_slice(&tex_h.to_le_bytes());

    if lz4_compress {
        let compressed = lz4_flex::block::compress(raw_mip0);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(raw_mip0.len() as u32).to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&compressed);
    } else {
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(raw_mip0.len() as u32).to_le_bytes());
        out.extend_from_slice(raw_mip0);
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicitly_reports_unsupported_tex_format_id() {
        let tex_bytes = build_synthetic_tex_v3(99, 0, 4, 4, 4, 4, -1, false, &[0u8; 16]);
        let tex = TexFile::from_bytes(&tex_bytes).expect("header parses cleanly");
        assert_eq!(tex.header.format, TexFormat::Unsupported(99));
        assert!(matches!(
            tex.decode_image_to_rgba(0),
            Err(PkgError::UnsupportedTexFormat { format_id: 99 })
        ));
    }

    #[test]
    fn decodes_r8_and_rg88_and_embedded_png_tex() {
        let r8_tex = build_synthetic_tex_v3(9, 0, 2, 2, 2, 2, -1, false, &[10, 20, 30, 40]);
        let decoded_r8 = TexFile::from_bytes(&r8_tex)
            .unwrap()
            .decode_image_to_rgba(0)
            .unwrap();
        assert_eq!(&decoded_r8.pixels[0..4], &[10, 10, 10, 255]);

        let rg_tex = build_synthetic_tex_v3(8, 0, 2, 1, 2, 1, -1, false, &[11, 22, 33, 44]);
        let decoded_rg = TexFile::from_bytes(&rg_tex)
            .unwrap()
            .decode_image_to_rgba(0)
            .unwrap();
        assert_eq!(&decoded_rg.pixels[0..4], &[11, 22, 0, 255]);

        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([12, 34, 56, 255]));
        let mut png_buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png_buf, image::ImageFormat::Png).unwrap();
        let embedded_tex =
            build_synthetic_tex_v3(0, 0, 3, 2, 3, 2, 13, false, &png_buf.into_inner());
        let decoded_png = TexFile::from_bytes(&embedded_tex)
            .unwrap()
            .decode_image_to_rgba(0)
            .unwrap();
        assert_eq!((decoded_png.width, decoded_png.height), (3, 2));
        assert_eq!(&decoded_png.pixels[0..4], &[12, 34, 56, 255]);
    }

    #[test]
    fn embedded_mips_stop_at_the_first_wrong_size() {
        let png = |width: u32, height: u32| {
            let mut data = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(width, height)
                .write_to(&mut data, image::ImageFormat::Png)
                .unwrap();
            return TexMipmap {
                width,
                height,
                data: data.into_inner(),
            };
        };
        let bytes = build_synthetic_tex_v3(0, 0, 8, 4, 8, 4, 13, false, &png(8, 4).data);
        let mut tex = TexFile::from_bytes(&bytes).unwrap();
        tex.images[0]
            .mipmaps
            .extend([png(4, 2), png(2, 1), png(3, 3), png(1, 1)]);
        let sizes: Vec<(u32, u32)> = tex
            .decode_embedded_mips(0, (8, 4))
            .iter()
            .map(|mip| (mip.width, mip.height))
            .collect();
        assert_eq!(sizes, [(4, 2), (2, 1)]);
    }

    #[test]
    fn exposes_embedded_mp4_payload_from_texb0004_video_texture() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TEXV0005\0");
        buf.extend_from_slice(b"TEXI0001\0");
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&TEX_FLAG_IS_VIDEO_TEXTURE.to_le_bytes());
        buf.extend_from_slice(&640u32.to_le_bytes());
        buf.extend_from_slice(&360u32.to_le_bytes());
        buf.extend_from_slice(&640u32.to_le_bytes());
        buf.extend_from_slice(&360u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(b"TEXB0004\0");
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&(-1i32).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&640u32.to_le_bytes());
        buf.extend_from_slice(&360u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        let fake_mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom";
        buf.extend_from_slice(&(fake_mp4.len() as u32).to_le_bytes());
        buf.extend_from_slice(fake_mp4);

        let parsed = TexFile::from_bytes(&buf).expect("parse TEXB0004 MP4");
        assert!(parsed.is_video_mp4);
        assert_eq!(parsed.video_mp4_bytes(), Some(fake_mp4.as_slice()));

        let unflagged_mp4_tex = build_synthetic_tex_v3(0, 0, 2, 2, 2, 2, -1, false, fake_mp4);
        let parsed_unflagged = TexFile::from_bytes(&unflagged_mp4_tex).expect("parse unflagged");
        assert!(!parsed_unflagged.is_video_mp4);
        assert_eq!(
            parsed_unflagged.video_mp4_bytes(),
            Some(fake_mp4.as_slice())
        );
        assert!(matches!(
            parsed_unflagged.decode_image_to_rgba(0),
            Err(PkgError::EmbeddedVideoTexture)
        ));
    }

    #[test]
    fn decodes_lz4_compressed_dxt5_tex_with_padding_crop() {
        let block = [255, 0, 0, 0, 0, 0, 0, 0, 0x00, 0xF8, 0x00, 0x00, 0, 0, 0, 0];
        let mut raw_dxt5 = Vec::with_capacity(64);
        for _ in 0..4 {
            raw_dxt5.extend_from_slice(&block);
        }

        let tex_bytes = build_synthetic_tex_v3(4, 0x40, 8, 8, 6, 5, -1, true, &raw_dxt5);
        let tex = TexFile::from_bytes(&tex_bytes).expect("valid LZ4 DXT5 tex");
        assert_eq!(tex.header.format, TexFormat::Dxt5);

        let decoded = tex.decode_image_to_rgba(0).expect("decode to RGBA8");
        assert_eq!((decoded.width, decoded.height), (6, 5));
        assert_eq!(decoded.pixels.len(), 6 * 5 * 4);
        assert_eq!(&decoded.pixels[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn parses_texb0004_conditional_variant_groups() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TEXV0005\0");
        buf.extend_from_slice(b"TEXI0001\0");
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(b"TEXB0004\0");
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&13i32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&7u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(b"{\"x\":1}\0");
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        let raw = b"PNGDATA";
        buf.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        buf.extend_from_slice(raw);
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        for word in [1u32, 9, 0, 0, 1, 1] {
            buf.extend_from_slice(&word.to_le_bytes());
        }
        buf.extend_from_slice(&13i32.to_le_bytes());
        let variant = b"VAR";
        buf.extend_from_slice(&(variant.len() as u32).to_le_bytes());
        buf.extend_from_slice(variant);

        let tex = TexFile::from_bytes(&buf).expect("parse TEXB0004 conditional mip");
        assert_eq!(tex.free_image_format, 13);
        assert_eq!(tex.images.len(), 1);
        assert_eq!(tex.images[0].mipmaps.len(), 1);
        assert_eq!(tex.images[0].mipmaps[0].width, 2);
        assert_eq!(tex.images[0].mipmaps[0].height, 2);
        assert_eq!(tex.images[0].mipmaps[0].data, raw);
    }
}
