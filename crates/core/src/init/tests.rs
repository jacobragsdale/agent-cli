//! `agent-cli init` end to end, in process: a temporary HOME, the fakes in
//! `fake/` as the only programs on PATH, and a fake transport for Key Vault.
//! Nothing reaches the real home, kubeconfig or `az`.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::agents::RULE;
use super::*;
use crate::config::Config;
use crate::ctx::Setup;
use crate::registry::Command;
use crate::testing::{self, Answer, FakeTransport, Outcome, printed_command_problems};

fn ok_http(_: &Ctx) -> Vec<Check> {
    vec![
        Check::ok("proxy", "none: requests go out directly"),
        Check::ok(
            "tls",
            "TLS is intercepted: login.microsoftonline.com is served under Contoso Proxy CA, which this machine trusts",
        ),
    ]
}

fn quiet(_: &Ctx) -> Vec<Check> {
    Vec::new()
}

fn failing(_: &Ctx) -> Vec<Check> {
    vec![
        Check::ok("credential", "pat from the config"),
        Check::failed(
            "connection",
            "dev.azure.com answered 500",
            "agent-cli doctor demo",
        ),
    ]
}

#[derive(clap::Args)]
struct ConnectArgs {
    name: String,
    #[arg(long)]
    resource_group: Option<String>,
}

/// What `aks cluster connect` changes, for the log the fakes write.
struct Logged(String);

impl Op for Logged {
    type Output = ();
    fn plan(&self) -> Value {
        json!({"run": self.0})
    }
    fn writes(&self) -> bool {
        true
    }
    fn perform(self, ctx: &Ctx) -> Result<()> {
        let log = PathBuf::from(ctx.env("HOME").unwrap()).join("calls.log");
        let old = std::fs::read_to_string(&log).unwrap_or_default();
        std::fs::write(log, format!("{old}{}\n", self.0))?;
        Ok(())
    }
}

fn connect(ctx: &Ctx, args: ConnectArgs) -> Result<Value> {
    ctx.write(Effect::Write, Logged(format!("connect {}", args.name)))?;
    Ok(json!({"kubelogin": "converted to use the az login"}))
}

crate::command! {
    CONNECT = ["aks", "cluster", "connect"], Write,
    "Fetch an AKS cluster's kubeconfig",
    keywords: [],
    example: "aks cluster connect aks-qa",
    run: connect,
}

fn domain(
    name: &'static str,
    commands: &'static [Command],
    doctor: fn(&Ctx) -> Vec<Check>,
) -> Domain {
    Domain {
        name,
        summary: "",
        commands,
        synonyms: &[],
        status: |_| String::new(),
        doctor,
    }
}

fn domains() -> Vec<Domain> {
    vec![
        domain("http", &[], ok_http),
        domain("aks", &[CONNECT], quiet),
    ]
}

/// A machine: a temporary HOME holding the config directory, and the run's
/// environment naming nothing else.
struct Machine {
    home: tempfile::TempDir,
}

impl Machine {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, rest: &str) -> PathBuf {
        self.home.path().join(rest)
    }

    fn config_path(&self) -> PathBuf {
        self.path(".config/agent-cli/config.toml")
    }

    fn put(&self, rest: &str, text: &str) {
        let path = self.path(rest);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, rest: &str) -> String {
        std::fs::read_to_string(self.path(rest)).unwrap_or_default()
    }

    fn sign_in(&self) {
        self.put("signed-in", "");
    }

    fn setup(&self, transport: FakeTransport) -> Setup {
        self.setup_on(
            transport,
            concat!(env!("CARGO_MANIFEST_DIR"), "/src/init/fake"),
        )
    }

    fn setup_on(&self, transport: FakeTransport, path: &str) -> Setup {
        let mut setup = Setup::fake(transport)
            .with_env("PATH", path)
            .with_env("HOME", self.home.path().to_str().unwrap())
            .with_secrets(&self.path("run/secrets.toml"));
        let path = self.config_path();
        let text = std::fs::read_to_string(&path).ok();
        setup.config = Config::parse(path, text.as_deref(), Vec::new());
        setup
    }

    fn init(&self, argv: &[&str], transport: FakeTransport) -> Outcome {
        let mut all = vec!["init"];
        all.extend(argv);
        testing::run(&domains(), &all, self.setup(transport))
    }
}

