//! `arm log run`: a KQL query against a Log Analytics workspace
//! (`POST api.loganalytics.io/v1/workspaces/{id}/query`, a read), over the
//! `--since`/`--until` window sent as its `timespan`: Container Insights'
//! `ContainerLogV2` and `KubeEvents`, `AzureDiagnostics`, App Insights'
//! tables. Rows come back as objects, secret-shaped text masked.

use std::path::PathBuf;

use agent_cli_core::{Ctx, Exit, Failure, Request, When, command};
use anyhow::Result;
use serde_json::{Value, json};

use crate::arm::log::{objects, said};
use crate::arm::scrub;
use crate::arm::workspace::chosen;
use crate::client::{LOG_ANALYTICS, bearer, limited, text};
use crate::config::Azure;

#[derive(clap::Args)]
pub struct LogRunArgs {
    /// The KQL, or - to read it from stdin: "ContainerLogV2 | where PodName startswith 'worker'"
    #[arg(allow_hyphen_values = true, required_unless_present = "kql_file")]
    kql: Option<String>,
    /// The KQL from a file
    #[arg(long)]
    kql_file: Option<PathBuf>,
    /// The workspace: its ARM id (arm workspace list, aks cluster get), name or workspace id (default the only one)
    #[arg(long)]
    workspace: Option<String>,
    /// From when (default 1d before --until)
    #[arg(long)]
    since: Option<When>,
    /// Until when (default now)
    #[arg(long)]
    until: Option<When>,
    /// Most rows to return
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

fn log_run(ctx: &Ctx, args: LogRunArgs) -> Result<Vec<Value>> {
    let azure = Azure::load(ctx)?;
    let kql = ctx
        .long_text("kql", args.kql.as_deref(), args.kql_file.as_deref(), None)?
        .map(|kql| kql.text)
        .unwrap_or_default();
    let (workspace, name) = chosen(ctx, &azure, args.workspace.as_deref())?;
    let until = args.until.unwrap_or_else(When::now);
    let since = args
        .since
        .unwrap_or(When(until.0 - time::Duration::days(1)));
    let url = format!("{LOG_ANALYTICS}/v1/workspaces/{workspace}/query");
    let mint = bearer(ctx, LOG_ANALYTICS);
    let body = json!({"query": kql, "timespan": format!("{}/{}", since.utc(), until.utc())});
    // Its refusals are read here: the words that matter are nested.
    let request = Request::query(crate::arm::rest::Plane::Loganalytics.pinned(&url)?, body)
        .auth(&mint)
        .any_status();
    let answer = ctx.read(request)?;
    if !(200..300).contains(&answer.status) {
        let words = said(&answer.body);
        let failure = match answer.status {
            400 => Failure::usage(format!("{name} refused the query: {words}")).hint(format!(
                "its tables: agent-cli arm log run 'search * | distinct $table' --workspace {workspace}"
            )),
            401 | 407 => Failure::setup(format!("{name} refused sign-in ({}): {words}", answer.status))
                .hint("agent-cli doctor arm"),
            404 => Failure::not_found(format!("no workspace {workspace}: {words}"))
                .hint("agent-cli arm workspace list --fields id,name,workspace_id"),
            status => Failure::new(Exit::Failed, format!("{name} answered {status}: {words}"))
                .hint("agent-cli doctor arm"),
        };
        return Err(failure.into());
    }
    let answer = answer.json()?;
    // A partial answer: rows came, and the service says what it left out.
    if let Some(message) = text(&answer["error"]["message"]) {
        ctx.note(format!("[partial result: {message}]"));
    }
    let rows = objects(&answer).into_iter().map(scrub).collect();
    Ok(limited(ctx, rows, args.limit))
}

command! {
    pub LOG_RUN = ["arm", "log", "run"], Read,
    "Run a KQL query on a Log Analytics workspace: container logs, events",
    keywords: ["kql", "loganalytics", "analytics", "containerlogv2", "kubeevents", "insights", "azurediagnostics", "monitor", "logs", "workspace", "appinsights", "exceptions"],
    example: "arm log run \"KubeEvents | where Reason == 'BackOff'\" --since 6h --fields Name,Message",
    run: log_run,
}

#[cfg(test)]
mod tests {
    use agent_cli_core::testing::Answer;
    use serde_json::json;

