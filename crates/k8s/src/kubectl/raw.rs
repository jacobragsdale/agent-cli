//! What `k8s kubectl run` makes of kubectl's own arguments before they go:
//! which verb they name and so what effect they have, which flags would
//! leave the scope, wait for a person or stream forever, where the namespace
//! and output format are, and whether a Secret could be in the answer.

use agent_cli_core::{Effect, Failure};
use anyhow::Result;

/// Verbs that change nothing, with the subcommand where only some do.
const READS: &[&str] = &[
    "get",
    "describe",
    "logs",
    "top",
    "events",
    "explain",
    "api-resources",
    "api-versions",
    "cluster-info",
    "version",
    "diff",
    "wait",
    "kustomize",
    "options",
    "auth can-i",
    "auth whoami",
    "rollout status",
    "rollout history",
];

const WRITES: &[&str] = &[
    "apply",
    "patch",
    "scale",
    "label",
    "annotate",
    "set",
    "create",
    "cordon",
    "uncordon",
    "taint",
    "exec",
    "debug",
    "cp",
    "run",
    "expose",
    "autoscale",
    "certificate",
    "replace",
    "rollout restart",
    "rollout undo",
    "rollout pause",
    "rollout resume",
    "auth reconcile",
];

const DESTRUCTIVE: &[&str] = &["delete", "drain"];

/// Verbs that never finish, need a terminal, or reach past the scope.
const REFUSED: &[(&str, &str)] = &[
    (
        "config",
        "it reads or changes the kubeconfig, credentials included",
    ),
    ("edit", "it opens an editor; use patch or apply"),
    ("port-forward", "it runs until stopped"),
    ("proxy", "it runs until stopped"),
    ("attach", "it needs a terminal"),
    ("plugin", "plugins run outside agent-cli's checks"),
    ("completion", "it prints shell code, not data"),
    ("alpha", "alpha commands are not classified"),
];

/// Global flags that pick another cluster or identity: the scope's
/// context, and so its policy, is the only way in.
const ESCAPES: &[&str] = &[
    "--context",
    "--kubeconfig",
    "--cluster",
    "--server",
    "-s",
    "--user",
    "--token",
    "--username",
    "--password",
    "--certificate-authority",
    "--client-certificate",
    "--client-key",
    "--tls-server-name",
    "--insecure-skip-tls-verify",
];

/// Flags whose value is the next word, so the verb is not mistaken for it.
const VALUED: &[&str] = &[
    "-n",
    "--namespace",
    "--as",
    "--as-group",
    "--as-uid",
    "--request-timeout",
    "-v",
    "--v",
    "-o",
    "--output",
    "-l",
    "--selector",
    "-c",
    "--container",
    "--field-selector",
    "-f",
    "--filename",
    "-k",
    "--kustomize",
    "--tail",
    "--since",
    "--type",
    "--patch",
    "--replicas",
    "--image",
    "--from",
    "--to-revision",
    "--for",
    "--timeout",
    "--sort-by",
    "--subresource",
];

/// Output formats that print what a template picks: a Secret's value among
/// them, which only a second, JSON read can find to mask.
const TEMPLATES: &[&str] = &[
    "jsonpath",
    "jsonpath-as-json",
    "jsonpath-file",
    "go-template",
    "go-template-file",
    "template",
    "templatefile",
    "custom-columns",
    "custom-columns-file",
];

/// kubectl's arguments, read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Raw {
    /// `get`, `rollout restart`: what the usage log and errors name.
    pub(crate) verb: String,
    /// `None` reads; else the change's effect.
    pub(crate) effect: Option<Effect>,
    /// `-n`/`--namespace` as given among the arguments.
    pub(crate) namespace: Option<String>,
    pub(crate) all_namespaces: bool,
    /// The `-o` format's name (`json`, `jsonpath`), `None` for the table.
    pub(crate) output: Option<String>,
    /// As they will go: `-o yaml` asks for JSON, which agent-cli prints.
    pub(crate) args: Vec<String>,
    /// A word names secrets, `all`, or a file whose kinds are unknown.
    pub(crate) may_hold_secrets: bool,
}

impl Raw {
    pub(crate) fn json(&self) -> bool {
        self.output.as_deref() == Some("json")
    }

    /// A go-template can `base64decode` what it prints.
    pub(crate) fn decodes(&self) -> bool {
        self.output
            .as_deref()
            .is_some_and(|format| format.contains("template"))
    }

    pub(crate) fn template(&self) -> bool {
        self.output
            .as_deref()
            .is_some_and(|format| TEMPLATES.contains(&format))
    }

