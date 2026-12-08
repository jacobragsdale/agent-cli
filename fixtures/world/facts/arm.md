# arm in the contoso world

What the recordings in `http/azure.json` say, consistent with every other
domain's facts. Keep a new recording consistent with these, and add a line
when you add a fact.

- One subscription, `contoso-prod` (`00000000-0000-4000-8000-000000005b01`,
  Enabled), the one `[azure] subscriptions` names.
- Resource groups `rg-contoso-prod` (tags `env=prod`, `owner=platform`),
  `rg-contoso-dev` (`env=dev`) and the cluster's node group
  `MC_rg-contoso-prod_aks-contoso-prod_westeurope`, all in westeurope.
- Resources: the five the other Azure domains know (`aks-contoso-prod`,
  `contosoacr`, `kv-contoso-prod`, `srch-contoso-prod` in `rg-contoso-prod`,
  `srch-contoso-dev` in `rg-contoso-dev`), plus `vnet-contoso-prod` and the
  network around it (facts/net.md): `nsg-contoso-aks`, `rt-contoso-aks`,
  `pe-kv-contoso-prod` and `pe-kv-contoso-billing` and their NICs,
  `privatelink.vaultcore.azure.net` and its links `link-hub` and `link-aks`,
  `contoso.example`, `agw-contoso-prod` and its public IP, and in the node
  group the load balancer `kubernetes` and its two public IPs, plus
  `kv-contoso-billing` (trace 1, facts/net.md), four user-assigned
  identities, the orders-db disk (below) and the Data Lake accounts
  `contosolake` and `contosolakedev` (facts/lake.md), and the Log Analytics
  workspace `log-contoso-prod`: thirty rows.
- `arm resource get aks-contoso-prod` reads the cluster at `2026-07-01`, the
  newest stable version Microsoft.ContainerService lists (a newer
  `2026-07-02-preview` is passed over): Kubernetes 1.30.4, Azure CNI overlay,
  workload identity and the OIDC issuer on, a system and a user pool of three
  nodes each in `vnet-contoso-prod/subnets/aks` (facts/aks.md).
- That subnet, `arm resource get …/virtualNetworks/vnet-contoso-prod/subnets/aks`,
  is `10.1.0.0/22`, read at `2024-05-01`, as `net subnet get` reads it.
- `arm query run 'resources | summarize count() by type'` answers one row per
  type (nineteen): two vaults, two search services, two storage accounts,
  two private endpoints, two NICs, two zone links, three public IPs, four
  identities, one workspace.
- Identities (`arm identity list`): the kubelet's `aks-contoso-prod-agentpool`
  (client `…c002`, principal `…c003`) and the Key Vault CSI add-on's
  `azurekeyvaultsecretsprovider-aks-contoso-prod` (`…c004`, `…c005`) in the
  node group, and `id-contoso-notifier` in rg-contoso-prod (client
  `00000000-0000-4000-8000-00000000b0f1`, principal `…b0f2`), whose one
  federated credential trusts the cluster's OIDC issuer (facts/aks.md) for
  `system:serviceaccount:web:notifier`, so `arm identity get` (by name or
  client id) names it `aks-contoso-prod/web/notifier`; and
  `id-contoso-airflow` (client `…a1f1`, principal `…a1f2`), trusted for `system:serviceaccount:web:airflow-worker`, the
  Airflow task pods' identity (facts/lake.md).
- Role assignments (`arm role list`, each principal named by Graph as
  facts/entra.md says): the group `…f001` (sg-contoso-platform) is Contributor on
  the subscription; the kubelet AcrPull on `contosoacr`; the CSI add-on Key
  Vault Secrets User on `kv-contoso-prod` (what the worker's secrets mount
  through); the notifier only Monitoring Metrics Publisher on
  rg-contoso-prod; Airflow's identity only Reader on rg-contoso-prod, no
  data role on `contosolake` (`--principal …a1f2 --scope` its ARM id). `--scope kv-contoso-prod` gives the first, the last
  (both inherited) and the add-on's.
