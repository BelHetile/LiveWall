use std::f32::consts::TAU;

use glam::Vec2;

pub const BANDS: usize = 64;

const SIZE: usize = 2048;
const RATE: f32 = 44_100.0;
const GAIN: f32 = 4.0;
const RISE: f32 = 0.02;
const FALL: f32 = 0.12;
const QUIET: f32 = 1e-4;
const LOUDEST: f32 = 2.0;

// Where the bands begin, in steps of RATE / SIZE. The low ones are a step wide and the high ones grow by a tenth, so
// noise with equal energy per octave draws the same slope as in the original.
#[rustfmt::skip]
const EDGES: [f32; BANDS + 1] = [
    1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.1, 12.4, 13.6, 14.9, 16.2, 17.5, 18.8, 20.2, 21.7, 23.3, 24.9,
    26.6, 28.3, 30.1, 31.9, 33.8, 35.8, 37.9, 40.0, 42.2, 45.1, 48.9, 52.9, 57.6, 62.5, 68.4, 74.5, 81.8, 89.6, 98.4,
    108.0, 118.6, 130.6, 143.7, 158.1, 174.5, 192.1, 211.7, 233.3, 256.9, 282.7, 310.9, 341.8, 375.3, 411.7, 450.9,
    492.7, 537.5, 585.0, 635.3, 687.9, 743.1, 799.6, 858.4, 918.3,
];

// Loudness of the 64 bands of the left channel, from bass to treble, and then of the right one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels(pub [f32; BANDS * 2]);

pub struct Analyzer {
    step: f32,
    window: Vec<f32>,
    turns: Vec<Vec2>,
    work: Vec<Vec2>,
    levels: Levels,
}

fn product(left: Vec2, right: Vec2) -> Vec2 {
    return Vec2::new(left.x * right.x - left.y * right.y, left.x * right.y + left.y * right.x);
}

