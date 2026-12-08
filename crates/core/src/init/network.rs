//! init's first two steps: what stands between this machine and Azure (a
//! proxy, a TLS-intercepting CA `az` does not trust, a missing tool), then
//! the `az` login everything after it signs in with.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::{Report, change, json_of};
use crate::ctx::{Ctx, Op, probing};
use crate::doctor::PROBE_CAP;
use crate::error::Failure;
use crate::registry::Domain;

/// The bundle Ubuntu's `update-ca-certificates` writes, which holds a
/// corporate CA once it is installed in the system store.
const SYSTEM_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";
/// `az account show` starts Python: slow, but local.
const AZ_CAP: Duration = Duration::from_secs(30);

/// Where each tool is, when it is on this run's PATH.
#[derive(Debug, Default)]
pub(crate) struct Tools {
    pub(crate) az: Option<PathBuf>,
    pub(crate) kubectl: Option<PathBuf>,
    pub(crate) kubelogin: Option<PathBuf>,
}

/// Step 1: the proxy and the TLS handshake http's doctor makes, then
/// `REQUESTS_CA_BUNDLE` when TLS is intercepted, then the tools.
pub(crate) fn preflight(ctx: &Ctx, domains: &[Domain], report: &mut Report) -> Tools {
    if let Some(http) = domains.iter().find(|domain| domain.name == "http") {
        let mut intercepted = false;
        for check in probing(PROBE_CAP, || (http.doctor)(ctx)) {
            intercepted |= check.check == "tls"
                && (check.detail.contains("TLS is intercepted")
                    || (!check.ok && check.detail.contains("does not trust")));
            report.check("network", check);
        }
        if intercepted {
            ca_bundle(ctx, report);
        }
    }
    let tools = Tools {
        az: which(ctx, "az"),
        kubectl: which(ctx, "kubectl"),
        kubelogin: which(ctx, "kubelogin"),
    };
    match &tools.az {
        Some(path) => report.ok("network", "az", path.display().to_string()),
        None => report.fail(
            "network",
            "az",
            "the Azure CLI is not on PATH: every Azure sign-in, Key Vault read and AKS connect uses it",
            "install it (https://learn.microsoft.com/cli/azure/install-azure-cli-linux), then run `agent-cli init` again",
        ),
    }
    // Missing, they matter only for a [[k8s.scope]]: the aks step says so.
    for (name, path) in [("kubectl", &tools.kubectl), ("kubelogin", &tools.kubelogin)] {
        match path {
            Some(path) => report.ok("network", name, path.display().to_string()),
            None => report.skip("network", name, format!("{name} is not on PATH")),
        }
    }
    tools
}

/// `az` is Python, and trusts its own certifi bundle rather than the system
/// store: behind an intercepting proxy `az login` fails until
/// `REQUESTS_CA_BUNDLE` names a bundle that holds the proxy's CA.
fn ca_bundle(ctx: &Ctx, report: &mut Report) {
    let export = format!(
        "add `export REQUESTS_CA_BUNDLE={SYSTEM_BUNDLE}` to ~/.profile and ~/.bashrc (~/.zshrc for zsh), and put the proxy's CA in the system store (sudo cp CA.crt /usr/local/share/ca-certificates/ && sudo update-ca-certificates), then open a new terminal"
    );
    match ctx.env("REQUESTS_CA_BUNDLE") {
        Some(path) if Path::new(&path).is_file() => report.ok(
            "network",
            "REQUESTS_CA_BUNDLE",
            format!("az trusts {path}, which should hold the proxy's CA"),
        ),
        Some(path) => report.fail(
            "network",
            "REQUESTS_CA_BUNDLE",
            format!("REQUESTS_CA_BUNDLE names {path}, which is not a file: az cannot make any TLS connection"),
            export,
        ),
        None => report.warn(
            "network",
            "REQUESTS_CA_BUNDLE",
            "TLS is intercepted and REQUESTS_CA_BUNDLE is not set: az trusts only its own bundle, so az login fails with CERTIFICATE_VERIFY_FAILED",
            export,
        ),
    }
}

