use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;

use tokio::io::BufReader;
use tokio::process::ChildStdout;
use tokio::runtime::Handle;
use tokio::sync::Notify;

use crate::jobs::{self, ESCALATION};
use crate::media::TranscodeError;
use crate::media::plan::{Audio, Source, audio_plan};
use crate::process::{PROBE_TIMEOUT, PROGRESS_LINE_LIMIT, Process, progress_line};

pub type Report = Arc<dyn Fn(f64, Option<f64>) + Send + Sync>;

#[derive(Debug, Default, Clone, PartialEq)]
struct ProgressState {
    out_time_us: i64,
    speed: Option<f64>,
    ended: bool,
}

fn apply_line(state: &mut ProgressState, line: &str) {
    let Some((key, value)) = line.split_once('=') else {
        return;
    };
    let key = key.trim();
    let value = value.trim();
    match key {
        "out_time_us" | "out_time_ms" => {
            if let Ok(parsed) = value.parse::<i64>() {
                state.out_time_us = parsed;
            }
        }
        "speed" => state.speed = value.trim_end_matches('x').parse::<f64>().ok(),
        "progress" => state.ended = value == "end",
        _ => {}
    }
}

#[allow(clippy::cast_precision_loss)]
fn percent(state: &ProgressState, total_seconds: f64) -> f64 {
    if total_seconds <= 0.0 {
        return if state.ended { 1.0 } else { 0.0 };
    }
    let done = state.out_time_us.max(0) as f64 / 1_000_000.0;
    return (done / total_seconds).clamp(0.0, 1.0);
}

fn has_hevc_videotoolbox(encoders: &str) -> bool {
    return encoders.lines().any(|line| line.split_whitespace().any(|token| token == "hevc_videotoolbox"));
}

