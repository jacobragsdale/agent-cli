//! The overview's lines for kv, acr, aks, aisearch, arm, net, lake and entra, and
//! `agent-cli doctor` for each.

use agent_cli_core::{Check, Config, Ctx};

use crate::acr::{CATALOG_SCOPE, Session};
use crate::client::{ARM, REGISTRY, VAULT, az_token, first_line, program};
use crate::config::Azure;
use crate::graph::inventory;
use crate::kv::{API_VERSION, base, get};

/// `Some("<domain> not set up")` when neither `[azure]` nor an `az`
/// profile is here, so search and the overview leave the domain out.
fn unset(config: &Config, domain: &str) -> Option<String> {
    (!config.has_section("azure") && !config.az_profile()).then(|| format!("{domain} not set up"))
}

/// The status line for a domain whose config is an allowlist in `[azure]`.
fn allowlist_status(
    config: &agent_cli_core::Config,
    domain: &str,
    (one, many): (&str, &str),
    names: fn(&Azure) -> &[String],
) -> String {
    if let Some(unset) = unset(config, domain) {
        return unset;
    }
    match config.section::<Azure>("azure") {
        Ok(azure) if names(&azure).is_empty() => format!("{domain} all {many}"),
        Ok(azure) if names(&azure).len() == 1 => format!("{domain} 1 {one}"),
        Ok(azure) => format!("{domain} {} {many}", names(&azure).len()),
        Err(_) => format!("{domain} config broken"),
    }
}

/// The checks every Azure domain starts with: `[azure]` parses, `az` hands
/// out an ARM token (so it is installed and signed in), then a token for each
/// of `audiences`. `None` when the rest cannot run.
pub(crate) fn doctor_login(
    ctx: &Ctx,
    checks: &mut Vec<Check>,
    audiences: &[(&str, &str)],
) -> Option<Azure> {
    let azure = match Azure::load(ctx) {
        Ok(azure) => azure,
        Err(error) => {
            checks.push(Check::failed(
                "config",
                format!("{error:#}"),
                "fix [azure]; `agent-cli config example azure` shows every key",
            ));
            return None;
        }
    };
    for &(check, resource) in [("az login", ARM)].iter().chain(audiences) {
        let started = std::time::Instant::now();
        match az_token(ctx, resource, false) {
            Ok(_) => checks.push(Check::ok(
                check,
                format!(
                    "token for {resource} in {} ms",
                    started.elapsed().as_millis()
                ),
            )),
            Err(error) => {
                checks.push(Check::failed(check, format!("{error:#}"), "az login"));
                return None;
            }
        }
    }
    Some(azure)
}

// ---------- kv ----------

pub(crate) fn kv_status(config: &Config) -> String {
    allowlist_status(config, "kv", ("vault", "vaults"), |azure| &azure.vaults)
}

/// The login and its two tokens, the inventory, and one page from each vault:
/// a vault Resource Graph lists can still refuse every data-plane call. Reads
/// names only, never a value.
pub(crate) fn kv_doctor(ctx: &Ctx) -> Vec<Check> {
    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    let Some(azure) = doctor_login(ctx, &mut checks, &[("vault token", VAULT)]) else {
        return checks;
    };
    let inventory = match inventory(ctx, &azure) {
        Ok(inventory) => inventory,
        Err(error) => {
            checks.push(Check::failed(
                "inventory",
                format!("{error:#}"),
                "az account list; check [azure] subscriptions",
            ));
            return checks;
        }
    };
    let vaults = crate::client::allowed(&inventory.vaults, &azure.vaults, |v| &v.name);
    checks.push(Check::ok(
        "inventory",
        format!("{} vaults in reach", vaults.len()),
    ));
    for name in crate::client::missing(&inventory.vaults, &azure.vaults, |v| &v.name) {
        checks.push(Check::failed(
            format!("vault {name}"),
            "not found by Resource Graph in the subscriptions in scope",
            "fix [azure] vaults or subscriptions; `agent-cli kv vault list` shows what is there",
        ));
    }
    for vault in &vaults {
        let check = format!("vault {}", vault.name);
        if ctx.remaining().is_err() {
            checks.push(Check::failed(
                check,
                "not checked: --timeout ran out",
                "agent-cli doctor kv --timeout 120",
            ));
            continue;
        }
        let started = std::time::Instant::now();
        let url = format!(
            "{}secrets?api-version={API_VERSION}&maxresults=1",
            base(vault)
        );
        checks.push(match get(ctx, vault, &url) {
            Ok(_) => Check::ok(
                check,
                format!("answered in {} ms", started.elapsed().as_millis()),
            ),
            Err(error) => Check::failed(
                check,
                format!("{error:#}"),
                "needs the Key Vault Secrets User role, and this IP allowed by the vault firewall",
            ),
        });
    }
    checks
}

