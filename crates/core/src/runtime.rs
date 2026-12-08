//! A private directory in RAM for what must outlive one run but never reach
//! a disk: `az` access tokens, the values `*_kv` keys read from Key Vault,
//! and a service's sign-in session.
//!
//! `$AGENT_CLI_RUNTIME_DIR` when set, else `$XDG_RUNTIME_DIR/agent-cli` when
//! that is this user's own tmpfs, else `/dev/shm/agent-cli-<uid>` on Linux,
//! else the cache directory. A reboot
//! (or `wsl --shutdown`) empties it, and the next command fills it again
//! from `az`'s own sign-in. The directory is 0700 and every file 0600.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::ctx::{Ctx, locked};
use crate::secret::Secret;

/// Where the run keeps its RAM state, created 0700; `None` when nowhere
/// private can be made.
pub(crate) fn default_dir() -> Option<PathBuf> {
    // A replayed run (a trial, a world test) keeps nothing.
    if cfg!(feature = "fixtures")
        && std::env::var_os("AGENT_CLI_FIXTURES").is_some_and(|dir| !dir.is_empty())
    {
        return None;
    }
    // Named, it is the one place: a test points it somewhere of its own.
    if let Some(named) = std::env::var_os("AGENT_CLI_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        let named = PathBuf::from(named);
        return private(&named, uid()).then_some(named);
    }
    let uid = uid();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && owned(dir, uid) && in_ram(dir))
        .map(|dir| dir.join("agent-cli"));
    let shm = uid
        .map(|uid| PathBuf::from(format!("/dev/shm/agent-cli-{uid}")))
        .filter(|dir| dir.parent().is_some_and(in_ram));
    let cache = crate::cache::default_dir();
    [runtime, shm, cache]
        .into_iter()
        .flatten()
        .find(|dir| private(dir, uid))
}

/// This process's user, from `/proc/self` (or a private temp directory on
/// non-Linux Unix, so no `libc` / `unsafe` is needed).
pub(crate) fn uid() -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        use std::sync::OnceLock;
        static UID: OnceLock<Option<u32>> = OnceLock::new();
        *UID.get_or_init(|| {
            std::fs::metadata("/proc/self")
                .ok()
                .map(|meta| meta.uid())
                .or_else(|| {
                    let probe = tempfile::tempdir().ok()?;
                    std::fs::symlink_metadata(probe.path())
                        .ok()
                        .map(|meta| meta.uid())
                })
        })
    }
    #[cfg(not(unix))]
    None
}

/// `dir` exists as a real directory (not a symlink) owned by `uid`. Fails
/// closed on Unix if `uid` is unknown.
fn owned(dir: &Path, uid: Option<u32>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(uid) = uid else {
            return false;
        };
        std::fs::symlink_metadata(dir)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == uid)
    }
    #[cfg(not(unix))]
    {
        let _ = uid;
        std::fs::symlink_metadata(dir)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    }
}

/// True when `dir` is on a tmpfs, by the longest mount point holding it in
/// `/proc/mounts`; true where there is no such table to ask.
fn in_ram(dir: &Path) -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return true;
    };
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (_, at, kind) = (fields.next()?, fields.next()?, fields.next()?);
            dir.starts_with(at).then_some((at.len(), kind))
        })
        .max_by_key(|(length, _)| *length)
        .is_some_and(|(_, kind)| matches!(kind, "tmpfs" | "ramfs"))
}

/// Makes `dir` (atomically 0700 on Unix) and says whether it is a real
/// directory (never a symlink) owned solely by `uid` with mode 0700.
pub(crate) fn private(dir: &Path, uid: Option<u32>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if std::fs::symlink_metadata(dir)
            .is_ok_and(|meta| meta.file_type().is_symlink() || !meta.is_dir())
        {
            return false;
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        if builder.create(dir).is_err() || !owned(dir, uid) {
            return false;
        }
        if std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_err() {
            return false;
        }
        std::fs::symlink_metadata(dir).is_ok_and(|meta| {
            !meta.file_type().is_symlink()
                && meta.is_dir()
                && uid.is_some_and(|u| {
                    use std::os::unix::fs::MetadataExt;
                    meta.uid() == u
                })
                && (meta.permissions().mode() & 0o777) == 0o700
        })
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).is_ok() && owned(dir, uid)
    }
}

/// One read-modify-write of a runtime file at a time in this process, so
/// parallel workers never drop each other's entries.
// ponytail: two processes writing at once can lose one entry, which is a
// miss (one more mint) on the next run.
static WRITING: Mutex<()> = Mutex::new(());

