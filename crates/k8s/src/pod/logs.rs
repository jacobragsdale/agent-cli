use agent_cli_core::{Ctx, Failure, When, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;

use crate::kubectl::At;

#[derive(clap::Args)]
pub struct PodLogsArgs {
    /// The pod: its id (cluster/namespace/name), namespace/name, or name; or --selector
    #[arg(required_unless_present = "selector")]
    pod: Option<String>,
    #[command(flatten)]
    at: At,
    /// Every pod with these labels instead of one (app=api,tier=web); lines prefixed [pod/NAME/CONTAINER]
    #[arg(long, conflicts_with = "pod")]
    selector: Option<String>,
    /// Which container; kubectl picks the default one when left out
    #[arg(long, conflicts_with = "all_containers")]
    container: Option<String>,
    /// Every container's log, init containers too, each line prefixed
    #[arg(long)]
    all_containers: bool,
    /// Each line with the time the kubelet received it
    #[arg(long)]
    timestamps: bool,
    /// Only the lines holding this text, any case (not a regex), among the --tail lines read
    #[arg(long)]
    grep: Option<String>,
    /// How many of the last lines
    #[arg(long, default_value_t = 200)]
    tail: usize,
    /// The run before the last restart: where a crash loop says why
    #[arg(long)]
    previous: bool,
    /// Only lines logged after this
    #[arg(long)]
    since: Option<When>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Logs {
    /// The pod's id; none for a --selector read.
    pod: Option<String>,
    namespace: String,
    /// The labels read, for a --selector read.
    selector: Option<String>,
    container: Option<String>,
    lines: usize,
    /// The log itself; cut from the front when it is long.
    text: String,
}

fn pod_logs(ctx: &Ctx, args: PodLogsArgs) -> Result<Logs> {
    let (target, pod) = match (&args.pod, &args.selector) {
        (Some(raw), _) => {
            let (target, pod) = args.at.named(ctx, raw)?;
            (target, Some(pod))
        }
        (None, _) => (args.at.one(ctx)?, None),
    };
    let tail = format!("--tail={}", args.tail);
    let mut argv: Vec<&str> = match (&pod, &args.selector) {
        (Some(pod), _) => vec!["logs", pod.as_str(), tail.as_str()],
        // kubectl reads at most five pods' logs at once unless told more.
        (None, Some(selector)) => vec![
            "logs",
            "-l",
            selector.as_str(),
            tail.as_str(),
            "--prefix",
            "--max-log-requests=20",
        ],
        (None, None) => return Err(Failure::usage("name a pod, or --selector LABELS").into()),
    };
    if let Some(container) = &args.container {
        argv.extend(["-c", container]);
    }
    if args.all_containers {
        argv.push("--all-containers");
        if pod.is_some() {
            argv.push("--prefix");
        }
    }
    if args.timestamps {
        argv.push("--timestamps");
    }
    if args.previous {
        argv.push("-p");
    }
    let since = args
        .since
        .map(|since| format!("--since-time={}", since.utc()));
    if let Some(since) = &since {
        argv.push(since);
    }
    let namespace = target.namespace.clone().unwrap_or_default();
    let id = pod
        .as_ref()
        .map(|pod| format!("{}/{namespace}/{pod}", target.scope));
    // Two ways a container has no log yet, each with its own next step.
    let mut text = target.read(ctx, &argv).map_err(|error| {
        let Some(id) = &id else {
            return error;
        };
        let said = format!("{error:#}");
        let hint = if said.contains("previous terminated container") {
            format!(
                "it has not restarted, so there is no previous run: agent-cli k8s pod logs {id}"
            )
        } else if said.contains("is waiting to start") {
            format!("agent-cli k8s pod get {id}  (what it waits on)")
        } else {
            return error;
        };
        match error.downcast::<Failure>() {
            Ok(failure) => failure.hint(hint).into(),
            Err(error) => error,
        }
    })?;
    if let Some(wanted) = &args.grep {
        let wanted = wanted.to_lowercase();
        let read = text.lines().count();
        text = text
            .lines()
            .filter(|line| line.to_lowercase().contains(&wanted))
            .map(|line| format!("{line}\n"))
            .collect();
        ctx.note(format!(
            "[{} of the last {read} lines hold {:?}; a larger --tail reads further back]",
            text.lines().count(),
            args.grep.as_deref().unwrap_or_default()
        ));
    }
    Ok(Logs {
        pod: id,
        namespace,
        selector: args.selector,
        container: args.container,
        lines: text.lines().count(),
        text,
    })
}

command! {
    pub POD_LOGS = ["k8s", "pod", "logs"], Read,
    "Read the tail of a pod's log, its previous run, or every pod a selector picks",
    keywords: ["log", "output", "stdout", "stderr", "tail", "crash", "error", "previous", "container", "grep", "selector", "label", "timestamps", "all-containers"],
    example: "k8s pod logs qa/dev/orders-worker-5c4d3e-q8zt --previous --tail 50",
    run: pod_logs,
}

#[cfg(test)]
mod tests {

    use crate::testing::run;

    #[test]
    fn logs_are_bounded_by_tail_and_can_read_the_previous_run() {
        let outcome = run(&[
            "k8s",
            "pod",
            "logs",
            "orders-worker-5c4d3e-q8zt",
            "--tail",
            "3",
            "--previous",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let logs = outcome.json();
        assert_eq!(logs["lines"], 3);
        let text = logs["text"].as_str().unwrap();
        assert!(text.ends_with("api previous line 30\n"), "{text}");
        assert!(text.starts_with("2026-09-12T12:00:28Z ERROR"), "{text}");

        let outcome = run(&[
            "k8s",
            "pod",
            "logs",
            "billing-api-1a2b3c-qq111",
            "--container",
            "proxy",
            "--tail",
            "1",
        ]);
        assert!(
            outcome.json()["text"]
                .as_str()
                .unwrap()
                .contains(" proxy line 30"),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_selector_reads_every_matching_pod_and_grep_keeps_the_lines_that_matter() {
        let outcome = run(&[
            "k8s",
            "pod",
            "logs",
            "--selector",
            "app=orders-worker",
            "--tail",
            "14",
            "--grep",
            "error",
        ]);
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let logs = outcome.json();
        let text = logs["text"].as_str().unwrap();
        assert_eq!(logs["selector"], "app=orders-worker");
        assert_eq!(logs["lines"], 2, "{text}");
        assert!(
            text.lines()
                .all(|line| line.starts_with("[pod/orders-worker-") && line.contains("ERROR")),
            "{text}"
        );
        assert!(
            outcome.stderr.contains("[2 of the last 14 lines"),
            "{}",
            outcome.stderr
        );
    }
}
