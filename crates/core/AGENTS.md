# agent-cli-core: the API a domain uses

`src/lib.rs` re-exports each name below, `anyhow`, `clap`, `schemars`,
`serde_json`.

## Registry
- `command!` makes a `Command` from `fn(&Ctx, Args) -> Result<Row>`
  (inside: `args_of`, `invoke`, `returns_of`).
- `Domain` (name, summary, commands, synonyms, status, doctor); `Effect`:
  Read, Write, Destructive, Reveal, Varies; `Check`: a doctor line,
  `.denied()`: a 403. A `… not set up` status (no checks) hides it.
- `VERBS`, `SHARED_WORDS`, `SYNONYM_FLAGS`, `GLOBAL_FLAGS`, `BUILTINS`:
  for `check_registry`; `check_layout`: `src/<resource>/<verb>.rs`.
- `run`, `run_with`, `command_help`, `Quality`, `quality`.

## Ctx: the door for every effect
- `Ctx`: `read(op)`, `write(effect, op)` (dry run, --yes, policy),
  `note`, `usage_detail`, `env`, `section`,
  `config`, `cache`, `deadline`, `remaining`, `long_text` (`LongText`),
  `save` (`--output`), `session`, `keep_session` (sign-in, RAM); `Op`.
- `Policy`: Allow, Confirm (exit 2 till --confirm-prod), ReadOnly.
  `enter_scope(noun, name, Policy::entry(..)?)` where a domain picks its
  scope; `policy()`, `read_only()`: the entry's, else its section's.
- `Globals`, `Setup` (`state_dir`; `runtime_dir`, RAM: `az` tokens,
  `secrets`), `DEFAULT_TIMEOUT`. `Config` (`include`, `KEY_kv = true`
  from `[core] vault`, `az_profile`); `pick`; `Cache`.

## HTTP and processes
- `Request` (`get`, `query`: a POST that reads, `.json`, `.form`, `.bytes`,
  `.header`, `.secret_header`, `.auth(Mint)`, `.keep_redirect()`,
  `.quota_429()`, `.any_status()`, `.tls(Tls)`), `Response`, `Method`,
  `Body`, `Mint`; `Transport` (test seam), `Https`.
- `Handshake` (an op): a `Peer`, its chain, refusal (`untrusted_hint`);
  `ctx.via(url)`: its `Via` (proxy).
- `host_under(url, suffix)` before a token goes out; `same_origin` under
  `check_base_url`; `percent_encode`, `form_encode`, `base64`, `failure_message`.
- `run_until`, `Output`: a child by the deadline; `on_stop`, `OnStop`.

## Diff
`diff(ctx, &DiffArgs, &Rules, left, right)`: two `Side`s (id, row,
`secrets`) to a `Diff` of `Change`s; `Rules::PLAIN`, `scoped`, `breaking`.

## Errors and secrets
- `Failure`: `usage` 2, `setup` 3, `not_found` 4, `conflict` 5, `timed_out`
  124; `.hint(cmd)`, `.with_data(v)`. `Exit`; `status_of`: HTTP status.
- `Secret` (not Serialize; `expose`), `redact`, `redact_value`, `sensitive_key`.
- `Credential::from_keys(key, value, env, cmd, kv)`, `.resolve(ctx)`,
  `.source()`; `.refresh(ctx)` after a refusal (a new `KEY_kv`).

## Time
`When` (`--since`, `--until`; `.utc()`, `.unix()`), `Span` (a length),
`now` (frozen in fixtures), `utc` (a service's stamp), `utc_time`.

## Testing (`agent_cli_core::testing`)
- `run(DOMAINS, argv, Setup::fake(FakeTransport::answering([Answer::json(&v)])))`
  gives an `Outcome` (`code`, `.json()`); `transport.sent()`: what went.
- `Setup::with_env`, `with_stdin`, `with_config`, `with_state_dir`,
  `with_secrets`, `with_runtime_dir`; `assert_dry_run`, `assert_search_quality`,
  `printed_command_problems`, `non_utc_times`, `next_command`.
