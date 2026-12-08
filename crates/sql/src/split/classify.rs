//! Telling reads from writes, on the tokens [`super::tokens`] makes, so a
//! word inside a string, a quoted name or a comment never counts.

use super::{Token, tokens};
use crate::config::Kind;

/// Words that make a statement a write wherever they appear outside a
/// string, a quoted name or a comment. A leading `select` or `with` is
/// needed as well, so these catch the rest: `select … into`, `with … delete`,
/// `select … for update`, a second statement in a SQL Server batch, `exec`,
/// the lock hints, and `nextval`.
const WRITE_WORDS: &[&str] = &[
    "insert",
    "update",
    "delete",
    "merge",
    "into",
    "create",
    "alter",
    "drop",
    "truncate",
    "exec",
    "execute",
    "call",
    "grant",
    "revoke",
    "deny",
    "declare",
    "set",
    "begin",
    "commit",
    "rollback",
    "use",
    "dbcc",
    "backup",
    "restore",
    "kill",
    "shutdown",
    "reconfigure",
    "bulk",
    "openquery",
    "openrowset",
    "opendatasource",
    "nextval",
    "updlock",
    "xlock",
];

/// SQL Server words a select can carry that change something or hold the
/// server: a trigger switched off in a second statement, a table lock hint,
/// a wait, a checkpoint, the old text writers.
const MSSQL_WRITE_WORDS: &[&str] = &[
    "disable",
    "enable",
    "tablock",
    "tablockx",
    "holdlock",
    "waitfor",
    "checkpoint",
    "writetext",
    "updatetext",
];

/// Postgres functions a select can call that change something: a sequence,
/// a setting, another session, a lock held past the statement, a file or
/// large object on the server, a replication slot, another database.
const POSTGRES_WRITE_WORDS: &[&str] = &[
    "setval",
    "set_config",
    "pg_cancel_backend",
    "pg_terminate_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_switch_wal",
    "pg_create_logical_replication_slot",
    "pg_drop_replication_slot",
    "pg_logical_slot_get_changes",
    "lo_import",
    "lo_export",
    "lo_create",
    "lo_unlink",
    "lo_from_bytea",
    "lo_put",
    "dblink",
    "dblink_exec",
    "dblink_send_query",
];

/// Postgres function families, by prefix: every advisory lock (`_shared`,
/// `_xact`, `try_`) and every statistics reset.
const POSTGRES_WRITE_PREFIXES: &[&str] = &["pg_advisory", "pg_try_advisory", "pg_stat_reset"];

/// Statements Postgres `EXPLAIN` can wrap: scanning options stops here so
/// any new EXPLAIN option (such as Postgres 17's `SERIALIZE BINARY`) cannot
/// hide a trailing `ANALYZE`.
const EXPLAIN_STATEMENTS: &[&str] = &[
    "select", "with", "table", "values", "insert", "update", "delete", "merge", "create",
    "declare", "execute", "refresh",
];

/// The first word of `sql` outside comments and leading `(`, lower case.
pub fn leading_word(sql: &str, kind: Kind) -> Option<String> {
    for token in tokens(sql, kind) {
        match token {
            Token::Symbol(_, '(') => continue,
            Token::Word(range) => return Some(sql[range].to_ascii_lowercase()),
            _ => return None,
        }
    }
    None
}

/// Unquotes a Postgres `"identifier"` (with `""` escapes) in lower case.
fn unquote_ident(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.replace("\"\"", "\"").to_ascii_lowercase())
}

/// Whether `word` is a Postgres write/side-effect function or keyword.
fn postgres_writes(word: &str) -> bool {
    POSTGRES_WRITE_WORDS.contains(&word)
        || POSTGRES_WRITE_PREFIXES
            .iter()
            .any(|prefix| word.starts_with(prefix))
}

