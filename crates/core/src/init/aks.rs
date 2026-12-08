//! init's fourth step: every `[[k8s.scope]]` context in the kubeconfig and
//! signing in with the az login. A context that is missing is fetched with
//! `aks cluster connect` (which finds the cluster's group itself); one whose
//! kubelogin still asks for a device code, the prompt that hangs an agent,
//! is converted to `azurecli`.

use std::collections::HashMap;

use serde_json::Value;

use super::network::Tools;
use super::{Args, Report, change, json_of};
use crate::ctx::{Ctx, probing};
use crate::doctor::PROBE_CAP;
use crate::error::describe;
use crate::leaf::parse_leaf;
use crate::registry::Domain;

/// Installs both where install.sh's binary is, with no sudo.
const KUBE_TOOLS: &str = "az aks install-cli --install-location ~/.local/bin/kubectl --kubelogin-install-location ~/.local/bin/kubelogin";

/// A kubeconfig context as the k8s domain will need it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum State {
    Missing,
    /// It signs in through kubelogin, but not with the az login.
    Unconverted,
    /// Ready, with a word on how it signs in.
    Ready(&'static str),
}

pub(crate) fn connect(
    ctx: &Ctx,
    domains: &[Domain],
    args: &Args,
    tools: &Tools,
    signed_in: bool,
    report: &mut Report,
) {
    let contexts = scope_contexts(ctx);
    if args.skip_aks {
        report.skip("aks", "clusters", "--skip-aks");
        return;
    }
    if contexts.is_empty() {
        report.skip("aks", "clusters", "no [[k8s.scope]] in the config");
        return;
    }
    let Some(kubectl) = &tools.kubectl else {
        report.warn(
            "aks",
            "clusters",
            "kubectl is not on PATH: the k8s domain and AKS sign-in need it (and kubelogin)",
            KUBE_TOOLS,
        );
        return;
    };
    let mut view = ctx.program(kubectl);
    view.args(["config", "view", "--output", "json"]);
    let states = match probing(PROBE_CAP, || ctx.read(view)) {
        Ok(output) if output.status.success() => {
            states(&json_of(&output.stdout).unwrap_or(Value::Null))
        }
        // No kubeconfig yet reads as one with nothing in it.
        Ok(_) => HashMap::new(),
        Err(error) => {
            report.fail(
                "aks",
                "clusters",
                format!("kubectl config view: {error:#}"),
                "kubectl config view",
            );
            return;
        }
    };
    for name in contexts {
        let valid =
            !name.starts_with('-') && !name.chars().any(|c| c.is_whitespace() || c.is_control());
        if !valid {
            report.fail(
                "aks",
                &name,
                format!("invalid kube context name {name:?} in [[k8s.scope]]"),
                "fix the context name in config.toml / team.toml (must not start with '-' or hold whitespace)",
            );
            continue;
        }
        let state = states.get(&name).unwrap_or(&State::Missing);
        match state {
            State::Ready(how) => report.ok("aks", &name, format!("in the kubeconfig; {how}")),
            _ if !signed_in => report.skip("aks", &name, "waits for the az login"),
            State::Missing => fetch(ctx, domains, &name, report),
            State::Unconverted => convert(ctx, tools, &name, report),
        }
    }
}

/// Each `[[k8s.scope]]`'s context (its name when it names none), once.
fn scope_contexts(ctx: &Ctx) -> Vec<String> {
    let mut found = Vec::new();
    let scopes = ctx
        .config()
        .merged()
        .and_then(|table| table.get("k8s"))
        .and_then(|k8s| k8s.get("scope"))
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();
    for scope in scopes {
        let context = scope
            .get("context")
            .or_else(|| scope.get("name"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|context| !context.is_empty());
        if let Some(context) = context
            && !found.iter().any(|seen| seen == context)
        {
            found.push(context.to_owned());
        }
    }
    found
}

/// Each context in `kubectl config view -o json`, judged by its user.
pub(crate) fn states(kubeconfig: &Value) -> HashMap<String, State> {
    let users: HashMap<&str, &Value> = kubeconfig["users"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|user| Some((user["name"].as_str()?, &user["user"])))
        .collect();
    kubeconfig["contexts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|context| {
            let name = context["name"].as_str()?;
            let user = users.get(context["context"]["user"].as_str().unwrap_or_default());
            Some((
                name.to_owned(),
                judge(user.copied().unwrap_or(&Value::Null)),
            ))
        })
        .collect()
}

