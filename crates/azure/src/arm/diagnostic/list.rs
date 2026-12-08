//! `arm diagnostic list`: a resource's diagnostic settings (`GET
//! {id}/providers/Microsoft.Insights/diagnosticSettings`), each with the
//! workspace it sends to and the log categories it turns on.

use agent_cli_core::{Ctx, Request, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::arm::resource::any;
use crate::client::{ARM, arm_only, bearer, limited, text};
use crate::config::Azure;
use crate::net::list;

const API: &str = "2021-05-01-preview";

#[derive(clap::Args)]
pub struct DiagnosticListArgs {
    /// The resource: its ARM id (aks cluster get's resource, a vault, a gateway), portal link or name
    resource: String,
    /// Its resource group, for a name two groups hold
    #[arg(long)]
    group: Option<String>,
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DiagnosticRow {
    /// The setting's ARM id, which `arm resource get` takes.
    id: String,
    name: String,
    /// The Log Analytics workspace (ARM id) it sends to, which `arm log run
    /// --workspace` takes.
    workspace: Option<String>,
    /// Dedicated: one table per category (AKSControlPlane …); otherwise
    /// everything lands in AzureDiagnostics.
    destination_type: Option<String>,
    storage_account: Option<String>,
    /// The Event Hubs authorization rule (ARM id) and hub it streams to.
    event_hub: Option<String>,
    event_hub_name: Option<String>,
    /// The log categories (or category groups) it sends.
    logs: Vec<String>,
    /// The metric categories it sends.
    metrics: Vec<String>,
}

/// The enabled entries' category, else category group (`allLogs`).
fn enabled(entries: &Value) -> Vec<String> {
    list(entries)
        .iter()
        .filter(|entry| entry["enabled"] == true)
        .filter_map(|entry| text(&entry["category"]).or_else(|| text(&entry["categoryGroup"])))
        .collect()
}

fn diagnostic_list(ctx: &Ctx, args: DiagnosticListArgs) -> Result<Vec<DiagnosticRow>> {
    let azure = Azure::load(ctx)?;
    let target = any(ctx, &azure, &args.resource, args.group.as_deref())?;
    let url = format!(
        "https://management.azure.com{}/providers/Microsoft.Insights/diagnosticSettings?api-version={API}",
        target.id
    );
    let answer = ctx
        .read(Request::get(arm_only(&url)?).auth(&bearer(ctx, ARM)))?
        .json()?;
    let rows = list(&answer["value"])
        .iter()
        .map(|setting| {
            let props = &setting["properties"];
            DiagnosticRow {
                id: text(&setting["id"]).unwrap_or_default(),
                name: text(&setting["name"]).unwrap_or_default(),
                workspace: text(&props["workspaceId"]),
                destination_type: text(&props["logAnalyticsDestinationType"]),
                storage_account: text(&props["storageAccountId"]),
                event_hub: text(&props["eventHubAuthorizationRuleId"]),
                event_hub_name: text(&props["eventHubName"]),
                logs: enabled(&props["logs"]),
                metrics: enabled(&props["metrics"]),
            }
        })
        .collect();
    Ok(limited(ctx, rows, args.limit))
}

command! {
    pub DIAGNOSTIC_LIST = ["arm", "diagnostic", "list"], Read,
    "List a resource's diagnostic settings: which workspace its logs go to",
    keywords: ["diagnostics", "settings", "logs", "workspace", "categories", "sent", "send", "export", "analytics", "audit", "kube-audit", "insights"],
    example: "arm diagnostic list aks-contoso-prod --fields name,workspace,logs",
    run: diagnostic_list,
}

#[cfg(test)]
mod tests {
    use agent_cli_core::testing::Answer;
    use serde_json::json;

    use crate::testing::{AKS_ID, azure};

    #[test]
    fn settings_name_their_workspace_and_only_the_categories_turned_on() {
        let workspace = "/subscriptions/00000000-0000-0000-0000-000000000001/resourceGroups/rg-contoso/providers/Microsoft.OperationalInsights/workspaces/log-contoso";
        let (outcome, transport) = azure(
            &[crate::ARM],
            &["arm", "diagnostic", "list", AKS_ID],
            vec![Answer::json(&json!({"value": [{
                "id": format!("{AKS_ID}/providers/microsoft.insights/diagnosticSettings/to-law"),
                "name": "to-law",
                "properties": {"workspaceId": workspace, "logAnalyticsDestinationType": "Dedicated",
                    "logs": [{"category": "kube-audit-admin", "enabled": true},
                        {"category": "kube-apiserver", "enabled": false},
                        {"categoryGroup": "audit", "enabled": true}],
                    "metrics": [{"category": "AllMetrics", "enabled": true}]}}]}))],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let row = &outcome.json()[0];
        assert_eq!(row["workspace"], workspace);
        assert_eq!(row["logs"], json!(["kube-audit-admin", "audit"]));
        assert_eq!(row["metrics"], json!(["AllMetrics"]));
        assert_eq!(
            transport.sent()[0].url,
            format!(
                "https://management.azure.com{AKS_ID}/providers/Microsoft.Insights/diagnosticSettings?api-version=2021-05-01-preview"
            )
        );
    }
}
