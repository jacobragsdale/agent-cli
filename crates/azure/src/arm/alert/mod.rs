//! Azure Monitor's fired alerts (`Microsoft.AlertsManagement/alerts`): one
//! list per subscription, from every kind of rule (metric, log, activity
//! log, Prometheus), each naming the resource it fired on.

pub(crate) mod list;
