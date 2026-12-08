//! `sql query explain`: the plan a statement would run with, read without
//! running it, so it is a read even for an UPDATE or on a read-only
//! connection: Oracle's `EXPLAIN PLAN` and `DBMS_XPLAN`, SQL Server's
//! `SHOWPLAN_TEXT`, Postgres's `EXPLAIN` (never `ANALYZE`, which runs it).

use std::path::PathBuf;
use std::time::Instant;

use agent_cli_core::{Ctx, Failure, command};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use crate::config::Sql;
use crate::db::{OnConnection, Session};

use super::{millis, statements};

#[derive(clap::Args)]
pub struct ExplainArgs {
    /// Connection name from `sql connection list`; defaults to the only one
    #[arg(long)]
    conn: Option<String>,
    /// One statement (one batch on SQL Server) without EXPLAIN, or - to read
    /// it from stdin
    #[arg(allow_hyphen_values = true, required_unless_present = "sql_file")]
    sql: Option<String>,
    /// The statement from a file
    #[arg(long)]
    sql_file: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Plan {
    conn: String,
    /// The plan as the server prints it, a line each: Oracle's DBMS_XPLAN
    /// table, SQL Server's SHOWPLAN_TEXT tree, Postgres's EXPLAIN.
    plan: Vec<String>,
    elapsed_ms: u64,
}

fn query_explain(ctx: &Ctx, args: ExplainArgs) -> Result<Plan> {
    let started = Instant::now();
    let sql = Sql::load(ctx.config())?;
    let spec = sql.connection(ctx, args.conn.as_deref())?;
    let statements = statements(ctx, args.sql.as_deref(), args.sql_file.as_deref(), spec)?;
    let example = format!(
        "agent-cli sql query explain --conn {} 'select …'",
        spec.name
    );
    let [statement] = statements.as_slice() else {
        return Err(Failure::usage(format!(
            "explain takes one statement; this is {}",
            statements.len()
        ))
        .hint(example)
        .into());
    };
    if matches!(
        leading_word(&statement.sql, spec.kind).as_deref(),
        Some("explain" | "analyze" | "analyse")
    ) {
        return Err(Failure::usage(
            "give the statement without EXPLAIN or ANALYZE: agent-cli adds EXPLAIN without \
             ANALYZE, which would run the statement",
        )
        .hint(example)
        .into());
    }
    let deadline = ctx.deadline();
    let op = OnConnection {
        spec,
        client_dir: sql.client_dir.as_deref(),
        action: "sql-query-explain",
        deadline,
        plan: json!({"conn": spec.name, "explain": statement.sql}),
        writes: false,
        work: |session: &mut Session| session.explain(&statement.sql, deadline),
    };
    let plan = ctx.read(op)?;
    Ok(Plan {
        conn: spec.name.clone(),
        plan,
        elapsed_ms: millis(started.elapsed()),
    })
}

/// The statement's first word (skipping comments and leading parentheses),
/// lower case.
fn leading_word(sql: &str, kind: crate::config::Kind) -> Option<String> {
    crate::split::leading_word(sql, kind)
}

command! {
    pub QUERY_EXPLAIN = ["sql", "query", "explain"], Read,
    "Show the plan a database picks for a statement, leaving its data untouched",
    keywords: ["plan", "execution plan", "explain plan", "showplan", "cost", "index", "full scan", "table scan", "estimate", "optimizer"],
    example: "sql query explain --conn local-mssql 'select * from bench.orders where customer_id = 7'",
    run: query_explain,
}

#[cfg(test)]
mod tests {
    use crate::testing::{setup, sql};

    #[test]
    fn a_plan_is_read_from_the_server_even_for_a_write() {
        let outcome = sql(
            &[
                "sql",
                "query",
                "explain",
                "--conn",
                "ms",
                "delete from t where a = 1",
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
            "no --yes asked: {}",
            outcome.stderr
        );
    }

    #[test]
    fn explain_takes_one_statement_and_never_analyze() {
        for (statement, said) in [
            (
                "select 1\ngo\nselect 2",
                "explain takes one statement; this is 2",
            ),
            ("EXPLAIN ANALYZE select 1", "without EXPLAIN"),
            ("explain select 1", "without EXPLAIN"),
            ("/* c */ (ANALYZE) delete from t", "without EXPLAIN"),
            ("ANALYZE delete from t", "without EXPLAIN"),
        ] {
            let outcome = sql(
                &["sql", "query", "explain", "--conn", "ms", statement],
                setup(),
            );
            assert_eq!(outcome.code, 2, "{outcome:?}");
            assert!(outcome.stderr.contains(said), "{}", outcome.stderr);
            assert!(
                outcome
                    .stderr
                    .contains("hint: agent-cli sql query explain --conn ms 'select …'"),
                "{}",
                outcome.stderr
            );
        }
    }
}
