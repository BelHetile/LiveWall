use glam::Vec3;

#[derive(Debug, Clone)]
pub struct Chance(u64);

impl Chance {
    pub fn new(seed: u64) -> Self {
        return Self(seed);
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = mix(self.0);
        return (mixed >> 40) as f32 / (1_u64 << 24) as f32;
    }

    pub fn between(&mut self, low: f32, high: f32) -> f32 {
        return low + (high - low) * self.unit();
    }

    pub fn curved(&mut self, low: f32, high: f32, exponent: f32) -> f32 {
        return low + (high - low) * self.unit().powf(exponent.max(0.01));
    }

    pub fn vector(&mut self, low: Vec3, high: Vec3) -> Vec3 {
        return Vec3::new(self.between(low.x, high.x), self.between(low.y, high.y), self.between(low.z, high.z));
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn pick(&mut self, count: usize) -> usize {
        return ((self.unit() * count as f32) as usize).min(count.saturating_sub(1));
    }
}

fn mix(value: u64) -> u64 {
    let value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    return value ^ (value >> 31);
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn lattice(x: i32, y: i32, z: i32, channel: u64) -> f32 {
    let joined = u64::from(x.cast_unsigned())
        ^ (u64::from(y.cast_unsigned()) << 21)
        ^ (u64::from(z.cast_unsigned()) << 42)
        ^ channel.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    return (mix(joined) >> 40) as f32 / (1_u64 << 23) as f32 - 1.0;
}

#[allow(clippy::cast_possible_truncation)]
pub fn noise(place: Vec3, channel: u64) -> f32 {
    let floor = place.floor();
    let part = place - floor;
    let ease = part * part * (Vec3::splat(3.0) - 2.0 * part);
    let base = [floor.x as i32, floor.y as i32, floor.z as i32];
    let mut total = 0.0;
    for corner in 0..8 {
        let step = [corner & 1, (corner >> 1) & 1, (corner >> 2) & 1];
        let weight: f32 = (0..3).map(|axis| if step[axis] == 1 { ease[axis] } else { 1.0 - ease[axis] }).product();
        let [x, y, z] = [0, 1, 2].map(|axis| base[axis].wrapping_add(step[axis]));
        total += weight * lattice(x, y, z, channel);
    }
    return total;
}

pub fn drift(place: Vec3) -> Vec3 {
    return Vec3::new(noise(place, 1), noise(place, 2), noise(place, 3));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_numbers_in_range() {
        let (mut first, mut second) = (Chance::new(7), Chance::new(7));
        let mut total = 0.0;
        for _ in 0..1000 {
            let value = first.between(2.0, 4.0);
            assert_eq!(value.to_bits(), second.between(2.0, 4.0).to_bits());
            assert!((2.0..=4.0).contains(&value));
            total += value;
        }
        assert!((total / 1000.0 - 3.0).abs() < 0.1);
        assert!(first.pick(3) < 3 && first.pick(0) == 0);
    }

    #[test]
    fn noise_is_smooth_and_bounded() {
        for step in 0_u8..100 {
            let place = Vec3::new(f32::from(step) * 0.37, 1.3, -2.1);
            let (here, near) = (noise(place, 0), noise(place + Vec3::X * 0.001, 0));
            assert!(here.abs() <= 1.0 && (here - near).abs() < 0.02);
        }
        assert_ne!(drift(Vec3::splat(0.4)), drift(Vec3::splat(5.4)));
    }
}
