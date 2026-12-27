use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use livewall::proto::{self, ApplyTarget, Request, RequestEnvelope, Response, ResponseBody};
use serde_json::Value;

const POLL: Duration = Duration::from_millis(200);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(20);
const RESTORE_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_mins(2);
const OPTIMIZE_TIMEOUT: Duration = Duration::from_mins(2);
const SETTLE: Duration = Duration::from_secs(4);

static DESKTOP: Mutex<()> = Mutex::new(());

pub fn fixture(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/fixtures")
        .join(name);
    assert!(path.exists(), "{name} is missing; run `make fixtures`");
    return path;
}

fn send(socket: &Path, request: Request, timeout: Duration) -> Option<Response> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream
        .write_all(&proto::encode(&RequestEnvelope::new(request)))
        .ok()?;
    stream.flush().ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).ok()?;
    if line.is_empty() {
        return None;
    }
    return proto::decode_response(&line).ok();
}

fn wait_for_socket(socket: &Path, timeout: Duration) {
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
    data: PathBuf,
    child: RefCell<Option<Child>>,
}

impl Sandbox {
    /// The data folder lives under `target/tmp/e2e-data/<label>` and is wiped at the START of a
    /// run, never at the end: wallpapers applied during a test keep pointing at live files after
    /// the run, so a SIGKILL test cannot leave gray placeholders in Mission Control behind.
    pub fn new(label: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("livewall-e2e-{label}-"))
            .tempdir()
            .expect("tempdir");
        let data = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("e2e-data")
            .join(label);
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).expect("e2e data dir");
        return Self {
            dir,
            data,
            child: RefCell::new(None),
        };
    }

    fn socket(&self) -> PathBuf {
        return self.dir.path().join("control.sock");
    }

    pub fn launch(&self) {
        self.spawn(&mut Command::new(env!("CARGO_BIN_EXE_LiveWall")));
    }

    pub fn launch_off_desktop(&self) {
        self.spawn(Command::new(env!("CARGO_BIN_EXE_LiveWall")).env("LW_UI_NO_DESKTOP", "1"));
    }

    fn spawn(&self, command: &mut Command) {
        let child = command
            .env("LIVEWALL_DATA_DIR", &self.data)
            .env("LIVEWALL_SOCKET", self.socket())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn LiveWall");
        *self.child.borrow_mut() = Some(child);
        wait_for_socket(&self.socket(), LAUNCH_TIMEOUT);
    }

    pub fn kill9(&self) {
        if let Some(mut child) = self.child.borrow_mut().take() {
            unsafe { libc::kill(child.id().cast_signed(), libc::SIGKILL) };
            let _ = child.wait();
        }
    }

    pub fn quit(&self) {
        self.ok(Request::Quit);
        if let Some(mut child) = self.child.borrow_mut().take() {
            let _ = child.wait();
        }
    }

    pub fn ok(&self, request: Request) -> Value {
        let response = send(&self.socket(), request, REQUEST_TIMEOUT).expect("ipc request");
        return match response.body {
            ResponseBody::Ok { data } => data,
            ResponseBody::Err(body) => panic!("unexpected error {body:?}"),
        };
    }

    pub fn add(&self, path: &Path) -> String {
        let added = self.ok(Request::LibraryAdd {
            paths: vec![path.to_string_lossy().into_owned()],
            folder: None,
        });
        return added["results"][0]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{} was not added: {added}", path.display()))
            .to_string();
    }

    pub fn show(&self, path: &Path) {
        let id = self.add(path);
        self.ok(Request::Apply {
            item: Some(id),
            target: ApplyTarget::Default,
            transition: None,
        });
    }

    pub fn item(&self, id: &str) -> Value {
        let library = self.ok(Request::LibraryList);
        return library["items"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["id"] == id))
            .cloned()
            .unwrap_or_else(|| panic!("{id} is not in the library: {library}"));
    }

    pub fn current(&self) -> Value {
        return self.ok(Request::Status)["current"].clone();
    }

    pub fn await_takeover(&self) {
        let deadline = Instant::now() + TAKEOVER_TIMEOUT;
        loop {
            let report = self.ok(Request::Desktop);
            let taken = report["surfaces"].as_array().is_some_and(|surfaces| {
                !surfaces.is_empty()
                    && surfaces.iter().all(|surface| {
                        surface["state"] == "owned"
                            && surface["current"]
                                .as_str()
                                .is_some_and(|current| current.contains("Stills"))
                    })
            });
            if taken {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the desktop was not taken over: {report}"
            );
            std::thread::sleep(POLL);
        }
    }

    pub fn await_optimized(&self, id: &str) {
        let deadline = Instant::now() + OPTIMIZE_TIMEOUT;
        loop {
            let status = self.ok(Request::OptimizeStatus { id: id.to_string() });
            if status["state"] == "done" && self.item(id)["optimized"] == true {
                return;
            }
            assert!(
                status["state"] != "failed" && Instant::now() < deadline,
                "conversion did not finish: {status}"
            );
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.get_mut().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub struct Desktop {
    pictures: Vec<String>,
    _lock: MutexGuard<'static, ()>,
}

impl Desktop {
    pub fn capture() -> Self {
        let lock = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
        forget_choices();
        let pictures = current_pictures();
        assert!(!pictures.is_empty(), "cannot read the desktop picture");
        return Self {
            pictures,
            _lock: lock,
        };
    }

    pub fn assert_restored(&self) {
        await_pictures(&self.pictures);
        assert_eq!(
            current_pictures(),
            self.pictures,
            "the desktop picture was not restored"
        );
    }

    fn restore(&self) {
        if current_pictures() == self.pictures {
            return;
        }
        let count = osascript(&[
            "-e",
            "tell application \"System Events\" to count of desktops",
        ])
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

impl Drop for Desktop {
    fn drop(&mut self) {
        self.restore();
        forget_choices();
    }
}

const CHOICES: &str = "Library/Containers/com.apple.wallpaper.extension.image/Data/Library/Preferences/com.apple.wallpaper.extension.image";
const CHOICE_COPIES: &str =
    "Library/Containers/com.apple.wallpaper.extension.image/Data/Library/Caches";
const IMAGE_FILES: &str = "ChoiceRequests.ImageFiles";

fn forget_choices() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let domain = home.join(CHOICES);
    let Ok(output) = Command::new("defaults")
        .arg("export")
        .arg(&domain)
        .arg("-")
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let Ok(plist::Value::Dictionary(mut prefs)) =
        plist::Value::from_reader_xml(output.stdout.as_slice())
    else {
        return;
    };
    let Some(plist::Value::Array(entries)) = prefs.get(IMAGE_FILES).cloned() else {
        return;
    };
    let ours = Path::new(env!("CARGO_TARGET_TMPDIR")).join("e2e-data");
    let copies = home.join(CHOICE_COPIES);
    let (gone, kept): (Vec<_>, Vec<_>) = entries.into_iter().partition(|entry| {
        return choice_path(entry, "originalURL").is_some_and(|path| path.starts_with(&ours));
    });
    if gone.is_empty() {
        return;
    }
    for entry in &gone {
        if let Some(copy) =
            choice_path(entry, "copyURL").filter(|path| path.parent() == Some(copies.as_path()))
        {
            let _ = std::fs::remove_file(copy);
        }
    }
    prefs.insert(IMAGE_FILES.to_string(), plist::Value::Array(kept));
    let mut xml = Vec::new();
    if plist::Value::Dictionary(prefs)
        .to_writer_xml(&mut xml)
        .is_err()
    {
        return;
    }
    let Ok(mut child) = Command::new("defaults")
        .arg("import")
        .arg(&domain)
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()
    else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&xml);
    }
    let _ = child.wait();
}

fn choice_path(entry: &plist::Value, key: &str) -> Option<PathBuf> {
    let request = plist::Value::from_reader(std::io::Cursor::new(entry.as_data()?)).ok()?;
    let url = match request.as_dictionary()?.get(key)? {
        plist::Value::String(url) => url.clone(),
        plist::Value::Dictionary(url) => url.get("relative")?.as_string()?.to_string(),
        _ => return None,
    };
    return Some(PathBuf::from(percent_decode(url.strip_prefix("file://")?)));
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        if let Some(byte) = escaped {
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    return String::from_utf8_lossy(&out).into_owned();
}

fn current_pictures() -> Vec<String> {
    let output = osascript(&[
        "-e",
        "tell application \"System Events\" to get picture of every desktop",
    ]);
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    return trimmed
        .trim_matches('"')
        .split(", ")
        .map(|value| value.trim_matches('"').to_string())
        .collect();
}

fn await_pictures(expected: &[String]) {
    let deadline = Instant::now() + RESTORE_TIMEOUT;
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
    let output = Command::new("osascript")
        .args(args)
        .output()
        .expect("osascript");
    return String::from_utf8_lossy(&output.stdout).into_owned();
}