// ---------- acr ----------

pub(crate) fn acr_status(config: &Config) -> String {
    allowlist_status(config, "acr", ("registry", "registries"), |azure| {
        &azure.registries
    })
}

/// The login and the registry token, the inventory, and the first catalog
/// page of each registry: the exchange is where a missing role shows.
pub(crate) fn acr_doctor(ctx: &Ctx) -> Vec<Check> {
    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    let Some(azure) = doctor_login(ctx, &mut checks, &[("registry token", REGISTRY)]) else {
        return checks;
    };
    let inventory = match inventory(ctx, &azure) {
        Ok(inventory) => inventory,
        Err(error) => {
            checks.push(Check::failed(
                "inventory",
                format!("{error:#}"),
                "az account list; check [azure] subscriptions",
            ));
            return checks;
        }
    };
    let registries = crate::client::allowed(&inventory.registries, &azure.registries, |r| &r.name);
    checks.push(Check::ok(
        "inventory",
        format!("{} registries in reach", registries.len()),
    ));
    for name in crate::client::missing(&inventory.registries, &azure.registries, |r| &r.name) {
        checks.push(Check::failed(
            format!("registry {name}"),
            "not found by Resource Graph in the subscriptions in scope",
            "fix [azure] registries or subscriptions; `agent-cli acr registry list` shows what is there",
        ));
    }
    for registry in &registries {
        let check = format!("registry {}", registry.name);
        if ctx.remaining().is_err() {
            checks.push(Check::failed(
                check,
                "not checked: --timeout ran out",
                "agent-cli doctor acr --timeout 120",
            ));
            continue;
        }
        let started = std::time::Instant::now();
        let probe = Session::new(ctx, registry)
            .and_then(|session| session.get(CATALOG_SCOPE, "_catalog?n=1"));
        checks.push(match probe {
            Ok(_) => Check::ok(check, format!("{} answered in {} ms", registry.login_server, started.elapsed().as_millis())),
            Err(error) => Check::failed(check, format!("{error:#}"), "needs AcrPull (or Container Registry Repository Catalog Lister on an ABAC registry)"),
        });
    }
    checks
}

// ---------- aks ----------

pub(crate) fn aks_status(config: &Config) -> String {
    if let Some(unset) = unset(config, "aks") {
        return unset;
    }
    match config.section::<Azure>("azure") {
        Ok(_) => String::new(),
        Err(_) => "aks config broken".to_owned(),
    }
}

/// The login, the clusters in reach, and `kubelogin` on PATH, which a cluster
/// with Entra ID sign-in needs.
pub(crate) fn aks_doctor(ctx: &Ctx) -> Vec<Check> {
    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    let Some(azure) = doctor_login(ctx, &mut checks, &[]) else {
        return checks;
    };
    checks.push(match inventory(ctx, &azure) {
        Ok(found) => Check::ok(
            "clusters",
            format!("{} AKS clusters in reach", found.clusters.len()),
        ),
        Err(error) => Check::failed(
            "clusters",
            format!("{error:#}"),
            "az account list; check [azure] subscriptions",
        ),
    });
    let mut version = program("kubelogin");
    version.arg("--version");
    checks.push(match ctx.read(version) {
        Ok(output) if output.status.success() => {
            Check::ok("kubelogin", first_line(&output.stdout).to_owned())
        }
        Ok(output) => Check::failed("kubelogin", first_line(&output.stderr).to_owned(), "reinstall kubelogin"),
        Err(error) => Check::failed(
            "kubelogin",
            format!("{error:#}"),
            "install kubelogin (https://azure.github.io/kubelogin/); a cluster with Entra ID sign-in needs it",
        ),
    });
    checks
}

