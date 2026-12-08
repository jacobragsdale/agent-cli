//! A small JSON key-value store for slow-changing lookups: IDs, inventories.
//!
//! One file, `$XDG_CACHE_HOME/agent-cli/cache.json` (or `~/.cache/…`), 0600,
//! replaced atomically, read once per run and bounded in size. Every entry carries its own expiry. A cache is never
//! worth failing a command over, so every problem here reads as a miss. It
//! never holds a secret: [`crate::Secret`] cannot be serialized.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::ctx::locked;

/// The most entries the file keeps; past it, those expiring soonest go.
const MAX_ENTRIES: usize = 2_000;
/// The most bytes the file keeps, so a few big trees cannot make every
/// later write rewrite tens of megabytes.
const MAX_BYTES: usize = 16 << 20;

pub struct Cache {
    /// `None` turns the cache off: nothing is read or written.
    dir: Option<PathBuf>,
    /// Off under `--no-cache`, which still writes what it fetched, so the
    /// next plain call sees the fresh answer rather than the stale one.
    pub(crate) read: bool,
    /// The file as this run last read or wrote it: read once, not per
    /// lookup, and locked so parallel workers' puts are taken one at a time.
    memory: Mutex<Option<Map<String, Value>>>,
}

pub(crate) fn default_dir() -> Option<PathBuf> {
    crate::runtime::xdg_dir("XDG_CACHE_HOME", ".cache").map(|dir| dir.join("agent-cli"))
}

