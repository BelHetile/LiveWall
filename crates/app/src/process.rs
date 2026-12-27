use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::process::{ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{ChildStderr, ChildStdout, Command};

static LIVE: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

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
        let (stdout, stderr) = tokio::try_join!(read_pipe(pipes.0), read_pipe(pipes.1))?;
        let status = child.wait().await?;
        return Ok(Output { status, stdout, stderr });
    }
}

async fn read_pipe(pipe: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        pipe.read_to_end(&mut bytes).await?;
    }
    return Ok(bytes);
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
        self.terminate();
        if let Ok(result) = tokio::time::timeout(escalation, self.inner.wait()).await {
            let status = result?;
            self.finish();
            return Ok(status);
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

    async fn wait_gone(pid: u32) {
        for _ in 0..100 {
            if !group_alive(pid) {
                return;
            }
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
        let script = format!("trap \"\" TERM; : > '{}'; sleep 30", marker.display());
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
        let mut process = stub("printf '%s' \"$$\" > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; sleep 30 & wait");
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
    async fn output_captures_stdout() {
        let mut process = Process::new("/bin/echo");
        process.arg("hello");
        let output = process.output().await.expect("output");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }
}
