//! `k8s deployment`: workloads, and the changes made to them.

pub(crate) mod diff;
pub(crate) mod get;
pub(crate) mod list;
pub(crate) mod wait;

use agent_cli_core::{Ctx, Failure};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::kubectl::{At, Target, digest, items, non_empty, owned_by, owner_of};
use crate::pod::images;

#[derive(Debug, Serialize, JsonSchema)]
pub struct DeploymentRow {
    /// `cluster/namespace/name`: what `deployment get`, `diff` and `wait` take.
    id: String,
    name: String,
    /// Only when the listing spans namespaces.
    namespace: Option<String>,
    /// Pods ready of pods wanted: 2/3.
    ready: String,
    replicas: i64,
    images: Vec<Image>,
    /// When it last rolled out.
    updated: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Image {
    container: String,
    /// What the pod template asks for, tag included: what `acr manifest get`
    /// takes; the tag is the git tag that built it (`ado run list --branch`).
    image: String,
    /// The digest its pods run, when they report one.
    digest: Option<String>,
}

impl Image {
    /// Whether this is the image `wanted` names: a digest (alone or after
    /// `@`), the full reference, `repo:tag` without the registry, or a tag.
    fn runs(&self, wanted: &str) -> bool {
        let digest = wanted
            .rsplit_once('@')
            .map(|(_, digest)| digest)
            .or_else(|| wanted.starts_with("sha256:").then_some(wanted));
        if let Some(digest) = digest {
            return self.digest.as_deref() == Some(digest)
                || self.image.ends_with(&format!("@{digest}"));
        }
        let tag = self
            .image
            .rsplit_once(':')
            .map(|(_, tag)| tag)
            .filter(|tag| !tag.contains('/'));
        self.image == wanted || self.image.ends_with(&format!("/{wanted}")) || tag == Some(wanted)
    }
}

/// A deployment's row, with the digests its own pods (from the same read)
/// report.
fn row(target: &Target, item: &Value, pods: &[&Value]) -> Option<DeploymentRow> {
    let name = item["metadata"]["name"].as_str()?;
    let wanted = item["spec"]["replicas"].as_i64().unwrap_or(1);
    let own = own_pods(item, pods);
    let images = item["spec"]["template"]["spec"]["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|container| {
            let name = non_empty(&container["name"])?;
            let image = non_empty(&container["image"]).unwrap_or_default();
            let digest = own
                .iter()
                .flat_map(|pod| {
                    pod["status"]["containerStatuses"]
                        .as_array()
                        .into_iter()
                        .flatten()
                })
                .filter(|status| status["name"].as_str() == Some(name))
                .find_map(|status| digest(&status["imageID"]));
            Some(Image {
                container: name.to_owned(),
                image: image.to_owned(),
                digest,
            })
        })
        .collect();
    Some(DeploymentRow {
        id: target.id(item),
        name: name.to_owned(),
        namespace: target.row_namespace(item),
        ready: format!(
            "{}/{wanted}",
            item["status"]["readyReplicas"].as_i64().unwrap_or(0)
        ),
        replicas: wanted,
        images,
        updated: rolled_out(item).map(agent_cli_core::utc_time),
    })
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Revision {
    revision: i64,
    images: Vec<String>,
    /// The `kubernetes.io/change-cause` annotation, when the deploy set one.
    change_cause: Option<String>,
    /// When its ReplicaSet was made: when this revision rolled out.
    created: Option<String>,
    /// Pods it runs now; 0 for a revision rolled away from.
    replicas: i64,
}

/// A deployment's revisions, newest first, from its ReplicaSets in `listed`:
/// what `deployment get` shows and `kubectl rollout undo --to-revision` takes.
fn revisions(listed: &Value, name: &str) -> Vec<Revision> {
    let mut found: Vec<Revision> = items(listed)
        .filter(|held| held["kind"] == "ReplicaSet" && owned_by(held, "Deployment", name))
        .map(|set| {
            let annotations = &set["metadata"]["annotations"];
            Revision {
                revision: annotations["deployment.kubernetes.io/revision"]
                    .as_str()
                    .and_then(|held| held.parse().ok())
                    .unwrap_or_default(),
                images: images(&set["spec"]["template"]["spec"]),
                change_cause: non_empty(&annotations["kubernetes.io/change-cause"])
                    .map(str::to_owned),
                created: non_empty(&set["metadata"]["creationTimestamp"]).map(agent_cli_core::utc),
                replicas: set["status"]["replicas"].as_i64().unwrap_or_default(),
            }
        })
        .collect();
    found.sort_by_key(|held| std::cmp::Reverse(held.revision));
    found
}

/// The pods a deployment made: its ReplicaSets' pods in its namespace.
fn own_pods<'a>(item: &Value, pods: &[&'a Value]) -> Vec<&'a Value> {
    let namespace = &item["metadata"]["namespace"];
    let owner = format!(
        "Deployment/{}",
        item["metadata"]["name"].as_str().unwrap_or_default()
    );
    pods.iter()
        .copied()
        .filter(|pod| {
            &pod["metadata"]["namespace"] == namespace && owner_of(pod).as_ref() == Some(&owner)
        })
        .collect()
}

