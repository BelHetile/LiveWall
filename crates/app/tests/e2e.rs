mod support;

use livewall::proto::{ApplyTarget, Request};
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

#[test]
#[ignore = "opens the app"]
fn a_playlist_keeps_its_place_after_a_restart() {
    let sandbox = Sandbox::new("playlist");
    sandbox.launch_off_desktop();
    let items = ["clip-hevc-1080p30.mp4", "anim.gif", "clip-h264-720p60.mp4"]
        .map(|name| sandbox.add(&fixture(name)));
    let created = sandbox.ok(Request::PlaylistCreate {
        name: "Evenings".to_string(),
        items: items.to_vec(),
    });
    let id = created["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no playlist id: {created}"))
        .to_string();

    sandbox.ok(Request::PlaylistPlay {
        id: id.clone(),
        target: ApplyTarget::Default,
        transition: None,
    });
    assert_eq!(sandbox.current(), json!(items[0]));
    sandbox.ok(Request::Next { transition: None });
    assert_eq!(sandbox.current(), json!(items[1]));

    sandbox.quit();
    sandbox.launch_off_desktop();
    let running = &sandbox.ok(Request::Status)["playlists"][0];
    assert_eq!(running["playlist"], json!(id));
    assert_eq!(sandbox.current(), json!(items[1]));

    sandbox.ok(Request::Next { transition: None });
    assert_eq!(sandbox.current(), json!(items[2]));
    sandbox.ok(Request::Next { transition: None });
    assert_eq!(sandbox.current(), json!(items[0]));
    sandbox.quit();
}
