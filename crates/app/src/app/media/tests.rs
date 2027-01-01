#![allow(clippy::float_cmp)]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use scene::MediaPlaybackState;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::engine::page::rules::{MediaProperties, PlaybackState};

use super::palette::{
    BLACK, MID, Palette, Rgb, ThumbArtifact, WHITE, build_thumbnail, content_type,
    palette_from_pixels,
};
use super::payload::{MAX_ARTWORK_CHARS, MAX_DATA_URL, Timeline, parse_timeline};
use super::*;

fn color(r: u8, g: u8, b: u8) -> Rgb {
    return [r, g, b];
}

#[test]
fn empty_artwork_uses_plain_palette() {
    let palette = palette_from_pixels(2, 2, &[0; 16]);
    assert_eq!(palette.primary, BLACK);
    assert_eq!(palette.secondary, WHITE);
    assert_eq!(palette.tertiary, MID);
    assert_eq!(palette.text, WHITE);
    assert_eq!(palette.high_contrast, WHITE);
    let zero = palette_from_pixels(0, 0, &[]);
    assert_eq!(zero.primary, BLACK);
}

#[test]
fn palette_picks_dominant_buckets_and_readable_text() {
    let mut pixels = Vec::new();
    for _ in 0..12 {
        pixels.extend_from_slice(&[10, 20, 200, 255]);
    }
    for _ in 0..4 {
        pixels.extend_from_slice(&[250, 250, 250, 255]);
    }
    for _ in 0..3 {
        pixels.extend_from_slice(&[250, 20, 10, 255]);
    }
    let palette = palette_from_pixels(1, 19, &pixels);
    assert_eq!(palette.primary, color(10, 20, 200));
    assert_eq!(palette.secondary, color(250, 250, 250));
    assert_eq!(palette.tertiary, color(250, 20, 10));
    assert_eq!(palette.high_contrast, WHITE);
    assert_eq!(palette.text, color(250, 250, 250));
}

#[test]
fn palette_derives_missing_colours_and_ignores_transparent_pixels() {
    let mut pixels = Vec::new();
    for _ in 0..10 {
        pixels.extend_from_slice(&[200, 200, 200, 255]);
    }
    for _ in 0..100 {
        pixels.extend_from_slice(&[255, 0, 0, 10]);
    }
    let palette = palette_from_pixels(1, 110, &pixels);
    assert_eq!(palette.primary, color(200, 200, 200));
    assert_ne!(palette.secondary, palette.primary);
    assert_ne!(palette.tertiary, palette.primary);
    assert_eq!(palette.high_contrast, BLACK);
    assert_eq!(palette.text, palette.secondary);
}

#[test]
fn real_png_thumbnail_preserves_channel_order_and_palette() {
    let data = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAYAAACqaXHeAAAAbElEQVR42u3XQQ0AQRDDsPInPSctjItVhYB/3W1XbgAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAMCPAZ5BeQAAAAAAAAAAAAAAVAHaXwgAgDzAxQMAAAAAAADCfbVq3/CRgtoBAAAAAElFTkSuQmCC";
    let artifact = build_thumbnail(data).expect("thumbnail");
    assert!(artifact.png.starts_with(&[0x89, b'P', b'N', b'G']));
    assert!(artifact.data_url.starts_with("data:image/png;base64,"));
    assert!(artifact.data_url.len() <= MAX_DATA_URL);
    assert_eq!(artifact.palette.primary, color(255, 0, 0));
    assert_eq!(artifact.palette.secondary, color(0, 255, 0));
    assert_eq!(artifact.palette.tertiary, color(0, 0, 255));
    assert_eq!(artifact.palette.high_contrast, BLACK);
    assert_eq!(artifact.palette.text, BLACK);
}

#[test]
fn malformed_artwork_is_rejected_without_panicking() {
    assert!(build_thumbnail("").is_none());
    assert!(build_thumbnail("!!!not base64!!!").is_none());
    assert!(build_thumbnail("aGVsbG8=").is_none());
    let huge = "A".repeat(MAX_ARTWORK_CHARS + 1);
    assert!(build_thumbnail(&huge).is_none());
}

