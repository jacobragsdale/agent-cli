//! Child processes (`az`, `kubectl`, `kubelogin`), bounded by the deadline.
//!
//! Ported from az-tui's `run_until`. stdin is null, so nothing can wait on a
//! prompt; both pipes are drained on their own threads, so a child that fills
//! one never blocks; and the child leads its own process group, so the kill at
//! the deadline also takes down a credential plugin it started, such as a
//! kubelogin sitting on a device-code prompt. The terminal's SIGINT does not
//! reach that group, so a signal to agent-cli kills it too ([`crate::on_stop`]).

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::ctx::{Ctx, Op};
use crate::error::Failure;

/// How a finished child exited, and both of its pipes whole.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `command` to completion, or kills its process group at `deadline`.
///
/// A program that is not there is exit 3 ("not installed or not on PATH"), and
/// one still running at the deadline is exit 124.
pub fn run_until(mut command: Command, deadline: Instant) -> Result<Output> {
    let program = command.get_program().to_string_lossy().into_owned();
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    found(&mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| -> anyhow::Error {
            if error.kind() == std::io::ErrorKind::NotFound {
                Failure::setup(format!("{program} is not installed or not on PATH"))
                    .hint(format!("install {program}, or put it on PATH"))
                    .into()
            } else {
                anyhow::Error::new(error).context(format!("{program} could not be started"))
            }
        })?;
    let leader = child.id();
    let _stop = crate::stop::on_stop(format!("{program} (pid {leader})"), move || {
        kill_group(leader);
    });
    let over = Arc::new(AtomicBool::new(false));
    let stdout = drain(child.stdout.take(), &over);
    let stderr = drain(child.stderr.take(), &over);
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .with_context(|| format!("{program} could not be waited for"))?
        {
            break status;
        }
        if over.load(Ordering::Relaxed) {
            kill_group(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return Err(too_much(&program));
        }
        if Instant::now() >= deadline {
            kill_group(child.id());
            let _ = child.kill();
            let _ = child.wait();
            // The drains are not joined: a grandchild that left the group
            // still holds the pipes open for as long as it runs, which is the
            // very wait the deadline is for.
            // ponytail: the group kill misses a grandchild that started its own
            // session, and Windows has no group here; a job object if that shows.
            return Err(Failure::timed_out(format!(
                "{program} was still running at the deadline and was stopped"
            ))
            .hint(format!(
                "run it again with a larger --timeout, or run {program} by hand to see what it waits for"
            ))
            .into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    // What the child left running in its group (`cmd &`) holds the pipes
    // open for as long as it runs; the child is done, so that goes too, but
    // only then: a clean exit closes them, and costs no `kill` process.
    let out_text = stdout.recv_timeout(LINGER).ok();
    let err_text = stderr.recv_timeout(LINGER).ok();
    // The cut pipe can end the child (SIGPIPE) before the loop saw it.
    if over.load(Ordering::Acquire) {
        kill_group(child.id());
        return Err(too_much(&program));
    }
    if out_text.is_none() || err_text.is_none() {
        kill_group(child.id());
    }
    // A grandchild that left the group may hold a pipe past the kill: what
    // it printed is waited for no longer than the deadline.
    let rest = |pipe: &Receiver<String>| {
        pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_default()
    };
    let stdout = out_text.unwrap_or_else(|| rest(&stdout));
    let stderr = err_text.unwrap_or_else(|| rest(&stderr));
    if over.load(Ordering::Acquire) {
        return Err(too_much(&program));
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn too_much(program: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{program} printed more than {} MiB and was stopped",
        PIPE_LIMIT >> 20
    )
}

/// Kills the process group the child leads (it was started as its leader).
fn kill_group(leader: u32) {
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{leader}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(not(unix))]
    let _ = leader;
}

/// Windows installs `az` as `az.cmd`, and `Command` tries a bare name only
/// with `.exe`, so it is looked up as a shell would: each directory of the
/// PATH the child gets, `.exe` before `.bat` and `.cmd`.
#[cfg(windows)]
fn found(command: &mut Command) {
    let program = std::path::Path::new(command.get_program());
    if program.extension().is_some() || program.components().count() > 1 {
        return;
    }
    let path = command
        .get_envs()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map_or_else(
            || std::env::var_os("PATH"),
            |(_, value)| value.map(ToOwned::to_owned),
        )
        .unwrap_or_default();
    let Some(script) = std::env::split_paths(&path)
        .flat_map(|dir| ["exe", "bat", "cmd"].map(|ext| dir.join(program).with_extension(ext)))
        .find(|candidate| candidate.is_file())
        .filter(|candidate| candidate.extension() != Some("exe".as_ref()))
    else {
        return;
    };
    let mut wrapped = Command::new(script);
    wrapped.args(command.get_args());
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => wrapped.env(key, value),
            None => wrapped.env_remove(key),
        };
    }
    if let Some(dir) = command.get_current_dir() {
        wrapped.current_dir(dir);
    }
    *command = wrapped;
}

/// The most one pipe is read: as much as an HTTP body may be. A child that
/// prints more is stopped rather than filling memory.
const PIPE_LIMIT: usize = 64 << 20;
/// How long a finished child's pipes may stay open before what it left
/// running in its group is killed.
const LINGER: Duration = Duration::from_millis(100);

/// Reads one pipe to its end (or [`PIPE_LIMIT`], raising `over`) on a
/// thread of its own; the text arrives on the receiver when it closes.
fn drain(pipe: Option<impl Read + Send + 'static>, over: &Arc<AtomicBool>) -> Receiver<String> {
    let (done, text) = mpsc::channel();
    let over = Arc::clone(over);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(PIPE_LIMIT as u64 + 1).read_to_end(&mut bytes);
        }
        if bytes.len() > PIPE_LIMIT {
            over.store(true, Ordering::Release);
            return;
        }
        let _ = done.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    text
}

