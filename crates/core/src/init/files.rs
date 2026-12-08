//! init's third step: the team's config beside the person's own, the
//! person's `config.toml` including it, and the team's shared logins read
//! from Key Vault into RAM.
//!
//! The person's file is theirs: init adds `[core] include` (and `vault`) to
//! it only where the result parses to the same table plus those keys, and
//! otherwise says what to add by hand.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value as Json, json};
use toml::{Table, Value};

use super::{Args, Report, change, expand};
use crate::config::Config;
use crate::ctx::{Ctx, Op};
use crate::error::describe;
use crate::http::Request;
use crate::{output, vault};

/// The secret in `--vault` that may hold the team's whole config: what lets
/// a teammate start from one vault name.
pub(crate) const TEAM_SECRET: &str = "agentcli-team-config";
/// The include init writes: relative, so it is the file beside config.toml.
const TEAM_FILE: &str = "team.toml";

/// A whole file, replaced in one step (0600): `--dry-run` shows the path.
pub(crate) struct WriteFile {
    pub(crate) path: PathBuf,
    pub(crate) text: String,
}

impl Op for WriteFile {
    type Output = ();

    fn plan(&self) -> Json {
        json!({"write": self.path.display().to_string()})
    }

    fn writes(&self) -> bool {
        true
    }

    fn perform(self, _: &Ctx) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        output::write_private(&self.path, self.text.as_bytes())
    }
}

/// The team's file and the person's `config.toml`; the config read again
/// when either changed.
pub(crate) fn bootstrap(
    ctx: &Ctx,
    args: &Args,
    signed_in: bool,
    report: &mut Report,
) -> Option<Config> {
    let path = ctx.config().path().to_owned();
    let Some(dir) = path.parent().filter(|_| path.is_absolute()) else {
        report.skip(
            "config",
            "config.toml",
            format!(
                "the config is {}: there is no file to write",
                path.display()
            ),
        );
        return None;
    };
    let team = dir.join(TEAM_FILE);
    let (team_text, mut changed) = match team_source(ctx, args, signed_in, &team, report) {
        Some((from, text)) => match place_team(ctx, &team, &from, text, report) {
            Some((text, wrote)) => (Some(text), wrote),
            None => (None, false),
        },
        None => (std::fs::read_to_string(&team).ok(), false),
    };
    let own = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            report.fail(
                "config",
                "config.toml",
                format!("cannot read {}: {error}", path.display()),
                format!(
                    "fix the file's permissions ({}), then `agent-cli init` again",
                    path.display()
                ),
            );
            return None;
        }
    };
    let home = ctx.env("HOME");
    let team_vault = team_text.as_deref().and_then(core_vault);
    let wants = Wants {
        include: team_text.is_some(),
        vault: args.vault.as_deref().filter(|_| team_vault.is_none()),
    };
    let text = match own_config(own.as_deref(), &wants, &team, dir, home.as_deref()) {
        Ok(Plan::Same(note)) => {
            report.ok("config", "config.toml", format!("{}{note}", path.display()));
            own
        }
        Ok(Plan::Partly(why, hint)) => {
            report.warn("config", "config.toml", why, hint);
            own
        }
        Ok(Plan::Write(text, what)) => {
            let write = WriteFile {
                path: path.clone(),
                text: text.clone(),
            };
            let mut wrote_own = false;
            match change(ctx, write) {
                Ok(Some(())) => {
                    wrote_own = true;
                    changed = true;
                    report.ok(
                        "config",
                        "config.toml",
                        format!("{what} {}", path.display()),
                    );
                }
                Ok(None) => report.would(
                    "config",
                    "config.toml",
                    format!("would {what} {}", path.display()),
                ),
                Err(error) => report.fail(
                    "config",
                    "config.toml",
                    format!("{error:#}"),
                    "check the directory's permissions",
                ),
            }
            if wrote_own { Some(text) } else { own }
        }
        Err(why) => {
            let mut lines = Vec::new();
            if wants.include {
                lines.push(format!("include = [\"{TEAM_FILE}\"]"));
            }
            if let Some(vault) = wants.vault {
                lines.push(format!("vault = \"{vault}\""));
            }
            report.warn(
                "config",
                "config.toml",
                format!("{} was left as it is: {why}", path.display()),
                format!("add under [core] in it: {}", lines.join(" and ")),
            );
            own
        }
    };
    changed.then(|| ctx.config().reread(text.as_deref()))
}

