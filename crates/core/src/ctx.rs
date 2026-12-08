//! What a handler is handed: the globals, the deadline, config, cache, and the
//! two doors to the outside world.
//!
//! Every effect a command has goes through [`Ctx::read`] or [`Ctx::write`],
//! whether it is an HTTP request, a child process or a SQL batch. That makes
//! `write` the one place `--dry-run` and `--yes` are enforced, so a handler
//! cannot forget them.

use std::collections::HashMap;
use std::io::{IsTerminal as _, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::cache::Cache;
use crate::config::Config;
use crate::error::Failure;
use crate::http::{Response, Transport, left_before};
use crate::https::Https;
use crate::policy::Policy;
use crate::registry::Effect;
use crate::secret::{Secret, redact_value};

/// The flags every command accepts, anywhere on the line.
#[derive(Clone, Debug, Default)]
pub struct Globals {
    pub fields: Option<String>,
    pub raw: bool,
    pub dry_run: bool,
    pub yes: bool,
    /// `--confirm-prod`: a person agreed to a change in a `confirm` scope.
    pub confirm_prod: bool,
    pub reveal: bool,
    pub no_cache: bool,
    pub help: bool,
    /// `--timeout`; `None` is the command's own default, else [`DEFAULT_TIMEOUT`].
    pub timeout: Option<Duration>,
    pub output: Option<PathBuf>,
}

/// Claude Code's shell tool gives up at two minutes; this leaves room for the
/// agent to read the error and try again.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Everything a run needs from its surroundings. [`Setup::from_env`] is the
/// real one; tests build one around a fake transport and a config string.
pub struct Setup {
    pub config: Config,
    pub transport: Box<dyn Transport>,
    /// `None` turns the cache off.
    pub cache_dir: Option<PathBuf>,
    /// The environment [`Ctx::env`] reads: `None` is the process's own; tests
    /// pass only what they set, since edition 2024 makes `set_var` unsafe.
    pub env: Option<Vec<(String, String)>>,
    /// A stand-in for every `az` token, so tests never start `az`: see
    /// [`Ctx::az_token`].
    pub token: Option<String>,
    /// What [`Ctx::long_text`] reads for `-`: `None` is the process's stdin;
    /// tests pass what was piped in, and empty is nothing.
    pub stdin: Option<String>,
    /// Where `doctor` keeps `denied.json` and every run appends to
    /// `usage.jsonl`; `None` (tests, fixtures) keeps neither.
    pub state_dir: Option<PathBuf>,
    /// `secrets.toml`, where `*_kv` values are kept between runs; `None`
    /// keeps them for this run only.
    pub secrets: Option<PathBuf>,
}

impl Setup {
    #[must_use]
    pub fn from_env() -> Self {
        let config = Config::load();
        let state_dir = crate::config::xdg_dir("XDG_STATE_HOME", ".local/state")
            .map(|dir| dir.join("agent-cli"));
        // Beside the state, never beside the config: AGENT_CLI_CONFIG may
        // name a team file in a git checkout.
        let secrets = state_dir.as_ref().map(|dir| dir.join("secrets.toml"));
        let setup = Self {
            config,
            transport: Box::new(Https::default()),
            cache_dir: crate::cache::default_dir(),
            env: None,
            token: None,
            stdin: None,
            state_dir,
            secrets,
        };
        #[cfg(feature = "fixtures")]
        let setup = crate::replay::from_env(setup);
        setup
    }
}

/// Something a command does to the outside world: an HTTP request, a child
/// process, a SQL batch. Performed only through [`Ctx::read`] or
/// [`Ctx::write`].
pub trait Op {
    type Output;

    /// What `--dry-run` prints for it. Core redacts it.
    fn plan(&self) -> Value;

    /// True when the op is a change by its nature (a `PUT`, an `UPDATE`), so
    /// [`Ctx::read`] refuses it. An op that cannot tell, like a child
    /// process, keeps the default and the handler picks the door.
    fn writes(&self) -> bool {
        false
    }

    fn perform(self, ctx: &Ctx) -> Result<Self::Output>;
}

/// The marker [`Ctx::write`] returns under `--dry-run`. Core sees the recorded
/// plan and prints it, whatever the handler did with the error.
#[derive(Debug)]
pub(crate) struct DryRun;

impl std::fmt::Display for DryRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("stopped before the first change (--dry-run)")
    }
}

