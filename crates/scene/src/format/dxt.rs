use crate::format::error::{PkgError, Result};

pub fn decode_dxt1(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    return decode_blocks(data, width, height, 8, decode_bc1_block);
}

pub fn decode_dxt3(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    return decode_blocks(data, width, height, 16, decode_bc2_block);
}

pub fn decode_dxt5(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    return decode_blocks(data, width, height, 16, decode_bc3_block);
}

fn decode_blocks(
    data: &[u8],
    width: u32,
    height: u32,
    block_bytes: usize,
    decode_fn: fn(&[u8], &mut [[u8; 4]; 16]),
) -> Result<Vec<u8>> {
    let bw = (width as usize).div_ceil(4);
    let bh = (height as usize).div_ceil(4);
    let required = bw
        .checked_mul(bh)
        .and_then(|n| n.checked_mul(block_bytes))
        .ok_or_else(|| {
            return PkgError::OutOfBounds {
                context: format!("DXT dimensions {width}x{height} overflow"),
            };
        })?;

    if data.len() < required {
        return Err(PkgError::OutOfBounds {
            context: format!(
                "DXT buffer too small: have {} bytes, need {required} bytes for {width}x{height}",
                data.len()
            ),
        });
    }

    let out_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| {
            return PkgError::OutOfBounds {
                context: format!("RGBA output size overflow for {width}x{height}"),
            };
        })?;
    let mut out = vec![0u8; out_len];
    let mut block_pixels = [[0u8; 4]; 16];

    for by in 0..bh {
        for bx in 0..bw {
            let block_idx = by * bw + bx;
            let src = &data[block_idx * block_bytes..(block_idx + 1) * block_bytes];
            decode_fn(src, &mut block_pixels);

            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width as usize {
                        continue;
                    }
                    let dst_idx = (y * width as usize + x) * 4;
                    out[dst_idx..dst_idx + 4].copy_from_slice(&block_pixels[py * 4 + px]);
                }
            }
        }
    }

    return Ok(out);
}

#[inline]
fn rgb565_to_rgb888(c: u16) -> [u8; 3] {
    let r5 = ((c >> 11) & 0x1F) as u8;
    let g6 = ((c >> 5) & 0x3F) as u8;
    let b5 = (c & 0x1F) as u8;
    return [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ];
}

fn decode_color_block(src: &[u8], allow_punchthrough_alpha: bool, out: &mut [[u8; 4]; 16]) {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let bits = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);

    let rgb0 = rgb565_to_rgb888(c0);
    let rgb1 = rgb565_to_rgb888(c1);

    let mut palette = [[0u8; 4]; 4];
    palette[0] = [rgb0[0], rgb0[1], rgb0[2], 255];
    palette[1] = [rgb1[0], rgb1[1], rgb1[2], 255];

    if c0 > c1 || !allow_punchthrough_alpha {
        for ch in 0..3 {
            palette[2][ch] = ((2 * u16::from(rgb0[ch]) + u16::from(rgb1[ch]) + 1) / 3) as u8;
            palette[3][ch] = ((u16::from(rgb0[ch]) + 2 * u16::from(rgb1[ch]) + 1) / 3) as u8;
        }
        palette[2][3] = 255;
        palette[3][3] = 255;
    } else {
        for ch in 0..3 {
            palette[2][ch] = u16::midpoint(u16::from(rgb0[ch]), u16::from(rgb1[ch])) as u8;
        }
        palette[2][3] = 255;
        palette[3] = [0, 0, 0, 0];
    }

    for (i, px) in out.iter_mut().enumerate() {
        let code = ((bits >> (i * 2)) & 0x3) as usize;
        *px = palette[code];
    }
}

fn decode_bc1_block(src: &[u8], out: &mut [[u8; 4]; 16]) {
    decode_color_block(src, true, out);
}

fn decode_bc2_block(src: &[u8], out: &mut [[u8; 4]; 16]) {
    decode_color_block(&src[8..16], false, out);
    let alpha_bits = u64::from_le_bytes([
        src[0], src[1], src[2], src[3], src[4], src[5], src[6], src[7],
    ]);
    for (i, px) in out.iter_mut().enumerate() {
        let a4 = ((alpha_bits >> (i * 4)) & 0xF) as u8;
        px[3] = (a4 << 4) | a4;
    }
}

fn decode_bc3_block(src: &[u8], out: &mut [[u8; 4]; 16]) {
    decode_color_block(&src[8..16], false, out);

    let a0 = src[0];
    let a1 = src[1];
    let mut alphas = [0u8; 8];
    alphas[0] = a0;
    alphas[1] = a1;

    if a0 > a1 {
        for k in 1..=6u16 {
            alphas[k as usize + 1] = (((7 - k) * u16::from(a0) + k * u16::from(a1) + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4u16 {
            alphas[k as usize + 1] = (((5 - k) * u16::from(a0) + k * u16::from(a1) + 2) / 5) as u8;
        }
        alphas[6] = 0;
        alphas[7] = 255;
    }

    let mut index_bits: u64 = 0;
    for (shift_byte, &b) in src[2..8].iter().enumerate() {
        index_bits |= u64::from(b) << (shift_byte * 8);
    }

    for (i, px) in out.iter_mut().enumerate() {
        let idx = ((index_bits >> (i * 3)) & 0x7) as usize;
        px[3] = alphas[idx];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_solid_dxt1_block_accurately() {
        let block = [0x00, 0xF8, 0x1F, 0x00, 0x00, 0x00, 0x00, 0x00];
        let rgba = decode_dxt1(&block, 4, 4).expect("valid 4x4 DXT1");
        assert_eq!(rgba.len(), 64);
        for px in rgba.as_chunks::<4>().0 {
            assert_eq!(*px, [255, 0, 0, 255]);
        }
    }

    #[test]
    fn decodes_dxt5_interpolated_alpha_block() {
        let block = [
            200, 100, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0x00, 0x00, 0, 0, 0, 0,
        ];
        let rgba = decode_dxt5(&block, 4, 4).expect("valid 4x4 DXT5");
        for px in rgba.as_chunks::<4>().0 {
            assert_eq!(*px, [255, 255, 255, 200]);
        }
    }

    #[test]
    fn decodes_dxt3_explicit_alpha_block() {
        let block = [
            0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0xE0, 0x07, 0x00, 0x00, 0, 0, 0, 0,
        ];
        let rgba = decode_dxt3(&block, 4, 4).expect("valid 4x4 DXT3");
        for px in rgba.as_chunks::<4>().0 {
            assert_eq!(*px, [0, 255, 0, 0x88]);
        }
    }
}
