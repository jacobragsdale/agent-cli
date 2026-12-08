//! `agent-cli`: one CLI that gives coding agents Azure DevOps, Azure,
//! Kubernetes and SQL. All behaviour lives in `agent-cli-core`; this crate is
//! the list of domains and the tests that hold the whole registry to the rules.

use std::process::ExitCode;

use agent_cli_core::Domain;

/// Every domain, in overview order, each behind the feature of its name so a
/// team build can leave some out.
const DOMAINS: &[Domain] = &[
    #[cfg(feature = "ado")]
    agent_cli_ado::DOMAIN,
    #[cfg(feature = "confluence")]
    agent_cli_confluence::DOMAIN,
    #[cfg(feature = "kv")]
    agent_cli_azure::KV,
    #[cfg(feature = "acr")]
    agent_cli_azure::ACR,
    #[cfg(feature = "aks")]
    agent_cli_azure::AKS,
    #[cfg(feature = "aisearch")]
    agent_cli_azure::AISEARCH,
    #[cfg(feature = "arm")]
    agent_cli_azure::ARM,
    #[cfg(feature = "net")]
    agent_cli_azure::NET,
    #[cfg(feature = "lake")]
    agent_cli_azure::LAKE,
    #[cfg(feature = "entra")]
    agent_cli_azure::ENTRA,
    #[cfg(feature = "k8s")]
    agent_cli_k8s::K8S,
    #[cfg(feature = "sql")]
    agent_cli_sql::DOMAIN,
    #[cfg(feature = "redis")]
    agent_cli_redis::DOMAIN,
    #[cfg(feature = "airflow")]
    agent_cli_airflow::DOMAIN,
    #[cfg(feature = "controlm")]
    agent_cli_controlm::DOMAIN,
    #[cfg(feature = "dd")]
    agent_cli_dd::DOMAIN,
    #[cfg(feature = "keeper")]
    agent_cli_keeper::DOMAIN,
    #[cfg(feature = "http")]
    agent_cli_http::DOMAIN,
];

