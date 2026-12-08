# The design of agent-cli

agent-cli's reader is a language model working through a shell. It pays for
every byte it reads, cannot see a screen, has two minutes per call, copies
what it is shown, and believes what it is told. Each rule of the interface
trades something a person would want for something that reader needs, and
each was measured: first by the api-cli trials in design.md (no-context
Sonnet and Haiku agents against Gitea, GitHub, weather.gov and a demo
exchange, 2026-09-28), then by this repository's own trial of all eight
domains ([2026-09-30](../trials/2026-09-30.md)).

## One binary, three words

Every command is `agent-cli <domain> <resource> <verb>`, with the verb from a
closed list of 21. An agent that has used `ado run get` can guess `airflow
run get`, and a test refuses a verb that is not on the list, so the same
action never gets two names. One binary, rather than a CLI per service, means
one discovery surface, one set of flag conventions, and one place to fix a
bug for every domain. Commands are static data (`command!` builds each from
the handler's own argument and return types), which is what lets a single
test hold 1,000 of them to the same rules.

## Search first, browsing cheap

The overview lists domains, not commands, and stays under 1 KB however many
commands exist; the first thing it says is to search. In design.md, Haiku
reached for search first, while Sonnet found commands on familiar APIs with
or without it; listings of more than 40 entries print names only, which took
GitHub's largest listing from 19.8 KB to 5 KB. This round showed the same
split: Haiku searched 13 times and Sonnet 8, while Sonnet made 47 help and
listing calls to Haiku's 26.

Search is a small ranker (BM25F over path, summary, keywords, argument names
and return fields, times the squared share of words matched) plus each
domain's synonyms. Its quality is a number, not a feeling: labeled queries in
each crate's `search.toml` gate every change at top-1 80% and top-5 95%.
This round showed why synonyms belong to their domain. ado's "build" meant
`run`, so "why did the build fail" ranked `airflow run get` first; now a
domain's synonyms count only for its own commands.

A ranker always ranks something, so search also says when nothing fits.
Live smoke tests found it confidently sending "helm release list" to `ado
approval list` and "kubectl top pods" to a destructive exec command: a
filler word scored every command, a three-letter prefix made "log" match
"login", and "servicebus" matched "service". Now a query naming a task in
core's `OUTSIDE` list (a product no domain covers), or whose best hit
matched under half the words that name a thing while one of them is unknown
to every command, is answered "No curated command matches", with the
escape hatches (`k8s kubectl run`, `arm rest run`, `http request get`)
and only then the closest guesses, reads first. `crates/cli/search.toml`'s
`[[outside]]` queries must all get that answer, and at most 3% of the
labeled ones may.

A team's binary carries every domain, and a person without a cluster or a
role would otherwise see an agent reach for `k8s` or `entra` first. So
search and the overview leave out domains not set up here and those doctor
last saw refused with a 403, and a search says how many hits it left out
and names `search --all`. Ranking still runs over every domain, so leaving
some out never reorders the rest, and the gate measures all of them.

## JSON, `--fields` and the guard

Output is compact JSON with nulls and empties dropped: minified JSON is 10 to
36% smaller than indented, and field selection matters more than format (in
design.md's count, 50 GitHub issues were 123k tokens with every field and 2.6k
with six). So every command's help ends with its exact `Returns:` shape and an
example that uses `--fields`, and agents in design.md used `--fields` on their
first data call in almost every transcript. The naive arm there pulled 17 MB
of pull requests where the agent-first arm read 7 KB.

The 12 KB guard is the backstop: it cuts the largest list so what prints is
still valid JSON, saves the whole answer (secrets masked) to a file in
`~/.cache/agent-cli/overflow/` that is deleted after a day, and says how to
narrow it. `--fields` does not lift it: `--fields id,description` over a
long list is still 12 KB at most. A terminal gets the same cut, only pretty-printed: agent harnesses often
run commands in a PTY. It cuts structurally because a text cut produced invalid JSON in
design.md's round 2, and Haiku spent 17 calls recovering. This round no call
reached the guard, over about 104 KB of stdout for 187 calls, and bounded
defaults (`--limit 50`, `--tail 200`, rows that are already narrow) did most
of that: Haiku used `--fields` on only 2 of its 81 calls.

A document is the one answer the guard cannot cut, because it is a single
string. `confluence page get` converts a page's storage XHTML to Markdown
locally and cuts it at a line boundary to fit, with the page's outline and a
note naming `--section`, `--line` and `--output FILE`; agent tools that passed
whole pages through the model failed at about 18 KB. AI Search has the same
problem in another shape: a vector field is 1,536 floats, so `aisearch
document list` prints it as `[1536 floats]` and cuts long strings.

## Errors that name the next step

An agent reads the exit code before the message, so the code says what kind
of step comes next: 2 fix the call, 3 set something up, 4 not found, 5
conflict, 124 timed out, 1 anything else. The message says what went wrong in
the service's own words, and a `hint:` names the command to run, which a test
parses against the registry so a hint can never point at a command that does
not exist.

This round showed that a hint has to lead with the likely intent. clap's
"tip: to pass '--log-id' as a value, use '-- --log-id'" sent an agent the
wrong way; now an unknown flag lists the flags the command has. `ado run 8809`
listed `run cancel` first; now the id's `get` leads and reads come before
changes, because a failed lookup is rarely a request to delete something.

## One door for every effect

Every HTTP request, child process and SQL batch goes through `ctx.read` or
`ctx.write`. `write` is the one place `--dry-run` stops before the first
change and a destructive command without `--yes` is refused with the exact
command to re-run. A handler cannot forget a check it never makes, and every
write command's tests prove that nothing that writes reaches the transport
under `--dry-run`. A `policy` in the config is the same door: a team marks
its prod entries in the shared file, and `write` refuses a change there
before anything is sent (`read_only`), or prints its plan and stops until a
person agrees and the agent adds `--confirm-prod` (`confirm`), since `--yes`
is a flag an agent passes by itself. It is a guard against a slip, not against an
agent set on writing, so it is lifted only where a person decides (their own
`config.toml`), never by a flag or an `AGENT_CLI_*` variable, which are what
an agent sets in passing; a credential that can only read is still the guard
an agent cannot lift, and SQL Server, with no read-only session, relies on
one. Secrets get the same
treatment: a value lives in a `Secret` that has no serializer, only a
`reveal` command prints one, and a token is attached only to its own
service's hosts. The one exception is `diff`: two secrets' values are
compared in memory and the answer says only whether they are equal
(`redacted: true` with `same`, which is absent where the service masks the
value), never a value, hash, length or prefix. That is one bit per secret,
and for a secret of little entropy (a flag kept as a secret) the bit is the
value; "is prod still on the old password" is worth it. A diff that reads
values is still a read: it returns none, and `kv secret get` and `k8s
secret get` stay the only commands that reveal. In design.md agents ran `--dry-run` unprompted before
writes. This round, a restart without `--yes` and a secret read without
`--reveal` each cost one refused call, and the refusal said what to add.

A change to something people also edit asserts what was read: `ado workitem
update --if-rev`, `confluence page update --if-version` and `aisearch index
update --if-etag` exit 5 when it moved. Replacing a whole Confluence page
requires it, because a blind "current + 1" is how other tools overwrote
people's edits. A page update also never writes Markdown over what Markdown
cannot carry (macros, layouts, inline comment anchors): it refuses and names
`--section`, `--append` or a storage edit, and a section edit splices the
stored bytes, so the rest of the page stays as it was. Keys get the same care:
an AI Search service that takes only keys gets one from ARM for the run,
held in memory and never printed, so no key sits in a config file or a
transcript.

The proxy and the trust store are the door's too. ureq would read
`HTTPS_PROXY` and `NO_PROXY` from the process by itself, and every domain
went through whatever proxy they named, but doctor could not say which,
tests could not set it, and a proxy's refusal read as a broken connection.
Core now picks the proxy per request (`[core] proxy` and `no_proxy`, else
those variables through `ctx.env`), signs in to it from a credential like any
other, and turns a `407` into what to do: set the proxy's sign-in, or, for a
proxy that asks for NTLM or Kerberos, which no HTTP library here speaks,
run px or cntlm beside it. Certificates are checked against the system store
for every domain, which is where a company CA and an intercepting proxy's CA
already go; a TLS handshake that reports rather than refuses goes through the
transport like a request, so `http certificate get` and doctor's
interception check are recorded and tested like any other read.

## Deadlines

Claude Code's shell gives up at two minutes, so every command has a deadline:
60 seconds by default, 100 for a command that waits, `--timeout` to change
it. Throttle waits and child processes (`az`, `kubectl`) are bounded by the
same deadline, and a child's whole process group is killed at it, so a
device-code prompt cannot hang a call. A wait that runs out exits 124 and
still prints what it waited on.

## Ids are references

The `id` a row prints is exactly what the next command takes, across
domains: `airflow task get` prints the pod as `prod/web/<pod>`, which `k8s
pod logs` takes as it is, and `k8s deployment list` prints the image
reference `acr manifest get` takes. design.md found that agents copy what
they are shown and try positional values first, so an id that is the
reference costs nothing to use. The alternatives cost more: typed reference
objects (40 to 80 bytes each, and the agent still maps kinds to commands) and
`next` links in the output (dropped by `--fields`, which agents use first).
Times follow the same logic: every printed time is RFC 3339 in UTC, so it
pastes straight into `--since`, and the overview's `Now:` line spares the
date arithmetic most likely to go silently wrong.

## Across domains

A domain earns its place by what it adds to the tools agents already know
(kubectl, az, curl, a vendor CLI): bounded output, safety, and joins between
sources, such as a pod's secrets resolved to Key Vault ids. A wrapper of
another CLI buys sign-in and transport, not that modelling: its output still
needs remapping to ids, UTC and bounds, and it adds a process start per call
and a version to track. [How to add a domain](../how-to/add-a-domain.md)
gives the four tests a new service must pass.

Kubernetes and Azure have too many kinds and `az` groups for one command
each, so they get a generic floor plus curated joins. `k8s object` reads any
kind the API server serves, CRDs included, and `arm resource` and `arm query
run` any ARM resource; the floor still adds scopes, ids, trimmed manifests
and `--limit`. A curated command exists only where a join or a bound beats
the raw object: a service with its ready endpoints and their pods, a PVC with
its volume, node and Azure disk, a subnet with its free IPs, NSG, routes and
private endpoints. The k8s and azure crates never call each other; a join is
an id one side prints and the other takes. k8s prints what the cluster
already holds (a disk's ARM id from `volumeHandle`, a VM's from `providerID`,
the node pool as `cluster/pool`, a workload identity's client id), and the
Azure side names the k8s object where it can (a load balancer frontend's
service).

The lake reads Parquet without downloading it: a footer is a file's last
bytes, so one ranged read and a decoder of the few Thrift fields wanted
give a schema and row counts, and `table get` and `partition list` read only
footers. Queries over the files are Synapse's: its serverless SQL pool reads
them where they are, and `sql` connects to it as SQL Server with the az
login's token. lake owns what SQL cannot see (when a file landed, which
partitions are missing, why a path is refused) and prints each table's
`bulk` path for `OPENROWSET`, the join. An in-process engine (DuckDB, over
downloads) was built and dropped: it duplicated Synapse at the cost of a
C++ build and a download cap.
Why a path is refused is a walk Azure does itself: a data role at the
container or above grants and ACLs are never read; else each folder needs
execute and the path read, for the principal, its groups (Graph) or other,
under the mask.

Entra is read through Microsoft Graph with the Azure CLI's Graph token,
whose scopes (Directory.AccessAsUser.All, Group.ReadWrite.All …) would also
write: only entra's door, which sends GETs and read-only POSTs, keeps it
read-only. Every other domain prints object ids (`arm role list`'s
principals, a lake ACL's entries, an identity's `client_id`), and entra
takes each of them, an app's three GUIDs included (object id, app id, its
service principal's id); `arm role list` names its principals from one
`getByIds` a page, and a Graph refusal costs only the names. Graph cannot
cast a collection without its lagging eventual index, so entra splits
mixed collections by `@odata.type` itself, and a group's members are walked
group by group, since `/transitiveMembers` cannot say through which group.

Redis is read over its own protocol, RESP2 on a socket the redis crate
opens, not through `redis-cli`: the door sends only the read commands it
lists (a database test asks the server's `COMMAND INFO` that none
writes), so no credential's rights decide what an agent can do. `KEYS`,
which stops a server while it walks every key, is not among them: a key
list scans and says how far it got. Redis keeps no creation time, so a
key's lifespan is its TTL from now and its last access. Values decode by
what their bytes are, never by configuration, because one cache holds what
Python and .NET wrote: a .NET `IDistributedCache` hash, gzip, zlib, JSON,
text, and a pickle, which is named and never loaded, since loading one
runs the classes it names.

Retention decides which way a question chains. Kubernetes keeps events for
an hour, and a KubernetesExecutor task pod is deleted when it finishes, so
"why did last night's run fail" goes from airflow to dd, whose logs last; the
k8s hop helps only with failures that are still live.

A composite command (one call that walks a chain, such as a `trace` from a
deployment to its build and work items) is built only when all four hold: a
trial shows the same chain of three or more calls in at least two of three
transcripts for a kind of task; the chain needs no judgment between steps; an
A/B trial cuts median tokens by a quarter at no cost in correctness on either
model; and it only reads. Fields that shorten the chain come first, and no
composite has met the rule yet. One that does lives in the crate of the
object it starts from and reaches other domains only by command path,
through a core `Ctx::call` (not built) that refuses any effect but Read, so
no domain crate ever depends on another.

Some words mean different things in different domains:

| Word | Meanings | How search settles it |
|---|---|---|
| task | an ADO Task work item; an Airflow task instance | `SHARED_WORDS`, with labeled queries for each reading |
| run, pipeline | an ado run; an Airflow DAG run; `sql query run` | the domain word decides |
| job | an ADO job, a k8s Job, an Airflow task | no synonym anywhere until a trial misses one |
| deploy, deployment | a k8s deployment; an ADO deploy stage or approval | k8s owns the resource; "deploy" stays an ado keyword |
| container | a pod; an image | phrases: "container image" is acr, "container logs" is `k8s pod logs` |
| search | the built-in command search; Confluence's page search; an AI Search query | no domain takes the word: Confluence searches with `page list`, AI Search with `document list`, in the domain `aisearch` |
| comment | a verb (`ado workitem comment`, `confluence page comment`); Confluence's resource (`comment list`) | the verb adds one, the resource reads them |
| table | a SQL table or view (sql's `object`); a folder of Parquet files (lake's `table`) | `SHARED_WORDS`, with labeled queries for each reading |
| group | an Azure resource group (arm's); an Entra group (entra's) | the domain word decides; arm keeps "resource group" and "rg", entra takes "security group", "ad group"; labeled queries for each reading |
| role | an Azure RBAC role assignment (arm's); an Entra directory role (entra's) | the domain word decides; entra takes "global admin", "directory role"; labeled queries for each reading |
| diff | the verb every domain's comparisons share; ado's resource for a pull request's or two refs' code (`ado diff get`) | "compare", "difference", "differ" and "drift" are synonyms of the verb; the domain word decides |
| request | a traced request (dd's spans); an HTTP call (`http request`) | `SHARED_WORDS`, with labeled queries for each reading |
| alert | a Datadog monitor (dd's synonym); a fired Azure Monitor alert (`arm alert list`) | `SHARED_WORDS`, with labeled queries for each reading; "azure", "fired" and "sev1" lean to arm |
| rest | an HTTP call to any URL (http's synonym for `request`); a call to one of Azure's own APIs (`arm rest run`) | `SHARED_WORDS`, with labeled queries for each reading; "az rest" and "listKeys" lean to arm |
| certificate, schema | a certificate Key Vault stores, one a server presents; a database schema, an OpenAPI schema | the domain word decides ("in key vault", "the server presents"; "openapi", "swagger") |

A question that spans domains ("which build made prod's image") has no single
right first command, so it belongs in a trial, not in `search.toml`.

`http` is the one domain with no service of its own. curl already makes
requests, so it earns its place by what curl leaves to the agent: a 4xx or
5xx that exits 0, a 2 MB list in the transcript, a bearer pasted into a
command line, a POST to prod with nothing to stop it, a proxy and CA guessed
on every call, and above all specs, which no tool an agent knows reads for
it. It finds a spec the way each framework serves one (FastAPI, ASP.NET with
Swashbuckle or `MapOpenApi`, springdoc, NestJS, Go swag, drf-spectacular,
Quarkus, confirmed against each running in `scripts/openapi-up.sh`, not
remembered), reads Swagger 2.0 and OpenAPI 3.0 and 3.1 as one shape, and
answers by field path. `spec diff` is core's diff over specs keyed by
operation, parameter and field, with a `breaking` rule per change. Joins are
ids again: a failed call's traceparent becomes the decimal trace id `dd span
list --trace` takes, and a served certificate's thumbprint is the one `kv
certificate get` prints. A word gave way twice: `request` is dd's word for
spans and http's resource (`SHARED_WORDS`), and a spec's endpoints are
`operation`s, since `endpoint` is net's.

## One comparison for every diff

"It works in staging but not in prod" is a question every domain gets, and
the raw tools answer it badly: two `kubectl get -o yaml` differ in uids,
resource versions, timestamps and every hostname that names its
environment, nothing compares two Airflow instances, and comparing two
secrets means printing both. So `diff` is a verb, not a domain: each domain
adds it where drift bites, over one comparison in core (`diff`). A diff
compares the rows its resource's `get` already reads, so a field `get` adds
is compared for free, and its `Rules` say only which lists match by a key
(containers by name, tasks by `task_id`), which paths are noise (shown with
`--all`) and how texts compare. Every diff answers the same shape (`left`,
`right`, `same`, `as`, `changes` of `path`, `left`, `right`, `lines`) and
exits 0 whether or not the two differ: the differences are the answer.

Two environments' objects differ in every value that names the environment,
so a naive diff reports everything. The two ids usually already say what
the difference is: tokens that differ in place (`staging/web/api` against
`prod/web/api`) are treated as one wherever the word stands alone in a
value, in either case (Oracle's `SHOP_QA` is `qa`), never inside a longer
word, and a note says so; `--as A=B` replaces the guess, `--as none` drops
it, and numbers never pair, so two runs' dates are not taken for
environments. The names line up in the keys of maps and keyed lists too,
so the ingress rule for `api.staging.contoso.example` is the one for
`api.prod.contoso.example`, but never inside a secret: `pw-staging` and
`pw-prod` are two passwords. Values of different shapes (`db-qa` against
`dbprod`) need `--as`. A string that holds JSON on both sides compares as
JSON, so key order and whitespace never count; any other text compares by
lines, with a Myers diff capped at 1,000 edits ("texts differ" past it,
rather than spending the deadline) and comments, whitespace and SQL's
keyword case left aside unless `--exact`. A list of plain values (tags, a
command's arguments, an index's columns) differs as one list, so one tag
fewer is one change rather than every position after it; a list of objects
matches by the key its resource names, or by position, and an item on one
side only prints without that key, which its path already says.

Where the scope is part of the id, a side is the id (`staging/web/api`,
`kv-contoso-staging/db-password`); where it is a flag, a side takes a
`SCOPE:` prefix (`qa:dbo.orders`, `qa:etl_nightly`) and a side without one
takes the flag's default. The flag is only ever a default there: a side
that names its own scope reads that one. A side as a diff prints it is what
the resource's `get` takes (`sql object get qa:dbo.orders`, `airflow dag
get qa:etl_nightly`), except a Redis key's, whose own colons would make the
prefix a guess. One side alone compares a thing with its own past
where it has one: a deployment with its previous revision, an Airflow run
with the last successful run before it, a page with its version before.
A diff notes one next step only when it is obvious: two deployments that
match name the Secret both read, a Secret the CSI driver syncs from Key
Vault names the vault secret, a run's failed task names its log. Oracle
against SQL Server, Helm or git against live objects, and row-by-row data
are not compared.

## A recorded world for trials

Trials need a world that is reproducible, public and consistent across
services, so the contoso world is synthetic: its Azure DevOps build, image
tag, pods, Airflow run and Datadog alert all tell one story, which is what
makes cross-domain tasks answerable. A cargo feature that no release carries
replays its HTTP recordings, stand-in `az` and `kubectl` scripts serve the
rest, and a frozen clock keeps `--since 1d` meaning the same thing on any
day. Tests match recordings strictly, so a miss names what to record. Trials
match loosely, because this round's eleven fixture misses were all agents
choosing their own windows and limits, and an agent told "fixtures: no
recorded answer" learns about the harness instead of the service.

## Built for small units of work

The registry is meant to reach 1,000 commands, added and changed mostly by
agents, one command at a time. The repository is shaped so that one command
costs an agent a few small files, whatever the registry's size.

- **One file per command.** `ado approval list` is
  `crates/ado/src/approval/list.rs`: its args, rows, handler, `command!` and
  tests. What a resource's verbs share is in its `mod.rs`, what several
  resources share in a crate-level module, and no command file imports
  another. `check_layout` holds every command to its path, and no source file
  passes 600 lines of code (its tests aside, so they stay beside what they
  test) except the shared modules in `scripts/large-files.txt`, a list that
  only shrinks.
- **Each domain owns its files.** Its search queries (`search.toml`), its
  reference page, its world tests and its world facts live apart from the
  other domains', so a routine new command touches its crate, its fixtures
  and facts, its world test and its reference page, and two domains built in
  parallel do not collide.
- **Context in layers.** The root `AGENTS.md` (7 KB) holds the rules and
  says what not to read; each crate has a card of at most 3 KB that loads
  when an agent works there; the core card names every public export (a
  test holds it to `lib.rs`); the `agent-cli-dev` skill routes each kind of
  change to what to read, run and check; `.claude/settings.json` denies
  reading the generated reference. `scripts/new-command.sh` writes a command
  that compiles and fails until filled in, and `scripts/check.sh` runs the
  checks for one crate or all of them.
- **Little stays shared, on purpose.** `DOMAINS` in `crates/cli/src/main.rs`
  (one line per domain), `VERBS` and `SHARED_WORDS` in core's registry
  (deliberate one-line edits) and `config.example.toml` (one file for
  people; sections are appends). There is no xtask crate, code generator or
  proc-macro: two shell scripts and a template are the ceiling until they
  measurably hurt.

Fresh agents did three development tasks before and after this layout
([baseline](../trials/dev-baseline-2026-09-30.md),
[after](../trials/dev-after-2026-09-30.md)). After it they read their
crate's card and one or two command files instead of a 19 KB how-to and a
1,000-line resource file, made a quarter fewer tool calls (median 12 to 8)
and touched fewer files outside the crate (median 2 to 1). Tokens fell 29%
on one run per task but 18% on two: each model call carries about 27,000
tokens of fixed context, so what an agent no longer reads matters less than
how many calls it makes.

## Where the code came from

agent-cli began as the command lines of three terminal UIs, for Azure
DevOps, Azure and SQL. Their domain code was ported into these crates, not
extracted into shared ones first: extracting would have held this project
behind a refactor of three TUIs whose core code leaked their UI library. The
TUIs keep their copies until they can depend on these crates (phase 5 in
`TODO.md`).

ado reads are live, through WIQL and REST. Only what changes about never is
cached (who `@me` is, people's ids, a work item type's states and fields, a
team's sprints), and a name the cache lacks, or a sprint macro, reads it
again; a repository or pipeline named is read each time, since one made
again under its name has a new id. The TUI answered from a local SQLite copy,
which needed a sync first, went stale, and was wiped whenever its schema
changed; an agent would rather have a correct answer than one 300 ms sooner.

The crates are never published to crates.io, where the name is taken;
`cargo install --git` installs the binary. The repository is not split
either: the registry-wide checks (`check_registry`, the search gate, the
overview budget) are what hold every command to the
same rules, and they need every domain in one workspace.

## Past hand-written commands

Hand-written commands stop somewhere in the low hundreds; the rest of the
1,000 would come from API specs (Azure DevOps, ARM and Datadog publish
OpenAPI). Generated commands would be data, a catalogue entry each, run by
one generic HTTP runner beside the hand-written handlers, so they get search,
help, `--fields`, the guard and dry-run from core, and compile
time stays flat. The runner is not built before the first spec domain needs
it, and nothing in the registry has to change for it to fit. The generator
renames a spec's time, limit and identity params (Datadog's `from`/`to`,
ADO's `minTime`/`maxTime`) to the canonical flags, or `check_registry`
refuses them, as it should. A spec does not always say which operations only
read: Datadog searches logs, spans and events with POSTs, so its list of
POSTs that only read is kept by hand. ARM does not need the runner yet:
`arm resource get` reads its long tail with no generator, and the runner is
worth revisiting only when writes to long-tail ARM types become a recurring
task.

## What was left out

Some choices are absences. There are no `--json` or `--format` flags: output
is JSON, always. There is no sticky context (`agent-cli use prod`): every
call names its scope or takes the only one, so a transcript reproduces
itself. There are no `next` links in stdout, no mode that changes behaviour
when it detects an agent (design.md cites the bugs that caused elsewhere),
and no one-to-one wrapper of `kubectl` or `az` verbs without a bound or a
join: agents already know those tools, and a command earns its place by what
it adds. The generic `k8s object` and `arm resource` commands keep the rule:
they still add the bound (trimmed manifests, `--limit`), the ids and the
scopes.

To apply these rules to a new command, see
[How to add a command](../how-to/add-a-command.md); for a new service,
[How to add a domain](../how-to/add-a-domain.md).
