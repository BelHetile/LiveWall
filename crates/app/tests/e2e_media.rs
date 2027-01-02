mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use livewall::proto::{self, ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};

use support::{Guard, POLL, Sandbox};

const JOB_TIMEOUT: Duration = Duration::from_mins(2);

fn main() -> ExitCode {
    if std::env::var("LW_E2E").as_deref() != Ok("1") {
        println!("e2e_media: skipped (set LW_E2E=1 to run)");
        return ExitCode::SUCCESS;
    }
    let fixtures = Fixtures::load();
    if fixtures.is_none() {
        eprintln!("e2e_media: missing required media; run scripts/fixtures.sh");
        return ExitCode::FAILURE;
    }
    let fixtures = fixtures.expect("fixtures");
    let guard = Guard::capture();
    let result = std::panic::catch_unwind(|| {
        run(&fixtures);
        run_unplayable(&fixtures);
        gif_boundaries();
        run_cancel(&fixtures);
        run_private(&fixtures);
        run_speed(&fixtures);
    });
    drop(guard);
    return match result {
        Ok(()) => {
            println!("e2e_media: ok");
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    };
}

struct Fixtures {
    av1: Option<PathBuf>,
    uhd60: PathBuf,
    corrupt: PathBuf,
    text: PathBuf,
    vp9: PathBuf,
}

impl Fixtures {
    fn load() -> Option<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures");
        let uhd60 = root.join("clip-4k-hevc-60.mp4");
        let corrupt = root.join("corrupt.mp4");
        let text = root.join("notes.txt");
        let vp9 = root.join("clip-vp9.webm");
        if !uhd60.exists() || !corrupt.exists() || !text.exists() || !vp9.exists() {
            return None;
        }
        let av1 = ["clip-av1-1080p.mp4", "clip-av1-1080p30.mp4", "clip-av1.mp4"]
            .map(|name| root.join(name))
            .into_iter()
            .find(|path| path.exists());
        return Some(Self { av1, uhd60, corrupt, text, vp9 });
    }
}

