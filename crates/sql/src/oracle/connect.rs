//! Reaching an Oracle server: the Instant Client, the connect string, and
//! what a DBA sees of the session.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use agent_cli_core::{Ctx, Failure};
use anyhow::Result;
use oracle::{Connection as Driver, InitParams};

use crate::config::Connection;

/// The `sqlnet.ora` agent-cli writes where none is: OCI's diagnostic
/// signal handlers would otherwise take the SIGINT and SIGTERM that stop a
/// statement cleanly.
const SQLNET_ORA: &str = "# Written by agent-cli: OCI leaves signals to the program.\n\
                          DIAG_SIGHANDLER_ENABLED=FALSE\n";

/// The library a client directory holds when it holds one.
const CLIENT_LIBRARY: &str = if cfg!(target_os = "macos") {
    "libclntsh.dylib"
} else if cfg!(windows) {
    "oci.dll"
} else {
    "libclntsh.so"
};

/// The connect string: Easy Connect for a service, a descriptor for a SID
/// (Easy Connect has no way to name one). Both ask the server to probe a
/// dead client (`expire_time`, minutes) and the client for TCP keepalive
/// (`enable=broken`), so a dropped network ends the session on both sides;
/// `disable_oob` sends a break in band, for networks that drop urgent data.
pub(super) fn connect_string(spec: &Connection, seconds: u64) -> String {
    let host = spec.host.trim_start_matches('[').trim_end_matches(']');
    if let Some(sid) = &spec.sid {
        let oob = if spec.disable_oob {
            "(DISABLE_OOB=ON)"
        } else {
            ""
        };
        return format!(
            "(DESCRIPTION=(CONNECT_TIMEOUT={seconds})(EXPIRE_TIME=1)(ENABLE=BROKEN){oob}\
             (ADDRESS=(PROTOCOL=TCP)(HOST={host})(PORT={}))(CONNECT_DATA=(SID={sid})))",
            spec.port
        );
    }
    // `::1` would read as a host and two ports; Easy Connect brackets it.
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let oob = if spec.disable_oob {
        "&disable_oob=on"
    } else {
        ""
    };
    format!(
        "//{host}:{}/{}?connect_timeout={seconds}&expire_time=1&enable=broken{oob}",
        spec.port,
        spec.service.as_deref().unwrap_or_default()
    )
}

/// `host:port/service`, or `host:port` and the SID, for messages.
pub(super) fn address(spec: &Connection) -> String {
    match &spec.sid {
        Some(sid) => format!("{}:{} (SID {sid})", spec.host, spec.port),
        None => format!(
            "{}:{}/{}",
            spec.host,
            spec.port,
            spec.service.as_deref().unwrap_or_default()
        ),
    }
}

/// Where the client reads its `sqlnet.ora`: `~/.config/agent-cli/oracle`
/// (under `XDG_CONFIG_HOME` when set), which outlives an Instant Client
/// upgrade, made with [`SQLNET_ORA`] when it is missing. `None` leaves the
/// client to its own search where a person configured one: `TNS_ADMIN`, or
/// a `sqlnet.ora` in the client's `network/admin` (encryption settings a
/// server may insist on). And `None` where no client library is, so a
/// machine without Oracle never gets the directory.
pub fn config_dir(ctx: &Ctx, client_dir: Option<&Path>) -> Option<PathBuf> {
    if ctx.env("TNS_ADMIN").is_some() {
        return None;
    }
    if let Some(client) = client_dir
        && (!has_client_library(client) || client.join("network/admin/sqlnet.ora").exists())
    {
        return None;
    }
    let base = match ctx.env("XDG_CONFIG_HOME") {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        _ => PathBuf::from(ctx.env("HOME")?).join(".config"),
    };
    let dir = base.join("agent-cli").join("oracle");
    prepared(&dir).then_some(dir)
}

/// True when `dir` holds the Instant Client library (including versioned
/// `.so.19.1` / `.so.23.1` copies shipped without an unversioned symlink).
fn has_client_library(dir: &Path) -> bool {
    if dir.join(CLIENT_LIBRARY).exists() {
        return true;
    }
    let prefix = format!("{CLIENT_LIBRARY}.");
    std::fs::read_dir(dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
        })
    })
}

