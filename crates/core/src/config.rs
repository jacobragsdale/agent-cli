//! One config file, read once, with each domain taking only its own section.
//!
//! In the source TUIs any config error killed every command. Here the file is
//! parsed to a TOML table up front, and a domain deserializes its `[section]`
//! only when a command asks for it, so a broken `[sql]` cannot stop `ado`.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::de::DeserializeOwned;
use serde_json::json;
use toml::{Table, Value};

use crate::ctx::Ctx;
use crate::error::{Exit, Failure};
use crate::layers::{Included, Problem, layered};
use crate::output;
use crate::policy::Policy;
use crate::secret::{redact, sensitive_key};

/// `config.example.toml`, built in: an installed binary has no checkout to
/// point at, so `agent-cli config example` prints it.
const EXAMPLE: &str = include_str!("../../../config.example.toml");

/// A team's config, compiled into a binary built for people without a file:
/// `AGENT_CLI_BUILTIN_CONFIG=/abs/config.toml cargo build --release --features
/// agent-cli/builtin-config`. A file on disk still wins, whole.
#[cfg(feature = "builtin-config")]
const BUILTIN: Option<&str> = Some(include_str!(env!(
    "AGENT_CLI_BUILTIN_CONFIG",
    "set AGENT_CLI_BUILTIN_CONFIG to the absolute path of the config.toml to build in"
)));
#[cfg(not(feature = "builtin-config"))]
const BUILTIN: Option<&str> = None;

/// Domains whose keys live in another domain's section, in the example and
/// for `policy`.
pub(crate) const EXAMPLE_ALIASES: &[(&str, &str)] = &[
    ("kv", "azure"),
    ("acr", "azure"),
    ("aks", "azure"),
    ("aisearch", "azure"),
    ("arm", "azure"),
    ("net", "azure"),
    ("lake", "azure"),
    ("entra", "azure"),
    ("dd", "datadog"),
];

pub struct Config {
    path: PathBuf,
    found: bool,
    /// The parsed file over what it includes, or why it could not be read,
    /// for whichever domain asks.
    table: Result<Table, Problem>,
    /// What `[core] include` named, found or not.
    included: Vec<Included>,
    /// `AGENT_CLI_*` variables, captured at load so tests need not touch the
    /// process environment.
    env: Vec<(String, String)>,
    /// False only when a real load found no `az` profile on this machine.
    az: bool,
}

