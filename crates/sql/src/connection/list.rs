use agent_cli_core::{Ctx, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;

use crate::config::Sql;

#[derive(clap::Args)]
pub struct NoArgs {}

/// A configured connection. There is no field a credential could be in.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ConnectionRow {
    name: String,
    /// mssql, oracle or postgres.
    kind: &'static str,
    host: String,
    port: u16,
    database: Option<String>,
    /// Oracle's service name.
    service: Option<String>,
    /// Oracle's instance SID, for a connection that names one instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    sid: Option<String>,
    /// Empty when an mssql connection signs in as the az login; on postgres
    /// the Entra user or group it signs in as.
    user: String,
    /// `az` when it signs in with the az login's Entra ID token.
    auth: Option<&'static str>,
}

fn connection_list(ctx: &Ctx, _: NoArgs) -> Result<Vec<ConnectionRow>> {
    Ok(Sql::load(ctx.config())?
        .connections
        .into_iter()
        .map(|spec| ConnectionRow {
            name: spec.name,
            kind: spec.kind.as_str(),
            host: spec.host,
            port: spec.port,
            database: spec.database,
            service: spec.service,
            sid: spec.sid,
            user: spec.user,
            auth: spec.az.then_some("az"),
        })
        .collect())
}

command! {
    pub CONNECTION_LIST = ["sql", "connection", "list"], Read,
    "List the configured database connections (never their passwords)",
    keywords: ["databases", "servers", "configured", "conn", "names"],
    example: "sql connection list --fields name,kind,host,database,service",
    run: connection_list,
}

#[cfg(test)]
mod tests {

    use crate::testing::{setup, sql};

    #[test]
    fn connection_list_never_shows_a_password_or_where_one_comes_from() {
        let outcome = sql(&["sql", "connection", "list"], setup());
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let listed = outcome.json();
        assert_eq!(listed[0]["name"], "ms");
        assert_eq!(listed[1]["service"], "FREEPDB1");
        for secret in [
            "s3cret-literal",
            "pass show",
            "CONTOSO_DB_PASSWORD",
            "password",
        ] {
            assert!(
                !outcome.stdout.contains(secret),
                "{secret}: {}",
                outcome.stdout
            );
        }
    }
}