/// Whether `sql` may change anything. Conservative: it is a read only when
/// its first word is `select` or `with` (on Postgres also `show`, `table`,
/// `values` and `explain` without `analyze`, which runs what follows it) and
/// no word in it is one of [`WRITE_WORDS`] or the dialect's own; everything
/// else is a write. A pair of words (`next value`, `for share`) counts only
/// when nothing stands between them: `select next, value from t` reads.
// ponytail: a function the select calls can still write (an Oracle
// autonomous transaction, a Postgres function); the real guard is a
// read-only login, or a read-only connection on Oracle and Postgres.
pub fn writes(sql: &str, kind: Kind) -> bool {
    let list = tokens(sql, kind);
    // Each word with its index in `list` and whether the previous token was
    // also a word (no punctuation or quoted token between them).
    let mut words: Vec<(String, usize, bool)> = Vec::new();
    let mut after_word = false;
    for (idx, token) in list.iter().enumerate() {
        match token {
            Token::Word(range) => {
                words.push((sql[range.clone()].to_ascii_lowercase(), idx, after_word));
                after_word = true;
            }
            // On Postgres, a double-quoted function call like `"set_config"(…)`
            // or `"pg_terminate_backend"(…)` invokes the same function as the
            // unquoted name.
            Token::Quoted(range) if kind == Kind::Postgres => {
                if matches!(list.get(idx + 1), Some(Token::Symbol(_, '(')))
                    && let Some(ident) = unquote_ident(&sql[range.clone()])
                    && (postgres_writes(&ident) || ident == "nextval")
                {
                    return true;
                }
                after_word = false;
            }
            _ => after_word = false,
        }
    }
    let Some((first, _, _)) = words.first() else {
        return true;
    };
    match first.as_str() {
        "select" | "with" => {}
        "show" | "table" | "values" if kind == Kind::Postgres => {}
        "explain" if kind == Kind::Postgres => {
            let mut options = words[1..]
                .iter()
                .map(|(word, _, _)| word.as_str())
                .take_while(|word| !EXPLAIN_STATEMENTS.contains(word));
            if options.any(|word| word == "analyze" || word == "analyse") {
                return true;
            }
        }
        _ => return true,
    }
    let is_openrowset_bulk = |openrowset_idx: usize| -> bool {
        matches!(list.get(openrowset_idx + 1), Some(Token::Symbol(_, '(')))
            && matches!(
                list.get(openrowset_idx + 2),
                Some(Token::Word(r)) if sql[r.clone()].eq_ignore_ascii_case("bulk")
            )
    };
    let words = &words[1..];
    words.iter().enumerate().any(|(at, (word, idx, joined))| {
        let word = word.as_str();
        let before = if at > 0 { words[at - 1].0.as_str() } else { "" };
        // The word right before, with nothing between: a pair.
        let previous = if *joined { before } else { "" };
        // Only `OPENROWSET(BULK 'file', …)` reads a file (Synapse reads the
        // lake so); `OPENROWSET('provider', …) bulk` (table alias) must still
        // classify as a write.
        let reads_a_file = (word == "openrowset" && is_openrowset_bulk(*idx))
            || (word == "bulk"
                && *idx >= 2
                && matches!(list.get(*idx - 1), Some(Token::Symbol(_, '(')))
                && matches!(
                    list.get(*idx - 2),
                    Some(Token::Word(r)) if sql[r.clone()].eq_ignore_ascii_case("openrowset")
                ));
        // SQL Server's `next value for seq` moves the sequence; Postgres's
        // `for share` and `for key share` lock rows, which a read-only
        // transaction refuses.
        (WRITE_WORDS.contains(&word) && !reads_a_file)
            || (previous == "next" && word == "value")
            || (kind == Kind::Mssql && MSSQL_WRITE_WORDS.contains(&word))
            || (kind == Kind::Postgres
                && (postgres_writes(word)
                    || (word == "share" && matches!(previous, "for" | "key"))))
    })
}

