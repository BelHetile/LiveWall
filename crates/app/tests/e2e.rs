mod support;

use livewall::proto::Request;
use serde_json::json;

use support::{Desktop, Sandbox, fixture};

#[test]
#[ignore = "changes the real desktop picture"]
fn quitting_restores_the_desktop_picture() {
    let desktop = Desktop::capture();
    let sandbox = Sandbox::new("quit");
    sandbox.launch();
    sandbox.show(&fixture("clip-hevc-1080p30.mp4"));
    sandbox.await_takeover();

    sandbox.quit();
    desktop.assert_restored();
}

#[test]
#[ignore = "changes the real desktop picture"]
fn a_crash_does_not_lose_the_desktop_picture() {
    let desktop = Desktop::capture();
    let sandbox = Sandbox::new("crash");
    sandbox.launch();
    sandbox.show(&fixture("clip-hevc-1080p30.mp4"));
    sandbox.await_takeover();

    sandbox.kill9();
    sandbox.launch();
    sandbox.await_takeover();

    sandbox.quit();
    desktop.assert_restored();
}

#[test]
#[ignore = "changes the real desktop picture"]
fn imported_videos_are_converted_to_playable_ones() {
    let _desktop = Desktop::capture();
    let sandbox = Sandbox::new("convert");
    sandbox.launch();
    let max_pixels = sandbox.ok(Request::Status)["max_pixels"]
        .as_u64()
        .expect("display size");

    for name in ["clip-4k-hevc-60.mp4", "clip-vp9.webm"] {
        let id = sandbox.add(&fixture(name));
        sandbox.await_optimized(&id);

        let item = sandbox.item(&id);
        assert_eq!(item["needs_optimize"], json!(false), "{name}: {item}");
        let path = item["path"].as_str().expect("path").to_string();
        let report = sandbox.ok(Request::Probe { path });
        let probe = &report["probe"];
        assert_eq!(probe["decodable"], json!(true), "{name}: {report}");
        assert_eq!(probe["codec"], json!("hvc1"), "{name}: {report}");
        assert!(
            probe["fps"].as_f64().expect("fps") <= 30.5,
            "{name}: {report}"
        );
        for side in ["width", "height"] {
            assert!(
                probe[side].as_u64().expect(side) <= max_pixels,
                "{name} is larger than {max_pixels}: {report}"
            );
        }
    }
    sandbox.quit();
}