impl std::error::Error for DryRun {}

/// What a run cost, for the usage log: counted at the doors, so no handler
/// can forget to.
#[derive(Debug, Default)]
pub(crate) struct Meter {
    pub(crate) requests: AtomicU64,
    pub(crate) bytes: AtomicU64,
    pub(crate) processes: AtomicU64,
}

impl Meter {
    pub(crate) fn count(counter: &AtomicU64, by: u64) {
        counter.fetch_add(by, Ordering::Relaxed);
    }

    /// Counts one request and the bytes of its answer, whatever came of it.
    pub(crate) fn sent(&self, sent: Result<Response>) -> Result<Response> {
        Self::count(&self.requests, 1);
        if let Ok(response) = &sent {
            let size = response
                .bytes
                .as_ref()
                .map_or(response.body.len(), Vec::len);
            Self::count(&self.bytes, size as u64);
        }
        sent
    }
}

/// The scope a command entered (`sql connection prod`), for its policy.
#[derive(Clone, Debug)]
struct Scope {
    noun: String,
    name: String,
    policy: Option<Policy>,
}

pub struct Ctx {
    globals: Globals,
    deadline: Instant,
    config: Config,
    cache: Cache,
    transport: Box<dyn Transport>,
    env: Option<Vec<(String, String)>>,
    pub(crate) token: Option<String>,
    stdin: Mutex<Option<String>>,
    /// The command line as typed, for "run it again with --yes".
    command_line: String,
    plans: Mutex<Vec<Value>>,
    /// A change a `confirm` scope stopped: dispatch prints the plans, then
    /// exits with this.
    unconfirmed: Mutex<Option<Failure>>,
    notes: Mutex<Vec<String>>,
    /// The handler wrote `--output` itself ([`Ctx::save`]).
    saved: Mutex<bool>,
    pub(crate) tokens: Mutex<HashMap<String, Secret>>,
    /// The command running, so `write` knows whose `read_only` applies.
    pub(crate) command: Option<[&'static str; 3]>,
    scope: Mutex<Option<Scope>>,
    pub(crate) meter: Arc<Meter>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) secrets: Option<PathBuf>,
    /// `*_kv` values read this run, by `VAULT/SECRET`.
    pub(crate) kept: Mutex<HashMap<String, Secret>>,
    /// `[core] proxy_password`, once resolved (`Some(None)`: there is none).
    pub(crate) proxy_password: Mutex<Option<Option<Secret>>>,
}

