#![allow(dead_code)]

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use livewall::proto::{self, Request, RequestEnvelope, Response, ResponseBody};
use serde_json::Value;

pub const POLL: Duration = Duration::from_millis(200);
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
pub const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(20);
pub const RESTORE_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_mins(2);
const SETTLE: Duration = Duration::from_secs(4);
const REAP_TIMEOUT: Duration = Duration::from_mins(1);

pub fn send(socket: &Path, request: Request, timeout: Duration) -> Option<Response> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.write_all(&proto::encode(&RequestEnvelope::new(request))).ok()?;
    stream.flush().ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).ok()?;
    if line.is_empty() {
        return None;
    }
    return proto::decode_response(&line).ok();
}

pub fn wait_for_socket(socket: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if UnixStream::connect(socket).is_ok() {
            return;
        }
        std::thread::sleep(POLL);
    }
    panic!("LiveWall socket did not appear at {}", socket.display());
}

pub struct Sandbox {
    dir: tempfile::TempDir,
    child: RefCell<Option<Child>>,
}

impl Sandbox {
    pub fn new(label: &str) -> Self {
        let dir =
            tempfile::Builder::new().prefix(&format!("livewall-e2e-{label}-")).tempdir_in("/tmp").expect("tempdir");
        return Self { dir, child: RefCell::new(None) };
    }

    pub fn path(&self) -> &Path {
        return self.dir.path();
    }

    pub fn data_dir(&self) -> PathBuf {
        return self.dir.path().join("data");
    }

    pub fn socket(&self) -> PathBuf {
        return self.dir.path().join("control.sock");
    }

    pub fn launch(&self) {
        self.launch_with(&[]);
    }

    pub fn launch_unlocked(&self) {
        self.launch_with(&[("LIVEWALL_TEST_UNLOCKED", "1")]);
    }

    /// Opt in only for new no-playback conversion/bulk-move fixtures; do
    /// not inherit startup UI, default shortcuts or automatic media work.
    pub fn prepare_no_playback_profile(&self) {
        use std::os::unix::fs::OpenOptionsExt;

        assert!(self.child.borrow().is_none());
        let data = self.data_dir();
        std::fs::create_dir_all(&data).unwrap();
        assert!(data.canonicalize().unwrap().starts_with(self.path().canonicalize().unwrap()));
        // Settings-only state is not evidence of a fresh ordinary profile.
        // Seed an explicit empty v1 manifest in this new disposable root.
        let mut manifest = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(data.join("library.json"))
            .expect("new disposable library");
        manifest.write_all(b"{\"v\":1,\"items\":[],\"folders\":[],\"placement\":{}}\n").unwrap();
        drop(manifest);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(data.join("settings.json"))
            .expect("new disposable settings");
        let value = serde_json::json!({
            "open_library_at_launch":false,"dock_icon":false,"auto_rotate":false,"optimize_on_import":false,
            "copy_added_files":true,"muted":true,"scenes":{"listen":false},
            "hotkeys":{"next":null,"previous":null,"pause":null,"mute":null,"random":null,
                       "volume_up":null,"volume_down":null,"lock":null}
        });
        serde_json::to_writer(&mut file, &value).unwrap();
        file.write_all(b"\n").unwrap();
    }

    pub fn launch_save_faults(&self) {
        // The fault hook requires the explicit control root to be beneath
        // this process's temporary directory. Give only this child our
        // already-created private fixture root, never the user's TMPDIR.
        let temp = self.path().to_str().unwrap();
        self.launch_with(&[("LIVEWALL_TEST_SAVE_FAULTS", "1"), ("TMPDIR", temp)]);
    }

    /// Reopen only an explicitly disposable fixture with both existing
    /// test-support hooks. Neither flag is inherited by ordinary app startup.
    pub fn launch_unlocked_save_faults(&self) {
        let temp = self.path().to_str().unwrap();
        self.launch_with(&[("LIVEWALL_TEST_UNLOCKED", "1"), ("LIVEWALL_TEST_SAVE_FAULTS", "1"), ("TMPDIR", temp)]);
    }

    pub fn launch_control_alias(&self, data: &Path) {
        // Only an already created, canonical synthetic root within this fixture.
        assert!(data.canonicalize().unwrap().starts_with(self.path().canonicalize().unwrap()));
        self.launch_data_with(data, &[]);
    }

    fn launch_with(&self, extra: &[(&str, &str)]) {
        self.launch_data_with(&self.data_dir(), extra);
    }

    fn launch_data_with(&self, data: &Path, extra: &[(&str, &str)]) {
        std::fs::create_dir_all(data).expect("data dir");
        assert!(data.canonicalize().unwrap().starts_with(self.path().canonicalize().unwrap()));
        let child = Command::new(env!("CARGO_BIN_EXE_LiveWall"))
            .env("LIVEWALL_DATA_DIR", data)
            .env("LIVEWALL_SOCKET", self.socket())
            .env_remove("LIVEWALL_TEST_UNLOCKED")
            .env_remove("LIVEWALL_TEST_SAVE_FAULTS")
            .envs(extra.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::options().create(true).append(true).open(self.log()).expect("log"))
            .spawn()
            .expect("spawn LiveWall");
        *self.child.borrow_mut() = Some(child);
        wait_for_socket(&self.socket(), LAUNCH_TIMEOUT);
    }

    fn log(&self) -> PathBuf {
        return self.path().join("stderr.txt");
    }

    pub fn reap(&self) {
        if let Some(mut child) = self.child.borrow_mut().take() {
            let quit = ends(&mut child);
            if !quit {
                self.explain(child.id());
                let _ = child.kill();
                await_end(child);
            }
            assert!(quit, "LiveWall did not quit in {} s", REAP_TIMEOUT.as_secs());
        }
    }

