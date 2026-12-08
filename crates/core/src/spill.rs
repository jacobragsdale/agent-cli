//! Where the output guard saves a payload it cut: whole, redacted, in
//! `$XDG_CACHE_HOME/agent-cli/overflow/` (0700, each file 0600), not `/tmp`,
//! which is RAM on most machines and never emptied on a long-lived WSL.
//! A file older than a day is deleted when the next one is written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

/// How long a saved payload is kept: long enough for the agent that was
/// told its path to read it.
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// Saves `content` with secrets masked and returns its path. `dir` is the
/// run's (the cache's `overflow`); without one, a directory under the
/// system's temp dir.
pub(crate) fn save(dir: Option<&Path>, content: &str, suffix: &str) -> Result<String> {
    let dir = dir.map_or_else(
        || std::env::temp_dir().join("agent-cli-overflow"),
        Path::to_path_buf,
    );
    std::fs::create_dir_all(&dir).context("cannot create the directory for the full output")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    prune(&dir, SystemTime::now());
    let file = tempfile::Builder::new()
        .prefix("agent-cli-")
        .suffix(suffix)
        .tempfile_in(&dir)
        .context("cannot create a file for the full output")?;
    let (mut file, path) = file.keep().context("cannot keep the file")?;
    file.write_all(crate::secret::redact(content).as_bytes())?;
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
            entry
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
    use super::*;

    #[test]
    fn a_saved_payload_is_private_masked_and_gone_after_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let overflow = dir.path().join("overflow");
        let secret = crate::Secret::new("hunter2-very-secret-value");
        let path = save(
            Some(&overflow),
            &format!("{{\"token\": \"{}\"}}", secret.expose()),
            ".json",
        )
        .unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains(secret.expose()), "{saved}");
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
