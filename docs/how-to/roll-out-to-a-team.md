# How to roll out agent-cli to a team

This guide takes the repository to a team whose members install agent-cli
with one command and get every service the team uses, shared database logins
included, with no setup of their own beyond signing in. It assumes Ubuntu
under WSL on every machine, an Azure DevOps organization with a self-hosted
Linux agent pool that runs Docker, an [Artifact Keeper](https://artifactkeeper.com)
server, and a Key Vault of its own for the few logins the team shares.

Throughout, `contoso`, `keeper.contoso.example` and the like are
placeholders: the fork is where the real names go.

## 1. Fork the repository and fill in team.toml

Import the repository into the team's Azure DevOps project as a new
repository (Repos, Import repository), so the fork has no link back to the
public one. Everything below happens in the fork. A fork that already exists
takes the public repository's later changes as `PORTING.md` says, which also
walks the whole move for an agent to follow.

`team/team.toml` is the config every teammate gets. Replace each placeholder
with the team's real names: the `[core] releases` URL, the ADO organization
and projects, the Confluence address, the subscriptions, vaults and
registries, one `[[k8s.scope]]` per cluster, one `[[sql.connection]]` per
database, and the Redis, Airflow and Control-M instances.

- **Each person signs in as themselves** wherever a service takes an Azure
  login: Azure itself, Azure DevOps (leave `pat_kv` out of `[ado]`, so `@me`,
  comments and votes are the person's), Azure Database for PostgreSQL and
  Synapse with `auth = "az"`, and Azure Cache for Redis with `auth = "az"`
  and a read-only data access policy for the team's group, rather than the
  cache's access key, which can write and is everyone's.
- **Shared logins** are what cannot be personal: a database reader, a
  service account's keys. They go in Key Vault, one secret per credential,
  and never in anyone's file. `[core] vault` names the vault, and
  `password_kv = true` (or `token_kv`, `api_key_kv` …) on an entry reads the
  secret named for it, `agentcli-SECTION-ENTRY-KEY`; `agent-cli config`
  prints each name. `scripts/vault-put.sh VAULT/SECRET ENV` puts a value
  there from stdin.
- **A vault for agent-cli alone.** Make `[core] vault` a vault of its own,
  such as `kv-agentcli-shared`, not an application's dev vault: the apps and
  pipelines that read that vault would see every login, and Key Vault
  Secrets User on it would grant a teammate the apps' secrets too. Keep only
  read-only and dev logins there, grant the team's group Key Vault Secrets
  User on it and nothing else, and put a prod credential that must be shared
  in a prod vault of its own, named whole: `password_kv = "VAULT/SECRET"`.
  The same vault can hold `team.toml` itself as the secret
  `agentcli-team-config`, so a teammate starts from the vault's name alone
  (`agent-cli init --vault kv-agentcli-shared`, section 5).
- **Policy per environment.** Dev and QA entries get `policy = "allow"`;
  prod clusters, Airflow, Control-M and `[kv]` get `policy = "confirm"`: a
  change prints its plan and waits for a person's yes, which the agent then
  passes as `--confirm-prod`. Prod databases get `policy = "read_only"`,
  which refuses every write before it is sent, and logins that can only read
  as well: on SQL Server the login is the only guard, since it has no
  read-only session. The escape hatches (`k8s kubectl run`,
  `arm rest run`) classify each call and meet the same policy.
- **Oracle** connections use the Instant Client that `install.sh` installs;
  keep `[sql] oracle_client_dir` as it is.

Check it with the binary built from the fork:

```sh
cargo build --release -p agent-cli
AGENT_CLI_CONFIG=team/team.toml target/release/agent-cli config
AGENT_CLI_CONFIG=team/team.toml target/release/agent-cli doctor
```

Every section should read back as you wrote it; doctor's failures there are
the credentials, which come with your own install. Install first yourself
(section 5), run doctor and each domain's reads as yourself, and fix what
breaks before anyone else installs.

## 2. Make a home for releases in Artifact Keeper

In Artifact Keeper, as an administrator:

1. Create a generic repository with the key `agent-cli`, local, with
   visibility `public`, so teammates download without signing in.
2. Create an API token for the pipeline (your profile, API tokens) with the
   `read:artifacts`, `write:artifacts` and `delete:artifacts` scopes:
   republishing `latest/` deletes the old files first, since Keeper never
   overwrites one.

The repository's download URL is what `[core] releases` in `team.toml` holds:
`https://keeper.contoso.example/api/v1/repositories/agent-cli/download`.

Where Oracle's download site is blocked, mirror the pinned Instant Client zip
(the URL is `ORACLE_ZIP_URL` in `scripts/install.sh`) once, unchanged, as
`oracle/instantclient-basiclite.zip` in the same repository: `install.sh`
tries it before Oracle's site, and checks its sha256 either way.

```sh
curl -fsSLO "$(sed -n 's/^ORACLE_ZIP_URL=//p' scripts/install.sh)"
curl -fsS -H @<(printf 'authorization: Bearer %s\n' "$KEEPER_TOKEN") -T instantclient-basiclite-linux.x64-*.zip \
  https://keeper.contoso.example/api/v1/repositories/agent-cli/artifacts/oracle/instantclient-basiclite.zip
```

Keeper limits downloads to 30 a minute per client address. If the team
reaches it through one NAT or proxy and installs fail with HTTP 429, ask its
administrator to raise `RATE_LIMIT_PRESIGN_PER_MIN`.

## 3. Set up the pipeline

`azure-pipelines.yml` runs CI's five checks on every push to main, and on a
`v*` tag also builds the release and uploads it, every step inside the image
`ci/Dockerfile` builds (Ubuntu 22.04, so the binary runs on 22.04 and every
newer Ubuntu).

1. In `azure-pipelines.yml`, set `pool: name:` to the self-hosted pool. Its
   agents need Docker, and the user the agent runs as must be able to run it.
2. In Pipelines, Library, create a variable group named as in the file
   (`contoso-agent-cli-release`) holding `KEEPER_URL`
   (`https://keeper.contoso.example`) and `KEEPER_TOKEN` (the token above,
   marked secret), and give the pipeline permission to use it.
3. Create the pipeline from the existing `azure-pipelines.yml` and run it on
   main.

The first run downloads the crates the workspace uses from crates.io. If the
agents cannot reach it, point cargo at a crates.io proxy repository in
Artifact Keeper, or commit the sources with `cargo vendor`. The cargo
registry and `target/` stay in the agent's pipeline workspace between runs.

## 4. Cut a release

Set `version` under `[workspace.package]` in `Cargo.toml`, commit it to main,
then tag that commit with the same version and push the tag:

```sh
git tag v0.2.0
git push origin v0.2.0
```

The release stage refuses a tag that is not `v` and the workspace version.
It uploads this layout to the repository, the versioned files first and
`latest/VERSION` last:

| Path | What it is |
|---|---|
| `0.2.0/agent-cli-x86_64-linux.tar.gz` | the binary, alone in the archive |
| `0.2.0/agent-cli-x86_64-linux.tar.gz.sha256` | its checksum, as `sha256sum` prints it |
| `0.2.0/team.toml` | `team/team.toml` as it was at the tag |
| `0.2.0/install.sh` | `scripts/install.sh`, defaulting to `[core] releases` |
| `latest/…` | the same four files |
| `latest/VERSION` | `0.2.0`, which `install.sh` and `doctor` read |

A change to `team.toml` alone is also a release: bump the version and tag.

To release without the pipeline, build in the CI image (as yourself, so
`target/` stays yours) and upload from anywhere:

```sh
docker build -t agent-cli-ci ci
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/src" -w /src -e HOME=/tmp -e CARGO_HOME=/src/target/cargo agent-cli-ci scripts/release-build.sh v0.2.0
KEEPER_URL=https://keeper.contoso.example KEEPER_TOKEN=... scripts/release-upload.sh target/dist
```

## 5. What a teammate runs

Send each teammate one line:

```sh
curl -fsSL https://keeper.contoso.example/api/v1/repositories/agent-cli/download/latest/install.sh | bash
```

`install.sh` needs no sudo for agent-cli itself, and installs it first: the
binary in `~/.local/bin`, the team's config in
`~/.config/agent-cli/team.toml`, and a `config.toml` of their own that
includes it (on the first run it adds `[core] include` to one that exists,
keeping the old file as `config.toml.bak`). It puts `~/.local/bin` on PATH in
`~/.profile`, `~/.bashrc` and `~/.zshrc`, prints the `export` for the
terminal it ran in, and names any other `agent-cli` on PATH, such as a
`cargo install` in `~/.cargo/bin`. Then, unless `AGENT_CLI_NO_ORACLE=1`, it
installs Oracle Instant Client under `~/.local/opt/oracle` (sudo only for
unzip, patchelf and libaio, keeping `HTTPS_PROXY`; a failure there is a
warning, since only Oracle connections need it) and writes
`~/.config/agent-cli/oracle/sqlnet.ora`. Last it runs `agent-cli init`.

`agent-cli init` is the rest of setting up a machine, in the order each step
needs the one before it, one row per step and a summary of what to fix:

1. **The network**: the proxy, and whether TLS is intercepted. Behind an
   intercepting proxy, `az` (Python, with its own certificate bundle) fails
   until `REQUESTS_CA_BUNDLE` names the system store that holds the proxy's
   CA; init says the line to add. Then `az`, `kubectl` and `kubelogin`.
2. **The Azure sign-in**: `az account show`, and when nobody is signed in,
   `az login` (`az login --use-device-code` on WSL) at the terminal.
3. **The config**: with `--team-config PATH|URL`, or `--vault VAULT` on a
   machine with no `team.toml` yet (the secret `agentcli-team-config`), the
   team's file; `[core] include` in the person's own; then the shared logins
   read from Key Vault into RAM. A login the person's role cannot read is a
   warning, not a failure.
4. **The clusters**: each `[[k8s.scope]]` context missing from the kubeconfig
   is fetched with `agent-cli aks cluster connect NAME`, and one whose
   kubelogin would ask for a device code is converted to the az login
   (`--skip-aks` leaves them).
5. **The agents** (`--install-agent-rules`): the one line below appended to
   `~/.agents/AGENTS.md`, and to pi's and OpenCode's global rules when they
   are installed, once; for Cursor and Copilot it says where to paste it.
6. **doctor**, every domain at once, one green, yellow or red row each.

Run again, it changes nothing that is already done, so a teammate reruns it
after any fix its summary named:

```sh
agent-cli init
agent-cli init --install-agent-rules
```

Without `install.sh` (a machine with the binary already), one vault name is
enough when the vault holds `agentcli-team-config`:

```sh
agent-cli init --vault kv-agentcli-shared
```

Nobody adds credentials: each person signs in as themselves, and the shared
logins come from Key Vault. A person who needs a credential of their own
sets it in `~/.config/agent-cli/config.toml`, where an entry with the same
name changes only the keys it sets, and a credential replaces the team's:

```toml
[ado]
pat_env = "MY_ADO_PAT"
```

The line `init --install-agent-rules` adds names no services, since the
binary says what is configured:

> agent-cli is installed: it reaches the team's work services (Azure DevOps,
> Azure, Kubernetes, SQL and more); run `agent-cli` to see what is
> configured, then `agent-cli search WORDS`.

## 6. Updates

Running `install.sh` again updates the binary and replaces `team.toml`; it
leaves `config.toml` alone. `agent-cli doctor` reads `latest/VERSION` and
says when a newer release is out (`0.3.0 is out; rerun install.sh`). To
install a given release instead of the latest, name it:

```sh
curl -fsSL https://keeper.contoso.example/api/v1/repositories/agent-cli/download/latest/install.sh | AGENT_CLI_VERSION=0.2.0 bash
```

The Instant Client is downloaded again only when `install.sh` pins a new
one, from the mirror in section 2 when it is there, else Oracle's site;
`AGENT_CLI_ORACLE_ZIP_URL` names another copy of the same zip, and
`AGENT_CLI_NO_ORACLE=1` skips it.

## 7. Rotate a shared login

Set the new password on the database, then store it as a new version of its
Key Vault secret (`agent-cli config` prints its name):

```sh
pass show db/reporting | agent-cli kv secret update kv-agentcli-shared/agentcli-sql-reporting-prod-password -
```

Nobody else has to do anything: when the kept password
fails to sign in, agent-cli reads the secret again, keeps the new value and
retries once. To refresh every shared login at once:

```sh
agent-cli config pull
```

It prints one row per secret, whether it changed, never the value.

## 8. Collect feedback

agent-cli logs each command it runs on the machine it runs on (the command,
the flag names, the exit code, the time and requests taken; never values) and
sends nothing anywhere. Keep one work item on the team's board for agent-cli
feedback, and ask each teammate to post their week to it every Friday:

```sh
agent-cli usage --since 7d | agent-cli ado workitem comment ID -
```

The summary shows what agents call most, which calls fail and with what
flags, and which are slow: where the next fix goes.

## Rehearse it locally

The whole loop runs on one machine against a throwaway Artifact Keeper.
Build in the CI image as in section 4 (without the tag), then:

```sh
eval "$(scripts/keeper-up.sh)"
scripts/release-upload.sh target/dist
docker run --rm -it --network host -e AGENT_CLI_RELEASES ubuntu:24.04 bash
```

In the container, `apt-get update && apt-get install -y curl`, then
`curl -fsSL "$AGENT_CLI_RELEASES/latest/install.sh" | bash`. Doctor's version
check reads `team.toml`'s placeholder address and says it got no answer;
nothing else depends on it. Stop the server with `scripts/keeper-up.sh down`.
