//! Stopping an Oracle call: the deadline, a signal, a lost parent.
//!
//! A call runs on a thread of its own while the connection is marked busy,
//! marked before the thread starts so no signal can find it idle while a
//! call is on its way. The call timeout breaks it at the deadline; when the
//! server has not answered [`RESET_WAIT`] later, one more break goes, and
//! the command waits up to [`BREAK_WAIT`] for the call to end, which is
//! what confirms the server stopped. A server that never answers is said
//! to be maybe still running, with its session id, never "cancelled".

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use oracle::Connection as Driver;

use super::complaint;
use crate::db;

/// How long past the deadline the call timeout's break and reset get: on a
/// busy server or over a VPN a break and its reset take seconds.
const RESET_WAIT: Duration = Duration::from_secs(5);

/// How long a break (a signal's, or the second at the deadline) gets to
/// reach the server and come back.
const BREAK_WAIT: Duration = Duration::from_secs(5);

static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

/// What the session's one connection is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Idle,
    /// Running the call with this id; an abandoned call can never clear a
    /// later call's state.
    Busy(u64),
    /// A signal is stopping the session: no new call may start, and `busy`
    /// holds the active call id until its thread leaves OCI.
    Stopping {
        busy: Option<u64>,
    },
    /// Logged off by a signal: no call may start.
    Closed,
}

pub(super) type Busy = Arc<Mutex<State>>;

/// A call's thread panicking mid-call poisons nothing worth refusing over.
fn state(busy: &Mutex<State>) -> MutexGuard<'_, State> {
    busy.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks the connection idle again when the call's thread is done with it,
/// a panic included. Dropped *before* sending the call's answer so the next
/// call cannot race with its drop.
struct Call {
    busy: Busy,
    id: u64,
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut state = state(&self.busy);
        match *state {
            State::Busy(id) if id == self.id => *state = State::Idle,
            State::Stopping { busy: Some(id) } if id == self.id => {
                *state = State::Stopping { busy: None };
            }
            _ => {}
        }
    }
}

/// How a call ended.
pub(super) enum Ended<T> {
    Done(Result<T>),
    /// Still running after the deadline and a second break.
    Running,
}

/// Runs `work` on the connection, by `deadline` (see the module).
pub(super) fn call<T: Send + 'static>(
    driver: &Arc<Driver>,
    busy: &Busy,
    deadline: Instant,
    work: impl FnOnce(&Driver) -> Result<T> + Send + 'static,
) -> Ended<T> {
    let id = NEXT_CALL.fetch_add(1, Ordering::Relaxed);
    {
        let mut state = state(busy);
        if *state != State::Idle {
            return Ended::Done(Err(anyhow!("the session was closed by a signal")));
        }
        *state = State::Busy(id);
    }
    let call = Call {
        busy: Arc::clone(busy),
        id,
    };
    let (done, answer) = mpsc::channel();
    let on = Arc::clone(driver);
    thread::spawn(move || {
        let out = work(&on);
        drop(call);
        let _ = done.send(out);
    });
    let waited = (deadline + RESET_WAIT).saturating_duration_since(Instant::now());
    match answer.recv_timeout(waited) {
        Ok(ran) => Ended::Done(ran),
        Err(RecvTimeoutError::Disconnected) => Ended::Done(Err(anyhow!(
            "the database driver stopped without an answer"
        ))),
        Err(RecvTimeoutError::Timeout) => {
            let until = Instant::now() + BREAK_WAIT;
            let breaker = Arc::clone(driver);
            let broke = thread::spawn(move || breaker.break_execution());
            let ended = answer.recv_timeout(BREAK_WAIT);
            join_by(broke, until);
            match ended {
                Ok(ran) => Ended::Done(ran),
                Err(_) => Ended::Running,
            }
        }
    }
}

/// Waits for `thread` until `until`; past it, the process exit takes it.
fn join_by<T>(thread: JoinHandle<T>, until: Instant) {
    while !thread.is_finished() && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    if thread.is_finished() {
        let _ = thread.join();
    }
}