impl Ctx {
    #[must_use]
    pub fn new(globals: Globals, setup: Setup, command_line: impl Into<String>) -> Self {
        let mut cache = Cache::new(setup.cache_dir);
        cache.read = !globals.no_cache;
        Self {
            deadline: Instant::now() + globals.timeout.unwrap_or(DEFAULT_TIMEOUT),
            globals,
            config: setup.config,
            cache,
            transport: setup.transport,
            env: setup.env,
            token: setup.token,
            stdin: Mutex::new(setup.stdin),
            command_line: command_line.into(),
            plans: Mutex::new(Vec::new()),
            unconfirmed: Mutex::new(None),
            notes: Mutex::new(Vec::new()),
            saved: Mutex::new(false),
            tokens: Mutex::new(HashMap::new()),
            command: None,
            scope: Mutex::new(None),
            meter: Arc::default(),
            state_dir: setup.state_dir,
            secrets: setup.secrets,
            kept: Mutex::new(HashMap::new()),
            proxy_password: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn globals(&self) -> &Globals {
        &self.globals
    }

    #[must_use]
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// What is left of `--timeout`, or exit 124 when nothing is.
    pub fn remaining(&self) -> Result<Duration> {
        left_before(self.deadline)
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// This domain's `[name]` section, with `AGENT_CLI_<NAME>_<KEY>` applied.
    pub fn section<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        self.config.section(name)
    }

    #[must_use]
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// An environment variable, set and not blank. Every read of one goes
    /// through here, so tests set it with `Setup::with_env`.
    #[must_use]
    pub fn env(&self, name: &str) -> Option<String> {
        let value = match &self.env {
            None => std::env::var(name).ok(),
            Some(pairs) => pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone()),
        };
        value.filter(|value| !value.trim().is_empty())
    }

    /// Long text as every command takes it: `value` as typed, stdin when it
    /// is `-`, or the file `--{name}-file` names (`None` when neither was
    /// given, and both is exit 2). `name` is the argument's: `description`,
    /// `text`. Text from stdin or a file loses its `\r`s and trailing
    /// whitespace, must hold something, and is at most `limit` bytes when
    /// there is one: read one byte past it and no further, so a log of any
    /// size is refused without first being held in memory.
    /// Reads on a thread of its own, given up at the deadline: a pipe that
    /// never closes must not outlast the command.
    fn read_bounded(
        &self,
        what: &str,
        from: &str,
        read: impl FnOnce() -> std::io::Result<Vec<u8>> + Send + 'static,
    ) -> Result<Vec<u8>> {
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(read()));
        match answer.recv_timeout(self.remaining()?) {
            Ok(read) => read.map_err(|error| {
                Failure::usage(format!("cannot read the {what} from {from}: {error}")).into()
            }),
            Err(_) => Err(Failure::timed_out(format!(
                "the {what} from {from} was still open at the --timeout deadline"
            ))
            .hint(format!(
                "close the pipe, or pass the {what} as a value or a file"
            ))
            .into()),
        }
    }

    pub fn long_text(
        &self,
        name: &str,
        value: Option<&str>,
        file: Option<&Path>,
        limit: Option<usize>,
    ) -> Result<Option<LongText>> {
        let cap = limit.map_or(u64::MAX, |limit| limit as u64 + 1);
        let what = name.replace('-', " ");
        let raw;
        let (from, piped) = match (value, file) {
            (Some(_), Some(path)) => {
                return Err(Failure::usage(format!(
                    "the {what} came both as a value and as the file {}",
                    path.display()
                ))
                .hint(format!("pass the {what} or --{name}-file, not both"))
                .into());
            }
            (None, None) => return Ok(None),
            (Some(text), None) if text != "-" => {
                if let Some(limit) = limit.filter(|limit| text.len() > *limit) {
                    return Err(too_long(&what, "the command line", limit));
                }
                return Ok(Some(LongText {
                    text: text.to_owned(),
                    piped: false,
                }));
            }
            (Some(_), None) => {
                match locked(&self.stdin).take() {
                    Some(given) => raw = given.into_bytes(),
                    None => {
                        let stdin = std::io::stdin();
                        if stdin.is_terminal() {
                            return Err(Failure::usage(format!(
                                "`-` reads the {what} from stdin, and nothing is piped in"
                            ))
                            .hint(format!("pipe it in, or pass --{name}-file PATH"))
                            .into());
                        }
                        raw = self.read_bounded(&what, "stdin", move || {
                            let mut raw = Vec::new();
                            stdin.take(cap).read_to_end(&mut raw).map(|_| raw)
                        })?;
                    }
                }
                ("stdin".to_owned(), true)
            }
            (None, Some(path)) => {
                let owned = path.to_owned();
                // A FIFO with no writer blocks in open itself.
                raw = self.read_bounded(&what, &path.display().to_string(), move || {
                    let mut raw = Vec::new();
                    std::fs::File::open(owned)?
                        .take(cap)
                        .read_to_end(&mut raw)
                        .map(|_| raw)
                })?;
                (path.display().to_string(), false)
            }
        };
        // The size first: a cut at the cap can land inside a character.
        if let Some(limit) = limit.filter(|limit| raw.len() > *limit) {
            return Err(too_long(&what, &from, limit));
        }
        let raw = String::from_utf8(raw)
            .map_err(|_| Failure::usage(format!("the {what} from {from} is not UTF-8 text")))?;
        let text = raw.replace("\r\n", "\n").trim_end().to_owned();
        if text.trim().is_empty() {
            return Err(Failure::usage(format!("the {what} from {from} is empty")).into());
        }
        Ok(Some(LongText { text, piped }))
    }