fn main() -> ExitCode {
    agent_cli_core::run(DOMAINS)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use agent_cli_core::testing::{
        FakeTransport, assert_search_quality, printed_command_problems, run,
    };
    use agent_cli_core::{BUILTINS, Effect, Setup, command_help};

    use super::DOMAINS;

    const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

    /// `docs/reference/`, rendered from the registry: `README.md`, the index,
    /// and one `<domain>.md` per domain holding every command's help, as
    /// `agent-cli <path> --help` prints it. Pairs of file name and text. The
    /// index names no counts, so a new command changes only its domain's page.
    fn reference() -> Vec<(String, String)> {
        let mut index = String::from(
            "# Command reference\n\n\
             Generated from the registry by `crates/cli` (`UPDATE_DOCS=1 cargo test -p agent-cli \
             reference`); a test fails when it is stale. Each domain's page holds, for every \
             command, what `agent-cli <domain> <resource> <verb> --help` prints: arguments (`*` \
             required), `Returns:`, the effect, and an example.\n\n\
             Every command also takes the globals `--fields a,b.c`, `--raw`, `--dry-run`, `--yes`, \
             `--confirm-prod` (a person agreed to a change where the config says `policy = \"confirm\"`), `--reveal`, `--timeout S`, `--output FILE` and `--no-cache` (fetch again, and \
             refresh the cache with it). Exit codes: 0 ok, 1 \
             failed, 2 fix the call, 3 needs setup, 4 not found, 5 conflict, 124 timed out.\n\n\
             | Domain | Summary |\n|---|---|\n",
        );
        let mut files = Vec::new();
        for domain in DOMAINS {
            index.push_str(&format!(
                "| [{0}]({0}.md) | {1} |\n",
                domain.name, domain.summary
            ));
            let mut out = format!(
                "# {} \u{2014} {} ({} commands)\n\n| Command | Effect | Summary |\n|---|---|---|\n",
                domain.name,
                domain.summary,
                domain.commands.len()
            );
            for command in domain.commands {
                let path = command.path.join(" ");
                let effect = match command.effect {
                    Effect::Read => "read",
                    Effect::Write => "write",
                    Effect::Destructive => "destructive",
                    Effect::Reveal => "reveal",
                    Effect::Varies => "read or write",
                };
                out.push_str(&format!(
                    "| [`{path}`](#{}) | {effect} | {} |\n",
                    path.replace(' ', "-"),
                    command.summary.replace('|', "\\|")
                ));
            }
            for command in domain.commands {
                out.push_str(&format!(
                    "\n### {}\n\n```text\n{}\n```\n",
                    command.path.join(" "),
                    command_help(command)
                ));
            }
            files.push((format!("{}.md", domain.name), out));
        }
        files.push(("README.md".to_owned(), index));
        files
    }

    /// Every page is fresh, and no page in `docs/reference/` is one the
    /// registry no longer produces. `UPDATE_DOCS` rewrites them and removes
    /// the strays.
    #[test]
    fn the_command_reference_matches_the_registry() {
        let dir = Path::new(REPO).join("docs/reference");
        let fresh = reference();
        let update = std::env::var_os("UPDATE_DOCS").is_some();
        let mut stale = Vec::new();
        for (name, text) in &fresh {
            let path = dir.join(name);
            if update {
                std::fs::write(&path, text).unwrap();
            }
            if std::fs::read_to_string(&path).unwrap_or_default() != *text {
                stale.push(name.clone());
            }
        }
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".md") && !fresh.iter().any(|(fresh, _)| *fresh == name) {
                if update {
                    std::fs::remove_file(entry.path()).unwrap();
                } else {
                    stale.push(format!("{name} (no domain produces it)"));
                }
            }
        }
        assert!(
            stale.is_empty(),
            "docs/reference is stale: {stale:?}; run UPDATE_DOCS=1 cargo test -p agent-cli reference"
        );
    }

    /// The Markdown a reader follows: README, AGENTS.md, PORTING.md, docs/ and the
    /// world's README and facts. Not the plans, which name commands not built yet, nor
    /// the generated reference, whose examples `check_registry` parses.
    fn documents() -> Vec<PathBuf> {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() && !path.ends_with("plans") && !path.ends_with("reference") {
                    walk(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    found.push(path);
                }
            }
        }
        let repo = Path::new(REPO);
        let mut found = vec![
            repo.join("README.md"),
            repo.join("AGENTS.md"),
            repo.join("PORTING.md"),
        ];
        walk(&repo.join("docs"), &mut found);
        walk(&repo.join("fixtures/world"), &mut found);
        found
    }

    /// Every `agent-cli …` call in a `sh` block of the docs names a real
    /// domain and parses against the registry, and so does every one in the
    /// prose around the blocks. Other blocks are not calls: `text` is output,
    /// and a `shell` block holds a call that fails on purpose.
    #[test]
    fn every_command_line_in_the_docs_parses() {
        let mut problems = Vec::new();
        for path in documents() {
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path
                .strip_prefix(REPO)
                .unwrap_or(&path)
                .display()
                .to_string();
            let mut report = |found: Vec<String>| {
                problems.extend(
                    found
                        .into_iter()
                        .map(|problem| format!("{name}: {problem}")),
                );
            };
            let mut fence: Option<String> = None;
            let mut prose = String::new();
            for line in text.lines() {
                if let Some(language) = line.trim_start().strip_prefix("```") {
                    fence = match fence {
                        Some(_) => None,
                        None => Some(language.trim().to_owned()),
                    };
                    continue;
                }
                match fence.as_deref() {
                    None => {
                        prose.push_str(line);
                        prose.push('\n');
                    }
                    Some("sh") => {
                        let call = line.trim().trim_start_matches("$ ");
                        let Some(rest) = call.strip_prefix("agent-cli") else {
                            continue;
                        };
                        if !rest.is_empty() && !rest.starts_with(' ') {
                            continue;
                        }
                        let first = rest
                            .split("  ")
                            .next()
                            .and_then(|words| words.split_whitespace().next())
                            .unwrap_or_default();
                        let known = first.is_empty()
                            || first.starts_with('-')
                            || BUILTINS.contains(&first)
                            || DOMAINS.iter().any(|domain| domain.name == first);
                        if !known {
                            report(vec![format!("`{call}` names no domain")]);
                        }
                        report(printed_command_problems(DOMAINS, call));
                    }
                    Some(_) => {}
                }
            }
            report(printed_command_problems(DOMAINS, &prose));
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// `crates/core/AGENTS.md` is the core API an agent reads instead of the
    /// source, so every name `crates/core/src/lib.rs` re-exports is on it.
    #[test]
    fn the_core_card_names_every_public_export() {
        let repo = Path::new(REPO);
        let lib = std::fs::read_to_string(repo.join("crates/core/src/lib.rs")).unwrap();
        let card = std::fs::read_to_string(repo.join("crates/core/AGENTS.md")).unwrap();
        let named = |name: &str| {
            card.match_indices(name).any(|(at, _)| {
                let word = |c: char| c.is_alphanumeric() || c == '_';
                !card[..at].ends_with(word) && !card[at + name.len()..].starts_with(word)
            })
        };
        let mut missing = Vec::new();
        for statement in lib.split("pub use ").skip(1) {
            let statement = &statement[..statement.find(';').unwrap()];
            let names = match statement.split_once('{') {
                Some((_, list)) => list.trim_end_matches('}').split(',').collect(),
                None => vec![statement.rsplit("::").next().unwrap()],
            };
            missing.extend(
                names
                    .into_iter()
                    .map(str::trim)
                    .filter(|name| !name.is_empty() && !named(name)),
            );
        }
        assert!(
            missing.is_empty(),
            "crates/core/AGENTS.md does not name {missing:?}"
        );
    }

    /// Each crate's card names only what is there, so it cannot drift from the
    /// code unnoticed: a file it names exists, and every identifier in its code
    /// spans appears in the crate's code, core's or the scripts'. A card is at
    /// most 60 lines and 3 KB, and the `CLAUDE.md` beside it imports it.
    #[test]
    fn the_crate_cards_name_only_what_exists() {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else {
                    found.push(path);
                }
            }
        }
        fn words(text: &str) -> impl Iterator<Item = &str> {
            text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|word| word.len() >= 3 && !word.starts_with(|c: char| c.is_ascii_digit()))
        }
        /// `world_{kv,acr}.rs` is `world_kv.rs` and `world_acr.rs`.
        fn expand(path: &str) -> Vec<String> {
            match (path.find('{'), path.find('}')) {
                (Some(open), Some(close)) if open < close => path[open + 1..close]
                    .split(',')
                    .flat_map(|alt| {
                        expand(&format!("{}{alt}{}", &path[..open], &path[close + 1..]))
                    })
                    .collect(),
                _ => vec![path.to_owned()],
            }
        }
        let repo = Path::new(REPO);
        let mut shared = vec![repo.join("Cargo.toml")];
        walk(&repo.join("crates/core/src"), &mut shared);
        walk(&repo.join("scripts"), &mut shared);
        let mut problems = Vec::new();
        for entry in std::fs::read_dir(repo.join("crates")).unwrap().flatten() {
            let dir = entry.path();
            let name = format!("crates/{}/AGENTS.md", entry.file_name().to_string_lossy());
            let Ok(card) = std::fs::read_to_string(dir.join("AGENTS.md")) else {
                problems.push(format!("{name} is missing"));
                continue;
            };
            if card.len() > 3072 || card.lines().count() > 60 {
                problems.push(format!("{name} is past 60 lines or 3 KB"));
            }
            if std::fs::read_to_string(dir.join("CLAUDE.md")).unwrap_or_default() != "@AGENTS.md\n"
            {
                problems.push(format!(
                    "{name} has no CLAUDE.md holding @AGENTS.md beside it"
                ));
            }
            let mut code = shared.clone();
            walk(&dir, &mut code);
            let text: String = code
                .iter()
                .filter(|path| {
                    path.extension().is_none_or(|ext| ext == "rs") || path.ends_with("Cargo.toml")
                })
                .map(|path| std::fs::read_to_string(path).unwrap_or_default() + "\n")
                .collect();
            let known: HashSet<&str> = words(&text).collect();
            // Odd pieces are code spans. A command line, a glob, a URL or a
            // placeholder names nothing to look up.
            for span in card.split('`').skip(1).step_by(2) {
                if ["\n", "://", "<", "*", " -"]
                    .iter()
                    .any(|skip| span.contains(skip))
                {
                    continue;
                }
                let file = [".rs", ".md", ".json", ".toml", ".sh", ".txt", ".py"]
                    .iter()
                    .any(|ext| span.ends_with(ext))
                    && !span.starts_with('.')
                    && !span.contains(' ');
                if file {
                    for path in expand(span) {
                        let bases = [
                            repo.to_path_buf(),
                            dir.clone(),
                            dir.join("src"),
                            dir.join("tests"),
                        ];
                        if !bases.iter().any(|base| base.join(&path).exists()) {
                            problems.push(format!("{name}: no file {path}"));
                        }
                    }
                } else {
                    problems.extend(
                        words(span)
                            .filter(|word| !known.contains(word))
                            .map(|word| {
                                format!("{name}: `{span}` names {word}, which its code does not")
                            }),
                    );
                }
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// No source file passes 600 lines of code, so an agent can read a
    /// command's file whole. Its `#[cfg(test)] mod … { }` does not count: a
    /// test belongs beside what it tests however long that makes the file.
    /// `scripts/large-files.txt` lists the exceptions, each with the count it
    /// may not grow past; one back under 600 leaves the list.
    #[test]
    fn no_source_file_is_too_long() {
        const MAX: usize = 600;
        fn code_lines(text: &str) -> usize {
            let mut lines = text.lines().peekable();
            let mut count = 0;
            while let Some(line) = lines.next() {
                let opens_tests = line == "#[cfg(test)]"
                    && lines.peek().is_some_and(|next| {
                        next.trim_start_matches("pub(crate) ").starts_with("mod ")
                            && next.ends_with('{')
                    });
                if opens_tests {
                    lines.by_ref().find(|line| *line == "}");
                } else {
                    count += 1;
                }
            }
            count
        }
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    found.push(path);
                }
            }
        }
        let repo = Path::new(REPO);
        let list = std::fs::read_to_string(repo.join("scripts/large-files.txt")).unwrap();
        let listed: Vec<(&str, usize)> = list
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default().trim())
            .filter(|line| !line.is_empty())
            .map(|line| {
                let (path, count) = line.split_once(' ').expect("PATH LINES");
                (path, count.trim().parse().expect("a line count"))
            })
            .collect();
        let mut sources = Vec::new();
        for entry in std::fs::read_dir(repo.join("crates")).unwrap().flatten() {
            walk(&entry.path().join("src"), &mut sources);
        }
        let mut problems = Vec::new();
        for path in &sources {
            let name = path.strip_prefix(repo).unwrap().display().to_string();
            let lines = code_lines(&std::fs::read_to_string(path).unwrap());
            match listed.iter().find(|(listed, _)| *listed == name) {
                Some((_, cap)) if lines > *cap => problems.push(format!(
                    "{name}: {lines} lines of code, past the {cap} scripts/large-files.txt allows; split it"
                )),
                Some(_) if lines <= MAX => problems.push(format!(
                    "{name}: {lines} lines of code; drop it from scripts/large-files.txt"
                )),
                None if lines > MAX => {
                    problems.push(format!("{name}: {lines} lines of code (at most {MAX}); split it"));
                }
                _ => {}
            }
        }
        for (name, _) in &listed {
            if !repo.join(name).is_file() {
                problems.push(format!("{name}: in scripts/large-files.txt, but gone"));
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn the_registry_keeps_every_rule() {
        assert_eq!(
            agent_cli_core::check_registry(DOMAINS),
            Vec::<String>::new()
        );
        assert_eq!(agent_cli_core::check_layout(DOMAINS), Vec::<String>::new());
    }

    /// Each crate keeps its own labeled queries in `crates/<crate>/search.toml`,
    /// so a new crate's file counts with no edit here.
    #[test]
    fn search_finds_the_labeled_command() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(Path::new(REPO).join("crates"))
            .unwrap()
            .flatten()
            .map(|entry| entry.path().join("search.toml"))
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        let queries: String = files
            .iter()
            .map(|path| std::fs::read_to_string(path).unwrap() + "\n")
            .collect();
        let placeholders: Vec<&str> = queries
            .lines()
            .filter(|line| line.starts_with("text = \"TODO"))
            .collect();
        assert!(
            placeholders.is_empty(),
            "replace the placeholder queries scripts/new-command.sh wrote: {placeholders:#?}"
        );
        assert_search_quality(DOMAINS, &queries);
    }

    /// team/team.toml, the file every teammate gets: every domain reads it,
    /// and its prod entries wait for a person.
    #[test]
    fn the_team_config_reads_cleanly_and_keeps_prod_behind_a_person() {
        let text = std::fs::read_to_string(Path::new(REPO).join("team/team.toml")).unwrap();
        let setup = || Setup::fake(FakeTransport::default()).with_config(&text);
        let config = &setup().config;
        for domain in DOMAINS {
            let status = (domain.status)(config);
            assert!(
                !status.contains("broken") && !status.contains("not set up"),
                "{}: {status}",
                domain.name
            );
        }
        let sections = run(DOMAINS, &["config"], setup()).json()["sections"].clone();
        let ado = sections["ado"].as_object().unwrap();
        assert!(
            ado.keys().all(|key| !key.starts_with("pat")),
            "ado signs in as each person: {ado:?}"
        );
        for (section, list) in [
            ("k8s", "scope"),
            ("sql", "connection"),
            ("redis", "instance"),
            ("airflow", "instance"),
            ("controlm", "instance"),
        ] {
            for entry in sections[section][list].as_array().unwrap() {
                let name = entry["name"].as_str().unwrap();
                let policy = entry["policy"].as_str().unwrap_or("allow");
                let want: &[&str] = match (section, name.contains("prod")) {
                    ("sql", true) => &["read_only"],
                    ("redis", _) => &["allow"],
                    (_, true) => &["confirm", "read_only"],
                    (_, false) => &["allow"],
                };
                assert!(want.contains(&policy), "{section} {name}: {policy}");
                assert!(
                    entry.get("read_only").is_none(),
                    "{section} {name}: policy, not read_only"
                );
            }
        }
        let redis = sections["redis"]["instance"].as_array().unwrap();
        assert!(redis.iter().all(|entry| entry["auth"] == "az"), "{redis:?}");
        assert_eq!(sections["kv"]["policy"], "confirm");
    }

    /// Doctor names `agent-cli config example DOMAIN` for a domain that is
    /// not set up, so every domain has a section in `config.example.toml`.
    #[test]
    fn every_domain_has_a_config_example() {
        let missing: Vec<&str> = DOMAINS
            .iter()
            .map(|domain| domain.name)
            .filter(|name| {
                let setup = Setup::fake(FakeTransport::default());
                run(DOMAINS, &["config", "example", name], setup).code != 0
            })
            .collect();
        assert!(
            missing.is_empty(),
            "config.example.toml has no section for {missing:?}"
        );
    }

    /// Every section set, with names as long as real ones get: the overview
    /// still fits in 1 KB (check_registry also holds it at the cap for every
    /// domain), and each domain's status line says something.
    #[test]
    fn the_overview_fits_with_every_domain_configured() {
        let config = r#"
[core]
proxy = "http://proxy-weu.contoso-engineering.example:8080"

[ado]
org = "contoso-engineering-platform"
project = "Fabrikam Fiber Commerce"

[confluence]
url = "https://confluence.contoso-engineering.example/wiki"
token_env = "CONFLUENCE_TOKEN"

[azure]
subscriptions = "00000000-0000-4000-8000-000000000001"
vaults = ["kv-contoso-prod-westeurope", "kv-contoso-staging-westeurope"]
registries = "contosoacr"
search_services = ["srch-contoso-prod-westeurope", "srch-contoso-dev-westeurope"]
storage_accounts = ["contosolakeprodweu", "contosolakedevweu"]

[[k8s.scope]]
name = "prod"
context = "aks-contoso-prod-westeurope"
namespaces = ["web", "jobs"]

[[k8s.scope]]
name = "staging"

[[sql.connection]]
name = "reporting"
kind = "mssql"
host = "sql-contoso-reporting.database.windows.net"
database = "reporting"
user = "reader"
password_env = "REPORTING_PASSWORD"

[[sql.connection]]
name = "ledger"
kind = "oracle"
host = "ledger.contoso.example"
service = "LEDGER"
user = "reader"
password_cmd = "pass show contoso/ledger"

[[redis.instance]]
name = "orders-prod"
host = "contoso-orders-prod.redis.cache.windows.net"
auth = "az"

[[redis.instance]]
name = "sessions-qa"
host = "redis-sessions-qa.contoso.example"
password_env = "REDIS_SESSIONS_QA_PASSWORD"

[[airflow.instance]]
name = "dev"
base_url = "https://airflow-dev.contoso.example"
token_env = "AIRFLOW_DEV_TOKEN"

[[airflow.instance]]
name = "prod"
base_url = "https://airflow.contoso.example"
username = "agent"
password_env = "AIRFLOW_PROD_PASSWORD"
k8s_scope = "prod"

[[controlm.instance]]
name = "prod"
base_url = "https://ctm-em-prod.contoso.example:8443/automation-api"
username = "agent"
password_env = "CONTROLM_PROD_PASSWORD"
utc_offset = "-05:00"

[[controlm.instance]]
name = "test"
base_url = "https://ctm-em-test.contoso.example:8443/automation-api"
token_env = "CONTROLM_TEST_TOKEN"
[datadog]
site = "datadoghq.eu"
env = "prod"
token_cmd = "pup auth token"

[keeper]
url = "https://artifacts.contoso-engineering.example"
token_env = "KEEPER_TOKEN"
"#;
        let setup = Setup::fake(FakeTransport::default()).with_config(config);
        let outcome = run(DOMAINS, &[], setup);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert!(
            outcome.stdout.len() <= 1024,
            "{} bytes:\n{}",
            outcome.stdout.len(),
            outcome.stdout
        );
        let config_line = outcome
            .stdout
            .lines()
            .find(|line| line.starts_with("Config:"))
            .unwrap();
        // The Config line stops at its cap; each status says itself anyway.
        let parsed = agent_cli_core::Config::parse("c.toml", Some(config), Vec::new());
        let statuses: Vec<String> = DOMAINS
            .iter()
            .map(|domain| (domain.status)(&parsed))
            .collect();
        assert!(
            config_line.contains("redis 2 instances") && config_line.contains("\u{b7} \u{2026}"),
            "{config_line}"
        );
        for status in [
            "ado contoso-engineeri\u{2026}",
            "confluence confluenc\u{2026}",
            "kv 2 vaults",
            "acr 1 registry",
            "aisearch 2 services",
            "k8s 2 scopes",
            "sql 2 connections",
            "redis 2 instances",
            "airflow 2 instances",
            "controlm 2 instances",
            "dd eu",
            "keeper artifacts.cont\u{2026}",
            "http via proxy-weu.co\u{2026}",
        ] {
            assert!(
                statuses
                    .iter()
                    .any(|said| said.starts_with(status.trim_end_matches('\u{2026}'))),
                "{status}: {statuses:?}"
            );
        }
    }
}