// ---------- arm ----------

/// Nothing when `[azure]` parses: the subscriptions scope every Azure
/// domain, and the overview's config line has no room to say so for one.
pub(crate) fn arm_status(config: &Config) -> String {
    if let Some(unset) = unset(config, "arm") {
        return unset;
    }
    match config.section::<Azure>("azure") {
        Ok(_) => String::new(),
        Err(_) => "arm config broken".to_owned(),
    }
}

/// As arm's: net reads the same subscriptions, and its doctor is arm's.
pub(crate) fn net_status(config: &Config) -> String {
    if let Some(unset) = unset(config, "net") {
        return unset;
    }
    match config.section::<Azure>("azure") {
        Ok(_) => String::new(),
        Err(_) => "net config broken".to_owned(),
    }
}

/// The login, and the subscriptions it reaches within `[azure]
/// subscriptions`: every arm and net command runs over them.
pub(crate) fn arm_doctor(ctx: &Ctx) -> Vec<Check> {
    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    let Some(azure) = doctor_login(ctx, &mut checks, &[]) else {
        return checks;
    };
    let found = match crate::arm::subscriptions(ctx, &azure) {
        Ok(found) => found,
        Err(error) => {
            checks.push(Check::failed(
                "subscriptions",
                format!("{error:#}"),
                "az account list shows what the login sees",
            ));
            return checks;
        }
    };
    let guid = crate::arm::Subscription::guid;
    let kept = crate::client::allowed(&found, &azure.subscriptions, guid);
    checks.push(Check::ok(
        "subscriptions",
        format!("{} subscriptions in reach", kept.len()),
    ));
    for name in crate::client::missing(&found, &azure.subscriptions, guid) {
        checks.push(Check::failed(
            format!("subscription {name}"),
            "the login does not reach it",
            "fix [azure] subscriptions; `agent-cli arm subscription list` shows what is there",
        ));
    }
    checks
}

// ---------- aisearch ----------

pub(crate) fn aisearch_status(config: &Config) -> String {
    allowlist_status(config, "aisearch", ("service", "services"), |azure| {
        &azure.search_services
    })
}

/// The login, the services in reach, and for the first three the auth they
/// take and `GET /servicestats`: the cheapest call that proves it works.
pub(crate) fn aisearch_doctor(ctx: &Ctx) -> Vec<Check> {
    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    let Some(azure) = doctor_login(ctx, &mut checks, &[]) else {
        return checks;
    };
    let services = match crate::aisearch::reach(ctx, &azure, &[]) {
        Ok(services) => services,
        Err(error) => {
            checks.push(Check::failed(
                "inventory",
                format!("{error:#}"),
                "az account list; check [azure] subscriptions and search_services",
            ));
            return checks;
        }
    };
    checks.push(Check::ok(
        "inventory",
        format!("{} search services in reach", services.len()),
    ));
    for service in services.into_iter().take(3) {
        let check = format!("service {}", service.name);
        let auth = crate::aisearch::auth_mode(&service);
        let started = std::time::Instant::now();
        let probe = crate::aisearch::Search::new(ctx, service)
            .and_then(|search| search.get("/servicestats", crate::aisearch::Role::Definitions));
        checks.push(match probe {
            Ok(_) => Check::ok(
                check,
                format!(
                    "servicestats answered in {} ms (auth by {auth})",
                    started.elapsed().as_millis()
                ),
            ),
            Err(error) => Check::failed(
                check,
                format!("{error:#} (auth by {auth})"),
                "a token needs Reader (definitions) and Search Index Data Reader (documents); a key needs Contributor or Search Service Contributor to fetch it",
            ),
        });
    }
    checks
}

// ---------- lake ----------

