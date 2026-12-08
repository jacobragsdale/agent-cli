//! What every Azure domain shares: `az` tokens and the hosts they may go to,
//! child processes, allowlists, bounded fan-out, and reading service stamps.

use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use agent_cli_core::{Ctx, Failure, Mint, Request, Response, Secret, host_under};
use anyhow::{Result, bail};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The ARM audience. The trailing slash is part of it: ARM refuses a token
/// minted for the same URL without one.
pub(crate) const ARM: &str = "https://management.azure.com/";
pub(crate) const VAULT: &str = "https://vault.azure.net";
/// What `az acr` itself asks for. Not ARM's: a hardened registry turns off
/// `azureADAuthenticationAsArmPolicy` and refuses an ARM-scoped token.
pub(crate) const REGISTRY: &str = "https://containerregistry.azure.net";
/// AI Search's data plane, without a trailing slash, as `az` asks for it.
pub(crate) const SEARCH: &str = "https://search.azure.com";
/// Storage's data plane (Data Lake, Blob), as `az storage --auth-mode login` asks.
pub(crate) const STORAGE: &str = "https://storage.azure.com/";
/// Microsoft Graph: entra, and a principal's groups and names elsewhere.
pub(crate) const GRAPH: &str = "https://graph.microsoft.com/";
/// Log Analytics' query API (`arm log run`), as `az monitor log-analytics` asks.
pub(crate) const LOG_ANALYTICS: &str = "https://api.loganalytics.io";
/// Service Bus and Event Hubs' data plane.
pub(crate) const SERVICE_BUS: &str = "https://servicebus.azure.net";

/// `az`'s token for `resource` (`Setup::with_token` stands in for it in tests).
pub(crate) fn az_token(ctx: &Ctx, resource: &str, fresh: bool) -> Result<Secret> {
    ctx.az_token(resource, fresh)
}

/// The `Request::auth` hook for an `az` token.
pub(crate) fn bearer<'a>(ctx: &'a Ctx, resource: &'a str) -> impl Fn(bool) -> Result<Secret> + 'a {
    move |fresh| {
        let token = az_token(ctx, resource, fresh)?;
        Ok(Secret::new(format!("Bearer {}", token.expose())))
    }
}

/// A child process (`az`, `kubelogin`, `kubectl`). Tests put the repo's
/// `scripts/fake` first on its PATH: none of the three is usable where they
/// run.
pub(crate) fn program(name: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(name);
    #[cfg(test)]
    command.env(
        "PATH",
        format!(
            "{}/../../scripts/fake:{}",
            env!("CARGO_MANIFEST_DIR"),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    command
}

/// The resources an allowlist names, in its order, matched without regard to
/// case. An empty (or all-blank) allowlist keeps everything.
pub(crate) fn allowed<T: Clone>(
    found: &[T],
    names: &[String],
    name_of: impl Fn(&T) -> &str,
) -> Vec<T> {
    let names: Vec<&str> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return found.to_vec();
    }
    let mut kept: Vec<T> = Vec::new();
    for wanted in names {
        if let Some(held) = found
            .iter()
            .find(|held| name_of(held).eq_ignore_ascii_case(wanted))
            // The same vault named twice, in two spellings, is read once.
            && !kept.iter().any(|already| name_of(already) == name_of(held))
        {
            kept.push(held.clone());
        }
    }
    kept
}

/// The names in `names` that nothing in `found` answers to.
pub(crate) fn missing<T>(
    found: &[T],
    names: &[String],
    name_of: impl Fn(&T) -> &str,
) -> Vec<String> {
    names
        .iter()
        .map(|name| name.trim())
        .filter(|wanted| {
            !wanted.is_empty()
                && !found
                    .iter()
                    .any(|held| name_of(held).eq_ignore_ascii_case(wanted))
        })
        .map(str::to_owned)
        .collect()
}

/// What `narrow` calls a kind of resource: the noun, the `[azure]` key, the
/// flag, and the domain's doctor.
#[derive(Clone, Copy)]
pub(crate) struct Kind {
    pub noun: &'static str,
    pub key: &'static str,
    pub flag: &'static str,
    pub domain: &'static str,
}

/// The resources a command reads: the `[azure]` allowlist first, then the
/// command's own flag within it. A flag naming something the login cannot
/// reach, or the allowlist leaves out, is a usage error that lists what is
/// there; an allowlist that reaches nothing is a setup error, never an empty
/// answer.
pub(crate) fn narrow<T: Clone>(
    found: &[T],
    configured: &[String],
    only: &[String],
    kind: Kind,
    name_of: impl Fn(&T) -> &str + Copy,
) -> Result<Vec<T>> {
    let reachable = allowed(found, configured, name_of);
    let names = |items: &[T]| {
        let names: Vec<&str> = items.iter().map(name_of).collect();
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    };
    if reachable.is_empty() && configured.iter().any(|name| !name.trim().is_empty()) {
        return Err(Failure::setup(format!(
            "the login reaches none of [azure] {} ({})",
            kind.key,
            configured.join(", ")
        ))
        .hint(format!(
            "agent-cli doctor {} shows what the login reaches",
            kind.domain
        ))
        .into());
    }
    let gone = missing(&reachable, only, name_of);
    if let Some(name) = gone.first() {
        let why = if missing(found, only, name_of).contains(name) {
            "the login reaches no"
        } else {
            "[azure] leaves out the"
        };
        return Err(Failure::usage(format!(
            "{why} {} {name}; {} takes one of: {}",
            kind.noun,
            kind.flag,
            names(&reachable)
        ))
        .into());
    }
    Ok(allowed(&reachable, only, name_of))
}

/// Runs `read` over `items` on up to `limit` threads, one result per item in
/// the items' order. Ported from az-tui's pool: scoped threads and one
/// counter, which is all a bounded walk over a slice needs.
pub(crate) fn parallel<T: Sync, R: Send>(
    items: &[T],
    limit: usize,
    read: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            let result = read(item);
            results
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())[index] = Some(result);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..limit.clamp(1, items.len().max(1)) {
            scope.spawn(work);
        }
        work();
    });
    results
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .into_iter()
        .flatten()
        .collect()
}

