//! Tokens borrowed from the Azure CLI's login, for Azure DevOps and Azure alike.
//!
//! There is no credential of our own: `az login` has done the hard part, and
//! `az account get-access-token` mints a token for whichever resource is asked
//! for. A mint is a Python start-up (0.3 to 2 s), so each token is kept: in
//! memory for the run, and in the private RAM directory (`tokens.json`,
//! 0600) until five minutes before it expires, for every run after, until
//! `az login` or `az account set` changes the profile it was minted under.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use serde_json::{Value, json};

use crate::ctx::{Ctx, locked};
use crate::error::{Exit, Failure};
use crate::process::run_until;
use crate::secret::Secret;

/// The longest one mint may take. It is a second or two; one still going at
/// this is waiting on something that is not coming.
const AZ_CAP: Duration = Duration::from_secs(30);
/// A kept token is minted again this long before it expires, so no request
/// carries one that runs out on the way.
const MARGIN: u64 = 300;

impl Ctx {
    /// An access token for `resource` (for example `https://management.azure.com/`),
    /// minted by `az` on first use and again when `fresh` is set after a `401`.
    ///
    /// Under `Setup::with_token(t)` no `az` runs: the token is `t@resource`,
    /// or `t-fresh@resource` when minted again, so a test can assert which
    /// audience and which mint signed each call.
    pub fn az_token(&self, resource: &str, fresh: bool) -> Result<Secret> {
        if let Some(token) = &self.token {
            let again = if fresh { "-fresh" } else { "" };
            return Ok(Secret::new(format!("{token}{again}@{resource}")));
        }
        self.kept_token(resource, fresh, |deadline| {
            crate::ctx::Meter::count(&self.meter.processes, 1);
            mint(Command::new("az"), resource, deadline)
        })
    }

    /// The token for `resource` from this run, else `tokens.json`, else
    /// `mint`, one mint per audience at a time. A refusal (`az` signed out)
    /// is remembered for the run, so doctor asks `az` once, not per check.
    fn kept_token(
        &self,
        resource: &str,
        fresh: bool,
        mint: impl FnOnce(Instant) -> Result<Secret>,
    ) -> Result<Secret> {
        if !fresh && let Some(held) = locked(&self.tokens).get(resource) {
            return Ok(held.clone());
        }
        if let Some(refused) = locked(&self.az_refused).clone() {
            return Err(refused.into());
        }
        let lock = Arc::clone(
            locked(&self.minting)
                .entry(resource.to_owned())
                .or_default(),
        );
        let _minting = locked(&lock);
        // Another worker may have minted or failed globally while this one waited.
        if !fresh && let Some(held) = locked(&self.tokens).get(resource) {
            return Ok(held.clone());
        }
        if let Some(refused) = locked(&self.az_refused).clone() {
            return Err(refused.into());
        }
        let file = self.runtime_dir.as_ref().map(|dir| dir.join("tokens.json"));
        let (config_dir, stamp) = self.az_profile();
        let key = format!("{} {resource}", config_dir.display());
        if !fresh
            && !self.globals().no_cache
            && let Some(file) = &file
            && let Some(entry) = crate::runtime::load(file).get(&key)
            && entry["profile"] == json!(stamp)
            && entry["expires"]
                .as_u64()
                .is_some_and(|at| at > crate::runtime::now() + MARGIN)
            && let Some(token) = entry["value"].as_str()
        {
            let token = Secret::new(token);
            locked(&self.tokens).insert(resource.to_owned(), token.clone());
            return Ok(token);
        }
        let deadline = self.deadline().min(Instant::now() + AZ_CAP);
        let minted = mint(deadline).inspect_err(|error| {
            // Only remember a global refusal (`az` missing or signed out),
            // never a per-resource CA/audience failure after another audience
            // already succeeded.
            if let Some(failure) = error.downcast_ref::<Failure>()
                && failure.exit == Exit::Setup
                && locked(&self.tokens).is_empty()
                && !is_per_resource(&failure.message)
            {
                *locked(&self.az_refused) = Some(failure.clone());
            }
        })?;
        locked(&self.tokens).insert(resource.to_owned(), minted.clone());
        if let (Some(file), Some(expires)) = (&file, expires(minted.expose())) {
            let extra = HashMap::from([("profile", json!(stamp))]);
            let entry = crate::runtime::entry(minted.expose(), expires, extra);
            crate::runtime::put(file, &key, Some(entry));
        }
        Ok(minted)
    }

