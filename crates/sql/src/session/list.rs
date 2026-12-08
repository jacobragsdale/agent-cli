//! `sql session list`: the sessions the configured login has open on a
//! server (`v$session`, `sys.dm_exec_sessions`, `pg_stat_activity`), so a
//! statement left running by a killed command can be found and cancelled.

use agent_cli_core::{Ctx, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use super::sessions_sql;
use crate::config::{Kind, Sql};
use crate::db::{self, Fetch, OnConnection, Session, is_timeout};

#[derive(clap::Args)]
pub struct SessionListArgs {
    /// Connection name from `sql connection list`; defaults to the only one
    #[arg(long)]
    conn: Option<String>,
    /// Most rows to return
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

/// One session of the login.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SessionRow {
    /// What `sql session cancel` takes: Oracle's `SID,SERIAL#` (the SID
    /// alone when `v$session` is not readable), SQL Server's session id,
    /// Postgres's backend pid.
    id: String,
    /// The session this command ran in.
    current: bool,
    /// As the server says it: active, inactive, running, sleeping, idle.
    status: Option<String>,
    /// What opened it: agent-cli, sqlplus, SSMS, psql.
    program: Option<String>,
    /// Seconds in that status: for an active one, on its statement.
    seconds: Option<i64>,
    /// What it runs, or last ran: Oracle's sql_id, SQL Server's command,
    /// Postgres's query (its first 200 characters).
    statement: Option<String>,
}

fn session_list(ctx: &Ctx, args: SessionListArgs) -> Result<Vec<SessionRow>> {
    let sql = Sql::load(ctx.config())?;
    let spec = sql.connection(ctx, args.conn.as_deref())?;
    let deadline = ctx.deadline();
    let kind = spec.kind;
    let op = OnConnection {
        spec,
        client_dir: sql.client_dir.as_deref(),
        action: "sql-session-list",
        deadline,
        plan: json!({"conn": spec.name, "read": "sessions"}),
        writes: false,
        work: |session: &mut Session| -> Result<(Vec<Vec<Value>>, bool)> {
            match session.run(sessions_sql(kind), Fetch::ALL, deadline) {
                Ok(ran) => Ok((
                    ran.sets.into_iter().flat_map(|set| set.rows).collect(),
                    true,
                )),
                // A login without `v$session` still has its own SID.
                Err(error) if kind == Kind::Oracle && !is_timeout(&error) => {
                    let ran = session.run(
                        "select sys_context('USERENV', 'SID'), 1, 'active', 'agent-cli', 0, \
                         null from dual",
                        Fetch::ALL,
                        deadline,
                    )?;
                    Ok((
                        ran.sets.into_iter().flat_map(|set| set.rows).collect(),
                        false,
                    ))
                }
                Err(error) => Err(error),
            }
        },
    };
    let (rows, whole) = ctx.read(op)?;
    if !whole {
        ctx.note(
            "[this login cannot read v$session, so only this command's own session is listed; a \
             DBA sees the rest]",
        );
    }
    let total = rows.len();
    let rows: Vec<SessionRow> = rows
        .iter()
        .take(args.limit)
        .map(|row| SessionRow {
            id: db::text(row, 0),
            current: db::whole(row, 1) == 1,
            status: db::maybe(row, 2),
            program: db::maybe(row, 3).filter(|program| !program.is_empty()),
            seconds: db::maybe(row, 4).and_then(|seconds| seconds.parse().ok()),
            statement: db::maybe(row, 5),
        })
        .collect();
    if total > rows.len() {
        ctx.note(format!(
            "[first {} of {total}; --limit N for more]",
            rows.len()
        ));
    }
    Ok(rows)
}

command! {
    pub SESSION_LIST = ["sql", "session", "list"], Read,
    "List your own sessions on a database and what each one is running",
    keywords: ["sessions", "connections", "running", "active", "stuck", "still running", "v$session", "pg_stat_activity", "sid", "spid", "pid", "blocking"],
    example: "sql session list --conn local-mssql --fields id,status,seconds,statement",
    run: session_list,
}

#[cfg(test)]
mod tests {
    use crate::testing::{setup, sql};

    #[test]
    fn the_sessions_are_read_from_the_server() {
        let outcome = sql(
            &["sql", "session", "list", "--conn", "ms", "--timeout", "5"],
            setup(),
        );
        assert_eq!(outcome.code, 1, "port 9 does not answer: {outcome:?}");
        assert!(
            outcome
                .stderr
                .starts_with("error: cannot connect to 127.0.0.1:9"),
            "{}",
            outcome.stderr
        );
    }
}
