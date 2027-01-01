use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::app::Event;

use super::{Backoff, Inbox, MediaFeed, backoff_plan, lock};

pub(super) const MAX_RESTARTS: u32 = 3;
pub(super) const HEALTHY_RUN: Duration = Duration::from_mins(1);

const WRAPPER: &str = r#"
child=""
cleanup() {
  if [ -n "$child" ]; then
    kill -TERM "$child" 2>/dev/null
    sleep 0.2
    kill -KILL "$child" 2>/dev/null
    wait "$child" 2>/dev/null
  fi
  exit 0
}
trap cleanup TERM INT HUP
exec 3>&1
exec 1>/dev/null 2>/dev/null
"$@" >&3 2>/dev/null &
child=$!
exec 3>&-
while IFS= read -r _; do :; done
cleanup
"#;

impl MediaFeed {
    fn adapter_command() -> Option<Command> {
        if cfg!(test)
            && let Some(fake) = std::env::var_os("LIVEWALL_MEDIA_FAKE")
        {
            let mut command = Command::new("/bin/sh");
            command
                .arg("-c")
                .arg(WRAPPER)
                .arg("livewall-media")
                .arg("/usr/bin/perl")
                .arg(fake);
            command.process_group(0);
            return Some(command);
        }
        let (script, framework) = adapter_paths()?;
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(WRAPPER)
            .arg("livewall-media")
            .arg("/usr/bin/perl")
            .arg(script)
            .arg(framework)
            .arg("stream")
            .arg("--no-diff")
            .arg("--debounce=200")
            .arg("--micros");
        command.process_group(0);
        return Some(command);
    }

    pub(super) fn start_child(&mut self) {
        self.next_restart = None;
        let Some(mut command) = Self::adapter_command() else {
            tracing::warn!("media adapter files are missing");
            self.gave_up = true;
            return;
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                tracing::debug!(%error, "cannot start media adapter");
                self.child_failed(Instant::now());
                return;
            }
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            self.child_failed(Instant::now());
            return;
        };
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        self.inbox = Arc::clone(&inbox);
        let reader = std::thread::Builder::new()
            .name("media-adapter".to_string())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    let trimmed = line.trim();
                    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    let post = {
                        let mut inbox = lock(&inbox);
                        inbox.line = Some(value);
                        let post = !inbox.posted;
                        inbox.posted = true;
                        post
                    };
                    if post {
                        crate::app::post(Event::MediaTick);
                    }
                }
                let post = {
                    let mut inbox = lock(&inbox);
                    inbox.ended = true;
                    let post = !inbox.posted;
                    inbox.posted = true;
                    post
                };
                if post {
                    crate::app::post(Event::MediaTick);
                }
            });
        if let Ok(handle) = reader {
            self.reader = Some(handle);
        } else {
            let _ = child.kill();
            let _ = child.wait();
            self.child_failed(Instant::now());
            return;
        }
        self.child = Some(child);
        self.started = Some(Instant::now());
    }

    pub(super) fn child_failed(&mut self, now: Instant) {
        match backoff_plan(self.restarts) {
            Backoff::Restart(delay) => {
                self.restarts += 1;
                self.next_restart = Some(now + delay);
            }
            Backoff::GiveUp => {
                self.gave_up = true;
                self.next_restart = None;
                self.clear_track();
                tracing::warn!(
                    restarts = MAX_RESTARTS,
                    "media adapter stopped repeatedly; giving up"
                );
            }
        }
    }

    pub(super) fn stop_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            if let Ok(pid) = i32::try_from(child.id()) {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let mut inbox = lock(&self.inbox);
        inbox.line = None;
        inbox.ended = false;
        inbox.posted = false;
    }
}

fn adapter_paths() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok();
    if let Some(resources) = exe
        .as_ref()
        .and_then(|exe| exe.parent())
        .and_then(|macos| macos.parent())
        .map(|contents| contents.join("Resources"))
    {
        let script = resources.join("mediaremote-adapter.pl");
        let framework = resources.join("MediaRemoteAdapter.framework");
        if script.is_file() && framework.is_dir() {
            return Some((script, framework));
        }
    }
    if !cfg!(debug_assertions) {
        return None;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = root.join("vendor/mediaremote-adapter/bin/mediaremote-adapter.pl");
    let framework = root.join("build/MediaRemoteAdapter.framework");
    if script.is_file() && framework.is_dir() {
        return Some((script, framework));
    }
    return None;
}
