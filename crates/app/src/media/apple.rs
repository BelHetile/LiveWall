use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

use block2::RcBlock;
use objc2_av_foundation::{AVAssetReader, AVAssetWriter, AVAssetWriterStatus};
use objc2_core_media::kCMVideoCodecType_VP9;
use objc2_foundation::NSError;
use objc2_video_toolbox::VTRegisterSupplementalVideoDecoderIfAvailable;

use crate::media::TranscodeError;
use crate::media::plan::{GifPlan, VideoPlan};

use self::gif::encode_gif;
use self::pipeline::encode_video;

mod gif;
mod pipeline;
mod settings;

pub type Progress = Arc<dyn Fn(f64) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    Hevc,
    H264,
}

pub enum Task {
    Video(VideoPlan),
    Gif(GifPlan),
}

pub fn register_vp9() {
    unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(kCMVideoCodecType_VP9) };
}

pub fn run(
    task: &Task,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<(), TranscodeError> {
    return match task {
        Task::Video(plan) => with_fallback(plan.hevc, |codec| {
            encode_video(plan, codec, progress, cancel)
        }),
        Task::Gif(plan) => with_fallback(true, |codec| encode_gif(plan, codec, progress, cancel)),
    };
}

fn with_fallback(
    hevc: bool,
    mut encode: impl FnMut(Codec) -> Result<(), TranscodeError>,
) -> Result<(), TranscodeError> {
    if hevc {
        match encode(Codec::Hevc) {
            Ok(()) => return Ok(()),
            Err(error @ (TranscodeError::Cancelled | TranscodeError::NoVideo)) => {
                return Err(error);
            }
            Err(error) => tracing::warn!(%error, "HEVC encode failed; retrying with H.264"),
        }
    }
    return encode(Codec::H264);
}

fn ns_error(error: &NSError) -> TranscodeError {
    return TranscodeError::Failed(error.localizedDescription().to_string());
}

fn reader_error(reader: &AVAssetReader) -> TranscodeError {
    return unsafe { reader.error() }.map_or_else(
        || TranscodeError::Failed("cannot read this video".to_string()),
        |error| ns_error(&error),
    );
}

fn writer_error(writer: &AVAssetWriter) -> TranscodeError {
    return unsafe { writer.error() }.map_or_else(
        || TranscodeError::Failed("cannot write the optimized video".to_string()),
        |error| ns_error(&error),
    );
}

fn finish_writing(writer: &AVAssetWriter) -> bool {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move || {
        let _ = sender.send(());
    });
    unsafe { writer.finishWritingWithCompletionHandler(&handler) };
    let _ = receiver.recv();
    return unsafe { writer.status() } == AVAssetWriterStatus::Completed;
}

