//! Shell variables and environment management (PLAN-092 T-01: thread-safe, zero global env mutation).
//!
//! Plan 301 / Plan 309 Task 1.2 — Phase 1: scope stack + first-class PATH.
//! Plan 092 T-01: session-isolated `ShellVars` (`unset_keys` + `effective_env` + `ENV_CONVERSIONS`),
//! eliminating all `std::env::set_var` / `std::env::remove_var` calls.

use auto_val::{Array, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path as FsPath;

/// A single PATH entry, enriched for table display.
#[derive(Debug, Clone)]
pub struct AshPathEntry {
    pub index: usize,
    pub path: String,
    pub exists: bool,
    pub duplicate: bool,
}

/// A single environment variable entry, enriched for table display.
#[derive(Debug, Clone)]
pub struct AshEnvEntry {
    pub name: String,
    pub value: String,
    pub exported: bool,
}

/// Shell variable storage (session-isolated, thread-safe).
#[derive(Debug, Clone)]
pub struct ShellVars {
    /// Local shell variables (not exported to child processes)
    locals: HashMap<String, String>,
    /// Environment variables (exported to child processes)
    env: HashMap<String, String>,
    /// Keys explicitly unset in this session (shadows inherited OS env)
    unset_keys: HashSet<String>,
    /// ENV_CONVERSIONS: env var name -> list separator (e.g. PATH -> ";" / ":")
    conversions: HashMap<String, String>,
    /// Scope stack: each `with env()` block pushes one frame.
    /// Value records previous `(was_set_value)` so `pop_scope` restores exact state.
    scope_stack: Vec<HashMap<String, Option<String>>>,
}

impl ShellVars {
    /// Create a new variable store with default `ENV_CONVERSIONS` (`PATH`, `PATHEXT` on Windows).
    pub fn new() -> Self {
        let mut conversions = HashMap::new();
        conversions.insert("PATH".to_string(), Self::path_sep().to_string());
        if cfg!(windows) {
            conversions.insert("PATHEXT".to_string(), ";".to_string());
        }
        Self {
            locals: HashMap::new(),
            env: HashMap::new(),
            unset_keys: HashSet::new(),
            conversions,
            scope_stack: Vec::new(),
        }
    }

    /// Set a local variable
    pub fn set_local(&mut self, name: String, value: String) {
        self.locals.insert(name, value);
    }

    /// Get a local variable
    pub fn get_local(&self, name: &str) -> Option<&String> {
        self.locals.get(name)
    }

    /// Set an environment variable (session-local; injected into child processes via `ProcessEnv`).
    pub fn set_env(&mut self, name: String, value: String) {
        self.unset_keys.remove(&name);
        self.env.insert(name, value);
    }

    /// Get an environment variable (checking `unset_keys` first, then session `env`, then OS `std::env`).
    pub fn get_env(&self, name: &str) -> Option<String> {
        if self.unset_keys.contains(name) {
            return None;
        }
        self.env.get(name).cloned().or_else(|| std::env::var(name).ok())
    }

    /// Unset a local variable
    pub fn unset_local(&mut self, name: &str) {
        self.locals.remove(name);
    }

    /// Unset an environment variable (session-local; masks inherited OS env via `unset_keys`).
    pub fn unset_env(&mut self, name: &str) {
        self.env.remove(name);
        self.unset_keys.insert(name.to_string());
    }

    /// List all local variables
    pub fn list_locals(&self) -> Vec<(String, String)> {
        self.locals.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// List session-set environment variables
    pub fn list_env(&self) -> Vec<(String, String)> {
        self.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Compute the effective environment map (OS `std::env::vars()` minus `unset_keys`, overridden by `self.env`).
    pub fn effective_env(&self) -> HashMap<String, String> {
        let mut map: HashMap<String, String> = std::env::vars()
            .filter(|(k, _)| !self.unset_keys.contains(k))
            .collect();
        for (k, v) in &self.env {
            map.insert(k.clone(), v.clone());
        }
        map
    }

    /// Return `(set_pairs, unset_keys)` deltas to apply to spawned child `Command`s.
    pub fn env_deltas(&self) -> (Vec<(String, String)>, Vec<String>) {
        let set = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let remove = self.unset_keys.iter().cloned().collect();
        (set, remove)
    }

    // ── ENV_CONVERSIONS ────────────────────────────────────────────────

    pub fn set_env_conversion(&mut self, key: String, sep: String) {
        self.conversions.insert(key, sep);
    }

    pub fn remove_env_conversion(&mut self, key: &str) -> bool {
        self.conversions.remove(key).is_some()
    }

    pub fn list_env_conversions(&self) -> Vec<(String, String)> {
        let mut items: Vec<(String, String)> = self
            .conversions
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    }

    /// Read `key` applying `ENV_CONVERSIONS` if registered (splits into `Value::Array`).
    pub fn get_env_structured(&self, key: &str) -> Value {
        let Some(raw) = self.get_env(key) else {
            return Value::Nil;
        };
        if let Some(sep) = self.conversions.get(key) {
            let parts: Vec<Value> = raw
                .split(sep.as_str())
                .filter(|s| !s.is_empty())
                .map(Value::str)
                .collect();
            Value::Array(Array::from_vec(parts))
        } else {
            Value::str(&raw)
        }
    }

    /// Write `key` applying `ENV_CONVERSIONS` if `value` is `Value::Array`.
    pub fn set_env_structured(&mut self, key: &str, value: &Value) {
        match (self.conversions.get(key), value) {
            (Some(sep), Value::Array(arr)) => {
                let joined: String = arr
                    .iter()
                    .map(|v| match v {
                        Value::Str(s) => s.to_string(),
                        Value::String(s) => s.to_string(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(sep.as_str());
                self.set_env(key.to_string(), joined);
            }
            (_, Value::Str(s)) => self.set_env(key.to_string(), s.to_string()),
            (_, Value::String(s)) => self.set_env(key.to_string(), s.to_string()),
            (_, other) => self.set_env(key.to_string(), other.to_string()),
        }
    }

    // ── Plan 301 Phase 1: scope management ──────────────────────────────

    /// Enter a new variable scope (`with env()` block / `K=V cmd` prefix).
    pub fn push_scope(&mut self) {
        self.scope_stack.push(HashMap::new());
    }

    /// Exit the current scope, restoring every key overridden within it.
    pub fn pop_scope(&mut self) {
        if let Some(overrides) = self.scope_stack.pop() {
            for (key, old_val) in overrides {
                match old_val {
                    Some(val) => {
                        self.unset_keys.remove(&key);
                        self.env.insert(key, val);
                    }
                    None => {
                        self.env.remove(&key);
                        self.unset_keys.insert(key);
                    }
                }
            }
        }
    }

    /// Set an env var within the current scope, recording its previous effective value
    /// for later restoration. If no scope is active, behaves like `set_env`.
    pub fn set_env_scoped(&mut self, name: String, value: String) {
        if self.scope_stack.last().is_some_and(|s| !s.contains_key(&name)) {
            let old = self.get_env(&name);
            if let Some(scope) = self.scope_stack.last_mut() {
                scope.insert(name.clone(), old);
            }
        }
        self.set_env(name, value);
    }

    /// Whether at least one scope is currently active.
    pub fn in_scope(&self) -> bool {
        !self.scope_stack.is_empty()
    }

    // ── Plan 301 Phase 1: first-class PATH ──────────────────────────────

    /// Platform-correct path-list separator.
    fn path_sep() -> &'static str {
        if cfg!(windows) { ";" } else { ":" }
    }

    /// Get PATH as a list (split on the platform separator, empties dropped).
    pub fn get_path_list(&self) -> Vec<String> {
        let path_str = self.get_env("PATH").unwrap_or_default();
        path_str
            .split(Self::path_sep())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// Write a list back to PATH (joined with the platform separator).
    pub fn set_path_list(&mut self, paths: Vec<String>) {
        let path_str = paths.join(Self::path_sep());
        self.set_env("PATH".to_string(), path_str);
    }

    /// Append `dir` to the end of PATH (lowest priority).
    pub fn path_add(&mut self, dir: &str) {
        let mut paths = self.get_path_list();
        paths.push(dir.to_string());
        self.set_path_list(paths);
    }

    /// Prepend `dir` to the front of PATH (highest priority).
    pub fn path_prepend(&mut self, dir: &str) {
        let mut paths = self.get_path_list();
        paths.insert(0, dir.to_string());
        self.set_path_list(paths);
    }

    /// Remove every PATH entry equal to `dir`.
    pub fn path_remove(&mut self, dir: &str) {
        let mut paths = self.get_path_list();
        paths.retain(|p| p != dir);
        self.set_path_list(paths);
    }

    /// Remove the PATH entry at `index`. Returns an error if out of range.
    pub fn path_remove_index(&mut self, index: usize) -> Result<(), String> {
        let mut paths = self.get_path_list();
        if index >= paths.len() {
            return Err(format!("序号超出范围，当前共 {} 条", paths.len()));
        }
        paths.remove(index);
        self.set_path_list(paths);
        Ok(())
    }

    /// Move the PATH entry at `from` to position `to` (0-based indices).
    pub fn path_move(&mut self, from: usize, to: usize) -> Result<(), String> {
        let mut paths = self.get_path_list();
        if from >= paths.len() {
            return Err(format!("源序号超出范围，当前共 {} 条", paths.len()));
        }
        let to = to.min(paths.len().saturating_sub(1));
        let item = paths.remove(from);
        paths.insert(to, item);
        self.set_path_list(paths);
        Ok(())
    }

    /// Deduplicate PATH entries (case-insensitive comparison).
    pub fn path_dedup(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let paths = self.get_path_list();
        let deduped: Vec<String> = paths
            .into_iter()
            .filter(|p| seen.insert(p.to_lowercase()))
            .collect();
        self.set_path_list(deduped);
    }

    /// Clean PATH: deduplicate and drop directories that don't exist on disk.
    pub fn path_clean(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let paths = self.get_path_list();
        let cleaned: Vec<String> = paths
            .into_iter()
            .filter(|p| {
                let canonical = p.to_lowercase();
                seen.insert(canonical) && FsPath::new(p).exists()
            })
            .collect();
        self.set_path_list(cleaned);
    }

    /// Get PATH entries enriched with `exists` / `duplicate` flags for display.
    pub fn get_path_entries(&self) -> Vec<AshPathEntry> {
        let paths = self.get_path_list();
        let mut seen = std::collections::HashSet::new();
        paths
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let canonical = p.to_lowercase();
                let dup = !seen.insert(canonical);
                AshPathEntry {
                    index: i,
                    path: p.clone(),
                    exists: FsPath::new(p).exists(),
                    duplicate: dup,
                }
            })
            .collect()
    }
}

impl Default for ShellVars {
    fn default() -> Self {
        Self::new()
    }
}
