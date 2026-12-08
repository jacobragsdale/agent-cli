use agent_cli_core::{Ctx, Exit, Failure, command, redact};
use anyhow::Result;
use serde_json::{Value, json};

use super::raw::{self, Raw};
use super::scrub::{self, Taken};
use super::{At, Scope, finished, program, request_timeout, scopes};

/// What kubectl adds to stderr when the command in the pod exits nonzero.
const TERMINATED: &str = "command terminated with exit code";

#[derive(clap::Args)]
pub struct KubectlRunArgs {
    #[command(flatten)]
    at: At,
    /// Keep managedFields in a JSON answer
    #[arg(long)]
    full: bool,
    /// kubectl's own arguments after `--`: get pods -o wide, describe pod NAME, logs NAME --tail 50, rollout restart deployment/api, top pods, auth can-i list secrets
    #[arg(last = true, required = true)]
    args: Vec<String>,
}

/// The kube context a call goes to: a scope's, or one the kubeconfig has
/// that no scope names (under `[k8s]`'s policy).
struct Place {
    scope: Option<Scope>,
    context: String,
}

fn kubectl_run(ctx: &Ctx, args: KubectlRunArgs) -> Result<Value> {
    let raw = raw::read(&args.args)?;
    ctx.usage_detail(format!("kubectl {}", raw.verb));
    let reveal = ctx.globals().reveal;
    if raw.template() && raw.may_hold_secrets && !reveal {
        return Err(Failure::usage(format!(
            "kubectl {} -o {} could print or transform a Secret's values; use -o json (values masked) or --reveal",
            raw.verb,
            raw.output.as_deref().unwrap_or_default()
        ))
        .hint("agent-cli k8s secret get NAME KEY --reveal")
        .into());
    }
    if raw.verb == "describe" && raw.may_hold_secrets && !reveal {
        return Err(Failure::usage(
            "kubectl describe on a Secret can print last-applied-configuration holding its values; use -o json (values masked) or --reveal",
        )
        .hint("agent-cli k8s secret get NAME KEY --reveal")
        .into());
    }
    let place = place(ctx, &args.at)?;
    let namespace = namespace(&args.at, &raw, place.scope.as_ref())?;
    let command = |words: &[String]| {
        let mut command = program("kubectl");
        command
            .args(["--context", &place.context])
            .arg(request_timeout(ctx.deadline()));
        if let Some(namespace) = &namespace {
            command.args(["-n", namespace]);
        }
        command.args(words);
        command
    };
    let output = match raw.effect {
        None => ctx.read(command(&raw.args))?,
        Some(effect) => ctx.write(effect, command(&raw.args))?,
    };
    if !output.status.success() && output.stderr.contains(TERMINATED) {
        let code = output.status.code().unwrap_or(1);
        let ran = json!({"text": redact(&output.stdout), "stderr": redact(&output.stderr)});
        return Err(Failure::new(
            Exit::Failed,
            format!("the command in the pod exited {code}"),
        )
        .with_data(ran)
        .into());
    }
    let stderr = output.stderr.trim().to_owned();
    let stderr = if reveal { stderr } else { redact(&stderr) };
    let stdout = finished(output)?;
    if raw.json() || raw.raw_api {
        let docs: Result<Vec<Value>, _> = serde_json::Deserializer::from_str(&stdout)
            .into_iter::<Value>()
            .collect();
        match docs {
            Ok(mut docs) if !docs.is_empty() => {
                let mut taken = Taken::default();
                for doc in &mut docs {
                    scrub::json(doc, !reveal, !args.full, &mut taken);
                }
                if taken.secrets > 0 {
                    ctx.note(format!(
                        "[values of {} Secret(s) masked; --reveal prints them]",
                        taken.secrets
                    ));
                }
                if taken.managed_fields > 0 {
                    ctx.note("[managedFields trimmed; --full keeps them]");
                }
                return Ok(if docs.len() == 1 {
                    docs.into_iter().next().unwrap_or(Value::Null)
                } else {
                    Value::Array(docs)
                });
            }
            _ if raw.may_hold_secrets && !reveal => {
                return Err(Failure::usage(
                    "kubectl's output could not be parsed as JSON to mask Secrets; pass --reveal if you intend to inspect raw output",
                )
                .hint("agent-cli k8s secret get NAME KEY --reveal")
                .into());
            }
            _ => {}
        }
    }
    let text = if reveal { stdout } else { redact(&stdout) };
    Ok(json!({"text": text, "stderr": stderr}))
}