/// The first `limit` rows, with a note when there were more.
pub(crate) fn limited<T>(ctx: &Ctx, mut rows: Vec<T>, limit: usize) -> Vec<T> {
    if rows.len() > limit {
        ctx.note(format!("[{limit} of {}; --limit N]", rows.len()));
        rows.truncate(limit);
    }
    rows
}

/// A unix second, as a vault writes its attributes, in RFC 3339 UTC. `null`
/// is not 1970.
pub(crate) fn from_unix(value: &serde_json::Value) -> Option<String> {
    OffsetDateTime::from_unix_timestamp(value.as_i64()?)
        .ok()
        .map(agent_cli_core::utc_time)
}

/// An RFC 3339 stamp as a registry writes it, in UTC whole seconds.
pub(crate) fn stamp(value: &serde_json::Value) -> Option<String> {
    parse_stamp(value.as_str()?).map(agent_cli_core::utc_time)
}

pub(crate) fn parse_stamp(raw: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(raw.trim(), &Rfc3339)
        .ok()
        .map(|instant| instant.to_offset(time::UtcOffset::UTC))
}

/// One string that was actually there: trimmed, and blank counts as absent.
pub(crate) fn text(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|held| !held.is_empty())
        .map(str::to_owned)
}

/// One round of percent-decoding, as portal links need; a malformed escape
/// stays as written.
pub(crate) fn decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |byte: u8| (byte as char).to_digit(16);
        if bytes[at] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(at + 1).and_then(|b| hex(*b)),
                bytes.get(at + 2).and_then(|b| hex(*b)),
            )
        {
            out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A GUID's shape: an object id, an app (client) id or a tenant, which no
/// name in the way of one is.
pub(crate) fn guid(raw: &str) -> bool {
    raw.len() == 36
        && raw.char_indices().all(|(at, held)| match at {
            8 | 13 | 18 | 23 => held == '-',
            _ => held.is_ascii_hexdigit(),
        })
}

/// The claims of the az login's token for `resource`, decoded here and
/// never verified: who `@me` is (`oid`, `upn`) and what it may do (`scp`,
/// `roles`). `None` when the token is no JWT.
pub(crate) fn claims(ctx: &Ctx, resource: &str) -> Result<Option<Value>> {
    let token = az_token(ctx, resource, false)?;
    Ok(token
        .expose()
        .split('.')
        .nth(1)
        .and_then(base64url)
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()))
}

fn base64url(raw: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut held, mut count) = (0_u32, 0);
    for byte in raw.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        held = held << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((held >> count) as u8);
            held &= (1 << count) - 1;
        }
    }
    Some(out)
}

/// A URL ARM handed back (a `Location` to poll), refused unless it is
/// ARM's: the token goes nowhere else.
pub(crate) fn arm_only(url: &str) -> Result<&str> {
    if !host_under(url, "management.azure.com") {
        bail!("{url} is not ARM; the ARM token is not sent there");
    }
    Ok(url)
}

/// What a poll waits when ARM sends no `Retry-After`.
const POLL: Duration = Duration::from_secs(5);
/// What a wait leaves of the deadline for its last poll and its answer.
const MARGIN: Duration = Duration::from_secs(2);

