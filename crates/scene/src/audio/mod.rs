mod fft;
mod media;
mod sound;

pub use fft::{AudioSpectrumSnapshot, SpectrumAnalyzer};
pub use media::{MediaMetadataSnapshot, MediaPlaybackState};
pub use sound::{SceneSoundPlayer, SoundLayerSpec, SoundPlaybackMode};

const FLOOR_DB: f32 = 48.0;

fn band_amplitude(level: f32) -> f32 {
    if !level.is_finite() || level <= 0.0 {
        return 0.0;
    }
    return 10f32.powf((level - 1.0) * (FLOOR_DB / 20.0));
}

fn amplitude_level(amplitude: f32) -> f32 {
    if !amplitude.is_finite() || amplitude <= 0.0 {
        return 0.0;
    }
    let level = 1.0 + 20.0 * amplitude.log10() / FLOOR_DB;
    return if level.is_finite() && level > 0.0 {
        level
    } else {
        0.0
    };
}

fn merge_group(levels: &[f32]) -> f32 {
    let energy: f32 = levels
        .iter()
        .map(|level| {
            let amplitude = band_amplitude(*level);
            return amplitude * amplitude;
        })
        .sum();
    return amplitude_level(energy.sqrt());
}

impl AudioSpectrumSnapshot {
    pub const SILENT: Self = Self {
        left_64: [0.0; 64],
        right_64: [0.0; 64],
        peak: 0.0,
    };

    pub fn to_we_web_128(&self) -> [f32; 128] {
        let mut out = [0.0f32; 128];
        out[..64].copy_from_slice(&self.left_64);
        out[64..].copy_from_slice(&self.right_64);
        return out;
    }

    pub fn downsample_32(&self) -> ([f32; 32], [f32; 32]) {
        let mut l = [0.0f32; 32];
        let mut r = [0.0f32; 32];
        for i in 0..32 {
            l[i] = merge_group(&self.left_64[i * 2..i * 2 + 2]);
            r[i] = merge_group(&self.right_64[i * 2..i * 2 + 2]);
        }
        return (l, r);
    }

    pub fn downsample_16(&self) -> ([f32; 16], [f32; 16]) {
        let mut l = [0.0f32; 16];
        let mut r = [0.0f32; 16];
        for i in 0..16 {
            l[i] = merge_group(&self.left_64[i * 4..i * 4 + 4]);
            r[i] = merge_group(&self.right_64[i * 4..i * 4 + 4]);
        }
        return (l, r);
    }

    pub fn is_silent(&self) -> bool {
        return self.peak < 1e-4;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsampling_sums_energy_before_mapping_to_db() {
        let mut snapshot = AudioSpectrumSnapshot::SILENT;
        snapshot.left_64[0] = 0.6;
        snapshot.left_64[1] = 0.6;
        let (l32, _) = snapshot.downsample_32();
        let amplitude = band_amplitude(0.6) * std::f32::consts::SQRT_2;
        let expected = amplitude_level(amplitude);
        assert!((l32[0] - expected).abs() < 1e-5, "{} vs {expected}", l32[0]);
        assert!(
            l32[0] > 0.6 + 0.06,
            "two equal bands add 3 dB, got {}",
            l32[0]
        );
        let (_, r32) = snapshot.downsample_32();
        assert_eq!(r32, [0.0; 32]);

        let mut four = AudioSpectrumSnapshot::SILENT;
        four.right_64[60..64].fill(0.5);
        let (_, r16) = four.downsample_16();
        let expected = amplitude_level(band_amplitude(0.5) * 2.0);
        assert!((r16[15] - expected).abs() < 1e-5);
        let (l16, _) = four.downsample_16();
        assert_eq!(l16, [0.0; 16]);

        let silent = AudioSpectrumSnapshot::SILENT;
        assert_eq!(silent.downsample_32(), ([0.0; 32], [0.0; 32]));
        assert_eq!(silent.downsample_16(), ([0.0; 16], [0.0; 16]));
        assert!(silent.is_silent());
    }

    #[test]
    fn web_layout_is_left_then_right() {
        let mut snapshot = AudioSpectrumSnapshot::SILENT;
        snapshot.left_64[3] = 0.5;
        snapshot.right_64[7] = 0.75;
        let web = snapshot.to_we_web_128();
        assert_eq!(web[3], 0.5);
        assert_eq!(web[64 + 7], 0.75);
        assert_eq!(web[7], 0.0);
        assert_eq!(web[64 + 3], 0.0);
    }
}
