use glam::Vec3;

/// Noise repeats after so many cells, so a clock that leads through it may start again there without a jump.
const REPEAT: i32 = 4096;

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

/// How far a clock has come through the noise. As `f32` a clock of some days would go in steps.
#[allow(clippy::cast_possible_truncation)]
pub fn passed(clock: f64, pace: f32) -> f32 {
    return (clock * f64::from(pace)).rem_euclid(f64::from(REPEAT)) as f32;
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
        let [x, y, z] = [0, 1, 2].map(|axis| base[axis].wrapping_add(step[axis]) & (REPEAT - 1));
        total += weight * lattice(x, y, z, channel);
    }
    return total;
}

// Three independent fields of noise for the price of one: each corner of a cell is mixed only once, and its bits are
// enough for all three.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn drift(place: Vec3) -> Vec3 {
    const BITS: u32 = 21;
    let floor = place.floor();
    let part = place - floor;
    let ease = part * part * (Vec3::splat(3.0) - 2.0 * part);
    let (x, y, z) = (floor.x as i32, floor.y as i32, floor.z as i32);
    let corner = |x: i32, y: i32, z: i32| {
        let [x, y, z] = [x, y, z].map(|cell| cell & (REPEAT - 1));
        let mixed = mix(u64::from(x.cast_unsigned())
            ^ (u64::from(y.cast_unsigned()) << BITS)
            ^ (u64::from(z.cast_unsigned()) << (2 * BITS)));
        let share =
            |index: u32| ((mixed >> (index * BITS)) & ((1 << BITS) - 1)) as f32 / (1_u64 << (BITS - 1)) as f32 - 1.0;
        return Vec3::new(share(0), share(1), share(2));
    };
    let edge = |y: i32, z: i32| corner(x, y, z).lerp(corner(x.wrapping_add(1), y, z), ease.x);
    let side = |z: i32| edge(y, z).lerp(edge(y.wrapping_add(1), z), ease.y);
    return side(z).lerp(side(z.wrapping_add(1)), ease.z);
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

    #[test]
    fn a_clock_leads_smoothly_through_noise_for_ever() {
        let turn = f64::from(REPEAT);
        let (noise_at, drift_at) = (
            |clock| noise(Vec3::new(passed(clock, 1.0), 0.5, 0.5), 11),
            |clock| drift(Vec3::new(0.3, 0.7, passed(clock, 1.0))),
        );
        for start in [0.0, turn, 250.0 * turn] {
            for step in [-0.002, 0.0, 0.002] {
                let (here, next) = (start + step, start + step + 0.002);
                assert!((noise_at(here) - noise_at(next)).abs() < 0.02, "{here}");
                assert!(drift_at(here).distance(drift_at(next)) < 0.02, "{here}");
            }
        }
        assert!((noise_at(turn + 0.4) - noise_at(0.4)).abs() < 0.001);
        assert!((passed(1e7 + 1.0 / 60.0, 0.5) - passed(1e7, 0.5) - 1.0 / 120.0).abs() < 1e-3);
    }

    #[test]
    fn drifting_has_no_favourite_direction() {
        let places = (0_u8..60).flat_map(|x| (0_u8..60).map(move |y| (f32::from(x), f32::from(y))));
        let list: Vec<Vec3> = places.map(|(x, y)| drift(Vec3::new(x * 0.61, y * 0.47 - 9.0, 0.3))).collect();
        #[allow(clippy::cast_precision_loss)]
        let mean = |part: &dyn Fn(&Vec3) -> f32| list.iter().map(part).sum::<f32>() / list.len() as f32;
        for axis in 0..3 {
            assert!(mean(&|push| push[axis]).abs() < 0.05, "it pushes neither way");
            assert!((0.08..0.25).contains(&mean(&|push| push[axis] * push[axis])), "as strongly as plain noise");
            assert!(mean(&|push| push[axis] * push[(axis + 1) % 3]).abs() < 0.03, "each axis for itself");
        }
        for step in 0_u8..200 {
            let place = Vec3::new(f32::from(step) * 0.093 - 9.0, 2.2, f32::from(step) * 0.051);
            assert!(drift(place).abs().max_element() <= 1.0);
            assert!(drift(place).distance(drift(place + Vec3::splat(0.001))) < 0.02, "it has no steps");
        }
    }
}