impl Config {
    /// `$AGENT_CLI_CONFIG`, else `$XDG_CONFIG_HOME/agent-cli/config.toml`, else
    /// `~/.config/agent-cli/config.toml` (on macOS too). A missing file is the
    /// built-in config, if there is one, else an empty config.
    #[must_use]
    pub fn load() -> Self {
        let path = crate::runtime::config_path();
        let named = std::env::var_os("AGENT_CLI_CONFIG").is_some_and(|path| !path.is_empty());
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            // No default file is an empty config; a file AGENT_CLI_CONFIG
            // names and that is not there is a typo.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !named => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(format!(
                "{} does not exist, and AGENT_CLI_CONFIG names it",
                path.display()
            )),
            Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        };
        let env = std::env::vars()
            .filter(|(name, _)| name.starts_with("AGENT_CLI_"))
            .collect();
        let mut config = match (text, BUILTIN) {
            (Ok(None), Some(builtin)) => Self::parse("the built-in config", Some(builtin), env),
            (Ok(text), _) => Self::parse(path, text.as_deref(), env),
            (Err(error), _) => Self {
                path,
                found: true,
                table: Err(Problem::plain(error)),
                included: Vec::new(),
                env,
                az: true,
            },
        };
        config.az = crate::runtime::az_profile_here();
        config
    }

    /// Whether `az` has a profile here, so the Azure domains work without an
    /// `[azure]` section; true for a config made from text, as in tests.
    #[must_use]
    pub fn az_profile(&self) -> bool {
        self.az
    }

    /// A config from text (`None` for a missing file) and a set of variables,
    /// over the files its `[core] include` names (read from disk, beside
    /// `path` when relative).
    #[must_use]
    pub fn parse(path: impl Into<PathBuf>, text: Option<&str>, env: Vec<(String, String)>) -> Self {
        let path = path.into();
        let raw = text.unwrap_or_default();
        let (table, included) = match raw.parse::<Table>() {
            Ok(table) => {
                let (table, included) = layered(&path, raw, table);
                let table = table
                    .and_then(|mut table| crate::vault::name_secrets(&mut table).map(|()| table));
                (table, included)
            }
            Err(error) => (
                Err(Problem::plain(format!(
                    "cannot parse {}: {error}",
                    path.display()
                ))),
                Vec::new(),
            ),
        };
        Self {
            path,
            found: text.is_some(),
            table,
            included,
            env,
            az: true,
        }
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::parse("config.toml", None, Vec::new())
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// False when there is no file and every section is empty.
    #[must_use]
    pub fn found(&self) -> bool {
        self.found
    }

    /// Why the file could not be used, if it could not.
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        self.table
            .as_ref()
            .err()
            .map(|problem| problem.message.as_str())
    }

    /// True when the file has a `[name]` section or a variable overrides one.
    #[must_use]
    pub fn has_section(&self, name: &str) -> bool {
        let prefix = env_prefix(name);
        self.table
            .as_ref()
            .is_ok_and(|table| table.contains_key(name))
            || self.env.iter().any(|(key, _)| key.starts_with(&prefix))
    }

    /// The `[name]` section as `T`, with every `AGENT_CLI_<NAME>_<KEY>`
    /// variable replacing that scalar key. A missing section deserializes from
    /// an empty table, so a `T` with defaults works without one. Any problem is
    /// exit 3, naming the section and the file.
    /// `read_only` at the top of the section is core's (see
    /// [`Config::read_only`]), so it is taken out before `T` sees it.
    pub fn section<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        self.typed(name, true)
    }

    fn typed<T: DeserializeOwned>(&self, name: &str, strip: bool) -> Result<T> {
        let path = self.path.display();
        let fix =
            format!("fix [{name}] in {path}; `agent-cli config example {name}` shows every key");
        let table = self.table()?;
        let mut section = match table.get(name) {
            Some(Value::Table(section)) => section.clone(),
            None => Table::new(),
            Some(_) => {
                return Err(Failure::setup(format!("[{name}] in {path} is not a table"))
                    .hint(fix)
                    .into());
            }
        };
        let prefix = env_prefix(name);
        // Keys the file lacks, typed by guess; kept as text if the guess fails.
        let mut guessed = Vec::new();
        for (variable, raw) in &self.env {
            let Some(key) = variable.strip_prefix(&prefix) else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            if key == "read_only" || key == "policy" {
                return Err(read_only_variable(variable));
            }
            let value = override_value(section.get(&key), raw).ok_or_else(|| {
                Failure::setup(format!(
                    "{variable}={raw} does not fit [{name}] {key} in {path}"
                ))
                .hint(format!(
                    "give {variable} a value of the same type as {key}, or unset it"
                ))
            })?;
            if !section.contains_key(&key) {
                guessed.push((key.clone(), raw));
            }
            // A credential set by a variable replaces the file's source of
            // it, so AGENT_CLI_ADO_PAT works beside a team's pat_kv.
            let stem = ["_env", "_cmd", "_kv"]
                .iter()
                .find_map(|suffix| key.strip_suffix(suffix))
                .unwrap_or(&key)
                .to_owned();
            if crate::secret::sensitive_key(&stem) || stem == "pat" {
                for sibling in [
                    stem.clone(),
                    format!("{stem}_env"),
                    format!("{stem}_cmd"),
                    format!("{stem}_kv"),
                ] {
                    if sibling != key {
                        section.remove(&sibling);
                    }
                }
            }
            section.insert(key, value);
        }
        if strip {
            section.remove("read_only");
            section.remove("policy");
        }
        let typed = Value::Table(section.clone()).try_into();
        let answer = match typed {
            Err(_) if !guessed.is_empty() => {
                // A project named "2024" or "1" is a string, not a number or bool.
                // ponytail: all guesses turn to text at once, so a numeric-looking
                // name beside a real number, both missing from the file, still
                // fails; adding either key to the file pins its type.
                for (key, raw) in guessed {
                    section.insert(key, Value::String(raw.clone()));
                }
                Value::Table(section).try_into()
            }
            typed => typed,
        };
        answer.map_err(|error: toml::de::Error| {
            Failure::setup(format!("[{name}] in {path}: {}", error.message()))
                .hint(fix)
                .into()
        })
    }
}