/// A child process is an op: `ctx.read(Command::new("kubectl")...)` for a
/// look, `ctx.write(effect, ...)` for a change. It cannot tell which it is, so
/// the handler's choice of door is the declaration.
impl Op for Command {
    type Output = Output;

    fn plan(&self) -> Value {
        let argv: Vec<String> = std::iter::once(self.get_program())
            .chain(self.get_args())
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        json!({ "run": argv })
    }

    fn perform(self, ctx: &Ctx) -> Result<Output> {
        crate::ctx::Meter::count(&ctx.meter.processes, 1);
        run_until(self, ctx.deadline())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Exit, describe};

    #[cfg(windows)]
    #[test]
    fn a_bare_name_runs_a_cmd_script_on_the_path_the_child_gets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("agent-cli-fake-az.cmd"), "@echo %1\r\n").unwrap();
        let mut command = Command::new("agent-cli-fake-az");
        command.arg("account").env("PATH", dir.path());
        let output = run_until(command, Instant::now() + Duration::from_secs(10)).unwrap();
        assert_eq!(output.stdout.trim(), "account");
    }

    #[test]
    fn a_finished_child_hands_back_its_status_and_both_pipes() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo out; echo err >&2; exit 3"]);
        let output = run_until(command, Instant::now() + Duration::from_secs(10)).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(
            (output.stdout.as_str(), output.stderr.as_str()),
            ("out\n", "err\n")
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_child_that_leaves_a_process_behind_returns_when_it_does() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf secret; (sleep 15 &)"]);
        let started = Instant::now();
        let output = run_until(command, Instant::now() + Duration::from_secs(10)).unwrap();
        assert_eq!(output.stdout, "secret");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_child_that_prints_without_end_is_stopped_at_the_limit() {
        let mut command = Command::new("sh");
        command.args(["-c", "exec yes agent-cli"]);
        let started = Instant::now();
        let Err(error) = run_until(command, Instant::now() + Duration::from_secs(60)) else {
            panic!("64 MiB and more came back whole");
        };
        assert!(
            error.to_string().contains("printed more than 64 MiB"),
            "{error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_missing_program_is_needs_setup() {
        let error = run_until(
            Command::new("agent-cli-no-such-program"),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap_err();
        let (exit, message, _) = describe(&error);
        assert_eq!(exit, Exit::Setup);
        assert_eq!(
            message,
            "agent-cli-no-such-program is not installed or not on PATH"
        );
    }

    #[test]
    fn the_deadline_kills_the_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let mut command = Command::new("sh");
        // The grandchild writes its pid and outlives the shell unless the
        // group is killed.
        command.args([
            "-c",
            &format!("sleep 30 & echo $! > {}; wait", pid_file.display()),
        ]);
        let started = Instant::now();
        let error = run_until(command, Instant::now() + Duration::from_millis(300)).unwrap_err();
        assert_eq!(describe(&error).0, Exit::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .to_owned();
        let gone = (0..100).any(|_| {
            let alive = Command::new("kill")
                .args(["-0", &pid])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            // A killed child can linger as a zombie until it is reaped.
            let zombie = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim().starts_with('Z'));
            if alive && !zombie {
                thread::sleep(Duration::from_millis(20));
            }
            !alive || zombie
        });
        assert!(gone, "the grandchild {pid} survived the deadline");
    }

    #[test]
    fn a_plan_is_the_argv() {
        let mut command = Command::new("kubectl");
        command.args(["delete", "pod", "api-1"]);
        assert_eq!(
            command.plan(),
            json!({"run": ["kubectl", "delete", "pod", "api-1"]})
        );
    }
}