#[allow(clippy::too_many_lines)]
fn run(fixtures: &Fixtures) {
    let sandbox = Sandbox::new("media");
    sandbox.launch();

    let mut paths = vec![
        fixtures.uhd60.to_string_lossy().into_owned(),
        fixtures.corrupt.to_string_lossy().into_owned(),
        fixtures.text.to_string_lossy().into_owned(),
        fixtures.vp9.to_string_lossy().into_owned(),
    ];
    if let Some(av1) = &fixtures.av1 {
        paths.push(av1.to_string_lossy().into_owned());
    }

    let expected = paths.len();
    let added = sandbox.ok(Request::LibraryAdd { paths, folder: None });
    let results = added["results"].as_array().expect("per-path results").clone();
    assert_eq!(results.len(), expected, "one result per input: {added}");

    let text = result_for(&results, "notes.txt");
    assert_eq!(text["status"].as_str(), Some("skipped"), "txt was not skipped: {text}");

    let uhd = result_for(&results, "clip-4k-hevc-60.mp4");
    assert_eq!(uhd["status"].as_str(), Some("imported"), "4K60 was not imported: {uhd}");
    assert_eq!(uhd["verdict"]["verdict"].as_str(), Some("needs-optimize"), "4K60 verdict: {uhd}");
    let reasons = uhd["verdict"]["reasons"].as_array().expect("reasons");
    assert!(reasons.iter().any(|reason| reason == "fps-above-limit"), "4K60 reasons: {uhd}");
    assert!(reasons.iter().any(|reason| reason == "resolution-above-display"), "4K60 reasons: {uhd}");
    let uhd_id = id_of(uhd);

    let corrupt = result_for(&results, "corrupt.mp4");
    let corrupt_id = match corrupt["status"].as_str() {
        Some("imported") => {
            assert_eq!(corrupt["verdict"]["verdict"].as_str(), Some("needs-optimize"), "corrupt verdict: {corrupt}");
            Some(id_of(corrupt))
        }
        Some("rejected") => None,
        other => panic!("unexpected corrupt status {other:?}: {corrupt}"),
    };

    let vp9 = result_for(&results, "clip-vp9.webm");
    assert_eq!(vp9["status"].as_str(), Some("imported"), "VP9 webm was not imported: {vp9}");
    assert_eq!(vp9["verdict"]["verdict"].as_str(), Some("needs-optimize"), "VP9 verdict: {vp9}");
    let vp9_id = id_of(vp9);

    let max_px = display_max_px(&sandbox);
    let av1_id = fixtures.av1.as_ref().and_then(|av1| {
        let name = av1.file_name().and_then(|value| value.to_str()).expect("name");
        let entry = result_for(&results, name);
        assert_eq!(entry["status"].as_str(), Some("imported"), "AV1 was not imported: {entry}");
        let probe = &probe_path(&sandbox, &av1.to_string_lossy())["probe"];
        let (hardware, width) = (probe["av1_hw"].as_bool(), probe["width"].as_u64());
        let playable = hardware == Some(true) && width.is_some_and(|width| width <= u64::from(max_px));
        let expected = if playable { "playable" } else { "needs-optimize" };
        assert_eq!(entry["verdict"]["verdict"].as_str(), Some(expected), "AV1 verdict (screen {max_px}): {entry}");
        return (hardware != Some(true)).then(|| id_of(entry));
    });

    let uhd_status = wait_optimize(&sandbox, &uhd_id, &["done", "failed"]);
    assert_eq!(uhd_status["state"].as_str(), Some("done"), "4K60 optimize: {uhd_status}");
    let uhd_item = library_item(&sandbox, &uhd_id).expect("4K60 item");
    assert_eq!(uhd_item["needs_optimize"], json!(false), "4K60 still flagged: {uhd_item}");
    assert_eq!(uhd_item["optimized"], json!(true), "4K60 not marked optimized: {uhd_item}");
    let uhd_probe = probe_path(&sandbox, uhd_item["path"].as_str().expect("path"));
    assert_eq!(uhd_probe["probe"]["codec"].as_str(), Some("hvc1"), "4K60 output codec: {uhd_probe}");
    assert!(uhd_probe["probe"]["decodable"].as_bool() == Some(true), "4K60 output not playable: {uhd_probe}");
    assert!(
        uhd_probe["probe"]["height"].as_u64().unwrap_or(0) <= u64::from(max_px),
        "4K60 not downscaled under {max_px}: {uhd_probe}"
    );
    assert!(
        uhd_probe["probe"]["width"].as_u64().unwrap_or(0) <= u64::from(max_px),
        "4K60 not downscaled under {max_px}: {uhd_probe}"
    );
    assert!(uhd_probe["probe"]["fps"].as_f64().unwrap_or(120.0) <= 30.5, "4K60 fps not capped: {uhd_probe}");
    wait_for_thumbnail(&sandbox, &uhd_id);

    let vp9_status = wait_optimize(&sandbox, &vp9_id, &["done", "failed"]);
    assert_eq!(vp9_status["state"].as_str(), Some("done"), "VP9 optimize: {vp9_status}");
    let vp9_item = library_item(&sandbox, &vp9_id).expect("VP9 item");
    let vp9_probe = probe_path(&sandbox, vp9_item["path"].as_str().expect("path"));
    assert_eq!(vp9_probe["probe"]["codec"].as_str(), Some("hvc1"), "VP9 output codec: {vp9_probe}");
    assert_eq!(vp9_probe["probe"]["decodable"].as_bool(), Some(true), "VP9 output not playable: {vp9_probe}");
    let (width, height) = (vp9_probe["probe"]["width"].as_f64(), vp9_probe["probe"]["height"].as_f64());
    let pixels = width.zip(height).map_or(0.0, |(width, height)| width * height);
    let (fps, rate) = (vp9_probe["probe"]["fps"].as_f64(), vp9_probe["probe"]["bit_rate"].as_f64());
    assert!(pixels > 0.0 && fps.is_some_and(|fps| fps <= 30.5), "VP9 output facts: {vp9_probe}");
    // macOS cannot tell the size of a WebM file. Without it the conversion used the lowest rate there is.
    assert!(rate.is_some_and(|rate| rate > pixels * 0.3), "VP9 output is blocky: {vp9_probe}");
    wait_for_thumbnail(&sandbox, &vp9_id);

    if let Some(av1_id) = &av1_id {
        let av1_status = wait_optimize(&sandbox, av1_id, &["done", "failed"]);
        assert_eq!(av1_status["state"].as_str(), Some("done"), "AV1 optimize: {av1_status}");
        let av1_item = library_item(&sandbox, av1_id).expect("AV1 item");
        let av1_probe = probe_path(&sandbox, av1_item["path"].as_str().expect("path"));
        assert_eq!(av1_probe["probe"]["codec"].as_str(), Some("hvc1"), "AV1 output codec: {av1_probe}");
        assert_eq!(av1_probe["probe"]["decodable"].as_bool(), Some(true), "AV1 output not playable: {av1_probe}");
    }

    if let Some(corrupt_id) = &corrupt_id {
        let corrupt_status = wait_optimize(&sandbox, corrupt_id, &["done", "failed"]);
        assert_eq!(corrupt_status["state"].as_str(), Some("failed"), "corrupt optimize: {corrupt_status}");
        assert!(corrupt_status["reason"].as_str().is_some(), "corrupt failure has no reason: {corrupt_status}");
        let retained = library_item(&sandbox, corrupt_id).expect("failed conversion must keep the original item");
        assert_eq!(retained["playable"], json!(false), "failed conversion must not mark media playable");
        let retained_path = retained["path"].as_str().expect("retained source");
        assert_eq!(std::fs::read(retained_path).unwrap(), std::fs::read(&fixtures.corrupt).unwrap());
    }

    let probe = sandbox.ok(Request::Probe { path: fixtures.uhd60.to_string_lossy().into_owned() });
    assert_eq!(probe["probe"]["codec"].as_str(), Some("hvc1"), "probe codec: {probe}");
    assert!(probe["probe"]["height"].as_u64().unwrap_or(0) >= 2160, "probe height: {probe}");
    assert_eq!(probe["verdict"]["verdict"].as_str(), Some("needs-optimize"), "probe verdict: {probe}");

    let tools = sandbox.ok(Request::Tools);
    let entries = tools["tools"].as_array().expect("tools").clone();
    assert_eq!(entries.len(), 4, "every tool reported: {tools}");
    for entry in &entries {
        let missing = entry["missing"].as_bool().expect("availability");
        assert_eq!(missing, entry["path"].is_null(), "inconsistent optional tool status: {entry}");
    }

    let denied = sandbox.request(Request::ToolsInstall { tool: "ffmpeg".into(), consent: false });
    match denied.body {
        ResponseBody::Err(body) => assert_eq!(body.code, ErrorCode::ConsentRequired, "{body:?}"),
        ResponseBody::Ok { .. } => panic!("tools-install without consent must fail"),
    }

    sandbox.quit();
}

