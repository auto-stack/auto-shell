//! Script-scoped cross-platform advisory file locking (`lock` command, Design 044 / PLAN-114).
//!
//! Uses `std::fs::File::try_lock()` (zero external crates). Locks are scoped to
//! the active script execution and released in `Shell::with_script_scope` after
//! `trap-exit` hooks finish. Lock files are never unlinked on release so
//! concurrent waiters stay coordinated on the same inode/file handle.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use miette::{IntoDiagnostic, Result};

const POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockInfo {
    pub id: u64,
    pub path: String,
}

struct HeldLock {
    display_path: String,
    _file: File,
}

pub struct ScriptLockManager {
    next_id: u64,
    entries: BTreeMap<u64, HeldLock>,
}

impl Default for ScriptLockManager {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn normalize_display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let raw = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let raw = raw.into_owned();
    raw.replace('\\', "/")
}

impl ScriptLockManager {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            entries: BTreeMap::new(),
        }
    }

    pub fn acquire(&mut self, path: PathBuf, timeout_ms: u64) -> Result<LockInfo> {
        let display_path = normalize_display_path(&path);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .into_diagnostic()
            .map_err(|e| miette::miette!("lock acquire: cannot open '{display_path}': {e}"))?;

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        miette::bail!(
                            "lock acquire: timed out after {timeout_ms}ms waiting for '{display_path}'"
                        );
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(remaining.min(POLL_INTERVAL));
                }
                Err(TryLockError::Error(e)) => {
                    miette::bail!("lock acquire: failed on '{display_path}': {e}");
                }
            }
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.entries.insert(
            id,
            HeldLock {
                display_path: display_path.clone(),
                _file: file,
            },
        );
        Ok(LockInfo {
            id,
            path: display_path,
        })
    }

    pub fn release(&mut self, id_or_path: &str) -> bool {
        if let Ok(id) = id_or_path.parse::<u64>() {
            return self.entries.remove(&id).is_some();
        }
        let target = normalize_display_path(Path::new(id_or_path));
        let found = self
            .entries
            .iter()
            .find(|(_, held)| {
                if cfg!(windows) {
                    held.display_path.eq_ignore_ascii_case(&target)
                } else {
                    held.display_path == target
                }
            })
            .map(|(&id, _)| id);
        if let Some(id) = found {
            self.entries.remove(&id);
            return true;
        }
        false
    }

    pub fn release_ids(&mut self, ids: &[u64]) {
        for id in ids {
            self.entries.remove(id);
        }
    }

    pub fn list(&self) -> Vec<LockInfo> {
        self.entries
            .iter()
            .map(|(&id, held)| LockInfo {
                id,
                path: held.display_path.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_contention_timeout_and_release() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("test.lock");

        let mut m1 = ScriptLockManager::new();
        let mut m2 = ScriptLockManager::new();

        let info = m1.acquire(lock_path.clone(), 500).unwrap();
        assert_eq!(info.id, 1);
        assert!(!info.path.contains('\\'));
        assert_eq!(m1.list().len(), 1);

        // Second holder must time out while first holds the OS lock.
        let err = m2.acquire(lock_path.clone(), 120).unwrap_err();
        assert!(err.to_string().contains("timed out"), "err: {err}");

        // Release by path on first holder allows second holder to acquire.
        assert!(m1.release(&info.path));
        assert!(!m1.release(&info.path));
        assert!(m1.list().is_empty());

        let info2 = m2.acquire(lock_path, 500).unwrap();
        m2.release_ids(&[info2.id]);
        assert!(m2.list().is_empty());
    }
}
