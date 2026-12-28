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
fn invalid_filter_is_usage_error_and_offline_app_is_distinct() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("missing.sock");
    for (args, expected) in [
        (vec!["workshop", "search", "--sort", "nonexistent"], 64),
        (vec!["workshop", "search", "--page", "-1"], 64),
        (vec!["settings", "set", "{not-json"], 64),
        (vec!["apply", "--target", "space"], 64),
        (vec!["next", "--bezier", "bad"], 64),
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
