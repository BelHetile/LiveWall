use std::f32::consts::TAU;

pub const FFT_SIZE: usize = 2048;
pub const BANDS_PER_CHANNEL: usize = 64;

const WINDOW_FRAMES: usize = 1600;
const LINEAR_BANDS: usize = 16;
const TOP_BIN: f64 = 640.0;
const REFERENCE_RATE: f64 = 48_000.0;
const FLOOR_DB: f32 = 48.0;

#[derive(Debug, Clone, Copy)]
pub struct AudioSpectrumSnapshot {
    pub left_64: [f32; BANDS_PER_CHANNEL],
    pub right_64: [f32; BANDS_PER_CHANNEL],
    pub peak: f32,
}

impl Default for AudioSpectrumSnapshot {
    fn default() -> Self {
        return Self::SILENT;
    }
}

pub struct SpectrumAnalyzer {
    sample_rate: u32,
    ring_l: [f32; WINDOW_FRAMES],
    ring_r: [f32; WINDOW_FRAMES],
    write_pos: usize,
    window: [f32; WINDOW_FRAMES],
    window_sum: f32,
    edges: [usize; BANDS_PER_CHANNEL + 1],
    scratch_re: [f32; FFT_SIZE],
    scratch_im: [f32; FFT_SIZE],
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000);
        let mut window = [0.0f32; WINDOW_FRAMES];
        let mut window_sum = 0.0f32;
        for (i, slot) in window.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (TAU * i as f32 / WINDOW_FRAMES as f32).cos());
            window_sum += *slot;
        }

        let ratio = (TOP_BIN / (LINEAR_BANDS as f64 + 1.0))
            .powf(1.0 / (BANDS_PER_CHANNEL - LINEAR_BANDS) as f64);
        let scale = REFERENCE_RATE / f64::from(sr);
        let max_bin = FFT_SIZE / 2 - 1;
        let mut edges = [1usize; BANDS_PER_CHANNEL + 1];
        for band in 0..BANDS_PER_CHANNEL {
            let reference = if band < LINEAR_BANDS {
                (band + 2) as f64
            } else {
                TOP_BIN * ratio.powi(band as i32 - (BANDS_PER_CHANNEL - 1) as i32)
            };
            let scaled = (reference * scale).round() as usize;
            let lower = edges[band];
            edges[band + 1] = scaled.max(lower + 1).min(max_bin);
            if edges[band + 1] <= lower {
                edges[band + 1] = lower;
            }
        }

        return Self {
            sample_rate: sr,
            ring_l: [0.0; WINDOW_FRAMES],
            ring_r: [0.0; WINDOW_FRAMES],
            write_pos: 0,
            window,
            window_sum,
            edges,
            scratch_re: [0.0; FFT_SIZE],
            scratch_im: [0.0; FFT_SIZE],
        };
    }

    pub const fn sample_rate(&self) -> u32 {
        return self.sample_rate;
    }

    pub fn push_stereo(&mut self, interleaved_lr: &[f32]) {
        for pair in interleaved_lr.as_chunks::<2>().0 {
            self.ring_l[self.write_pos] = pair[0];
            self.ring_r[self.write_pos] = pair[1];
            self.write_pos = if self.write_pos + 1 == WINDOW_FRAMES {
                0
            } else {
                self.write_pos + 1
            };
        }
    }

    pub fn clear(&mut self) {
        self.ring_l = [0.0; WINDOW_FRAMES];
        self.ring_r = [0.0; WINDOW_FRAMES];
        self.write_pos = 0;
    }

    pub fn compute_snapshot(&mut self) -> AudioSpectrumSnapshot {
        let left = self.analyze_channel(true);
        let right = self.analyze_channel(false);
        let mut peak = 0.0f32;
        for band in 0..BANDS_PER_CHANNEL {
            peak = peak.max(left[band]).max(right[band]);
        }
        return AudioSpectrumSnapshot {
            left_64: left,
            right_64: right,
            peak,
        };
    }

    fn analyze_channel(&mut self, left: bool) -> [f32; BANDS_PER_CHANNEL] {
        {
            let ring = if left { &self.ring_l } else { &self.ring_r };
            let start = self.write_pos;
            for i in 0..WINDOW_FRAMES {
                let index = start + i;
                let index = if index >= WINDOW_FRAMES {
                    index - WINDOW_FRAMES
                } else {
                    index
                };
                let sample = ring[index];
                self.scratch_re[i] = if sample.is_finite() {
                    sample * self.window[i]
                } else {
                    0.0
                };
            }
        }
        self.scratch_re[WINDOW_FRAMES..].fill(0.0);
        self.scratch_im.fill(0.0);
        fft_radix2_in_place(&mut self.scratch_re, &mut self.scratch_im);

        let scale = 2.0 / self.window_sum;
        let mut bands = [0.0f32; BANDS_PER_CHANNEL];
        for (band, slot) in bands.iter_mut().enumerate() {
            let lower = self.edges[band];
            let upper = self.edges[band + 1];
            let mut energy = 0.0f32;
            for bin in lower..upper {
                let re = self.scratch_re[bin];
                let im = self.scratch_im[bin];
                energy += re * re + im * im;
            }
            let amplitude = energy.sqrt() * scale;
            if amplitude > 0.0 {
                *slot = band_level(amplitude);
            }
        }
        return bands;
    }
}