impl Config {
    /// The merged file; a file that cannot be read or parsed (or a missing
    /// include) stops every section, not one.
    pub(crate) fn table(&self) -> Result<&Table> {
        let path = self.path.display();
        self.table.as_ref().map_err(|problem| {
            let hint = problem.hint.clone().unwrap_or_else(|| format!(
                "fix the file {path} (no section can be read until it parses); `agent-cli config example` shows every key"
            ));
            Failure::setup(problem.message.clone()).hint(hint).into()
        })
    }

    /// The policy at the top of `[name]`, from `policy` or the older
    /// `read_only`: `None` when neither is set. No variable may set either,
    /// since a variable is what an agent can set; a person changes it in
    /// their own file.
    pub(crate) fn policy(&self, name: &str) -> Result<Option<Policy>> {
        let prefix = env_prefix(name);
        if let Some((variable, _)) = self.env.iter().find(|(variable, _)| {
            variable.strip_prefix(&prefix).is_some_and(|rest| {
                rest.eq_ignore_ascii_case("read_only") || rest.eq_ignore_ascii_case("policy")
            })
        }) {
            return Err(read_only_variable(variable));
        }
        let path = self.path.display();
        let section = self.table()?.get(name);
        let read_only = match section.and_then(|section| section.get("read_only")) {
            None => None,
            Some(Value::Boolean(flag)) => Some(*flag),
            Some(_) => {
                return Err(Failure::setup(format!(
                    "[{name}] read_only in {path} is not true or false"
                ))
                .into());
            }
        };
        let policy = match section.and_then(|section| section.get("policy")) {
            None => None,
            Some(value) => Some(value.as_str().and_then(Policy::parse).ok_or_else(|| {
                Failure::setup(format!(
                    "[{name}] policy in {path} is not \"allow\", \"confirm\" or \"read_only\""
                ))
            })?),
        };
        Ok(Policy::entry(
            &format!("[{name}] in {path}"),
            policy,
            read_only,
        )?)
    }

    /// A string key of `[core]`, such as `releases`, with its
    /// `AGENT_CLI_CORE_<KEY>` variable applied as every section's is (so
    /// `AGENT_CLI_CORE_PROXY` picks the proxy for one call).
    pub(crate) fn core(&self, key: &str) -> Option<String> {
        let variable = format!("{}{}", env_prefix("core"), key.to_ascii_uppercase());
        let set = self.env.iter().find(|(name, _)| *name == variable);
        let value = match set {
            Some((_, value)) => value.trim(),
            None => self
                .table
                .as_ref()
                .ok()?
                .get("core")?
                .get(key)?
                .as_str()?
                .trim(),
        };
        (!value.is_empty()).then(|| value.to_owned())
    }