fn cancel_writing(writer: &AVAssetWriter, output: &Path) {
    unsafe { writer.cancelWriting() };
    let _ = std::fs::remove_file(output);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::plan::{Source, Target, build_args, video_plan};
    use crate::media::probe;
    use crate::model::ItemKind;
    use std::path::PathBuf;
    use std::process::Command;

    fn fixtures() -> PathBuf {
        return Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures");
    }

    fn scratch() -> PathBuf {
        return std::env::temp_dir().join("livewall-apple-smoke");
    }

    fn probe_output(path: &Path) -> (String, u32, u32, f64, f64, u64) {
        let text = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name,width,height,r_frame_rate",
                "-show_entries",
                "format=duration,size",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .expect("ffprobe");
        let text = String::from_utf8_lossy(&text.stdout).into_owned();
        let field = |name: &str| -> String {
            return text
                .lines()
                .find_map(|line| {
                    line.strip_prefix(name)
                        .and_then(|value| value.strip_prefix('='))
                })
                .unwrap_or_default()
                .to_string();
        };
        let rate = field("r_frame_rate");
        let (num, den) = rate.split_once('/').unwrap_or(("0", "1"));
        let fps = num.parse::<f64>().unwrap_or(0.0) / den.parse::<f64>().unwrap_or(1.0);
        return (
            field("codec_name"),
            field("width").parse().unwrap_or(0),
            field("height").parse().unwrap_or(0),
            fps,
            field("duration").parse().unwrap_or(0.0),
            field("size").parse().unwrap_or(0),
        );
    }

    fn audio_codec(path: &Path) -> String {
        let text = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .expect("ffprobe");
        return String::from_utf8_lossy(&text.stdout)
            .trim()
            .trim_start_matches("codec_name=")
            .to_string();
    }

    fn pix_fmt(path: &Path) -> String {
        let text = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=pix_fmt",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .expect("ffprobe");
        return String::from_utf8_lossy(&text.stdout).trim().to_string();
    }

    fn transcode_video(input: &Path, output: &Path, max_pixels: u32, fps_limit: u32) {
        let probe = probe::inspect(input, ItemKind::Video);
        let source = Source::from(&probe);
        let target = Target {
            fps_limit,
            max_pixels,
            hevc: true,
        };
        let plan = video_plan(
            input,
            output,
            Some(&probe),
            &source,
            &target,
            probe.duration,
        );
        let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(|_| {});
        let cancel = Arc::new(AtomicBool::new(false));
        run(&Task::Video(plan), &progress, &cancel).expect("transcode");
    }

    #[test]
    #[ignore = "requires local target/fixtures and writes to a scratch dir"]
    #[allow(clippy::too_many_lines)]
    fn smoke_apple_transcodes() {
        let dir = scratch();
        std::fs::create_dir_all(&dir).expect("scratch");
        let fixtures = fixtures();
        if !fixtures.join("clip-4k-hevc-60.mp4").exists() {
            eprintln!(
                "skipping smoke test: fixtures not found at {}",
                fixtures.display()
            );
            return;
        }
        let only = std::env::var("SMOKE_CASE").unwrap_or_default();

        if only.is_empty() || only == "fourk" {
            let four_k = dir.join("fourk.mp4");
            transcode_video(&fixtures.join("clip-4k-hevc-60.mp4"), &four_k, 2560, 30);
            let (codec, width, height, fps, _, size) = probe_output(&four_k);
            assert_eq!(codec, "hevc");
            assert_eq!((width, height), (2560, 1440));
            assert!(fps <= 30.0, "fps {fps}");
            assert!(size > 0);
            assert!(probe::inspect(&four_k, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "hevc" {
            let hevc = dir.join("hevc.mp4");
            transcode_video(&fixtures.join("clip-hevc-1080p30.mp4"), &hevc, 2560, 30);
            let (codec, width, height, fps, duration, _) = probe_output(&hevc);
            assert_eq!(codec, "hevc");
            assert_eq!((width, height), (1920, 1080));
            assert!(fps <= 30.0, "fps {fps}");
            assert!((duration - 3.0).abs() < 0.5, "duration {duration}");
            assert!(probe::inspect(&hevc, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "sixty" {
            let sixty = dir.join("sixty.mp4");
            transcode_video(&fixtures.join("clip-h264-720p60.mp4"), &sixty, 2560, 30);
            let (codec, width, height, fps, _, _) = probe_output(&sixty);
            assert_eq!(codec, "hevc");
            assert_eq!((width, height), (1280, 720));
            assert!(fps <= 30.0, "fps {fps}");
            assert!(probe::inspect(&sixty, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "tenbit" {
            let input = dir.join("tenbit-src.mp4");
            if input.exists() {
                let out = dir.join("tenbit.mp4");
                transcode_video(&input, &out, 2560, 30);
                let (codec, width, height, _, _, _) = probe_output(&out);
                assert_eq!(codec, "hevc");
                assert_eq!((width, height), (1920, 1080));
                assert!(pix_fmt(&out).contains("10"), "pix_fmt {}", pix_fmt(&out));
                assert!(probe::inspect(&out, ItemKind::Video).decodable);
            }
        }

        if only.is_empty() || only == "audio" {
            let input = dir.join("audio-src.mp4");
            if input.exists() {
                let out = dir.join("audio.mp4");
                transcode_video(&input, &out, 2560, 30);
                let (codec, _, _, _, _, _) = probe_output(&out);
                assert_eq!(codec, "hevc");
                assert_eq!(audio_codec(&out), "aac");
                assert!(probe::inspect(&out, ItemKind::Video).decodable);
            }
        }

        if only.is_empty() || only == "h264" {
            let input = fixtures.join("clip-hevc-1080p30.mp4");
            let out = dir.join("h264.mp4");
            let probe = probe::inspect(&input, ItemKind::Video);
            let source = Source::from(&probe);
            let target = Target {
                fps_limit: 30,
                max_pixels: 2560,
                hevc: false,
            };
            let plan = video_plan(&input, &out, Some(&probe), &source, &target, probe.duration);
            let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(|_| {});
            let cancel = Arc::new(AtomicBool::new(false));
            run(&Task::Video(plan), &progress, &cancel).expect("h264 transcode");
            let (codec, width, height, _, _, _) = probe_output(&out);
            assert_eq!(codec, "h264");
            assert_eq!((width, height), (1920, 1080));
            assert!(probe::inspect(&out, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "webm" {
            let input = fixtures.join("clip-vp9.webm");
            if input.exists() {
                let out = dir.join("webm.mp4");
                let probe = probe::inspect(&input, ItemKind::Video);
                let source = Source::from(&probe);
                let target = Target {
                    fps_limit: 30,
                    max_pixels: 2560,
                    hevc: true,
                };
                let args = build_args(&input, &out, &source, &target);
                let status = Command::new("ffmpeg").args(&args).status().expect("ffmpeg");
                assert!(status.success());
                let (codec, width, height, _, _, _) = probe_output(&out);
                assert_eq!(codec, "hevc");
                assert!(width > 0 && height > 0);
                assert!(probe::inspect(&out, ItemKind::Video).decodable);
            }
        }

        if only.is_empty() || only == "gif" {
            let gif = dir.join("gif.mp4");
            let gif_plan = GifPlan {
                input: fixtures.join("anim.gif"),
                output: gif.clone(),
                max_pixels: 2560,
            };
            let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(|_| {});
            let cancel = Arc::new(AtomicBool::new(false));
            run(&Task::Gif(gif_plan), &progress, &cancel).expect("gif transcode");
            let (codec, width, height, _, duration, size) = probe_output(&gif);
            assert_eq!(codec, "hevc");
            assert!(width > 0 && height > 0);
            assert!(duration > 0.0);
            assert!(size > 0);
            assert!(probe::inspect(&gif, ItemKind::Video).decodable);
        }
    }
}