#[test]
fn backoff_grows_and_eventually_gives_up() {
    assert!(matches!(backoff_plan(0), Backoff::Restart(d) if d == Duration::from_secs(1)));
    assert!(matches!(backoff_plan(1), Backoff::Restart(d) if d == Duration::from_secs(2)));
    assert!(matches!(backoff_plan(2), Backoff::Restart(d) if d == Duration::from_secs(4)));
    assert!(matches!(backoff_plan(3), Backoff::GiveUp));
    assert!(matches!(backoff_plan(9), Backoff::GiveUp));
}

#[test]
fn content_types_map_music_and_unknowns() {
    assert_eq!(content_type(None), "music");
    assert_eq!(content_type(Some("MRMediaRemoteMediaTypeMusic")), "music");
    assert_eq!(
        content_type(Some("kMRMediaRemoteNowPlayingInfoTypeAudio")),
        "music"
    );
    assert_eq!(content_type(Some("video")), "video");
    assert_eq!(content_type(Some("whatever")), "");
}

#[test]
fn timeline_extrapolates_and_clamps() {
    let now = Instant::now();
    let payload = json!({
        "durationMicros": 100_000_000.0,
        "elapsedTimeMicros": 20_000_000.0,
        "playing": true,
        "playbackRate": 1.0,
    });
    let timeline = parse_timeline(&payload, true, now, 1000.0).expect("timeline");
    let later = now + Duration::from_secs(5);
    assert!((timeline.position(later) - 25.0).abs() < 0.01);
    let much_later = now + Duration::from_secs(200);
    assert!((timeline.position(much_later) - 100.0).abs() < 0.01);

    let paused_payload = json!({
        "durationMicros": 100_000_000.0,
        "elapsedTimeMicros": 40_000_000.0,
        "playing": false,
    });
    let paused = parse_timeline(&paused_payload, false, now, 1000.0).expect("timeline");
    assert!((paused.position(later) - 40.0).abs() < 0.01);

    let missing = json!({ "title": "x" });
    assert!(parse_timeline(&missing, true, now, 1000.0).is_none());

    let future_ts = json!({
        "elapsedTimeMicros": 1_000_000.0,
        "timestampEpochMicros": 1_002_000_000.0,
        "playing": true,
        "playbackRate": 1.0,
    });
    let jumped = parse_timeline(&future_ts, true, now, 1000.0).expect("timeline");
    assert!((jumped.position(now) - 1.0).abs() < 0.01);
}

#[test]
fn timeline_uses_timestamp_micros_rate_and_flooring() {
    let now = Instant::now();
    let payload = json!({
        "elapsedTimeMicros": 10_000_000.0,
        "durationMicros": 250_900_000.0,
        "timestampEpochMicros": 995_000_000.0,
        "playbackRate": 2.0,
        "playing": true,
    });
    let timeline = parse_timeline(&payload, true, now, 1000.0).expect("timeline");
    assert!((timeline.position(now) - 20.0).abs() < 0.01);
    let mut feed = MediaFeed::new();
    feed.timeline = Some(Timeline {
        anchor_position: 61.9,
        duration: 250.9,
        anchor: now,
        rate: 0.0,
    });
    assert_eq!(feed.timeline_seconds(now), Some((61, 250)));
    let mut seek = payload.clone();
    seek["elapsedTimeMicros"] = json!(90_000_000.0);
    seek["timestampEpochMicros"] = json!(1_000_000_000.0);
    let jumped = parse_timeline(&seek, true, now, 1000.0).expect("seek");
    assert!((jumped.position(now) - 90.0).abs() < 0.01);
    let old = json!({
        "elapsedTimeMicros": 50_000_000.0,
        "timestampEpochMicros": -100_000_000_000.0,
        "playbackRate": 1.0,
        "playing": true,
    });
    let stale = parse_timeline(&old, true, now, 10_000.0).expect("stale");
    assert!((stale.position(now) - 50.0).abs() < 0.01);
}

static FAKE_ENV: Mutex<()> = Mutex::new(());

fn process_alive(pid: i32) -> bool {
    return unsafe { libc::kill(pid, 0) } == 0;
}