/// A long-running ARM call's result: `answer`'s body when it is no 202 and
/// `done` holds for it, else its `Location` polled (the token only on ARM)
/// until that is so, as often as `Retry-After` says. `None` when the
/// deadline comes first; the operation goes on in Azure.
pub(crate) fn settle(
    ctx: &Ctx,
    mut answer: Response,
    mint: Mint,
    done: impl Fn(&Value) -> bool,
) -> Result<Option<Value>> {
    let mut location = answer.header("location").map(str::to_owned);
    loop {
        if answer.status != 202 {
            let body = answer.json()?;
            if done(&body) {
                return Ok(Some(body));
            }
        }
        let Some(poll) = &location else {
            bail!(
                "ARM answered {} with {} and no Location to poll",
                answer.url,
                answer.status
            );
        };
        let left = ctx.deadline().saturating_duration_since(Instant::now());
        if left <= MARGIN {
            return Ok(None);
        }
        let wait = answer
            .header("retry-after")
            .and_then(|seconds| seconds.trim().parse().ok())
            .map_or(POLL, |seconds: u64| Duration::from_secs(seconds.max(1)));
        std::thread::sleep(wait.min(left - MARGIN));
        answer = ctx.read(Request::get(arm_only(poll)?).auth(mint))?;
        if let Some(next) = answer.header("location") {
            location = Some(next.to_owned());
        }
    }
}

/// The HTTP status a refusal carried.
pub(crate) fn refused_with(error: &anyhow::Error) -> Option<u16> {
    agent_cli_core::status_of(error)
}

/// The first line a tool wrote that says anything.
pub(crate) fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_allowlist_fixes_the_order_and_ignores_case() {
        let found = vec![
            "kv-dev".to_owned(),
            "kv-prod".to_owned(),
            "kv-qa".to_owned(),
        ];
        let names = vec![
            "KV-PROD".to_owned(),
            " kv-dev ".to_owned(),
            "kv-gone".to_owned(),
            "kv-dev".to_owned(),
        ];
        assert_eq!(
            allowed(&found, &names, String::as_str),
            ["kv-prod", "kv-dev"]
        );
        assert_eq!(missing(&found, &names, String::as_str), ["kv-gone"]);
        assert_eq!(allowed(&found, &[" ".to_owned()], String::as_str), found);
    }

    #[test]
    fn narrowing_names_what_is_there_and_an_allowlist_reaching_nothing_is_setup() {
        let kind = Kind {
            noun: "vault",
            key: "vaults",
            flag: "--vault",
            domain: "kv",
        };
        let found = vec!["kv-dev".to_owned(), "kv-prod".to_owned()];
        let strings = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect::<Vec<_>>();
        let narrowed = narrow(&found, &strings(&["kv-prod"]), &[], kind, String::as_str).unwrap();
        assert_eq!(narrowed, ["kv-prod"]);

        let error = narrow(
            &found,
            &strings(&["kv-prod"]),
            &strings(&["kv-dev"]),
            kind,
            String::as_str,
        )
        .unwrap_err();
        let failure = error.downcast_ref::<Failure>().unwrap();
        assert_eq!(failure.exit, agent_cli_core::Exit::Usage);
        assert_eq!(
            failure.message,
            "[azure] leaves out the vault kv-dev; --vault takes one of: kv-prod"
        );

        let error = narrow(&found, &[], &strings(&["kv-x"]), kind, String::as_str).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the login reaches no vault kv-x"),
            "{error}"
        );

        let error = narrow(&found, &strings(&["kv-gone"]), &[], kind, String::as_str).unwrap_err();
        let failure = error.downcast_ref::<Failure>().unwrap();
        assert_eq!(failure.exit, agent_cli_core::Exit::Setup);
        assert!(failure.hint.as_deref().unwrap().contains("doctor kv"));
    }

    #[test]
    fn the_pool_keeps_the_items_order_on_any_number_of_threads() {
        let items: Vec<usize> = (0..50).collect();
        for limit in [1, 4, 100] {
            assert_eq!(
                parallel(&items, limit, |n| n * 2),
                (0..50).map(|n| n * 2).collect::<Vec<_>>()
            );
        }
        assert!(parallel(&Vec::<usize>::new(), 4, |n| *n).is_empty());
    }

    #[test]
    fn stamps_come_out_as_rfc_3339_in_utc_and_null_is_not_1970() {
        assert_eq!(
            from_unix(&serde_json::json!(1_709_251_200)).as_deref(),
            Some("2024-03-01T00:00:00Z")
        );
        assert_eq!(from_unix(&serde_json::Value::Null), None);
        assert_eq!(
            stamp(&serde_json::json!("2026-09-11T15:00:00-05:00")).as_deref(),
            Some("2026-09-11T20:00:00Z")
        );
        assert_eq!(stamp(&serde_json::json!("yesterday")), None);
    }
}