    /// `az`'s config directory, and when and how big its `azureProfile.json`
    /// is: `az login` and `az account set` rewrite it, which retires every
    /// token minted before.
    fn az_profile(&self) -> (PathBuf, String) {
        let dir = self
            .env("AZURE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".azure")))
            .unwrap_or_default();
        let stamp = std::fs::metadata(dir.join("azureProfile.json"))
            .ok()
            .map(|meta| {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .unwrap_or_default();
                format!(
                    "{}.{} {}",
                    modified.as_secs(),
                    modified.subsec_nanos(),
                    meta.len()
                )
            })
            .unwrap_or_default();
        (dir, stamp)
    }

    /// The `Request::auth` hook for an `az` token: `Bearer <token>`.
    pub fn az_bearer<'a>(&'a self, resource: &'a str) -> impl Fn(bool) -> Result<Secret> + 'a {
        move |fresh| {
            let token = self.az_token(resource, fresh)?;
            Ok(Secret::new(format!("Bearer {}", token.expose())))
        }
    }
}

/// When a JWT access token expires (its `exp`, a unix second); `None` for
/// anything else, which is then kept for this run only.
fn expires(token: &str) -> Option<u64> {
    let payload = token.split('.').nth(1)?;
    let mut bits = 0u32;
    let mut count = 0;
    let mut bytes = Vec::new();
    for byte in payload.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    serde_json::from_slice::<Value>(&bytes).ok()?["exp"].as_u64()
}

/// One `az account get-access-token`, killed at `deadline`. `command` is `az`
/// itself, or a stand-in for it in a test.
/// Errors specific to one resource/audience (consent, invalid resource, CA
/// policy on one API) rather than `az` being missing or signed out globally.
fn is_per_resource(message: &str) -> bool {
    [
        "AADSTS65001",
        "AADSTS50001",
        "AADSTS53003",
        "invalid_resource",
        "invalid_scope",
    ]
    .iter()
    .any(|code| message.contains(code))
}

fn mint(mut command: Command, resource: &str, deadline: Instant) -> Result<Secret> {
    command.args([
        "account",
        "get-access-token",
        "--resource",
        resource,
        "--query",
        "accessToken",
        "-o",
        "tsv",
    ]);
    let output = run_until(command, deadline)?;
    let token = output.stdout.trim();
    if output.status.success() && !token.is_empty() {
        return Ok(Secret::new(token));
    }
    let reason = output
        .stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it printed no token");
    Err(
        Failure::setup(format!("not signed in \u{2014} run `az login` ({reason})"))
            .hint("az login, then run the command again")
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::error::describe;
    use crate::testing::{FakeTransport, ctx};

    /// A JWT whose payload says it expires at `exp`.
    fn jwt(exp: u64) -> String {
        let payload = crate::http::base64(json!({"exp": exp, "tid": "t"}).to_string().as_bytes());
        let payload = payload
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_");
        format!("eyJhbGciOiJub25lIn0.{payload}.sig")
    }

    fn runtime_ctx(dir: &std::path::Path) -> Ctx {
        let mut setup = crate::Setup::fake(FakeTransport::default())
            .with_runtime_dir(dir)
            .with_env("AZURE_CONFIG_DIR", &dir.join("az").display().to_string());
        setup.token = None;
        ctx(setup)
    }

    #[test]
    fn a_jwt_says_when_it_expires_and_anything_else_does_not() {
        assert_eq!(expires(&jwt(1_900_000_000)), Some(1_900_000_000));
        assert_eq!(expires("minted-az-token-1"), None);
        assert_eq!(expires("a.!!.c"), None);
    }

    #[test]
    fn a_token_is_kept_in_ram_for_the_next_run_until_the_profile_changes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("az")).unwrap();
        std::fs::write(dir.path().join("az/azureProfile.json"), "{}").unwrap();
        let token = jwt(crate::runtime::now() + 3600);
        let mints = Cell::new(0);
        let mint = |_: Instant| {
            mints.set(mints.get() + 1);
            Ok(Secret::new(token.clone()))
        };
        let first = runtime_ctx(dir.path());
        assert_eq!(first.kept_token("r", false, mint).unwrap().expose(), token);
        assert_eq!(first.kept_token("r", false, mint).unwrap().expose(), token);
        assert_eq!(mints.get(), 1, "once per run");
        let next = runtime_ctx(dir.path());
        next.kept_token("r", false, mint).unwrap();
        assert_eq!(mints.get(), 1, "the next run reads tokens.json");
        next.kept_token("r", true, mint).unwrap();
        assert_eq!(mints.get(), 2, "a 401 mints again");
        // az login rewrites the profile: what was kept is for someone else.
        std::fs::write(dir.path().join("az/azureProfile.json"), "{\"x\": 1}").unwrap();
        runtime_ctx(dir.path())
            .kept_token("r", false, mint)
            .unwrap();
        assert_eq!(mints.get(), 3);
    }

