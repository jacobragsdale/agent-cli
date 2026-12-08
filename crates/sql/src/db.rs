//! One database connection for the length of one command, the op every sql
//! command performs through `Ctx`, and how a value becomes JSON.
//!
//! Both drivers report in [`ResultSet`]s whose cells are already JSON, so the
//! catalog and the commands above never know which vendor answered.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use agent_cli_core::{Ctx, Failure, Op};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Number, Value};

use crate::config::{Connection, Kind};
use crate::{mssql, oracle, postgres};

/// One result set, or one statement's count when it returned none.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct ResultSet {
    pub columns: Vec<String>,
    /// As the server names them: `nvarchar`, `decimal`, `NUMBER(10,2)`,
    /// `int4`.
    pub types: Vec<String>,
    /// Positional, in `columns` order. NULL is null; integers past 2^53,
    /// decimals and money are strings that keep their scale; binary is
    /// `0x…`; dates and times are RFC 3339 (`2024-05-17T13:45:30.123`).
    pub rows: Vec<Vec<Value>>,
    /// Rows a statement changed when it returned no result set; 0 for a
    /// result set. SQL Server does not say what a batch that also returned
    /// rows changed.
    pub rows_affected: u64,
    /// The server had more rows than `--max-rows`.
    pub truncated: bool,
}

/// What one statement said.
#[derive(Debug, Default)]
pub struct Ran {
    pub sets: Vec<ResultSet>,
    /// Every row the server sent, kept or not.
    pub rows: u64,
    pub first_row: Option<Instant>,
    /// What the kept rows hold, near enough ([`weight`]).
    bytes: usize,
}

/// How much of a statement's rows to hold, whatever `--max-rows` says: a
/// million wide rows would take gigabytes, and printing them would run far
/// past the deadline (only 12 KB of it is shown anyway, the rest spilled).
// ponytail: per statement, so a script of many big selects holds this
// much for each; one budget for the command if that bites.
pub const KEEP_BYTES: usize = 64 << 20;

/// A row's size in memory, near enough: each value's own size, and its text.
fn weight(row: &[Value]) -> usize {
    row.iter()
        .map(|cell| {
            size_of::<Value>()
                + match cell {
                    Value::String(text) => text.len(),
                    _ => 0,
                }
        })
        .sum()
}

impl Ran {
    /// Counts a row and keeps it in the last set while there is room, under
    /// `fetch.keep` rows and [`KEEP_BYTES`]. False when the read should stop.
    pub fn keep(&mut self, fetch: Fetch, row: impl FnOnce() -> Result<Vec<Value>>) -> Result<bool> {
        self.rows += 1;
        self.first_row.get_or_insert_with(Instant::now);
        let Some(set) = self.sets.last_mut() else {
            return Ok(true);
        };
        if set.rows.len() >= fetch.keep || self.bytes >= KEEP_BYTES {
            set.truncated = true;
            return Ok(!fetch.stop);
        }
        let row = row()?;
        self.bytes += weight(&row);
        set.rows.push(row);
        Ok(true)
    }
}

/// How much of a result to keep. `stop` ends the read at the first row past
/// `keep`, which costs a SQL Server session (see [`mssql`]); otherwise the
/// rest is read and counted but not kept.
#[derive(Clone, Copy, Debug)]
pub struct Fetch {
    pub keep: usize,
    pub stop: bool,
}

impl Fetch {
    pub const ALL: Self = Self {
        keep: usize::MAX,
        stop: false,
    };
}

/// An open connection.
pub struct Session {
    pub kind: Kind,
    /// What opening it cost, for `query bench`.
    pub connect: Duration,
    /// The connection's name, for hints.
    conn: String,
    driver: Driver,
}

/// A statement named a table or view the database does not have: SQL Server
/// error 208, Oracle ORA-00942, Postgres 42P01. The drivers raise it; [`Session::run`], which
/// knows the connection, turns it into exit 4 with the search that finds the
/// right name.
#[derive(Debug)]
pub struct UnknownObject {
    pub message: String,
    /// The name the server quoted, when it quoted one.
    pub name: Option<String>,
}