/// The live entries of `file` (`{key: {value, expires, ...}}`); a missing
/// or broken file is empty, since everything in it can be had again.
pub(crate) fn load(file: &Path) -> Map<String, Value> {
    let now = now();
    let mut entries: Map<String, Value> = std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    entries.retain(|_, entry| entry["expires"].as_u64().is_some_and(|at| at > now));
    entries
}

/// Sets `key` to `entry` (`None` removes it) in `file`, replaced whole by a
/// 0600 temporary file renamed over it.
pub(crate) fn put(file: &Path, key: &str, entry: Option<Value>) {
    let _writing = locked(&WRITING);
    let mut entries = load(file);
    match entry {
        Some(entry) => entries.insert(key.to_owned(), entry),
        None => entries.remove(key),
    };
    let Some(dir) = file.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(dir).and_then(|()| {
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(Value::Object(entries).to_string().as_bytes())?;
        temp.persist(file).map(drop).map_err(|error| error.error)
    });
}

/// An entry for [`put`]: `value` until `expires` (a unix second), with
/// whatever else `extra` holds.
pub(crate) fn entry(value: &str, expires: u64, extra: HashMap<&str, Value>) -> Value {
    let mut entry = json!({"value": value, "expires": expires});
    for (key, value) in extra {
        entry[key] = value;
    }
    entry
}

impl Ctx {
    /// A sign-in session kept under `key` by [`Ctx::keep_session`] in this
    /// or an earlier run, while it lasts. Not under `--no-cache`.
    #[must_use]
    pub fn session(&self, key: &str) -> Option<Secret> {
        if self.globals().no_cache {
            return None;
        }
        let file = self.runtime_dir.as_ref()?.join("sessions.json");
        load(&file)
            .get(key)?
            .get("value")?
            .as_str()
            .map(Secret::new)
    }

    /// Keeps a sign-in session (a cookie) for `ttl` in the private RAM
    /// directory, so the next run need not sign in again; `None` drops it,
    /// as when the service refused it.
    pub fn keep_session(&self, key: &str, value: Option<&Secret>, ttl: Duration) {
        let Some(dir) = &self.runtime_dir else {
            return;
        };
        let entry = value.map(|value| entry(value.expose(), now() + ttl.as_secs(), HashMap::new()));
        put(&dir.join("sessions.json"), key, entry);
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// `$AGENT_CLI_CONFIG`, else `$XDG_CONFIG_HOME/agent-cli/config.toml`.
pub(crate) fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AGENT_CLI_CONFIG").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    xdg_dir("XDG_CONFIG_HOME", ".config")
        .unwrap_or_default()
        .join("agent-cli")
        .join("config.toml")
}

/// `$VAR` when it is an absolute path (the XDG spec says to ignore a relative
/// one), else `~/<fallback>`.
pub(crate) fn xdg_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(fallback)))
}

/// Whether `az` keeps a profile on this machine: `$AZURE_CONFIG_DIR`, else
/// `~/.azure`.
pub(crate) fn az_profile_here() -> bool {
    std::env::var_os("AZURE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty())
        .or_else(|| std::env::home_dir().map(|home| home.join(".azure")))
        .is_some_and(|dir| dir.join("azureProfile.json").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_live_until_they_expire_and_the_file_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run/tokens.json");
        put(&file, "a", Some(entry("one", now() + 60, HashMap::new())));
        put(&file, "gone", Some(entry("old", now() - 1, HashMap::new())));
        put(
            &file,
            "b",
            Some(entry("two", now() + 60, HashMap::from([("k", json!(1))]))),
        );
        put(&file, "a", None);
        let kept = load(&file);
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(kept["b"]["value"], "two");
        assert_eq!(kept["b"]["k"], 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&file, "{broken").unwrap();
        assert!(load(&file).is_empty());
    }

    #[test]
    fn a_private_dir_is_made_0700_and_only_for_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let made = dir.path().join("agent-cli");
        assert!(private(&made, uid()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&made).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            assert!(!owned(&made, uid().map(|uid| uid + 1)));
            // A symlink pointing at our own directory must still be rejected.
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&made, &link).unwrap();
            assert!(!private(&link, uid()));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dev_shm_is_ram_and_a_home_directory_is_not() {
        if std::path::Path::new("/dev/shm").is_dir() {
            assert!(in_ram(Path::new("/dev/shm/x")));
        }
        assert!(!in_ram(Path::new("/proc/self")));
    }
}