/// A signal's stop: breaks the call running, if one is, waits at most
/// [`BREAK_WAIT`] for it to end, and logs off only once the connection is
/// idle, holding it so no call starts meanwhile. Closing a connection OCI
/// is still busy on would block on OCI's own lock until the process exit.
// ponytail: a server that cannot hear a break while it waits (DISABLE_OOB
// on its side, or a network that drops TCP urgent data; `disable_oob =
// true` here fixes the latter) sits out a lock wait or a PL/SQL sleep after
// the process is gone; `sql session cancel` from a second session stops it,
// for a login with ALTER SYSTEM.
pub(super) fn stop(driver: &Driver, busy: &Mutex<State>) {
    let was_busy = {
        let mut state = state(busy);
        match *state {
            State::Idle => {
                *state = State::Closed;
                let _ = driver.close();
                return;
            }
            State::Busy(id) => {
                *state = State::Stopping { busy: Some(id) };
                true
            }
            State::Stopping { .. } | State::Closed => return,
        }
    };
    if was_busy {
        let _ = driver.break_execution();
        let until = Instant::now() + BREAK_WAIT;
        while Instant::now() < until {
            if matches!(*state(busy), State::Stopping { busy: None }) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    let mut state = state(busy);
    if matches!(*state, State::Stopping { busy: None }) {
        *state = State::Closed;
        let _ = driver.close();
    }
}

/// Exit 124 past the deadline; before it, the call timeout set to what is
/// left, so the client breaks the next round trip there. The timeout holds
/// per round trip, so every one (a fetch, a LOB read, a commit) renews it.
pub(super) fn budget(driver: &Driver, deadline: Instant) -> Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(db::timed_out());
    }
    // Whole milliseconds, rounded up, so it never fires before the deadline.
    let millis = Duration::from_millis(u64::try_from(left.as_millis()).unwrap_or(u64::MAX) + 1);
    driver
        .set_call_timeout(Some(millis))
        .map_err(|why| anyhow!(complaint(&why)))
}

/// Whether a call's error is the server confirming it stopped: ORA-01013
/// (a break landed) or DPI-1067 (the call timeout's own).
pub(super) fn confirmed(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    text.contains("ORA-01013") || text.contains("DPI-1067")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_servers_own_words_confirm_a_cancel() {
        assert!(confirmed(&anyhow!(
            "ORA-01013: user requested cancel of current operation"
        )));
        assert!(confirmed(
            &anyhow!("DPI-1067: call timeout of 30000 ms exceeded").context("statement 2 of 2")
        ));
        assert!(!confirmed(&anyhow!(
            "ORA-03113: end-of-file on communication channel"
        )));
    }

    #[test]
    fn a_finished_call_leaves_the_connection_idle_and_a_closed_one_refuses_calls() {
        let busy: Busy = Arc::new(Mutex::new(State::Busy(1)));
        drop(Call {
            busy: Arc::clone(&busy),
            id: 1,
        });
        assert_eq!(*state(&busy), State::Idle);
        // An older call's drop never clears a newer call's state.
        *state(&busy) = State::Busy(2);
        drop(Call {
            busy: Arc::clone(&busy),
            id: 1,
        });
        assert_eq!(*state(&busy), State::Busy(2));
        // Dropping while stopping marks the slot free without reopening Idle.
        *state(&busy) = State::Stopping { busy: Some(2) };
        drop(Call {
            busy: Arc::clone(&busy),
            id: 2,
        });
        assert_eq!(*state(&busy), State::Stopping { busy: None });
        *state(&busy) = State::Closed;
        drop(Call {
            busy: Arc::clone(&busy),
            id: 2,
        });
        assert_eq!(*state(&busy), State::Closed, "a stop's close stands");
    }

    #[test]
    fn a_poisoned_state_still_answers() {
        let busy: Busy = Arc::new(Mutex::new(State::Idle));
        let held = Arc::clone(&busy);
        let _ = thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("a call that panicked holding the state");
        })
        .join();
        assert!(busy.is_poisoned());
        assert_eq!(*state(&busy), State::Idle);
    }
}