impl std::fmt::Display for UnknownObject {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for UnknownObject {}

impl UnknownObject {
    /// The last name the server quoted (`'bench.nope'`, `"BENCH"."NOPE"`),
    /// less its schema: what `object list` matches best.
    pub fn quoted(message: &str) -> Option<String> {
        let quoted: Vec<&str> = message
            .split(['\'', '"'])
            .skip(1)
            .step_by(2)
            .filter(|part| !part.trim().is_empty())
            .collect();
        let last = quoted.last()?;
        Some(last.rsplit('.').next().unwrap_or(last).to_owned())
    }
}

/// What opening a session takes beside its spec and password.
pub struct Open<'a> {
    /// `[sql] oracle_client_dir`.
    pub client_dir: Option<&'a Path>,
    /// Where the Oracle client reads its `sqlnet.ora` ([`oracle::config_dir`]).
    pub config_dir: Option<&'a Path>,
    /// What a DBA sees an Oracle session doing: `sql-query-run`.
    pub action: &'a str,
    /// Makes an Oracle or Postgres session read only itself; SQL Server has
    /// no such thing for a session, so there the login is the guard.
    pub read_only: bool,
}

// One per command, so tiberius' kilobyte of config costs nothing.
#[allow(clippy::large_enum_variant)]
enum Driver {
    Mssql(mssql::Session),
    Oracle(oracle::Session),
    Postgres(postgres::Session),
}

impl Session {
    /// Opens `spec` with its password, and once more with a new one when
    /// the server refused it and the credential has a new one to give (a
    /// `password_kv` rotated in Key Vault since it was kept).
    pub fn sign_in(
        spec: &Connection,
        ctx: &Ctx,
        open: &Open<'_>,
        deadline: Instant,
    ) -> Result<Self> {
        let password = spec.password(ctx)?;
        match Self::open(spec, &password, open, deadline) {
            Err(refused) if refused_login(&refused) => match spec.refreshed(ctx)? {
                Some(password) => Self::open(spec, &password, open, deadline),
                None => Err(refused),
            },
            opened => opened,
        }
    }

    pub fn open(
        spec: &Connection,
        password: &agent_cli_core::Secret,
        open: &Open<'_>,
        deadline: Instant,
    ) -> Result<Self> {
        let started = Instant::now();
        let driver = match spec.kind {
            Kind::Mssql => Driver::Mssql(mssql::Session::open(spec, password, deadline)?),
            Kind::Oracle => Driver::Oracle(oracle::Session::open(spec, password, open, deadline)?),
            Kind::Postgres => Driver::Postgres(postgres::Session::open(
                spec,
                password,
                deadline,
                open.read_only,
            )?),
        };
        Ok(Self {
            kind: spec.kind,
            connect: started.elapsed(),
            conn: spec.name.clone(),
            driver,
        })
    }

    /// Runs one statement (a whole batch on SQL Server), stopping at
    /// `deadline` with exit 124.
    pub fn run(&mut self, sql: &str, fetch: Fetch, deadline: Instant) -> Result<Ran> {
        let ran = match &mut self.driver {
            Driver::Mssql(session) => session.run(sql, fetch, deadline),
            Driver::Oracle(session) => session.run(sql, fetch, deadline),
            Driver::Postgres(session) => session.run(sql, fetch, deadline),
        };
        self.found(ran)
    }

    /// The plan the server would run `sql` (one statement, or on SQL Server
    /// one batch) with, as text lines, without running it: Oracle's
    /// `EXPLAIN PLAN`, SQL Server's `SHOWPLAN_TEXT`, Postgres's `EXPLAIN`
    /// (never `ANALYZE`, which runs it).
    pub fn explain(&mut self, sql: &str, deadline: Instant) -> Result<Vec<String>> {
        let planned = match &mut self.driver {
            Driver::Oracle(session) => session.explain(sql, deadline),
            // SHOWPLAN must be alone in its batch; while it is on the server
            // compiles each statement and runs none. The session ends with
            // the command, so it is never set off again.
            Driver::Mssql(session) => session.explain(sql, deadline).map(|ran| lines(&ran)),
            // `(analyze false)` fixes the option list so a statement that
            // starts with `ANALYZE` or `(ANALYZE)` is rejected by Postgres
            // rather than parsed as an EXPLAIN option and executed.
            Driver::Postgres(session) => session
                .run(
                    &format!("explain (analyze false) {sql}"),
                    Fetch::ALL,
                    deadline,
                )
                .map(|ran| lines(&ran)),
        };
        self.found(planned)
    }

