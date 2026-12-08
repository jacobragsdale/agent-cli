//! `agent-cli init`: a person's first run on a new machine, in the order
//! each step needs the one before it. The network and the tools (a TLS
//! intercepting proxy breaks `az` before anything else), the Azure sign-in,
//! the config and the team's shared logins from Key Vault, the AKS clusters
//! the config names, the agents' pointer, then doctor.
//!
//! Every step is a row, and a step that cannot run says which earlier one it
//! waits for rather than failing on its own. Running it again is safe: each
//! change looks first and does nothing when it is already done.

mod agents;
mod aks;
mod files;
mod network;

use std::io::{IsTerminal, Write};
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

use crate::ctx::{Ctx, DryRun, Op, locked};
use crate::doctor::{self, Check};
use crate::error::{Exit, Failure};
use crate::registry::{Domain, Effect};
use crate::{hidden, output};

/// init waits on a person (a device-code sign-in) and on `az` for each
/// cluster, so it gets longer than a command's 60 s.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(600);

const USAGE: &str = "usage: agent-cli init [--vault VAULT] [--team-config PATH|URL] [--skip-aks] [--install-agent-rules] [--non-interactive]
  sets this machine up, in order: network, proxy and TLS (REQUESTS_CA_BUNDLE for az), az, kubectl and kubelogin;
  the az login (az login --use-device-code on WSL); the team's config (--team-config, or the secret
  agentcli-team-config in --vault) included from your config.toml, and the shared logins read from Key Vault
  into RAM; each [[k8s.scope]] cluster's kubeconfig context; with --install-agent-rules a one-line pointer in
  ~/.agents/AGENTS.md (and pi's and OpenCode's); then doctor. One JSON row per step; exit 1 if any failed.
  --non-interactive never starts a sign-in; --dry-run shows each change instead of making it.";

/// What `agent-cli init` was asked to do.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Args {
    pub(crate) vault: Option<String>,
    pub(crate) team_config: Option<String>,
    pub(crate) skip_aks: bool,
    pub(crate) agent_rules: bool,
    pub(crate) non_interactive: bool,
}

/// init's flags; anything else is a usage error. Also checks the `agent-cli
/// init …` lines docs and hints print.
pub(crate) fn parse(args: &[String]) -> Result<Args, Failure> {
    let mut parsed = Args::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let slot = match name {
            "--vault" => &mut parsed.vault,
            "--team-config" => &mut parsed.team_config,
            _ => {
                let switch = match name {
                    "--skip-aks" => &mut parsed.skip_aks,
                    "--install-agent-rules" => &mut parsed.agent_rules,
                    "--non-interactive" => &mut parsed.non_interactive,
                    _ => {
                        return Err(Failure::usage(format!("init does not take {arg:?}")));
                    }
                };
                if inline.is_some() {
                    return Err(Failure::usage(format!(
                        "{name} is a switch and takes no value"
                    )));
                }
                *switch = true;
                continue;
            }
        };
        let value = inline
            .or_else(|| args.next().cloned())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty() && !value.starts_with("--"))
            .ok_or_else(|| Failure::usage(format!("{name} needs a value")))?;
        *slot = Some(value);
    }
    // It goes into a Key Vault URL's host (3-24 chars, alnum and hyphens,
    // never starting or ending with a hyphen).
    if let Some(vault) = &parsed.vault
        && (vault.len() > 24
            || vault.starts_with('-')
            || vault.ends_with('-')
            || !vault
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
    {
        return Err(Failure::usage(format!(
            "--vault takes a Key Vault's name (at most 24 letters, digits and hyphens, not starting/ending with '-'), not {vault:?}"
        )));
    }
    Ok(parsed)
}

/// How a step went: `would` is a change `--dry-run` stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Ok,
    Warn,
    Fail,
    Skip,
    Would,
}

