//! Fish-style cross-session Universal Variables (PLAN-092 T-03).
//!
//! Persisted as JSON at `~/.config/ash/universal_vars.json` (or custom path),
//! with mtime-checked lazy sync so concurrent shells see updates immediately.

use miette::{IntoDiagnostic, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UniversalEntry {
    pub value: String,
    pub exported: bool,
}

#[derive(Debug)]
struct UniversalInner {
    path: PathBuf,
    entries: HashMap<String, UniversalEntry>,
    last_mtime: Option<SystemTime>,
}

/// Thread-safe, mtime-synchronized universal variable store.
#[derive(Debug, Clone)]
pub struct UniversalVars {
    inner: Arc<Mutex<UniversalInner>>,
}

impl UniversalVars {
    /// Open (or create lazily on first write) a universal variable store at `path`.
    pub fn open(path: PathBuf) -> Self {
        let (entries, last_mtime) = load_from_disk(&path);
        Self {
            inner: Arc::new(Mutex::new(UniversalInner {
                path,
                entries,
                last_mtime,
            })),
        }
    }

    /// Default store at `~/.config/ash/universal_vars.json`.
    pub fn default_store() -> Self {
        let base = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ash");
        Self::open(base.join("universal_vars.json"))
    }

    fn sync_locked(guard: &mut UniversalInner) {
        let disk_mtime = std::fs::metadata(&guard.path)
            .ok()
            .and_then(|m| m.modified().ok());
        if disk_mtime != guard.last_mtime {
            let (entries, mtime) = load_from_disk(&guard.path);
            guard.entries = entries;
            guard.last_mtime = mtime;
        }
    }

    fn persist_locked(guard: &mut UniversalInner) -> Result<()> {
        if let Some(parent) = guard.path.parent() {
            std::fs::create_dir_all(parent).into_diagnostic()?;
        }
        let json = serde_json::to_string_pretty(&guard.entries).into_diagnostic()?;
        let pid = std::process::id();
        let tmp_name = format!(
            "{}.tmp.{}",
            guard
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("universal_vars.json"),
            pid
        );
        let tmp_path = guard.path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, json).into_diagnostic()?;
        if std::fs::rename(&tmp_path, &guard.path).is_err() {
            // Windows fallback if destination exists under concurrent reader
            std::fs::copy(&tmp_path, &guard.path).into_diagnostic()?;
            let _ = std::fs::remove_file(&tmp_path);
        }
        guard.last_mtime = std::fs::metadata(&guard.path)
            .ok()
            .and_then(|m| m.modified().ok());
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        Self::sync_locked(&mut guard);
        guard.entries.get(key).map(|e| e.value.clone())
    }

    pub fn set(&self, key: String, value: String, exported: bool) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        Self::sync_locked(&mut guard);
        guard
            .entries
            .insert(key, UniversalEntry { value, exported });
        Self::persist_locked(&mut guard)
    }

    pub fn unset(&self, key: &str) -> Result<bool> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        Self::sync_locked(&mut guard);
        let removed = guard.entries.remove(key).is_some();
        if removed {
            Self::persist_locked(&mut guard)?;
        }
        Ok(removed)
    }

    pub fn list(&self) -> Vec<(String, UniversalEntry)> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        Self::sync_locked(&mut guard);
        let mut items: Vec<(String, UniversalEntry)> = guard
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    }

    pub fn exported_entries(&self) -> Vec<(String, String)> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        Self::sync_locked(&mut guard);
        guard
            .entries
            .iter()
            .filter(|(_, e)| e.exported)
            .map(|(k, e)| (k.clone(), e.value.clone()))
            .collect()
    }
}

fn load_from_disk(path: &PathBuf) -> (HashMap<String, UniversalEntry>, Option<SystemTime>) {
    let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let Ok(content) = std::fs::read_to_string(path) else {
        return (HashMap::new(), mtime);
    };
    let entries = serde_json::from_str::<HashMap<String, UniversalEntry>>(&content)
        .unwrap_or_default();
    (entries, mtime)
}