    #[test]
    fn a_token_near_its_end_is_minted_again_and_a_refusal_is_asked_once() {
        let dir = tempfile::tempdir().unwrap();
        let mints = Cell::new(0);
        let soon_gone = |_: Instant| {
            mints.set(mints.get() + 1);
            Ok(Secret::new(jwt(crate::runtime::now() + 60)))
        };
        runtime_ctx(dir.path())
            .kept_token("r", false, soon_gone)
            .unwrap();
        runtime_ctx(dir.path())
            .kept_token("r", false, soon_gone)
            .unwrap();
        assert_eq!(
            mints.get(),
            2,
            "within five minutes of its end it is not reused"
        );

        let ctx = runtime_ctx(dir.path());
        let refused = |_: Instant| {
            mints.set(mints.get() + 1);
            Err(Failure::setup("not signed in").into())
        };
        assert!(ctx.kept_token("a", false, refused).is_err());
        let again = ctx.kept_token("b", false, refused).unwrap_err();
        assert_eq!(describe(&again).0, Exit::Setup);
        assert_eq!(mints.get(), 3, "az is asked once per run once it refused");
    }

    /// `sh -c script az`: the script sees the arguments `az` would, from `$1`.
    fn fake_az(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script, "az"]);
        command
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }

    #[test]
    fn a_signed_in_az_hands_back_its_token_for_the_resource_asked() {
        let az = fake_az(r#"[ "$4" = "https://vault.azure.net" ] && echo "  minted-az-token-1 ""#);
        let token = mint(az, "https://vault.azure.net", soon()).unwrap();
        assert_eq!(token.expose(), "minted-az-token-1");
    }

    #[test]
    fn a_signed_out_or_missing_az_is_needs_setup() {
        let az = fake_az("echo \"ERROR: Please run 'az login' to setup account.\" >&2; exit 1");
        let (exit, message, hint) = describe(&mint(az, "r", soon()).unwrap_err());
        assert_eq!(exit, Exit::Setup);
        assert_eq!(
            message,
            "not signed in \u{2014} run `az login` (ERROR: Please run 'az login' to setup account.)"
        );
        assert!(hint.unwrap().starts_with("az login"));

        let silent = mint(fake_az("exit 0"), "r", soon()).unwrap_err();
        assert!(describe(&silent).1.contains("printed no token"));

        let missing = mint(Command::new("agent-cli-no-such-az"), "r", soon()).unwrap_err();
        let (exit, message, _) = describe(&missing);
        assert_eq!(exit, Exit::Setup);
        assert!(message.contains("not installed or not on PATH"));
    }
}