impl Cache {
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            read: true,
            memory: Mutex::new(None),
        }
    }

    /// The value under `key`, if it is there and has not expired.
    #[must_use]
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        if !self.read {
            return None;
        }
        let entry = {
            let mut memory = locked(&self.memory);
            memory.get_or_insert_with(|| self.disk()).get(key)?.clone()
        };
        if entry["expires"].as_u64()? <= now() {
            return None;
        }
        serde_json::from_value(entry["value"].clone()).ok()
    }

    /// Stores `value` under `key` for `ttl`, dropping expired entries on the
    /// way. The file is read again first, so what another process wrote
    /// since is kept; a `ttl` of zero stores nothing.
    // ponytail: two processes writing in the same instant can lose one
    // entry, which is a cache miss later. A file per key if it shows.
    pub fn put<T: Serialize>(&self, key: &str, value: &T, ttl: Duration) {
        let (Some(dir), Ok(value)) = (&self.dir, serde_json::to_value(value)) else {
            return;
        };
        let mut memory = locked(&self.memory);
        let mut entries = self.disk();
        if ttl.is_zero() && !entries.contains_key(key) {
            *memory = Some(entries);
            return;
        }
        let now = now();
        entries.retain(|_, entry| entry["expires"].as_u64().is_some_and(|at| at > now));
        if ttl.is_zero() {
            entries.remove(key);
        } else {
            entries.insert(
                key.to_owned(),
                json!({"expires": now + ttl.as_secs(), "value": value}),
            );
        }
        let text = bounded(&mut entries);
        let _ = std::fs::create_dir_all(dir).and_then(|()| {
            // A temp file in the same directory is created 0600 and renamed
            // over the old one, so a reader never sees half a file.
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(text.as_bytes())?;
            file.persist(dir.join("cache.json"))
                .map(drop)
                .map_err(|error| error.error)
        });
        *memory = Some(entries);
    }

    fn disk(&self) -> Map<String, Value> {
        self.dir
            .as_ref()
            .and_then(|dir| std::fs::read(dir.join("cache.json")).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

/// `entries` cut to [`MAX_ENTRIES`] and [`MAX_BYTES`], soonest to expire
/// first, and the file's text.
fn bounded(entries: &mut Map<String, Value>) -> String {
    let expires = |entry: &Value| entry["expires"].as_u64().unwrap_or_default();
    let mut text = Value::Object(entries.clone()).to_string();
    if entries.len() <= MAX_ENTRIES && text.len() <= MAX_BYTES {
        return text;
    }
    let mut order: Vec<(u64, usize, String)> = entries
        .iter()
        .map(|(key, entry)| {
            (
                expires(entry),
                entry.to_string().len() + key.len() + 4,
                key.clone(),
            )
        })
        .collect();
    order.sort();
    let mut size = text.len();
    for (_, bytes, key) in order {
        if entries.len() <= MAX_ENTRIES && size <= MAX_BYTES {
            break;
        }
        entries.remove(&key);
        size = size.saturating_sub(bytes);
    }
    text = Value::Object(entries.clone()).to_string();
    text
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_lives_for_its_ttl_and_no_longer() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(Some(dir.path().join("agent-cli")));
        cache.put("ado:project", &"1f2e", Duration::from_secs(60));
        cache.put("gone", &1, Duration::ZERO);
        assert_eq!(cache.get::<String>("ado:project").as_deref(), Some("1f2e"));
        assert_eq!(cache.get::<i32>("gone"), None);
        assert_eq!(cache.get::<i32>("never"), None);
        cache.put("next", &2, Duration::from_secs(60));
        let stored = std::fs::read_to_string(dir.path().join("agent-cli/cache.json")).unwrap();
        assert!(
            !stored.contains("gone"),
            "expired entries are dropped on write: {stored}"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("agent-cli/cache.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn an_off_cache_neither_reads_nor_writes_and_a_corrupt_file_is_a_miss() {
        let off = Cache::new(None);
        off.put("k", &1, Duration::from_secs(60));
        assert_eq!(off.get::<i32>("k"), None);

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("cache.json"), "{not json").unwrap();
        let cache = Cache::new(Some(dir.path().to_owned()));
        assert_eq!(cache.get::<i32>("k"), None);
        cache.put("k", &1, Duration::from_secs(60));
        assert_eq!(cache.get::<i32>("k"), Some(1));
    }

    #[test]
    fn a_run_reads_the_file_once_and_keeps_what_another_wrote_since() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(Some(dir.path().to_owned()));
        cache.put("a", &1, Duration::from_secs(60));
        Cache::new(Some(dir.path().to_owned())).put("b", &2, Duration::from_secs(60));
        std::fs::remove_file(dir.path().join("cache.json")).unwrap();
        assert_eq!(cache.get::<i32>("a"), Some(1), "read from memory");
        let other = Cache::new(Some(dir.path().to_owned()));
        other.put("c", &3, Duration::from_secs(60));
        Cache::new(Some(dir.path().to_owned())).put("d", &4, Duration::from_secs(60));
        other.put("e", &5, Duration::from_secs(60));
        let fresh = Cache::new(Some(dir.path().to_owned()));
        assert_eq!(
            fresh.get::<i32>("d"),
            Some(4),
            "another run's entry survives a put"
        );
        assert_eq!(fresh.get::<i32>("e"), Some(5));
    }

    #[test]
    fn a_zero_ttl_writes_nothing_and_the_file_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(Some(dir.path().to_owned()));
        cache.put("k", &1, Duration::ZERO);
        assert!(!dir.path().join("cache.json").exists());
        cache.put("k", &1, Duration::from_secs(60));
        cache.put("k", &1, Duration::ZERO);
        assert_eq!(
            Cache::new(Some(dir.path().to_owned())).get::<i32>("k"),
            None
        );

        let mut entries = Map::new();
        for at in 0..MAX_ENTRIES + 10 {
            entries.insert(
                format!("k{at}"),
                json!({"expires": u64::MAX - at as u64, "value": at}),
            );
        }
        bounded(&mut entries);
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert!(entries.contains_key("k0"), "the longest-lived stay");
        assert!(!entries.contains_key(&format!("k{}", MAX_ENTRIES + 9)));
    }

    #[test]
    fn parallel_puts_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(Some(dir.path().to_owned()));
        std::thread::scope(|scope| {
            for worker in 0..8 {
                let cache = &cache;
                scope.spawn(move || {
                    cache.put(&format!("w{worker}"), &worker, Duration::from_secs(60))
                });
            }
        });
        let fresh = Cache::new(Some(dir.path().to_owned()));
        assert!((0..8).all(|worker| fresh.get::<i32>(&format!("w{worker}")) == Some(worker)));
    }

    #[test]
    fn no_cache_skips_reading_but_writes_what_it_fetched() {
        let dir = tempfile::tempdir().unwrap();
        Cache::new(Some(dir.path().to_owned())).put("k", &1, Duration::from_secs(60));
        let mut fresh = Cache::new(Some(dir.path().to_owned()));
        fresh.read = false;
        assert_eq!(fresh.get::<i32>("k"), None);
        fresh.put("k", &2, Duration::from_secs(60));
        assert_eq!(
            Cache::new(Some(dir.path().to_owned())).get::<i32>("k"),
            Some(2)
        );
    }
}
