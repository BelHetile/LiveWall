use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::process::{ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt};
use tokio::process::{ChildStderr, ChildStdout, Command};

static LIVE: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());
// output() is for short probes/install commands, not hours of progress logs.
const CAPTURE_LIMIT: usize = 8 * 1024 * 1024;
pub const PROGRESS_LINE_LIMIT: usize = 64 * 1024;
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

pub fn kill_all() {
    let pids: Vec<u32> = LIVE.lock().map_or_else(|_| Vec::new(), |guard| guard.iter().copied().collect());
    for pid in pids {
        signal_group(pid, libc::SIGKILL);
    }
}

fn signal_group(pid: u32, signal: i32) {
    if let Ok(group) = i32::try_from(pid)
        && group > 1
    {
        unsafe { libc::killpg(group, signal) };
    }
}

#[cfg(test)]
fn group_alive(pid: u32) -> bool {
    let Ok(group) = i32::try_from(pid) else {
        return false;
    };
    if group <= 1 {
        return false;
    }
    let result = unsafe { libc::killpg(group, 0) };
    return result == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
}

fn register(pid: u32) {
    if let Ok(mut guard) = LIVE.lock() {
        guard.insert(pid);
    }
}

fn deregister(pid: u32) {
    if let Ok(mut guard) = LIVE.lock() {
        guard.remove(&pid);
    }
}

pub struct Process {
    program: OsString,
    args: Vec<OsString>,
    envs: Vec<(OsString, OsString)>,
}

impl Process {
    pub fn new(program: impl Into<OsString>) -> Self {
        return Self { program: program.into(), args: Vec::new(), envs: Vec::new() };
    }

    pub fn arg(&mut self, arg: impl Into<OsString>) -> &mut Self {
        self.args.push(arg.into());
        return self;
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        for arg in args {
            self.args.push(arg.into());
        }
        return self;
    }

