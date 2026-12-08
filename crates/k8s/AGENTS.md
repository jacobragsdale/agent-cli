# k8s: Kubernetes through kubectl

Curated reads that join or bound (`pod get`, `service get`, diffs), and
`kubectl run` for everything else, under the scope's policy. Never calls
azure: joins are ids it prints.

## Config
`[[k8s.scope]]` (`scope.rs`): `name` (`--cluster`), `context` (the kube
context, else `name`), `namespaces` (defaults, not walls; empty: all),
`policy` (over `[k8s]`'s, entered by `At`). kubectl's kubeconfig
(and `kubelogin` for AKS) sign in.

## Ids
`cluster/namespace/name`, where `cluster` is the scope name (`prod/web/api`);
`cluster/name` for a cluster-scoped kind (node, pv). Every one-object verb
also takes `namespace/name` or a name, with `--cluster` and `--namespace`
filling in the rest; a ref and a flag that disagree is exit 2.

## Where things are (`src/`)
A command is `<resource>/<verb>.rs`; copy a sibling.
- `lib.rs`: `K8S` (commands in listing order). `doctor.rs`.
- `kubectl/mod.rs`, what every command shares:
  - `At` (`--cluster`, `--namespace`, flattened): `scope`, `listing(ctx)`,
    `one(ctx)`, `named(ctx, raw)`; for cluster-scoped kinds
    `cluster_wide(ctx)`, `named_cluster(ctx, raw)`; `cluster_of`.
  - `Target`: `read`, `json`, `id(item)`, `row_namespace(item)`;
    `kubectl(args)`, `request_timeout` (the deadline's), `finished`.
  - `both` (two reads at once), `unless_forbidden` (an RBAC 403 to a
    note), `merged`, `items`, `age`, `limited`, `name_has`, `digest`,
    `owner_of`, `owned_by`.
- `kubectl/run.rs`: `k8s kubectl run`; `kubectl/raw.rs` reads kubectl's
  arguments (verb to effect, refused flags); `kubectl/scrub.rs` masks
  Secrets, trims managedFields.
- `diff.rs`: `Sides`, `RULES`, `workload`, `clean`, `next_secret`.
- `shape.rs`: `events_for`, `events_in`, `newest`, `event_row`,
  `conditions`, `listing_for` (the not-found hint), `selects`,
  `hide_secret_values`.
- `kind/mod.rs`: `kinds` (api-resources, cached), `kind_named`.
- `<resource>/mod.rs`: what its verbs share (`pod/mod.rs`: `row`,
  `containers`, `init_containers`, `status_word`, `previous_logs`, `probes`;
  `pv/mod.rs`, `storageclass/mod.rs`: rows `pvc get` prints;
  `node/mod.rs`: `top`, `requests`; `access/mod.rs`: `rules`).
- `testing.rs`: `k8s(argv)`, `k8s_with(argv, config)`, `SCOPES`,
  `dry_run(argv)`.

## Fixtures
Tests run `scripts/fake/kubectl` (teach it new flags) over
`fixtures/cluster.json` (`aks-qa`, `aks-prod`, `aks-locked`: RBAC hides
IngressClasses). Trials read `fixtures/world/kubectl.json`; facts
`fixtures/world/facts/k8s.md`; checks `crates/cli/tests/world_k8s.rs`.

## Quirks
- Every call is `kubectl --context C --request-timeout=Ns …`, killed at
  the deadline.
- Only `secret get` and `kubectl run --reveal` print Secret values;
  `kubectl run` masks JSON, YAML and templates; `object diff` shows sizes.

## Never needed
Other crates' sources, `docs/reference/`.