/// `name` on this run's PATH (never the process's, so a test sees only its
/// own fakes).
pub(crate) fn which(ctx: &Ctx, name: &str) -> Option<PathBuf> {
    let path = ctx.env("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| candidates(&dir, name))
        .find(|candidate| runnable(candidate))
}

fn candidates(dir: &Path, name: &str) -> Vec<PathBuf> {
    if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| dir.join(name).with_extension(ext))
            .collect()
    } else {
        vec![dir.join(name)]
    }
}

fn runnable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

/// Step 2: whether `az` is signed in, signing in when a person is there to
/// do it (`--use-device-code` on WSL, which has no browser of its own).
pub(crate) fn sign_in(ctx: &Ctx, az: &Path, interactive: bool, report: &mut Report) -> bool {
    let wsl = ctx.env("WSL_DISTRO_NAME").is_some();
    let login = if wsl {
        "az login --use-device-code"
    } else {
        "az login"
    };
    let why = match account(ctx, az) {
        Ok(who) => {
            report.ok("sign-in", "az login", who);
            return true;
        }
        Err(why) => why,
    };
    if !interactive {
        report.fail(
            "sign-in",
            "az login",
            format!("az is not signed in: {why}"),
            format!("{login}{}, then `agent-cli init` again", tls_hint(&why)),
        );
        return false;
    }
    eprintln!("init: signing in to Azure ({login}); follow az's instructions below");
    let mut command = ctx.program(az);
    command.arg("login");
    if wsl {
        command.arg("--use-device-code");
    }
    let signed = match change(ctx, Login(command)) {
        Ok(None) => {
            report.would("sign-in", "az login", format!("would run {login}"));
            return false;
        }
        Ok(Some(())) => account(ctx, az),
        Err(error) => Err(format!("{error:#}")),
    };
    match signed {
        Ok(who) => {
            report.ok("sign-in", "az login", who);
            true
        }
        Err(why) => {
            report.fail(
                "sign-in",
                "az login",
                format!("{login} did not sign in: {why}"),
                format!("{login}{}, then `agent-cli init` again", tls_hint(&why)),
            );
            false
        }
    }
}

/// When `az` failed on a certificate, the step that fixes it.
fn tls_hint(why: &str) -> &'static str {
    if why.contains("CERTIFICATE_VERIFY_FAILED") || why.contains("SSL") {
        " (after setting REQUESTS_CA_BUNDLE: the network step says how)"
    } else {
        ""
    }
}

/// `az account show`: who is signed in and to which subscription, or why
/// nobody is.
fn account(ctx: &Ctx, az: &Path) -> Result<String, String> {
    let mut command = ctx.program(az);
    command.args(["account", "show", "--output", "json"]);
    let output = probing(AZ_CAP, || ctx.read(command)).map_err(|error| format!("{error:#}"))?;
    if !output.status.success() {
        // az's own line says ERROR; Python's warnings may come before it.
        let lines: Vec<&str> = output
            .stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let line = lines
            .iter()
            .find(|line| line.starts_with("ERROR"))
            .or(lines.last())
            .map_or("az account show failed", |line| line);
        return Err(line.to_owned());
    }
    let account = json_of(&output.stdout).unwrap_or(Value::Null);
    let user = account["user"]["name"].as_str().unwrap_or("someone");
    Ok(match account["name"].as_str() {
        Some(subscription) => format!("signed in as {user} (subscription {subscription})"),
        None => format!("signed in as {user}"),
    })
}

/// `az login` with the person's terminal: its prompts and device code on
/// stderr, the account list it prints on stdout dropped, since stdout is
/// init's JSON.
struct Login(Command);

impl Op for Login {
    type Output = ();

    fn plan(&self) -> Value {
        let argv: Vec<String> = std::iter::once(self.0.get_program())
            .chain(self.0.get_args())
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        json!({ "run": argv })
    }

    fn writes(&self) -> bool {
        true
    }

    fn perform(mut self, ctx: &Ctx) -> Result<()> {
        let mut child = self
            .0
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        loop {
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                bail!("az login exited with {status}");
            }
            if Instant::now() >= ctx.deadline() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    Failure::timed_out("az login was still waiting at the deadline")
                        .hint("az login --use-device-code, then `agent-cli init` again")
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
