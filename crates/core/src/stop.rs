//! What a signal stops. SIGINT, SIGTERM or SIGHUP (an agent harness giving
//! up, a closed terminal) would otherwise end the process and leave its work
//! running elsewhere: a child in a process group of its own, which the
//! terminal's SIGINT never reaches, or a statement on a busy database, which
//! carries on after its client is gone. So whatever outlives the process
//! registers how to stop it ([`on_stop`]), and the first signal runs every
//! such stop at once, waits for them at most [`GRACE`], says on stderr what
//! it stopped and exits 128 + the signal. A harness that gives up often
//! sends two at once (SIGTERM then SIGHUP), and exiting on the second would
//! cut a database's break off halfway, so further signals are ignored while
//! the stops run; only a SIGINT more than [`FORCE_AFTER`] after the first (a
//! person pressing Ctrl-C again) exits at once. A parent that dies without
//! signalling (killed, crashed) counts as a hangup ([`watch_parent`]).
// ponytail: no handler on Windows (signal-hook's iterator is Unix-only), so
// what only the handler calls is unused there; Ctrl-C reaches the children
// anyway. A console handler (the ctrlc crate) if a stop matters there.
#![cfg_attr(not(unix), allow(dead_code))]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

type Stop = Box<dyn FnOnce() + Send>;

/// How long the stops get before the process exits anyway: an Oracle break
/// over a slow VPN, and its reset, take seconds.
const GRACE: Duration = Duration::from_secs(8);

/// How long after the first signal a second SIGINT means "now".
const FORCE_AFTER: Duration = Duration::from_secs(1);

/// How often the parent is looked for.
const PARENT_POLL: Duration = Duration::from_millis(250);

static STOPS: Mutex<BTreeMap<u64, (String, Stop)>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);
/// When the stops began, by a signal or the parent's death.
static BEGAN: OnceLock<Instant> = OnceLock::new();

fn stops() -> MutexGuard<'static, BTreeMap<u64, (String, Stop)>> {
    STOPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Work a signal must stop, registered until this is dropped (the work
/// ended by itself).
#[must_use = "dropping it unregisters the stop"]
pub struct OnStop(u64);

impl Drop for OnStop {
    fn drop(&mut self) {
        stops().remove(&self.0);
    }
}

/// Registers `stop`, named `what` on the signal's stderr line (`kubectl (pid
/// 42)`, `the session on reporting`). It runs on a thread of its own, so
/// it may block; past [`GRACE`] it is abandoned. Registered after a signal,
/// it runs at once: the process is on its way out.
pub fn on_stop(what: impl Into<String>, stop: impl FnOnce() + Send + 'static) -> OnStop {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut stops = stops();
    if STOPPING.load(Ordering::SeqCst) {
        drop(stops);
        thread::spawn(stop);
    } else {
        stops.insert(id, (what.into(), Box::new(stop)));
    }
    OnStop(id)
}

/// True once a signal is being handled: what the work says as its stop
/// lands (ORA-01013, a lost connection) is not news then.
pub(crate) fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst)
}

/// Every registered stop; from now on one runs as it registers.
fn take_all() -> BTreeMap<u64, (String, Stop)> {
    let mut stops = stops();
    STOPPING.store(true, Ordering::SeqCst);
    std::mem::take(&mut *stops)
}

/// Runs `taken` at once and waits for them, at most `grace`. Their names,
/// and the names of those still running at the end.
fn run_all(taken: BTreeMap<u64, (String, Stop)>, grace: Duration) -> (Vec<String>, Vec<String>) {
    let (done, finished) = mpsc::channel();
    let mut names = Vec::new();
    for (index, (_, (what, stop))) in taken.into_iter().enumerate() {
        names.push(what);
        let done = done.clone();
        thread::spawn(move || {
            stop();
            let _ = done.send(index);
        });
    }
    drop(done);
    let mut pending: Vec<bool> = vec![true; names.len()];
    let until = Instant::now() + grace;
    while let Ok(index) = finished.recv_timeout(until.saturating_duration_since(Instant::now())) {
        pending[index] = false;
    }
    let slow = names
        .iter()
        .zip(&pending)
        .filter(|(_, pending)| **pending)
        .map(|(name, _)| name.clone())
        .collect();
    (names, slow)
}

