//! `k8s pod …`: what a pod is, read from kubectl's JSON the way `kubectl get
//! pods` prints it. The STATUS word, the owner resolution (a ReplicaSet named
//! for a pod-template hash is its Deployment) and the container states are
//! ported from az-tui's `kube.rs`.

pub(crate) mod get;
pub(crate) mod list;
pub(crate) mod logs;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::kubectl::{Target, age, digest, non_empty, owner_of};

/// One pod as `kubectl get pods` lists it, with the owner resolved.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PodRow {
    /// `cluster/namespace/name`: what `pod get`, `logs` and `delete` take.
    id: String,
    name: String,
    /// Only when the listing spans namespaces.
    namespace: Option<String>,
    /// kubectl's STATUS word: Running, CrashLoopBackOff, Init:1/2, Terminating…
    status: String,
    /// Containers ready of containers: 1/2.
    ready: String,
    restarts: u64,
    age: Option<String>,
    node: Option<String>,
    /// What made it: Deployment/orders-api, StatefulSet/redis, Job/…
    owner: Option<String>,
}

pub(crate) fn row(target: &Target, item: &Value) -> Option<PodRow> {
    let name = item["metadata"]["name"].as_str()?;
    let containers = containers(item);
    Some(PodRow {
        id: target.id(item),
        name: name.to_owned(),
        namespace: target.row_namespace(item),
        status: status_word(item),
        ready: format!(
            "{}/{}",
            containers.iter().filter(|held| held.ready).count(),
            containers.len()
        ),
        restarts: containers.iter().map(|held| held.restarts).sum(),
        age: age(&item["metadata"]["creationTimestamp"]),
        node: non_empty(&item["spec"]["nodeName"]).map(str::to_owned),
        owner: owner_of(item),
    })
}

/// One container, joined from its spec and its status.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ContainerRow {
    name: String,
    /// The image it runs, tag included: what `acr manifest get` takes.
    image: String,
    /// The digest it is running, when the kubelet reports one.
    digest: Option<String>,
    pub(crate) ready: bool,
    restarts: u64,
    /// Running, or why it waits or stopped: CrashLoopBackOff, Completed, ExitCode:137.
    state: String,
    /// What the kubelet said with that: the secret a CreateContainerConfigError
    /// misses, the image an ImagePullBackOff cannot pull, a crash's last words.
    message: Option<String>,
    /// Why it last stopped: "Error (exit 1)", "OOMKilled (exit 137)".
    last_termination: Option<String>,
    /// What it mounts: `VOLUME at PATH`, ` (ro)` when read-only.
    mounts: Vec<String>,
}

