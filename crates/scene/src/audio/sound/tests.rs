#![allow(clippy::float_cmp)]

use super::decode::TrackDecoder;
use super::ring::OutputRing;
use super::stream::StreamEngine;
use super::*;
use std::f32::consts::TAU;
use std::thread;
use std::time::{Duration, Instant};

fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let block_align = channels * 2;
    let byte_rate = rate * u32::from(block_align);
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    return out;
}

fn dc_wav(frames: usize, value: f32) -> Vec<u8> {
    let raw = (value.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    return wav(48_000, 1, &vec![raw; frames]);
}

fn silent_wav_header(rate: u32, bytes: usize) -> Vec<u8> {
    let channels = 1u16;
    let block_align = channels * 2;
    let byte_rate = rate * u32::from(block_align);
    let mut out = Vec::with_capacity(44 + bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36_u32).saturating_add(bytes as u32)).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(bytes as u32).to_le_bytes());
    return out;
}

fn spec(
    name: &str,
    tracks: Vec<Vec<u8>>,
    volume: f32,
    mode: SoundPlaybackMode,
    start_silent: bool,
    delay_range: (f32, f32),
) -> SoundLayerSpec {
    return SoundLayerSpec {
        name: name.into(),
        tracks,
        volume,
        mode,
        start_silent,
        delay_range,
    };
}

struct TestRig {
    shared: Arc<Shared>,
    engine: StreamEngine,
}

impl TestRig {
    fn new(specs: Vec<SoundLayerSpec>, master_volume: f32, muted: bool, seed: u64) -> Self {
        let (shared, inits) = prepare(specs, master_volume);
        shared.muted.store(muted, Ordering::Release);
        let engine = StreamEngine::new(Arc::clone(&shared), inits, seed);
        return Self { shared, engine };
    }

    fn index(&self, name: &str) -> Option<usize> {
        return self
            .shared
            .layers
            .iter()
            .position(|layer| layer.name == name);
    }

    fn play(&mut self, name: &str) {
        if let Some(index) = self.index(name) {
            self.shared.layers[index]
                .paused
                .store(false, Ordering::Release);
            self.engine.apply_command(Command::Play(index));
        }
    }

    fn stop_layer(&mut self, name: &str) {
        if let Some(index) = self.index(name) {
            self.shared.layers[index]
                .paused
                .store(false, Ordering::Release);
            self.engine.apply_command(Command::Stop(index));
        }
    }

    fn pause_layer(&mut self, name: &str) {
        if let Some(index) = self.index(name) {
            self.shared.layers[index]
                .paused
                .store(true, Ordering::Release);
        }
    }

    fn set_layer_volume(&mut self, name: &str, volume: f32) {
        if let Some(index) = self.index(name)
            && volume.is_finite()
        {
            store_f32(&self.shared.layers[index].volume, volume.clamp(0.0, 1.0));
        }
    }

    fn is_playing(&self, name: &str) -> bool {
        let Some(index) = self.index(name) else {
            return false;
        };
        let layer = &self.shared.layers[index];
        return layer.active.load(Ordering::Acquire)
            && !layer.paused.load(Ordering::Acquire)
            && !self.shared.paused.load(Ordering::Acquire);
    }

