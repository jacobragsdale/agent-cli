//! A resource's diagnostic settings (`Microsoft.Insights/diagnosticSettings`,
//! an extension resource under it): where its logs go, so a cluster, vault
//! or gateway leads to the workspace `arm log run` queries.

pub(crate) mod list;