#[derive(Debug, Serialize)]
pub(crate) struct Step {
    step: &'static str,
    check: String,
    status: Status,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

/// The rows, in the order the steps ran.
#[derive(Debug, Default)]
pub(crate) struct Report(Vec<Step>);

impl Report {
    pub(crate) fn add(
        &mut self,
        step: &'static str,
        check: impl Into<String>,
        status: Status,
        detail: impl Into<String>,
        hint: Option<String>,
    ) {
        self.0.push(Step {
            step,
            check: check.into(),
            status,
            detail: detail.into(),
            hint,
        });
    }

    pub(crate) fn ok(&mut self, step: &'static str, check: &str, detail: impl Into<String>) {
        self.add(step, check, Status::Ok, detail, None);
    }

    pub(crate) fn skip(&mut self, step: &'static str, check: &str, detail: impl Into<String>) {
        self.add(step, check, Status::Skip, detail, None);
    }

    pub(crate) fn would(&mut self, step: &'static str, check: &str, detail: impl Into<String>) {
        self.add(step, check, Status::Would, detail, None);
    }

    pub(crate) fn warn(
        &mut self,
        step: &'static str,
        check: &str,
        detail: impl Into<String>,
        hint: impl Into<String>,
    ) {
        self.add(step, check, Status::Warn, detail, Some(hint.into()));
    }

    pub(crate) fn fail(
        &mut self,
        step: &'static str,
        check: &str,
        detail: impl Into<String>,
        hint: impl Into<String>,
    ) {
        self.add(step, check, Status::Fail, detail, Some(hint.into()));
    }

    /// A doctor line as a row: failed is `fail`.
    pub(crate) fn check(&mut self, step: &'static str, check: Check) {
        let status = if check.ok { Status::Ok } else { Status::Fail };
        self.add(step, check.check, status, check.detail, check.hint);
    }