    /// A line for stderr after the output, such as `[50 of 312; --limit N]`.
    /// stdout carries data only.
    pub fn note(&self, text: impl Into<String>) {
        locked(&self.notes).push(text.into());
    }

    /// Performs an op that changes nothing.
    pub fn read<O: Op>(&self, op: O) -> Result<O::Output> {
        if op.writes() {
            bail!(
                "a change was sent through ctx.read: {}; send it with ctx.write",
                redact_value(op.plan())
            );
        }
        op.perform(self)
    }

    /// Performs an op that changes something, after the checks every change
    /// gets: recorded and stopped under `--dry-run` (reads before it have
    /// run), and refused without `--yes` when `effect` is
    /// [`Effect::Destructive`].
    ///
    /// The scope's [`Policy`] comes first. `read_only` refuses the change
    /// with exit 2 before anything is sent, whatever the flags; `confirm`
    /// records the plan and stops with exit 2 until `--confirm-prod`. Under
    /// `--dry-run` the plan is printed with a note saying which would happen.
    /// A [`Effect::Reveal`] is a read.
    pub fn write<O: Op>(&self, effect: Effect, op: O) -> Result<O::Output> {
        let (policy, why) = match effect {
            Effect::Reveal => (Policy::Allow, String::new()),
            _ => self.guard()?,
        };
        let unconfirmed = policy == Policy::Confirm && !self.globals.confirm_prod;
        if self.globals.dry_run {
            locked(&self.plans).push(redact_value(op.plan()));
            let note = match policy {
                Policy::ReadOnly => {
                    format!("[this change would be refused: {why}; agent-cli config shows where]")
                }
                Policy::Confirm if unconfirmed => format!(
                    "[this change needs a person's yes: {why}; ask the user, then add --confirm-prod]"
                ),
                _ => String::new(),
            };
            let mut notes = locked(&self.notes);
            if !note.is_empty() && !notes.contains(&note) {
                notes.push(note);
            }
            return Err(DryRun.into());
        }
        if policy == Policy::ReadOnly {
            return Err(Failure::usage(why)
                .hint("agent-cli config  (shows where it is set; a person lifts it with policy = \"allow\" or \"confirm\" on the entry in their own config.toml)")
                .into());
        }
        if unconfirmed {
            locked(&self.plans).push(redact_value(op.plan()));
            let failure = Failure::usage(format!(
                "{why}: prod scope requires human confirmation; ask the user, then re-run with --confirm-prod"
            ))
            .hint(format!(
                "{}   (only after the user agrees to the change printed above)",
                with_flag(&self.command_line, "--confirm-prod")
            ));
            *locked(&self.unconfirmed) = Some(failure.clone());
            return Err(failure.into());
        }
        if effect == Effect::Destructive && !self.globals.yes {
            return Err(
                Failure::usage("this change is destructive; confirm it with --yes")
                    .hint(format!(
                        "{}   (or --dry-run to see it first)",
                        with_flag(&self.command_line, "--yes")
                    ))
                    .into(),
            );
        }
        op.perform(self)
    }

    /// Says which scope this command acts in (`"sql connection"`, `"prod"`)
    /// and that entry's own policy ([`Policy::entry`]), which overrides its
    /// section's. The domain calls it where it picks the scope, before any
    /// change.
    pub fn enter_scope(&self, noun: &str, name: &str, policy: Option<Policy>) {
        *locked(&self.scope) = Some(Scope {
            noun: noun.to_owned(),
            name: name.to_owned(),
            policy,
        });
    }

    /// True when the config makes changes here refused: the entered scope's
    /// policy, else its domain's section's. For a session that can be
    /// read-only itself (Oracle's `SET TRANSACTION READ ONLY`).
    pub fn read_only(&self) -> Result<bool> {
        Ok(self.policy()? == Policy::ReadOnly)
    }