/// Whether `sql` runs a transaction of its own (BEGIN TRAN, COMMIT,
/// ROLLBACK, SAVE TRAN, SET IMPLICIT_TRANSACTIONS or XACT_ABORT; Postgres's
/// BEGIN, START TRANSACTION, END and ABORT): then what ran before a failure
/// stays only if no open transaction held it.
pub fn controls_transaction(sql: &str, kind: Kind) -> bool {
    let words: Vec<String> = tokens(sql, kind)
        .into_iter()
        .filter_map(|token| match token {
            Token::Word(range) => Some(sql[range].to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if kind == Kind::Postgres
        && matches!(
            words.first().map(String::as_str),
            Some("begin" | "start" | "end" | "abort")
        )
    {
        return true;
    }
    words.iter().enumerate().any(|(at, word)| {
        let next = words.get(at + 1).map_or("", String::as_str);
        match word.as_str() {
            "commit" | "rollback" => true,
            "begin" | "save" => next.starts_with("tran") || next == "distributed",
            "set" => matches!(next, "implicit_transactions" | "xact_abort"),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_synapse_select_over_lake_files_only_reads() {
        let sql = "SELECT r.filepath(1) AS date, count(*) AS orders FROM OPENROWSET(BULK \
                   'https://contosolake.dfs.core.windows.net/raw/sales/orders/date=*/*.parquet', \
                   FORMAT = 'PARQUET') AS r GROUP BY r.filepath(1)";
        assert!(!writes(sql, Kind::Mssql));
        for sql in [
            "select * from openrowset('SQLNCLI', 'server=x', 'exec dbo.purge')",
            "select * from openquery(linked, 'select 1')",
            "bulk insert t from 'f.csv'",
        ] {
            assert!(writes(sql, Kind::Mssql), "{sql}");
        }
    }

    #[test]
    fn a_statement_that_runs_its_own_transaction_is_told_apart() {
        for sql in [
            "begin tran",
            "BEGIN TRANSACTION t1",
            "update t set a = 1; commit",
            "if @@error <> 0 rollback",
            "save tran before_update",
            "set implicit_transactions on",
            "SET XACT_ABORT ON",
            "begin distributed transaction",
        ] {
            assert!(controls_transaction(sql, Kind::Mssql), "{sql}");
        }
        for sql in [
            "begin select 1 end",
            "update t set commit_id = 1",
            "select 'commit' as word",
            "set nocount on",
            "-- rollback\nselect 1",
        ] {
            assert!(!controls_transaction(sql, Kind::Mssql), "{sql}");
        }
    }

    #[test]
    fn postgres_reads_are_selects_shows_and_explains_and_its_locks_and_setters_are_writes() {
        for read in [
            "select * from t where note = 'delete me'",
            "show search_path",
            "explain select * from t",
            "explain (costs off, format json) select count(*) from t",
            "explain select analyze from t",
            "table t",
            "values (1), (2)",
            "select $$drop table t$$",
        ] {
            assert!(!writes(read, Kind::Postgres), "{read}");
        }
        for write in [
            "select * from t for update skip locked",
            "explain analyze delete from t",
            "explain analyze select * from t",
            "EXPLAIN (ANALYZE, BUFFERS) select count(*) from t",
            "explain verbose analyse select 1",
            "select pg_advisory_lock(1)",
            "select pg_try_advisory_xact_lock(1)",
            "select * from dblink('contoso', 'delete from t') as x(a int)",
            "select dblink_send_query('contoso', 'vacuum')",
            "select pg_reload_conf()",
            "select pg_rotate_logfile()",
            "select pg_switch_wal()",
            "select pg_stat_reset()",
            "select pg_stat_reset_shared('bgwriter')",
            "select pg_create_logical_replication_slot('s', 'pgoutput')",
            "select pg_drop_replication_slot('s')",
            "select * from pg_logical_slot_get_changes('s', null, null)",
            "select lo_create(0)",
            "select lo_unlink(42)",
            "select lo_from_bytea(0, 'x')",
            "select lo_put(42, 0, 'x')",
            "select * from t for share",
            "select * from t for key share",
            "select setval('s', 1)",
            "select set_config('default_transaction_read_only', 'off', false)",
            "select pg_terminate_backend(42)",
            "select nextval('s')",
            "with gone as (delete from t returning *) select * from gone",
            "do $$ begin perform 1; end $$",
            "copy t to stdout",
            "vacuum t",
            "begin",
        ] {
            assert!(writes(write, Kind::Postgres), "{write}");
        }
        assert!(
            writes("show x", Kind::Mssql),
            "show is a read on Postgres only"
        );
        for read in [
            "select key, share from t",
            "select a.for, share from t",
            "select next, value from t",
        ] {
            assert!(!writes(read, Kind::Postgres), "{read}");
        }
    }

    #[test]
    fn sql_server_triggers_lock_hints_waits_and_checkpoints_are_writes() {
        for write in [
            "select 1; disable trigger all on dbo.orders",
            "select 1; enable trigger trg on dbo.orders",
            "select * from t with (tablockx)",
            "select * from t with (tablock)",
            "select * from t with (holdlock)",
            "select 1; waitfor delay '00:10:00'",
            "select 1 checkpoint",
            "select 1; writetext t.c @ptr 'x'",
            "select 1; updatetext t.c @ptr 0 null 'x'",
            "select next value for dbo.seq",
            "select next   value for dbo.seq",
        ] {
            assert!(writes(write, Kind::Mssql), "{write}");
        }
        for read in [
            "select next, value from t",
            "select [next], value from t",
            "select key, share from t",
            "select enabled, disabled_at from t",
            "select 'waitfor delay' as said",
        ] {
            assert!(!writes(read, Kind::Mssql), "{read}");
        }
    }

    #[test]
    fn a_postgres_script_running_its_own_transaction_is_told_apart() {
        for sql in [
            "begin",
            "BEGIN ISOLATION LEVEL SERIALIZABLE",
            "start transaction",
            "commit",
            "end",
            "abort",
            "rollback to savepoint a",
        ] {
            assert!(controls_transaction(sql, Kind::Postgres), "{sql}");
        }
        for sql in [
            "create procedure p() language sql begin atomic select 1; end",
            "select 'begin'",
            "do $$ begin commit; end $$",
        ] {
            assert!(!controls_transaction(sql, Kind::Postgres), "{sql}");
        }
    }

    #[test]
    fn only_a_leading_select_or_with_is_a_read() {
        for read in [
            "select 1",
            "  -- note\n/* more */ SELECT * from t where name = 'delete me'",
            "with x as (select 1 a from dual) select * from x",
            "(select 1) union (select 2)",
            "select [update], \"delete\", update_count, @set from t",
            "select * from sys.dm_exec_requests",
            "select * from t order by 1 offset 0 rows fetch next 10 rows only",
        ] {
            assert!(!writes(read, Kind::Mssql), "{read}");
        }
        for write in [
            "insert into t values (1)",
            "update t set a = 1",
            "with x as (select id from t) delete from t where id in (select id from x)",
            "with x as (select 1 a) merge into t using x on 1 = 0 when not matched then insert values (1);",
            "select * into #copy from t",
            "select 1; drop table t",
            "select 1 exec sp_who",
            "declare @x int = 1\n\nselect @x",
            "exec sp_help",
            "sp_help",
            "begin tran",
            "-- read\ncreate table t (a int)",
            "select * from t with (updlock)",
            "select next value for dbo.seq",
            "",
        ] {
            assert!(writes(write, Kind::Mssql), "{write}");
        }
        assert!(writes("select * from t for update", Kind::Oracle));
        assert!(writes("SELECT id FROM t FOR UPDATE NOWAIT", Kind::Oracle));
        assert!(writes("select s.nextval from dual", Kind::Oracle));
        assert!(writes("begin null; end;", Kind::Oracle));
        assert!(!writes("select q'[drop table t]' from dual", Kind::Oracle));

        // Review regressions: OPENROWSET alias trick, Postgres 17 EXPLAIN
        // options before ANALYZE, and double-quoted Postgres write functions.
        assert!(writes(
            "select * from openrowset('SQLNCLI', 'server=x', 'exec dbo.purge') bulk",
            Kind::Mssql
        ));
        assert!(!writes(
            "select * from openrowset(bulk 'https://contoso.dfs.core.windows.net/c/f.parquet', format = 'parquet') as r",
            Kind::Mssql
        ));
        assert!(writes(
            "explain (serialize binary, analyze) select 1",
            Kind::Postgres
        ));
        assert!(!writes(
            "explain (serialize binary, costs off) select 1",
            Kind::Postgres
        ));
        for quoted in [
            r#"select "set_config"('default_transaction_read_only', 'off', false)"#,
            r#"select "pg_terminate_backend"(42)"#,
            r#"select "pg_advisory_lock"(1)"#,
            r#"select "dblink"('host=x', 'delete from t')"#,
            r#"select "nextval"('orders_id_seq')"#,
        ] {
            assert!(writes(quoted, Kind::Postgres), "{quoted}");
        }
    }
}