/// Whether `dir` holds a `sqlnet.ora`, written now if it did not; one that
/// is there is a person's own and stays as it is.
fn prepared(dir: &Path) -> bool {
    let file = dir.join("sqlnet.ora");
    if file.exists() {
        return true;
    }
    let written = std::fs::create_dir_all(dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)?
            .write_all(SQLNET_ORA.as_bytes())
    });
    written.is_ok() || file.exists()
}

/// ODPI-C loads the client once per process, so the first connection
/// decides where from, and every later one lives with that, failure too.
pub fn init(dir: Option<&Path>, config: Option<&Path>) -> Result<()> {
    static CLIENT: OnceLock<Result<(), String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| load(dir, config))
        .clone()
        .map_err(|message| {
            Failure::setup(message)
                .hint(
                    "set [sql] oracle_client_dir or AGENT_CLI_SQL_ORACLE_CLIENT_DIR to the \
                     Instant Client directory (on Linux it also needs libaio); \
                     `agent-cli config example sql` says more",
                )
                .into()
        })
}

fn load(dir: Option<&Path>, config: Option<&Path>) -> Result<(), String> {
    let mut params = InitParams::new();
    let looked = dir.map_or_else(String::new, |dir| format!(" in {}", dir.display()));
    let no_client = |why: oracle::Error| {
        // ODPI-C's own text names a documentation URL; the quoted part is
        // the loader's reason (a missing libaio, say), which is worth keeping.
        let text = why.to_string();
        let reason = text
            .split('"')
            .nth(1)
            .map_or_else(String::new, |reason| format!(" ({reason})"));
        format!("Oracle client library not found{looked}{reason}")
    };
    if let Some(dir) = dir {
        params.oracle_client_lib_dir(dir).map_err(no_client)?;
    }
    if let Some(config) = config {
        params.oracle_client_config_dir(config).map_err(no_client)?;
    }
    params.init().map_err(no_client)?;
    Ok(())
}

/// Names the session for a DBA's `v$session`: module `agent-cli`, the
/// command as its action, `conn/user` as its client info. The client sends
/// them with the next round trip, so they cost none of their own.
pub(super) fn attribute(driver: &Driver, spec: &Connection, action: &str) {
    let _ = driver.set_module("agent-cli");
    let _ = driver.set_action(cut(action, 32));
    let _ = driver.set_client_info(cut(&format!("{}/{}", spec.name, spec.user), 64));
}