    use crate::testing::{azure, inventory};

    const WS: &str = "00000000-0000-4000-8000-00000000d001";

    fn workspace() -> Answer {
        inventory(vec![json!({
            "id": "/subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/rg-contoso/providers/Microsoft.OperationalInsights/workspaces/log-contoso",
            "name": "log-contoso", "resourceGroup": "rg-contoso", "customerId": WS})])
    }

    #[test]
    fn a_query_goes_to_the_only_workspace_over_the_window_and_rows_become_objects() {
        let rows: Vec<_> = (0..3)
            .map(|n| {
                json!([
                    format!("2026-09-29T02:1{n}:00Z"),
                    "worker-0",
                    "password=hunter2-fixture failed"
                ])
            })
            .collect();
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "log",
                "run",
                "ContainerLogV2 | where PodName == 'worker-0'",
                "--since",
                "2026-09-29T00:00:00Z",
                "--until",
                "2026-09-29T06:00:00Z",
                "--limit",
                "2",
            ],
            vec![
                workspace(),
                Answer::json(&json!({"tables": [{"name": "PrimaryResult", "columns": [
                    {"name": "TimeGenerated", "type": "datetime"}, {"name": "PodName", "type": "string"},
                    {"name": "LogMessage", "type": "string"}], "rows": rows}]})),
            ],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json()[1]["TimeGenerated"], "2026-09-29T02:11:00Z");
        assert!(
            !outcome.stdout.contains("hunter2-fixture"),
            "{}",
            outcome.stdout
        );
        assert!(
            outcome.stderr.contains("[2 of 3; --limit N]"),
            "{}",
            outcome.stderr
        );
        let sent = &transport.sent()[1];
        assert_eq!(
            sent.url,
            format!("https://api.loganalytics.io/v1/workspaces/{WS}/query")
        );
        assert!(sent.method.is_read());
        assert_eq!(
            sent.body,
            Some(
                json!({"query": "ContainerLogV2 | where PodName == 'worker-0'",
                "timespan": "2026-09-29T00:00:00Z/2026-09-29T06:00:00Z"})
            )
        );
        assert_eq!(
            sent.authorization.as_deref(),
            Some("Bearer token@https://api.loganalytics.io")
        );
    }

    #[test]
    fn a_workspace_id_skips_the_lookup_and_a_bad_query_says_where_it_broke() {
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "log",
                "run",
                "KubeEvents | whre x",
                "--workspace",
                WS,
            ],
            vec![Answer::status(
                400,
                r#"{"error":{"message":"The request had some invalid properties","code":"BadArgumentError","innererror":{"code":"SyntaxError","message":"A recognition error occurred in the query.","innererror":{"code":"SYN0002","message":"Query could not be parsed at 'whre' on line [1,14]"}}}}"#,
            )],
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("Query could not be parsed at 'whre'"),
            "{}",
            outcome.stderr
        );
        assert_eq!(transport.sent().len(), 1);
    }

    #[test]
    fn two_workspaces_and_none_named_is_a_usage_error_naming_them() {
        let two = inventory(vec![
            json!({"id": "/subscriptions/s/resourceGroups/g/providers/Microsoft.OperationalInsights/workspaces/log-a", "name": "log-a", "customerId": WS}),
            json!({"id": "/subscriptions/s/resourceGroups/g/providers/Microsoft.OperationalInsights/workspaces/log-b", "name": "log-b", "customerId": WS}),
        ]);
        let (outcome, _) = azure(
            &[crate::ARM],
            &["arm", "log", "run", "Heartbeat"],
            vec![two],
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("log-b"), "{}", outcome.stderr);
    }
}
