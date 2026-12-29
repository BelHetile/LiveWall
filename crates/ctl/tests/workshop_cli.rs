//! Exercise the real CLI against a disposable Unix socket, never the running user's app.
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn fake_reply(args: &[&str], reply: Vec<u8>) -> (Output, Value) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("control.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut connection = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("CLI did not connect: {error}"),
            }
        };
        // Darwin inherits the listener nonblocking flag on accept. The fixture must
        // send a large valid response without treating normal backpressure as a failure.
        connection.set_nonblocking(false).unwrap();
        connection.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        connection.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = String::new();
        BufReader::new(&connection).read_line(&mut request).unwrap();
        let wire: Value = serde_json::from_str(&request).expect("JSON request");
        connection.write_all(&reply).unwrap();
        wire
    });
    let out = Command::new(env!("CARGO_BIN_EXE_lwctl")).env("LIVEWALL_SOCKET", &socket).args(args).output().unwrap();
    return (out, server.join().unwrap());
}

#[test]
fn search_options_reach_ipc_and_the_result_reaches_stdout() {
    let (out, request) = fake_reply(
        &[
            "--json",
            "workshop",
            "search",
            "night",
            "sky",
            "--kind",
            "scene",
            "--category",
            "Pixel art",
            "--sort",
            "updated",
            "--page",
            "2",
            "--mature",
        ],
        proto::encode(&proto::Response::ok(json!({"page":2,"entries":[]}))),
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        request,
        json!({"v":1,"cmd":"workshop-search","text":"night sky","kind":"scene",
        "category":"Pixel art","sort":"updated","mature":true,"page":2})
    );
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["data"]["page"], 2);
}

#[test]
fn playlist_commands_reach_ipc_as_ordered_revision_checked_requests() {
    let (out, wire) = fake_reply(
        &[
            "--json",
            "playlist",
            "create",
            "Night",
            "--item",
            "b",
            "--item",
            "a",
            "--interval-minutes",
            "5",
            "--shuffle",
            "--auto-rotate",
            "false",
        ],
        proto::encode(&proto::Response::ok(json!({"id":"playlist","revision":1}))),
    );
    assert!(out.status.success());
    assert_eq!(
        wire,
        json!({"v":1,"cmd":"playlist-create","name":"Night","items":["b","a"],"interval-minutes":5,"shuffle":true,"auto-rotate":false})
    );
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"]["revision"], 1);
    let (out, wire) = fake_reply(
        &["--json", "playlist", "update", "p", "--clear-items", "--shuffle", "false", "--expected-revision", "9"],
        proto::encode(&proto::Response::err(proto::ErrorCode::Busy, "playlist revision changed")),
    );
    assert_eq!(wire, json!({"v":1,"cmd":"playlist-update","id":"p","items":[],"shuffle":false,"expected-revision":9}));
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("playlist revision changed"));
    let (out, wire) = fake_reply(
        &["--json", "playlist", "assign", "p", "--target", "space", "--target-id", "s"],
        proto::encode(&proto::Response::err(proto::ErrorCode::Locked, "playlist unavailable")),
    );
    assert_eq!(
        wire,
        json!({"v":1,"cmd":"playlist-assign","playlist":"p","target":{"space":{"space":"s"}},"everywhere":false})
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let (out, wire) =
        fake_reply(&["--json", "playlist", "unassign", "--everywhere"], proto::encode(&proto::Response::ok(json!({}))));
    assert_eq!(wire, json!({"v":1,"cmd":"playlist-assign","playlist":null,"target":"default","everywhere":true}));
    assert!(out.status.success());
}