fn transform(work: &mut [Vec2], turns: &[Vec2]) {
    let size = work.len();
    let spare = usize::BITS - size.trailing_zeros();
    for index in 0..size {
        let other = index.reverse_bits() >> spare;
        if index < other {
            work.swap(index, other);
        }
    }
    let mut half = 1;
    while half < size {
        let stride = size / (half * 2);
        for block in work.chunks_exact_mut(half * 2) {
            let (low, high) = block.split_at_mut(half);
            for (index, (low, high)) in low.iter_mut().zip(high).enumerate() {
                let turned = product(*high, turns[index * stride]);
                (*low, *high) = (*low + turned, *low - turned);
            }
        }
        half *= 2;
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn sum(from: f32, to: f32, loudness: impl Fn(usize) -> f32) -> f32 {
    let share = |bin: usize| (to.min(bin as f32 + 1.0) - from.max(bin as f32)).max(0.0);
    return (from as usize..=to as usize).map(|bin| loudness(bin) * share(bin)).sum();
}

impl Default for Levels {
    fn default() -> Self {
        return Self([0.0; BANDS * 2]);
    }
}

impl Levels {
    // The same sound in fewer bands: each takes the loudest of the ones it covers.
    pub fn grouped(&self, bands: usize, right: bool) -> impl Iterator<Item = f32> {
        let group = (BANDS / bands.max(1)).max(1);
        let side = if right { &self.0[BANDS..] } else { &self.0[..BANDS] };
        return (0..bands).map(move |band| {
            let list = side.get(band * group..(band + 1) * group).unwrap_or_default();
            return list.iter().copied().fold(0.0, f32::max);
        });
    }
}

impl Analyzer {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn new(rate: f32) -> Self {
        let times = if rate.is_finite() { (rate / RATE).clamp(1.0, 8.0).round() as usize } else { 1 };
        let size = SIZE * times.next_power_of_two();
        let turn = |index: usize| TAU * index as f32 / size as f32;
        return Self {
            step: if rate.is_finite() && rate > 0.0 { RATE / SIZE as f32 * size as f32 / rate } else { 1.0 },
            window: (0..size).map(|index| 0.5 - 0.5 * turn(index).cos()).collect(),
            turns: (0..size / 2).map(|index| Vec2::new(turn(index).cos(), -turn(index).sin())).collect(),
            work: vec![Vec2::ZERO; size],
            levels: Levels::default(),
        };
    }

    // How many of the latest frames `hear` looks at.
    pub fn size(&self) -> usize {
        return self.window.len();
    }

    pub fn hear(&mut self, frames: &[[f32; 2]], seconds: f32) -> &Levels {
        let silent = frames.iter().flatten().all(|sample| sample.abs() < QUIET);
        let wanted = if silent { Levels::default() } else { self.measure(frames) };
        let part = |time: f32| 1.0 - (-seconds.max(0.0) / time).exp();
        let (rise, fall) = (part(RISE), part(FALL));
        for (level, wanted) in self.levels.0.iter_mut().zip(wanted.0) {
            *level += (wanted - *level) * if wanted > *level { rise } else { fall };
            if wanted == 0.0 && *level < QUIET {
                *level = 0.0;
            }
        }
        return &self.levels;
    }

    #[allow(clippy::cast_precision_loss)]
    fn measure(&mut self, frames: &[[f32; 2]]) -> Levels {
        let size = self.size();
        let frames = &frames[frames.len().saturating_sub(size)..];
        self.work.fill(Vec2::ZERO);
        let first = size - frames.len();
        for ((place, frame), window) in self.work[first..].iter_mut().zip(frames).zip(&self.window[first..]) {
            let frame = Vec2::from_array(*frame);
            *place = if frame.is_finite() { frame * *window } else { Vec2::ZERO };
        }
        // Two real signals share one transform: the left channel is its real part and the right one the imaginary.
        transform(&mut self.work, &self.turns);
        let scale = GAIN * 2.0 / size as f32;
        let loudness = |bin: usize, sign: f32| {
            if bin == 0 || bin >= size / 2 {
                return 0.0;
            }
            let (here, there) = (self.work[bin], self.work[size - bin]);
            return (here + Vec2::new(there.x, -there.y) * sign).length() * scale;
        };
        let mut levels = Levels::default();
        for (band, edges) in EDGES.windows(2).enumerate() {
            let (from, to) = (edges[0] * self.step, edges[1] * self.step);
            levels.0[band] = sum(from, to, |bin| loudness(bin, 1.0)).min(LOUDEST);
            levels.0[BANDS + band] = sum(from, to, |bin| loudness(bin, -1.0)).min(LOUDEST);
        }
        return levels;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::cast_precision_loss)]
    fn tone(rate: f32, pitch: f32, sides: [f32; 2]) -> Vec<[f32; 2]> {
        let wave = |index: usize| (TAU * pitch * index as f32 / rate).sin();
        return (0..20_000).map(|index| sides.map(|side| side * wave(index))).collect();
    }

    fn loudest(levels: &[f32]) -> usize {
        return (0..levels.len()).max_by(|left, right| levels[*left].total_cmp(&levels[*right])).expect("bands");
    }

    #[test]
    fn a_tone_lights_its_band_on_its_side() {
        for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
            for (pitch, band) in [(60.0, 1), (1000.0, 30), (10_000.0, 56)] {
                let mut analyzer = Analyzer::new(rate);
                let levels = *analyzer.hear(&tone(rate, pitch, [0.5, 0.0]), 1.0);
                let (left, right) = levels.0.split_at(BANDS);
                assert!(loudest(left).abs_diff(band) <= 1, "{pitch} Hz at {rate}: {}", loudest(left));
                assert!(left[loudest(left)] > 0.8, "{pitch} Hz at {rate}: {}", left[loudest(left)]);
                assert!(right.iter().all(|level| *level < 0.01), "nothing leaks to the other side");
            }
        }
    }

    #[test]
    fn sound_fades_away_and_ends_in_silence() {
        let mut analyzer = Analyzer::new(48_000.0);
        let silence = vec![[0.0; 2]; 2048];
        assert_eq!(*analyzer.hear(&[], 0.1), Levels::default());
        let loud = analyzer.hear(&tone(48_000.0, 200.0, [0.5, 0.5]), 0.1).0.iter().sum::<f32>();
        let later = analyzer.hear(&silence, 0.05).0.iter().sum::<f32>();
        assert!(later < loud && later > loud * 0.4, "{loud} then {later}");
        analyzer.hear(&silence, 5.0);
        assert_eq!(*analyzer.hear(&silence, 5.0), Levels::default());
        assert!(analyzer.hear(&[[f32::NAN; 2]; 512], 1.0).0.iter().all(|level| level.is_finite()));
    }

    #[test]
    fn fewer_bands_keep_the_loudest() {
        let mut levels = Levels::default();
        (levels.0[5], levels.0[BANDS + 63]) = (0.5, 0.75);
        assert_eq!(levels.grouped(16, false).collect::<Vec<_>>()[..3], [0.0, 0.5, 0.0]);
        assert_eq!(levels.grouped(32, true).last(), Some(0.75));
        assert_eq!(levels.grouped(64, true).count(), 64);
    }
}
