//! What `arm rest run` stands on: the planes a call may go to (each one's
//! hosts and token audience), a target read into a URL on one, which calls
//! only read, and the 202 polls and nextLinks after, each held to the plane.
//!
//! The token is the plane's, and goes only to the plane's hosts: the URL
//! asked, every `Location` and `Azure-AsyncOperation` polled, every
//! `nextLink` followed. ARM's `list*` POSTs read (ARM's own convention);
//! those whose name says key, credential, secret, SAS or connection string
//! answer with one, and are reveals.

pub(crate) mod run;

use std::time::{Duration, Instant};

use agent_cli_core::{Ctx, Effect, Exit, Failure, Method, Mint, Request, Response, host_under};
use anyhow::{Result, bail};
use serde_json::Value;

use crate::arm::resource::{Target, allowed, any, api_version, portal, target};
use crate::arm::{scope, subscriptions};
use crate::client::{ARM, GRAPH, LOG_ANALYTICS, SERVICE_BUS, STORAGE, VAULT, text};
use crate::config::Azure;

/// Whose API a call goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Plane {
    Arm,
    Graph,
    Loganalytics,
    Kv,
    Storage,
    Servicebus,
}

const PLANES: [Plane; 6] = [
    Plane::Arm,
    Plane::Graph,
    Plane::Loganalytics,
    Plane::Kv,
    Plane::Storage,
    Plane::Servicebus,
];

impl Plane {
    /// The hosts its token may go to; a leading dot needs a name under it.
    fn hosts(self) -> &'static [&'static str] {
        match self {
            Self::Arm => &["management.azure.com"],
            Self::Graph => &["graph.microsoft.com"],
            Self::Loganalytics => &["api.loganalytics.io"],
            Self::Kv => &[".vault.azure.net"],
            Self::Storage => &[
                ".blob.core.windows.net",
                ".dfs.core.windows.net",
                ".file.core.windows.net",
                ".queue.core.windows.net",
                ".table.core.windows.net",
            ],
            Self::Servicebus => &[".servicebus.windows.net"],
        }
    }

    pub(crate) fn audience(self) -> &'static str {
        match self {
            Self::Arm => ARM,
            Self::Graph => GRAPH,
            Self::Loganalytics => LOG_ANALYTICS,
            Self::Kv => VAULT,
            Self::Storage => STORAGE,
            Self::Servicebus => SERVICE_BUS,
        }
    }

    /// Where a bare path goes; `None` for a plane of many hosts, which a
    /// call names in its URL.
    fn base(self) -> Option<&'static str> {
        match self {
            Self::Arm => Some("https://management.azure.com"),
            Self::Graph => Some("https://graph.microsoft.com"),
            Self::Loganalytics => Some("https://api.loganalytics.io"),
            _ => None,
        }
    }

    fn name(self) -> String {
        format!("{self:?}").to_ascii_lowercase()
    }

    pub(crate) fn holds(self, url: &str) -> bool {
        self.hosts().iter().any(|host| host_under(url, host))
    }

    /// `url` when the plane's token may go there: a URL the service handed
    /// back (a poll, a nextLink) gets nothing anywhere else.
    pub(crate) fn pinned(self, url: &str) -> Result<&str> {
        if !self.holds(url) {
            bail!(
                "{url} is not on the {} plane; its token is not sent there",
                self.name()
            );
        }
        Ok(url)
    }
}

