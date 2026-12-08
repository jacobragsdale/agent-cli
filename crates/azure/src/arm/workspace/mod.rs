//! Log Analytics workspaces from Resource Graph, and the one a
//! `--workspace` names: its name, ARM id, portal link or workspace id (the
//! GUID Log Analytics' query API takes, ARM's `customerId`).

pub(crate) mod list;

use agent_cli_core::{Ctx, Failure, pick};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;

use crate::arm::resource::portal;
use crate::client::{guid, text};
use crate::config::Azure;
use crate::net::Place;

pub(crate) const WORKSPACE: &str = "Microsoft.OperationalInsights/workspaces";
const PROJECT: &str = "id, name, resourceGroup, subscriptionId, location, \
                       customerId = tostring(properties.customerId), \
                       retentionInDays = toint(properties.retentionInDays), \
                       sku = tostring(properties.sku.name)";

/// One Log Analytics workspace.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Workspace {
    /// The ARM id, which `arm log run --workspace` and `arm resource get` take.
    pub id: String,
    pub name: String,
    pub group: Option<String>,
    pub subscription: Option<String>,
    pub location: Option<String>,
    /// The GUID Log Analytics' query API names it by; `--workspace` takes
    /// it too.
    pub workspace_id: Option<String>,
    pub retention_days: Option<i64>,
    /// PerGB2018, CapacityReservation …
    pub sku: Option<String>,
}

pub(crate) fn workspaces(
    ctx: &Ctx,
    azure: &Azure,
    place: &Place,
    limit: usize,
) -> Result<Vec<Workspace>> {
    Ok(place
        .list(ctx, azure, WORKSPACE, PROJECT, limit)?
        .iter()
        .map(|row| Workspace {
            id: text(&row["id"]).unwrap_or_default(),
            name: text(&row["name"]).unwrap_or_default(),
            group: text(&row["resourceGroup"]),
            subscription: text(&row["subscriptionId"]),
            location: text(&row["location"]),
            workspace_id: text(&row["customerId"]),
            retention_days: row["retentionInDays"].as_i64(),
            sku: text(&row["sku"]),
        })
        .collect())
}

/// The workspace id `raw` names, and what to call it in a note: a GUID as
/// it is, without a lookup; a name, ARM id or portal link found among the
/// workspaces in scope; nothing, the only one there is.
pub(crate) fn chosen(ctx: &Ctx, azure: &Azure, raw: Option<&str>) -> Result<(String, String)> {
    let raw = raw.map(str::trim);
    if let Some(raw) = raw.filter(|raw| guid(raw)) {
        return Ok((raw.to_owned(), raw.to_owned()));
    }
    let wanted = match raw {
        Some(raw) if raw.starts_with("https://portal.azure.") => portal(raw),
        Some(raw) => Some(
            raw.trim_start_matches("https://management.azure.com")
                .split('?')
                .next()
                .unwrap_or_default()
                .to_owned(),
        ),
        None => None,
    };
    let found = workspaces(ctx, azure, &Place::default(), usize::MAX)?;
    let one = match wanted {
        None => pick(
            "Log Analytics workspace",
            "--workspace",
            None,
            &found,
            |held| held.id.as_str(),
        )
        .map_err(|failure| {
            if found.is_empty() {
                Failure::not_found("no Log Analytics workspace in the subscriptions in scope")
                    .hint("agent-cli arm subscription list")
            } else {
                failure.hint("agent-cli arm workspace list --fields id,name,group")
            }
        })?,
        Some(wanted) => found
            .iter()
            .find(|held| {
                held.id.eq_ignore_ascii_case(&wanted) || held.name.eq_ignore_ascii_case(&wanted)
            })
            .ok_or_else(|| {
                Failure::not_found(format!(
                    "no Log Analytics workspace {wanted} in the subscriptions in scope"
                ))
                .hint("agent-cli arm workspace list --fields id,name,workspace_id")
            })?,
    };
    let Some(id) = one.workspace_id.clone() else {
        anyhow::bail!("Resource Graph gave {} no customerId", one.id);
    };
    Ok((id, one.name.clone()))
}