fn gif_boundaries() {
    let source = [
        71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, 0, 0, 0, 255, 255, 255, 44, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 68,
        1, 0, 59,
    ];
    let sandbox = Sandbox::new("gif-boundaries");
    sandbox.prepare_no_playback_profile();
    sandbox.launch();
    let mut paths = Vec::new();
    for end in [0, 3, 6, 12, 19, 28, source.len() - 1, source.len()] {
        let path = sandbox.path().join(format!("cut-{end}.gif"));
        std::fs::write(&path, &source[..end]).expect("new local fixture");
        paths.push(path.to_string_lossy().into_owned());
    }
    let report = sandbox.ok(Request::LibraryAdd { paths, folder: None });
    let results = report["results"].as_array().expect("bounded per-input results");
    assert_eq!(results.len(), 8);
    let whole = result_for(results, &format!("cut-{}.gif", source.len()));
    assert_eq!(whole["status"], "imported", "complete tiny GIF must still import: {report}");
    assert!(library_item(&sandbox, &id_of(whole)).is_some());
    sandbox.quit();
}

fn run_unplayable(fixtures: &Fixtures) {
    let sandbox = Sandbox::new("unplayable");
    sandbox.launch();
    sandbox.ok(Request::SettingsSet { patch: json!({ "optimize_on_import": false }) });
    let added =
        sandbox.ok(Request::LibraryAdd { paths: vec![fixtures.corrupt.to_string_lossy().into_owned()], folder: None });
    let results = added["results"].as_array().expect("results").clone();
    assert_eq!(results[0]["status"].as_str(), Some("imported"), "corrupt not stored: {}", results[0]);
    let id = id_of(&results[0]);
    let item = library_item(&sandbox, &id).expect("item");
    assert_eq!(item["playable"], json!(false), "corrupt should be non-playable: {item}");
    assert_eq!(item["needs_optimize"], json!(true), "corrupt should need optimize: {item}");

    let response = sandbox.request(Request::Apply {
        item: Some(id.clone()),
        target: proto::ApplyTarget::Default,
        transition: None,
    });
    match response.body {
        ResponseBody::Err(body) => assert_eq!(body.code, ErrorCode::Media, "apply on non-playable: {body:?}"),
        ResponseBody::Ok { .. } => panic!("apply on a non-playable item must fail"),
    }
    assert!(library_item(&sandbox, &id).is_some(), "item removed by the rejected apply");
    sandbox.quit();
}