/// When a deployment last rolled out: its Progressing condition's last
/// update, which moves with each new ReplicaSet, else when it was made.
fn rolled_out(item: &Value) -> Option<OffsetDateTime> {
    let stamp = |value: &Value| OffsetDateTime::parse(value.as_str()?, &Rfc3339).ok();
    item["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|condition| condition["type"].as_str() == Some("Progressing"))
        .and_then(|condition| stamp(&condition["lastUpdateTime"]))
        .or_else(|| stamp(&item["metadata"]["creationTimestamp"]))
}

/// A deployment's id (`cluster/namespace/name`) picks the scope and
/// namespace; `KIND/NAME` or a bare name keeps the flags'.
/// An id as rows print it (`CLUSTER/NAMESPACE/NAME`, `NAMESPACE/NAME`), or
/// `KIND/NAME` for another workload when KIND is one (`statefulset/db`).
fn deployment_at(ctx: &Ctx, at: &At, raw: &str) -> Result<(Target, String)> {
    let kind = raw
        .split_once('/')
        .map(|(kind, _)| kind.to_ascii_lowercase());
    let workload = kind.as_deref().is_some_and(|kind| KINDS.contains(&kind));
    match raw.matches('/').count() {
        2 => at.named(ctx, raw),
        1 if !workload => at.named(ctx, raw),
        _ => Ok((at.one(ctx)?, raw.to_owned())),
    }
}

/// The kinds a `KIND/NAME` may name; `workload` refuses those a verb cannot act on.
const KINDS: &[&str] = &[
    "deployment",
    "statefulset",
    "daemonset",
    "replicaset",
    "job",
    "cronjob",
    "pod",
    "service",
];

/// A paused deployment's rollout does not move until someone resumes it:
/// waiting would only wait.
fn refuse_paused(ctx: &Ctx, target: &Target, object: &str) -> Result<()> {
    if !object.starts_with("deployment/") {
        return Ok(());
    }
    let current = target.json(ctx, &["get", object, "-o", "json"])?;
    if current["spec"]["paused"].as_bool() != Some(true) {
        return Ok(());
    }
    let namespace = current["metadata"]["namespace"]
        .as_str()
        .unwrap_or_default();
    Err(Failure::conflict(format!(
        "{} is paused: its rollout does not move until it is resumed",
        target.id(&current)
    ))
    .hint(format!(
        "agent-cli k8s kubectl run --cluster {} -- rollout resume {object} -n {namespace}, then run this again",
        target.scope
    ))
    .into())
}

/// `NAME` is a deployment; `KIND/NAME` names another workload, refused
/// unless `allowed` has it, as az-tui refused them.
fn workload(raw: &str, allowed: &[&str], done: &str) -> Result<String> {
    let (kind, name) = raw.split_once('/').unwrap_or(("deployment", raw));
    let kind = kind.to_ascii_lowercase();
    if name.is_empty() {
        return Err(Failure::usage(format!("{raw:?} names no workload")).into());
    }
    if !allowed.contains(&kind.as_str()) {
        return Err(Failure::usage(format!(
            "a {kind} cannot be {done}; only a {} can",
            allowed.join(", a ")
        ))
        .into());
    }
    Ok(format!("{kind}/{name}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::testing::run;

    #[test]
    fn a_namespace_and_name_id_works_where_a_name_and_flag_do() {
        let outcome = run(&[
            "k8s",
            "deployment",
            "get",
            "dev/orders-api",
            "--fields",
            "id",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json(), json!({"id": "qa/dev/orders-api"}));
    }
}
