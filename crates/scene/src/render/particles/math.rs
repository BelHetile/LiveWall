use std::ops::{Add, AddAssign, Div, Index, IndexMut, Mul, MulAssign, Neg, Sub, SubAssign};

use crate::render::puppet::invert_mat4;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct V3(pub [f32; 3]);

pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    return V3([x, y, z]);
}

impl V3 {
    pub const ZERO: Self = Self([0.0; 3]);
    pub const ONE: Self = Self([1.0; 3]);

    pub const fn splat(value: f32) -> Self {
        return Self([value; 3]);
    }

    pub fn map(self, f: impl FnMut(f32) -> f32) -> Self {
        return Self(self.0.map(f));
    }

    pub fn zip(self, other: Self, f: impl Fn(f32, f32) -> f32) -> Self {
        return Self(std::array::from_fn(|i| f(self.0[i], other.0[i])));
    }

    pub fn dot(self, other: Self) -> f32 {
        return self[0] * other[0] + self[1] * other[1] + self[2] * other[2];
    }

    pub fn cross(self, b: Self) -> Self {
        return v3(
            self[1] * b[2] - self[2] * b[1],
            self[2] * b[0] - self[0] * b[2],
            self[0] * b[1] - self[1] * b[0],
        );
    }

    pub fn length_squared(self) -> f32 {
        return self.dot(self);
    }

    pub fn length(self) -> f32 {
        return self.length_squared().sqrt();
    }

    pub fn normalized(self) -> Self {
        let length = self.length();
        return if length > 0.0 {
            self / length
        } else {
            Self::ZERO
        };
    }

    pub fn max_element(self) -> f32 {
        return self[0].max(self[1]).max(self[2]);
    }

    pub fn min_element(self) -> f32 {
        return self[0].min(self[1]).min(self[2]);
    }

    pub fn is_finite(self) -> bool {
        return self.0.iter().all(|v| v.is_finite());
    }

    pub fn lerp(self, to: Self, t: f32) -> Self {
        return self + (to - self) * t;
    }
}

impl Index<usize> for V3 {
    type Output = f32;
    fn index(&self, index: usize) -> &f32 {
        return &self.0[index];
    }
}

impl IndexMut<usize> for V3 {
    fn index_mut(&mut self, index: usize) -> &mut f32 {
        return &mut self.0[index];
    }
}

impl Add for V3 {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        return self.zip(other, |a, b| a + b);
    }
}

impl Sub for V3 {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        return self.zip(other, |a, b| a - b);
    }
}

impl Mul for V3 {
    type Output = Self;
    fn mul(self, other: Self) -> Self {
        return self.zip(other, |a, b| a * b);
    }
}

impl Mul<f32> for V3 {
    type Output = Self;
    fn mul(self, factor: f32) -> Self {
        return self.map(|v| v * factor);
    }
}

impl Div<f32> for V3 {
    type Output = Self;
    fn div(self, divisor: f32) -> Self {
        return self.map(|v| v / divisor);
    }
}

impl Neg for V3 {
    type Output = Self;
    fn neg(self) -> Self {
        return self.map(|v| -v);
    }
}