fn run_cancel(fixtures: &Fixtures) {
    let sandbox = Sandbox::new("cancel");
    sandbox.prepare_no_playback_profile();
    let tools_dir = sandbox.data_dir().join("Tools");
    std::fs::create_dir_all(&tools_dir).expect("tools dir");
    write_stub(&tools_dir.join("ffmpeg"), STUB_FFMPEG);
    sandbox.launch();

    sandbox.ok(Request::SettingsSet { patch: json!({ "optimize_on_import": false }) });
    // Only some files go through ffmpeg, macOS converts the others itself.
    let added =
        sandbox.ok(Request::LibraryAdd { paths: vec![fixtures.vp9.to_string_lossy().into_owned()], folder: None });
    let results = added["results"].as_array().expect("results").clone();
    let id = id_of(&results[0]);

    sandbox.ok(Request::Optimize { id: id.clone() });
    let original = sandbox.data_dir().join("Wallpapers").join(format!("{id}.webm"));
    let temp = wait_for_partial(&sandbox);
    assert!(original.exists(), "original disappeared before cancel");

    sandbox.ok(Request::OptimizeCancel { id: id.clone() });
    let status = wait_optimize(&sandbox, &id, &["cancelled", "done", "failed"]);
    assert_eq!(status["state"].as_str(), Some("cancelled"), "cancel status: {status}");

    assert!(!temp.exists(), "cancel left a partial file at {}", temp.display());
    assert!(original.exists(), "cancel destroyed the original at {}", original.display());
    let item = library_item(&sandbox, &id).expect("item survives cancel");
    assert_eq!(item["needs_optimize"], json!(true), "cancelled item should stay unoptimized: {item}");

    sandbox.quit();
}

fn run_private(fixtures: &Fixtures) {
    let sandbox = Sandbox::new("private");
    sandbox.launch();
    let folder = sandbox.ok(Request::FolderCreate { name: "Vault".into() });
    let folder = folder["id"].as_str().expect("folder id").to_string();
    sandbox.ok(Request::FolderLock { id: folder.clone(), locked: Some(true), hidden: None });
    sandbox.quit();

    sandbox.launch_unlocked();
    let clip = fixtures.uhd60.to_string_lossy().into_owned();
    let added = sandbox.ok(Request::LibraryAdd { paths: vec![clip], folder: Some(folder.clone()) });
    let id = id_of(&added["results"][0]);
    let in_vault = |when: &str| {
        let item = library_item(&sandbox, &id).expect("item");
        assert_eq!(item["folder"], json!(folder), "{when}: {item}");
        let private = item["path"].as_str().is_some_and(|path| path.contains("/private/") && Path::new(path).exists());
        assert!(private, "{when}, the file is among the public ones: {item}");
    };
    in_vault("added to a private folder");
    let status = wait_optimize(&sandbox, &id, &["done", "failed"]);
    assert_eq!(status["state"].as_str(), Some("done"), "private optimize: {status}");
    in_vault("converted in a private folder");
    let public = std::fs::read_dir(sandbox.data_dir().join("Wallpapers")).expect("wallpapers").count();
    assert_eq!(public, 0, "a private wallpaper left files among the public ones");
    sandbox.quit();
}