    fn render(&mut self, frames: usize) -> Vec<f32> {
        if !self.engine.output_enabled() {
            return vec![0.0; frames * 2];
        }
        let mut out = vec![0.0f32; frames * 2];
        self.engine.render(&mut out);
        let gain = load_f32(&self.shared.master_volume);
        for sample in &mut out {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
        return out;
    }

    fn first(&mut self) -> f32 {
        return self.render(1)[0];
    }
}

fn approx(a: f32, b: f32, tolerance: f32) -> bool {
    return (a - b).abs() <= tolerance;
}

#[test]
fn loop_repeats_a_single_track_without_a_gap() {
    let track = dc_wav(4800, 0.5);
    let mut rig = TestRig::new(
        vec![spec(
            "music",
            vec![track],
            1.0,
            SoundPlaybackMode::Loop,
            false,
            (0.0, 0.0),
        )],
        1.0,
        false,
        7,
    );
    let out = rig.render(4800 * 3 + 17);
    assert!(out.iter().all(|s| approx(*s, 0.5, 0.001)));
    assert!(rig.is_playing("music"));
}

#[test]
fn single_plays_once_then_stops_and_can_be_retriggered() {
    let track = dc_wav(4800, 0.25);
    let mut rig = TestRig::new(
        vec![spec(
            "shot",
            vec![track],
            1.0,
            SoundPlaybackMode::Single,
            false,
            (0.0, 0.0),
        )],
        1.0,
        false,
        7,
    );
    let out = rig.render(4800 + 100);
    assert!(out[..4800 * 2].iter().all(|s| approx(*s, 0.25, 0.001)));
    assert!(out[4800 * 2..].iter().all(|s| *s == 0.0));
    assert!(!rig.is_playing("shot"));
    rig.play("shot");
    assert!(approx(rig.first(), 0.25, 0.001));
    assert!(rig.is_playing("shot"));
}

#[test]
fn start_silent_layers_wait_for_play() {
    let track = dc_wav(4800, 0.4);
    let mut rig = TestRig::new(
        vec![
            spec(
                "quiet",
                vec![track.clone()],
                1.0,
                SoundPlaybackMode::Loop,
                true,
                (0.0, 0.0),
            ),
            spec(
                "noisy",
                vec![track],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
        ],
        1.0,
        false,
        7,
    );
    assert!(approx(rig.first(), 0.4, 0.001));
    assert!(!rig.is_playing("quiet"));
    rig.play("quiet");
    assert!(approx(rig.first(), 0.8, 0.001));
    rig.stop_layer("noisy");
    assert!(approx(rig.first(), 0.4, 0.001));
    rig.stop_layer("quiet");
    assert_eq!(rig.first(), 0.0);
}

#[test]
fn random_waits_inside_the_delay_range_between_tracks() {
    let track = dc_wav(4800, 0.5);
    let specs = vec![spec(
        "ambient",
        vec![track; 3],
        1.0,
        SoundPlaybackMode::Random,
        false,
        (1.0, 1.0),
    )];
    let mut rig = TestRig::new(specs, 1.0, false, 11);
    let out = rig.render(4800 + 48_000 + 4800);
    let first_half = &out[..4800 * 2];
    assert!(first_half.iter().all(|s| approx(*s, 0.5, 0.001)));
    let gap = &out[4800 * 2..(4800 + 48_000) * 2];
    assert!(
        gap.iter().all(|s| *s == 0.0),
        "one second of silence expected"
    );
    let after = &out[(4800 + 48_000) * 2..];
    assert!(after.iter().all(|s| approx(*s, 0.5, 0.001)));
    assert!(rig.is_playing("ambient"));

    let mut variable = TestRig::new(
        vec![spec(
            "ambient",
            vec![dc_wav(480, 0.5); 2],
            1.0,
            SoundPlaybackMode::Random,
            false,
            (0.1, 0.3),
        )],
        1.0,
        false,
        99,
    );
    let mut frame = [0.0f32; 2];
    let mut playing = 0usize;
    let mut gap = 0usize;
    let mut measured = 0usize;
    for _ in 0..2_000_000 {
        frame[0] = variable.first();
        if frame[0] > 0.4 {
            if gap > 0 {
                assert!(
                    (4800..=14_400).contains(&gap),
                    "gap {gap} frames outside delay range"
                );
                measured += 1;
                gap = 0;
            }
            playing += 1;
        } else {
            if playing > 0 {
                assert_eq!(playing, 480, "track length changed");
                playing = 0;
            }
            gap += 1;
        }
        if measured >= 8 {
            break;
        }
    }
    assert!(measured >= 8, "random layer stopped after {measured} gaps");
}

#[test]
fn random_picks_between_tracks_over_time() {
    let specs = vec![spec(
        "ambient",
        vec![dc_wav(120, 0.1), dc_wav(120, 0.2), dc_wav(120, 0.3)],
        1.0,
        SoundPlaybackMode::Random,
        false,
        (0.0, 0.0),
    )];
    let mut rig = TestRig::new(specs, 1.0, false, 3);
    let mut seen = [false; 3];
    for _ in 0..60 {
        let value = rig.first();
        match value {
            v if approx(v, 0.1, 0.001) => seen[0] = true,
            v if approx(v, 0.2, 0.001) => seen[1] = true,
            v if approx(v, 0.3, 0.001) => seen[2] = true,
            _ => panic!("unexpected value {value}"),
        }
        rig.render(119);
    }
    assert!(
        seen.iter().filter(|s| **s).count() >= 2,
        "random never varied: {seen:?}"
    );
}

#[test]
fn volumes_mute_and_master_gain_scale_or_hold_the_mix() {
    let track = dc_wav(4800, 0.5);
    let mut rig = TestRig::new(
        vec![spec(
            "music",
            vec![track],
            1.0,
            SoundPlaybackMode::Loop,
            false,
            (0.0, 0.0),
        )],
        0.5,
        false,
        7,
    );
    assert!(approx(rig.first(), 0.25, 0.001));
    rig.set_layer_volume("music", 0.5);
    assert!(approx(rig.first(), 0.125, 0.001));
    store_f32(&rig.shared.master_volume, 1.0);
    assert!(approx(rig.first(), 0.25, 0.001));
    rig.shared.muted.store(true, Ordering::Release);
    let muted = rig.render(4800);
    assert!(muted.iter().all(|s| *s == 0.0));
    assert!(!rig.engine.output_enabled());
    rig.shared.muted.store(false, Ordering::Release);
    assert!(approx(rig.first(), 0.25, 0.001));
}

#[test]
fn muted_and_zero_volume_hold_position_and_resume_where_they_stopped() {
    let mut samples = Vec::new();
    for i in 0..9600i16 {
        samples.push((i % 1000) * 30);
    }
    let track = wav(48_000, 1, &samples);
    let specs = || {
        vec![spec(
            "music",
            vec![track.clone()],
            1.0,
            SoundPlaybackMode::Loop,
            false,
            (0.0, 0.0),
        )]
    };
    let mut reference = TestRig::new(specs(), 1.0, false, 7);
    let straight = reference.render(400);

    let mut rig = TestRig::new(specs(), 1.0, false, 7);
    let before = rig.render(100);
    assert_eq!(before, straight[..200]);
    rig.shared.muted.store(true, Ordering::Release);
    let muted = rig.render(500);
    assert!(muted.iter().all(|s| *s == 0.0));
    assert!(!rig.engine.output_enabled());
    rig.shared.muted.store(false, Ordering::Release);
    let resumed = rig.render(100);
    assert_eq!(resumed, straight[200..400]);

    store_f32(&rig.shared.master_volume, 0.0);
    assert!(rig.render(500).iter().all(|s| *s == 0.0));
    store_f32(&rig.shared.master_volume, 1.0);
    let resumed = rig.render(100);
    assert_eq!(resumed, straight[400..600]);
}

#[test]
fn pause_freezes_position_and_resume_continues_without_restarting() {
    let mut samples = Vec::new();
    for i in 0..9600i16 {
        samples.push((i % 1000) * 30);
    }
    let track = wav(48_000, 1, &samples);
    let specs = || {
        vec![spec(
            "music",
            vec![track.clone()],
            1.0,
            SoundPlaybackMode::Loop,
            false,
            (0.0, 0.0),
        )]
    };
    let mut reference = TestRig::new(specs(), 1.0, false, 7);
    let straight = reference.render(400);

    let mut rig = TestRig::new(specs(), 1.0, false, 7);
    let before = rig.render(100);
    assert_eq!(before, straight[..200]);
    rig.shared.paused.store(true, Ordering::Release);
    let paused = rig.render(500);
    assert!(paused.iter().all(|s| *s == 0.0));
    assert!(!rig.is_playing("music"));
    rig.shared.paused.store(false, Ordering::Release);
    let resumed = rig.render(100);
    assert_eq!(resumed, straight[200..400]);
    assert!(resumed.iter().any(|s| *s != 0.0));
}

#[test]
fn layer_pause_stops_only_that_layer_and_play_resumes_it() {
    let mut rig = TestRig::new(
        vec![
            spec(
                "a",
                vec![dc_wav(4800, 0.25)],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
            spec(
                "b",
                vec![dc_wav(4800, 0.25)],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
        ],
        1.0,
        false,
        7,
    );
    rig.pause_layer("a");
    assert!(approx(rig.first(), 0.25, 0.001));
    assert!(!rig.is_playing("a"));
    rig.play("a");
    assert!(approx(rig.first(), 0.5, 0.001));
}

#[test]
fn broken_or_hostile_tracks_are_skipped_without_panicking() {
    let good = dc_wav(480, 0.5);
    let truncated = good[..good.len() / 2].to_vec();
    let garbage = vec![0x7fu8; 4096];
    let header_only = good[..44].to_vec();
    let huge_declared = {
        let mut bytes = wav(48_000, 1, &[1000i16; 16]);
        let data_index = bytes.len() - 32;
        bytes[data_index - 4..data_index].copy_from_slice(&u32::MAX.to_le_bytes());
        bytes
    };
    let mut rig = TestRig::new(
        vec![
            spec(
                "mixed",
                vec![garbage, truncated, header_only, huge_declared, good.clone()],
                1.0,
                SoundPlaybackMode::Single,
                false,
                (0.0, 0.0),
            ),
            spec(
                "empty",
                vec![Vec::new()],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
            spec(
                "nothing",
                vec![],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
        ],
        1.0,
        false,
        7,
    );
    assert_eq!(rig.engine.layers.len(), 1);
    assert!(approx(rig.first(), 0.5, 0.001));
    assert!(TrackDecoder::open(&Arc::new(Vec::new())).is_err());
    assert!(TrackDecoder::open(&Arc::new(vec![0x7fu8; 4096])).is_err());
}

#[test]
fn empty_specs_make_an_inert_engine() {
    let mut rig = TestRig::new(Vec::new(), 1.0, false, 1);
    let out = rig.render(64);
    assert!(out.iter().all(|s| *s == 0.0));
    assert!(!rig.is_playing("missing"));
    rig.play("missing");
    rig.stop_layer("missing");
    rig.pause_layer("missing");
    rig.set_layer_volume("missing", 0.5);
}

#[test]
fn mixing_two_layers_clips_to_full_scale() {
    let mut rig = TestRig::new(
        vec![
            spec(
                "a",
                vec![dc_wav(4800, 0.8)],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
            spec(
                "b",
                vec![dc_wav(4800, 0.8)],
                1.0,
                SoundPlaybackMode::Loop,
                false,
                (0.0, 0.0),
            ),
        ],
        1.0,
        false,
        7,
    );
    let out = rig.render(16);
    assert!(out.iter().all(|s| approx(*s, 1.0, 0.001)));
}

#[test]
fn bad_delay_range_is_clamped_not_panicking() {
    let mut rig = TestRig::new(
        vec![spec(
            "ambient",
            vec![dc_wav(480, 0.5)],
            1.0,
            SoundPlaybackMode::Random,
            false,
            (5.0, 1.0),
        )],
        1.0,
        false,
        5,
    );
    let out = rig.render(480 + 4800);
    assert!(out[480 * 2..].iter().all(|s| *s == 0.0));

    let mut rig = TestRig::new(
        vec![spec(
            "ambient",
            vec![dc_wav(480, 0.5)],
            1.0,
            SoundPlaybackMode::Random,
            false,
            (f32::NAN, f32::INFINITY),
        )],
        1.0,
        false,
        5,
    );
    let out = rig.render(480 * 2);
    assert!(out.iter().all(|s| approx(*s, 0.5, 0.001)));
}

#[test]
fn layer_cap_skips_excess_layers() {
    let specs: Vec<SoundLayerSpec> = (0..MAX_LAYERS + 3)
        .map(|index| {
            spec(
                &format!("layer-{index}"),
                vec![dc_wav(64, 0.25)],
                1.0,
                SoundPlaybackMode::Loop,
                true,
                (0.0, 0.0),
            )
        })
        .collect();
    let (shared, inits) = prepare(specs, 1.0);
    assert_eq!(shared.layers.len(), MAX_LAYERS);
    assert_eq!(inits.len(), MAX_LAYERS);
}

fn long_dc_wav(frames: usize) -> Vec<u8> {
    let data_bytes = frames * 2;
    let mut bytes = silent_wav_header(48_000, data_bytes);
    let sample = 16384i16.to_le_bytes();
    bytes.reserve(data_bytes);
    for _ in 0..frames {
        bytes.extend_from_slice(&sample);
    }
    return bytes;
}

fn rss_kib() -> u64 {
    let pid = std::process::id().to_string();
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .expect("ps");
    return String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
}

#[test]
fn ten_minute_track_plays_to_its_end_and_loops_gaplessly_with_flat_memory() {
    if std::env::var_os("LIVEWALL_SOUND_MEM_CHILD").is_none() {
        let exe = std::env::current_exe().expect("test binary");
        let output = std::process::Command::new(exe)
                .args([
                    "--exact",
                    "audio::sound::tests::ten_minute_track_plays_to_its_end_and_loops_gaplessly_with_flat_memory",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("LIVEWALL_SOUND_MEM_CHILD", "1")
                .output()
                .expect("run memory child");
        assert!(
            output.status.success(),
            "child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        println!("{}", String::from_utf8_lossy(&output.stdout));
        return;
    }
    let minutes = 10usize;
    let track_frames = MIX_RATE * 60 * minutes;
    let track = long_dc_wav(track_frames);
    let mut rig = TestRig::new(
        vec![spec(
            "music",
            vec![track],
            1.0,
            SoundPlaybackMode::Loop,
            false,
            (0.0, 0.0),
        )],
        1.0,
        false,
        7,
    );
    let baseline = rss_kib();
    let mut warm = baseline;
    let mut peak = baseline;
    let chunk = 4096usize;
    let target = track_frames + chunk * 4;
    let fixed = rig.engine.fixed_buffer_bytes();
    let mut rendered = 0usize;
    let mut warmed = false;
    let started = Instant::now();
    while rendered < target {
        let frames = chunk.min(target - rendered);
        let out = rig.render(frames);
        for sample in &out {
            assert!(
                approx(*sample, 0.5, 0.001),
                "gap or wrong sample at {rendered}"
            );
        }
        rendered += frames;
        if rendered % (MIX_RATE * 10) < chunk {
            let rss = rss_kib();
            if warmed {
                peak = peak.max(rss);
            } else {
                warm = rss;
                warmed = true;
            }
        }
    }
    assert!(rig.is_playing("music"));
    assert!(rig.engine.layers[0].buffer.free() <= LAYER_BUFFER_FRAMES);
    let warm_growth_kib = peak.saturating_sub(warm);
    let total_growth_kib = peak.max(warm).saturating_sub(baseline);
    println!(
        "10-minute offline render: frames={rendered} fixed_buffer_bytes={fixed} baseline_rss_kib={baseline} warm_rss_kib={warm} peak_rss_kib={peak} total_growth_kib={total_growth_kib} steady_growth_kib={warm_growth_kib} wall_ms={}",
        started.elapsed().as_millis()
    );
    assert!(
        warm_growth_kib < 2 * 1024,
        "memory did not stay flat: grew by {warm_growth_kib} KiB after warmup (warm {warm}, peak {peak})"
    );
}

struct FakeOutputState {
    ring: Arc<OutputRing>,
    events: Mutex<Vec<&'static str>>,
    running: AtomicBool,
}

impl FakeOutputState {
    fn new(ring: Arc<OutputRing>) -> Self {
        return Self {
            ring,
            events: Mutex::new(Vec::new()),
            running: AtomicBool::new(false),
        };
    }

    fn events(&self) -> Vec<&'static str> {
        return lock(&self.events).clone();
    }

    fn drain(&self, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; frames * 2];
        let count = self.ring.pull_into(&mut out, frames, 1.0);
        out.truncate(count * 2);
        return out;
    }
}

struct FakeOutput {
    state: Arc<FakeOutputState>,
}

impl OutputBackend for FakeOutput {
    fn start(&mut self) -> Result<(), String> {
        lock(&self.state.events).push("start");
        self.state.running.store(true, Ordering::Release);
        return Ok(());
    }

    fn stop(&mut self) {
        if self.state.running.swap(false, Ordering::AcqRel) {
            lock(&self.state.events).push("stop");
        }
    }

    fn is_running(&self) -> bool {
        return self.state.running.load(Ordering::Acquire);
    }
}

impl Drop for FakeOutput {
    fn drop(&mut self) {
        self.stop();
    }
}

type FakeSlot = Arc<Mutex<Option<Arc<FakeOutputState>>>>;

fn fake_player(specs: Vec<SoundLayerSpec>) -> (SceneSoundPlayer, Arc<FakeOutputState>, FakeSlot) {
    let slot: FakeSlot = Arc::new(Mutex::new(None));
    let slot_factory = Arc::clone(&slot);
    let player = SceneSoundPlayer::with_output(specs, 1.0, move |ring| {
        let state = Arc::new(FakeOutputState::new(ring));
        *lock(&slot_factory) = Some(Arc::clone(&state));
        return Box::new(FakeOutput { state });
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let found = lock(&slot).clone();
        if let Some(state) = found {
            return (player, state, slot);
        }
        assert!(Instant::now() < deadline, "fake output was not created");
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "condition timed out");
        thread::sleep(Duration::from_millis(2));
    }
    return;
}

#[test]
fn output_starts_and_stops_with_silence_mute_volume_pause_and_trigger() {
    let shot = dc_wav(512, 0.5);
    let (mut player, state, _slot) = fake_player(vec![
        spec(
            "music",
            vec![dc_wav(48_000, 0.25)],
            1.0,
            SoundPlaybackMode::Loop,
            true,
            (0.0, 0.0),
        ),
        spec(
            "shot",
            vec![shot],
            1.0,
            SoundPlaybackMode::Single,
            true,
            (0.0, 0.0),
        ),
    ]);
    thread::sleep(Duration::from_millis(30));
    assert!(
        state.events().is_empty(),
        "nothing audible, no output start"
    );

    player.play("shot");
    wait_for(|| state.events() == vec!["start"]);
    let mut played = Vec::new();
    for _ in 0..4 {
        played.extend(state.drain(512));
        thread::sleep(Duration::from_millis(5));
    }
    assert!(played.iter().any(|sample| approx(*sample, 0.5, 0.001)));
    wait_for(|| state.events() == vec!["start", "stop"]);
    assert!(!player.is_playing("shot"));

    let last = |event: &'static str| wait_for(|| state.events().last() == Some(&event));
    player.play("music");
    last("start");
    player.set_muted(true);
    last("stop");
    player.set_muted(false);
    last("start");
    player.set_master_volume(0.0);
    last("stop");
    player.set_master_volume(0.5);
    last("start");
    player.set_layer_volume("music", 0.0);
    last("stop");
    player.set_layer_volume("music", 1.0);
    last("start");
    player.set_paused(true);
    last("stop");
    player.set_paused(false);
    last("start");
    player.pause_layer("music");
    last("stop");
    player.play("music");
    last("start");
    player.stop_layer("music");
    last("stop");
}

#[test]
fn output_stops_during_random_delay_and_restarts_when_next_track_begins() {
    let (mut player, state, _slot) = fake_player(vec![spec(
        "ambient",
        vec![dc_wav(256, 0.5); 2],
        1.0,
        SoundPlaybackMode::Random,
        true,
        (0.1, 0.1),
    )]);
    player.play("ambient");
    wait_for(|| state.events() == vec!["start"]);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        state.drain(512);
        if state.events().len() >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "output did not stop during the delay"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(state.events(), vec!["start", "stop"]);
    wait_for(|| state.events() == vec!["start", "stop", "start"]);
}

#[test]
fn real_player_new_and_drop_are_prompt() {
    let track = long_dc_wav(MIX_RATE * 60);
    let started = Instant::now();
    let player = SceneSoundPlayer::new(
        vec![spec(
            "quiet",
            vec![track],
            1.0,
            SoundPlaybackMode::Loop,
            true,
            (0.0, 0.0),
        )],
        1.0,
    );
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "new took {:?}",
        started.elapsed()
    );
    let dropped = Instant::now();
    drop(player);
    assert!(
        dropped.elapsed() < Duration::from_secs(1),
        "drop took {:?}",
        dropped.elapsed()
    );
}

#[test]
fn drop_stops_output_and_joins_the_worker_promptly() {
    let (player, state, _slot) = fake_player(vec![spec(
        "music",
        vec![dc_wav(48_000 * 60, 0.25)],
        1.0,
        SoundPlaybackMode::Loop,
        false,
        (0.0, 0.0),
    )]);
    wait_for(|| state.events() == vec!["start"]);
    let started = Instant::now();
    drop(player);
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "drop took {elapsed:?}");
    assert_eq!(state.events(), vec!["start", "stop"]);
}

#[test]
fn setters_return_without_waiting_for_background_decoding() {
    let track = long_dc_wav(48_000 * 60);
    let started = Instant::now();
    let (mut player, state, _slot) = fake_player(vec![spec(
        "music",
        vec![track],
        1.0,
        SoundPlaybackMode::Loop,
        true,
        (0.0, 0.0),
    )]);
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "new took {:?}",
        started.elapsed()
    );
    let play_started = Instant::now();
    player.play("music");
    assert!(play_started.elapsed() < Duration::from_millis(100));
    for index in 0..100 {
        let call = Instant::now();
        player.set_master_volume(0.5 + (index % 2) as f32 * 0.1);
        player.set_muted(index % 2 == 0);
        player.set_paused(index % 3 == 0);
        player.set_layer_volume("music", 0.8);
        player.pause_layer("music");
        player.play("music");
        assert!(
            call.elapsed() < Duration::from_millis(100),
            "setter took {:?}",
            call.elapsed()
        );
    }
    player.set_paused(false);
    player.set_muted(false);
    wait_for(|| state.events().contains(&"start"));
    let drop_started = Instant::now();
    drop(player);
    assert!(drop_started.elapsed() < Duration::from_secs(1));
}

#[test]
#[ignore = "set LIVEWALL_SOUND_FIXTURES to a folder with .mp3 .ogg .wav .flac files to check decoders"]
fn decodes_external_fixtures() {
    let Ok(folder) = std::env::var("LIVEWALL_SOUND_FIXTURES") else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut checked = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(extension, "mp3" | "ogg" | "wav" | "flac") {
            continue;
        }
        let bytes = Arc::new(std::fs::read(&path).expect("read fixture"));
        let mut decoder =
            TrackDecoder::open(&bytes).unwrap_or_else(|error| panic!("{path:?} failed: {error}"));
        let mut buffer = vec![0.0f32; 4096 * 2];
        let mut peak = 0.0f32;
        let mut frames = 0usize;
        loop {
            let count = decoder
                .read(&mut buffer)
                .unwrap_or_else(|error| panic!("{path:?} read failed: {error}"));
            if count == 0 {
                break;
            }
            frames += count;
            for sample in &buffer[..count * 2] {
                peak = peak.max(sample.abs());
            }
        }
        assert!(frames > 0, "{path:?} decoded no frames");
        assert!(peak > 0.01, "{path:?} decoded as silence");
        checked += 1;
    }
    assert!(checked > 0, "no fixtures found");
}

#[test]
fn sine_track_loops_through_boundary_without_sample_shift() {
    let frames = 4850usize;
    let samples: Vec<i16> = (0..frames)
        .map(|index| {
            return ((TAU * 440.0 * index as f32 / 48_000.0).sin() * 12000.0) as i16;
        })
        .collect();
    let track = wav(48_000, 1, &samples);
    let mut rig = TestRig::new(
        vec![spec(
            "tone",
            vec![track],
            1.0,
            SoundPlaybackMode::Loop,
            false,
            (0.0, 0.0),
        )],
        1.0,
        false,
        7,
    );
    let out = rig.render(frames * 2);
    let reference = &out[frames * 2..frames * 4];
    assert_eq!(&out[..frames * 2], reference);
    assert!(out.iter().any(|sample| sample.abs() > 0.1));
}
