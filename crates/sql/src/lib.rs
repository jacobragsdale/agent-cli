//! The sql domain: queries, objects and schemas on SQL Server, Oracle and
//! Postgres, ported from sql-bench. JSON out, as every agent-cli command.
//!
//! The only crate with tokio (for tiberius and tokio-postgres) and a C build
//! (ODPI-C, which loads Oracle's Instant Client at run time, so nothing else
//! needs it).

mod catalog;
mod config;
mod connection;
mod db;
mod doctor;
mod mssql;
mod object;
mod oracle;
mod postgres;
mod query;
mod schema;
mod session;
mod split;
#[cfg(test)]
mod testing;

use agent_cli_core::Domain;

pub const DOMAIN: Domain = Domain {
    name: "sql",
    summary: "SQL Server/Oracle/Postgres",
    commands: &[
        query::run::QUERY_RUN,
        query::bench::QUERY_BENCH,
        query::explain::QUERY_EXPLAIN,
        object::list::OBJECT_LIST,
        object::get::OBJECT_GET,
        object::diff::OBJECT_DIFF,
        schema::list::SCHEMA_LIST,
        schema::diff::SCHEMA_DIFF,
        connection::list::CONNECTION_LIST,
        session::list::SESSION_LIST,
        session::cancel::SESSION_CANCEL,
    ],
    synonyms: &[
        ("table", &["object"]),
        ("tables", &["object"]),
        ("view", &["object"]),
        ("proc", &["object"]),
        ("procedure", &["object"]),
        ("stored procedure", &["object"]),
        ("function", &["object"]),
        ("package", &["object"]),
        ("sequence", &["object"]),
        ("database", &["sql"]),
        ("oracle", &["sql"]),
        ("pg", &["sql"]),
        ("psql", &["sql"]),
        ("postgres", &["sql"]),
        ("postgresql", &["sql"]),
        ("materialized view", &["object"]),
        ("synapse", &["sql"]),
        ("db", &["sql"]),
        ("statement", &["query"]),
        ("owner", &["schema"]),
        ("server", &["connection"]),
    ],
    status: doctor::status,
    doctor: doctor::doctor,
};

#[cfg(test)]
mod tests {
    use agent_cli_core::{check_layout, check_registry};

    use super::*;

    #[test]
    fn the_registry_keeps_every_rule() {
        assert_eq!(check_registry(&[DOMAIN]), Vec::<String>::new());
        assert_eq!(check_layout(&[DOMAIN]), Vec::<String>::new());
    }
}