#[test]
fn recurring_playlist_controls_reach_the_socket_and_return_real_errors() {
    let weekly = r#"{"kind":"weekly","days":["a",null,null,null,null,null,"b"]}"#;
    let (out, wire) = fake_reply(
        &[
            "--json",
            "playlist",
            "create",
            "Week",
            "--item",
            "a",
            "--item",
            "b",
            "--schedule",
            weekly,
            "--wait-video-end",
            "true",
            "--change-while-paused",
            "true",
            "--start-first",
            "true",
            "--hotkey",
            "ctrl+opt+1",
            "--transition",
            "fade",
        ],
        proto::encode(&proto::Response::ok(json!({"id":"p","revision":1}))),
    );
    assert!(out.status.success());
    assert_eq!(
        wire,
        json!({"v":1,"cmd":"playlist-create","name":"Week","items":["a","b"],"interval-minutes":30,"shuffle":false,"auto-rotate":true,
        "schedule":{"kind":"weekly","days":["a",null,null,null,null,null,"b"]},"wait-video-end":true,"change-while-paused":true,
        "start-first":true,"transition":{"kind":"fade"},"hotkey":{"key":"1","modifiers":["control","option"]}})
    );
    let (out, wire) = fake_reply(
        &[
            "--json",
            "playlist",
            "update",
            "p",
            "--schedule",
            "timer",
            "--wait-video-end",
            "false",
            "--change-while-paused",
            "false",
            "--start-first",
            "false",
            "--clear-hotkey",
            "--clear-transition",
            "--expected-revision",
            "1",
        ],
        proto::encode(&proto::Response::err(proto::ErrorCode::Locked, "playlist unavailable")),
    );
    assert_eq!(
        wire,
        json!({"v":1,"cmd":"playlist-update","id":"p","schedule":{"kind":"timer"},"wait-video-end":false,"change-while-paused":false,
        "start-first":false,"clear-hotkey":true,"clear-transition":true,"expected-revision":1})
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("playlist unavailable"));
}