    pub fn kill9(&self) {
        if let Some(child) = self.child.borrow_mut().take() {
            unsafe { libc::kill(child.id().cast_signed(), libc::SIGKILL) };
            await_end(child);
        }
    }

    /// What a failed suite leaves behind for the log on GitHub.
    fn explain(&self, pid: u32) {
        let pid = pid.to_string();
        let text = |program: &str, args: &[&str]| {
            let output = Command::new(program).args(args).output();
            output.map_or_else(|error| error.to_string(), |output| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        let end = |text: &str, count: usize| {
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(count)..].join("\n")
        };
        eprintln!("--- {}", text("ps", &["-o", "pid,stat,wchan,etime,time,command", "-p", &pid]).trim());
        let calls = text("sample", &[&pid, "1", "-mayDie"]);
        eprintln!("--- {}", calls.lines().take(150).collect::<Vec<_>>().join("\n"));
        let log = std::fs::read_to_string(self.log()).unwrap_or_default();
        eprintln!("--- the end of its messages:\n{}", end(&log, 40));
    }

    pub fn quit(&self) {
        let _ = self.request(Request::Quit);
        self.reap();
    }

    pub fn ok(&self, request: Request) -> Value {
        let response = self.request(request);
        return match response.body {
            ResponseBody::Ok { data } => data,
            ResponseBody::Err(body) => panic!("unexpected error {body:?}"),
        };
    }

    pub fn request(&self, request: Request) -> Response {
        return self.request_opt(request).expect("ipc request");
    }

    pub fn request_opt(&self, request: Request) -> Option<Response> {
        return send(&self.socket(), request, REQUEST_TIMEOUT);
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.get_mut().take() {
            if std::thread::panicking() {
                self.explain(child.id());
            }
            let _ = child.kill();
            await_end(child);
        }
    }
}

// After SIGKILL. A process that hangs in a driver of macOS outlives even that, and it must not hold the whole run.
fn await_end(mut child: Child) {
    if ends(&mut child) {
        return;
    }
    let message = format!(
        "LiveWall {} cannot even be killed, so it hangs in a driver of macOS. The one for videos does that now and then \
         on the virtual Macs of GitHub: start the job again.",
        child.id()
    );
    assert!(std::thread::panicking(), "{message}");
    eprintln!("{message}");
}

fn ends(child: &mut Child) -> bool {
    let deadline = Instant::now() + REAP_TIMEOUT;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    return true;
}

pub struct Guard {
    pub pictures: Vec<String>,
}

impl Guard {
    pub fn capture() -> Self {
        return Self { pictures: current_pictures() };
    }

    fn restore(&self) {
        if self.pictures.is_empty() {
            return;
        }
        let count = osascript(&["-e", "tell application \"System Events\" to count of desktops"])
            .trim()
            .parse::<usize>()
            .unwrap_or(self.pictures.len());
        let fallback = &self.pictures[0];
        for index in 1..=count.max(1) {
            let picture = self.pictures.get(index - 1).unwrap_or(fallback);
            let script = format!(
                "tell application \"System Events\" to set picture of desktop {index} to \"{}\"",
                escape(picture)
            );
            let _ = osascript(&["-e", &script]);
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.restore();
    }
}

pub fn current_pictures() -> Vec<String> {
    let output = osascript(&["-e", "tell application \"System Events\" to get picture of every desktop"]);
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    return trimmed.trim_matches('"').split(", ").map(|value| value.trim_matches('"').to_string()).collect();
}

pub fn await_pictures(expected: &[String], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut stable_since: Option<Instant> = None;
    while Instant::now() < deadline {
        if current_pictures() == expected {
            let since = *stable_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= SETTLE {
                return;
            }
        } else {
            stable_since = None;
        }
        std::thread::sleep(POLL);
    }
}

fn escape(value: &str) -> String {
    return value.replace('\\', "\\\\").replace('"', "\\\"");
}

fn osascript(args: &[&str]) -> String {
    let output = Command::new("osascript").args(args).output().expect("osascript");
    return String::from_utf8_lossy(&output.stdout).into_owned();
}

pub const PNG: [u8; 116] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x08, 0x00, 0x00, 0x00, 0x08, 0x08, 0x00, 0x00, 0x00, 0x00, 0xe1, 0x64, 0xe1, 0x57, 0x00, 0x00, 0x00, 0x3b, 0x49,
    0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60, 0x50, 0x70, 0x48, 0x68, 0x58, 0x70, 0xe0, 0x01, 0x03, 0x87, 0x86, 0x47,
    0x46, 0xc7, 0x8a, 0x13, 0x2f, 0x18, 0x04, 0x0c, 0x02, 0x0a, 0x26, 0x6c, 0xb8, 0xf0, 0x81, 0x41, 0xc2, 0x22, 0xa2,
    0x62, 0xc6, 0x8e, 0x1b, 0x3f, 0xe0, 0x4a, 0x18, 0xa0, 0x4a, 0x38, 0x18, 0xa0, 0x4a, 0x04, 0x18, 0xa0, 0x4a, 0x24,
    0x00, 0x2a, 0x04, 0x1f, 0x01, 0xf3, 0x86, 0xe3, 0xff, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
    0x60, 0x82,
];

impl Sandbox {
    pub fn write_png(&self) -> PathBuf {
        return self.write_png_named("icon.png");
    }

    pub fn write_png_named(&self, name: &str) -> PathBuf {
        let path = self.path().join(name);
        std::fs::write(&path, PNG).expect("write png");
        return path;
    }
}
