//! `sql query run`.

use std::path::PathBuf;
use std::time::Instant;

use agent_cli_core::{Ctx, Exit, Failure, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;

use crate::config::{Kind, Sql};
use crate::db::{
    Fetch, KEEP_BYTES, OnConnection, ResultSet, Session, is_not_cancelled, is_timeout,
    write_timed_out,
};
use crate::split;

use super::{door, failed_at, millis, plan, statements, summary};

#[derive(clap::Args)]
pub struct RunArgs {
    /// Connection name from `sql connection list`; defaults to the only one
    #[arg(long)]
    conn: Option<String>,
    /// Keep at most this many rows of each result set
    #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u64).range(1..))]
    max_rows: u64,
    /// The SQL, or - to read it from stdin. SQL Server splits at GO lines,
    /// Oracle at ; and / lines, Postgres at ;
    #[arg(allow_hyphen_values = true, required_unless_present = "sql_file")]
    sql: Option<String>,
    /// The SQL from a file
    #[arg(long)]
    sql_file: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct QueryResult {
    /// One per result set, or one per statement that returned none.
    results: Vec<ResultSet>,
    elapsed_ms: u64,
}

fn query_run(ctx: &Ctx, args: RunArgs) -> Result<QueryResult> {
    let started = Instant::now();
    let sql = Sql::load(ctx.config())?;
    let spec = sql.connection(ctx, args.conn.as_deref())?;
    let statements = statements(ctx, args.sql.as_deref(), args.sql_file.as_deref(), spec)?;
    let keep = usize::try_from(args.max_rows).unwrap_or(usize::MAX);
    let deadline = ctx.deadline();
    let op = OnConnection {
        spec,
        client_dir: sql.client_dir.as_deref(),
        action: "sql-query-run",
        deadline,
        plan: plan(spec, &statements, None),
        writes: statements.iter().any(|statement| statement.writes),
        work: |session: &mut Session| {
            let mut results = Vec::new();
            let mut done: Vec<String> = Vec::new();
            let mut wrote = false;
            for (index, statement) in statements.iter().enumerate() {
                // A read is cut at the cap only while nothing before it
                // wrote: the cut ends a SQL Server session, and with it any
                // transaction, #temp table or SET an earlier statement left.
                // A write is read to its end, so its batch runs whole.
                let fetch = Fetch {
                    keep,
                    stop: !statement.writes && !wrote,
                };
                let ran = session
                    .run(&statement.sql, fetch, deadline)
                    .map_err(|error| {
                        // A statement Oracle never let go of already says it
                        // may have run on, and as which session.
                        let error = if statement.writes
                            && is_timeout(&error)
                            && !is_not_cancelled(&error)
                        {
                            write_timed_out()
                        } else {
                            error
                        };
                        match statements.len() {
                            1 => error,
                            count => {
                                let own = matches!(spec.kind, Kind::Mssql | Kind::Postgres)
                                    && statements[..=index]
                                        .iter()
                                        .any(|it| split::controls_transaction(&it.sql, spec.kind));
                                error.context(failed_at(index, count, &done, own))
                            }
                        }
                    })?;
                wrote |= statement.writes;
                done.push(summary(&ran.sets));
                results.extend(ran.sets);
            }
            if wrote && spec.kind != Kind::Oracle && rolled_back(session, spec.kind, deadline)? {
                let how = match spec.kind {
                    Kind::Postgres => "a BEGIN with no COMMIT",
                    _ => "a BEGIN TRAN with no COMMIT, or SET IMPLICIT_TRANSACTIONS ON",
                };
                return Err(Failure::new(
                    Exit::Failed,
                    format!(
                        "the script left a transaction open ({how}), so it was rolled back: \
                         nothing that ran inside it was kept"
                    ),
                )
                .hint("end the script with COMMIT, then run it again")
                .into());
            }
            Ok(results)
        },
    };
    let results = door(ctx, op)?;
    let short = results
        .iter()
        .find(|set| set.truncated && (set.rows.len() as u64) < args.max_rows);
    if let Some(short) = short {
        ctx.note(format!(
            "[a result set stopped at {} rows, short of --max-rows {}: agent-cli holds about {} \
             MB of rows; select fewer columns or rows]",
            short.rows.len(),
            args.max_rows,
            KEEP_BYTES >> 20,
        ));
    } else if results.iter().any(|set| set.truncated) {
        ctx.note(format!(
            "[a result set stopped at --max-rows {}; raise it for more]",
            args.max_rows
        ));
    }
    Ok(QueryResult {
        results,
        elapsed_ms: millis(started.elapsed()),
    })
}

/// Whether the server still holds a transaction the script began and never
/// committed. The session's end would roll it back unseen; this rolls it
/// back now, so the command can say so instead of reporting it done. On
/// Postgres only one that changed something counts, as only it loses work.
fn rolled_back(session: &mut Session, kind: Kind, deadline: Instant) -> Result<bool> {
    let probe = match kind {
        Kind::Postgres => "select (pg_current_xact_id_if_assigned() is not null)::int",
        _ => "select @@trancount",
    };
    let ran = session.run(probe, Fetch::ALL, deadline)?;
    let open = ran
        .sets
        .first()
        .and_then(|set| set.rows.first())
        .and_then(|row| row.first())
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|count| count > 0);
    if open {
        session.run("rollback", Fetch::ALL, deadline)?;
    }
    Ok(open)
}

command! {
    pub QUERY_RUN = ["sql", "query", "run"], Varies,
    "Run SQL on a connection and return every result set as JSON",
    keywords: ["select", "execute", "statement", "script", "rows", "insert", "update", "delete", "how many", "synapse", "serverless", "openrowset", "parquet"],
    example: "sql query run --conn local-mssql 'select top 5 id, name from bench.customers'",
    // Well inside an agent shell's two minutes, so the deadline's cancel,
    // not the harness's kill, ends a runaway statement.
    timeout: 30,
    run: query_run,
}

#[cfg(test)]
mod tests {

    use crate::testing::{setup, sql};

    #[test]
    fn a_read_goes_to_the_server() {
        let outcome = sql(
            &[
                "sql",
                "query",
                "run",
                "--conn",
                "ms",
                "select 1",
                "--timeout",
                "5",
            ],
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
        assert!(!outcome.stderr.contains("s3cret-literal"));
    }

    /// `prod` takes `[sql] read_only`; `dev` lifts it for itself. Both sign
    /// in through Key Vault, so a request on the transport is a connection
    /// that began to open.
    const READ_ONLY: &str = r#"
[sql]
read_only = true

[[sql.connection]]
name = "prod"
kind = "mssql"
host = "127.0.0.1"
port = 9
database = "bench"
user = "app"
password_kv = "contoso-kv/prod-db"

[[sql.connection]]
name = "dev"
kind = "mssql"
host = "127.0.0.1"
port = 9
database = "bench"
user = "app"
password_kv = "contoso-kv/dev-db"
read_only = false
"#;

    fn read_only(
        argv: &[&str],
    ) -> (
        agent_cli_core::testing::Outcome,
        Vec<agent_cli_core::testing::Sent>,
    ) {
        use agent_cli_core::testing::{Answer, FakeTransport};
        let transport =
            FakeTransport::answering([Answer::json(&serde_json::json!({"value": "pw"}))]);
        let outcome = sql(
            argv,
            agent_cli_core::Setup::fake(transport.clone()).with_config(READ_ONLY),
        );
        (outcome, transport.sent())
    }

    #[test]
    fn a_write_on_a_read_only_connection_is_refused_before_anything_opens() {
        let update = [
            "sql",
            "query",
            "run",
            "--conn",
            "prod",
            "update t set a = 1",
            "--yes",
        ];
        let (outcome, sent) = read_only(&update);
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("sql connection prod is read-only in the config ([sql] read_only)"),
            "{}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("agent-cli config"),
            "{}",
            outcome.stderr
        );
        assert!(sent.is_empty(), "not even the password was read: {sent:?}");

        let (outcome, sent) = read_only(&[&update[..], &["--dry-run"]].concat());
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json()["dry_run"], true);
        assert_eq!(outcome.json()["would"][0]["conn"], "prod", "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("[this change would be refused: sql connection prod"),
            "{}",
            outcome.stderr
        );
        assert!(sent.is_empty(), "{sent:?}");
    }

    #[test]
    fn a_read_on_a_read_only_connection_still_runs_and_the_entry_can_lift_the_section() {
        for argv in [
            [
                "sql",
                "query",
                "run",
                "--conn",
                "prod",
                "select 1",
                "--timeout",
                "5",
            ]
            .as_slice(),
            &[
                "sql",
                "query",
                "run",
                "--conn",
                "dev",
                "update t set a = 1",
                "--yes",
                "--timeout",
                "5",
            ],
        ] {
            let (outcome, sent) = read_only(argv);
            assert_eq!(outcome.code, 1, "port 9 does not answer: {outcome:?}");
            assert!(
                outcome
                    .stderr
                    .starts_with("error: cannot connect to 127.0.0.1:9"),
                "{}",
                outcome.stderr
            );
            assert_eq!(sent.len(), 1, "the vault read: {sent:?}");
        }
    }
}