#[test]
fn storage_and_reference_commands_reach_ipc_without_implicit_consent() {
    let (out, wire) = fake_reply(
        &["--json", "storage", "plan", "/Volumes/Test"],
        proto::encode(&proto::Response::ok(json!({"id":"p","files":2,"bytes":400,"free-bytes":100_000_000}))),
    );
    assert!(out.status.success());
    assert_eq!(wire, json!({"v":1,"cmd":"storage-plan","parent":"/Volumes/Test"}));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"]["id"], "p");
    let (out, wire) = fake_reply(
        &["--json", "storage", "migrate", "p"],
        proto::encode(&proto::Response::err(proto::ErrorCode::ConsentRequired, "confirmation required")),
    );
    assert_eq!(wire, json!({"v":1,"cmd":"storage-migrate","plan":"p","consent":false}));
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let (out, wire) = fake_reply(
        &["--json", "storage", "cancel", "p"],
        proto::encode(&proto::Response::ok(json!({"cancelled":true}))),
    );
    assert_eq!(wire, json!({"v":1,"cmd":"storage-cancel","plan":"p"}));
    assert!(out.status.success());
    let (out, wire) = fake_reply(
        &["--json", "library", "make-managed", "i", "--consent"],
        proto::encode(&proto::Response::ok(json!({"id":"i","managed":true}))),
    );
    assert_eq!(wire, json!({"v":1,"cmd":"library-make-managed","id":"i","consent":true}));
    assert!(out.status.success());
    let (out, wire) = fake_reply(
        &["--json", "library", "relink", "i", "/external/new.png"],
        proto::encode(&proto::Response::err(proto::ErrorCode::Invalid, "source changed")),
    );
    assert_eq!(wire, json!({"v":1,"cmd":"library-relink","id":"i","path":"/external/new.png"}));
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn atomic_apply_and_persistence_reach_ipc_as_single_operations() {
    let (out, wire) = fake_reply(
        &[
            "--json",
            "apply-both",
            "i",
            "--target",
            "space",
            "--target-id",
            "s",
            "--time",
            "1.5",
            "--transition",
            "fade",
        ],
        proto::encode(&proto::Response::err(proto::ErrorCode::Locked, "wallpaper unavailable")),
    );
    assert_eq!(
        wire,
        json!({"v":1,"cmd":"apply-both","item":"i","target":{"space":{"space":"s"}},"everywhere":false,"time":1.5,"transition":{"kind":"fade"}})
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("wallpaper unavailable"));
    for (args, cmd) in [
        (vec!["--json", "persistence", "status"], "persistence-get"),
        (vec!["--json", "persistence", "retry"], "persistence-retry"),
        (vec!["--json", "lock-follow-desktop"], "lock-follow-desktop"),
    ] {
        let (out, wire) = fake_reply(&args, proto::encode(&proto::Response::ok(json!({"ok":true}))));
        assert!(out.status.success());
        assert_eq!(wire, json!({"v":1,"cmd":cmd}));
    }
}

#[test]
fn privacy_recovery_uses_existing_busy_and_persistence_status_without_partial_results() {
    let recovery =
        "Storage ownership or commit could not be verified. Close and reopen LiveWall; media has been retained.";
    for (args, cmd) in [
        (vec!["--json", "status"], "status"),
        (vec!["--json", "current"], "current"),
        (vec!["--json", "library", "list"], "library-list"),
        (vec!["--json", "playlist", "list"], "playlist-list"),
        (vec!["--json", "persistence", "retry"], "persistence-retry"),
    ] {
        let (out, wire) = fake_reply(&args, proto::encode(&proto::Response::err(proto::ErrorCode::Busy, recovery)));
        assert_eq!(wire, json!({"v":1,"cmd":cmd}));
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty(), "recovery must not display a partial media result");
        assert!(String::from_utf8_lossy(&out.stderr).contains(recovery));
    }
    let data = json!({"library-dirty":false,"settings-dirty":false,"recovery-required":true,"error":recovery});
    let (out, wire) =
        fake_reply(&["--json", "persistence", "status"], proto::encode(&proto::Response::ok(data.clone())));
    assert_eq!(wire, json!({"v":1,"cmd":"persistence-get"}));
    assert!(out.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"], data);
}

#[test]
fn static_baseline_plan_and_explicit_requests_do_not_claim_completed_setters() {
    let item = "12345678-1234-4234-8234-123456789abc";
    let proof = "87654321-4321-4321-8321-cba987654321";
    for (args, wire, data) in [
        (
            vec!["--json", "static-baseline", "status"],
            json!({"v":1,"cmd":"static-baseline-status"}),
            json!({"phase":"idle"}),
        ),
        (
            vec!["--json", "static-baseline", "plan", item],
            json!({"v":1,"cmd":"static-baseline-plan","item":item}),
            json!({"proof":proof}),
        ),
        (
            vec!["--json", "static-baseline", "apply", item, "--proof", proof, "--consent"],
            json!({"v":1,"cmd":"static-baseline-apply","item":item,"proof":proof,"consent":true}),
            json!({"phase":"requested"}),
        ),
        (
            vec!["--json", "static-baseline", "restore", "--consent"],
            json!({"v":1,"cmd":"static-baseline-restore","consent":true}),
            json!({"phase":"restoring"}),
        ),
    ] {
        let (out, actual) = fake_reply(&args, proto::encode(&proto::Response::ok(data.clone())));
        assert_eq!(actual, wire);
        assert!(out.status.success());
        assert!(out.stderr.is_empty());
        assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"], data);
    }
}

#[test]
fn static_baseline_stale_or_invalid_proof_is_not_replayed_or_disclosed() {
    let item = "12345678-1234-4234-8234-123456789abc";
    let proof = "87654321-4321-4321-8321-cba987654321";
    for (code, message) in [
        (proto::ErrorCode::Busy, "static baseline proof changed"),
        (proto::ErrorCode::Invalid, "static baseline is unavailable"),
    ] {
        let (out, wire) = fake_reply(
            &["--json", "static-baseline", "apply", item, "--proof", proof, "--consent"],
            proto::encode(&proto::Response::err(code, message)),
        );
        assert_eq!(wire, json!({"v":1,"cmd":"static-baseline-apply","item":item,"proof":proof,"consent":true}));
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(message));
        assert!(!stderr.contains(item) && !stderr.contains(proof));
    }
}

#[test]
fn static_baseline_missing_consent_or_malformed_proof_never_connects() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("guard.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let oversize = "p".repeat(129);
    for args in [
        vec!["static-baseline", "apply", "i", "--proof", "opaque"],
        vec!["static-baseline", "apply", "i", "--consent"],
        vec!["static-baseline", "apply", "i", "--proof", "", "--consent"],
        vec!["static-baseline", "apply", "i", "--proof", "sensitive proof", "--consent"],
        vec!["static-baseline", "apply", "i", "--proof", oversize.as_str(), "--consent"],
        vec!["static-baseline", "plan", "sensitive path\n"],
        vec!["static-baseline", "restore"],
    ] {
        let out =
            Command::new(env!("CARGO_BIN_EXE_lwctl")).env("LIVEWALL_SOCKET", &socket).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(64));
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.is_empty());
        assert!(
            !stderr.contains("sensitive proof") && !stderr.contains("sensitive path") && !stderr.contains(&oversize)
        );
        assert!(matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));
    }
}