/// At most `bytes` of `text`, on a character boundary: Oracle's limits on
/// what `attribute` sets.
fn cut(text: &str, bytes: usize) -> &str {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The session's SID and, when this login may read `v$session`, its
/// serial#: what a DBA's `alter system cancel sql` (or `sql session
/// cancel`) takes. Any login reads its own SID; a refused `v$session`
/// (ORA-00942) only costs the serial#.
pub(super) fn ident(driver: &Driver) -> Option<(String, Option<String>)> {
    match driver.query_row_as::<(String, String)>(
        "select to_char(sid), to_char(serial#) from v$session \
         where sid = sys_context('USERENV', 'SID')",
        &[],
    ) {
        Ok((sid, serial)) => Some((sid, Some(serial))),
        Err(_) => driver
            .query_row_as::<String>("select sys_context('USERENV', 'SID') from dual", &[])
            .ok()
            .map(|sid| (sid, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Kind;

    fn spec(host: &str) -> Connection {
        Connection {
            name: "ledger".into(),
            kind: Kind::Oracle,
            host: host.into(),
            port: 1521,
            database: None,
            service: Some("LEDGER".into()),
            sid: None,
            disable_oob: false,
            user: "app".into(),
            password: None,
            policy: None,
            az: false,
            trust_cert: false,
            encrypt: true,
        }
    }

    #[test]
    fn the_connect_string_keeps_a_dead_peer_from_holding_the_session() {
        assert_eq!(
            connect_string(&spec("ora.contoso.example"), 10),
            "//ora.contoso.example:1521/LEDGER?connect_timeout=10&expire_time=1&enable=broken"
        );
        let mut inband = spec("::1");
        inband.disable_oob = true;
        assert_eq!(
            connect_string(&inband, 3),
            "//[::1]:1521/LEDGER?connect_timeout=3&expire_time=1&enable=broken&disable_oob=on"
        );
        let mut sid = spec("[::1]");
        sid.service = None;
        sid.sid = Some("LEDGER1".into());
        assert_eq!(
            connect_string(&sid, 10),
            "(DESCRIPTION=(CONNECT_TIMEOUT=10)(EXPIRE_TIME=1)(ENABLE=BROKEN)\
             (ADDRESS=(PROTOCOL=TCP)(HOST=::1)(PORT=1521))(CONNECT_DATA=(SID=LEDGER1)))"
        );
        sid.disable_oob = true;
        assert!(connect_string(&sid, 10).contains("(ENABLE=BROKEN)(DISABLE_OOB=ON)(ADDRESS="));
        assert_eq!(address(&sid), "[::1]:1521 (SID LEDGER1)");
        assert_eq!(address(&spec("h")), "h:1521/LEDGER");
    }

    #[test]
    fn what_a_dba_sees_fits_oracles_limits() {
        assert_eq!(cut("sql-query-run", 32), "sql-query-run");
        assert_eq!(cut("李李李", 7), "李李", "never half a character");
    }

    fn ctx(env: &[(&str, &str)]) -> Ctx {
        let mut setup =
            agent_cli_core::Setup::fake(agent_cli_core::testing::FakeTransport::default());
        for (key, value) in env {
            setup = setup.with_env(key, value);
        }
        agent_cli_core::testing::ctx(setup)
    }

    #[test]
    fn the_client_config_is_made_once_and_never_over_a_persons_own() {
        let home = tempfile::tempdir().unwrap();
        let home_str = home.path().to_str().unwrap();
        let dir = config_dir(&ctx(&[("HOME", home_str)]), None).unwrap();
        assert_eq!(dir, home.path().join(".config/agent-cli/oracle"));
        let written = std::fs::read_to_string(dir.join("sqlnet.ora")).unwrap();
        assert!(
            written.contains("DIAG_SIGHANDLER_ENABLED=FALSE"),
            "{written}"
        );

        std::fs::write(
            dir.join("sqlnet.ora"),
            "SQLNET.ENCRYPTION_CLIENT=REQUIRED\n",
        )
        .unwrap();
        let again = config_dir(&ctx(&[("HOME", home_str)]), None).unwrap();
        assert_eq!(
            std::fs::read_to_string(again.join("sqlnet.ora")).unwrap(),
            "SQLNET.ENCRYPTION_CLIENT=REQUIRED\n",
            "a person's own file stays"
        );

        let xdg = home.path().join("xdg");
        let xdg_str = xdg.to_str().unwrap();
        assert_eq!(
            config_dir(
                &ctx(&[("HOME", home_str), ("XDG_CONFIG_HOME", xdg_str)]),
                None
            ),
            Some(xdg.join("agent-cli/oracle"))
        );
        assert_eq!(
            config_dir(
                &ctx(&[("HOME", home_str), ("TNS_ADMIN", "/etc/oracle")]),
                None
            ),
            None
        );
        assert_eq!(config_dir(&ctx(&[]), None), None, "no home, no directory");

        let client = home.path().join("instantclient");
        std::fs::create_dir_all(client.join("network/admin")).unwrap();
        let fresh = tempfile::tempdir().unwrap();
        let fresh_str = fresh.path().to_str().unwrap();
        assert_eq!(
            config_dir(&ctx(&[("HOME", fresh_str)]), Some(&client)),
            None,
            "no client library there"
        );
        assert!(!fresh.path().join(".config").exists());
        std::fs::write(client.join(CLIENT_LIBRARY), "").unwrap();
        assert!(config_dir(&ctx(&[("HOME", fresh_str)]), Some(&client)).is_some());
        std::fs::write(client.join("network/admin/sqlnet.ora"), "").unwrap();
        assert_eq!(
            config_dir(&ctx(&[("HOME", fresh_str)]), Some(&client)),
            None,
            "the client's own sqlnet.ora is read instead"
        );
    }
}