/// Where `raw` points, as an https URL on one plane: an https URL on
/// `plane` (or, without one, on whichever plane holds its host), a portal
/// link, a path on `plane`'s one host (`{sub}` filled in on ARM), or a name
/// Resource Graph finds.
pub(crate) fn locate(
    ctx: &Ctx,
    azure: &Azure,
    raw: &str,
    plane: Option<Plane>,
    subscription: Option<&str>,
) -> Result<(Plane, String)> {
    let raw = raw.trim();
    let planes = || {
        PLANES
            .iter()
            .map(|plane| format!("{} ({})", plane.name(), plane.hosts().join(", ")))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let (plane, url) = if raw.starts_with("https://portal.azure.") {
        let id = portal(raw).ok_or_else(|| {
            Failure::usage(format!("{raw} is a portal link that names no resource"))
        })?;
        (
            plane.unwrap_or(Plane::Arm),
            format!("https://management.azure.com{id}"),
        )
    } else if raw.starts_with("https://") {
        let held = PLANES.into_iter().find(|held| held.holds(raw));
        match (plane, held) {
            (Some(plane), _) if !plane.holds(raw) => {
                return Err(Failure::usage(format!(
                    "{raw} is not on the {} plane's hosts ({}); its token goes nowhere else",
                    plane.name(),
                    plane.hosts().join(", ")
                ))
                .into());
            }
            (Some(plane), _) | (None, Some(plane)) => (plane, raw.to_owned()),
            (None, None) => {
                return Err(Failure::usage(format!(
                    "no plane's token goes to {raw}; the planes: {}",
                    planes()
                ))
                .hint("for another API: agent-cli http request run METHOD URL")
                .into());
            }
        }
    } else if raw.starts_with('/') || raw.to_ascii_lowercase().starts_with("subscriptions/") {
        let plane = plane.unwrap_or(Plane::Arm);
        let Some(base) = plane.base() else {
            return Err(Failure::usage(format!(
                "the {} plane is many hosts ({}); give the full https:// URL",
                plane.name(),
                plane.hosts().join(", ")
            ))
            .into());
        };
        let path = if raw.starts_with('/') {
            raw.to_owned()
        } else {
            format!("/{raw}")
        };
        (plane, format!("{base}{path}"))
    } else if !raw.is_empty() && !raw.contains('/') && plane.is_none_or(|plane| plane == Plane::Arm)
    {
        let found = any(ctx, azure, raw, None)?;
        (
            Plane::Arm,
            format!("https://management.azure.com{}", found.id),
        )
    } else {
        return Err(Failure::usage(format!(
            "{raw:?} is not an ARM id, a resource's name or portal link, a /path or an https:// URL"
        ))
        .hint("the ids are what this prints: agent-cli arm resource list")
        .into());
    };
    if plane != Plane::Arm {
        return Ok((plane, url));
    }
    let mut url = url;
    for placeholder in ["{sub}", "{subscriptionId}"] {
        if url.contains(placeholder) {
            url = url.replace(placeholder, &one_subscription(ctx, azure, subscription)?);
        }
    }
    if let Some(guid) = path_target(&url).and_then(|held| held.subscription)
        && !allowed(azure, &guid)
    {
        ctx.note(format!(
            "[{guid} is outside [azure] subscriptions; called because the target names it]"
        ));
    }
    Ok((plane, url))
}

/// The subscription `{sub}` stands for: `--subscription`'s, else the only
/// one in scope.
fn one_subscription(ctx: &Ctx, azure: &Azure, flag: Option<&str>) -> Result<String> {
    if flag.is_some() {
        let found = scope(ctx, azure, flag)?;
        return Ok(found.first().cloned().unwrap_or_default());
    }
    let mut guids: Vec<String> = azure
        .subscriptions
        .iter()
        .map(|guid| guid.trim().to_owned())
        .filter(|guid| !guid.is_empty())
        .collect();
    if guids.is_empty() {
        guids = subscriptions(ctx, azure)?
            .iter()
            .map(|held| held.guid().to_owned())
            .collect();
    }
    let picked = agent_cli_core::pick("subscription", "--subscription", None, &guids, |held| {
        held.as_str()
    })
    .map_err(|failure| failure.hint("agent-cli arm subscription list"))?;
    Ok(picked.clone())
}

/// The ARM id in a management.azure.com URL, read into its place and type.
fn path_target(url: &str) -> Option<Target> {
    let path = url
        .strip_prefix("https://management.azure.com")?
        .split(['?', '#'])
        .next()?;
    target(path)
}

/// Whether the URL's query already names an api-version.
fn versioned(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        key.eq_ignore_ascii_case("api-version")
            .then(|| value.to_owned())
    })
}

/// `url` with its api-version: the one it holds, `--api-version`, Key
/// Vault's 7.4, or on ARM the newest stable one the provider lists for the
/// type (an action's type is its path without the action).
pub(crate) fn with_version(
    ctx: &Ctx,
    azure: &Azure,
    plane: Plane,
    url: String,
    method: Method,
    flag: Option<&str>,
) -> Result<String> {
    let version = match (versioned(&url), flag) {
        (Some(held), Some(flag)) if !held.eq_ignore_ascii_case(flag) => {
            return Err(Failure::usage(format!(
                "the URL asks api-version {held}, and --api-version says {flag}"
            ))
            .into());
        }
        (Some(_), _) => return Ok(url),
        (None, Some(flag)) => flag.to_owned(),
        (None, None) if plane == Plane::Kv => crate::kv::API_VERSION.to_owned(),
        (None, None) if plane == Plane::Arm => {
            let path = url
                .trim_start_matches("https://management.azure.com")
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .trim_end_matches('/');
            let typed = match method {
                Method::Post => path.rsplit_once('/').map_or(path, |(head, _)| head),
                _ => path,
            };
            let Some(found) = target(typed) else {
                return Err(Failure::usage(format!(
                    "{path} names no resource type to find an api-version for"
                ))
                .hint("name one: --api-version 2024-01-01")
                .into());
            };
            let (version, preview) = api_version(ctx, azure, &found)?;
            if preview {
                ctx.note(format!(
                    "[{} has only preview api-versions; called with {version}]",
                    found.kind()
                ));
            }
            version
        }
        (None, None) => return Ok(url),
    };
    let joint = if url.contains('?') { '&' } else { '?' };
    Ok(format!("{url}{joint}api-version={version}"))
}