    /// An unknown table as exit 4 with the search that finds its name.
    fn found<T>(&self, ran: Result<T>) -> Result<T> {
        ran.map_err(|error| match error.downcast::<UnknownObject>() {
            Ok(unknown) => Failure::not_found(unknown.message)
                .hint(format!(
                    "agent-cli sql object list --conn {} {} --fields id,kind",
                    self.conn,
                    unknown.name.as_deref().unwrap_or("PATTERN")
                ))
                .into(),
            Err(error) => error,
        })
    }
}

/// Every line of every cell in the first column: a plan's text.
fn lines(ran: &Ran) -> Vec<String> {
    ran.sets
        .iter()
        .flat_map(|set| &set.rows)
        .flat_map(|row| text(row, 0).lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

/// Work on one connection, as an op: a batch, a bench, a catalog read. The
/// connection (and any `password_cmd`) opens inside `perform`, so a refusal
/// or `--dry-run` happens before anything connects.
pub struct OnConnection<'a, F> {
    pub spec: &'a Connection,
    pub client_dir: Option<&'a Path>,
    /// The command, as a DBA sees an Oracle session's action: `sql-query-run`.
    pub action: &'static str,
    pub deadline: Instant,
    /// What `--dry-run` prints.
    pub plan: Value,
    pub writes: bool,
    pub work: F,
}

impl<T, F: FnOnce(&mut Session) -> Result<T>> Op for OnConnection<'_, F> {
    type Output = T;

    fn plan(&self) -> Value {
        self.plan.clone()
    }

    fn writes(&self) -> bool {
        self.writes
    }

    fn perform(self, ctx: &Ctx) -> Result<T> {
        self.spec.enter(ctx);
        let config_dir: Option<PathBuf> = match self.spec.kind {
            Kind::Oracle => oracle::config_dir(ctx, self.client_dir),
            Kind::Mssql | Kind::Postgres => None,
        };
        let open = Open {
            client_dir: self.client_dir,
            config_dir: config_dir.as_deref(),
            action: self.action,
            read_only: ctx.read_only()?,
        };
        let mut session = Session::sign_in(self.spec, ctx, &open, self.deadline)?;
        (self.work)(&mut session)
    }
}

/// The server refused the login itself: SQL Server error 18456, Oracle
/// ORA-01017, Postgres 28P01 (or 28000 from LDAP, PAM or RADIUS). The
/// drivers make it exit 3 and keep the server's words, which is what tells
/// it from the other exit 3 an open can be (no Oracle client).
fn refused_login(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<Failure>().is_some_and(|failure| {
            failure.exit == agent_cli_core::Exit::Setup
                && [
                    "(error 18456)",
                    "ORA-01017",
                    "(SQLSTATE 28P01)",
                    "(SQLSTATE 28000)",
                ]
                .iter()
                .any(|code| failure.message.contains(code))
        })
    })
}

/// Exit 124 for a statement still running at the deadline.
pub fn timed_out() -> anyhow::Error {
    Failure::timed_out(
        "the statement was still running at the --timeout deadline and was cancelled",
    )
    .hint("run it again with a larger --timeout, or narrow it (a where clause, --max-rows)")
    .into()
}

