//! `sql session cancel`: stops what one of the login's own sessions is
//! running, as a statement a timed-out command left behind: Oracle's
//! `ALTER SYSTEM CANCEL SQL` (the session stays), SQL Server's `KILL` (the
//! session ends and its transaction rolls back) and Postgres's
//! `pg_cancel_backend`. The session is looked up first, so another login's
//! is never touched.

use agent_cli_core::{Ctx, Effect, Exit, Failure, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use super::parse_id;
use crate::config::{Kind, Sql};
use crate::db::{self, Fetch, OnConnection, Session};

#[derive(clap::Args)]
pub struct SessionCancelArgs {
    /// Connection name from `sql connection list`; defaults to the only one
    #[arg(long)]
    conn: Option<String>,
    /// The session's id as `sql session list` prints it: Oracle's
    /// SID,SERIAL#, SQL Server's session id, Postgres's pid
    id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Cancelled {
    id: String,
    conn: String,
    /// The statement that cancelled it.
    sent: String,
}

/// The count of the login's sessions other than this one that `id` names.
fn owned_sql(kind: Kind, id: &str) -> String {
    match kind {
        Kind::Oracle => {
            let (sid, serial) = id.split_once(',').unwrap_or((id, "0"));
            format!(
                "select count(*) from v$session where sid = {sid} and serial# = {serial} \
                 and username = user and sid <> sys_context('USERENV', 'SID')"
            )
        }
        Kind::Mssql => format!(
            "select count(*) from sys.dm_exec_sessions where session_id = {id} \
             and login_name = suser_sname() and session_id <> @@spid"
        ),
        Kind::Postgres => format!(
            "select count(*) from pg_stat_activity where pid = {id} \
             and usename = current_user and pid <> pg_backend_pid()"
        ),
    }
}

fn cancel_sql(kind: Kind, id: &str) -> String {
    match kind {
        Kind::Oracle => format!("alter system cancel sql '{id}'"),
        Kind::Mssql => format!("kill {id}"),
        Kind::Postgres => format!("select pg_cancel_backend({id})::int"),
    }
}

fn session_cancel(ctx: &Ctx, args: SessionCancelArgs) -> Result<Cancelled> {
    let sql = Sql::load(ctx.config())?;
    let spec = sql.connection(ctx, args.conn.as_deref())?;
    let (kind, conn) = (spec.kind, spec.name.clone());
    let id = parse_id(kind, &args.id, &conn)?;
    let sent = cancel_sql(kind, &id);
    let deadline = ctx.deadline();
    let op = OnConnection {
        spec,
        client_dir: sql.client_dir.as_deref(),
        action: "sql-session-cancel",
        deadline,
        plan: json!({"conn": conn, "cancel": id, "sql": sent}),
        writes: true,
        work: |session: &mut Session| -> Result<()> {
            // A login that cannot read v$session cannot look; the server
            // still refuses a cancel it has no right to.
            match session.run(&owned_sql(kind, &id), Fetch::ALL, deadline) {
                Ok(ran) if counted(&ran) == 0 => {
                    return Err(Failure::not_found(format!(
                        "no session {id} of this login on {conn} (other than this command's own)"
                    ))
                    .hint(format!("agent-cli sql session list --conn {conn}"))
                    .into());
                }
                Ok(_) => {}
                Err(error) if kind == Kind::Oracle && !db::is_timeout(&error) => {}
                Err(error) => return Err(error),
            }
            let ran = session
                .run(&sent, Fetch::ALL, deadline)
                .map_err(|error| refused(error, &sent))?;
            if kind == Kind::Postgres && counted(&ran) == 0 {
                return Err(Failure::new(
                    Exit::Failed,
                    format!("Postgres did not signal session {id}: it ended, or is not yours"),
                )
                .hint(format!("agent-cli sql session list --conn {conn}"))
                .into());
            }
            Ok(())
        },
    };
    ctx.write(Effect::Destructive, op)?;
    Ok(Cancelled {
        id: id.clone(),
        conn: conn.clone(),
        sent,
    })
}

/// The first cell of the first row, as a number.
fn counted(ran: &db::Ran) -> i64 {
    ran.sets
        .first()
        .and_then(|set| set.rows.first())
        .map_or(0, |row| db::whole(row, 0))
}

/// A cancel the login has no right to (ORA-01031, SQL Server 6102,
/// Postgres 42501) names who can run it.
fn refused(error: anyhow::Error, sent: &str) -> anyhow::Error {
    let said = format!("{error:#}");
    let denied = [
        "ORA-01031",
        "6102",
        "permission",
        "must be a member",
        "privilege",
    ]
    .iter()
    .any(|sign| said.contains(sign));
    if !denied {
        return error;
    }
    Failure::new(
        Exit::Failed,
        format!("this login may not cancel the session: {said}"),
    )
    .hint(format!("a DBA runs it: {sent}"))
    .into()
}

command! {
    pub SESSION_CANCEL = ["sql", "session", "cancel"], Destructive,
    "Cancel the statement one of your own database sessions left on the server",
    keywords: ["kill", "abort", "stuck", "runaway", "alter system cancel sql", "pg_cancel_backend", "sid", "spid", "pid"],
    example: "sql session cancel --conn local-mssql 57 --yes",
    run: session_cancel,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{setup, sql};

    #[test]
    fn dry_run_prints_the_cancel_it_would_send_and_connects_to_nothing() {
        let outcome = sql(
            &[
                "sql",
                "session",
                "cancel",
                "--conn",
                "ms",
                "57",
                "--dry-run",
            ],
            setup(),
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(
            outcome.json()["would"][0],
            json!({"conn": "ms", "cancel": "57", "sql": "kill 57"})
        );
        let outcome = sql(
            &[
                "sql",
                "session",
                "cancel",
                "--conn",
                "ora",
                "12, 345",
                "--dry-run",
            ],
            setup(),
        );
        assert_eq!(
            outcome.json()["would"][0]["sql"],
            "alter system cancel sql '12,345'"
        );
    }

    #[test]
    fn a_cancel_needs_yes_and_a_well_formed_id() {
        let outcome = sql(&["sql", "session", "cancel", "--conn", "ms", "57"], setup());
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("--yes"), "{}", outcome.stderr);
        let outcome = sql(
            &["sql", "session", "cancel", "--conn", "ora", "57", "--yes"],
            setup(),
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("hint: agent-cli sql session list --conn ora"),
            "{}",
            outcome.stderr
        );
    }

    #[test]
    fn a_read_only_connection_refuses_a_cancel_before_anything_opens() {
        let config = crate::testing::CONFIG
            .replace("name = \"ms\"\n", "name = \"ms\"\npolicy = \"read_only\"\n");
        let outcome = sql(
            &["sql", "session", "cancel", "--conn", "ms", "57", "--yes"],
            agent_cli_core::Setup::fake(agent_cli_core::testing::FakeTransport::default())
                .with_config(&config),
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("read-only"), "{}", outcome.stderr);
    }

    #[test]
    fn a_denied_cancel_names_who_can_run_it() {
        let error = refused(
            anyhow::anyhow!("ORA-01031: insufficient privileges"),
            "alter system cancel sql '1,2'",
        );
        let failure = error.downcast_ref::<Failure>().unwrap();
        assert_eq!(
            failure.hint.as_deref(),
            Some("a DBA runs it: alter system cancel sql '1,2'")
        );
        let other = refused(anyhow::anyhow!("ORA-00030"), "x");
        assert!(other.downcast_ref::<Failure>().is_none());
    }
}