/// As arm's: the overview's config line has no room for one more allowlist.
pub(crate) fn lake_status(config: &Config) -> String {
    if let Some(unset) = unset(config, "lake") {
        return unset;
    }
    match config.section::<Azure>("azure") {
        Ok(_) => String::new(),
        Err(_) => "lake config broken".to_owned(),
    }
}

/// The login and its storage token, the accounts in reach, and one call to
/// each account's Data Lake: listing one container proves the data plane
/// answers this address and the login holds a data role, or says which not.
pub(crate) fn lake_doctor(ctx: &Ctx) -> Vec<Check> {
    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    if doctor_login(
        ctx,
        &mut checks,
        &[("storage token", crate::client::STORAGE)],
    )
    .is_none()
    {
        return checks;
    }
    let lake = match crate::lake::Lake::load(ctx) {
        Ok(lake) => lake,
        Err(error) => {
            checks.push(Check::failed(
                "inventory",
                format!("{error:#}"),
                "az account list; check [azure] subscriptions and storage_accounts",
            ));
            return checks;
        }
    };
    checks.push(Check::ok(
        "inventory",
        format!("{} Data Lake accounts in reach", lake.accounts.len()),
    ));
    for account in &lake.accounts {
        let check = format!("account {}", account.id);
        if ctx.remaining().is_err() {
            checks.push(Check::failed(
                check,
                "not checked: --timeout ran out",
                "agent-cli doctor lake --timeout 120",
            ));
            continue;
        }
        let started = std::time::Instant::now();
        let url = format!(
            "https://{}.dfs.core.windows.net/?resource=account&maxResults=1",
            account.id
        );
        checks.push(match lake.get(&url) {
            Ok(_) => Check::ok(check, format!("answered in {} ms", started.elapsed().as_millis())),
            Err(error) => {
                let said = format!("{error:#}");
                let hint = if said.contains("control plane only") {
                    format!("needs a data role such as Storage Blob Data Reader (Owner or Contributor is control plane only); `agent-cli arm role list --scope {}` shows who has one", account.arm)
                } else if crate::client::refused_with(&error) == Some(403) {
                    "the account's firewall refused this address; `agent-cli net endpoint list` shows its private endpoints".to_owned()
                } else if said.contains("lookup") || said.contains("resolve") || said.contains("dns") {
                    "the name does not resolve here; `agent-cli net endpoint list` shows the private endpoints and their DNS".to_owned()
                } else {
                    "az login, then `agent-cli doctor lake`".to_owned()
                };
                Check::failed(check, said, hint)
            }
        });
    }
    checks
}

// ---------- entra ----------

/// As arm's: the tenant is the login's, and nothing is configured.
pub(crate) fn entra_status(config: &Config) -> String {
    if let Some(unset) = unset(config, "entra") {
        return unset;
    }
    match config.section::<Azure>("azure") {
        Ok(_) => String::new(),
        Err(_) => "entra config broken".to_owned(),
    }
}

