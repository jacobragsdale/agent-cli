# k8s — Kubernetes (46 commands)

| Command | Effect | Summary |
|---|---|---|
| [`k8s pod list`](#k8s-pod-list) | read | List pods: status, ready, restarts, owner; or those mounting a Key Vault secret |
| [`k8s pod get`](#k8s-pod-get) | read | Describe a pod: containers, images, states, last termination reason, owner |
| [`k8s pod logs`](#k8s-pod-logs) | read | Read the tail of a pod's log, its previous run, or every pod a selector picks |
| [`k8s event list`](#k8s-event-list) | read | List Kubernetes events, newest first: warnings, back-offs, failed pulls |
| [`k8s service list`](#k8s-service-list) | read | List Kubernetes services: type, cluster IP, external IP, ports, ready endpoints |
| [`k8s service get`](#k8s-service-get) | read | Show a Kubernetes service: ports, endpoint pods and IPs, or what leaves it empty |
| [`k8s service diff`](#k8s-service-diff) | read | Compare two services across environments: type, ports, selector |
| [`k8s ingress list`](#k8s-ingress-list) | read | List ingresses: the hosts each serves, class, TLS secrets, address |
| [`k8s ingress get`](#k8s-ingress-get) | read | Show an ingress: each host and path's service and ready endpoints, TLS secrets |
| [`k8s ingress diff`](#k8s-ingress-diff) | read | Compare two ingresses across environments: class, hosts, paths, TLS |
| [`k8s networkpolicy list`](#k8s-networkpolicy-list) | read | List network policies, or those that apply to one pod: selector, default deny |
| [`k8s networkpolicy get`](#k8s-networkpolicy-get) | read | Show a network policy's rules in words: peers, ports, and the pods it selects |
| [`k8s networkpolicy diff`](#k8s-networkpolicy-diff) | read | Compare two network policies across environments: selectors and rules |
| [`k8s pvc list`](#k8s-pvc-list) | read | List persistent volume claims: status, size, storage class, pods mounting each |
| [`k8s pvc get`](#k8s-pvc-get) | read | Show a volume claim: Azure disk or share, class, attachment, mounts, events |
| [`k8s pv get`](#k8s-pv-get) | read | Show a persistent volume: Azure disk id, zone affinity, attachment, events |
| [`k8s deployment list`](#k8s-deployment-list) | read | List deployments: ready pods, images with tag and digest, when they rolled out |
| [`k8s deployment get`](#k8s-deployment-get) | read | Describe a deployment: revision history, strategy, conditions, env, probes |
| [`k8s deployment diff`](#k8s-deployment-diff) | read | Compare two deployments across environments, or one with its previous revision |
| [`k8s deployment wait`](#k8s-deployment-wait) | read | Wait for a rollout: exit 0 once rolled out, 1 if it failed, 124 if still going |
| [`k8s statefulset list`](#k8s-statefulset-list) | read | List statefulsets: ready pods, images, volume claim templates |
| [`k8s statefulset get`](#k8s-statefulset-get) | read | Describe a statefulset: revisions, partition, each pod's volume claim, events |
| [`k8s statefulset diff`](#k8s-statefulset-diff) | read | Compare two statefulsets across environments: pod template, replicas, claims |
| [`k8s daemonset list`](#k8s-daemonset-list) | read | List daemonsets, kube-system's too: desired, ready, unavailable per node |
| [`k8s daemonset get`](#k8s-daemonset-get) | read | Describe a daemonset, kube-system's too: unready pods, update strategy, events |
| [`k8s daemonset diff`](#k8s-daemonset-diff) | read | Compare two daemonsets across environments (CNI, agents): pod template, strategy |
| [`k8s job list`](#k8s-job-list) | read | List jobs: status, completions, failures, duration, the cronjob that made each |
| [`k8s job get`](#k8s-job-get) | read | Show why a job failed: its tries, conditions, the cronjob behind it, events |
| [`k8s job diff`](#k8s-job-diff) | read | Compare two jobs (a failed run and a good one): image, node, duration, exit code |
| [`k8s cronjob list`](#k8s-cronjob-list) | read | List cronjobs: schedule, time zone, suspended, last run and last success |
| [`k8s cronjob get`](#k8s-cronjob-get) | read | Describe a cronjob: recent runs with status, why one did not run |
| [`k8s cronjob diff`](#k8s-cronjob-diff) | read | Compare two cronjobs across environments: schedule, suspend, limits, template |
| [`k8s node list`](#k8s-node-list) | read | List nodes: ready, cordoned, taints, CPU and memory requests and usage |
| [`k8s node get`](#k8s-node-get) | read | Show a node: conditions, requests, its Azure VM and AKS pool, events |
| [`k8s serviceaccount list`](#k8s-serviceaccount-list) | read | List service accounts: their Azure client id, the pods that run as each |
| [`k8s serviceaccount get`](#k8s-serviceaccount-get) | read | Show a service account: its Azure client id, pods, what RBAC lets it do |
| [`k8s configmap list`](#k8s-configmap-list) | read | List configmaps and their keys |
| [`k8s configmap get`](#k8s-configmap-get) | read | Show a configmap's keys and values (binary keys show their size only) |
| [`k8s configmap diff`](#k8s-configmap-diff) | read | Compare two configmaps across environments: keys, values, files by lines |
| [`k8s secret list`](#k8s-secret-list) | read | List Kubernetes secrets: type, key names and sizes (never values) |
| [`k8s secret get`](#k8s-secret-get) | reveal | Decode one key of a Kubernetes secret (needs --reveal, or --output FILE) |
| [`k8s secret diff`](#k8s-secret-diff) | read | Compare two Kubernetes secrets: keys, type, each value same or not (never shown) |
| [`k8s context list`](#k8s-context-list) | read | List the configured cluster scopes and whether kubectl knows each context |
| [`k8s context get`](#k8s-context-get) | read | Check a cluster: server version, failing readiness checks, DNS address, CNI |
| [`k8s object diff`](#k8s-object-diff) | read | Compare two objects of any kind, custom resources (CRDs) too, across clusters |
| [`k8s kubectl run`](#k8s-kubectl-run) | read or write | Run any kubectl command in a configured cluster under its policy, Secrets masked |

### k8s pod list

```text
agent-cli k8s pod list — List pods: status, ready, restarts, owner; or those mounting a Key Vault secret
  <name> str                    Part of the pod name
  --cluster str                 The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str               Defaults to the scope's only namespace
  --label str[]                 Only pods with this label: app=api, or a key alone (repeatable, all must hold)
  --kv str                      Only pods mounting this Key Vault secret: VAULT/NAME, as `kv secret list` prints it
  --node str                    Only pods on this node, as `pod list` prints it
  --status running|pending|succeeded|failed|unknown|crashloopbackoff|imagepullbackoff|errimagepull|containercreating|completed|error|oomkilled|…  Only pods whose phase or status word is this
  --limit int                   (default 50)
Returns: [{id,name,namespace,status,ready,restarts,age,node,owner,cpu_usage,memory_usage}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s pod list --cluster qa --namespace dev --fields id,status,restarts,owner
```

### k8s pod get

```text
agent-cli k8s pod get — Describe a pod: containers, images, states, last termination reason, owner
 *<pod> str        The pod: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --yaml           The manifest as YAML text instead
Returns: {id,name,namespace,status,ready,restarts,age,node,ip,ips[],host_network,dns_policy,service_account,owner,containers[{name,image,digest,ready,restarts,state,message,last_termination,mounts[]}],init_containers[{name,image,digest,ready,restarts,state,message,last_termination,mounts[]}],ephemeral_containers[{name,image,digest,ready,restarts,state,message,last_termination,mounts[]}],ports[{container,name,port,protocol}],probes[{container,kind,action,initial_delay,period,failure_threshold}],requests,limits,volumes[{name,kind,source}],node_selector,tolerations[],secret_refs[{via,secret,keys[],class,kv[]}],conditions[{type,status,reason,message}],events[{type,reason,object,message,count,last_seen,namespace}],labels,annotations,text}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s pod get qa/dev/orders-api-7d9f5b-abc12 --fields status,containers,secret_refs
```

### k8s pod logs

```text
agent-cli k8s pod logs — Read the tail of a pod's log, its previous run, or every pod a selector picks
  <pod> str         The pod: its id (cluster/namespace/name), namespace/name, or name; or --selector
  --cluster str     The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str   Defaults to the scope's only namespace
  --selector str    Every pod with these labels instead of one (app=api,tier=web); lines prefixed [pod/NAME/CONTAINER]
  --container str   Which container; kubectl picks the default one when left out
  --all-containers  Every container's log, init containers too, each line prefixed
  --timestamps      Each line with the time the kubelet received it
  --grep str        Only the lines holding this text, any case (not a regex), among the --tail lines read
  --tail int        How many of the last lines (default 200)
  --previous        The run before the last restart: where a crash loop says why
  --since time      Only lines logged after this
A time is 15m, 2h, 7d, 1w (ago), now-15m, 2026-09-29, or RFC 3339.
Returns: {pod,namespace,selector,container,lines,text}
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s pod logs qa/dev/orders-worker-5c4d3e-q8zt --previous --tail 50
```

### k8s event list

```text
agent-cli k8s event list — List Kubernetes events, newest first: warnings, back-offs, failed pulls
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --pod str        Only events about this pod: its id, namespace/name or name
  --object str     Only events about this object, as KIND/NAME (pvc/data-orders-db-0, node/aks-user-27182818-vmss000001); NAME may be its id
  --since time     Only events last seen after this
  --limit int      (default 50)
A time is 15m, 2h, 7d, 1w (ago), now-15m, 2026-09-29, or RFC 3339.
Returns: [{type,reason,object,message,count,last_seen,namespace}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s event list --pod qa/dev/orders-worker-5c4d3e-q8zt --since 1h --fields type,reason,message,last_seen
```

### k8s service list

```text
agent-cli k8s service list — List Kubernetes services: type, cluster IP, external IP, ports, ready endpoints
  <name> str       Part of the service name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,type,cluster_ip,external[],ports[],selector,ready,age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s service list --cluster qa --namespace dev --fields id,type,ports,ready
```

### k8s service get

```text
agent-cli k8s service get — Show a Kubernetes service: ports, endpoint pods and IPs, or what leaves it empty
 *<service> str    The service: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,type,cluster_ip,external[],ports[{name,port,target_port,target_name,protocol,node_port}],selector,ready,endpoints[{pod,ip,ready,node,zone}],why_none,azure,events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s service get qa/dev/orders-api --fields ports,ready,endpoints,why_none
```

### k8s service diff

```text
agent-cli k8s service diff — Compare two services across environments: type, ports, selector
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s service diff staging/web/api prod/web/api
```

### k8s ingress list

```text
agent-cli k8s ingress list — List ingresses: the hosts each serves, class, TLS secrets, address
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,class,hosts[],tls[],address[],age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s ingress list --cluster qa --namespace dev --fields id,hosts,address
```

### k8s ingress get

```text
agent-cli k8s ingress get — Show an ingress: each host and path's service and ready endpoints, TLS secrets
 *<ingress> str    The ingress: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,class,controller,address[],rules[{host,path,service,port,ready}],default_backend{host,path,service,port,ready},tls[{hosts[],secret,exists}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s ingress get qa/dev/orders --fields rules,tls
```

### k8s ingress diff

```text
agent-cli k8s ingress diff — Compare two ingresses across environments: class, hosts, paths, TLS
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s ingress diff staging/web/api prod/web/api
```

### k8s networkpolicy list

```text
agent-cli k8s networkpolicy list — List network policies, or those that apply to one pod: selector, default deny
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --pod str        Only the policies that select this pod: its id, namespace/name or name
  --limit int      (default 50)
Returns: [{id,name,namespace,pod_selector,types[],ingress_rules,egress_rules,default_deny}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s networkpolicy list --pod qa/dev/orders-api-7d9f5b-abc12 --fields id,types,default_deny
```

### k8s networkpolicy get

```text
agent-cli k8s networkpolicy get — Show a network policy's rules in words: peers, ports, and the pods it selects
 *<policy> str     The policy: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,pod_selector,pods[],types[],default_deny,rules[{direction,peers[],ports[]}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s networkpolicy get qa/dev/allow-orders-api --fields pods,rules
```

### k8s networkpolicy diff

```text
agent-cli k8s networkpolicy diff — Compare two network policies across environments: selectors and rules
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s networkpolicy diff staging/web/allow-egress prod/web/allow-egress
```

### k8s pvc list

```text
agent-cli k8s pvc list — List persistent volume claims: status, size, storage class, pods mounting each
  <name> str       Part of the claim name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,status,capacity,requested,access_modes[],storage_class,volume,used_by[],age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s pvc list --cluster qa --namespace dev --fields id,status,capacity,used_by
```

### k8s pvc get

```text
agent-cli k8s pvc get — Show a volume claim: Azure disk or share, class, attachment, mounts, events
 *<pvc> str        The claim: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,status,capacity,requested,access_modes[],conditions[{type,status,reason,message}],pv{id,status,claim,capacity,access_modes[],reclaim,storage_class,driver,disk,share{resource_group,account,name},zone,age},storage_class,class{name,default,provisioner,parameters,binding_mode,expansion,reclaim},attached_to,used_by[],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s pvc get qa/dev/orders-data --fields status,pv,attached_to,used_by,events
```

### k8s pv get

```text
agent-cli k8s pv get — Show a persistent volume: Azure disk id, zone affinity, attachment, events
 *<pv> str         The volume: its id (cluster/name) or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,status,claim,capacity,access_modes[],reclaim,storage_class,driver,disk,share{resource_group,account,name},zone,age,node_affinity[],attached_to,events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s pv get qa/pvc-0a1b2c3d-1111-4000-8000-000000000001 --fields disk,zone,attached_to
```

### k8s deployment list

```text
agent-cli k8s deployment list — List deployments: ready pods, images with tag and digest, when they rolled out
  <name> str       Part of the deployment name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --since time     Only deployments that rolled out after this
  --image str      Only deployments running this image: repo:tag (api:v1.4.2), a tag alone, a full reference, or a digest (sha256:…)
  --limit int      (default 50)
A time is 15m, 2h, 7d, 1w (ago), now-15m, 2026-09-29, or RFC 3339.
Returns: [{id,name,namespace,ready,replicas,images[{container,image,digest}],updated}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s deployment list --cluster prod --namespace web --fields id,ready,images,updated
```

### k8s deployment get

```text
agent-cli k8s deployment get — Describe a deployment: revision history, strategy, conditions, env, probes
 *<deployment> str  The deployment: its id (cluster/namespace/name), namespace/name, or name
  --cluster str     The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str   Defaults to the scope's only namespace
Returns: {id,name,namespace,ready,replicas,images[{container,image,digest}],updated,strategy,conditions[{type,status,reason,message}],revisions[{revision,images[],change_cause,created,replicas}],containers[{name,image,env[{name,secret,configmap,key}]}],probes[{container,kind,action,initial_delay,period,failure_threshold}],requests,limits,volumes[{name,kind,source}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s deployment get prod/web/api --fields revisions,conditions,containers
```

### k8s deployment diff

```text
agent-cli k8s deployment diff — Compare two deployments across environments, or one with its previous revision
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
  <right> str      The other side; left out, the deployment against its previous revision
  --revision int   With one side, the revision to compare against (deployment get lists them)
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s deployment diff staging/web/api prod/web/api
```

### k8s deployment wait

```text
agent-cli k8s deployment wait — Wait for a rollout: exit 0 once rolled out, 1 if it failed, 124 if still going
 *<name> str       The deployment: its id (cluster/namespace/name) as `deployment list` prints it, or its name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,ready,replicas,images[{container,image,digest}],updated,rolled_out}
Read. * required. Globals: --fields --raw --timeout (default 100s) --output
e.g. agent-cli k8s deployment wait prod/web/api
```

### k8s statefulset list

```text
agent-cli k8s statefulset list — List statefulsets: ready pods, images, volume claim templates
  <name> str       Part of the statefulset name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,ready,images[],claim_templates[],age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s statefulset list --cluster prod --namespace web --fields id,ready,claim_templates
```

### k8s statefulset get

```text
agent-cli k8s statefulset get — Describe a statefulset: revisions, partition, each pod's volume claim, events
 *<statefulset> str  The statefulset: its id (cluster/namespace/name), namespace/name, or name
  --cluster str      The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str    Defaults to the scope's only namespace
Returns: {id,name,namespace,ready,images[],claim_templates[],age,service,update_strategy,partition,current_revision,update_revision,updated,claims[{template,storage_class,requested,access_modes[],pvcs[]}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s statefulset get prod/web/orders-db --fields ready,claims,events
```

### k8s statefulset diff

```text
agent-cli k8s statefulset diff — Compare two statefulsets across environments: pod template, replicas, claims
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s statefulset diff staging/web/orders-db prod/web/orders-db
```

### k8s daemonset list

```text
agent-cli k8s daemonset list — List daemonsets, kube-system's too: desired, ready, unavailable per node
  <name> str       Part of the daemonset name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,desired,ready,updated,unavailable,node_selector,images[],age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s daemonset list --cluster prod --namespace kube-system --fields id,desired,ready,unavailable
```

### k8s daemonset get

```text
agent-cli k8s daemonset get — Describe a daemonset, kube-system's too: unready pods, update strategy, events
 *<daemonset> str  The daemonset: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,desired,ready,updated,unavailable,node_selector,images[],age,update_strategy,misscheduled,unready[{id,name,namespace,status,ready,restarts,age,node,owner}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s daemonset get prod/kube-system/azure-cns
```

### k8s daemonset diff

```text
agent-cli k8s daemonset diff — Compare two daemonsets across environments (CNI, agents): pod template, strategy
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s daemonset diff staging/kube-system/azure-cns prod/kube-system/azure-cns
```

### k8s job list

```text
agent-cli k8s job list — List jobs: status, completions, failures, duration, the cronjob that made each
  <name> str       Part of the job name (a CronJob's runs start with its name)
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,status,completions,failed,started,duration,cronjob}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s job list --cluster prod --namespace web --fields id,status,started,cronjob
```

### k8s job get

```text
agent-cli k8s job get — Show why a job failed: its tries, conditions, the cronjob behind it, events
 *<job> str        The job: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,status,completions,failed,started,duration,cronjob,backoff_limit,deadline,conditions[{type,status,reason,message}],pods[{id,name,namespace,status,ready,restarts,age,node,owner}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s job get prod/web/orders-export-29844060 --fields status,conditions,pods
```

### k8s job diff

```text
agent-cli k8s job diff — Compare two jobs (a failed run and a good one): image, node, duration, exit code
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s job diff prod/web/orders-export-29842620 prod/web/orders-export-29844060
```

### k8s cronjob list

```text
agent-cli k8s cronjob list — List cronjobs: schedule, time zone, suspended, last run and last success
  <name> str       Part of the cronjob name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,schedule,time_zone,suspended,last_schedule,last_success,active[]}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s cronjob list --cluster prod --namespace web --fields id,schedule,last_schedule,last_success
```

### k8s cronjob get

```text
agent-cli k8s cronjob get — Describe a cronjob: recent runs with status, why one did not run
 *<cronjob> str    The cronjob: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,schedule,time_zone,suspended,last_schedule,last_success,active[],concurrency_policy,starting_deadline,jobs[{id,name,namespace,status,completions,failed,started,duration,cronjob}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s cronjob get prod/web/orders-export --fields schedule,last_success,jobs
```

### k8s cronjob diff

```text
agent-cli k8s cronjob diff — Compare two cronjobs across environments: schedule, suspend, limits, template
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s cronjob diff staging/web/orders-export prod/web/orders-export
```

### k8s node list

```text
agent-cli k8s node list — List nodes: ready, cordoned, taints, CPU and memory requests and usage
  <name> str       Part of the node name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,ready,schedulable,pool,nodepool,zone,version,taints[],cpu{requested,allocatable,requested_percent,usage,usage_percent},memory{requested,allocatable,requested_percent,usage,usage_percent},pressure[],pod_count,age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s node list --cluster prod --fields id,ready,schedulable,pool,cpu
```

### k8s node get

```text
agent-cli k8s node get — Show a node: conditions, requests, its Azure VM and AKS pool, events
 *<node> str       The node: its id (cluster/name) or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,ready,schedulable,pool,nodepool,zone,version,taints[],cpu{requested,allocatable,requested_percent,usage,usage_percent},memory{requested,allocatable,requested_percent,usage,usage_percent},pressure[],pod_count,age,vm,conditions[{type,status,reason,message}],ips[],pod_cidr,capacity,allocatable,pods[{id,status,cpu,memory}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s node get prod/aks-user-27182818-vmss000001 --fields ready,conditions,vm,nodepool
```

### k8s serviceaccount list

```text
agent-cli k8s serviceaccount list — List service accounts: their Azure client id, the pods that run as each
  <name> str       Part of the service account's name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,client_id,pull_secrets[],automount,pods[]}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s serviceaccount list --cluster prod --fields id,client_id,pods
```

### k8s serviceaccount get

```text
agent-cli k8s serviceaccount get — Show a service account: its Azure client id, pods, what RBAC lets it do
 *<account> str    The service account: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,client_id,pull_secrets[],automount,pods[],can[{resource,names[],verbs[]}],events[{type,reason,object,message,count,last_seen,namespace}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s serviceaccount get prod/web/worker --fields client_id,pods,can
```

### k8s configmap list

```text
agent-cli k8s configmap list — List configmaps and their keys
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,keys[],age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s configmap list --cluster qa --namespace dev --fields id,keys
```

### k8s configmap get

```text
agent-cli k8s configmap get — Show a configmap's keys and values (binary keys show their size only)
 *<name> str       The configmap: its id (cluster/namespace/name), namespace/name, or name
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {id,name,namespace,age,data}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s configmap get qa/dev/orders-config
```

### k8s configmap diff

```text
agent-cli k8s configmap diff — Compare two configmaps across environments: keys, values, files by lines
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s configmap diff staging/web/api-config prod/web/api-config
```

### k8s secret list

```text
agent-cli k8s secret list — List Kubernetes secrets: type, key names and sizes (never values)
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --limit int      (default 50)
Returns: [{id,name,namespace,type,keys,age}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s secret list --cluster qa --namespace dev --fields id,type,keys
```

### k8s secret get

```text
agent-cli k8s secret get — Decode one key of a Kubernetes secret (needs --reveal, or --output FILE)
 *<name> str       The secret: its id (cluster/namespace/name), namespace/name, or name
 *<key> str        Which key to decode
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
Returns: {secret,key,namespace,value,encoding}
Reveals a secret: --reveal prints it; --output FILE saves it (0600) and prints only the path. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s secret get orders-db password --cluster qa --namespace dev --fields value --output orders-db.txt
```

### k8s secret diff

```text
agent-cli k8s secret diff — Compare two Kubernetes secrets: keys, type, each value same or not (never shown)
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s secret diff staging/web/worker-db prod/web/worker-db
```

### k8s context list

```text
agent-cli k8s context list — List the configured cluster scopes and whether kubectl knows each context
Returns: [{name,context,namespaces[],known}]
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s context list --fields name,context,namespaces,known
```

### k8s context get

```text
agent-cli k8s context get — Check a cluster: server version, failing readiness checks, DNS address, CNI
  <cluster> str  The [[k8s.scope]] name (or its kube context); defaults to the only one
  --cluster str  The same, as a flag
Returns: {name,context,version,failing[],dns_ip,cni,nodes}
Read. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s context get qa
```

### k8s object diff

```text
agent-cli k8s object diff — Compare two objects of any kind, custom resources (CRDs) too, across clusters
 *<kind> str       The kind, as kubectl api-resources names it: secretproviderclass, certificate
 *<left> str       One side: its id (cluster/namespace/name), namespace/name, or name
 *<right> str      The other side, as left
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --as str[]       Treat a word on the left as one on the right, A=B (repeatable); none turns off the names inferred from the two ids
  --ignore str[]   Leave out a path as the changes print it, and all under it (repeatable; * is one segment)
  --all            Keep what this resource's diff leaves out as noise (ids, times, counts)
  --limit int      Most differences to print (default 50)
  --exact          Texts compare as they are: whitespace, case and comments count
Returns: {left,right,same,as[],changes[{path,left,right,redacted,same,lines[],breaking}]}
Read. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s object diff secretproviderclass staging/web/worker-kv prod/web/worker-kv
```

### k8s kubectl run

```text
agent-cli k8s kubectl run — Run any kubectl command in a configured cluster under its policy, Secrets masked
 *<args> str[]     kubectl's own arguments after `--`: get pods -o wide, describe pod NAME, logs NAME --tail 50, rollout restart deployment/api, top pods, auth can-i list secrets
  --cluster str    The [[k8s.scope]] name (or its kube context); defaults to the only one
  --namespace str  Defaults to the scope's only namespace
  --full           Keep managedFields in a JSON answer
Returns: any
Read or write, decided by the input: a write honours --dry-run and may need --yes. * required. Globals: --fields --raw --timeout --output
e.g. agent-cli k8s kubectl run --cluster prod -- get pods -o wide
```