/// The one line a signal leaves on stderr.
fn said(signal: &str, stopped: &[String], slow: &[String]) -> String {
    let mut line = format!("agent-cli: {signal}: ");
    if stopped.is_empty() {
        line.push_str("nothing was running");
    } else {
        line.push_str(&format!("stopped {}", stopped.join(", ")));
    }
    if !slow.is_empty() {
        line.push_str(&format!(
            "; {} still stopping after {} s",
            slow.join(", "),
            GRACE.as_secs()
        ));
    }
    line
}

/// Handles SIGINT, SIGTERM and SIGHUP for the rest of the process, and the
/// parent's death as a SIGHUP. Only [`crate::run`] calls it: an in-process
/// test keeps the default handling.
#[cfg(unix)]
pub(crate) fn handle_signals() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    // A signal the parent ignored stays ignored: `nohup` keeps SIGHUP from
    // ending the run, and a shell's background job is not the terminal's
    // to interrupt.
    let ignored = inherited_ignores();
    let heeded = |signal: i32| ignored & (1u64 << (signal - 1)) == 0;
    let wanted = [SIGINT, SIGTERM, SIGHUP]
        .into_iter()
        .filter(|signal| heeded(*signal));
    let Ok(mut signals) = signal_hook::iterator::Signals::new(wanted) else {
        return;
    };
    if heeded(SIGHUP) {
        thread::spawn(move || {
            let parent = std::os::unix::process::parent_id();
            watch_parent(
                parent,
                PARENT_POLL,
                std::os::unix::process::parent_id,
                || !stops().is_empty(),
            );
            shut_down(SIGHUP, "parent process gone");
        });
    }
    thread::spawn(move || {
        for signal in signals.forever() {
            let name = match signal {
                SIGINT => "SIGINT",
                SIGTERM => "SIGTERM",
                _ => "SIGHUP",
            };
            match BEGAN.get() {
                None => shut_down(signal, name),
                Some(began) if forces_exit(signal == SIGINT, began.elapsed()) => {
                    std::process::exit(128 + signal);
                }
                // The stops are running: a second signal from the same
                // give-up must not cut a break off halfway.
                Some(_) => {}
            }
        }
    });
}

/// Runs every stop, once, says so on stderr and exits 128 + `signal`.
fn shut_down(signal: i32, name: &'static str) {
    use std::io::Write as _;
    if BEGAN.set(Instant::now()).is_err() {
        return;
    }
    let taken = take_all();
    thread::spawn(move || {
        let (stopped, slow) = run_all(taken, GRACE);
        // Not eprintln!, which panics on a closed stderr, as a dead
        // parent's pipe is, and the exit below would never come.
        let _ = writeln!(std::io::stderr(), "{}", said(name, &stopped, &slow));
        std::process::exit(128 + signal);
    });
}

/// Whether a signal arriving `since` the stops began ends the process at
/// once: only a SIGINT, and only past [`FORCE_AFTER`], which a harness's
/// burst of signals never is.
fn forces_exit(sigint: bool, since: Duration) -> bool {
    sigint && since > FORCE_AFTER
}