/// The Graph token and what it says, then one cheap read for each kind of
/// command, a refusal naming what the login lacks and the commands it stops.
pub(crate) fn entra_doctor(ctx: &Ctx) -> Vec<Check> {
    use crate::client::{GRAPH, claims, text};
    use crate::entra::{BETA, Graph, V1};

    if !ctx.config().has_section("azure") {
        return Vec::new();
    }
    let mut checks = Vec::new();
    if doctor_login(ctx, &mut checks, &[("graph token", GRAPH)]).is_none() {
        return checks;
    }
    let claims = claims(ctx, GRAPH).ok().flatten().unwrap_or_default();
    let who = text(&claims["upn"]).or_else(|| text(&claims["oid"]));
    // An app-only login (a service principal's, a managed identity's) has
    // roles and no scopes, and no /me.
    let app_only = claims["scp"].is_null() && !claims["roles"].is_null();
    checks.push(Check::ok(
        "claims",
        format!(
            "tenant {}, signed in as {}, {}",
            text(&claims["tid"]).unwrap_or_else(|| "unknown".to_owned()),
            who.as_deref().unwrap_or("unknown"),
            text(&claims["scp"])
                .map(|scopes| format!("scopes {scopes}"))
                .or_else(|| claims["roles"]
                    .as_array()
                    .map(|roles| format!("app roles {roles:?}")))
                .unwrap_or_else(|| "no scopes named".to_owned()),
        ),
    ));
    let graph = Graph::new(ctx);
    let mut probe =
        |check: &str, read: &dyn Fn() -> anyhow::Result<serde_json::Value>, hint: &str| {
            let started = std::time::Instant::now();
            checks.push(match read() {
                Ok(_) => Check::ok(
                    check,
                    format!("answered in {} ms", started.elapsed().as_millis()),
                ),
                Err(error) => Check::failed(check, format!("{error:#}"), hint),
            });
        };
    if !app_only {
        probe(
            "member",
            &|| {
                let me = graph.get(&format!("{V1}/me?$select=id,userPrincipalName,userType"))?;
                if me["userType"] == "Guest" {
                    anyhow::bail!("the login is a guest, who cannot read the directory");
                }
                Ok(me)
            },
            "sign in as a member of the tenant: az login --tenant TENANT",
        );
    }
    if let Some(oid) = text(&claims["oid"]) {
        probe(
            "objects by id",
            &|| {
                Ok(serde_json::Value::Array(graph.by_ids(
                    std::slice::from_ref(&oid),
                    &["user", "servicePrincipal"],
                )?))
            },
            "`agent-cli entra principal list` and the names in `agent-cli arm role list` need Directory.Read.All or a member's rights",
        );
    }
    probe(
        "applications",
        &|| graph.get(&format!("{V1}/applications?$top=1&$select=id")),
        "`agent-cli entra app list` and `agent-cli entra app get` need Application.Read.All or a member's rights",
    );
    probe(
        "directory roles",
        &|| {
            graph.get(&format!(
                "{V1}/roleManagement/directory/roleAssignments?$top=1"
            ))
        },
        "`agent-cli entra role list` needs RoleManagement.Read.Directory or a member's rights",
    );
    probe(
        "audit log",
        &|| graph.get(&format!("{V1}/auditLogs/directoryAudits?$top=1")),
        "`agent-cli entra audit list` needs Reports Reader, Security Reader or Global Reader",
    );
    let hour = agent_cli_core::utc_time(agent_cli_core::now() - time::Duration::hours(1));
    probe(
        "sign-in log",
        &|| {
            graph.get(&format!(
                "{BETA}/auditLogs/signIns?$filter=createdDateTime%20ge%20{hour}&$top=1"
            ))
        },
        "`agent-cli entra signin list` needs Entra ID P1 or P2 and Reports Reader, Security Reader or Global Reader",
    );
    checks
}

#[cfg(test)]
mod tests {
    use agent_cli_core::testing::Answer;
    use serde_json::json;

    use super::*;
    use crate::testing::{self, exchanged, issued, listing, one_registry, two_vaults};

