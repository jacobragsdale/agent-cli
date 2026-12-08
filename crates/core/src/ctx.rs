//! What a handler is handed: the globals, the deadline, config, cache, and the
//! two doors to the outside world.
//!
//! Every effect a command has goes through [`Ctx::read`] or [`Ctx::write`],
//! whether it is an HTTP request, a child process or a SQL batch. That makes
//! `write` the one place `--dry-run` and `--yes` are enforced, so a handler
//! cannot forget them.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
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
    /// Where the output guard saves what it cut: the cache's `overflow`.
    pub(crate) spill: Option<PathBuf>,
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
    /// keeps them for this run only. In [`Setup::runtime_dir`].
    pub secrets: Option<PathBuf>,
    /// The private RAM directory (`$XDG_RUNTIME_DIR/agent-cli`) where `az`
    /// tokens and sign-in sessions are kept between runs; `None` keeps them
    /// for this run only.
    pub runtime_dir: Option<PathBuf>,
}

impl Setup {
    #[must_use]
    pub fn from_env() -> Self {
        let config = Config::load();
        let state_dir = crate::runtime::xdg_dir("XDG_STATE_HOME", ".local/state")
            .map(|dir| dir.join("agent-cli"));
        // In RAM, never beside the config: AGENT_CLI_CONFIG may name a team
        // file in a git checkout.
        let runtime_dir = crate::runtime::default_dir();
        let secrets = runtime_dir.as_ref().map(|dir| dir.join("secrets.toml"));
        if let (Some(state), Some(secrets)) = (&state_dir, &secrets) {
            crate::vault::move_off_disk(&state.join("secrets.toml"), secrets);
        }
        let setup = Self {
            config,
            transport: Box::new(Https::default()),
            cache_dir: crate::cache::default_dir(),
            env: None,
            token: None,
            stdin: None,
            state_dir,
            secrets,
            runtime_dir,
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
    /// What the command's path cannot say ([`Ctx::usage_detail`]).
    pub(crate) detail: Mutex<Option<String>>,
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
    pub(crate) stdin: Mutex<Option<String>>,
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
    pub(crate) runtime_dir: Option<PathBuf>,
    /// Why `az` handed out no token, once it said so: every later mint in
    /// the run fails the same way without starting `az` again.
    pub(crate) az_refused: Mutex<Option<Failure>>,
    /// One lock per audience, held while its token is minted, so parallel
    /// workers start one `az`, not one each.
    pub(crate) minting: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Ctx {
    #[must_use]
    pub fn new(mut globals: Globals, setup: Setup, command_line: impl Into<String>) -> Self {
        globals.spill = setup.cache_dir.as_ref().map(|dir| dir.join("overflow"));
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
            runtime_dir: setup.runtime_dir,
            az_refused: Mutex::new(None),
            minting: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn globals(&self) -> &Globals {
        &self.globals
    }

    /// When the command must be done: `--timeout` from the start, or, in a
    /// doctor probe, sooner ([`probing`]).
    #[must_use]
    pub fn deadline(&self) -> Instant {
        PROBE
            .with(Cell::get)
            .map_or(self.deadline, |cap| self.deadline.min(Instant::now() + cap))
    }

    /// What is left of `--timeout`, or exit 124 when nothing is.
    pub fn remaining(&self) -> Result<Duration> {
        left_before(self.deadline())
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The config read again after `init` wrote it.
    pub(crate) fn set_config(&mut self, config: Config) {
        self.config = config;
    }

    /// A child process that sees this run's environment: the process's own,
    /// or under a test's `Setup::env` nothing but what the test set, so a
    /// test never reaches a real `az`, kubeconfig or home directory.
    pub(crate) fn program(&self, path: &std::path::Path) -> std::process::Command {
        let mut command = std::process::Command::new(path);
        if let Some(pairs) = &self.env {
            command
                .env_clear()
                .envs(pairs.iter().map(|(name, value)| (name, value)));
        }
        command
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

    /// A line for stderr after the output, such as `[50 of 312; --limit N]`.
    /// stdout carries data only.
    pub fn note(&self, text: impl Into<String>) {
        locked(&self.notes).push(text.into());
    }

    /// Words the usage log keeps beside the command, for a command whose
    /// path does not say what it did: `k8s kubectl run`'s kubectl verb,
    /// `arm rest run`'s method. Names only, never a value.
    pub fn usage_detail(&self, words: impl Into<String>) {
        *locked(&self.meter.detail) = Some(words.into());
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

thread_local! {
    /// The most one wait may take on this thread, set by [`probing`].
    static PROBE: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// Runs `probe` with every wait it starts through `Ctx` (a request, a
/// child process, an `az` token) cut to `cap`, so one check that hangs (a
/// kubelogin on a device-code prompt) costs doctor `cap`, not `--timeout`.
// ponytail: a thread the probe starts itself waits to the command's deadline.
pub(crate) fn probing<T>(cap: Duration, probe: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            PROBE.with(|slot| slot.set(None));
        }
    }
    PROBE.with(|slot| slot.set(Some(cap)));
    let _clear = Clear;
    probe()
}

/// `line` with `flag` added where it is still a flag: before any `--`.
pub(crate) fn with_flag(line: &str, flag: &str) -> String {
    match line.split_once(" -- ") {
        Some((before, after)) => format!("{before} {flag} -- {after}"),
        None => format!("{line} {flag}"),
    }
}

/// A poisoned lock still holds a usable value; a panicked thread's half-done
/// push is no reason to lose the rest.
pub(crate) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