    /// The same arguments asking for JSON: what a template's answer is
    /// checked against.
    pub(crate) fn as_json(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.args.len());
        let mut words = self.args.iter();
        while let Some(word) = words.next() {
            match flag_value(word, &["-o", "--output"]) {
                Some(value) => {
                    if value.is_none() {
                        words.next();
                    }
                    out.extend(["-o".to_owned(), "json".to_owned()]);
                }
                None => out.push(word.clone()),
            }
        }
        out
    }
}

/// `Some(Some(value))` for `-o=x`, `-ox` or `--output=x`; `Some(None)` when
/// the value is the next word; `None` when `word` is not one of `names`.
fn flag_value(word: &str, names: &[&str]) -> Option<Option<String>> {
    for name in names {
        if word == *name {
            return Some(None);
        }
        if let Some(value) = word.strip_prefix(&format!("{name}=")) {
            return Some(Some(value.to_owned()));
        }
        // pflag's `-nprod`, `-ojson`: a one-letter flag runs into its value.
        if name.len() == 2
            && !name.starts_with("--")
            && word.len() > 2
            && let Some(value) = word.strip_prefix(name)
        {
            return Some(Some(value.to_owned()));
        }
    }
    None
}

fn usage(why: String) -> anyhow::Error {
    Failure::usage(why)
        .hint("agent-cli k8s kubectl run --help")
        .into()
}

/// Reads `args` (what followed agent-cli's `--`); a second `--` starts the
/// command `exec` runs in the pod, which is never read as kubectl's.
pub(crate) fn read(args: &[String]) -> Result<Raw> {
    let end = args
        .iter()
        .position(|word| word == "--")
        .unwrap_or(args.len());
    let (own, after) = args.split_at(end);
    let mut positional: Vec<&str> = Vec::new();
    let mut namespace = None;
    let mut all_namespaces = false;
    let mut output: Option<String> = None;
    let mut dry_run = false;
    let mut forced = false;
    let mut pruned = false;
    let mut files = false;
    let mut out_args: Vec<String> = Vec::with_capacity(args.len());
    let mut flags: Vec<&str> = Vec::new();
    let mut words = own.iter();
    while let Some(word) = words.next() {
        let name = word.split('=').next().unwrap_or_default();
        if ESCAPES.contains(&name) {
            return Err(usage(format!(
                "{name} would leave the scope: --cluster picks the cluster, and its context and policy come with it"
            )));
        }
        if let Some(value) = flag_value(word, &["-n", "--namespace"]) {
            let value = match value {
                Some(value) => value,
                None => words.next().cloned().unwrap_or_default(),
            };
            out_args.push("-n".to_owned());
            out_args.push(value.clone());
            namespace = Some(value);
            continue;
        }
        if let Some(value) = flag_value(word, &["-o", "--output"]) {
            let value = match value {
                Some(value) => value,
                None => words.next().cloned().unwrap_or_default(),
            };
            let format = value.split('=').next().unwrap_or_default().to_owned();
            // The answer is printed as JSON either way, and only JSON can
            // be read to mask a Secret and trim managedFields.
            let sent = if format == "yaml" {
                "json".to_owned()
            } else {
                value
            };
            out_args.extend(["-o".to_owned(), sent]);
            output = Some(if format == "yaml" {
                "json".to_owned()
            } else {
                format
            });
            continue;
        }
        match name {
            "-A" | "--all-namespaces" => all_namespaces = !word.ends_with("=false"),
            "--dry-run" => dry_run = !matches!(word.as_str(), "--dry-run=none"),
            "--force" => forced = !word.ends_with("=false"),
            "--prune" => pruned = !word.ends_with("=false"),
            "-f" | "--filename" | "-k" | "--kustomize" | "-R" => files = true,
            _ => {}
        }
        out_args.push(word.clone());
        if word.starts_with('-') {
            flags.push(name);
            if VALUED.contains(&name)
                && !word.contains('=')
                && let Some(value) = words.next()
            {
                out_args.push(value.clone());
            }
        } else {
            positional.push(word);
        }
    }
    out_args.extend(after.iter().cloned());

    let Some(first) = positional.first().copied() else {
        return Err(usage(
            "no kubectl verb after --: e.g. -- get pods -o wide".to_owned(),
        ));
    };
    let two = positional
        .get(1)
        .map(|second| format!("{first} {second}"))
        .unwrap_or_default();
    if let Some((verb, why)) = REFUSED.iter().find(|(verb, _)| *verb == first) {
        return Err(usage(format!("kubectl {verb} is not run here: {why}")));
    }
    let known = |list: &[&str]| list.contains(&two.as_str()) || list.contains(&first);
    let effect = if known(READS) {
        None
    } else if known(DESTRUCTIVE) || (first == "replace" && forced) || (first == "apply" && pruned) {
        Some(Effect::Destructive)
    } else if known(WRITES) {
        Some(Effect::Write)
    } else {
        return Err(usage(format!(
            "kubectl {first} is not a verb agent-cli knows how to classify; it runs: {}",
            READS
                .iter()
                .chain(WRITES)
                .chain(DESTRUCTIVE)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        )));
    };
    let verb = if [READS, WRITES]
        .iter()
        .any(|list| list.contains(&two.as_str()))
    {
        two
    } else {
        first.to_owned()
    };
    refuse_waiting(first, &flags)?;
    // kubectl's own --dry-run sends nothing that stays.
    let effect = effect.filter(|_| !dry_run);
    let may_hold_secrets = files
        || positional[1..].iter().any(|word| {
            word.split([',', '/']).any(|part| {
                let part = part.to_ascii_lowercase();
                part == "all"
                    || part
                        .split('.')
                        .next()
                        .is_some_and(|kind| kind.contains("secret"))
            })
        })
        || (first == "get" && positional.len() == 1);
    Ok(Raw {
        verb,
        effect,
        namespace,
        all_namespaces,
        output,
        args: out_args,
        may_hold_secrets,
    })
}