#[test]
fn supervisor_reads_lines_and_stops_perl_child() {
    let _guard = lock(&FAKE_ENV);
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("adapter.pid");
    let script = dir.path().join("fake.pl");
    let body = format!(
        "use strict; use warnings; $| = 1; $SIG{{TERM}} = sub {{ exit 0 }}; open my $fh, '>', '{}' or die $!; print $fh $$; print $fh qq(\n); close $fh; print qq({{\"type\":\"data\",\"payload\":{{\"title\":\"Adapter Test\",\"playing\":true}}}}\n); sleep 30;\n",
        pid_file.display()
    );
    std::fs::write(&script, body).expect("write fake script");
    unsafe {
        std::env::set_var("LIVEWALL_MEDIA_FAKE", &script);
    }
    let mut feed = MediaFeed::new();
    feed.restarts = 2;
    feed.start_child();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut line = None;
    let mut perl_pid = None;
    while Instant::now() < deadline && (line.is_none() || perl_pid.is_none()) {
        line = line.or(feed.drain_inbox().0);
        if perl_pid.is_none() {
            perl_pid = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok());
        }
        if line.is_none() || perl_pid.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let line = line.expect("adapter line");
    let pid = perl_pid.expect("perl pid");
    assert_eq!(line["payload"]["title"], "Adapter Test");
    assert_eq!(feed.restarts, 2);
    assert!(process_alive(pid), "perl should be running");
    let stopping = Instant::now();
    feed.stop_child();
    assert!(stopping.elapsed() < Duration::from_millis(150));
    let deadline = Instant::now() + Duration::from_secs(3);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(pid), "perl must stop with the supervisor");
    unsafe {
        std::env::remove_var("LIVEWALL_MEDIA_FAKE");
    }
}

#[test]
fn payloads_with_wrong_types_do_not_break_state() {
    let mut feed = MediaFeed::new();
    feed.apply_payload(&json!({ "type": "data", "payload": [] }), Instant::now());
    feed.apply_payload(&json!([]), Instant::now());
    feed.apply_payload(
        &json!({
            "type": "data",
            "payload": {
                "title": "One",
                "artist": 42,
                "album": null,
                "genre": ["rock"],
                "playing": "yes",
                "elapsedTimeMicros": "ten",
                "durationMicros": 1.0e300,
                "playbackRate": 1.0e300,
                "artworkData": 7
            }
        }),
        Instant::now(),
    );
    assert_eq!(feed.properties.title, "One");
    assert_eq!(feed.properties.artist, "");
    assert_eq!(feed.playback, PlaybackState::Paused);
    assert!(!feed.has_thumbnail);
    assert!(feed.timeline.is_none());
}

#[test]
fn payloads_without_a_title_clear_the_track() {
    let mut feed = MediaFeed::new();
    let now = Instant::now();
    feed.apply_payload(
        &json!({
            "payload": {
                "title": "Song",
                "artist": "Artist",
                "playing": true,
                "elapsedTimeMicros": 5_000_000.0
            }
        }),
        now,
    );
    assert_eq!(feed.properties.title, "Song");
    assert!(feed.timeline.is_some());
    feed.apply_payload(
        &json!({ "payload": { "playing": true, "elapsedTimeMicros": 3_000_000.0 } }),
        now,
    );
    assert_eq!(feed.properties.title, "");
    assert_eq!(feed.properties.artist, "");
    assert_eq!(feed.playback, PlaybackState::Stopped);
    assert!(feed.timeline.is_none());
}