    /// The four credential forms (`KEY`, `KEY_env`, `KEY_cmd`, `KEY_kv`) under
    /// `[core]`, where any `AGENT_CLI_CORE_<KEY>*` variable replaces the
    /// file's other forms for that credential.
    pub(crate) fn core_credential(&self, stem: &str) -> [Option<String>; 4] {
        let forms = [
            stem.to_owned(),
            format!("{stem}_env"),
            format!("{stem}_cmd"),
            format!("{stem}_kv"),
        ];
        let env_value = |key: &str| {
            let variable = format!("{}{}", env_prefix("core"), key.to_ascii_uppercase());
            self.env
                .iter()
                .find(|(name, _)| *name == variable)
                .map(|(_, value)| value.trim())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let from_env: [Option<String>; 4] = forms.each_ref().map(|k| env_value(k));
        if from_env.iter().any(Option::is_some) {
            return from_env;
        }
        forms.map(|k| self.core(&k))
    }

    /// The file's new `text`, same variables: what `init` sees after writing.
    pub(crate) fn reread(&self, text: Option<&str>) -> Self {
        let mut parsed = Self::parse(self.path.clone(), text, self.env.clone());
        parsed.az = self.az;
        parsed
    }

    /// The merged file, when it could be read.
    pub(crate) fn merged(&self) -> Option<&Table> {
        self.table.as_ref().ok()
    }
}

fn read_only_variable(variable: &str) -> anyhow::Error {
    Failure::setup(format!("{variable} cannot set read_only or policy"))
        .hint("unset it; only policy (or read_only) on the entry in your own config.toml changes it (`agent-cli config` shows where it is set)")
        .into()
}

impl Config {
    /// What `agent-cli config` prints: the file, each section as the domains
    /// read it (variables applied, credentials masked), and every
    /// `AGENT_CLI_*` variable by name with the key it sets. Never the value a
    /// variable holds, which may be a secret.
    pub(crate) fn describe(&self) -> serde_json::Value {
        let mut names: Vec<String> = match &self.table {
            Ok(table) => table.keys().cloned().collect(),
            Err(_) => Vec::new(),
        };
        let known: Vec<String> = example_sections()
            .into_iter()
            .chain(["dd"])
            .map(str::to_owned)
            .chain(names.clone())
            .collect();
        let mut variables = Vec::new();
        for (variable, _) in &self.env {
            let section = known
                .iter()
                .find(|section| variable.starts_with(&env_prefix(section)));
            let Some(section) = section else {
                variables.push(json!({"variable": variable}));
                continue;
            };
            let key = variable[env_prefix(section).len()..].to_ascii_lowercase();
            variables.push(json!({"variable": variable, "section": section, "key": key}));
            if !names.contains(section) {
                names.push(section.clone());
            }
        }
        let sections: serde_json::Map<String, serde_json::Value> = names
            .into_iter()
            .map(|name| {
                let value = match self.typed::<Table>(&name, false) {
                    Ok(table) => mask(serde_json::to_value(table).unwrap_or_default()),
                    Err(error) => json!({"problem": format!("{error:#}")}),
                };
                (name, value)
            })
            .collect();
        let include: Vec<serde_json::Value> = self
            .included
            .iter()
            .map(|file| json!({"path": file.path.display().to_string(), "exists": file.found}))
            .collect();
        json!({
            "path": self.path.display().to_string(),
            "exists": self.found,
            "problem": self.problem(),
            "include": include,
            "sections": sections,
            "variables": variables,
        })
    }
}

/// A section with every literal credential masked. `*_env` keys name a
/// variable and `*_kv` keys a vault's secret, and stay; `*_cmd` keys are masked, as `Credential::source` does,
/// since a command line can carry the secret itself.
fn mask(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value as Json;
    match value {
        Json::String(text) => Json::String(redact(&text)),
        Json::Array(items) => Json::Array(items.into_iter().map(mask).collect()),
        Json::Object(map) => Json::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let secret = !key.ends_with("_env")
                        && !key.ends_with("_kv")
                        && (sensitive_key(&key) || key == "pat" || key.ends_with("_cmd"));
                    let value = if secret && !value.is_object() && !value.is_array() {
                        Json::String("***".to_owned())
                    } else {
                        mask(value)
                    };
                    (key, value)
                })
                .collect(),
        ),
        other => other,
    }
}

