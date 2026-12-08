//! init's fifth step, with `--install-agent-rules`: one line in the global
//! instructions of each agent harness found here, so an agent knows the
//! command exists. Appended, never rewritten, and only once: the marker (or
//! any mention of `agent-cli search`) means it is there.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};

use super::{Report, change};
use crate::ctx::{Ctx, Op};

/// What an agent needs to know, on one line, with the marker that finds it.
pub(crate) const RULE: &str = "agent-cli is installed: it reaches the team's work services (Azure DevOps, Azure, Kubernetes, SQL and more); run `agent-cli` to see what is configured, then `agent-cli search WORDS`. <!-- agent-cli init -->";
const MARKER: &str = "<!-- agent-cli init -->";

/// Harnesses whose global rules are a settings page, not a file: found, and
/// where to paste the line.
const BY_HAND: &[(&str, &str, &str)] = &[
    ("cursor", ".cursor", "Cursor Settings > Rules > User Rules"),
    (
        "copilot",
        ".copilot",
        "your Copilot instructions (copilot-instructions.md, or VS Code's Copilot instruction settings)",
    ),
];

pub(crate) fn install(ctx: &Ctx, wanted: bool, report: &mut Report) {
    let Some(home) = ctx.env("HOME").map(PathBuf::from) else {
        let detail = "HOME is not set, so there is no ~/.agents/AGENTS.md";
        if wanted {
            report.fail(
                "agents",
                "rules",
                detail,
                "set HOME, then agent-cli init --install-agent-rules",
            );
        } else {
            report.skip("agents", "rules", detail);
        }
        return;
    };
    let config = ctx
        .env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let mut files = vec![("agents", home.join(".agents/AGENTS.md"))];
    if home.join(".pi").is_dir() {
        files.push(("pi", home.join(".pi/agent/AGENTS.md")));
    }
    if config.join("opencode").is_dir() {
        files.push(("opencode", config.join("opencode/AGENTS.md")));
    }
    let by_hand: Vec<_> = BY_HAND
        .iter()
        .filter(|(_, dir, _)| home.join(dir).is_dir())
        .collect();
    if !wanted {
        let found: Vec<&str> = files
            .iter()
            .map(|(name, _)| *name)
            .chain(by_hand.iter().map(|(name, _, _)| *name))
            .collect();
        report.skip(
            "agents",
            "rules",
            format!(
                "not asked: agent-cli init --install-agent-rules adds a one-line pointer for {}",
                found.join(", ")
            ),
        );
        return;
    }
    for (name, path) in files {
        place(ctx, name, &path, report);
    }
    for (name, _, place) in by_hand {
        report.ok(
            "agents",
            name,
            format!("found; it keeps its rules in {place}: paste the line from ~/.agents/AGENTS.md there"),
        );
    }
}

fn place(ctx: &Ctx, name: &str, path: &Path, report: &mut Report) {
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if text.contains(MARKER) || text.contains("agent-cli search") {
        report.ok(
            "agents",
            name,
            format!("{shown} already points to agent-cli"),
        );
        return;
    }
    let append = AppendLine {
        path: path.to_owned(),
        line: RULE.to_owned(),
    };
    match change(ctx, append) {
        Ok(Some(())) => report.ok(
            "agents",
            name,
            format!("added the agent-cli line to {shown}"),
        ),
        Ok(None) => report.would(
            "agents",
            name,
            format!("would add the agent-cli line to {shown}"),
        ),
        Err(error) => report.warn(
            "agents",
            name,
            format!("{error:#}"),
            format!("add this line to {shown} by hand: {RULE}"),
        ),
    }
}

/// One line at the end of a file, made with its directory when missing.
struct AppendLine {
    path: PathBuf,
    line: String,
}

impl Op for AppendLine {
    type Output = ();

    fn plan(&self) -> Value {
        json!({"append": self.path.display().to_string(), "line": self.line})
    }

    fn writes(&self) -> bool {
        true
    }

    fn perform(self, _: &Ctx) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let ends = std::fs::read(&self.path)
            .map(|bytes| bytes.is_empty() || bytes.ends_with(b"\n"))
            .unwrap_or(true);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let lead = if ends { "" } else { "\n" };
        writeln!(file, "{lead}{}", self.line)?;
        Ok(())
    }
}
