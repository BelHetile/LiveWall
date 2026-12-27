//! Exercise the real CLI against a disposable Unix socket, never the running user's app.
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[test]
fn search_options_reach_ipc_and_the_result_reaches_stdout() {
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
        connection.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = String::new();
        BufReader::new(&connection).read_line(&mut request).unwrap();
        let wire: Value = serde_json::from_str(&request).expect("JSON request");
        writeln!(connection, "{}", json!({"v":1,"status":"ok","data":{"page":2,"entries":[]}})).unwrap();
        wire
    });
    let out = Command::new(env!("CARGO_BIN_EXE_lwctl"))
        .env("LIVEWALL_SOCKET", &socket)
        .args([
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
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        server.join().unwrap(),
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
        (vec!["workshop", "search", "rain"], 2),
    ] {
        let out =
            Command::new(env!("CARGO_BIN_EXE_lwctl")).env("LIVEWALL_SOCKET", &socket).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(expected));
        assert!(!out.stderr.is_empty());
    }
}