/// The sections `config.example.toml` has, in its order.
fn example_sections() -> Vec<&'static str> {
    let mut names: Vec<&str> = Vec::new();
    for name in EXAMPLE.lines().filter_map(header) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The section a `# [name]` or `# [[name.item]]` line of the example opens.
fn header(line: &str) -> Option<&str> {
    let name = line.strip_prefix("# [")?.trim_start_matches('[');
    let end = name.find(['.', ']'])?;
    Some(&name[..end])
}

/// `config.example.toml`, or the block for one section or for a domain that
/// reads another's (`kv`). An unknown name is exit 2 naming the known ones.
pub(crate) fn example(name: Option<&str>) -> Result<String, Failure> {
    let Some(name) = name else {
        return Ok(EXAMPLE.trim_end().to_owned());
    };
    let section = EXAMPLE_ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name, |(_, section)| section);
    let mut block = Vec::new();
    for line in EXAMPLE.lines() {
        match header(line) {
            Some(opened) if opened == section => block.push(line),
            Some(_) if !block.is_empty() => break,
            _ if !block.is_empty() => block.push(line),
            _ => {}
        }
    }
    if block.is_empty() {
        let known: Vec<&str> = example_sections()
            .into_iter()
            .chain(EXAMPLE_ALIASES.iter().map(|(alias, _)| *alias))
            .collect();
        return Err(
            Failure::usage(format!("no config example for {name:?}")).hint(format!(
                "agent-cli config example takes one of: {}",
                known.join(", ")
            )),
        );
    }
    Ok(block.join("\n").trim_end().to_owned())
}

/// `agent-cli config`: what was read, as JSON. `config example`: the TOML to
/// paste, as text, since TOML is what the config file takes.
pub(crate) fn builtin(
    args: &[String],
    ctx: &Ctx,
    out: &mut dyn Write,
    err: &mut dyn Write,
    tty: bool,
) -> Result<Exit> {
    let usage = "usage: agent-cli config                    the config file, what it includes, its sections as read (credentials masked) and the AGENT_CLI_* variables set, as JSON\n       agent-cli config example [DOMAIN]  the TOML to paste into the config file: every section, or one domain's\n       agent-cli config pull              read every *_kv login from Key Vault again and keep it in secrets.toml; one row per key, never a value";
    if ctx.globals().help {
        writeln!(out, "{usage}")?;
        return Ok(Exit::Ok);
    }
    match args {
        [] => {
            let config = ctx.config();
            output::emit(config.describe(), ctx.globals(), false, out, err, tty)?;
            if config.problem().is_none() && !config.found() {
                writeln!(
                    err,
                    "[no config file; agent-cli config example DOMAIN prints a section to paste into {}, then agent-cli doctor DOMAIN checks it]",
                    config.path().display()
                )?;
            }
        }
        [pull] if pull == "pull" => return crate::vault::pull(ctx, out, err, tty),
        [example] if example == "example" => writeln!(out, "{}", self::example(None)?)?,
        [example, name] if example == "example" => {
            writeln!(out, "{}", self::example(Some(name))?)?;
        }
        _ => {
            return Err(Failure::usage("unknown arguments to agent-cli config")
                .hint(usage)
                .into());
        }
    }
    Ok(Exit::Ok)
}

fn env_prefix(section: &str) -> String {
    format!(
        "AGENT_CLI_{}_",
        section.to_ascii_uppercase().replace('-', "_")
    )
}