    pub fn env(&mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> &mut Self {
        self.envs.push((key.into(), value.into()));
        return self;
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        for (key, value) in &self.envs {
            command.env(key, value);
        }
        command.process_group(0);
        command.kill_on_drop(true);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        return command;
    }

    pub fn spawn_piped(&self) -> io::Result<Child> {
        let inner = self.command().spawn()?;
        return Ok(Child::adopt(inner));
    }

    pub async fn output(&self) -> io::Result<Output> {
        let mut child = self.spawn_piped()?;
        let pipes = (child.take_stdout(), child.take_stderr());
        // Keep the registered group owner alive until both pipes close, even
        // if its leader already exited. A cancelled output future then drops
        // Child, which kills the group and removes its registration. Do not
        // reap the leader before draining the pipes and risk a stale group ID.
        let (stdout, stderr) = tokio::try_join!(read_pipe(pipes.0, CAPTURE_LIMIT), read_pipe(pipes.1, CAPTURE_LIMIT))?;
        let status = child.wait().await?;
        return Ok(Output { status, stdout, stderr });
    }
}

async fn read_pipe(pipe: Option<impl AsyncRead + Unpin>, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let mut chunk = vec![0; 8192];
        loop {
            let count = pipe.read(&mut chunk).await?;
            if count == 0 {
                break;
            }
            if count > limit.saturating_sub(bytes.len()) {
                return Err(io::Error::other("the helper produced too much output"));
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
    }
    return Ok(bytes);
}

/// Drain oversized lines without parsing any truncated prefix as progress.
/// Unlike `AsyncBufReadExt::lines`, one hostile unterminated line cannot grow RAM.
pub async fn progress_line(reader: &mut (impl AsyncBufRead + Unpin), limit: usize) -> io::Result<Option<String>> {
    loop {
        let mut line = Vec::new();
        let mut oversized = false;
        loop {
            let chunk = reader.fill_buf().await?;
            let eof = chunk.is_empty();
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let length = newline.unwrap_or(chunk.len());
            if !oversized {
                if length > limit.saturating_sub(line.len()) {
                    oversized = true;
                    line.clear();
                } else {
                    line.extend_from_slice(&chunk[..length]);
                }
            }
            reader.consume(length + usize::from(newline.is_some()));
            if eof {
                return Ok((!oversized && !line.is_empty())
                    .then(|| String::from_utf8_lossy(&line).trim_end_matches('\r').to_string()));
            }
            if newline.is_some() {
                if !oversized {
                    return Ok(Some(String::from_utf8_lossy(&line).trim_end_matches('\r').to_string()));
                }
                break;
            }
        }
    }
}

// Check leader exit without reaping it. Its process-group ID is still reserved
// until wait() consumes the exit status, so escalation cannot signal a reused ID.
fn leader_exited(pid: u32) -> io::Result<bool> {
    let mut note = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    let result =
        unsafe { libc::waitid(libc::P_PID, pid, note.as_mut_ptr(), libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
    if result == 0 {
        let note = unsafe { note.assume_init() };
        return Ok(unsafe { note.si_pid() } != 0);
    }
    return Err(io::Error::last_os_error());
}

async fn wait_until_exited(pid: u32) -> io::Result<()> {
    loop {
        match leader_exited(pid) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub struct Child {
    inner: tokio::process::Child,
    pid: u32,
    alive: bool,
}

impl Child {
    fn adopt(inner: tokio::process::Child) -> Self {
        let pid = inner.id().unwrap_or(0);
        register(pid);
        return Self { inner, pid, alive: true };
    }

    #[cfg(test)]
    fn pid(&self) -> u32 {
        return self.pid;
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        return self.inner.stdout.take();
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        return self.inner.stderr.take();
    }

    fn terminate(&self) {
        signal_group(self.pid, libc::SIGTERM);
    }

    fn kill(&self) {
        signal_group(self.pid, libc::SIGKILL);
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.inner.wait().await?;
        self.finish();
        return Ok(status);
    }

    pub async fn cancel(&mut self, escalation: Duration) -> io::Result<ExitStatus> {
        if !self.alive {
            return self.inner.wait().await;
        }
        self.terminate();
        // A cooperative leader can exit while a descendant ignores TERM and
        // keeps pipes open. Kill the group before the leader is reaped, even
        // if the leader exited early; never signal a group that was reaped.
        if let Ok(Err(error)) = tokio::time::timeout(escalation, wait_until_exited(self.pid)).await {
            if error.raw_os_error() == Some(libc::ECHILD) {
                self.finish();
                return self.inner.wait().await;
            }
            return Err(error);
        }
        self.kill();
        let status = self.inner.wait().await?;
        self.finish();
        return Ok(status);
    }

    fn finish(&mut self) {
        if self.alive {
            self.alive = false;
            deregister(self.pid);
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.alive {
            signal_group(self.pid, libc::SIGKILL);
            deregister(self.pid);
            self.alive = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn stub(script: &str) -> Process {
        let mut process = Process::new("/bin/sh");
        process.arg("-c").arg(script);
        return process;
    }

    // The stubs start their last program before they report: one that is just being started when the group is killed
    // would outlive it. A dropped child is only collected when another one ends, so there is one in every turn.
    async fn wait_gone(pid: u32) {
        for _ in 0..200 {
            if !group_alive(pid) {
                return;
            }
            let _ = Command::new("/usr/bin/true").status().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn await_marker(path: &std::path::Path) {
        for _ in 0..500 {
            if path.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("stub never installed its TERM trap");
    }

    #[tokio::test]
    async fn cancel_escalates_when_term_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("ready");
        let script = format!("trap \"\" TERM; sleep 30 & : > '{}'; wait", marker.display());
        let mut child = stub(&script).spawn_piped().expect("spawn");
        let pid = child.pid();
        assert!(pid > 1);
        await_marker(&marker).await;
        let started = Instant::now();
        child.cancel(Duration::from_millis(300)).await.expect("cancel");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(250), "escalation delay was skipped: {elapsed:?}");
        assert!(elapsed < Duration::from_secs(5), "cancel took too long: {elapsed:?}");
        wait_gone(pid).await;
        assert!(!group_alive(pid), "process group survived the kill");
    }

    #[tokio::test]
    async fn cancel_is_prompt_when_term_is_honoured() {
        let mut child = stub("sleep 30").spawn_piped().expect("spawn");
        let pid = child.pid();
        let started = Instant::now();
        child.cancel(Duration::from_secs(5)).await.expect("cancel");
        assert!(started.elapsed() < Duration::from_secs(2), "did not exit on SIGTERM");
        wait_gone(pid).await;
        assert!(!group_alive(pid), "process group survived the kill");
    }

    #[tokio::test]
    async fn wait_reaps_without_killing_an_unrelated_group() {
        let mut child = stub("exit 0").spawn_piped().expect("spawn");
        let pid = child.pid();
        let status = child.wait().await.expect("wait");
        assert!(status.success());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!group_alive(pid));
    }

    #[tokio::test]
    async fn cancelling_output_reaps_its_group_registration_and_descendants() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("pid");
        let mut process = stub("sleep 30 & printf '%s' \"$$\" > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; wait");
        process.arg("stub").arg(marker.as_os_str().to_owned());
        let child = tokio::spawn(async move { process.output().await });
        await_marker(&marker).await;
        let pid: u32 = std::fs::read_to_string(&marker).expect("pid").parse().expect("number");
        assert!(LIVE.lock().unwrap().contains(&pid));
        child.abort();
        assert!(child.await.unwrap_err().is_cancelled());
        assert!(!LIVE.lock().unwrap().contains(&pid));
        wait_gone(pid).await;
        assert!(!group_alive(pid), "cancelled output left a process group alive");
    }

    #[tokio::test]
    async fn capture_and_progress_lines_are_bounded_without_truncating_valid_output() {
        assert_eq!(read_pipe(Some(&b"1234"[..]), 4).await.unwrap(), b"1234");
        assert!(read_pipe(Some(&b"12345"[..]), 4).await.is_err());
        let mut reader = tokio::io::BufReader::with_capacity(3, &b"abcde\nokay\r\n\nlast"[..]);
        assert_eq!(progress_line(&mut reader, 5).await.unwrap().as_deref(), Some("abcde"));
        assert_eq!(progress_line(&mut reader, 5).await.unwrap().as_deref(), Some("okay"));
        assert_eq!(progress_line(&mut reader, 5).await.unwrap().as_deref(), Some(""));
        assert_eq!(progress_line(&mut reader, 5).await.unwrap().as_deref(), Some("last"));
        assert_eq!(progress_line(&mut reader, 5).await.unwrap(), None);
        let mut reader = tokio::io::BufReader::with_capacity(2, &b"too-long\nLW\ntoo-long-at-eof"[..]);
        assert_eq!(progress_line(&mut reader, 3).await.unwrap().as_deref(), Some("LW"));
        assert_eq!(progress_line(&mut reader, 3).await.unwrap(), None);
    }

    #[tokio::test]
    async fn cancel_kills_descendant_even_when_leader_exits_on_term() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("child-ready");
        let mut process =
            stub("trap 'exit 0' TERM; /bin/sh -c 'trap \"\" TERM; sleep 30 & : > \"$1\"; wait' child \"$1\" & wait");
        process.arg("parent").arg(marker.as_os_str().to_owned());
        let mut child = process.spawn_piped().expect("spawn");
        let pid = child.pid();
        await_marker(&marker).await;
        child.cancel(Duration::from_secs(2)).await.expect("cancel");
        assert!(!LIVE.lock().unwrap().contains(&pid));
        wait_gone(pid).await;
        assert!(!group_alive(pid), "TERM-ignoring descendant survived");
    }

    #[tokio::test]
    async fn output_captures_stdout() {
        let mut process = Process::new("/bin/echo");
        process.arg("hello");
        let output = process.output().await.expect("output");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }
}