pub async fn supports_hevc(ffmpeg: &Path) -> bool {
    let mut process = Process::new(ffmpeg.as_os_str().to_owned());
    process.args(["-hide_banner", "-encoders"]);
    let Ok(Ok(output)) = tokio::time::timeout(PROBE_TIMEOUT, process.output()).await else {
        return false;
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    return has_hevc_videotoolbox(&text);
}

/// What is in a file that macOS itself does not open, such as a `WebM` one, and how long it is.
pub async fn describe(ffmpeg: &Path, input: &Path) -> Option<(Source, f64)> {
    let mut process = Process::new(ffmpeg.as_os_str().to_owned());
    process.args(["-hide_banner", "-nostdin", "-i"]).arg(input.as_os_str().to_owned());
    // Without an output ffmpeg ends with an error, but only after it has told what it found.
    let output = tokio::time::timeout(PROBE_TIMEOUT, process.output()).await.ok()?.ok()?;
    return facts(&String::from_utf8_lossy(&output.stderr));
}

fn facts(text: &str) -> Option<(Source, f64)> {
    let mut duration = 0.0;
    let mut videos: Vec<Source> = Vec::new();
    let mut sounds = Vec::new();
    let mut in_video = false;
    for line in text.lines().map(str::trim_start) {
        if let Some(rest) = line.strip_prefix("Duration: ") {
            duration = rest.split(',').next().and_then(seconds).unwrap_or(0.0);
        } else if line.starts_with("Stream #") {
            let found = line.split_once(": Video: ").and_then(|(_, about)| video(about));
            in_video = found.is_some();
            videos.extend(found);
            sounds.extend(line.split_once(": Audio: ").map(|(_, about)| sound(about)));
        } else if in_video
            && line.split_once("rotation of ").is_some_and(|(_, angle)| lies_on_its_side(angle))
            && let Some(last) = videos.last_mut()
        {
            (last.width, last.height) = (last.height, last.width);
        }
    }
    // Of several ffmpeg takes the largest one.
    let largest = videos.into_iter().rev().max_by_key(|one| u64::from(one.width) * u64::from(one.height))?;
    let audio = match sounds.as_slice() {
        [] => Audio::Drop,
        all if all.iter().all(|one| *one == Audio::Copy) => Audio::Copy,
        _ => Audio::Encode,
    };
    return Some((Source { audio, ..largest }, duration));
}

fn video(about: &str) -> Option<Source> {
    if about.contains("(attached pic)") {
        return None;
    }
    let fields = fields(about);
    let (width, height) = fields.iter().find_map(|field| size(field))?;
    let rate = |unit: &str| fields.iter().find_map(|field| field.strip_suffix(unit)).and_then(number);
    let (format, color) = fields.get(1).map_or(("", ""), |field| field.split_once('(').unwrap_or((field, "")));
    let transfer = ["smpte2084", "arib-std-b67"].into_iter().find(|name| color.contains(name));
    return Some(Source {
        width,
        height,
        fps: rate(" fps").or_else(|| rate(" tbr")).unwrap_or(0.0),
        bit_depth: Some(bit_depth(format.trim())),
        hdr: transfer.is_some(),
        transfer: transfer.map(str::to_string),
        audio: Audio::Encode,
    });
}

fn sound(about: &str) -> Audio {
    let name = about.split([' ', ',']).next().unwrap_or_default();
    return audio_plan(
        Some(match name {
            "ac3" => "ac-3",
            "eac3" => "ec-3",
            other => other,
        }),
        true,
    );
}

// The commas inside of brackets belong to one field.
fn fields(about: &str) -> Vec<&str> {
    let mut depth = 0_u32;
    let split = about.split(|letter| {
        match letter {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        letter == ',' && depth == 0
    });
    return split.map(str::trim).collect();
}

fn size(field: &str) -> Option<(u32, u32)> {
    let (width, height) = field.split_whitespace().next()?.split_once('x')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    return (width > 0 && height > 0).then_some((width, height));
}

fn number(text: &str) -> Option<f64> {
    let (digits, factor) = text.strip_suffix('k').map_or((text, 1.0), |digits| (digits, 1000.0));
    return digits.trim().parse::<f64>().ok().map(|value| value * factor).filter(|value| value.is_finite());
}

fn seconds(text: &str) -> Option<f64> {
    let total = text.trim().split(':').try_fold(0.0, |total, part| Some(total * 60.0 + part.parse::<f64>().ok()?));
    return total.filter(|total| total.is_finite() && *total > 0.0);
}

// Formats with more than 8 bits end with them and the order of the bytes: `yuv420p10le`, `p010le`.
fn bit_depth(format: &str) -> u32 {
    let name = format.strip_suffix("le").or_else(|| format.strip_suffix("be")).unwrap_or("");
    let digits = name.trim_start_matches(|letter: char| !letter.is_ascii_digit()).rsplit(char::is_alphabetic).next();
    return digits.and_then(|digits| digits.parse().ok()).filter(|depth| (9..=16).contains(depth)).unwrap_or(8);
}

fn lies_on_its_side(angle: &str) -> bool {
    let angle = angle.split_whitespace().next().and_then(|angle| angle.parse::<f64>().ok());
    return angle.is_some_and(|angle| (45.0..135.0).contains(&(angle.abs() % 180.0)));
}

fn spawn_reader(handle: &Handle, stdout: ChildStdout, total: f64, report: Report) {
    handle.spawn(async move {
        let mut state = ProgressState::default();
        let mut reader = BufReader::new(stdout);
        while let Ok(Some(line)) = progress_line(&mut reader, PROGRESS_LINE_LIMIT).await {
            apply_line(&mut state, &line);
            report(percent(&state, total), state.speed);
        }
    });
}

pub async fn run(
    ffmpeg: &Path,
    args: Vec<OsString>,
    duration: f64,
    report: Report,
    notify: &Notify,
) -> Result<(), TranscodeError> {
    let handle = Handle::current();
    let mut process = Process::new(ffmpeg.as_os_str().to_owned());
    process.args(args);
    let mut child =
        process.spawn_piped().map_err(|error| TranscodeError::Failed(format!("cannot start ffmpeg: {error}")))?;
    let stdout = child.take_stdout();
    let stderr = child.take_stderr();
    if let Some(stdout) = stdout {
        spawn_reader(&handle, stdout, duration, report);
    }
    let stderr_task = jobs::drain_stderr(&handle, stderr);

    let mut status: Option<io::Result<ExitStatus>> = None;
    let cancelled = tokio::select! {
        result = child.wait() => {
            status = Some(result);
            false
        }
        () = notify.notified() => true,
    };

    if cancelled {
        let _ = child.cancel(ESCALATION).await;
        let _ = jobs::join_stderr(stderr_task).await;
        return Err(TranscodeError::Cancelled);
    }

    let stderr_text = jobs::join_stderr(stderr_task).await;

    let success = matches!(status, Some(Ok(exit)) if exit.success());
    if !success {
        return Err(TranscodeError::Failed(jobs::failure_reason(&stderr_text, "ffmpeg failed")));
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(size: (u32, u32), fps: f64, audio: Audio) -> Source {
        return Source { width: size.0, height: size.1, fps, bit_depth: Some(8), hdr: false, transfer: None, audio };
    }

    #[test]
    fn a_webm_file_tells_everything_about_itself() {
        let text = "Input #0, matroska,webm, from 'a.webm':\n  Metadata:\n    ENCODER         : Lavf63.1.102\n  Duration: 00:01:06.01, start: 0.000000, bitrate: 13975 kb/s\n  Stream #0:0: Video: vp9 (Profile 1), gbrp(pc, gbr/unknown/unknown, progressive), 1920x1080, SAR 1:1 DAR 16:9, 30 fps, 30 tbr, 1k tbn\n    Metadata:\n      DURATION        : 00:00:06.000000000\n  Stream #0:1: Audio: opus, 48000 Hz, mono, fltp\nAt least one output file must be specified\n";
        let (found, duration) = facts(text).expect("a video");
        assert_eq!(found, source((1920, 1080), 30.0, Audio::Encode));
        assert!((duration - 66.01).abs() < 1e-9);
    }

    #[test]
    fn depth_transfer_and_rotation_are_read_from_the_description() {
        let stream = |about: &str| facts(&format!("  Stream #0:0(eng): Video: {about}\n")).map(|(source, _)| source);
        let hdr = stream(
            "hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/smpte2084, progressive), 3840x2160 [SAR 1:1 DAR 16:9], 59.94 fps, 59.94 tbr, 1k tbn (default)",
        );
        let pq = Some("smpte2084".to_string());
        let expected =
            Source { bit_depth: Some(10), hdr: true, transfer: pq, ..source((3840, 2160), 59.94, Audio::Drop) };
        assert_eq!(hdr, Some(expected));
        let hlg = stream("vp9 (Profile 2), yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67), 1280x720, 25 fps").unwrap();
        assert!(hlg.hdr && hlg.transfer.as_deref() == Some("arib-std-b67"));
        let sdr =
            stream("av1 (libdav1d) (Main), yuv420p10le(tv, bt2020nc/unknown/unknown), 640x360, 23.98 fps").unwrap();
        assert!(!sdr.hdr && sdr.bit_depth == Some(10));
        // A recording of a browser names a clock instead of a rate.
        assert_eq!(
            stream("vp8, yuv420p(progressive), 1280x720, 1k fps, 1k tbr"),
            Some(source((1280, 720), 1000.0, Audio::Drop))
        );
        assert_eq!(
            stream("vp8, yuv420p(progressive), 1280x720, 24 tbr, 1k tbn"),
            Some(source((1280, 720), 24.0, Audio::Drop))
        );
        let turned = "  Stream #0:0: Video: h264 (High), yuv420p(progressive), 640x360 [SAR 1:1 DAR 16:9], 30 fps\n    Side data:\n      Display Matrix: rotation of -90.00 degrees\n  Stream #0:1: Audio: mp3, 44100 Hz\n";
        assert_eq!(facts(turned).unwrap().0, source((360, 640), 30.0, Audio::Encode));
        assert_eq!(
            ["p010le", "yuv420p12be", "nv12", "yuv420p", "rgb565le", "gray16le", ""].map(bit_depth),
            [10, 12, 8, 8, 8, 16, 8]
        );
    }

    #[test]
    fn covers_titles_and_damaged_descriptions_are_not_taken_for_the_video() {
        let text = "  Metadata:\n    title           : Stream #0:9: Video: h264, yuv420p, 1x1, 5 fps\n  Duration: N/A, start: 0.000000, bitrate: N/A\n  Stream #0:0: Video: h264 (High), yuv420p(tv), 640x480 [SAR 4:3 DAR 16:9], 30 fps\n  Stream #0:1: Video: mjpeg (Baseline), yuvj420p(pc), 2000x2000 [SAR 1:1 DAR 1:1], 90k tbr (attached pic)\n  Stream #0:2: Audio: aac (LC), 44100 Hz\n  Stream #0:3: Audio: ac3, 44100 Hz\n";
        assert_eq!(facts(text), Some((source((640, 480), 30.0, Audio::Copy), 0.0)));
        assert_eq!(facts(&text.replace("Audio: ac3", "Audio: dts (DTS)")).unwrap().0.audio, Audio::Encode);
        for odd in [
            "",
            "Stream #0:0: Video: ",
            "Stream #0:0: Video: h264",
            "Stream #0:0: Video: h264, yuv420p, 0x0, 30 fps",
            "Stream #0:0: Video: h264, ((((, 99999999999x1",
            "x.webm: Invalid data found when processing input",
        ] {
            assert_eq!(facts(odd), None, "{odd}");
        }
    }

    #[test]
    fn hevc_encoder_detection() {
        let text = " V....D h264_videotoolbox    VideoToolbox H.264 Encoder\n V....D hevc_videotoolbox    VideoToolbox H.265 Encoder";
        assert!(has_hevc_videotoolbox(text));
        assert!(!has_hevc_videotoolbox(" V....D h264_videotoolbox  VideoToolbox H.264 Encoder"));
    }

    #[test]
    fn progress_lines_drive_percent_and_speed() {
        let mut state = ProgressState::default();
        apply_line(&mut state, "out_time_us=1500000");
        apply_line(&mut state, "speed=1.5x");
        assert!((percent(&state, 3.0) - 0.5).abs() < 1e-9);
        assert_eq!(state.speed, Some(1.5));
        apply_line(&mut state, "progress=end");
        assert!(state.ended);
        assert!((percent(&state, 0.0) - 1.0).abs() < 1e-9);
    }
}