    #[test]
    fn doctor_checks_the_login_the_inventory_and_each_vault_without_reading_a_value() {
        let (ctx, transport) = testing::doctor_ctx(
            vec![
                two_vaults(),
                listing("kv-contoso-dev", &["db-password"]),
                Answer::status(
                    403,
                    r#"{"error":{"code":"Forbidden","message":"Client address is not authorized"}}"#,
                ),
            ],
            "[azure]\nvaults = [\"kv-contoso-dev\", \"kv-contoso-prod\", \"kv-gone\"]\n",
        );
        let checks = kv_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("vault token".to_owned(), true),
                ("inventory".to_owned(), true),
                ("vault kv-gone".to_owned(), false),
                ("vault kv-contoso-dev".to_owned(), true),
                ("vault kv-contoso-prod".to_owned(), false),
            ]
        );
        assert!(checks[5].detail.contains("firewall"), "{:?}", checks[5]);
        let sent = transport.sent();
        assert!(
            sent[1..]
                .iter()
                .all(|sent| sent.url.ends_with("secrets?api-version=7.4&maxresults=1"))
        );

        let (ctx, _) = testing::doctor_ctx(vec![], "");
        assert!(kv_doctor(&ctx).is_empty(), "no [azure], nothing to check");
    }

    #[test]
    fn the_overview_counts_the_allowlist_from_config_alone() {
        let config = |toml: &str| Config::parse("c.toml", Some(toml), Vec::new());
        assert_eq!(
            kv_status(&config("[azure]\nvaults = [\"a\", \"b\", \"c\"]\n")),
            "kv 3 vaults"
        );
        assert_eq!(
            kv_status(&config("[azure]\nvaults = \"a\"\n")),
            "kv 1 vault"
        );
        assert_eq!(kv_status(&config("")), "kv all vaults");
        assert_eq!(
            kv_status(&config("[azure]\nvault = \"typo\"\n")),
            "kv config broken"
        );
        assert_eq!(
            acr_status(&config("[azure]\nregistries = \"contosoacr\"\n")),
            "acr 1 registry"
        );
    }

    #[test]
    fn doctor_reads_one_catalog_page_per_registry() {
        let (ctx, transport) = testing::doctor_ctx(
            vec![
                one_registry(),
                exchanged(),
                issued("t"),
                Answer::json(&json!({"repositories": ["team/api"]})),
            ],
            "[azure]\n",
        );
        let checks = acr_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("registry token".to_owned(), true),
                ("inventory".to_owned(), true),
                ("registry contosoacr".to_owned(), true),
            ]
        );
        assert_eq!(
            transport.sent()[3].url,
            "https://contosoacr.azurecr.io/acr/v1/_catalog?n=1"
        );
    }

    #[test]
    fn doctor_counts_the_clusters_and_finds_kubelogin() {
        let (ctx, _) = testing::doctor_ctx(
            vec![testing::inventory(vec![testing::cluster(
                "aks-contoso-dev",
            )])],
            "[azure]\n",
        );
        let checks = aks_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("clusters".to_owned(), true),
                ("kubelogin".to_owned(), true),
            ]
        );
        assert_eq!(checks[1].detail, "1 AKS clusters in reach");
        assert_eq!(checks[2].detail, "kubelogin version v0.1.4-fake");
    }

    #[test]
    fn doctor_counts_the_subscriptions_in_reach_and_names_one_it_cannot_see() {
        let (ctx, _) = testing::doctor_ctx(
            vec![Answer::json(&json!({"value": [
                {"subscriptionId": "00000000-0000-4000-8000-000000000001", "displayName": "contoso-prod",
                 "state": "Enabled", "tenantId": "t"}]}))],
            "[azure]\nsubscriptions = [\"00000000-0000-4000-8000-000000000001\", \"00000000-0000-4000-8000-0000000000ff\"]\n",
        );
        let checks = arm_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("subscriptions".to_owned(), true),
                (
                    "subscription 00000000-0000-4000-8000-0000000000ff".to_owned(),
                    false
                ),
            ]
        );
        assert_eq!(checks[1].detail, "1 subscriptions in reach");
    }

    #[test]
    fn doctor_lists_one_container_per_account_and_names_the_data_role_when_refused() {
        let (ctx, transport) = testing::doctor_ctx(
            vec![
                testing::inventory(vec![
                    testing::storage("contosolake"),
                    testing::storage("contosolakedev"),
                ]),
                Answer::json(&json!({"filesystems": [{"name": "raw"}]})),
                Answer::status(
                    403,
                    r#"{"error":{"code":"AuthorizationPermissionMismatch","message":"This request is not authorized to perform this operation using this permission."}}"#,
                ),
            ],
            "[azure]\nparallel = 1\n",
        );
        let checks = lake_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("storage token".to_owned(), true),
                ("inventory".to_owned(), true),
                ("account contosolake".to_owned(), true),
                ("account contosolakedev".to_owned(), false),
            ]
        );
        assert!(
            checks[4]
                .hint
                .as_deref()
                .unwrap()
                .contains("`agent-cli arm role list --scope /subscriptions/"),
            "{:?}",
            checks[4]
        );
        assert_eq!(
            transport.sent()[1].url,
            "https://contosolake.dfs.core.windows.net/?resource=account&maxResults=1"
        );
        let config = |toml: &str| Config::parse("c.toml", Some(toml), Vec::new());
        assert_eq!(
            lake_status(&config("[azure]\nstorage_accounts = \"contosolake\"\n")),
            ""
        );
        assert_eq!(
            lake_status(&config("[azure]\nstorage_account = \"typo\"\n")),
            "lake config broken"
        );
    }

    #[test]
    fn doctor_probes_each_search_service_with_the_auth_it_takes() {
        let refused = || {
            Answer::status(
                403,
                r#"{"error":{"code":"","message":"Authorization failed."}}"#,
            )
        };
        let (ctx, transport) = testing::doctor_ctx(
            vec![
                testing::inventory(vec![
                    testing::search_service("srch-contoso-dev", "apiKeyOnly"),
                    testing::search_service("srch-contoso-prod", "aadOrApiKey"),
                ]),
                testing::admin_keys(),
                Answer::json(&json!({"counters": {}})),
                refused(),
                testing::admin_keys(),
                refused(),
            ],
            "[azure]\nparallel = 1\n",
        );
        let checks = aisearch_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("inventory".to_owned(), true),
                ("service srch-contoso-dev".to_owned(), true),
                ("service srch-contoso-prod".to_owned(), false),
            ]
        );
        assert!(
            checks[2].detail.ends_with("(auth by key)"),
            "{:?}",
            checks[2]
        );
        assert!(
            checks[3]
                .detail
                .contains("needs Reader or Search Service Contributor")
                && checks[3].detail.contains("its admin key was refused too"),
            "{:?}",
            checks[3]
        );
        assert_eq!(
            transport.sent().len(),
            6,
            "one fallback to the key, no more"
        );
        let config = |toml: &str| Config::parse("c.toml", Some(toml), Vec::new());
        assert_eq!(
            aisearch_status(&config("[azure]\nsearch_services = [\"a\", \"b\"]\n")),
            "aisearch 2 services"
        );
        assert_eq!(aisearch_status(&config("")), "aisearch all services");
    }

    #[test]
    fn doctor_entra_names_the_commands_a_missing_role_or_licence_stops() {
        let refused = |message: &str| {
            Answer::status(
                403,
                format!(
                    r#"{{"error":{{"code":"Authorization_RequestDenied","message":"{message}"}}}}"#
                ),
            )
        };
        let (ctx, transport) = testing::doctor_ctx(
            vec![
                Answer::json(
                    &json!({"id": "u", "userPrincipalName": "ops@contoso.example", "userType": "Member"}),
                ),
                Answer::json(&json!({"value": []})),
                Answer::json(&json!({"value": []})),
                refused("User isn't in the allowed roles."),
                refused("Neither tenant is B2C or tenant doesn't have premium license"),
            ],
            "[azure]\n",
        );
        let checks = entra_doctor(&ctx);
        assert_eq!(
            testing::rows(&checks),
            [
                ("az login".to_owned(), true),
                ("graph token".to_owned(), true),
                ("claims".to_owned(), true),
                ("member".to_owned(), true),
                ("applications".to_owned(), true),
                ("directory roles".to_owned(), true),
                ("audit log".to_owned(), false),
                ("sign-in log".to_owned(), false),
            ]
        );
        assert!(
            checks[6]
                .hint
                .as_deref()
                .unwrap()
                .contains("`agent-cli entra audit list`")
        );
        assert!(checks[7].hint.as_deref().unwrap().contains("P1 or P2"));
        assert!(
            transport.sent()[4].url.starts_with(
                "https://graph.microsoft.com/beta/auditLogs/signIns?$filter=createdDateTime%20ge%20"
            ),
            "{}",
            transport.sent()[4].url
        );
        let config = |toml: &str| Config::parse("c.toml", Some(toml), Vec::new());
        assert_eq!(entra_status(&config("[azure]\n")), "");
        assert_eq!(
            entra_status(&config("[azure]\nvault = 1\n")),
            "entra config broken"
        );
    }
}
