//! `arm workspace list`: Log Analytics workspaces from Resource Graph, with
//! the workspace id the query API takes, so `arm log run` has a target.

use agent_cli_core::{Ctx, command};
use anyhow::Result;

use crate::arm::workspace::{Workspace, workspaces};
use crate::config::Azure;
use crate::net::Place;

#[derive(clap::Args)]
pub struct WorkspaceListArgs {
    #[command(flatten)]
    place: Place,
    /// Most rows to return
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

fn workspace_list(ctx: &Ctx, args: WorkspaceListArgs) -> Result<Vec<Workspace>> {
    let azure = Azure::load(ctx)?;
    workspaces(ctx, &azure, &args.place, args.limit)
}

command! {
    pub WORKSPACE_LIST = ["arm", "workspace", "list"], Read,
    "List Log Analytics workspaces, with the workspace id arm log run queries",
    keywords: ["log", "analytics", "loganalytics", "law", "insights", "container", "monitor", "retention", "oms"],
    example: "arm workspace list --fields id,name,workspace_id",
    run: workspace_list,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::testing::{azure, inventory};

    #[test]
    fn workspaces_come_from_one_resource_graph_query_with_their_workspace_id() {
        let (outcome, transport) = azure(
            &[crate::ARM],
            &["arm", "workspace", "list", "--group", "rg-contoso"],
            vec![inventory(vec![json!({
                "id": "/subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/rg-contoso/providers/Microsoft.OperationalInsights/workspaces/log-contoso",
                "name": "log-contoso", "resourceGroup": "rg-contoso",
                "subscriptionId": "00000000-0000-4000-8000-000000000001", "location": "westeurope",
                "customerId": "00000000-0000-4000-8000-00000000d001", "retentionInDays": 30,
                "sku": "PerGB2018"})])],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(
            outcome.json()[0]["workspace_id"],
            "00000000-0000-4000-8000-00000000d001"
        );
        assert_eq!(outcome.json()[0]["retention_days"], 30);
        let query = transport.sent()[0].body.clone().unwrap()["query"].clone();
        assert_eq!(
            query,
            "resources\n| where type =~ 'Microsoft.OperationalInsights/workspaces'\n| where resourceGroup =~ 'rg-contoso'\n| project id, name, resourceGroup, subscriptionId, location, customerId = tostring(properties.customerId), retentionInDays = toint(properties.retentionInDays), sku = tostring(properties.sku.name)\n| order by name asc, id asc"
        );
    }
}