/// Exit 124 for a statement Oracle did not let go of after the deadline
/// and a second break: it may still be running there, as session `id`
/// (`SID,SERIAL#`, or the SID alone when `v$session` is not readable).
pub fn not_cancelled(conn: &str, id: Option<&str>) -> anyhow::Error {
    let (session, hint) = match id {
        Some(id) if id.contains(',') => (
            format!(" as session {id}"),
            format!(
                "agent-cli sql session cancel --conn {conn} {id} --yes  (it needs ALTER SYSTEM, \
                 else a DBA runs it); if breaks never land on this network, set disable_oob = \
                 true on the connection"
            ),
        ),
        Some(sid) => (
            format!(" as SID {sid}"),
            format!(
                "a DBA cancels SID {sid} (alter system cancel sql 'SID,SERIAL#', the serial# is \
                 in v$session); if breaks never land on this network, set disable_oob = true \
                 on the {conn} connection"
            ),
        ),
        None => (
            String::new(),
            "if breaks never land on this network, set disable_oob = true on the connection"
                .to_owned(),
        ),
    };
    Failure::timed_out(format!(
        "{NOT_CANCELLED}: the server did not confirm the break, so it may still be running \
         there{session}"
    ))
    .hint(hint)
    .into()
}

/// How [`not_cancelled`] begins, so a write's timeout keeps what it says.
const NOT_CANCELLED: &str = "the statement was still running at the --timeout deadline";

/// True when `error` is [`not_cancelled`]: it already says the server may
/// have done the work, and as which session.
pub fn is_not_cancelled(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<Failure>().is_some_and(|failure| {
            failure.message.starts_with(NOT_CANCELLED)
                && failure.message.contains("did not confirm")
        })
    })
}

/// Exit 124 for a write still running at the deadline. The cancel can come
/// too late: SQL Server commits each statement of a batch as it ends, and
/// Oracle finishes PL/SQL that ignores the break. So look before rerunning.
pub fn write_timed_out() -> anyhow::Error {
    Failure::timed_out(
        "the write was still running at the --timeout deadline: it was told to stop, but the \
         server may already have done part or all of it",
    )
    .hint(
        "check what it changed (a select on the rows it writes) before running any of it again \
         with a larger --timeout",
    )
    .into()
}

/// True when `error` is the deadline running out.
pub fn is_timeout(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<Failure>()
            .is_some_and(|failure| failure.exit == agent_cli_core::Exit::TimedOut)
    })
}

/// Runs `work` on a thread of its own and waits for it until `deadline`.
/// For a driver that can block where no cancel reaches (Oracle asleep in
/// PL/SQL, or on a network that stopped): the deadline holds anyway, and the
/// thread is left to the process exit.
pub fn bounded<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(work());
    });
    match result.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(value) => Ok(value),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(timed_out()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(anyhow::anyhow!(
            "the database driver stopped without an answer"
        )),
    }
}

/// Integers a JavaScript reader holds exactly; past 2^53 it would round.
const EXACT: u64 = 1 << 53;

/// A number, or its digits as a string past 2^53.
pub fn int(value: i64) -> Value {
    if value.unsigned_abs() <= EXACT {
        Value::from(value)
    } else {
        Value::String(value.to_string())
    }
}

/// A decimal's exact text as a string, scale and all, so no reader rounds it
/// or drops its trailing zeros. The one exception, kept from sql-bench: a
/// whole number within 2^53, written canonically (`42`, not `+42` or
/// `042`), is a number, because it is one (Oracle's `count(*)`, a `NUMBER`
/// id).
pub fn decimal(text: String) -> Value {
    match text.parse::<i64>() {
        Ok(whole) if whole.unsigned_abs() <= EXACT && whole.to_string() == text => {
            Value::from(whole)
        }
        _ => Value::String(text),
    }
}