#[test]
fn invalid_filter_is_usage_error_and_offline_app_is_distinct() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("missing.sock");
    for (args, expected) in [
        (vec!["workshop", "search", "--sort", "nonexistent"], 64),
        (vec!["workshop", "search", "--page", "-1"], 64),
        (vec!["settings", "set", "{not-json"], 64),
        (vec!["apply", "--target", "space"], 64),
        (vec!["next", "--bezier", "bad"], 64),
        (vec!["playlist", "create", "Rain", "--interval-minutes", "0"], 64),
        (vec!["playlist", "update", "p", "--item", "a", "--clear-items"], 64),
        (vec!["playlist", "update", "p"], 64),
        (vec!["playlist", "create", "Rain", "--schedule", "unknown"], 64),
        (
            vec![
                "playlist",
                "create",
                "Rain",
                "--schedule",
                r#"{"kind":"daily","slots":[{"id":"a","start-minute":1,"item":"b"}]}"#,
            ],
            64,
        ),
        (vec!["playlist", "create", "Rain", "--schedule", r#"{"kind":"weekly","days":[null]}"#], 64),
        (vec!["playlist", "create", "Rain", "--hotkey", "ctrl+a+b"], 64),
        (vec!["playlist", "create", "Rain", "--duration", "NaN"], 64),
        (vec!["playlist", "update", "p", "--hotkey", "ctrl+1", "--clear-hotkey"], 64),
        (vec!["playlist", "update", "p", "--transition", "fade", "--clear-transition"], 64),
        (vec!["playlist", "assign", "p", "--target", "space"], 64),
        (vec!["playlist", "assign", "p", "--target", "space", "--target-id", "s", "--everywhere"], 64),
        (vec!["playlist", "unassign", "--target-id", "s"], 64),
        (vec!["apply-both", "i", "--target", "space"], 64),
        (vec!["apply-both", "i", "--target-id", "s"], 64),
        (vec!["apply-both", "i", "--target", "space", "--target-id", "s", "--everywhere"], 64),
        (vec!["apply-both", "i", "--time", "NaN"], 64),
        (vec!["apply-both", "i", "--time=-1.0"], 64),
        (vec!["apply-both", "i", "--time", "inf"], 64),
        (vec!["set-item", "i", "--volume", "NaN"], 64),
        (vec!["set-item", "i", "--speed", "inf"], 64),
        (vec!["set-geometry", "i", "--mode", "custom", "--zoom", "NaN"], 64),
        (vec!["workshop", "search", "rain"], 2),
    ] {
        let out =
            Command::new(env!("CARGO_BIN_EXE_lwctl")).env("LIVEWALL_SOCKET", &socket).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(expected));
        assert!(!out.stderr.is_empty());
    }
}

#[test]
fn cli_rejects_empty_malformed_incomplete_and_incompatible_replies() {
    let mut incomplete = proto::encode(&proto::Response::ok(json!({"paused":false})));
    assert_eq!(incomplete.pop(), Some(b'\n'));
    let cases = [
        (Vec::new(), "closed the connection"),
        (b"not-json\n".to_vec(), "malformed frame"),
        (incomplete, "incomplete response frame"),
        (proto::encode(&json!({"v":99,"status":"ok","data":null})), "unsupported response protocol version"),
        (proto::encode(&proto::Response::err(proto::ErrorCode::Locked, "test error")), "test error"),
    ];
    for (reply, expected) in cases {
        let (out, request) = fake_reply(&["--json", "status"], reply);
        assert_eq!(request, json!({"v":1,"cmd":"status"}));
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains(expected));
    }
}

#[test]
fn cli_accepts_valid_library_response_larger_than_request_frame_limit() {
    let title = "x".repeat(proto::MAX_LINE + 64);
    let response = proto::Response::ok(json!({"items":[{"title":title}]}));
    let wire = proto::encode(&response);
    assert!(wire.len() > proto::MAX_LINE);
    let (out, request) = fake_reply(&["--json", "library", "list"], wire);
    assert_eq!(request, json!({"v":1,"cmd":"library-list"}));
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(proto::decode_response(&out.stdout).unwrap(), response);
}