/// The scope `--cluster` names (or the only one), else a kube context the
/// kubeconfig has, said in a note: the scope's policy is the guard, so a
/// context no scope names meets `[k8s]`'s.
fn place(ctx: &Ctx, at: &At) -> Result<Place> {
    let error = match at.scope(ctx) {
        Ok(scope) => {
            return Ok(Place {
                context: scope.context().to_owned(),
                scope: Some(scope),
            });
        }
        Err(error) => error,
    };
    let refused = error
        .downcast_ref::<Failure>()
        .is_some_and(|failure| matches!(failure.exit, Exit::Usage | Exit::Setup));
    let Some(wanted) = at.cluster.as_deref().filter(|_| refused) else {
        return Err(with_scopes(ctx, error));
    };
    let mut contexts = program("kubectl");
    contexts.args(["config", "get-contexts", "-o", "name"]);
    let known = finished(ctx.read(contexts)?)?;
    if !known.lines().any(|line| line.trim() == wanted) {
        return Err(with_scopes(ctx, error));
    }
    ctx.note(format!(
        "[{wanted} is a kube context no [[k8s.scope]] names: [k8s]'s policy applies]"
    ));
    Ok(Place {
        scope: None,
        context: wanted.to_owned(),
    })
}

/// The refusal with what `--cluster` takes: each scope's context and
/// namespaces.
fn with_scopes(ctx: &Ctx, error: anyhow::Error) -> anyhow::Error {
    let Ok(scopes) = scopes(ctx.config()) else {
        return error;
    };
    match error.downcast::<Failure>() {
        Ok(failure) if failure.exit == Exit::Usage && !scopes.is_empty() => {
            let listed: Vec<String> = scopes
                .iter()
                .map(|scope| {
                    let namespaces = match scope.namespaces.as_slice() {
                        [] => "any namespace".to_owned(),
                        listed => listed.join(","),
                    };
                    let policy = scope.policy().ok().flatten().map_or("allow", |p| p.word());
                    format!(
                        "{} ({}, {namespaces}, {policy})",
                        scope.name,
                        scope.context()
                    )
                })
                .collect();
            failure
                .hint(format!(
                    "agent-cli k8s context list  (--cluster takes a scope: {})",
                    listed.join("; ")
                ))
                .into()
        }
        Ok(failure) => failure.into(),
        Err(error) => error,
    }
}

/// The `-n` agent-cli adds: `--namespace`, else the scope's only one; none
/// when kubectl's own arguments name one or ask for every namespace.
fn namespace(at: &At, raw: &Raw, scope: Option<&Scope>) -> Result<Option<String>> {
    match (&at.namespace, &raw.namespace) {
        (Some(flag), Some(own)) if flag != own => {
            return Err(Failure::usage(format!(
                "--namespace says {flag} and kubectl's -n says {own}"
            ))
            .into());
        }
        (Some(flag), None) if raw.all_namespaces => {
            return Err(Failure::usage(format!(
                "--namespace says {flag} and kubectl's -A says every namespace"
            ))
            .into());
        }
        (_, Some(_)) => return Ok(None),
        (Some(flag), None) => return Ok(Some(flag.clone())),
        (None, None) => {}
    }
    if raw.all_namespaces {
        return Ok(None);
    }
    Ok(scope.and_then(|scope| match scope.namespaces.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }))
}