/// JSON has no NaN or infinity; null is the one thing left.
pub fn float(value: f64) -> Value {
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

pub fn bytes(bytes: &[u8]) -> Value {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(2 + bytes.len() * 2);
    text.push_str("0x");
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    Value::String(text)
}

/// An `f32` as the `f64` that prints the same: `real` 0.1 is 0.1, not
/// 0.10000000149011612.
pub fn widen(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
}

/// A cell as text, for the catalog: strings as they are, numbers written out.
pub fn text(row: &[Value], index: usize) -> String {
    match row.get(index) {
        Some(Value::String(text)) => text.clone(),
        None | Some(Value::Null) => String::new(),
        Some(other) => other.to_string(),
    }
}

/// A cell that may be NULL, as text.
pub fn maybe(row: &[Value], index: usize) -> Option<String> {
    match row.get(index) {
        None | Some(Value::Null) => None,
        Some(_) => Some(text(row, index)),
    }
}

/// A cell as a whole number, 0 when it is not one.
pub fn whole(row: &[Value], index: usize) -> i64 {
    text(row, index).parse().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_value_becomes_the_json_a_reader_cannot_misread() {
        assert_eq!(int(42), json!(42));
        assert_eq!(int(-(1 << 53)), json!(-9_007_199_254_740_992_i64));
        assert_eq!(int(i64::MAX), json!("9223372036854775807"));
        assert_eq!(decimal("10.2500".into()), json!("10.2500"), "scale kept");
        assert_eq!(
            decimal("42".into()),
            json!(42),
            "a whole decimal is a number"
        );
        assert_eq!(decimal("-7".into()), json!(-7));
        for text in ["+5", "007", "-0", "9007199254740993", "1e3"] {
            assert_eq!(decimal(text.into()), json!(text), "{text} stays text");
        }
        assert_eq!(float(1.25), json!(1.25));
        assert_eq!(float(f64::NAN), Value::Null);
        assert_eq!(float(f64::INFINITY), Value::Null);
        assert_eq!(float(widen(0.1)), json!(0.1));
        assert_eq!(bytes(&[0, 15, 255]), json!("0x000fff"));
        assert_eq!(bytes(&[]), json!("0x"));
    }

    #[test]
    fn the_catalog_reads_cells_as_text_and_numbers() {
        let row = vec![json!("dbo"), json!(200), Value::Null, json!("12")];
        assert_eq!(text(&row, 0), "dbo");
        assert_eq!(text(&row, 1), "200");
        assert_eq!((text(&row, 2), maybe(&row, 2)), (String::new(), None));
        assert_eq!(
            (whole(&row, 1), whole(&row, 3), whole(&row, 9)),
            (200, 12, 0)
        );
    }

    #[test]
    fn an_unknown_object_names_the_last_thing_the_server_quoted() {
        assert_eq!(
            UnknownObject::quoted("Invalid object name 'bench.nope'.").as_deref(),
            Some("nope")
        );
        assert_eq!(
            UnknownObject::quoted(r#"ORA-00942: table or view "BENCH"."NOPE" does not exist"#)
                .as_deref(),
            Some("NOPE")
        );
        assert_eq!(
            UnknownObject::quoted("ORA-00942: table or view does not exist"),
            None
        );
    }

    #[test]
    fn only_a_refused_login_is_worth_a_new_password() {
        let setup = |message: &str| anyhow::Error::from(Failure::setup(message.to_owned()));
        assert!(refused_login(&setup(
            "cannot connect to db:1433: Login failed for user 'app'. (error 18456)"
        )));
        assert!(refused_login(&setup(
            "cannot connect to db:1521/FREEPDB1: ORA-01017: invalid credential or not authorized"
        )));
        assert!(refused_login(
            &setup("ORA-01017: invalid username/password").context("connection \"ora\"")
        ));
        assert!(refused_login(&setup(
            "cannot connect to db:5432/orders: password authentication failed for user \"app\" (SQLSTATE 28P01)"
        )));
        assert!(refused_login(&setup(
            "cannot connect to db:5432/orders: LDAP authentication failed for user \"app\" (SQLSTATE 28000)"
        )));
        assert!(!refused_login(&setup("Oracle client library not found")));
        assert!(!refused_login(&anyhow::Error::from(Failure::new(
            agent_cli_core::Exit::Failed,
            "cannot connect to db:1433: Connection refused (os error 111)"
        ))));
        assert!(!refused_login(&anyhow::anyhow!(
            "ORA-01017 quoted in a query"
        )));
    }

    #[test]
    fn bounded_work_gives_up_at_the_deadline() {
        let started = Instant::now();
        let error = bounded(started + Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(5));
        })
        .unwrap_err();
        assert!(is_timeout(&error));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            bounded(Instant::now() + Duration::from_secs(5), || 7).unwrap(),
            7
        );
    }
}