/// What a call does, by its method and, for an ARM POST, its action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Read,
    /// A read that answers with a key, credential or connection string.
    Reveal,
    Change(Effect),
}

/// Words in an ARM action's name (or, for `…/appsettings/list`, its
/// parent's) that say it answers with a secret.
const REVEALING: &[&str] = &[
    "key",
    "credential",
    "secret",
    "connectionstring",
    "sas",
    "sharedaccesssignature",
    "kubeconfig",
    "password",
    "token",
    "appsettings",
    "authsettings",
    "azurestorageaccounts",
];

/// ARM POST actions that are hard to undo: a key regenerated, a vault
/// purged, a VM stopped mid-request.
const DESTRUCTIVE: &[&str] = &[
    "regenerate",
    "purge",
    "delete",
    "failover",
    "revoke",
    "restart",
    "stop",
    "deallocate",
    "poweroff",
    "reimage",
];

/// True when the URL's final action (or its parent, for `…/appsettings/list`)
/// names a key, credential, secret or kubeconfig.
pub(crate) fn looks_revealing(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let mut segments = path.rsplit('/').map(str::to_ascii_lowercase);
    let action = segments.next().unwrap_or_default();
    let parent = segments.next().unwrap_or_default();
    REVEALING
        .iter()
        .any(|word| action.contains(word) || parent.contains(word))
}

/// True for a Key Vault `GET /secrets/<name>` or `/secrets/<name>/<version>`
/// (not `/secrets` list or `/secrets/<name>/versions`), which answers with the
/// secret's plaintext `value`.
fn kv_secret_value(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/').map(|(_, p)| p))
        .unwrap_or_default()
        .trim_matches('/');
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    matches!(parts.as_slice(), [s, _] if s.eq_ignore_ascii_case("secrets"))
        || matches!(
            parts.as_slice(),
            [s, _, ver] if s.eq_ignore_ascii_case("secrets") && !ver.eq_ignore_ascii_case("versions")
        )
}

pub(crate) fn classify(method: Method, plane: Plane, url: &str) -> Class {
    match method {
        Method::Get if plane == Plane::Kv && kv_secret_value(url) => Class::Reveal,
        Method::Get | Method::Head | Method::Options | Method::Query => Class::Read,
        Method::Delete => Class::Change(Effect::Destructive),
        Method::Put | Method::Patch => Class::Change(Effect::Write),
        Method::Post if plane != Plane::Arm => Class::Change(Effect::Write),
        Method::Post => {
            let path = url
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .trim_end_matches('/');
            let mut segments = path.rsplit('/').map(str::to_ascii_lowercase);
            let action = segments.next().unwrap_or_default();
            let parent = segments.next().unwrap_or_default();
            if action.starts_with("list") {
                let named = if action == "list" { &parent } else { &action };
                if REVEALING.iter().any(|word| named.contains(word)) {
                    Class::Reveal
                } else {
                    Class::Read
                }
            } else if DESTRUCTIVE.iter().any(|word| action.starts_with(word)) {
                Class::Change(Effect::Destructive)
            } else {
                Class::Change(Effect::Write)
            }
        }
    }
}

/// What a poll waits when the service sends no `Retry-After`.
const POLL: Duration = Duration::from_secs(5);
/// What a wait leaves of the deadline for its last poll and its answer.
const MARGIN: Duration = Duration::from_secs(2);

fn retry_after(answer: &Response) -> Duration {
    answer
        .header("retry-after")
        .and_then(|seconds| seconds.trim().parse().ok())
        .map_or(POLL, |seconds: u64| Duration::from_secs(seconds.max(1)))
}