- Trace 4, workload identity 403: the notifier's Key Vault Secrets User on
  `kv-contoso-prod` (assignment `…0a5e05`) was deleted at 2026-09-28T16:42:11Z
  by `dana@contoso.example`. `arm activity list` (the last day, `--group
  rg-contoso-prod` or `--resource kv-contoso-prod`) shows it, and `arm change
  list` (`--resource kv-contoso-prod` too) shows the Delete. The k8s side
  (facts/k8s.md): serviceaccount `prod/web/notifier` carries the client id,
  and the pod of Deployment `notifier` logs Key Vault's 403 for
  `https://kv-contoso-prod.vault.azure.net/secrets/api-key` (code Forbidden,
  `ForbiddenByRbac`, caller oid `…b0f2`).
- The activity log also holds `sam@contoso.example` failing to create the
  storage account `stcontosoreports` at 2026-09-29T09:14:31Z with
  RequestDisallowedByPolicy (assignment `deny-public-storage`), which
  `--status failed` finds.
- `arm policy list` (and `--group rg-contoso-prod`): one non-compliant state,
  `kv-contoso-prod` against the built-in "Azure Key Vault should disable
  public network access" (audit, assignment `kv-private-access`), consistent
  with its public network access left Enabled (facts/kv.md).
- `arm change list` (14 days) also has the user pool's count going 2 to 3 at
  2026-09-27T03:10:42Z, no changed_by (the autoscaler).
- The orders-db disk from trace 2 (`k8s pvc get`'s `pv.disk`,
  `…/MC_rg-contoso-prod_aks-contoso-prod_westeurope/providers/Microsoft.Compute/disks/pvc-7c3e9a1b-4d2f-4e8a-9b6c-1f0e2d3c4b5a`):
  `arm resource get` reads it at `2024-03-02` (Premium_LRS P6, 64 GiB, 240
  IOPS, zone 1, Attached, managedBy `aks-user-27182818-vmss/virtualMachines/1`).
  `arm metric list` on it lists the five Composite Disk metrics; with
  `--metric "Composite Disk Write Operations/sec" --interval 5m` (11:00 to
  12:00) writes run near 180/s, fall at 11:20 and are 0 from 11:25. A disk
  has no IOPS-consumed percentage (VERIFY(work)); the user pool's scale set
  `aks-user-27182818-vmss` answers "Data Disk IOPS Consumed Percentage", about
  77% to 11:15, then 0.
- Azure Monitor: `arm workspace list` has one workspace, `log-contoso-prod`
  in rg-contoso-prod (workspace id `00000000-0000-4000-8000-00000000d0a1`,
  PerGB2018, 30 days), where the cluster's Container Insights writes
  (facts/aks.md). `arm diagnostic list aks-contoso-prod` (setting
  `aks-to-log-contoso-prod`: kube-audit-admin, kube-controller-manager,
  cluster-autoscaler) and `kv-contoso-prod` (`kv-to-log-contoso-prod`: the
  audit group) both send there, resource-specific tables.
- `arm alert list` (the last day): `pods-crash-looping-web`, a Sev1 log
  alert on aks-contoso-prod, Fired at 2026-09-28T21:45:12Z and still New,
  four minutes after Datadog's worker monitor (facts/dd.md).
- `arm log run` (the last day, the only workspace or `--workspace` as
  either prints it) answers two recorded queries: `ContainerLogV2 | where
  PodName == 'etl-nightly-load-orders-q8x1k2vz' | project TimeGenerated,
  PodName, ContainerName, LogMessage | order by TimeGenerated asc` (the
  failed DAG pod's five lines, its JSON lines as objects, ending in
  `ValueError: order 88123 has no customer_id`, facts/airflow.md), and
  `KubeEvents | where Namespace == 'web' and Reason == 'BackOff' | project
  TimeGenerated, Name, Reason, Message, Count | order by TimeGenerated desc`
  (the worker pod's BackOff, 23 times by 11:52:30, first at 09:02:10).
- `arm rest run GET /subscriptions/{sub}/…/managedClusters/aks-contoso-prod`
  reads the cluster as `arm resource get` does; a POST of
  `listClusterUserCredential` on it is exit 2 without `--reveal`.
- The hub `vnet-contoso-hub` (subscription `…5b02`, outside `[azure]
  subscriptions`; facts/net.md) is read by `arm resource get` on its full id
  with a note: `10.100.0.0/16`, peered back to vnet-contoso-prod (`to-prod`).