/// A follow, a watch or a terminal would hold the command until its
/// deadline kills it, with nothing printed.
fn refuse_waiting(verb: &str, flags: &[&str]) -> Result<()> {
    let refused: &[&str] = match verb {
        "logs" => &["-f", "--follow"],
        "get" | "events" => &["-w", "--watch", "--watch-only"],
        "exec" | "debug" | "run" => &["-i", "-t", "-it", "-ti", "--stdin", "--tty", "--attach"],
        _ => &[],
    };
    match flags.iter().find(|flag| refused.contains(flag)) {
        Some(flag) => Err(usage(format!(
            "kubectl {verb} {flag} waits for a person or streams until stopped; run it without {flag} (logs: --tail N)"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(line: &str) -> Result<Raw> {
        let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
        read(&args)
    }

    #[test]
    fn verbs_read_as_their_effect() {
        assert_eq!(raw("get pods -o wide").unwrap().effect, None);
        assert_eq!(raw("rollout status deployment/api").unwrap().effect, None);
        assert_eq!(raw("auth can-i list pods").unwrap().verb, "auth can-i");
        assert_eq!(
            raw("rollout restart deployment/api").unwrap().effect,
            Some(Effect::Write)
        );
        assert_eq!(
            raw("delete pod x").unwrap().effect,
            Some(Effect::Destructive)
        );
        assert_eq!(
            raw("replace --force -f x.yaml").unwrap().effect,
            Some(Effect::Destructive)
        );
        assert_eq!(
            raw("replace -f x.yaml").unwrap().effect,
            Some(Effect::Write)
        );
        assert_eq!(
            raw("apply -f x.yaml --dry-run=server").unwrap().effect,
            None,
            "kubectl's own dry run changes nothing"
        );
        assert_eq!(
            raw("apply -f x.yaml --dry-run=none").unwrap().effect,
            Some(Effect::Write)
        );
        assert_eq!(raw("-n web get pods").unwrap().verb, "get");
    }

    #[test]
    fn flags_that_leave_the_scope_or_never_finish_are_refused() {
        for line in [
            "get pods --context other",
            "--kubeconfig=/tmp/k get pods",
            "get pods --server https://x",
            "get pods --token abc",
            "logs api -f",
            "get pods -w",
            "exec -it api -- sh",
            "config view --raw",
            "port-forward svc/api 8080:80",
            "edit deployment api",
            "frobnicate pods",
            "",
        ] {
            let error = raw(line).expect_err(line);
            let failure = error.downcast_ref::<Failure>().expect(line);
            assert_eq!(failure.exit.code(), 2, "{line}");
        }
        assert!(
            raw("exec api -- kubectl --context x get pods").is_ok(),
            "what follows the pod's -- is the pod's"
        );
    }

    #[test]
    fn namespace_output_and_secrets_are_found_in_any_spelling() {
        let read = raw("get secret db -nweb -oyaml").unwrap();
        assert_eq!(read.namespace.as_deref(), Some("web"));
        assert!(read.json(), "yaml is read as JSON");
        assert!(read.may_hold_secrets);
        assert_eq!(
            read.args,
            ["get", "secret", "db", "-n", "web", "-o", "json"]
        );
        let read = raw("get secrets,configmaps --namespace=web -o jsonpath={.items}").unwrap();
        assert!(read.template() && read.may_hold_secrets);
        assert_eq!(
            read.as_json(),
            ["get", "secrets,configmaps", "-n", "web", "-o", "json"]
        );
        assert!(!raw("get pods -A").unwrap().may_hold_secrets);
        assert!(raw("get pods -A").unwrap().all_namespaces);
        assert!(raw("get -f x.yaml").unwrap().may_hold_secrets);
        assert!(raw("get all").unwrap().may_hold_secrets);
    }
}