#[test]
fn applying_payloads_maps_fields_cover_changes_and_stop() {
    let mut feed = MediaFeed::new();
    let data = "AAAA";
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    let hash: [u8; 32] = hasher.finalize().into();
    feed.thumb_cache.push((
        hash,
        Some(ThumbArtifact {
            png: vec![1, 2, 3],
            data_url: "data:image/png;base64,AQID".into(),
            palette: Palette {
                primary: [255, 0, 0],
                secondary: [0, 255, 0],
                tertiary: [0, 0, 255],
                text: [255, 255, 255],
                high_contrast: [0, 0, 0],
            },
        }),
    ));
    let payload = serde_json::json!({
        "type": "data",
        "payload": {
            "title": "Song",
            "artist": "Band",
            "album": "Disc",
            "genre": "Rock; Pop",
            "playing": true,
            "mediaType": "MRMediaRemoteMediaTypeMusic",
            "bundleIdentifier": "com.example.player",
            "artworkData": data,
            "elapsedTimeMicros": 5_000_000.0,
            "durationMicros": 60_000_000.0,
            "playbackRate": 1.0
        }
    });
    feed.apply_payload(&payload, Instant::now());
    assert_eq!(feed.properties.title, "Song");
    assert_eq!(feed.properties.artist, "Band");
    assert_eq!(feed.properties.album_title, "Disc");
    assert_eq!(feed.properties.genres, "Rock, Pop");
    assert_eq!(feed.properties.content_type, "music");
    assert_eq!(feed.bundle, "com.example.player");
    assert_eq!(feed.playback, PlaybackState::Playing);
    assert!(feed.has_thumbnail);
    assert_eq!(feed.thumb_rev, 1);
    assert_eq!(feed.png.as_deref(), Some(&[1_u8, 2, 3][..]));
    assert_eq!(feed.palette.primary, [255, 0, 0]);
    let timeline = feed.timeline_seconds(Instant::now()).expect("timeline");
    assert_eq!(timeline, (5, 60));
    assert_eq!(feed.page_properties()["contentType"], "music");
    let thumb = feed.page_thumbnail();
    assert_eq!(thumb["primaryColor"], "#ff0000");
    assert_eq!(thumb["textColor"], "#ffffff");
    assert_eq!(thumb["thumbnail"], "data:image/png;base64,AQID");

    let next = serde_json::json!({
        "type": "data",
        "payload": {
            "title": "Next",
            "artist": "Other",
            "playing": false,
            "mediaType": "video"
        }
    });
    feed.apply_payload(&next, Instant::now());
    assert_eq!(feed.properties.title, "Next");
    assert_eq!(feed.properties.content_type, "video");
    assert_eq!(feed.playback, PlaybackState::Paused);
    assert!(!feed.has_thumbnail);
    assert!(feed.png.is_none());
    assert!(feed.timeline.is_none());
    assert_eq!(feed.thumb_rev, 2);
    assert_eq!(feed.page_thumbnail()["thumbnail"], "");
    assert_eq!(feed.page_thumbnail()["primaryColor"], "#000000");

    let empty = serde_json::json!({ "type": "data", "payload": {} });
    feed.apply_payload(&empty, Instant::now());
    assert_eq!(feed.properties.title, "");
    assert_eq!(feed.properties.artist, "");
    assert_eq!(feed.playback, PlaybackState::Stopped);
    assert!(feed.bundle.is_empty());
    assert!(feed.timeline.is_none());
}

#[test]
fn scene_snapshot_reflects_state_and_palette() {
    let mut feed = MediaFeed::new();
    feed.properties = MediaProperties {
        title: "Song".into(),
        artist: "Artist".into(),
        genres: "rock, pop".into(),
        content_type: "music".into(),
        ..MediaProperties::default()
    };
    feed.playback = PlaybackState::Playing;
    feed.has_thumbnail = true;
    feed.palette = Palette {
        primary: [255, 0, 0],
        secondary: [0, 255, 0],
        tertiary: [0, 0, 255],
        text: [255, 255, 255],
        high_contrast: [0, 0, 0],
    };
    feed.thumb_rev = 7;
    let snapshot = feed.scene_snapshot(Some((12, 180)));
    assert_eq!(snapshot.title, "Song");
    assert_eq!(snapshot.artist, "Artist");
    assert_eq!(snapshot.genres, "rock, pop");
    assert_eq!(snapshot.content_type, "music");
    assert_eq!(snapshot.state, MediaPlaybackState::Playing);
    assert_eq!(snapshot.position_sec, 12.0);
    assert_eq!(snapshot.duration_sec, 180.0);
    assert_eq!(snapshot.thumbnail_rev, 7);
    assert!(snapshot.has_thumbnail);
    assert_eq!(snapshot.primary_color, [1.0, 0.0, 0.0]);
}