/// The containers, native sidecars first: an init container that restarts
/// always runs beside them, and kubectl counts it as one.
pub(crate) fn containers(item: &Value) -> Vec<ContainerRow> {
    let sidecars = item["spec"]["initContainers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|spec| is_sidecar(spec));
    let statuses = statuses(item, &["initContainerStatuses", "containerStatuses"]);
    sidecars
        .chain(item["spec"]["containers"].as_array().into_iter().flatten())
        .filter_map(|spec| container_row(spec, &statuses))
        .collect()
}

/// The init containers that run to completion before the rest start, in
/// order: the one still going, or failed, is why a pod sits in `Init:`.
pub(crate) fn init_containers(item: &Value) -> Vec<ContainerRow> {
    let statuses = statuses(item, &["initContainerStatuses"]);
    item["spec"]["initContainers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|spec| !is_sidecar(spec))
        .filter_map(|spec| container_row(spec, &statuses))
        .collect()
}

/// The containers `kubectl debug` added.
pub(crate) fn ephemeral_containers(item: &Value) -> Vec<ContainerRow> {
    let statuses = statuses(item, &["ephemeralContainerStatuses"]);
    item["spec"]["ephemeralContainers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|spec| container_row(spec, &statuses))
        .collect()
}

fn statuses<'a>(item: &'a Value, keys: &[&str]) -> Vec<&'a Value> {
    keys.iter()
        .flat_map(|key| item["status"][key].as_array().into_iter().flatten())
        .collect()
}

fn container_row(spec: &Value, statuses: &[&Value]) -> Option<ContainerRow> {
    let name = spec["name"].as_str()?;
    let status = statuses
        .iter()
        .copied()
        .find(|status| status["name"].as_str() == Some(name));
    let state = status.map(|status| &status["state"]);
    let word = state.map_or_else(
        || "Waiting".to_owned(),
        |state| {
            if !state["running"].is_null() {
                "Running".to_owned()
            } else if let Some(reason) = non_empty(&state["waiting"]["reason"]) {
                reason.to_owned()
            } else if !state["terminated"].is_null() {
                termination_word(&state["terminated"])
            } else {
                "Waiting".to_owned()
            }
        },
    );
    let last = status
        .map(|status| &status["lastState"]["terminated"])
        .filter(|terminated| !terminated.is_null());
    let message = state
        .and_then(|state| {
            non_empty(&state["waiting"]["message"])
                .or_else(|| non_empty(&state["terminated"]["message"]))
        })
        .or_else(|| last.and_then(|terminated| non_empty(&terminated["message"])))
        .map(|message| message.trim().to_owned());
    Some(ContainerRow {
        name: name.to_owned(),
        image: status
            .and_then(|status| non_empty(&status["image"]))
            .or_else(|| non_empty(&spec["image"]))
            .unwrap_or_default()
            .to_owned(),
        digest: status.and_then(|status| digest(&status["imageID"])),
        ready: status.is_some_and(|status| status["ready"].as_bool() == Some(true)),
        restarts: status
            .and_then(|status| status["restartCount"].as_u64())
            .unwrap_or_default(),
        state: word,
        message,
        last_termination: last.map(|terminated| {
            format!(
                "{} (exit {})",
                non_empty(&terminated["reason"]).unwrap_or("Terminated"),
                terminated["exitCode"].as_i64().unwrap_or_default()
            )
        }),
        mounts: spec["volumeMounts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|mount| {
                let read_only = if mount["readOnly"] == true {
                    " (ro)"
                } else {
                    ""
                };
                Some(format!(
                    "{} at {}{read_only}",
                    non_empty(&mount["name"])?,
                    non_empty(&mount["mountPath"])?
                ))
            })
            .collect(),
    })
}

/// The command that says why a container restarted: its previous run's log,
/// for the first container that stopped and came back. `--container` only
/// when there is more than one, as kubectl needs it then.
pub(crate) fn previous_logs(id: &str, containers: &[ContainerRow]) -> Option<String> {
    let crashed = containers
        .iter()
        .find(|held| held.restarts > 0 && held.last_termination.is_some())?;
    let which = if containers.len() > 1 {
        format!(" --container {}", crashed.name)
    } else {
        String::new()
    };
    Some(format!(
        "agent-cli k8s pod logs {id} --previous --tail 50{which}"
    ))
}