/// The team's config this run brings, and where from: `--team-config`, else
/// (with no team file yet) the vault's [`TEAM_SECRET`].
fn team_source(
    ctx: &Ctx,
    args: &Args,
    signed_in: bool,
    team: &Path,
    report: &mut Report,
) -> Option<(String, String)> {
    if let Some(source) = &args.team_config {
        let read = if source.starts_with("https://") {
            ctx.read(Request::get(source)).map(|answer| answer.body)
        } else if source.contains("://") {
            Err(anyhow::anyhow!(
                "only an https:// URL or a file path is read"
            ))
        } else {
            let file = expand(source, ctx.env("HOME").as_deref(), Path::new(""));
            std::fs::read_to_string(&file).map_err(Into::into)
        };
        return match read {
            Ok(text) => Some((source.clone(), text)),
            Err(error) => {
                report.fail(
                    "config",
                    "team.toml",
                    format!("cannot read {source}: {error:#}"),
                    "check the path or URL, then agent-cli init --team-config PATH",
                );
                None
            }
        };
    }
    if team.is_file() {
        report.ok(
            "config",
            "team.toml",
            format!(
                "{} (install.sh or --team-config replaces it)",
                team.display()
            ),
        );
        return None;
    }
    let Some(vault) = &args.vault else {
        report.skip(
            "config",
            "team.toml",
            "no team config: --team-config PATH|URL or --vault VAULT names one",
        );
        return None;
    };
    if !signed_in {
        report.skip(
            "config",
            "team.toml",
            format!("{vault}/{TEAM_SECRET} waits for the az login"),
        );
        return None;
    }
    match vault::read(ctx, "team config", &vault.to_ascii_lowercase(), TEAM_SECRET) {
        Ok(secret) => Some((format!("{vault}/{TEAM_SECRET}"), secret.expose().to_owned())),
        Err(error) => {
            let (_, message, hint) = describe(&error);
            let lower = message.to_ascii_lowercase();
            if lower.contains("not found") || lower.contains("404") {
                report.ok(
                    "config",
                    "team.toml",
                    format!("{vault} holds no {TEAM_SECRET}: config.toml reads the team's logins from {vault} ([core] vault)"),
                );
            } else {
                report.warn(
                    "config",
                    "team.toml",
                    message,
                    hint.unwrap_or_else(|| "az login, then `agent-cli init` again".to_owned()),
                );
            }
            None
        }
    }
}

/// Writes the team's file when it is TOML and differs: its text and whether
/// it was written, or `None` when it could not be used.
fn place_team(
    ctx: &Ctx,
    team: &Path,
    from: &str,
    text: String,
    report: &mut Report,
) -> Option<(String, bool)> {
    if let Err(error) = text.parse::<Table>() {
        let why = error.message().to_owned();
        report.fail(
            "config",
            "team.toml",
            format!("{from} is not TOML: {why}"),
            "fix it at its source, then `agent-cli init` again",
        );
        return None;
    }
    if std::fs::read_to_string(team).is_ok_and(|old| old == text) {
        report.ok(
            "config",
            "team.toml",
            format!("{} is already {from}", team.display()),
        );
        return Some((text, false));
    }
    let write = WriteFile {
        path: team.to_owned(),
        text: text.clone(),
    };
    match change(ctx, write) {
        Ok(Some(())) => {
            report.ok(
                "config",
                "team.toml",
                format!("wrote {} from {from}", team.display()),
            );
            Some((text, true))
        }
        Ok(None) => {
            report.would(
                "config",
                "team.toml",
                format!("would write {} from {from}", team.display()),
            );
            Some((text, false))
        }
        Err(error) => {
            report.fail(
                "config",
                "team.toml",
                format!("{error:#}"),
                "check the directory's permissions",
            );
            None
        }
    }
}