    /// The policy a change here meets: the entered scope's, else the
    /// domain's own section's, else the section it shares (`[azure]` for
    /// `kv`), else `allow`.
    pub fn policy(&self) -> Result<Policy> {
        Ok(self.guard()?.0)
    }

    /// The policy and the words naming where it comes from.
    fn guard(&self) -> Result<(Policy, String)> {
        let Some([domain, ..]) = self.command else {
            return Ok((Policy::Allow, String::new()));
        };
        let shared = crate::config::EXAMPLE_ALIASES
            .iter()
            .find(|(alias, _)| *alias == domain)
            .map(|(_, section)| *section);
        let scope = locked(&self.scope).clone();
        let own = scope.as_ref().and_then(|scope| scope.policy);
        let mut section = domain;
        let mut inherited = self.config.policy(domain)?;
        if let (None, Some(shared)) = (inherited, shared) {
            section = shared;
            inherited = self.config.policy(shared)?;
        }
        let Some(policy) = own.or(inherited) else {
            return Ok((Policy::Allow, String::new()));
        };
        let what = match policy {
            Policy::ReadOnly => "is read-only in the config",
            Policy::Confirm => "is policy = \"confirm\" in the config",
            Policy::Allow => "is policy = \"allow\" in the config",
        };
        let key = match policy {
            Policy::ReadOnly => "read_only",
            _ => "policy",
        };
        let why = match (scope, own) {
            (Some(scope), Some(_)) => format!("{} {} {what}", scope.noun, scope.name),
            (Some(scope), None) => {
                format!("{} {} {what} ([{section}] {key})", scope.noun, scope.name)
            }
            (None, _) => format!("{domain} {what} ([{section}] {key})"),
        };
        Ok((policy, why))
    }

    /// The refusal a `confirm` scope recorded, for dispatch to exit with
    /// after printing the plan.
    pub(crate) fn take_unconfirmed(&self) -> Option<Failure> {
        locked(&self.unconfirmed).take()
    }

    pub(crate) fn transport(&self) -> &dyn Transport {
        self.transport.as_ref()
    }

    pub(crate) fn take_plans(&self) -> Vec<Value> {
        std::mem::take(&mut *locked(&self.plans))
    }

    /// Writes `bytes` to `--output FILE` (mode 0600) and returns the path;
    /// `None` without `--output`. For an answer that is a file rather than
    /// JSON (an attachment): the command's row then prints to stdout instead
    /// of being saved over the file.
    pub fn save(&self, bytes: &[u8]) -> Result<Option<PathBuf>> {
        let Some(path) = &self.globals.output else {
            return Ok(None);
        };
        crate::output::write_private(path, bytes)?;
        *locked(&self.saved) = true;
        Ok(Some(path.clone()))
    }

    /// The globals output is printed under: `--output` is spent once
    /// [`Ctx::save`] wrote it.
    pub(crate) fn printing(&self) -> Globals {
        let mut globals = self.globals.clone();
        if *locked(&self.saved) {
            globals.output = None;
        }
        globals
    }

    pub(crate) fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut *locked(&self.notes))
    }
}

/// `line` with `flag` added where it is still a flag: before any `--`.
pub(crate) fn with_flag(line: &str, flag: &str) -> String {
    match line.split_once(" -- ") {
        Some((before, after)) => format!("{before} {flag} -- {after}"),
        None => format!("{line} {flag}"),
    }
}

/// A long text past its limit, wherever it came from.
fn too_long(what: &str, from: &str, limit: usize) -> anyhow::Error {
    Failure::usage(format!(
        "the {what} from {from} is more than {} KiB",
        limit / 1024
    ))
    .hint("cut it to the part worth reading first, such as with `tail -200`")
    .into()
}

/// What [`Ctx::long_text`] read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongText {
    pub text: String,
    /// It came from stdin: program output, as `ado … comment -` posts it.
    pub piped: bool,
}