/// A variable's text as the type the file already gives that key, or inferred
/// (bool, then integer, then string) for a key the file does not have;
/// `section` retries a wrong guess as text. Lists and tables are not scalars
/// and cannot be overridden.
fn override_value(existing: Option<&Value>, raw: &str) -> Option<Value> {
    match existing {
        Some(Value::String(_)) => Some(Value::String(raw.to_owned())),
        Some(Value::Integer(_)) => raw.trim().parse().ok().map(Value::Integer),
        Some(Value::Float(_)) => raw.trim().parse().ok().map(Value::Float),
        Some(Value::Boolean(_)) => parse_bool(raw).map(Value::Boolean),
        Some(Value::Datetime(_) | Value::Array(_) | Value::Table(_)) => None,
        None => Some(
            parse_bool(raw)
                .map(Value::Boolean)
                .or_else(|| raw.trim().parse().ok().map(Value::Integer))
                .unwrap_or_else(|| Value::String(raw.to_owned())),
        ),
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;
    use crate::error::{Exit, describe};

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default)]
    struct Ado {
        org: String,
        project: String,
        top: i64,
        verbose: bool,
    }

    #[derive(Debug, Deserialize)]
    struct Sql {
        #[allow(dead_code)]
        connection: Vec<Connection>,
    }

    #[derive(Debug, Deserialize)]
    struct Connection {
        #[allow(dead_code)]
        name: String,
    }

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_variable_holding_a_credential_replaces_the_files_source_of_it() {
        let config = Config::parse(
            "config.toml",
            Some("[ado]\norg = \"contoso\"\npat_kv = \"kv-contoso-dev/agentcli-ado-pat\"\n"),
            vec![("AGENT_CLI_ADO_PAT_ENV".into(), "MY_PAT".into())],
        );
        let section: Table = config.section("ado").unwrap();
        assert_eq!(
            section.get("pat_env").and_then(Value::as_str),
            Some("MY_PAT")
        );
        assert!(section.get("pat_kv").is_none(), "{section:?}");
        assert_eq!(section.get("org").and_then(Value::as_str), Some("contoso"));
    }

    #[test]
    fn a_broken_section_breaks_only_its_own_domain() {
        let config = Config::parse(
            "/cfg/config.toml",
            Some("[ado]\norg = \"contoso\"\n\n[sql]\nconnection = \"oops\"\n"),
            Vec::new(),
        );
        let ado: Ado = config.section("ado").unwrap();
        assert_eq!(ado.org, "contoso");
        let error = config.section::<Sql>("sql").unwrap_err();
        let (exit, message, hint) = describe(&error);
        assert_eq!(exit, Exit::Setup);
        assert!(
            message.starts_with("[sql] in /cfg/config.toml: "),
            "{message}"
        );
        assert!(hint.unwrap().contains("fix [sql] in /cfg/config.toml"));
        assert!(config.has_section("sql") && !config.has_section("k8s"));
    }

    #[test]
    fn a_missing_file_or_section_is_empty_and_a_syntax_error_names_the_file() {
        let empty = Config::parse("/cfg/config.toml", None, Vec::new());
        assert_eq!(empty.section::<Ado>("ado").unwrap(), Ado::default());
        assert!(empty.problem().is_none());

        let broken = Config::parse("/cfg/config.toml", Some("[ado\norg = 1"), Vec::new());
        let (exit, message, _) = describe(&broken.section::<Ado>("ado").unwrap_err());
        assert_eq!(exit, Exit::Setup);
        assert!(
            message.starts_with("cannot parse /cfg/config.toml"),
            "{message}"
        );
        assert!(broken.problem().is_some());
    }

    #[test]
    fn the_example_prints_whole_or_one_domains_section_and_names_the_rest() {
        assert!(
            example(None)
                .unwrap()
                .starts_with("# agent-cli configuration")
        );
        let sql = example(Some("sql")).unwrap();
        assert!(sql.starts_with("# [sql]") && sql.contains("# [[sql.connection]]"));
        assert!(!sql.contains("airflow.instance"), "{sql}");
        assert_eq!(
            example(Some("kv")).unwrap(),
            example(Some("azure")).unwrap()
        );
        assert!(example(Some("dd")).unwrap().starts_with("# [datadog]"));
        let unknown = example(Some("jira")).unwrap_err();
        assert_eq!(unknown.exit, Exit::Usage);
        assert!(
            unknown.hint.unwrap().contains(
                "ado, confluence, azure, k8s, sql, redis, airflow, controlm, datadog, keeper, http, kv"
            ),
            "every section and alias is named"
        );
    }

    #[test]
    fn describe_masks_literal_credentials_and_never_prints_a_variables_value() {
        let config = Config::parse(
            "c.toml",
            Some(
                "[ado]\norg = \"contoso\"\npat = \"pat-literal\"\n\n[[sql.connection]]\n\
                 name = \"r\"\npassword = \"pw-literal\"\npassword_env = \"R_PASSWORD\"\n\
                 password_cmd = \"echo cmd-literal\"\n",
            ),
            env(&[
                ("AGENT_CLI_ADO_PROJECT", "web-from-env"),
                ("AGENT_CLI_DD_API_KEY", "key-from-env"),
                ("AGENT_CLI_FIXTURES", "/tmp/world"),
            ]),
        );
        let described = config.describe();
        let text = described.to_string();
        for secret in ["pat-literal", "pw-literal", "cmd-literal", "key-from-env"] {
            assert!(!text.contains(secret), "{secret} printed: {text}");
        }
        let sql = &described["sections"]["sql"]["connection"][0];
        assert_eq!(sql["password_env"], "R_PASSWORD");
        assert_eq!(described["sections"]["ado"]["project"], "web-from-env");
        assert_eq!(described["sections"]["dd"]["api_key"], "***");
        assert_eq!(
            described["variables"],
            json!([
                {"variable": "AGENT_CLI_ADO_PROJECT", "section": "ado", "key": "project"},
                {"variable": "AGENT_CLI_DD_API_KEY", "section": "dd", "key": "api_key"},
                {"variable": "AGENT_CLI_FIXTURES"},
            ])
        );
    }

    #[test]
    fn a_variable_overrides_a_scalar_key_in_its_type() {
        let config = Config::parse(
            "c.toml",
            Some("[ado]\norg = \"contoso\"\ntop = 5\n"),
            env(&[
                ("AGENT_CLI_ADO_ORG", "fabrikam"),
                ("AGENT_CLI_ADO_TOP", "9"),
                ("AGENT_CLI_ADO_VERBOSE", "true"),
                ("AGENT_CLI_ADO_PROJECT", "web"),
                ("AGENT_CLI_SQL_ORG", "ignored"),
            ]),
        );
        let ado: Ado = config.section("ado").unwrap();
        assert_eq!(
            ado,
            Ado {
                org: "fabrikam".into(),
                project: "web".into(),
                top: 9,
                verbose: true
            }
        );

        let bad = Config::parse(
            "c.toml",
            Some("[ado]\ntop = 5\n"),
            env(&[("AGENT_CLI_ADO_TOP", "many")]),
        );
        let (exit, message, _) = describe(&bad.section::<Ado>("ado").unwrap_err());
        assert_eq!(exit, Exit::Setup);
        assert_eq!(
            message,
            "AGENT_CLI_ADO_TOP=many does not fit [ado] top in c.toml"
        );
        assert!(Config::parse("c.toml", None, env(&[("AGENT_CLI_K8S_X", "1")])).has_section("k8s"));
    }

    #[test]
    fn a_variable_for_a_key_the_file_lacks_is_text_when_its_guessed_type_does_not_fit() {
        let config = Config::parse(
            "c.toml",
            Some("[ado]\n"),
            env(&[
                ("AGENT_CLI_ADO_ORG", "2024"),
                ("AGENT_CLI_ADO_PROJECT", "1"),
            ]),
        );
        let ado: Ado = config.section("ado").unwrap();
        assert_eq!((ado.org.as_str(), ado.project.as_str()), ("2024", "1"));
        let typed = Config::parse(
            "c.toml",
            Some("[ado]\nproject = \"web\"\n"),
            env(&[("AGENT_CLI_ADO_TOP", "9"), ("AGENT_CLI_ADO_PROJECT", "1")]),
        );
        let ado: Ado = typed.section("ado").unwrap();
        assert_eq!((ado.top, ado.project.as_str()), (9, "1"));
    }
}