/// Returns once the parent is gone (`parent()` no longer answers `first`:
/// the process was handed to init or a subreaper) while `outliving()` says
/// work is registered that would carry on without anyone to read its
/// answer: a statement on a server, a child process. Nobody is left to send
/// a signal then. A process started under init has no parent to lose.
fn watch_parent(
    first: u32,
    every: Duration,
    parent: impl Fn() -> u32,
    outliving: impl Fn() -> bool,
) {
    if first == 1 {
        loop {
            thread::park();
        }
    }
    loop {
        thread::sleep(every);
        if parent() != first && outliving() {
            return;
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn handle_signals() {}

/// The signals this process started out ignoring, as the kernel's mask (bit
/// n - 1 for signal n).
// ponytail: read from Linux's /proc, so elsewhere an ignored signal is
// handled anyway; sigaction through a safe crate if that matters.
#[cfg(unix)]
fn inherited_ignores() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .unwrap_or(0)
}

/// Never returns once a signal is being handled: the signal's thread is
/// stopping what still runs, and exits.
pub(crate) fn wait_if_stopping() {
    while stopping() {
        std::thread::park();
    }
}

/// stderr, unlocked so the signal's line can get through, and silent once a
/// signal is being handled: what a cancelled call says (ORA-01013, a lost
/// connection) is not news then.
pub(crate) struct Stderr;

impl std::io::Write for Stderr {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if stopping() {
            return Ok(bytes.len());
        }
        std::io::stderr().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stderr().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registered_stop_leaves_the_registry_when_its_work_ends() {
        let registered = on_stop("finished work", || panic!("an ended stop never runs"));
        let id = registered.0;
        assert!(stops().contains_key(&id));
        drop(registered);
        assert!(!stops().contains_key(&id));
    }

    // The registry is the process's, shared with every test that starts a
    // child, so this one runs a map of its own.
    #[test]
    fn a_signal_runs_every_stop_at_once_and_names_the_slow_ones() {
        let (ran, heard) = mpsc::channel();
        let mut taken: BTreeMap<u64, (String, Stop)> = BTreeMap::new();
        let kill: Stop = Box::new(move || {
            let _ = ran.send("kubectl");
        });
        taken.insert(0, ("kubectl (pid 7)".into(), kill));
        let stuck: Stop = Box::new(|| thread::sleep(Duration::from_secs(5)));
        taken.insert(1, ("the statement on ora".into(), stuck));
        let started = Instant::now();
        let (stopped, slow) = run_all(taken, Duration::from_millis(200));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(stopped, ["kubectl (pid 7)", "the statement on ora"]);
        assert_eq!(slow, ["the statement on ora"]);
        assert_eq!(heard.recv().unwrap(), "kubectl");
        assert_eq!(
            said("SIGINT", &stopped, &slow),
            "agent-cli: SIGINT: stopped kubectl (pid 7), the statement on ora; the statement on \
             ora still stopping after 8 s"
        );
        assert_eq!(
            said("SIGTERM", &[], &[]),
            "agent-cli: SIGTERM: nothing was running"
        );
    }

    #[test]
    fn only_a_later_sigint_cuts_the_stops_short() {
        assert!(
            !forces_exit(false, Duration::from_millis(5)),
            "SIGHUP after SIGTERM"
        );
        assert!(
            !forces_exit(false, Duration::from_secs(5)),
            "a late SIGTERM"
        );
        assert!(
            !forces_exit(true, Duration::from_millis(300)),
            "a double Ctrl-C"
        );
        assert!(forces_exit(true, Duration::from_millis(1500)));
    }

    #[test]
    fn a_lost_parent_ends_the_watch_only_while_work_would_outlive_it() {
        use std::sync::atomic::AtomicU32;
        let parent = AtomicU32::new(42);
        let polls = AtomicU32::new(0);
        watch_parent(
            42,
            Duration::from_millis(1),
            || {
                // Alive for two polls, then handed to init.
                if polls.fetch_add(1, Ordering::SeqCst) == 2 {
                    parent.store(1, Ordering::SeqCst);
                }
                parent.load(Ordering::SeqCst)
            },
            // Nothing registered until the fifth poll.
            || polls.load(Ordering::SeqCst) >= 5,
        );
        assert_eq!(polls.load(Ordering::SeqCst), 5);
    }
}
