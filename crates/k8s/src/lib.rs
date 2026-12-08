//! The k8s domain: a thin, bounded, JSON-emitting `kubectl` wrapper, not a
//! kubectl replacement. Ported from az-tui's `kube.rs` (the types, the
//! `Kubectl` source, owner resolution and `kubectl_error`; not the watcher).
//!
//! Every call is `kubectl --context C --request-timeout=Ns …`, run through
//! `ctx.read` or `ctx.write` and so bounded by the command's deadline, with
//! the whole process group killed at it: a kubelogin waiting on a device-code
//! prompt cannot hang the command. Where a call goes comes from
//! `[[k8s.scope]]`: `--cluster` picks a scope and `--namespace` one of its
//! namespaces, and each defaults only when there is exactly one to pick.

mod access;
mod configmap;
mod context;
mod cronjob;
mod daemonset;
mod deployment;
mod diff;
mod doctor;
mod event;
mod ingress;
mod job;
mod kind;
mod kubectl;
mod networkpolicy;
mod node;
mod object;
mod pod;
mod pv;
mod pvc;
mod scope;
mod secret;
mod service;
mod serviceaccount;
mod shape;
mod statefulset;
mod storageclass;
#[cfg(test)]
mod testing;

use agent_cli_core::Domain;

pub const K8S: Domain = Domain {
    name: "k8s",
    summary: "Kubernetes",
    commands: &[
        pod::list::POD_LIST,
        pod::get::POD_GET,
        pod::logs::POD_LOGS,
        event::list::EVENT_LIST,
        service::list::SERVICE_LIST,
        service::get::SERVICE_GET,
        service::diff::SERVICE_DIFF,
        ingress::list::INGRESS_LIST,
        ingress::get::INGRESS_GET,
        ingress::diff::INGRESS_DIFF,
        networkpolicy::list::NETWORKPOLICY_LIST,
        networkpolicy::get::NETWORKPOLICY_GET,
        networkpolicy::diff::NETWORKPOLICY_DIFF,
        pvc::list::PVC_LIST,
        pvc::get::PVC_GET,
        pv::get::PV_GET,
        deployment::list::DEPLOYMENT_LIST,
        deployment::get::DEPLOYMENT_GET,
        deployment::diff::DEPLOYMENT_DIFF,
        deployment::wait::DEPLOYMENT_WAIT,
        statefulset::list::STATEFULSET_LIST,
        statefulset::get::STATEFULSET_GET,
        statefulset::diff::STATEFULSET_DIFF,
        daemonset::list::DAEMONSET_LIST,
        daemonset::get::DAEMONSET_GET,
        daemonset::diff::DAEMONSET_DIFF,
        job::list::JOB_LIST,
        job::get::JOB_GET,
        job::diff::JOB_DIFF,
        cronjob::list::CRONJOB_LIST,
        cronjob::get::CRONJOB_GET,
        cronjob::diff::CRONJOB_DIFF,
        node::list::NODE_LIST,
        node::get::NODE_GET,
        serviceaccount::list::SERVICEACCOUNT_LIST,
        serviceaccount::get::SERVICEACCOUNT_GET,
        configmap::list::CONFIGMAP_LIST,
        configmap::get::CONFIGMAP_GET,
        configmap::diff::CONFIGMAP_DIFF,
        secret::list::SECRET_LIST,
        secret::get::SECRET_GET,
        secret::diff::SECRET_DIFF,
        context::list::CONTEXT_LIST,
        context::get::CONTEXT_GET,
        object::diff::OBJECT_DIFF,
        kubectl::run::KUBECTL_RUN,
    ],
    synonyms: &[
        ("container", &["pod"]),
        ("containers", &["pod"]),
        ("kubernetes", &["k8s"]),
        ("kubectl", &["k8s"]),
        // Not "restarts": its stem is the restart verb, and a crash loop is
        // a question for pod list, not a reason to restart anything.
        ("crashloop", &["pod", "status", "ready"]),
        ("crashlooping", &["pod", "status", "ready"]),
        ("crash loop", &["pod", "status", "ready"]),
        ("crash looping", &["pod", "status", "ready"]),
        ("crashing", &["pod", "status", "ready"]),
        ("crash", &["pod", "previous"]),
        ("oomkilled", &["pod", "status"]),
        ("rollout", &["deployment"]),
        ("deployed", &["deployment", "images"]),
        // What only kubectl does: the curated commands read and join, and
        // every change and every other kind goes through `kubectl run`.
        ("redeploy", &["kubectl", "restart"]),
        ("bounce", &["kubectl", "restart"]),
        ("restart", &["kubectl"]),
        ("scale", &["kubectl"]),
        ("replicas", &["kubectl", "scale"]),
        ("roll back", &["kubectl", "rollout"]),
        ("rollback", &["kubectl"]),
        ("undo", &["kubectl"]),
        ("revert", &["kubectl"]),
        ("cordon", &["kubectl"]),
        ("uncordon", &["kubectl"]),
        ("drain", &["kubectl"]),
        ("unschedulable", &["kubectl"]),
        ("delete", &["kubectl"]),
        ("kill", &["kubectl"]),
        ("recreated", &["kubectl", "delete"]),
        ("remove", &["kubectl"]),
        ("trigger", &["kubectl"]),
        ("kick off", &["kubectl"]),
        ("manually", &["kubectl"]),
        ("exec", &["kubectl"]),
        ("inside", &["kubectl", "exec"]),
        ("nslookup", &["kubectl"]),
        ("hpa", &["kubectl"]),
        ("autoscaler", &["kubectl"]),
        ("pdb", &["kubectl"]),
        ("disruption", &["kubectl"]),
        ("quota", &["kubectl"]),
        ("limit range", &["kubectl"]),
        ("namespaces", &["kubectl"]),
        ("storage class", &["kubectl"]),
        ("persistent volumes", &["kubectl"]),
        ("crd", &["kubectl"]),
        ("crds", &["kubectl"]),
        ("custom resource", &["kubectl"]),
        ("custom resources", &["kubectl"]),
        ("api-resources", &["kubectl"]),
        ("cert-manager", &["kubectl"]),
        ("gateway", &["kubectl"]),
        ("apply", &["kubectl"]),
        ("pv", &["kubectl"]),
        ("reclaim", &["kubectl"]),
        ("horizontal", &["kubectl"]),
        ("auth", &["kubectl"]),
        ("istio", &["kubectl"]),
        ("virtualservice", &["kubectl"]),
        ("resolv.conf", &["kubectl", "exec"]),
        ("config map", &["configmap"]),
        ("env vars", &["configmap"]),
        ("k8s secret", &["k8s", "secret"]),
        ("kubernetes secret", &["k8s", "secret"]),
        ("log", &["logs"]),
        ("output", &["logs"]),
        ("warnings", &["event"]),
        ("cluster ip", &["clusterip"]),
    ],
    status: doctor::status,
    doctor: doctor::doctor,
};

#[cfg(test)]
mod tests {
    use agent_cli_core::{check_layout, check_registry};

    use super::*;

    #[test]
    fn the_registry_keeps_every_rule() {
        assert_eq!(check_registry(&[K8S]), Vec::<String>::new());
        assert_eq!(check_layout(&[K8S]), Vec::<String>::new());
    }
}