fn row<'a>(rows: &'a Value, step: &str, check: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["step"] == step && row["check"] == check)
        .unwrap_or_else(|| panic!("no {step} {check} row in {rows:#}"))
}

const TEAM: &str = r#"[core]
vault = "kv-contoso-shared"

[ado]
org = "contoso"
pat_kv = true

[[k8s.scope]]
name = "qa"
context = "aks-qa"

[[k8s.scope]]
name = "prod"
context = "aks-prod"
policy = "confirm"
"#;

const KUBECONFIG: &str = r#"{"contexts": [{"name": "aks-prod", "context": {"cluster": "aks-prod", "user": "u-prod"}}],
 "users": [{"name": "u-prod", "user": {"exec": {"command": "kubelogin", "args": ["get-token", "--login", "devicecode"]}}}]}"#;

#[cfg(unix)]
#[test]
fn signed_out_it_fails_at_the_sign_in_and_every_later_step_says_it_waits_for_it() {
    let machine = Machine::new();
    machine.put(".config/agent-cli/team.toml", TEAM);
    machine.put(
        ".config/agent-cli/config.toml",
        "[core]\ninclude = [\"team.toml\"]\n",
    );
    let transport = FakeTransport::default();
    let setup = machine
        .setup(transport.clone())
        .with_env("WSL_DISTRO_NAME", "Ubuntu");
    let outcome = testing::run(&domains(), &["init", "--non-interactive"], setup);
    assert_eq!(outcome.code, 1, "{outcome:?}");
    let rows = outcome.json();
    let login = row(&rows, "sign-in", "az login");
    assert_eq!(login["status"], "fail");
    assert!(
        login["hint"]
            .as_str()
            .unwrap()
            .starts_with("az login --use-device-code, then `agent-cli init` again"),
        "{login}"
    );
    assert_eq!(row(&rows, "config", "shared logins")["status"], "skip");
    assert_eq!(row(&rows, "aks", "aks-qa")["status"], "skip");
    assert_eq!(
        row(&rows, "network", "REQUESTS_CA_BUNDLE")["status"],
        "warn"
    );
    assert!(
        transport.sent().is_empty(),
        "no Key Vault read without a login"
    );
    assert!(
        outcome
            .stderr
            .contains("fix sign-in az login: az login --use-device-code"),
        "{}",
        outcome.stderr
    );
    assert!(
        !machine.read("calls.log").contains("az login"),
        "never a sign-in without a terminal"
    );
}