/// A long-running call's end: `answer` itself unless it is a 202 (or a 201
/// with an `Azure-AsyncOperation`), else its status polled until it ends,
/// then the result (`Location`'s answer, the resource after a PUT or
/// PATCH, else the final status), all within the deadline.
pub(crate) fn settle(
    ctx: &Ctx,
    plane: Plane,
    mint: Mint,
    answer: Response,
    method: Method,
    url: &str,
) -> Result<Response> {
    let operation = answer.header("azure-asyncoperation").map(str::to_owned);
    let mut location = answer.header("location").map(str::to_owned);
    let running = answer.status == 202 || (answer.status == 201 && operation.is_some());
    let Some(mut poll) = operation.clone().or_else(|| location.clone()) else {
        return Ok(answer);
    };
    if !running {
        return Ok(answer);
    }
    let begun = Instant::now();
    let mut wait = retry_after(&answer);
    loop {
        let left = ctx.deadline().saturating_duration_since(Instant::now());
        if left <= MARGIN {
            return Err(Failure::timed_out(format!(
                "{} {url} is still running after {}s; it goes on in Azure",
                method.wire(),
                begun.elapsed().as_secs()
            ))
            .hint(format!(
                "agent-cli arm rest run GET '{poll}'  (its status now; or give it longer with --timeout)"
            ))
            .into());
        }
        std::thread::sleep(wait.min(left - MARGIN));
        let got = ctx.read(Request::get(plane.pinned(&poll)?).auth(mint))?;
        wait = retry_after(&got);
        if operation.is_none() {
            if got.status != 202 {
                return Ok(got);
            }
            if let Some(next) = got.header("location") {
                poll = next.to_owned();
            }
            continue;
        }
        if let Some(next) = got.header("location") {
            location = Some(next.to_owned());
        }
        let body = got.json()?;
        let state = text(&body["status"])
            .unwrap_or_default()
            .to_ascii_lowercase();
        match state.as_str() {
            "succeeded" => {
                let result = match (&location, method) {
                    (Some(location), _) => location.clone(),
                    (None, Method::Put | Method::Patch) => url.to_owned(),
                    _ => return Ok(got),
                };
                return ctx.read(Request::get(plane.pinned(&result)?).auth(mint));
            }
            "failed" | "canceled" | "cancelled" => {
                let why = text(&body["error"]["message"]).unwrap_or_else(|| state.clone());
                return Err(Failure::new(
                    Exit::Failed,
                    format!("{} {url} ended {state}: {why}", method.wire()),
                )
                .with_data(&body)
                .into());
            }
            _ => {}
        }
    }
}

/// The value array's next page link, as ARM (`nextLink`) or Graph
/// (`@odata.nextLink`) writes it.
pub(crate) fn next_link(page: &Value) -> Option<String> {
    text(&page["nextLink"]).or_else(|| text(&page["@odata.nextLink"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "https://management.azure.com/subscriptions/s/resourceGroups/g/providers/Microsoft.Web/sites/app-contoso";

    #[test]
    fn an_arm_post_reads_reveals_or_changes_by_its_action() {
        let post = |tail: &str| {
            classify(
                Method::Post,
                Plane::Arm,
                &format!("{SITE}{tail}?api-version=1"),
            )
        };
        assert_eq!(post("/config/appsettings/list"), Class::Reveal);
        assert_eq!(post("/listKeys"), Class::Reveal);
        assert_eq!(post("/listClusterUserCredential"), Class::Reveal);
        assert_eq!(post("/listConnectionStrings"), Class::Reveal);
        assert_eq!(post("/config/metadata/list"), Class::Read);
        assert_eq!(post("/listUsages"), Class::Read);
        assert_eq!(post("/regenerateKey"), Class::Change(Effect::Destructive));
        assert_eq!(post("/restart"), Class::Change(Effect::Destructive));
        assert_eq!(post("/start"), Class::Change(Effect::Write));
        assert_eq!(
            classify(
                Method::Post,
                Plane::Graph,
                "https://graph.microsoft.com/v1.0/$batch"
            ),
            Class::Change(Effect::Write)
        );
        assert_eq!(
            classify(Method::Delete, Plane::Arm, SITE),
            Class::Change(Effect::Destructive)
        );
        assert_eq!(classify(Method::Head, Plane::Arm, SITE), Class::Read);
    }

    #[test]
    fn a_plane_holds_only_its_own_hosts() {
        assert!(Plane::Kv.holds("https://kv-contoso.vault.azure.net/secrets"));
        assert!(!Plane::Kv.holds("https://vault.azure.net/secrets"));
        assert!(!Plane::Arm.holds("https://management.azure.com.contoso.example/x"));
        assert!(Plane::Storage.holds("https://contosolake.dfs.core.windows.net/raw"));
        assert!(!Plane::Storage.holds("https://contoso.database.windows.net/"));
        assert!(
            Plane::Loganalytics
                .pinned("https://example.com/v1")
                .is_err()
        );
    }

    #[test]
    fn an_api_version_already_in_the_url_is_found_in_any_case() {
        assert_eq!(
            versioned(&format!("{SITE}?x=1&Api-Version=2024-01-01")).as_deref(),
            Some("2024-01-01")
        );
        assert_eq!(versioned(SITE), None);
    }
}