/// Whether a pod's Ready condition holds: what a Service's endpoints and a
/// workload's ready count go by.
pub(crate) fn ready(pod: &Value) -> bool {
    pod["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|condition| condition["type"] == "Ready" && condition["status"] == "True")
}

/// What a workload short of ready pods asks next: the first of its pods that
/// is not ready, whose own `pod get` note leads on to its log, and whose
/// events say why it is not scheduled.
pub(crate) fn first_unready(target: &Target, pods: &[&Value]) -> Option<String> {
    pods.iter()
        .find(|pod| !ready(pod))
        .map(|pod| format!("agent-cli k8s pod get {}", target.id(pod)))
}

/// The SecretProviderClasses a pod's Secrets Store CSI volumes mount.
pub(crate) fn csi_classes(item: &Value) -> Vec<&str> {
    item["spec"]["volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|volume| &volume["csi"])
        .filter(|csi| csi["driver"].as_str() == Some("secrets-store.csi.k8s.io"))
        .filter_map(|csi| non_empty(&csi["volumeAttributes"]["secretProviderClass"]))
        .collect()
}

/// The Key Vault secrets an Azure SecretProviderClass mounts, as `vault/name`:
/// `parameters.keyvaultName` and each `objectName` in the `objects` YAML
/// string whose `objectType` is a secret or a certificate (a certificate's
/// value is its backing secret); keys are not secrets.
pub(crate) fn key_vault_ids(class: &Value) -> Vec<String> {
    let parameters = &class["spec"]["parameters"];
    let Some(vault) = non_empty(&parameters["keyvaultName"]) else {
        return Vec::new();
    };
    let objects = parameters["objects"].as_str().unwrap_or_default();
    let field = |line: &str, key: &str| {
        line.trim()
            .trim_start_matches("- ")
            .trim()
            .strip_prefix(key)
            .map(|value| value.trim().trim_matches(['"', '\'']).to_owned())
    };
    let mut found: Vec<(String, String)> = Vec::new();
    for line in objects.lines() {
        if let Some(name) = field(line, "objectName:") {
            found.push((name, "secret".to_owned()));
        } else if let Some(kind) = field(line, "objectType:")
            && let Some(last) = found.last_mut()
        {
            last.1 = kind.to_ascii_lowercase();
        }
    }
    found
        .into_iter()
        .filter(|(name, kind)| !name.is_empty() && matches!(kind.as_str(), "secret" | "cert"))
        .map(|(name, _)| format!("{vault}/{name}"))
        .collect()
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Probe {
    container: String,
    /// liveness, readiness or startup.
    kind: &'static str,
    /// `GET :http/healthz`, `TCP :8080`, `exec cat /tmp/ready`, `gRPC :9000`.
    action: String,
    initial_delay: Option<i64>,
    period: Option<i64>,
    failure_threshold: Option<i64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Volume {
    name: String,
    /// persistentVolumeClaim, configMap, secret, csi, emptyDir, projected…
    kind: String,
    /// The PVC, configmap or secret's id; a CSI volume's driver and class.
    source: Option<String>,
}

pub(crate) fn strings(map: &Value) -> BTreeMap<String, String> {
    map.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}

/// The containers (and native sidecars) a pod runs, by name.
pub(crate) fn running(spec: &Value) -> impl Iterator<Item = (&str, &Value)> {
    spec["initContainers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|held| held["restartPolicy"] == "Always")
        .chain(spec["containers"].as_array().into_iter().flatten())
        .filter_map(|held| Some((non_empty(&held["name"])?, held)))
}

pub(crate) fn probes(spec: &Value) -> Vec<Probe> {
    let mut found = Vec::new();
    for (container, held) in running(spec) {
        for (key, kind) in [
            ("livenessProbe", "liveness"),
            ("readinessProbe", "readiness"),
            ("startupProbe", "startup"),
        ] {
            let probe = &held[key];
            if !probe.is_object() {
                continue;
            }
            let port = |handler: &Value| match &handler["port"] {
                Value::String(name) => name.clone(),
                other => other.to_string(),
            };
            let action = if probe["httpGet"].is_object() {
                let get = &probe["httpGet"];
                format!("GET :{}{}", port(get), get["path"].as_str().unwrap_or("/"))
            } else if probe["tcpSocket"].is_object() {
                format!("TCP :{}", port(&probe["tcpSocket"]))
            } else if probe["grpc"].is_object() {
                format!("gRPC :{}", port(&probe["grpc"]))
            } else {
                let command: Vec<&str> = probe["exec"]["command"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                format!("exec {}", command.join(" "))
            };
            found.push(Probe {
                container: container.to_owned(),
                kind,
                action,
                initial_delay: probe["initialDelaySeconds"].as_i64(),
                period: probe["periodSeconds"].as_i64(),
                failure_threshold: probe["failureThreshold"].as_i64(),
            });
        }
    }
    found
}

/// Each container's `resources.requests` or `.limits`, for those that set any.
pub(crate) fn sized(spec: &Value, key: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    running(spec)
        .map(|(container, held)| (container.to_owned(), strings(&held["resources"][key])))
        .filter(|(_, sizes)| !sizes.is_empty())
        .collect()
}

/// Each volume by the kind of its source; a PVC, configmap or secret by
/// its id, which its own command takes.
pub(crate) fn volumes(spec: &Value, in_namespace: &dyn Fn(&str) -> String) -> Vec<Volume> {
    spec["volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|volume| {
            let (kind, held) = volume
                .as_object()?
                .iter()
                .find(|(key, _)| key.as_str() != "name")?;
            let named = |key: &str| non_empty(&held[key]).map(in_namespace);
            let source = match kind.as_str() {
                "persistentVolumeClaim" => named("claimName"),
                "configMap" => named("name"),
                "secret" => named("secretName"),
                "csi" => non_empty(&held["driver"]).map(|driver| {
                    non_empty(&held["volumeAttributes"]["secretProviderClass"])
                        .map_or_else(|| driver.to_owned(), |class| format!("{driver} ({class})"))
                }),
                _ => None,
            };
            Some(Volume {
                name: volume["name"].as_str().unwrap_or_default().to_owned(),
                kind: kind.clone(),
                source,
            })
        })
        .collect()
}

/// The images a pod template's containers run, as it names them.
pub(crate) fn images(spec: &Value) -> Vec<String> {
    spec["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|container| non_empty(&container["image"]).map(str::to_owned))
        .collect()
}

/// What a stopped container says: its reason, or its exit code when it gave
/// none.
fn termination_word(terminated: &Value) -> String {
    non_empty(&terminated["reason"]).map_or_else(
        || {
            format!(
                "ExitCode:{}",
                terminated["exitCode"].as_i64().unwrap_or_default()
            )
        },
        str::to_owned,
    )
}

fn is_sidecar(spec: &Value) -> bool {
    spec["restartPolicy"].as_str() == Some("Always")
}

/// The STATUS word `kubectl get pods` prints, cut to the cases that come up:
/// the pod's own reason or phase, overridden by the first init container
/// still going, else by whatever the containers wait on or stopped for, and
/// `Terminating` over all of it once a delete is in.
// ponytail: skipped from kubectl's printPod — Signal:N, NotReady,
// NodeLost→Unknown, and the "(N ago)" restart suffix.
pub(crate) fn status_word(item: &Value) -> String {
    let status = &item["status"];
    let phase = status["phase"].as_str().unwrap_or("Unknown");
    let mut word = non_empty(&status["reason"]).unwrap_or(phase).to_owned();
    let init_total = item["spec"]["initContainers"]
        .as_array()
        .map_or(0, Vec::len);
    let mut initializing = false;
    for (index, held) in status["initContainerStatuses"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let state = &held["state"];
        let terminated = &state["terminated"];
        let sidecar = item["spec"]["initContainers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|spec| spec["name"] == held["name"] && is_sidecar(spec));
        // A sidecar that started has done its part of the init.
        if sidecar && !state["running"].is_null() {
            continue;
        }
        if !terminated.is_null() {
            if terminated["exitCode"].as_i64() == Some(0) {
                continue;
            }
            word = format!("Init:{}", termination_word(terminated));
        } else if let Some(reason) =
            non_empty(&state["waiting"]["reason"]).filter(|reason| *reason != "PodInitializing")
        {
            word = format!("Init:{reason}");
        } else {
            word = format!("Init:{index}/{init_total}");
        }
        initializing = true;
        break;
    }
    if !initializing {
        let mut has_running = false;
        // Back to front, the way kubectl reads them, so the first container's
        // reason is the one that stands.
        for held in status["containerStatuses"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
        {
            let state = &held["state"];
            if let Some(reason) = non_empty(&state["waiting"]["reason"]) {
                word = reason.to_owned();
            } else if !state["terminated"].is_null() {
                word = termination_word(&state["terminated"]);
            } else if held["ready"].as_bool() == Some(true) && !state["running"].is_null() {
                has_running = true;
            }
        }
        if word == "Completed" && has_running {
            word = "Running".to_owned();
        }
    }
    if !item["metadata"]["deletionTimestamp"].is_null() && !matches!(phase, "Succeeded" | "Failed")
    {
        word = "Terminating".to_owned();
    }
    word
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{k8s, run};

    #[test]
    fn a_native_sidecar_counts_as_a_container_once_it_runs() {
        let pod = json!({
            "metadata": {"name": "web-1"},
            "spec": {
                "initContainers": [{"name": "shipper", "restartPolicy": "Always"}],
                "containers": [{"name": "main"}]
            },
            "status": {
                "phase": "Running",
                "initContainerStatuses": [{"name": "shipper", "ready": true, "restartCount": 0,
                                           "state": {"running": {}}}],
                "containerStatuses": [{"name": "main", "ready": true, "restartCount": 0,
                                       "state": {"running": {}}}]
            }
        });
        assert_eq!(status_word(&pod), "Running", "as kubectl prints it");
        let names: Vec<String> = containers(&pod).into_iter().map(|held| held.name).collect();
        assert_eq!(names, ["shipper", "main"]);
    }

    #[test]
    fn a_status_word_follows_kubectl_for_terminating_completed_and_init() {
        let outcome = k8s(&[
            "k8s",
            "pod",
            "list",
            "--cluster",
            "prod",
            "--fields",
            "name,status",
        ]);
        assert_eq!(outcome.json()[1]["status"], "Terminating");
        let outcome = k8s(&[
            "k8s",
            "pod",
            "list",
            "--cluster",
            "qa",
            "--namespace",
            "qa",
            "--fields",
            "status,owner",
        ]);
        assert_eq!(
            outcome.json()[2],
            json!({"status": "Completed", "owner": "Job/nightly-report"})
        );

        let init = json!({
            "metadata": {"name": "p"},
            "spec": {"initContainers": [{"name": "a"}, {"name": "b"}], "containers": [{"name": "c"}]},
            "status": {"phase": "Pending", "initContainerStatuses": [
                {"state": {"terminated": {"exitCode": 0}}},
                {"state": {"waiting": {"reason": "PodInitializing"}}},
            ]},
        });
        assert_eq!(status_word(&init), "Init:1/2");
        let failed = json!({"status": {"phase": "Pending", "initContainerStatuses": [{"state": {"terminated": {"exitCode": 3}}}]}});
        assert_eq!(status_word(&failed), "Init:ExitCode:3");
    }

    #[test]
    fn the_previous_log_names_the_restarted_container_only_when_there_are_several() {
        let pod = |names: &[&str]| {
            json!({
                "spec": {"containers": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()},
                "status": {"containerStatuses": [
                    {"name": "proxy", "restartCount": 0},
                    {"name": "api", "restartCount": 3, "lastState": {"terminated": {"reason": "OOMKilled", "exitCode": 137}}},
                ]},
            })
        };
        assert_eq!(
            previous_logs("qa/dev/p", &containers(&pod(&["proxy", "api"]))).as_deref(),
            Some("agent-cli k8s pod logs qa/dev/p --previous --tail 50 --container api")
        );
        assert_eq!(
            previous_logs("qa/dev/p", &containers(&pod(&["api"]))).as_deref(),
            Some("agent-cli k8s pod logs qa/dev/p --previous --tail 50")
        );
        assert_eq!(
            previous_logs("qa/dev/p", &containers(&pod(&["proxy"]))),
            None
        );
    }

    #[test]
    fn an_id_names_the_scope_and_namespace_and_a_disagreeing_flag_is_refused() {
        let outcome = k8s(&[
            "k8s",
            "pod",
            "get",
            "qa/dev/redis-0",
            "--fields",
            "id,name,namespace",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(
            outcome.json(),
            json!({"id": "qa/dev/redis-0", "name": "redis-0", "namespace": "dev"})
        );
        let outcome = k8s(&[
            "k8s",
            "pod",
            "get",
            "dev/redis-0",
            "--cluster",
            "aks-qa",
            "--fields",
            "id",
        ]);
        assert_eq!(
            outcome.code, 0,
            "a kube context names its scope: {outcome:?}"
        );
        assert_eq!(outcome.json(), json!({"id": "qa/dev/redis-0"}));
        let outcome = k8s(&["k8s", "pod", "get", "qa/dev/redis-0", "--namespace", "qa"]);
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("qa/dev/redis-0 is in namespace dev, and --namespace says qa"),
            "{}",
            outcome.stderr
        );
        let listed = run(&["k8s", "pod", "list", "--fields", "id"]);
        assert_eq!(listed.json()[0]["id"], "qa/dev/orders-api-7d9f5b-abc12");
        let logs = k8s(&[
            "k8s",
            "pod",
            "logs",
            "qa/dev/redis-0",
            "--tail",
            "1",
            "--fields",
            "pod,lines",
        ]);
        assert_eq!(logs.json(), json!({"pod": "qa/dev/redis-0", "lines": 1}));
    }
}