command! {
    pub KUBECTL_RUN = ["k8s", "kubectl", "run"], Varies,
    "Run any kubectl command in a configured cluster under its policy, Secrets masked",
    keywords: ["raw", "apply", "patch", "rollout", "restart", "scale", "replicas", "undo", "rollback", "revert", "cordon", "uncordon", "drain", "unschedulable", "taint", "exec", "nslookup", "env", "nc", "delete", "kill", "trigger", "hpa", "autoscaler", "pdb", "disruption", "quota", "limitrange", "namespaces", "storageclass", "pv", "crd", "custom", "api-resources", "rbac", "cert-manager", "gateway", "object", "kind", "arbitrary", "escape", "hatch", "deployment", "statefulset", "daemonset", "job", "cronjob", "node"],
    example: "k8s kubectl run --cluster prod -- get pods -o wide",
    run: kubectl_run,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::testing::{dry_run, k8s, k8s_with};

    #[test]
    fn a_read_runs_in_the_scope_with_its_namespace() {
        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "prod",
            "--",
            "get",
            "pods",
            "-o",
            "json",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert!(!outcome.json()["items"].as_array().unwrap().is_empty());

        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "qa",
            "--",
            "describe",
            "pod",
            "x",
            "-n",
            "dev",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert!(
            outcome.json()["text"]
                .as_str()
                .unwrap()
                .contains("Namespace:    dev")
        );
    }

    #[test]
    fn a_secret_read_as_json_or_yaml_prints_no_value_without_reveal() {
        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "qa",
            "--namespace",
            "dev",
            "--",
            "get",
            "secrets",
            "-o",
            "yaml",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let printed = outcome.stdout.clone();
        for item in outcome.json()["items"].as_array().unwrap() {
            for value in item["data"]
                .as_object()
                .into_iter()
                .flat_map(|data| data.values())
            {
                assert!(value.as_str().unwrap().starts_with("***"), "{printed}");
            }
        }
    }

    #[test]
    fn a_change_meets_the_scope_policy_and_dry_run() {
        let would = dry_run(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "prod",
            "--",
            "rollout",
            "restart",
            "deployment/api",
        ]);
        let run = would[0]["run"].as_array().unwrap();
        assert_eq!(run[1..3], [json!("--context"), json!("aks-prod")]);
        assert_eq!(
            run[4..],
            [
                json!("-n"),
                json!("prod"),
                json!("rollout"),
                json!("restart"),
                json!("deployment/api")
            ]
        );

        let outcome = k8s_with(
            &[
                "k8s",
                "kubectl",
                "run",
                "--cluster",
                "ro",
                "--",
                "delete",
                "pod",
                "x",
                "--yes",
            ],
            "[[k8s.scope]]\nname = \"ro\"\ncontext = \"aks-prod\"\nnamespaces = \"prod\"\npolicy = \"read_only\"\n",
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("read-only"), "{}", outcome.stderr);

        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "prod",
            "--",
            "delete",
            "pod",
            "x",
        ]);
        assert_eq!(outcome.code, 2, "a delete needs --yes: {outcome:?}");
    }

    #[test]
    fn another_context_or_a_disagreeing_namespace_is_refused() {
        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "prod",
            "--",
            "get",
            "pods",
            "--context",
            "aks-qa",
        ]);
        assert_eq!(outcome.code, 2, "{outcome:?}");
        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "qa",
            "--namespace",
            "dev",
            "--",
            "get",
            "pods",
            "-n",
            "uat",
        ]);
        assert_eq!(outcome.code, 2, "{outcome:?}");
        let outcome = k8s(&[
            "k8s",
            "kubectl",
            "run",
            "--cluster",
            "nope",
            "--",
            "get",
            "pods",
        ]);
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(
            outcome.stderr.contains("prod (aks-prod, prod, allow)"),
            "{}",
            outcome.stderr
        );
    }

    #[test]
    fn a_kube_context_no_scope_names_runs_with_a_note() {
        let outcome = k8s_with(
            &[
                "k8s",
                "kubectl",
                "run",
                "--cluster",
                "aks-qa",
                "--",
                "get",
                "pods",
                "-n",
                "dev",
                "-o",
                "json",
            ],
            "[[k8s.scope]]\nname = \"prod\"\ncontext = \"aks-prod\"\n",
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert!(
            outcome.stderr.contains("no [[k8s.scope]] names"),
            "{}",
            outcome.stderr
        );
    }
}