fn band_level(amplitude: f32) -> f32 {
    let level = 1.0 + 20.0 * amplitude.log10() / FLOOR_DB;
    return if level.is_finite() && level > 0.0 {
        level
    } else {
        0.0
    };
}

fn fft_radix2_in_place(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    let mut j = 0usize;
    for i in 1..FFT_SIZE {
        let mut bit = FFT_SIZE >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= FFT_SIZE {
        let half = len >> 1;
        let angle = -TAU / len as f32;
        let wlen_re = angle.cos();
        let wlen_im = angle.sin();
        for start in (0..FFT_SIZE).step_by(len) {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_idx = start + k;
                let v_idx = u_idx + half;
                let u_re = re[u_idx];
                let u_im = im[u_idx];
                let v_re = re[v_idx] * w_re - im[v_idx] * w_im;
                let v_im = re[v_idx] * w_im + im[v_idx] * w_re;
                re[u_idx] = u_re + v_re;
                im[u_idx] = u_im + v_im;
                re[v_idx] = u_re - v_re;
                im[v_idx] = u_im - v_im;

                let next_re = w_re * wlen_re - w_im * wlen_im;
                let next_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
                w_im = next_im;
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine_stereo(left_hz: f32, left_amp: f32, right_hz: f32, right_amp: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(WINDOW_FRAMES * 2);
        for n in 0..WINDOW_FRAMES {
            let t = n as f32 / SR as f32;
            out.push((TAU * left_hz * t).sin() * left_amp);
            out.push((TAU * right_hz * t).sin() * right_amp);
        }
        return out;
    }

    fn analyze(analyzer: &mut SpectrumAnalyzer, signal: &[f32]) -> AudioSpectrumSnapshot {
        for chunk in signal.chunks(WINDOW_FRAMES * 2) {
            analyzer.push_stereo(chunk);
        }
        return analyzer.compute_snapshot();
    }

    fn peak_band(bands: &[f32; BANDS_PER_CHANNEL]) -> (usize, f32) {
        return bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map_or((0, 0.0), |(index, value)| (index, *value));
    }

    #[test]
    fn silence_is_exactly_zero() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let snapshot = analyzer.compute_snapshot();
        assert_eq!(snapshot.left_64, [0.0; 64]);
        assert_eq!(snapshot.right_64, [0.0; 64]);
        assert_eq!(snapshot.peak, 0.0);
        analyzer.push_stereo(&vec![0.0; WINDOW_FRAMES * 2]);
        let snapshot = analyzer.compute_snapshot();
        assert_eq!(snapshot.left_64, [0.0; 64]);
        assert_eq!(snapshot.right_64, [0.0; 64]);
        assert!(snapshot.is_silent());
    }

    #[test]
    fn full_scale_sine_is_about_one_and_quieter_sines_follow_the_db_floor() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let loud = analyze(&mut analyzer, &sine_stereo(1000.0, 1.0, 1000.0, 1.0));
        let (band, peak) = peak_band(&loud.left_64);
        assert!(
            peak > 1.0 && peak < 1.1,
            "full scale sine at {band}: {peak}"
        );

        let half = analyze(&mut analyzer, &sine_stereo(1000.0, 0.5, 1000.0, 0.5));
        let (_, half_peak) = peak_band(&half.left_64);
        let expected = 1.0 + 20.0 * (0.5f32 * 10f32.powf((peak - 1.0) * 2.4)).log10() / 48.0;
        assert!(
            (half_peak - expected).abs() < 1e-3,
            "{half_peak} vs {expected}"
        );

        let quiet = analyze(&mut analyzer, &sine_stereo(1000.0, 0.01, 1000.0, 0.01));
        let (_, quiet_peak) = peak_band(&quiet.left_64);
        let expected = 1.0 + 20.0 * (0.01f32 * 10f32.powf((peak - 1.0) * 2.4)).log10() / 48.0;
        assert!(
            (quiet_peak - expected).abs() < 1e-3,
            "{quiet_peak} vs {expected}"
        );
        assert!(
            loud.peak > quiet.peak * 3.0,
            "no automatic gain: loud {} quiet {}",
            loud.peak,
            quiet.peak
        );

        let floor = analyze(&mut analyzer, &sine_stereo(1000.0, 0.002, 1000.0, 0.002));
        assert_eq!(floor.peak, 0.0, "below the -48 dB floor reads as zero");
    }

    #[test]
    fn hot_signals_may_exceed_one() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let mut hot = Vec::with_capacity(WINDOW_FRAMES * 2);
        for n in 0..WINDOW_FRAMES {
            let t = n as f32 / SR as f32;
            let s = (TAU * 1000.0 * t).sin() * 2.0;
            hot.extend([s, s]);
        }
        let snapshot = analyze(&mut analyzer, &hot);
        assert!(
            snapshot.peak > 1.15,
            "amplitude 2 should read above 1: {}",
            snapshot.peak
        );
    }

    #[test]
    fn values_are_not_smoothed_between_frames() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let loud = analyze(&mut analyzer, &sine_stereo(1000.0, 0.3, 1000.0, 0.3));
        let again = analyzer.compute_snapshot();
        assert_eq!(loud.left_64, again.left_64);
        assert_eq!(loud.peak, again.peak);
        analyzer.clear();
        let silent = analyzer.compute_snapshot();
        assert_eq!(silent.peak, 0.0);
    }

    #[test]
    fn separates_stereo_channels_and_maps_frequencies_low_to_high() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let snapshot = analyze(&mut analyzer, &sine_stereo(300.0, 0.8, 4000.0, 0.8));
        let (left_band, left_peak) = peak_band(&snapshot.left_64);
        let (right_band, right_peak) = peak_band(&snapshot.right_64);
        assert!(left_peak > 0.85, "300 Hz left peak {left_peak}");
        assert!(right_peak > 0.85, "4 kHz right peak {right_peak}");
        assert!(
            left_band < 16,
            "300 Hz sits in the linear low bands: {left_band}"
        );
        assert!(
            right_band > 40,
            "4 kHz sits in the upper bands: {right_band}"
        );
        assert_eq!(snapshot.left_64[right_band], 0.0);
        assert_eq!(snapshot.right_64[left_band], 0.0);

        let web128 = snapshot.to_we_web_128();
        assert_eq!(web128[left_band], left_peak);
        assert_eq!(web128[64 + right_band], right_peak);

        let (l16, r16) = snapshot.downsample_16();
        let (l32, r32) = snapshot.downsample_32();
        assert!(l16[left_band / 4] > 0.85);
        assert!(r16[right_band / 4] > 0.85);
        assert!(l32[left_band / 2] > 0.85);
        assert!(r32[right_band / 2] > 0.85);
    }

    #[test]
    fn band_edges_match_the_documented_layout_at_48k() {
        let analyzer = SpectrumAnalyzer::new(48_000);
        assert_eq!(analyzer.edges[0], 1);
        assert_eq!(analyzer.edges[15], 16);
        assert_eq!(analyzer.edges[16], 17);
        assert_eq!(analyzer.edges[63], 593);
        assert_eq!(analyzer.edges[64], 640);
        assert!(analyzer.edges.windows(2).all(|pair| pair[1] >= pair[0]));

        for rate in [8000, 22_050, 44_100, 48_000, 96_000, 192_000] {
            let analyzer = SpectrumAnalyzer::new(rate);
            assert!(analyzer.edges.windows(2).all(|pair| pair[1] >= pair[0]));
            assert!(analyzer.edges[64] < FFT_SIZE / 2);
            assert!(analyzer.edges[64] > analyzer.edges[0]);
        }
    }

    #[test]
    fn other_sample_rates_keep_frequency_placement() {
        let mut analyzer = SpectrumAnalyzer::new(44_100);
        let mut signal = Vec::with_capacity(WINDOW_FRAMES * 2);
        for n in 0..WINDOW_FRAMES {
            let t = n as f32 / 44_100.0;
            let s = (TAU * 4000.0 * t).sin() * 0.8;
            signal.extend([s, s]);
        }
        let snapshot = analyze(&mut analyzer, &signal);
        let (band, peak) = peak_band(&snapshot.left_64);
        assert!(
            band > 40,
            "4 kHz should still be high at 44.1 kHz: band {band}"
        );
        assert!(peak > 0.85, "peak {peak}");

        let mut analyzer = SpectrumAnalyzer::new(96_000);
        let mut signal = Vec::with_capacity(WINDOW_FRAMES * 2);
        for n in 0..WINDOW_FRAMES {
            let t = n as f32 / 96_000.0;
            let s = (TAU * 4000.0 * t).sin() * 0.8;
            signal.extend([s, s]);
        }
        let snapshot = analyze(&mut analyzer, &signal);
        let (band, peak) = peak_band(&snapshot.left_64);
        assert!(
            band > 40,
            "4 kHz should still be high at 96 kHz: band {band}"
        );
        assert!(peak > 0.7, "peak {peak}");
    }

    #[test]
    fn non_finite_samples_do_not_poison_the_spectrum() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let mut signal = sine_stereo(1000.0, 0.5, 1000.0, 0.5);
        signal[0] = f32::NAN;
        signal[1] = f32::INFINITY;
        let snapshot = analyze(&mut analyzer, &signal);
        assert!(snapshot.peak.is_finite() && snapshot.peak > 0.8);
    }
}