fn core_vault(text: &str) -> Option<String> {
    let table = text.parse::<Table>().ok()?;
    let vault = table.get("core")?.get("vault")?.as_str()?.trim();
    (!vault.is_empty()).then(|| vault.to_owned())
}

/// What the person's file needs.
#[derive(Debug, Default)]
pub(crate) struct Wants<'a> {
    /// `[core] include` naming the team file.
    pub(crate) include: bool,
    pub(crate) vault: Option<&'a str>,
}

/// What to do with the person's file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Nothing; a note on what it already has.
    Same(String),
    /// Write this text, which does what the words say.
    Write(String, String),
    /// Nothing safely: it includes other files and not the team's. Why, and
    /// the fix.
    Partly(String, String),
}

/// The person's `config.toml` with what `wants` adds: a new file when there
/// is none. An `Err` says why the file could not be changed safely.
pub(crate) fn own_config(
    text: Option<&str>,
    wants: &Wants,
    team: &Path,
    dir: &Path,
    home: Option<&str>,
) -> Result<Plan, String> {
    let old: Table = match text {
        Some(text) => text
            .parse()
            .map_err(|error: toml::de::Error| format!("it does not parse ({})", error.message()))?,
        None => Table::new(),
    };
    let core = old.get("core").and_then(Value::as_table);
    let mut add = Vec::new();
    let mut partly = None;
    if wants.include {
        let names: Vec<&str> = match core.and_then(|core| core.get("include")) {
            Some(Value::String(one)) => vec![one.as_str()],
            Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let named = names.iter().any(|name| expand(name, home, dir) == team);
        if names.is_empty() {
            add.push((
                "include",
                Value::Array(vec![Value::String(TEAM_FILE.to_owned())]),
            ));
        } else if !named {
            partly = Some((
                format!(
                    "its [core] include names {} but not {}",
                    names.join(", "),
                    team.display()
                ),
                format!("add \"{TEAM_FILE}\" to [core] include in it"),
            ));
        }
    }
    let has_vault = core.and_then(|core| core.get("vault")).is_some();
    if let Some(vault) = wants.vault.filter(|_| !has_vault) {
        add.push(("vault", Value::String(vault.to_owned())));
    }
    if add.is_empty() {
        return Ok(match partly {
            Some((why, hint)) => Plan::Partly(why, hint),
            None if text.is_none() => Plan::Same(
                " does not exist; nothing names a team config or vault for it".to_owned(),
            ),
            None if wants.include => Plan::Same(format!(" includes {}", team.display())),
            None => Plan::Same(String::new()),
        });
    }
    let lines: Vec<String> = add
        .iter()
        .map(|(key, value)| format!("{key} = {value}"))
        .collect();
    let what = format!(
        "{} [core] {} in",
        if text.is_none() { "wrote" } else { "added" },
        lines.join(", ")
    );
    let new = match text {
        None => format!("{NEW_FILE}[core]\n{}\n", lines.join("\n")),
        Some(text) => inserted(text, core.is_some(), &lines)?,
    };
    let mut expected = old.clone();
    let section = expected
        .entry("core")
        .or_insert_with(|| Value::Table(Table::new()));
    if let Value::Table(section) = section {
        for (key, value) in add {
            section.insert(key.to_owned(), value);
        }
    }
    match new.parse::<Table>() {
        Ok(parsed) if parsed == expected => Ok(Plan::Write(new, what)),
        _ => Err("adding the keys would change something else in it".to_owned()),
    }
}

const NEW_FILE: &str = "# Your own agent-cli settings (agent-cli init wrote this file). A key here
# replaces the team's (team.toml, beside it, which install.sh replaces on
# every run), and an entry with the same name ([[sql.connection]] name =
# \"...\") changes only the keys it sets. `agent-cli config` shows what is read.
";

/// `lines` added to `text` as plain lines: right under its `[core]` header,
/// else as a new `[core]` before the first table (so no top-level key moves
/// into it), else at the end.
fn inserted(text: &str, has_core: bool, lines: &[String]) -> Result<String, String> {
    let all: Vec<&str> = text.lines().collect();
    let block = lines.join("\n");
    let header = |line: &str| {
        line.trim_start()
            .strip_prefix("[core]")
            .is_some_and(|rest| rest.trim().is_empty() || rest.trim_start().starts_with('#'))
    };
    let (at, piece) = if has_core {
        let at = all
            .iter()
            .position(|line| header(line))
            .ok_or("its [core] is not a plain [core] table")?;
        (at + 1, block)
    } else {
        match all
            .iter()
            .position(|line| line.trim_start().starts_with('['))
        {
            Some(at) => (at, format!("[core]\n{block}\n")),
            None => (all.len(), format!("\n[core]\n{block}")),
        }
    };
    let mut out: Vec<String> = all[..at].iter().map(|line| (*line).to_owned()).collect();
    out.push(piece);
    out.extend(all[at..].iter().map(|line| (*line).to_owned()));
    Ok(format!("{}\n", out.join("\n")))
}

/// `agent-cli config pull` as one row: every `*_kv` login read into RAM,
/// or how many of them this login could read; partial access is a yellow,
/// not a failure, since a teammate may need only some of them.
pub(crate) fn pull(ctx: &Ctx, signed_in: bool, report: &mut Report) {
    if let Some(problem) = ctx.config().problem() {
        let path = ctx.config().path().display();
        report.fail(
            "config",
            "shared logins",
            problem.to_owned(),
            format!("fix {path}; agent-cli config example shows every key"),
        );
        return;
    }
    let keys = vault::kv_keys(ctx.config()).len();
    if keys == 0 {
        report.ok(
            "config",
            "shared logins",
            "no *_kv key in the config: nothing to read from Key Vault",
        );
        return;
    }
    if !signed_in {
        report.skip(
            "config",
            "shared logins",
            format!("{keys} *_kv logins wait for the az login"),
        );
        return;
    }
    if ctx.globals().dry_run {
        report.would(
            "config",
            "shared logins",
            format!(
                "would read {keys} *_kv logins from Key Vault into RAM (agent-cli config pull)"
            ),
        );
        return;
    }
    let rows = match vault::pull_rows(ctx) {
        Ok(rows) => rows,
        Err(error) => {
            let (_, message, hint) = describe(&error);
            report.fail(
                "config",
                "shared logins",
                message,
                hint.unwrap_or_else(|| "agent-cli config pull".to_owned()),
            );
            return;
        }
    };
    let failed: Vec<&Json> = rows.iter().filter(|row| row["ok"] == false).collect();
    let kept = match &ctx.secrets {
        Some(path) => format!("kept in RAM, {}", path.display()),
        None => "for this run only".to_owned(),
    };
    let read = rows.len() - failed.len();
    let Some(first) = failed.first() else {
        report.ok(
            "config",
            "shared logins",
            format!("read {read} from Key Vault ({kept})"),
        );
        return;
    };
    let names: Vec<String> = failed
        .iter()
        .map(|row| {
            format!(
                "{}.{}",
                row["section"].as_str().unwrap_or("?"),
                row["key"].as_str().unwrap_or("?")
            )
        })
        .collect();
    let hint = first["hint"]
        .as_str()
        .map_or_else(|| "agent-cli config pull".to_owned(), str::to_owned);
    report.warn(
        "config",
        "shared logins",
        format!(
            "read {read} of {} ({kept}); not read: {}",
            rows.len(),
            names.join(", ")
        ),
        hint,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(text: Option<&str>, include: bool, vault: Option<&str>) -> Result<Plan, String> {
        let dir = Path::new("/home/someone/.config/agent-cli");
        let wants = Wants { include, vault };
        own_config(
            text,
            &wants,
            &dir.join("team.toml"),
            dir,
            Some("/home/someone"),
        )
    }

    fn written(plan: Result<Plan, String>) -> String {
        match plan {
            Ok(Plan::Write(text, _)) => text,
            other => panic!("not a write: {other:?}"),
        }
    }

    #[test]
    fn a_missing_config_is_written_with_the_include_and_the_vault() {
        let text = written(plan(None, true, Some("kv-contoso-shared")));
        let table: Table = text.parse().unwrap();
        assert_eq!(
            table["core"]["include"],
            Value::Array(vec![Value::String("team.toml".into())])
        );
        assert_eq!(table["core"]["vault"].as_str(), Some("kv-contoso-shared"));
        assert!(text.starts_with("# Your own agent-cli settings"), "{text}");
    }

    #[test]
    fn the_include_goes_under_an_existing_core_header_and_keeps_everything_else() {
        let old = "# mine\n[core]  # the core\nproxy = \"http://proxy.contoso.example:8080\"\n\n[ado]\norg = \"contoso\"\n";
        let text = written(plan(Some(old), true, None));
        assert_eq!(
            text,
            "# mine\n[core]  # the core\ninclude = [\"team.toml\"]\nproxy = \"http://proxy.contoso.example:8080\"\n\n[ado]\norg = \"contoso\"\n"
        );
    }

    #[test]
    fn a_file_without_core_gets_one_before_its_first_table_so_top_level_keys_stay() {
        let old = "title = \"mine\"\n[ado]\norg = \"contoso\"\n";
        let text = written(plan(Some(old), true, None));
        assert_eq!(
            text,
            "title = \"mine\"\n[core]\ninclude = [\"team.toml\"]\n\n[ado]\norg = \"contoso\"\n"
        );
        let only_keys = written(plan(Some("title = \"mine\"\n"), true, None));
        assert_eq!(
            only_keys.parse::<Table>().unwrap()["title"].as_str(),
            Some("mine")
        );
    }

    #[test]
    fn an_include_that_already_names_the_team_file_any_way_is_left_alone() {
        for include in [
            "\"team.toml\"",
            "[\"~/.config/agent-cli/team.toml\"]",
            "[\"other.toml\", \"/home/someone/.config/agent-cli/team.toml\"]",
        ] {
            let old = format!("[core]\ninclude = {include}\n");
            assert!(
                matches!(plan(Some(&old), true, None), Ok(Plan::Same(_))),
                "{include}"
            );
        }
    }

    #[test]
    fn an_include_of_other_files_only_is_reported_not_rewritten() {
        let old = "[core]\ninclude = [\"other.toml\"]\n";
        let Ok(Plan::Partly(why, hint)) = plan(Some(old), true, None) else {
            panic!("not partly");
        };
        assert!(why.contains("other.toml"), "{why}");
        assert!(hint.contains("team.toml"), "{hint}");
    }

    #[test]
    fn a_vault_already_set_is_kept_and_a_file_it_cannot_edit_safely_is_refused() {
        let old = "[core]\nvault = \"kv-mine\"\n";
        assert!(matches!(
            plan(Some(old), false, Some("kv-contoso-shared")),
            Ok(Plan::Same(_))
        ));
        // Dotted keys hold [core] without a header to write under.
        let dotted = "core.proxy = \"none\"\n";
        assert!(
            plan(Some(dotted), true, None)
                .unwrap_err()
                .contains("not a plain [core]")
        );
        assert!(
            plan(Some("[core\n"), true, None)
                .unwrap_err()
                .contains("does not parse")
        );
    }

    #[test]
    fn a_multiline_string_that_looks_like_a_header_is_caught_by_the_reparse() {
        let old = "note = '''\n[core]\n'''\n[core]\nproxy = \"none\"\n";
        // The first "[core]" line is inside the string: adding there changes
        // the string, which the reparse sees.
        assert!(plan(Some(old), true, None).is_err());
    }
}
