//! `sql session list` and `cancel`: the login's own sessions on a server, as
//! each server shows them to a login with no grants beyond its own.

pub(crate) mod cancel;
pub(crate) mod list;

use agent_cli_core::Failure;
use anyhow::Result;

use crate::config::Kind;

/// The login's sessions, a row each: id, this one (1 or 0), status,
/// program, seconds in that status, statement. Oracle needs `v$session`
/// (SELECT_CATALOG_ROLE or a grant); SQL Server and Postgres show every
/// login its own.
fn sessions_sql(kind: Kind) -> &'static str {
    match kind {
        Kind::Oracle => {
            "select s.sid || ',' || s.serial#, \
             case when s.sid = sys_context('USERENV', 'SID') then 1 else 0 end, \
             lower(s.status), s.program, s.last_call_et, s.sql_id \
             from v$session s where s.username = user and s.type = 'USER' order by s.sid"
        }
        Kind::Mssql => {
            "select cast(s.session_id as varchar(10)), \
             case when s.session_id = @@spid then 1 else 0 end, \
             lower(coalesce(r.status, s.status)), s.program_name, \
             datediff(second, coalesce(r.start_time, s.last_request_end_time, s.login_time), \
             getdate()), lower(r.command) \
             from sys.dm_exec_sessions s \
             left join sys.dm_exec_requests r on r.session_id = s.session_id \
             where s.is_user_process = 1 and s.login_name = suser_sname() \
             order by s.session_id"
        }
        Kind::Postgres => {
            "select pid::text, (pid = pg_backend_pid())::int, state, application_name, \
             extract(epoch from now() - coalesce(state_change, backend_start))::bigint, \
             left(query, 200) \
             from pg_stat_activity \
             where usename = current_user and backend_type = 'client backend' order by pid"
        }
    }
}

/// A session id as the server takes it: Oracle's `SID,SERIAL#` (spaces
/// dropped), else a whole number. Only digits pass, so it is safe to put in
/// the statement that cancels it.
fn parse_id(kind: Kind, id: &str, conn: &str) -> Result<String> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let parts: Vec<&str> = id.split(',').map(str::trim).collect();
    let fits = match (kind, parts.as_slice()) {
        (Kind::Oracle, [sid, serial]) => digits(sid) && digits(serial),
        (Kind::Mssql | Kind::Postgres, [number]) => digits(number),
        _ => false,
    };
    if !fits {
        let shape = match kind {
            Kind::Oracle => "SID,SERIAL# (`123,4567`)",
            Kind::Mssql => "a session id (`57`)",
            Kind::Postgres => "a backend pid (`4242`)",
        };
        return Err(Failure::usage(format!("{id:?} is not {shape}"))
            .hint(format!("agent-cli sql session list --conn {conn}"))
            .into());
    }
    Ok(parts.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_digits_in_the_servers_own_shape() {
        assert_eq!(
            parse_id(Kind::Oracle, "123, 4567", "o").unwrap(),
            "123,4567"
        );
        assert_eq!(parse_id(Kind::Mssql, "57", "m").unwrap(), "57");
        assert_eq!(parse_id(Kind::Postgres, " 4242 ", "p").unwrap(), "4242");
        for (kind, id) in [
            (Kind::Oracle, "123"),
            (Kind::Oracle, "123,x"),
            (Kind::Mssql, "57,1"),
            (Kind::Mssql, "57; drop table t"),
            (Kind::Postgres, ""),
            (Kind::Postgres, "-1"),
        ] {
            let error = parse_id(kind, id, "c").unwrap_err();
            assert!(
                format!("{error:#}").contains("is not"),
                "{kind:?} {id}: {error:#}"
            );
        }
    }
}
