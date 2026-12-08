//! `arm alert list`: Azure Monitor alerts (`GET /subscriptions/{sub}/
//! providers/Microsoft.AlertsManagement/alerts`), every subscription in
//! scope read in parallel, newest first, each with the resource it fired on.

use agent_cli_core::{Ctx, Failure, Request, When, command, percent_encode};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::arm::resource::any;
use crate::arm::{SUBSCRIPTIONS, Subscription, subscriptions};
use crate::client::{ARM, arm_only, bearer, limited, narrow, parallel, stamp, text};
use crate::config::Azure;
use crate::net::list;

// VERIFY(work): the newest version Microsoft's REST docs give Alerts - Get
// All; no stable one lists alerts.
const API: &str = "2019-05-05-preview";

#[derive(clap::Args)]
pub struct AlertListArgs {
    /// Only alerts on this resource: an ARM id, portal link or name
    #[arg(long)]
    resource: Option<String>,
    /// Only alerts on resources in this resource group
    #[arg(long)]
    group: Option<String>,
    /// Only alerts of this severity: sev0 (critical) to sev4
    #[arg(long)]
    severity: Option<String>,
    /// Only alerts whose condition is fired (still alerting) or resolved
    #[arg(long)]
    state: Option<String>,
    /// From when (default 1d before --until; Azure keeps alerts 30 days)
    #[arg(long)]
    since: Option<When>,
    /// Until when (default now)
    #[arg(long)]
    until: Option<When>,
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

/// `raw` as the API spells one of `values` (any case, `0` for `Sev0`), or
/// exit 2 naming them. Plain text, not a clap enum: `--severity` and
/// `--state` take free text in other domains, and a flag keeps one kind.
fn one_of(flag: &str, raw: &str, values: &[&str]) -> Result<String> {
    let raw = raw.trim();
    values
        .iter()
        .find(|value| {
            value.eq_ignore_ascii_case(raw) || value.to_ascii_lowercase() == format!("sev{raw}")
        })
        .map(|value| (*value).to_owned())
        .ok_or_else(|| {
            Failure::usage(format!(
                "{flag} takes one of {}, not {raw:?}",
                values.join(", ")
            ))
            .into()
        })
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AlertRow {
    /// The alert's ARM id.
    id: String,
    /// The alert rule's name.
    name: Option<String>,
    /// Sev0 (critical) to Sev4.
    severity: Option<String>,
    /// Fired or Resolved: whether the condition still holds.
    state: Option<String>,
    /// New, Acknowledged or Closed: what people did about it.
    user_state: Option<String>,
    /// Platform, Log Analytics, Application Insights, Prometheus …
    service: Option<String>,
    /// Metric, Log or ActivityLog.
    signal: Option<String>,
    /// The ARM id it fired on, which `arm resource get` and `arm metric
    /// list` take.
    target: Option<String>,
    /// The alert rule's ARM id.
    rule: Option<String>,
    started: Option<String>,
    modified: Option<String>,
    resolved: Option<String>,
    description: Option<String>,
}

fn encoded(raw: &str) -> String {
    let mut out = String::new();
    percent_encode(raw, &mut out);
    out.replace('+', "%20")
}

fn alert_list(ctx: &Ctx, args: AlertListArgs) -> Result<Vec<AlertRow>> {
    let azure = Azure::load(ctx)?;
    let target = match &args.resource {
        Some(raw) => Some(any(ctx, &azure, raw, args.group.as_deref())?),
        None => None,
    };
    let until = args.until.unwrap_or_else(When::now);
    let since = args
        .since
        .unwrap_or(When(until.0 - time::Duration::days(1)));
    // VERIFY(work): that customTimeRange takes `start/end` in RFC 3339, as
    // the REST reference's ISO 8601 interval says.
    let mut query = format!(
        "api-version={API}&customTimeRange={}&sortBy=startDateTime&sortOrder=desc",
        encoded(&format!("{}/{}", since.utc(), until.utc()))
    );
    if let Some(target) = &target {
        query.push_str(&format!("&targetResource={}", encoded(&target.id)));
    } else if let Some(group) = &args.group {
        query.push_str(&format!("&targetResourceGroup={}", encoded(group.trim())));
    }
    if let Some(severity) = &args.severity {
        let severity = one_of(
            "--severity",
            severity,
            &["Sev0", "Sev1", "Sev2", "Sev3", "Sev4"],
        )?;
        query.push_str(&format!("&severity={severity}"));
    }
    if let Some(state) = &args.state {
        let state = one_of("--state", state, &["Fired", "Resolved"])?;
        query.push_str(&format!("&monitorCondition={state}"));
    }
    let guids: Vec<String> = match target.as_ref().and_then(|t| t.subscription.clone()) {
        Some(guid) => vec![guid],
        None => narrow(
            &subscriptions(ctx, &azure)?,
            &azure.subscriptions,
            &[],
            SUBSCRIPTIONS,
            Subscription::guid,
        )?
        .iter()
        .map(|held| held.guid().to_owned())
        .collect(),
    };
    let read = |guid: &String| -> Result<Vec<Value>> {
        let mint = bearer(ctx, ARM);
        let mut url = format!(
            "https://management.azure.com/subscriptions/{guid}/providers/Microsoft.AlertsManagement/alerts?{query}"
        );
        let mut alerts = Vec::new();
        loop {
            let answer = ctx
                .read(Request::get(arm_only(&url)?).auth(&mint))?
                .json()?;
            alerts.extend(list(&answer["value"]).iter().cloned());
            match text(&answer["nextLink"]) {
                Some(next) if alerts.len() <= args.limit && next != url => url = next,
                _ => return Ok(alerts),
            }
        }
    };
    let mut alerts = Vec::new();
    for found in parallel(&guids, azure.parallel(), read) {
        alerts.extend(found?);
    }
    let mut rows: Vec<AlertRow> = alerts
        .iter()
        .map(|alert| {
            let essentials = &alert["properties"]["essentials"];
            let field = |key: &str| text(&essentials[key]);
            AlertRow {
                id: text(&alert["id"]).unwrap_or_default(),
                name: text(&alert["name"]),
                severity: field("severity"),
                state: field("monitorCondition"),
                user_state: field("alertState"),
                service: field("monitorService"),
                signal: field("signalType"),
                target: field("targetResource"),
                rule: field("alertRule"),
                started: stamp(&essentials["startDateTime"]),
                modified: stamp(&essentials["lastModifiedDateTime"]),
                resolved: stamp(&essentials["monitorConditionResolvedDateTime"]),
                description: field("description"),
            }
        })
        .collect();
    // RFC 3339 in UTC whole seconds sorts as text.
    rows.sort_by(|a, b| b.started.cmp(&a.started));
    Ok(limited(ctx, rows, args.limit))
}

command! {
    pub ALERT_LIST = ["arm", "alert", "list"], Read,
    "List what Azure Monitor fired: the rule, severity, target resource and when",
    keywords: ["fired", "firing", "sev0", "sev1", "severity", "resolved", "rule", "azure"],
    example: "arm alert list --state fired --since 1d --fields name,severity,target,started",
    run: alert_list,
}

#[cfg(test)]
mod tests {
    use agent_cli_core::testing::Answer;
    use serde_json::json;

    use crate::testing::azure;

    const SUB: &str = "00000000-0000-4000-8000-000000000001";

    fn alert(name: &str, started: &str, condition: &str) -> serde_json::Value {
        json!({"id": format!("/subscriptions/{SUB}/providers/Microsoft.AlertsManagement/alerts/{name}-id"),
            "name": name, "properties": {"essentials": {
                "severity": "Sev1", "signalType": "Log", "alertState": "New",
                "monitorCondition": condition, "monitorService": "Log Analytics",
                "targetResource": format!("/subscriptions/{SUB}/resourceGroups/rg-contoso/providers/Microsoft.ContainerService/managedClusters/aks-contoso"),
                "startDateTime": started, "lastModifiedDateTime": started,
                "alertRule": format!("/subscriptions/{SUB}/resourceGroups/rg-contoso/providers/Microsoft.Insights/scheduledQueryRules/{name}")}}})
    }

    #[test]
    fn alerts_from_every_page_come_newest_first_with_what_they_fired_on() {
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "alert",
                "list",
                "--state",
                "fired",
                "--severity",
                "sev1",
                "--since",
                "2026-09-28T00:00:00Z",
                "--until",
                "2026-09-29T00:00:00Z",
            ],
            vec![
                Answer::json(
                    &json!({"value": [{"subscriptionId": SUB, "displayName": "contoso", "state": "Enabled", "tenantId": "t"}]}),
                ),
                Answer::json(
                    &json!({"value": [alert("pods-restarting", "2026-09-28T02:15:00.12Z", "Fired")],
                    "nextLink": format!("https://management.azure.com/subscriptions/{SUB}/providers/Microsoft.AlertsManagement/alerts?api-version=2019-05-05-preview&ctoken=2")}),
                ),
                Answer::json(
                    &json!({"value": [alert("node-cpu", "2026-09-28T09:00:00Z", "Fired")]}),
                ),
            ],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let rows = outcome.json();
        assert_eq!(rows[0]["name"], "node-cpu");
        assert_eq!(rows[1]["started"], "2026-09-28T02:15:00Z");
        assert_eq!(rows[1]["service"], "Log Analytics");
        assert!(
            rows[1]["target"]
                .as_str()
                .unwrap()
                .ends_with("/aks-contoso")
        );
        assert_eq!(
            transport.sent()[1].url,
            format!(
                "https://management.azure.com/subscriptions/{SUB}/providers/Microsoft.AlertsManagement/alerts?api-version=2019-05-05-preview&customTimeRange=2026-09-28T00%3A00%3A00Z%2F2026-09-29T00%3A00%3A00Z&sortBy=startDateTime&sortOrder=desc&severity=Sev1&monitorCondition=Fired"
            )
        );
    }

    #[test]
    fn a_state_or_severity_azure_does_not_have_is_a_usage_error_before_any_call() {
        for argv in [
            ["arm", "alert", "list", "--state", "acknowledged"],
            ["arm", "alert", "list", "--severity", "high"],
        ] {
            let (outcome, transport) = azure(&[crate::ARM], &argv, vec![]);
            assert_eq!(outcome.code, 2, "{argv:?}: {outcome:?}");
            assert!(transport.sent().is_empty());
        }
    }
}