#[cfg(unix)]
#[test]
fn a_first_run_with_a_vault_fetches_the_team_config_includes_it_pulls_and_connects() {
    let machine = Machine::new();
    machine.sign_in();
    machine.put("kubeconfig.json", KUBECONFIG);
    machine.put("run/.keep", "");
    let transport = FakeTransport::answering([
        Answer::json(&json!({"value": TEAM})),
        Answer::json(&json!({"value": "pat-from-the-vault"})),
    ]);
    let outcome = machine.init(&["--vault", "kv-contoso-shared"], transport.clone());
    assert_eq!(outcome.code, 0, "{outcome:?}");
    let sent: Vec<String> = transport
        .sent()
        .iter()
        .map(|sent| sent.url.clone())
        .collect();
    assert_eq!(
        sent,
        [
            "https://kv-contoso-shared.vault.azure.net/secrets/agentcli-team-config?api-version=7.4",
            "https://kv-contoso-shared.vault.azure.net/secrets/agentcli-ado-pat?api-version=7.4",
        ]
    );
    assert_eq!(machine.read(".config/agent-cli/team.toml"), TEAM);
    let own: toml::Table = machine
        .read(".config/agent-cli/config.toml")
        .parse()
        .unwrap();
    assert_eq!(
        own["core"]["include"],
        toml::Value::Array(vec!["team.toml".into()])
    );
    assert!(
        own["core"].get("vault").is_none(),
        "the team's file names the vault"
    );
    assert!(
        machine
            .read("run/secrets.toml")
            .contains("pat-from-the-vault")
    );
    let calls = machine.read("calls.log");
    assert!(calls.contains("connect aks-qa"), "{calls}");
    assert!(
        calls.contains("kubelogin convert-kubeconfig -l azurecli --context aks-prod"),
        "{calls}"
    );
    let rows = outcome.json();
    assert_eq!(row(&rows, "config", "shared logins")["status"], "ok");
    assert_eq!(row(&rows, "agents", "rules")["status"], "skip");
    assert_eq!(
        row(&rows, "doctor", "not set up")["detail"],
        "aks (no config section)"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(machine.config_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Again: nothing to change, and no second vault read for the team file.
    let again = FakeTransport::answering([Answer::json(&json!({"value": "pat-from-the-vault"}))]);
    let bundle = machine.path(".config/agent-cli/team.toml");
    let setup = machine
        .setup(again.clone())
        .with_env("REQUESTS_CA_BUNDLE", bundle.to_str().unwrap());
    let argv = ["init", "--vault", "kv-contoso-shared", "--skip-aks"];
    let outcome = testing::run(&domains(), &argv, setup);
    assert_eq!(outcome.code, 0, "{outcome:?}");
    assert_eq!(again.sent().len(), 1, "only the pull");
    let rows = outcome.json();
    assert_eq!(row(&rows, "config", "team.toml")["status"], "ok");
    assert!(
        row(&rows, "config", "config.toml")["detail"]
            .as_str()
            .unwrap()
            .contains("includes")
    );
    assert!(outcome.stderr.contains("[set up;"), "{}", outcome.stderr);
}

#[cfg(unix)]
#[test]
fn a_dry_run_says_what_it_would_change_and_changes_nothing() {
    let machine = Machine::new();
    machine.sign_in();
    machine.put("team.toml", TEAM);
    let team = machine.path("team.toml");
    let outcome = machine.init(
        &[
            "--team-config",
            team.to_str().unwrap(),
            "--install-agent-rules",
            "--dry-run",
        ],
        FakeTransport::default(),
    );
    assert_eq!(outcome.code, 0, "{outcome:?}");
    let rows = outcome.json();
    for (step, check) in [
        ("config", "team.toml"),
        ("config", "config.toml"),
        ("agents", "agents"),
    ] {
        assert_eq!(row(&rows, step, check)["status"], "would", "{step} {check}");
    }
    // The team's file is not written, so what it names waits for a real run.
    assert_eq!(row(&rows, "aks", "clusters")["status"], "skip");
    assert!(!machine.config_path().exists());
    assert!(!machine.path(".config/agent-cli/team.toml").exists());
    assert!(!machine.path(".agents/AGENTS.md").exists());
    assert!(!machine.read("calls.log").contains("connect"));
}

#[cfg(unix)]
#[test]
fn agent_rules_are_one_line_added_once_without_touching_what_is_there() {
    let machine = Machine::new();
    machine.put(".pi/settings.json", "{}");
    machine.put(".cursor/argv.json", "{}");
    machine.put(".config/opencode/AGENTS.md", "my own rules");
    for _ in 0..2 {
        let outcome = machine.init(
            &["--install-agent-rules", "--skip-aks"],
            FakeTransport::default(),
        );
        let rows = outcome.json();
        assert_eq!(row(&rows, "agents", "agents")["status"], "ok", "{rows:#}");
        assert_eq!(row(&rows, "agents", "cursor")["status"], "ok");
    }
    assert_eq!(machine.read(".agents/AGENTS.md"), format!("{RULE}\n"));
    assert_eq!(machine.read(".pi/agent/AGENTS.md"), format!("{RULE}\n"));
    assert_eq!(
        machine.read(".config/opencode/AGENTS.md"),
        format!("my own rules\n{RULE}\n")
    );
}

#[cfg(unix)]
#[test]
fn a_login_the_vault_refuses_some_secrets_to_is_yellow_not_red() {
    let machine = Machine::new();
    machine.sign_in();
    machine.put(
        ".config/agent-cli/config.toml",
        "[core]\nvault = \"kv-contoso-shared\"\n[ado]\npat_kv = true\n[confluence]\ntoken_kv = true\n",
    );
    let transport = FakeTransport::answering([
        Answer::json(&json!({"value": "pat"})),
        Answer::status(
            403,
            r#"{"error": {"code": "Forbidden", "message": "Caller is not authorized"}}"#,
        ),
    ]);
    let outcome = machine.init(&["--skip-aks"], transport);
    assert_eq!(outcome.code, 0, "{outcome:?}");
    let pulled = row(&outcome.json(), "config", "shared logins").clone();
    assert_eq!(pulled["status"], "warn");
    assert!(
        pulled["detail"].as_str().unwrap().contains("read 1 of 2"),
        "{pulled}"
    );
    assert!(
        pulled["detail"]
            .as_str()
            .unwrap()
            .contains("confluence.token_kv"),
        "{pulled}"
    );
    assert!(
        outcome.stderr.contains("look at config shared logins"),
        "{}",
        outcome.stderr
    );
}

#[cfg(unix)]
#[test]
fn a_team_config_that_is_not_toml_is_refused_and_a_failing_domain_is_red() {
    let machine = Machine::new();
    machine.sign_in();
    machine.put("broken.toml", "[core\n");
    let team = machine.path("broken.toml");
    let mut setup = machine.setup(FakeTransport::default());
    setup.config = Config::parse(machine.config_path(), None, Vec::new());
    let mut all = domains();
    all.push(domain("demo", &[], failing));
    let outcome = testing::run(
        &all,
        &["init", "--team-config", team.to_str().unwrap()],
        setup,
    );
    assert_eq!(outcome.code, 1, "{outcome:?}");
    let rows = outcome.json();
    assert_eq!(row(&rows, "config", "team.toml")["status"], "fail");
    assert!(!machine.path(".config/agent-cli/team.toml").exists());
    let demo = row(&rows, "doctor", "demo");
    assert_eq!(demo["status"], "fail");
    assert_eq!(demo["hint"], "agent-cli doctor demo");
}

#[cfg(unix)]
#[test]
fn without_kubectl_the_clusters_wait_and_the_row_says_how_to_install_it() {
    let machine = Machine::new();
    machine.sign_in();
    machine.put(".config/agent-cli/team.toml", TEAM);
    machine.put(
        ".config/agent-cli/config.toml",
        "[core]\ninclude = [\"team.toml\"]\n",
    );
    let bin = machine.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let az = concat!(env!("CARGO_MANIFEST_DIR"), "/src/init/fake/az");
    std::os::unix::fs::symlink(az, bin.join("az")).unwrap();
    let transport = FakeTransport::answering([Answer::json(&json!({"value": "pat"}))]);
    let setup = machine.setup_on(transport, bin.to_str().unwrap());
    let outcome = testing::run(&domains(), &["init"], setup);
    assert_eq!(outcome.code, 0, "{outcome:?}");
    let rows = outcome.json();
    assert_eq!(row(&rows, "network", "kubectl")["status"], "skip");
    let clusters = row(&rows, "aks", "clusters");
    assert_eq!(clusters["status"], "warn");
    assert!(
        clusters["hint"]
            .as_str()
            .unwrap()
            .starts_with("az aks install-cli"),
        "{clusters}"
    );
}

#[test]
fn init_takes_its_flags_and_refuses_anything_else() {
    let words =
        |line: &str| -> Vec<String> { line.split_whitespace().map(str::to_owned).collect() };
    assert_eq!(
        parse(&words("--vault kv-contoso --team-config=https://keeper.contoso.example/team.toml --skip-aks --install-agent-rules --non-interactive")).unwrap(),
        Args {
            vault: Some("kv-contoso".into()),
            team_config: Some("https://keeper.contoso.example/team.toml".into()),
            skip_aks: true,
            agent_rules: true,
            non_interactive: true,
        }
    );
    for (line, said) in [
        ("--vault", "--vault needs a value"),
        ("--vault --skip-aks", "--vault needs a value"),
        (
            "--skip-aks=yes",
            "--skip-aks is a switch and takes no value",
        ),
        ("--agents", "init does not take \"--agents\""),
        ("now", "init does not take \"now\""),
        ("--vault kv.contoso/x", "--vault takes a Key Vault's name"),
    ] {
        let failure = parse(&words(line)).unwrap_err();
        assert!(
            failure.message.starts_with(said),
            "{line}: {}",
            failure.message
        );
    }
    let printed =
        "run agent-cli init --vault VAULT --install-agent-rules, then agent-cli init --vualt x";
    let problems = printed_command_problems(&[], printed);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("--vualt"), "{problems:?}");
}

#[test]
fn help_prints_the_usage_and_runs_nothing() {
    let transport = FakeTransport::default();
    let outcome = testing::run(&[], &["init", "--help"], Setup::fake(transport.clone()));
    assert_eq!(outcome.code, 0);
    assert!(
        outcome
            .stdout
            .starts_with("usage: agent-cli init [--vault VAULT]")
    );
    assert!(transport.sent().is_empty());
}