fn run_speed(fixtures: &Fixtures) {
    let sandbox = Sandbox::new("speed");
    sandbox.launch();
    sandbox.ok(Request::SettingsSet { patch: json!({ "optimize_on_import": false }) });
    let clip = fixtures.uhd60.to_string_lossy().into_owned();
    let added = sandbox.ok(Request::LibraryAdd { paths: vec![clip], folder: None });
    let id = id_of(&added["results"][0]);
    let target = proto::ApplyTarget::Default;
    sandbox.ok(Request::Apply { item: Some(id.clone()), target, transition: None });
    wait_rate(&sandbox, 1.0);
    let speed = Some(2.0);
    sandbox.ok(Request::SetItem { item: id, volume: None, speed, muted: None, still_time: None });
    wait_rate(&sandbox, 2.0);
    sandbox.quit();
}

fn wait_rate(sandbox: &Sandbox, wanted: f64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current = sandbox.ok(Request::Current);
        if current["rate"].as_f64().is_some_and(|rate| (rate - wanted).abs() < 0.01) {
            return;
        }
        assert!(Instant::now() < deadline, "the video does not play at speed {wanted}: {current}");
        std::thread::sleep(POLL);
    }
}

const STUB_FFMPEG: &str = "#!/bin/sh\ncase \"$*\" in *-encoders*) echo ' V....D hevc_videotoolbox'; exit 0;; esac\nfor last; do :; done\n: > \"$last\"\nsleep 30\n";

fn write_stub(path: &Path, body: &str) {
    std::fs::write(path, body).expect("write stub");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn id_of(result: &Value) -> String {
    return result["id"].as_str().expect("item id").to_string();
}

fn wait_optimize(sandbox: &Sandbox, id: &str, terminal: &[&str]) -> Value {
    let deadline = Instant::now() + JOB_TIMEOUT;
    while Instant::now() < deadline {
        let status = sandbox.ok(Request::OptimizeStatus { id: id.to_string() });
        if terminal.contains(&status["state"].as_str().unwrap_or_default()) {
            return status;
        }
        std::thread::sleep(POLL);
    }
    panic!("optimize job {id} did not reach {terminal:?} in time");
}

/// A conversion writes into a folder of its own and only moves the finished file to the wallpapers.
fn wait_for_partial(sandbox: &Sandbox) -> PathBuf {
    let scratch = sandbox.data_dir().join("private/Incoming");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let folders = std::fs::read_dir(&scratch).into_iter().flatten().flatten();
        if let Some(path) = folders.map(|folder| folder.path().join("output.mp4")).find(|path| path.exists()) {
            return path;
        }
        std::thread::sleep(POLL);
    }
    panic!("stub never wrote into {}", scratch.display());
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn display_max_px(sandbox: &Sandbox) -> u32 {
    let status = sandbox.ok(Request::Status);
    let max = status["max_pixels"].as_u64().unwrap_or(0);
    assert!(max > 0, "main display size was not reported");
    return u32::try_from(max).unwrap_or(u32::MAX);
}

fn library_item(sandbox: &Sandbox, id: &str) -> Option<Value> {
    let library = sandbox.ok(Request::LibraryList);
    return library["items"].as_array()?.iter().find(|item| item["id"].as_str() == Some(id)).cloned();
}

fn probe_path(sandbox: &Sandbox, path: &str) -> Value {
    return sandbox.ok(Request::Probe { path: path.to_string() });
}

/// Thumbnails are made in the background, also after a conversion.
fn wait_for_thumbnail(sandbox: &Sandbox, id: &str) {
    let path = sandbox.data_dir().join("Thumbs").join(format!("{id}.jpg"));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(Instant::now() < deadline, "no thumbnail for {id}");
        std::thread::sleep(POLL);
    }
}

fn name_of(result: &Value) -> &str {
    let path = result["path"].as_str().unwrap_or_default();
    return path.rsplit('/').next().unwrap_or(path);
}

fn result_for<'a>(results: &'a [Value], name: &str) -> &'a Value {
    return results
        .iter()
        .find(|result| name_of(result) == name)
        .unwrap_or_else(|| panic!("no result for {name}: {results:?}"));
}