/// A poisoned lock still holds a usable value; a panicked thread's half-done
/// push is no reason to lose the rest.
pub(crate) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_read_that_never_ends_gives_up_at_the_deadline() {
        let globals = crate::ctx::Globals {
            timeout: Some(std::time::Duration::from_secs(1)),
            ..Default::default()
        };
        let setup = crate::ctx::Setup::fake(crate::testing::FakeTransport::default());
        let ctx = crate::ctx::Ctx::new(globals, setup, "agent-cli");
        let started = std::time::Instant::now();
        let error = ctx
            .read_bounded("sql", "stdin", || {
                std::thread::sleep(std::time::Duration::from_secs(10));
                Ok(Vec::new())
            })
            .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert!(format!("{error:#}").contains("was still open at the --timeout deadline"));
    }

    use std::path::Path;

    use crate::testing::{FakeTransport, ctx};
    use crate::{Exit, Failure, Setup};

    fn exit(error: &anyhow::Error) -> Exit {
        error
            .downcast_ref::<Failure>()
            .map(|failure| failure.exit)
            .unwrap()
    }

    #[test]
    fn long_text_is_typed_piped_with_a_dash_or_read_from_a_file_and_capped() {
        let piped = |text: &str| ctx(Setup::fake(FakeTransport::default()).with_stdin(text));
        let typed = piped("");
        let read =
            |ctx: &super::Ctx, value, file, limit| ctx.long_text("description", value, file, limit);
        assert_eq!(read(&typed, None, None, None).unwrap(), None);
        let got = read(&typed, Some("  kept as typed \n"), None, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.text.as_str(), got.piped),
            ("  kept as typed \n", false)
        );

        let got = read(&piped("# Why\r\n\r\nBecause\r\n\n"), Some("-"), None, None)
            .unwrap()
            .unwrap();
        assert_eq!((got.text.as_str(), got.piped), ("# Why\n\nBecause", true));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("why.md");
        std::fs::write(&path, "**Why**\n").unwrap();
        let got = read(&typed, None, Some(&path), Some(64)).unwrap().unwrap();
        assert_eq!((got.text.as_str(), got.piped), ("**Why**", false));
        let big = dir.path().join("big.md");
        std::fs::write(&big, "x".repeat(1025)).unwrap();

        for (ctx, value, file, limit, said) in [
            (
                piped(""),
                Some("-"),
                None,
                None,
                "the description from stdin is empty",
            ),
            (
                piped(&"x".repeat(1025)),
                Some("-"),
                None,
                Some(1024),
                "the description from stdin is more than 1 KiB",
            ),
            (
                piped(""),
                None,
                Some(big.as_path()),
                Some(1024),
                "big.md is more than 1 KiB",
            ),
            (
                piped(""),
                Some("x"),
                Some(path.as_path()),
                None,
                "both as a value and as the file",
            ),
            (
                piped(""),
                None,
                Some(Path::new("/nonexistent/why.md")),
                None,
                "cannot read the description from /nonexistent/why.md",
            ),
        ] {
            let error = read(&ctx, value, file, limit).unwrap_err();
            assert_eq!(exit(&error), Exit::Usage, "{error:#}");
            assert!(error.to_string().contains(said), "{error:#}");
        }
    }

    #[test]
    fn a_long_text_limit_holds_for_a_value_a_file_and_a_cut_inside_a_character() {
        let setup = crate::ctx::Setup::fake(crate::testing::FakeTransport::default());
        let ctx = crate::ctx::Ctx::new(crate::ctx::Globals::default(), setup, "agent-cli");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.txt");
        std::fs::write(&file, "a".repeat(10) + "\u{20ac}").unwrap();
        let said = |result: anyhow::Result<Option<crate::ctx::LongText>>| {
            format!("{:#}", result.unwrap_err())
        };
        let inline = "a".repeat(11);
        assert!(
            said(ctx.long_text("text", Some(&inline), None, Some(10)))
                .contains("from the command line is more than 0 KiB")
        );
        assert!(
            said(ctx.long_text("text", None, Some(&file), Some(11))).contains("is more than 0 KiB")
        );
        std::fs::write(&file, [b'a', 0xff]).unwrap();
        assert!(
            said(ctx.long_text("text", None, Some(&file), Some(10))).contains("is not UTF-8 text")
        );
        assert!(
            ctx.long_text("text", Some("fits"), None, Some(10))
                .unwrap()
                .is_some()
        );
    }
}