    fn count(&self, status: Status) -> usize {
        self.0.iter().filter(|row| row.status == status).count()
    }
}

/// A change init makes, through `ctx.write` like any other: `None` when
/// `--dry-run` stopped it.
pub(crate) fn change<O: Op>(ctx: &Ctx, op: O) -> Result<Option<O::Output>> {
    match ctx.write(Effect::Write, op) {
        Ok(done) => Ok(Some(done)),
        Err(error) if error.downcast_ref::<DryRun>().is_some() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether init may start a sign-in that waits on a person: a terminal on
/// both ends, never in a test (whose stdin is given) or under `--dry-run`.
fn interactive(ctx: &Ctx, args: &Args) -> bool {
    !args.non_interactive
        && !ctx.globals().dry_run
        && locked(&ctx.stdin).is_none()
        && std::io::stdin().is_terminal()
        && std::io::stderr().is_terminal()
}

pub(crate) fn builtin(
    domains: &[Domain],
    args: &[String],
    mut ctx: Ctx,
    out: &mut dyn Write,
    err: &mut dyn Write,
    tty: bool,
) -> Result<Exit> {
    if ctx.globals().help {
        writeln!(out, "{USAGE}")?;
        return Ok(Exit::Ok);
    }
    let args = parse(args).map_err(|failure| failure.hint(USAGE))?;
    let mut report = Report::default();
    let tools = network::preflight(&ctx, domains, &mut report);
    let signed_in = tools
        .az
        .as_deref()
        .is_some_and(|az| network::sign_in(&ctx, az, interactive(&ctx, &args), &mut report));
    if let Some(config) = files::bootstrap(&ctx, &args, signed_in, &mut report) {
        ctx.set_config(config);
    }
    files::pull(&ctx, signed_in, &mut report);
    aks::connect(&ctx, domains, &args, &tools, signed_in, &mut report);
    agents::install(&ctx, args.agent_rules, &mut report);
    checkup(&ctx, domains, &mut report);
    // Rows say what --dry-run stopped; the plans would only repeat them.
    drop(ctx.take_plans());
    let rows = crate::secret::redact_value(serde_json::to_value(&report.0)?);
    output::emit(rows, ctx.globals(), false, out, err, tty)?;
    for note in ctx.take_notes() {
        writeln!(err, "{note}")?;
    }
    summary(&report, err)?;
    Ok(if report.count(Status::Fail) > 0 {
        Exit::Failed
    } else {
        Exit::Ok
    })
}

/// The tally, then each row that wants something done, with its hint.
fn summary(report: &Report, err: &mut dyn Write) -> Result<()> {
    let mut parts = vec![format!("{} ok", report.count(Status::Ok))];
    for (status, label) in [
        (Status::Warn, "to look at"),
        (Status::Fail, "failed"),
        (Status::Would, "would change (--dry-run)"),
        (Status::Skip, "skipped"),
    ] {
        let count = report.count(status);
        if count > 0 {
            parts.push(format!("{count} {label}"));
        }
    }
    writeln!(err, "[init: {}]", parts.join(" \u{b7} "))?;
    for row in &report.0 {
        let label = match row.status {
            Status::Warn => "look at",
            Status::Fail => "fix",
            _ => continue,
        };
        let hint = crate::secret::redact(row.hint.as_deref().unwrap_or("see its detail"));
        writeln!(
            err,
            "  {label} {} {}: {}",
            row.step,
            row.check,
            hint.replace('\n', "\n    ")
        )?;
    }
    if report.count(Status::Fail) == 0 && report.count(Status::Warn) == 0 {
        writeln!(
            err,
            "[set up; an agent starts with `agent-cli`, then `agent-cli search WORDS`]"
        )?;
    }
    Ok(())
}

/// doctor, every domain but http (the first step ran its checks), as one row
/// per domain that is set up: green when every check passes, yellow when
/// what failed is a 403 (a role this login lacks), red otherwise.
fn checkup(ctx: &Ctx, domains: &[Domain], report: &mut Report) {
    let selected: Vec<&Domain> = domains
        .iter()
        .filter(|domain| domain.name != "http")
        .collect();
    let mut checked = Vec::new();
    let mut quiet = Vec::new();
    for (domain, mut checks) in selected.iter().zip(doctor::probe_all(ctx, &selected)) {
        for check in &mut checks {
            check.denied |= !check.ok && check.detail.contains(" answered 403");
        }
        checked.push((domain.name, hidden::denied_detail(&checks)));
        if checks.is_empty() {
            quiet.push(domain.name);
            continue;
        }
        let failed: Vec<&Check> = checks.iter().filter(|check| !check.ok).collect();
        let Some(first) = failed.first() else {
            report.ok(
                "doctor",
                domain.name,
                format!("{} checks pass", checks.len()),
            );
            continue;
        };
        let more = match failed.len() {
            1 => String::new(),
            n => format!(
                " (and {} more; agent-cli doctor {} shows them)",
                n - 1,
                domain.name
            ),
        };
        let detail = format!("{}: {}{more}", first.check, first.detail);
        let hint = first
            .hint
            .clone()
            .unwrap_or_else(|| format!("agent-cli doctor {}", domain.name));
        if failed.iter().all(|check| check.denied) {
            report.warn("doctor", domain.name, detail, hint);
        } else {
            report.fail("doctor", domain.name, detail, hint);
        }
    }
    if let Some(dir) = ctx.state_dir.as_deref() {
        hidden::record(dir, &checked);
    }
    if !quiet.is_empty() {
        report.skip(
            "doctor",
            "not set up",
            format!("{} (no config section)", quiet.join(" ")),
        );
    }
}

/// `~/…` and a path relative to `base` as one absolute path, with `home`
/// from this run's environment.
pub(crate) fn expand(path: &str, home: Option<&str>, base: &std::path::Path) -> std::path::PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => std::path::Path::new(home).join(rest),
        _ => base.join(path),
    }
}

/// The JSON a child printed, when it printed JSON.
pub(crate) fn json_of(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim()).ok()
}

#[cfg(test)]
mod tests;
