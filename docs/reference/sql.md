# sql — SQL Server/Oracle/Postgres (11 commands)

| Command | Effect | Summary |
|---|---|---|
| [`sql query run`](#sql-query-run) | read or write | Run SQL on a connection and return every result set as JSON |
| [`sql query bench`](#sql-query-bench) | read or write | Time a query over several runs: connect, first row and total latency |
| [`sql query explain`](#sql-query-explain) | read | Show the plan a database picks for a statement, leaving its data untouched |
| [`sql object list`](#sql-object-list) | read | List tables and views, procedures, functions, packages and sequences |
| [`sql object get`](#sql-object-get) | read | Show a view, procedure, function or package's source, or a table's columns |
| [`sql object diff`](#sql-object-diff) | read | Compare a table or procedure in two databases: columns, keys, indexes, source |
| [`sql schema list`](#sql-schema-list) | read | List the schemas (owners) of a database |
| [`sql schema diff`](#sql-schema-diff) | read | Compare two schemas: objects on one side only, columns, keys, indexes, source |
| [`sql connection list`](#sql-connection-list) | read | List the configured database connections (never their passwords) |
| [`sql session list`](#sql-session-list) | read | List your own sessions on a database and what each one is running |
| [`sql session cancel`](#sql-session-cancel) | destructive | Cancel the statement one of your own database sessions left on the server |

### sql query run

```text
agent-cli sql query run — Run SQL on a connection and return every result set as JSON
  <sql> str        The SQL, or - to read it from stdin. SQL Server splits at GO lines, Oracle at ; and / lines, Postgres at ;
  --conn str       Connection name from `sql connection list`; defaults to the only one
  --max-rows int   Keep at most this many rows of each result set (default 1000)
  --sql-file path  The SQL from a file
Returns: {results[{columns[],types[],rows[],rows_affected,truncated}],elapsed_ms}
Read or write, decided by the input: a write honours --dry-run and may need --yes. Globals: --fields --raw --timeout (default 30s) --output
e.g. agent-cli sql query run --conn local-mssql 'select top 5 id, name from bench.customers'
```

### sql query bench

```text
agent-cli sql query bench — Time a query over several runs: connect, first row and total latency
  <sql> str        The SQL, or - to read it from stdin
  --conn str       Connection name from `sql connection list`; defaults to the only one
  --runs int       How many times to run it on one connection (a busy server pays for each one) (default 5)
  --max-rows int   Keep at most this many rows of each result set, ending the read there: five runs of a whole big table are five full scans (default 1000)
  --sql-file path  The SQL from a file
Returns: {runs,requested,rows,phases[{phase,min_ms,p50_ms,p95_ms,max_ms}]}
Read or write, decided by the input: a write honours --dry-run and may need --yes. Globals: --fields --raw --timeout --output
e.g. agent-cli sql query bench --conn local-mssql --runs 5 'select count(*) from bench.orders'
```

### sql query explain

```text
agent-cli sql query explain — Show the plan a database picks for a statement, leaving its data untouched
  <sql> str        One statement (one batch on SQL Server) without EXPLAIN, or - to read it from stdin
  --conn str       Connection name from `sql connection list`; defaults to the only one
  --sql-file path  The statement from a file
Returns: {conn,plan[],elapsed_ms}
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli sql query explain --conn local-mssql 'select * from bench.orders where customer_id = 7'
```

### sql object list

```text
agent-cli sql object list — List tables and views, procedures, functions, packages and sequences
  <pattern> str                 Only names containing this, any case
  --conn str                    Connection name from `sql connection list`; defaults to the only one
  --schema str                  Only this schema (owner on Oracle)
  --kind table|view|procedure|function|package|sequence  Only this kind
  --limit int                   (default 50)
Returns: [{id,schema,kind,name,modified}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli sql object list --conn local-mssql customer --kind table --fields schema,name
```

### sql object get

```text
agent-cli sql object get — Show a view, procedure, function or package's source, or a table's columns
 *<object> str  [CONN:]schema.name, as a diff prints its sides; either part may be quoted as [x] or "x"
  --conn str    Connection name from `sql connection list`; defaults to the only one
Returns: {kind,schema,name,text,columns[{name,type,nullable,pk}],ddl}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli sql object get --conn local-mssql bench.customers --fields kind,columns,ddl
```

### sql object diff

```text
agent-cli sql object diff — Compare a table or procedure in two databases: columns, keys, indexes, source
 *<left> str      One side: [CONN:]schema.name (qa:dbo.orders); no prefix is --conn's
 *<right> str     The other side, as left
  --conn str      Connection name from `sql connection list`; defaults to the only one
  --as str[]      Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]  Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all           Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int     Most differences to print (default 50)
  --exact         Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli sql object diff qa:dbo.orders prod:dbo.orders
```

### sql schema list

```text
agent-cli sql schema list — List the schemas (owners) of a database
  --conn str   Connection name from `sql connection list`; defaults to the only one
  --limit int  (default 50)
Returns: [str]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli sql schema list --conn local-mssql
```

### sql schema diff

```text
agent-cli sql schema diff — Compare two schemas: objects on one side only, columns, keys, indexes, source
 *<left> str      One side: [CONN:]SCHEMA (qa:dbo); no prefix is --conn's
 *<right> str     The other side, as left
  --conn str      Connection name from `sql connection list`; defaults to the only one
  --as str[]      Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]  Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all           Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int     Most differences to print (default 50)
  --exact         Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli sql schema diff qa:dbo prod:dbo
```

### sql connection list

```text
agent-cli sql connection list — List the configured database connections (never their passwords)
Returns: [{name,kind,host,port,database,service,sid,user,auth}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli sql connection list --fields name,kind,host,database,service
```

### sql session list

```text
agent-cli sql session list — List your own sessions on a database and what each one is running
  --conn str   Connection name from `sql connection list`; defaults to the only one
  --limit int  Most rows to return (default 50)
Returns: [{id,current,status,program,seconds,statement}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli sql session list --conn local-mssql --fields id,status,seconds,statement
```

### sql session cancel

```text
agent-cli sql session cancel — Cancel the statement one of your own database sessions left on the server
 *<id> str    The session's id as `sql session list` prints it: Oracle's SID,SERIAL#, SQL Server's session id, Postgres's pid
  --conn str  Connection name from `sql connection list`; defaults to the only one
Returns: {id,conn,sent}
Destructive: needs --yes; --dry-run shows the change without making it. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli sql session cancel --conn local-mssql 57 --yes
```
