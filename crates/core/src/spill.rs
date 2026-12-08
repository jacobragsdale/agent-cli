//! Where the output guard saves a payload it cut: whole, redacted, in
//! `$XDG_CACHE_HOME/agent-cli/overflow/` (0700, each file 0600), not `/tmp`,
//! which is RAM on most machines and never emptied on a long-lived WSL.
//! A file older than a day is deleted when the next one is written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// How long a saved payload is kept: long enough for the agent that was
/// told its path to read it.
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// Saves a JSON payload with secrets structurally masked (keeping the file
/// valid JSON) and returns its path.
pub(crate) fn save_json(dir: Option<&Path>, value: &Value) -> Result<String> {
    let redacted = crate::secret::redact_value(value.clone()).to_string();
    write_file(dir, &redacted, ".json")
}

/// Saves a plain-text payload with secrets masked and returns its path.
pub(crate) fn save(dir: Option<&Path>, content: &str, suffix: &str) -> Result<String> {
    let redacted = crate::secret::redact(content);
    write_file(dir, &redacted, suffix)
}

fn write_file(dir: Option<&Path>, content: &str, suffix: &str) -> Result<String> {
    let uid = crate::runtime::uid();
    let dir = dir.map_or_else(
        || match uid {
            Some(uid) => std::env::temp_dir().join(format!("agent-cli-overflow-{uid}")),
            None => std::env::temp_dir().join("agent-cli-overflow"),
        },
        Path::to_path_buf,
    );
    if !crate::runtime::private(&dir, uid) {
        bail!(
            "cannot prepare a private directory for the full output at {}",
            dir.display()
        );
    }
    prune(&dir, SystemTime::now());
    let mut file = tempfile::Builder::new()
        .prefix("agent-cli-")
        .suffix(suffix)
        .tempfile_in(&dir)
        .context("cannot create a file for the full output")?;
    file.write_all(content.as_bytes())?;
    let (_, path) = file.keep().context("cannot keep the file")?;
    Ok(path.display().to_string())
}

/// Deletes the saved payloads in `dir` older than [`KEEP`] at `now`.
fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let old: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("agent-cli-")
        })
        .filter(|entry| {
            entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > KEEP))
        })
        .map(|entry| entry.path())
        .collect();
    for path in old {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_saved_payload_is_private_masked_and_gone_after_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let overflow = dir.path().join("overflow");
        let secret = crate::Secret::new("hunter2-very-secret-value");
        let path = save_json(
            Some(&overflow),
            &json!({
                "token": secret.expose(),
                "secret": {"secretName": "tls"},
                "automountServiceAccountToken": false
            }),
        )
        .unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains(secret.expose()), "{saved}");
        let parsed: Value = serde_json::from_str(&saved).expect("spill JSON must stay valid");
        assert_eq!(parsed["token"], "***");
        assert_eq!(parsed["secret"]["secretName"], "***");
        assert_eq!(parsed["automountServiceAccountToken"], false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(Path::new(&path)), 0o600);
            assert_eq!(mode(&overflow), 0o700);
        }
        prune(&overflow, SystemTime::now() + Duration::from_secs(3600));
        assert!(Path::new(&path).exists());
        prune(
            &overflow,
            SystemTime::now() + KEEP + Duration::from_secs(60),
        );
        assert!(!Path::new(&path).exists());
    }
}