fn judge(user: &Value) -> State {
    // The in-tree Azure auth provider is gone from kubectl 1.26 on.
    if user["auth-provider"]["name"] == "azure" {
        return State::Unconverted;
    }
    let exec = &user["exec"];
    let command = exec["command"].as_str().unwrap_or_default();
    if !command.ends_with("kubelogin") && !command.ends_with("kubelogin.exe") {
        return State::Ready(if exec.is_null() {
            "it does not sign in through kubelogin"
        } else {
            "it signs in through its own exec plugin"
        });
    }
    let args: Vec<&str> = exec["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let azurecli = args
        .windows(2)
        .any(|pair| matches!(pair[0], "-l" | "--login") && pair[1] == "azurecli")
        || args.contains(&"--login=azurecli");
    if azurecli {
        State::Ready("kubelogin signs in with the az login")
    } else {
        State::Unconverted
    }
}

/// A missing context, fetched by the `aks cluster connect` this binary
/// has: the scope's context is the cluster's name, as connect writes it.
fn fetch(ctx: &Ctx, domains: &[Domain], name: &str, report: &mut Report) {
    let connect = domains
        .iter()
        .flat_map(|domain| domain.commands)
        .find(|command| command.path == ["aks", "cluster", "connect"]);
    let hint = format!("agent-cli aks cluster connect {name} --resource-group GROUP");
    let Some(connect) = connect else {
        report.fail(
            "aks",
            name,
            "not in the kubeconfig, and this build has no aks domain to fetch it",
            hint,
        );
        return;
    };
    let run = parse_leaf(connect, &["--".to_owned(), name.to_owned()])
        .map_err(anyhow::Error::from)
        .and_then(|matches| (connect.run)(ctx, &matches));
    match run {
        Ok(connected) => {
            let kubelogin = connected["kubelogin"].as_str().unwrap_or_default();
            if kubelogin.starts_with("converted") {
                report.ok(
                    "aks",
                    name,
                    format!("fetched with aks cluster connect; {kubelogin}"),
                );
            } else {
                report.warn(
                    "aks",
                    name,
                    format!("fetched with aks cluster connect, but kubelogin {kubelogin}"),
                    format!("kubelogin convert-kubeconfig -l azurecli --context {name}"),
                );
            }
        }
        Err(error) if error.downcast_ref::<crate::ctx::DryRun>().is_some() => {
            report.would("aks", name, "would run az aks get-credentials and kubelogin convert-kubeconfig -l azurecli (aks cluster connect)");
        }
        Err(error) => {
            let (_, message, said) = describe(&error);
            report.fail(
                "aks",
                name,
                format!("not in the kubeconfig, and aks cluster connect failed: {message}"),
                said.map_or(hint.clone(), |said| format!("{said}; or {hint}")),
            );
        }
    }
}

/// A context whose kubelogin would ask for a device code, converted to the
/// az login (kubelogin edits only that context's user).
fn convert(ctx: &Ctx, tools: &Tools, name: &str, report: &mut Report) {
    let hint = format!("kubelogin convert-kubeconfig -l azurecli --context {name}");
    let Some(kubelogin) = &tools.kubelogin else {
        report.warn(
            "aks",
            name,
            "its kubelogin asks for a device code, and kubelogin is not on PATH to convert it",
            KUBE_TOOLS,
        );
        return;
    };
    let mut command = ctx.program(kubelogin);
    command.args(["convert-kubeconfig", "-l", "azurecli", "--context", name]);
    match change(ctx, command) {
        Ok(Some(output)) if output.status.success() => {
            report.ok("aks", name, "converted to sign in with the az login");
        }
        Ok(Some(output)) => {
            let said = output
                .stderr
                .lines()
                .next()
                .unwrap_or("it failed")
                .trim()
                .to_owned();
            report.warn(
                "aks",
                name,
                format!("kubelogin convert-kubeconfig: {said}"),
                hint,
            );
        }
        Ok(None) => report.would("aks", name, format!("would run {hint}")),
        Err(error) => report.warn("aks", name, format!("{error:#}"), hint),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_context_is_judged_by_how_its_user_signs_in() {
        let kubeconfig = json!({
            "contexts": [
                {"name": "aks-dev", "context": {"cluster": "aks-dev", "user": "u-dev"}},
                {"name": "aks-prod", "context": {"cluster": "aks-prod", "user": "u-prod"}},
                {"name": "aks-old", "context": {"cluster": "aks-old", "user": "u-old"}},
                {"name": "kind", "context": {"cluster": "kind", "user": "u-kind"}},
                {"name": "aks-eq", "context": {"cluster": "aks-eq", "user": "u-eq"}},
            ],
            "users": [
                {"name": "u-dev", "user": {"exec": {"command": "kubelogin", "args": ["get-token", "--login", "azurecli", "--server-id", "x"]}}},
                {"name": "u-prod", "user": {"exec": {"command": "kubelogin", "args": ["get-token", "--login", "devicecode"]}}},
                {"name": "u-old", "user": {"auth-provider": {"name": "azure"}}},
                {"name": "u-kind", "user": {"client-certificate-data": "DATA+OMITTED"}},
                {"name": "u-eq", "user": {"exec": {"command": "/usr/local/bin/kubelogin", "args": ["get-token", "--login=azurecli"]}}},
            ],
        });
        let judged = states(&kubeconfig);
        assert!(matches!(judged["aks-dev"], State::Ready(_)));
        assert_eq!(judged["aks-prod"], State::Unconverted);
        assert_eq!(judged["aks-old"], State::Unconverted);
        assert!(matches!(judged["kind"], State::Ready(_)));
        assert!(matches!(judged["aks-eq"], State::Ready(_)));
        assert!(!judged.contains_key("aks-qa"));
        assert!(states(&Value::Null).is_empty());
    }
}