impl AddAssign for V3 {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl SubAssign for V3 {
    fn sub_assign(&mut self, other: Self) {
        *self = *self - other;
    }
}

impl MulAssign<f32> for V3 {
    fn mul_assign(&mut self, factor: f32) {
        *self = *self * factor;
    }
}

impl MulAssign for V3 {
    fn mul_assign(&mut self, other: Self) {
        *self = *self * other;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Basis(pub [V3; 3]);

impl Basis {
    pub const IDENTITY: Self = Self([v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0)]);

    pub fn apply(&self, v: V3) -> V3 {
        return self.0[0] * v[0] + self.0[1] * v[1] + self.0[2] * v[2];
    }

    pub fn apply_transposed(&self, v: V3) -> V3 {
        return v3(self.0[0].dot(v), self.0[1].dot(v), self.0[2].dot(v));
    }

    pub fn determinant(&self) -> f32 {
        return self.0[0].dot(self.0[1].cross(self.0[2]));
    }

    pub fn inverse(&self) -> Self {
        let [a, b, c] = self.0;
        let determinant = self.determinant();
        let rows = [b.cross(c), c.cross(a), a.cross(b)].map(|row| row / determinant);
        return Self(std::array::from_fn(|i| {
            return v3(rows[0][i], rows[1][i], rows[2][i]);
        }));
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M4(pub [f32; 16]);

impl M4 {
    pub const IDENTITY: Self = Self([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);

    pub fn translation(offset: V3) -> Self {
        let mut out = Self::IDENTITY;
        out.set_origin(offset);
        return out;
    }

    pub fn placed(origin: V3, angles: V3, scale: V3) -> Self {
        let (sx, cx) = angles[0].sin_cos();
        let (sy, cy) = angles[1].sin_cos();
        let (sz, cz) = angles[2].sin_cos();
        let axes = Basis([
            v3(cy * cz, cy * sz, -sy) * scale[0],
            v3(sy * cz * sx - cx * sz, sy * sz * sx + cx * cz, sx * cy) * scale[1],
            v3(cx * cz * sy + sx * sz, cx * sz * sy - sx * cz, cx * cy) * scale[2],
        ]);
        return Self::from_basis(axes, origin);
    }

    pub fn from_basis(basis: Basis, origin: V3) -> Self {
        let mut out = Self::IDENTITY;
        for column in 0..3 {
            out.0[column * 4..column * 4 + 3].copy_from_slice(&basis.0[column].0);
        }
        out.set_origin(origin);
        return out;
    }

    pub fn mul(&self, other: &Self) -> Self {
        let mut out = [0.0f32; 16];
        for column in 0..4 {
            for row in 0..4 {
                out[column * 4 + row] = (0..4)
                    .map(|k| self.0[k * 4 + row] * other.0[column * 4 + k])
                    .sum();
            }
        }
        return Self(out);
    }

    pub fn inverse(&self) -> Self {
        return Self(invert_mat4(&self.0));
    }

    pub fn basis(&self) -> Basis {
        let m = &self.0;
        return Basis([
            v3(m[0], m[1], m[2]),
            v3(m[4], m[5], m[6]),
            v3(m[8], m[9], m[10]),
        ]);
    }

    pub fn origin(&self) -> V3 {
        return v3(self.0[12], self.0[13], self.0[14]);
    }

    pub fn set_origin(&mut self, origin: V3) {
        self.0[12..15].copy_from_slice(&origin.0);
    }

    pub fn point(&self, v: V3) -> V3 {
        return self.vector(v) + self.origin();
    }

    pub fn vector(&self, v: V3) -> V3 {
        return self.basis().apply(v);
    }

    pub fn project(&self, v: V3) -> V3 {
        let w = self.0[3] * v[0] + self.0[7] * v[1] + self.0[11] * v[2] + self.0[15];
        return self.point(v) / w;
    }
}

pub struct Rng {
    state: [u32; 624],
    index: usize,
    crt: u32,
}

impl Rng {
    pub fn new(seed: u32) -> Self {
        let mut state = [0u32; 624];
        state[0] = seed;
        for i in 1..state.len() {
            let previous = state[i - 1];
            state[i] = 1_812_433_253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(i as u32);
        }
        return Self {
            state,
            index: 624,
            crt: 1,
        };
    }

    pub fn next(&mut self) -> u32 {
        if self.index >= self.state.len() {
            for i in 0..self.state.len() {
                let bits =
                    (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % 624] & 0x7FFF_FFFF);
                let mut value = self.state[(i + 397) % 624] ^ (bits >> 1);
                if bits & 1 != 0 {
                    value ^= 0x9908_B0DF;
                }
                self.state[i] = value;
            }
            self.index = 0;
        }
        let mut value = self.state[self.index];
        self.index += 1;
        value ^= value >> 11;
        value ^= (value << 7) & 0x9D2C_5680;
        value ^= (value << 15) & 0xEFC6_0000;
        value ^= value >> 18;
        return value;
    }

    pub fn draw(&mut self, low: f32, high: f32) -> f32 {
        return low + (high - low) * ((self.next() >> 8) as f32 / 16_777_216.0);
    }

    pub fn unit(&mut self) -> f32 {
        return self.draw(0.0, 1.0);
    }

    pub fn above_zero(&mut self) -> f32 {
        return self.draw(1e-5, 1.0);
    }

    pub fn shaped(&mut self, exponent: f32) -> f32 {
        let u = self.unit();
        return if exponent == 1.0 { u } else { u.powf(exponent) };
    }

    pub fn shaped_v3(&mut self, low: V3, high: V3, exponent: f32) -> V3 {
        return low
            .zip(high, |a, b| b - a)
            .map(|d| d * self.shaped(exponent))
            + low;
    }

    pub fn index(&mut self, count: usize) -> usize {
        return ((u64::from(self.next()) * count as u64) >> 32) as usize;
    }

    pub fn crt(&mut self) -> u32 {
        self.crt = self.crt.wrapping_mul(214_013).wrapping_add(2_531_011);
        return (self.crt >> 16) & 0x7FFF;
    }
}

pub fn saturate(value: f32) -> f32 {
    return if value > 0.0 { value.min(1.0) } else { 0.0 };
}

pub fn ramp(t: f32, start_time: f32, end_time: f32) -> f32 {
    return saturate((t - start_time) / (end_time - start_time));
}

pub fn hsv_to_rgb(hsv: V3) -> V3 {
    let sector = (hsv[0] - hsv[0].floor()) * 6.0;
    let chroma = hsv[2] * hsv[1];
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let base = match sector as u32 {
        0 => v3(chroma, x, 0.0),
        1 => v3(x, chroma, 0.0),
        2 => v3(0.0, chroma, x),
        3 => v3(0.0, x, chroma),
        4 => v3(x, 0.0, chroma),
        _ => v3(chroma, 0.0, x),
    };
    return base + V3::splat(hsv[2] - chroma);
}

pub fn rgb_to_hsv(rgb: V3) -> V3 {
    let high = rgb.max_element();
    let chroma = high - rgb.min_element();
    if chroma <= 0.0 {
        return v3(0.0, 0.0, high);
    }
    let hue = if high == rgb[0] {
        (rgb[1] - rgb[2]) / chroma
    } else if high == rgb[1] {
        (rgb[2] - rgb[0]) / chroma + 2.0
    } else {
        (rgb[0] - rgb[1]) / chroma + 4.0
    } / 6.0;
    return v3(if hue < 0.0 { hue + 1.0 } else { hue }, chroma / high, high);
}

#[rustfmt::skip]
const PERMUTATION: [u8; 256] = [
    151, 160, 137, 91, 90, 15, 131, 13, 201, 95, 96, 53, 194, 233, 7, 225, 140, 36, 103, 30, 69, 142,
    8, 99, 37, 240, 21, 10, 23, 190, 6, 148, 247, 120, 234, 75, 0, 26, 197, 62, 94, 252, 219, 203, 117,
    35, 11, 32, 57, 177, 33, 88, 237, 149, 56, 87, 174, 20, 125, 136, 171, 168, 68, 175, 74, 165, 71,
    134, 139, 48, 27, 166, 77, 146, 158, 231, 83, 111, 229, 122, 60, 211, 133, 230, 220, 105, 92, 41,
    55, 46, 245, 40, 244, 102, 143, 54, 65, 25, 63, 161, 1, 216, 80, 73, 209, 76, 132, 187, 208, 89,
    18, 169, 200, 196, 135, 130, 116, 188, 159, 86, 164, 100, 109, 198, 173, 186, 3, 64, 52, 217, 226,
    250, 124, 123, 5, 202, 38, 147, 118, 126, 255, 82, 85, 212, 207, 206, 59, 227, 47, 16, 58, 17, 182,
    189, 28, 42, 223, 183, 170, 213, 119, 248, 152, 2, 44, 154, 163, 70, 221, 153, 101, 155, 167, 43,
    172, 9, 129, 22, 39, 253, 19, 98, 108, 110, 79, 113, 224, 232, 178, 185, 112, 104, 218, 246, 97,
    228, 251, 34, 242, 193, 238, 210, 144, 12, 191, 179, 162, 241, 81, 51, 145, 235, 249, 14, 239, 107,
    49, 192, 214, 31, 181, 199, 106, 157, 184, 84, 204, 176, 115, 121, 50, 45, 127, 4, 150, 254, 138,
    236, 205, 93, 222, 114, 67, 29, 24, 72, 243, 141, 128, 195, 78, 66, 215, 61, 156, 180,
];

const GRADIENTS: [V3; 12] = [
    v3(1.0, 1.0, 0.0),
    v3(-1.0, 1.0, 0.0),
    v3(1.0, -1.0, 0.0),
    v3(-1.0, -1.0, 0.0),
    v3(1.0, 0.0, 1.0),
    v3(-1.0, 0.0, 1.0),
    v3(1.0, 0.0, -1.0),
    v3(-1.0, 0.0, -1.0),
    v3(0.0, 1.0, 1.0),
    v3(0.0, -1.0, 1.0),
    v3(0.0, 1.0, -1.0),
    v3(0.0, -1.0, -1.0),
];

fn hash(index: i32) -> i32 {
    return i32::from(PERMUTATION[(index & 255) as usize]);
}

fn cell(value: f32) -> i32 {
    return value.floor() as i32;
}

pub fn simplex1(x: f32) -> f32 {
    let i = cell(x);
    let offset = x - i as f32;
    let corner = |hashed: i32, d: f32| {
        let gradient = (1 + (hashed & 7)) as f32;
        let sign = if hashed & 8 != 0 { -1.0 } else { 1.0 };
        return (1.0 - d * d).powi(4) * sign * gradient * d;
    };
    return 0.395 * (corner(hash(i), offset) + corner(hash(i.wrapping_add(1)), offset - 1.0));
}

pub fn simplex2(x: f32, y: f32) -> f32 {
    const F: f32 = 0.366_025_4;
    const G: f32 = 0.211_324_87;
    let skew = (x + y) * F;
    let (i, j) = (cell(x + skew), cell(y + skew));
    let unskew = i.wrapping_add(j) as f32 * G;
    let (x0, y0) = (x - (i as f32 - unskew), y - (j as f32 - unskew));
    let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
    let corner = |di: i32, dj: i32, cx: f32, cy: f32| {
        let falloff = 0.5 - cx * cx - cy * cy;
        if falloff < 0.0 {
            return 0.0;
        }
        let h = hash(i.wrapping_add(di).wrapping_add(hash(j.wrapping_add(dj)))) & 0x3F;
        let (u, v) = if h < 4 { (cx, cy) } else { (cy, cx) };
        let u = if h & 1 != 0 { -u } else { u };
        let v = if h & 2 != 0 { -2.0 * v } else { 2.0 * v };
        return falloff.powi(4) * (u + v);
    };
    return 45.230_65
        * (corner(0, 0, x0, y0)
            + corner(i1, j1, x0 - i1 as f32 + G, y0 - j1 as f32 + G)
            + corner(1, 1, x0 - 1.0 + 2.0 * G, y0 - 1.0 + 2.0 * G));
}

pub fn simplex3(x: f32, y: f32, z: f32) -> f32 {
    const G: f32 = 1.0 / 6.0;
    let skew = (x + y + z) / 3.0;
    let (i, j, k) = (cell(x + skew), cell(y + skew), cell(z + skew));
    let unskew = i.wrapping_add(j).wrapping_add(k) as f32 * G;
    let p = v3(
        x - (i as f32 - unskew),
        y - (j as f32 - unskew),
        z - (k as f32 - unskew),
    );
    let (first, second) = if p[0] >= p[1] {
        if p[1] >= p[2] {
            ([1, 0, 0], [1, 1, 0])
        } else if p[0] >= p[2] {
            ([1, 0, 0], [1, 0, 1])
        } else {
            ([0, 0, 1], [1, 0, 1])
        }
    } else if p[1] < p[2] {
        ([0, 0, 1], [0, 1, 1])
    } else if p[0] < p[2] {
        ([0, 1, 0], [0, 1, 1])
    } else {
        ([0, 1, 0], [1, 1, 0])
    };
    let corner = |o: [i32; 3], shift: f32| {
        let point = p - V3(o.map(|v| v as f32)) + V3::splat(shift);
        let falloff = 0.6 - point.length_squared();
        if falloff < 0.0 {
            return 0.0;
        }
        let inner = hash(
            j.wrapping_add(o[1])
                .wrapping_add(hash(k.wrapping_add(o[2]))),
        );
        let index = hash(i.wrapping_add(o[0]).wrapping_add(inner)) % 12;
        return falloff.powi(4) * GRADIENTS[index as usize].dot(point);
    };
    return 32.0
        * (corner([0; 3], 0.0)
            + corner(first, G)
            + corner(second, 2.0 * G)
            + corner([1; 3], 3.0 * G));
}

pub fn octaves(count: u32, mut noise: impl FnMut(f32) -> f32) -> f32 {
    let (mut sum, mut total, mut amplitude, mut frequency) = (0.0, 0.0, 1.0, 1.0);
    for _ in 0..count.max(1) {
        sum += amplitude * noise(frequency);
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    return sum / total;
}

pub fn seeded_simplex(seed: i32, x: f32) -> f32 {
    const PRIME_X: i32 = 0x1DDE_90C9;
    const PRIME_Y: i32 = 0x43C4_2E4D;
    const G: f32 = 0.211_324_87;
    const ROOT: f32 = 2.414_213_7;
    let f = x * 0.366_025_4;
    let (fx, fy) = ((f + x).floor(), f.floor());
    let t = G * (fx + fy);
    let (i, j) = (
        (fx as i32).wrapping_mul(PRIME_X),
        (fy as i32).wrapping_mul(PRIME_Y),
    );
    let (x0, y0) = (x - (fx - t), -(fy - t));
    let x_major = y0 < x0;
    let corner = |hashed: i32, a: f32, b: f32| {
        let falloff = (0.5 - a * a - b * b).max(0.0).powi(4);
        let mut h = (hashed ^ seed).wrapping_mul(0x27D4_EB2D);
        h ^= h >> 15;
        let a = if h & 1 != 0 { -a } else { a };
        let b = if h & 2 != 0 { -b } else { b };
        let gradient = if h & 4 != 0 {
            b * ROOT + a
        } else {
            a * ROOT + b
        };
        return gradient * falloff;
    };
    let (step_i, step_j, dx, dy) = if x_major {
        (PRIME_X, 0, 1.0, 0.0)
    } else {
        (0, PRIME_Y, 0.0, 1.0)
    };
    let last = 2.0 * G - 1.0;
    return 38.283_688
        * (corner(i ^ j, x0, y0)
            + corner(
                i.wrapping_add(step_i) ^ j.wrapping_add(step_j),
                x0 - dx + G,
                y0 - dy + G,
            )
            + corner(
                i.wrapping_add(PRIME_X) ^ j.wrapping_add(PRIME_Y),
                x0 + last,
                y0 + last,
            ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_numbers_match_the_reference_generator() {
        let mut rng = Rng::new(5489);
        assert_eq!(rng.next(), 3_499_211_612);
        assert_eq!(rng.next(), 581_869_302);
        for _ in 2..9999 {
            rng.next();
        }
        assert_eq!(rng.next(), 4_123_659_995);
    }

    #[test]
    fn colours_survive_the_trip_through_hsv() {
        for rgb in [
            v3(1.0, 0.0, 0.0),
            v3(0.2, 0.7, 0.4),
            v3(0.1, 0.3, 0.9),
            V3::splat(0.5),
        ] {
            assert!((hsv_to_rgb(rgb_to_hsv(rgb)) - rgb).length() < 1e-5);
        }
    }

    #[test]
    fn inverted_axes_undo_the_transform() {
        let placed = M4::placed(v3(3.0, 4.0, 5.0), v3(0.3, -0.7, 1.1), v3(2.0, 0.5, 1.5));
        let point = v3(-1.0, 6.0, 2.0);
        assert!((placed.inverse().point(placed.point(point)) - point).length() < 1e-4);
        let basis = placed.basis();
        assert!((basis.inverse().apply(basis.apply(point)) - point).length() < 1e-4);
    }

    #[test]
    fn noise_stays_in_range_and_varies() {
        let samples: Vec<f32> = (0..200)
            .flat_map(|i| {
                let x = i as f32 * 0.37 - 30.0;
                return [
                    simplex1(x),
                    simplex2(x, 1.5),
                    simplex3(x, 0.5, -x),
                    seeded_simplex(77, x),
                ];
            })
            .collect();
        assert!(samples.iter().all(|v| v.abs() < 1.3));
        assert!(samples.iter().any(|v| *v > 0.3) && samples.iter().any(|v| *v < -0.3));
    }
}
