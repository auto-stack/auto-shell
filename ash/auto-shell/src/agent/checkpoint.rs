//! Transactional Checkpoints & Lightweight Side-Effect Tracking (PLAN-099).
//!
//! Provides:
//! - Dual-backend `CheckpointStore`:
//!   - `GitTree`: zero-pollution Git snapshots using temporary `GIT_INDEX_FILE`
//!     (`git add -A` + `git write-tree` / `git diff` / `git read-tree` + `checkout-index`)
//!     without touching the user's real `.git/index`.
//!   - `DirCopy`: file snapshot store with SHA-256 manifest for non-Git directories
//!     or subdirectories of a repository.
//! - `capture_dir_snapshot` & `diff_snapshots`: lightweight before/after directory
//!   fingerprinting for Envelope v2 `side_effects`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ash_core::security::SecurityPolicy;
use miette::{IntoDiagnostic, Result};
use serde::{Deserialize, Serialize};

use super::envelope::{SideEffects, AGENT_SCHEMA_VERSION};
use super::spill::sha256_hex;

const MAX_SNAPSHOT_FILES: usize = 10_000;
const MAX_SNAPSHOT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FAST_TRACK_FILES: usize = 4_000;
const MAX_FAST_HASH_BYTES: u64 = 4 * 1024 * 1024;

static CHECKPOINT_SEQ: AtomicU64 = AtomicU64::new(1);
static TMP_INDEX_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointBackend {
    GitTree,
    DirCopy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointInfo {
    pub schema_version: String,
    pub checkpoint_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub root: String,
    pub backend: CheckpointBackend,
    pub created_at_ms: u64,
    pub file_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointDiffResult {
    pub schema_version: String,
    pub checkpoint_id: String,
    pub root: String,
    pub backend: CheckpointBackend,
    pub side_effects: SideEffects,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRestoreResult {
    pub schema_version: String,
    pub checkpoint_id: String,
    pub root: String,
    pub backend: CheckpointBackend,
    pub restored: SideEffects,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileEntryMeta {
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCheckpoint {
    info: CheckpointInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest: Option<BTreeMap<String, FileEntryMeta>>,
}

/// Validate `checkpoint_id` against path traversal and unexpected characters.
pub fn validate_checkpoint_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 128 {
        miette::bail!("invalid checkpoint_id length");
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        miette::bail!("invalid checkpoint_id '{id}': only [A-Za-z0-9_-] allowed");
    }
    Ok(())
}

fn next_checkpoint_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = CHECKPOINT_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("cp-{millis}-{pid}-{seq}")
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn normalize_rel_path(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn safe_join_rel(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        miette::bail!("refusing absolute relative path in checkpoint: {rel}");
    }
    let mut out = root.to_path_buf();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            _ => miette::bail!("refusing unsafe path component in checkpoint: {rel}"),
        }
    }
    Ok(out)
}

fn prune_empty_parents(path: &Path, stop_root: &Path) {
    let mut cur = path.parent();
    while let Some(dir) = cur {
        if dir == stop_root {
            break;
        }
        match fs::read_dir(dir) {
            Ok(mut it) => {
                if it.next().is_none() {
                    if fs::remove_dir(dir).is_err() {
                        break;
                    }
                } else {
                    break;
                }
            }
            Err(_) => break,
        }
        cur = dir.parent();
    }
}

fn should_skip_dir_name(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules" | ".worktrees")
}

fn collect_dir_files(
    root: &Path,
    skip_dirs: &[PathBuf],
    max_files: usize,
) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let canon_skips: Vec<PathBuf> = skip_dirs
        .iter()
        .filter_map(|p| fs::canonicalize(p).ok().or_else(|| Some(p.clone())))
        .collect();

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name();
            let name_str = file_name.to_string_lossy();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if should_skip_dir_name(&name_str) {
                    continue;
                }
                let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if canon_skips.iter().any(|s| canon == *s || canon.starts_with(s)) {
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() {
                if out.len() >= max_files {
                    miette::bail!("snapshot exceeded maximum file limit ({max_files})");
                }
                if let Ok(rel) = path.strip_prefix(root) {
                    let norm = normalize_rel_path(rel);
                    if !norm.is_empty() {
                        out.push((norm, path));
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn git_cmd(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn detect_git_root(root: &Path) -> bool {
    let Ok(out) = git_cmd(root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let top_raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if top_raw.is_empty() {
        return false;
    }
    match (fs::canonicalize(root), fs::canonicalize(&top_raw)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

struct TempIndexGuard {
    path: PathBuf,
}

impl TempIndexGuard {
    fn new(base_dir: &Path) -> Self {
        let seq = TMP_INDEX_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = base_dir.join(format!(".tmp-git-index-{}-{seq}", std::process::id()));
        let _ = fs::remove_file(&path);
        Self { path }
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn git_write_temp_tree(root: &Path, base_dir: &Path) -> Result<(String, usize)> {
    let tmp = TempIndexGuard::new(base_dir);

    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canon_base = fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
    let mut add_cmd = git_cmd(root);
    add_cmd.env("GIT_INDEX_FILE", &tmp.path).args(["add", "-A"]);
    if let Ok(rel_base) = canon_base.strip_prefix(&canon_root) {
        let norm = normalize_rel_path(rel_base);
        if !norm.is_empty() {
            add_cmd.args(["--", ".", &format!(":!{norm}")]);
        }
    }
    let add_out = add_cmd.output().into_diagnostic()?;
    if !add_out.status.success() {
        miette::bail!(
            "git add -A failed: {}",
            String::from_utf8_lossy(&add_out.stderr).trim()
        );
    }

    let tree_out = git_cmd(root)
        .env("GIT_INDEX_FILE", &tmp.path)
        .arg("write-tree")
        .output()
        .into_diagnostic()?;
    if !tree_out.status.success() {
        miette::bail!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&tree_out.stderr).trim()
        );
    }
    let tree_hash = String::from_utf8_lossy(&tree_out.stdout).trim().to_string();

    let ls_out = git_cmd(root)
        .env("GIT_INDEX_FILE", &tmp.path)
        .arg("ls-files")
        .output()
        .into_diagnostic()?;
    let file_count = String::from_utf8_lossy(&ls_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();

    Ok((tree_hash, file_count))
}

fn git_diff_trees(root: &Path, saved_tree: &str, current_tree: &str) -> Result<SideEffects> {
    let out = git_cmd(root)
        .args([
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-status",
            "--no-renames",
            saved_tree,
            current_tree,
        ])
        .output()
        .into_diagnostic()?;
    if !out.status.success() {
        miette::bail!(
            "git diff failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut se = SideEffects::default();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((status, path)) = line.split_once('\t') else {
            continue;
        };
        let norm = path.replace('\\', "/");
        match status.trim() {
            "A" => se.created.push(norm),
            "D" => se.deleted.push(norm),
            "M" | "T" => se.modified.push(norm),
            _ => se.modified.push(norm),
        }
    }
    se.created.sort();
    se.modified.sort();
    se.deleted.sort();
    Ok(se)
}

fn check_restore_policy(root: &Path, policy: &SecurityPolicy) -> Result<()> {
    if policy.read_only {
        miette::bail!("checkpoint restore denied by security policy (--read-only is active)");
    }
    if policy.dry_run {
        miette::bail!("checkpoint restore denied by security policy (--dry-run is active)");
    }
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if let Some(ref sandbox) = policy.sandbox_dir {
        let canon_sandbox = fs::canonicalize(sandbox).unwrap_or_else(|_| sandbox.clone());
        if !canon_root.starts_with(&canon_sandbox) {
            miette::bail!(
                "checkpoint restore denied: '{}' is outside --sandbox '{}'",
                root.display(),
                sandbox.display()
            );
        }
    }
    if !policy.writable_roots.is_empty() {
        let allowed = policy.writable_roots.iter().any(|wr| {
            let canon_wr = fs::canonicalize(wr).unwrap_or_else(|_| wr.clone());
            canon_root.starts_with(&canon_wr)
        });
        if !allowed {
            miette::bail!(
                "checkpoint restore denied: '{}' is outside --writable roots",
                root.display()
            );
        }
    }
    Ok(())
}

/// Persistent dual-backend checkpoint store (`GitTree` + `DirCopy`).
#[derive(Debug, Clone)]
pub struct CheckpointStore {
    base_dir: PathBuf,
}

impl CheckpointStore {
    pub fn new(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    pub fn default_for_spill(spill_dir: &Path) -> Self {
        Self {
            base_dir: spill_dir.join("checkpoints"),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    fn meta_path(&self, checkpoint_id: &str) -> PathBuf {
        self.base_dir.join(format!("{checkpoint_id}.json"))
    }

    fn files_dir(&self, checkpoint_id: &str) -> PathBuf {
        self.base_dir.join(format!("{checkpoint_id}.files"))
    }

    fn load_stored(&self, checkpoint_id: &str) -> Result<StoredCheckpoint> {
        validate_checkpoint_id(checkpoint_id)?;
        let path = self.meta_path(checkpoint_id);
        let raw = fs::read_to_string(&path).into_diagnostic().map_err(|_| {
            miette::miette!("checkpoint '{checkpoint_id}' not found")
        })?;
        serde_json::from_str(&raw).into_diagnostic()
    }

    pub fn create(&self, root: &Path, label: Option<&str>) -> Result<CheckpointInfo> {
        if !root.exists() || !root.is_dir() {
            miette::bail!("checkpoint root does not exist or is not a directory: {}", root.display());
        }
        fs::create_dir_all(&self.base_dir).into_diagnostic()?;

        let checkpoint_id = next_checkpoint_id();
        let created_at_ms = now_millis();
        let root_str = fs::canonicalize(root)
            .unwrap_or_else(|_| root.to_path_buf())
            .display()
            .to_string();

        if detect_git_root(root) {
            let (tree_hash, file_count) = git_write_temp_tree(root, &self.base_dir)?;
            let info = CheckpointInfo {
                schema_version: AGENT_SCHEMA_VERSION.to_string(),
                checkpoint_id: checkpoint_id.clone(),
                label: label.map(String::from),
                root: root_str,
                backend: CheckpointBackend::GitTree,
                created_at_ms,
                file_count,
                tree_hash: Some(tree_hash),
            };
            let stored = StoredCheckpoint {
                info: info.clone(),
                manifest: None,
            };
            fs::write(
                self.meta_path(&checkpoint_id),
                serde_json::to_string_pretty(&stored).into_diagnostic()?,
            )
            .into_diagnostic()?;
            return Ok(info);
        }

        // Fallback: DirCopy backend scoped to `root`
        let files = collect_dir_files(root, &[self.base_dir.clone()], MAX_SNAPSHOT_FILES)?;
        let snapshot_dir = self.files_dir(&checkpoint_id);
        fs::create_dir_all(&snapshot_dir).into_diagnostic()?;

        let mut total_bytes: u64 = 0;
        let mut manifest = BTreeMap::new();
        for (rel, src_path) in &files {
            let data = fs::read(src_path).into_diagnostic()?;
            total_bytes = total_bytes.saturating_add(data.len() as u64);
            if total_bytes > MAX_SNAPSHOT_BYTES {
                let _ = fs::remove_dir_all(&snapshot_dir);
                miette::bail!(
                    "checkpoint snapshot exceeded maximum byte limit ({MAX_SNAPSHOT_BYTES} bytes)"
                );
            }
            let dst_path = safe_join_rel(&snapshot_dir, rel)?;
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent).into_diagnostic()?;
            }
            fs::write(&dst_path, &data).into_diagnostic()?;
            manifest.insert(
                rel.clone(),
                FileEntryMeta {
                    size: data.len() as u64,
                    sha256: sha256_hex(&data),
                },
            );
        }

        let info = CheckpointInfo {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            checkpoint_id: checkpoint_id.clone(),
            label: label.map(String::from),
            root: root_str,
            backend: CheckpointBackend::DirCopy,
            created_at_ms,
            file_count: manifest.len(),
            tree_hash: None,
        };
        let stored = StoredCheckpoint {
            info: info.clone(),
            manifest: Some(manifest),
        };
        fs::write(
            self.meta_path(&checkpoint_id),
            serde_json::to_string_pretty(&stored).into_diagnostic()?,
        )
        .into_diagnostic()?;
        Ok(info)
    }

    pub fn list(&self) -> Result<Vec<CheckpointInfo>> {
        if !self.base_dir.exists() {
            return Ok(Vec::new());
        }
        let mut items = Vec::new();
        for entry in fs::read_dir(&self.base_dir).into_diagnostic()?.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(stored) = serde_json::from_str::<StoredCheckpoint>(&raw) {
                    items.push(stored.info);
                }
            }
        }
        items.sort_by(|a, b| a.created_at_ms.cmp(&b.created_at_ms).then(a.checkpoint_id.cmp(&b.checkpoint_id)));
        Ok(items)
    }

    pub fn diff(&self, checkpoint_id: &str) -> Result<CheckpointDiffResult> {
        let stored = self.load_stored(checkpoint_id)?;
        let root = Path::new(&stored.info.root);

        let side_effects = match stored.info.backend {
            CheckpointBackend::GitTree => {
                let saved_tree = stored
                    .info
                    .tree_hash
                    .as_deref()
                    .ok_or_else(|| miette::miette!("corrupt git checkpoint: missing tree_hash"))?;
                let (current_tree, _) = git_write_temp_tree(root, &self.base_dir)?;
                git_diff_trees(root, saved_tree, &current_tree)?
            }
            CheckpointBackend::DirCopy => {
                let old_manifest = stored
                    .manifest
                    .as_ref()
                    .ok_or_else(|| miette::miette!("corrupt dir checkpoint: missing manifest"))?;
                let current_files =
                    collect_dir_files(root, &[self.base_dir.clone()], MAX_SNAPSHOT_FILES)?;
                let mut current_map = BTreeMap::new();
                for (rel, path) in current_files {
                    let bytes = fs::read(&path).into_diagnostic()?;
                    current_map.insert(
                        rel,
                        FileEntryMeta {
                            size: bytes.len() as u64,
                            sha256: sha256_hex(&bytes),
                        },
                    );
                }

                let mut se = SideEffects::default();
                for (rel, meta) in &current_map {
                    match old_manifest.get(rel) {
                        None => se.created.push(rel.clone()),
                        Some(prev) if prev != meta => se.modified.push(rel.clone()),
                        Some(_) => {}
                    }
                }
                for rel in old_manifest.keys() {
                    if !current_map.contains_key(rel) {
                        se.deleted.push(rel.clone());
                    }
                }
                se
            }
        };

        let changed = !side_effects.is_empty();
        Ok(CheckpointDiffResult {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            checkpoint_id: stored.info.checkpoint_id,
            root: stored.info.root,
            backend: stored.info.backend,
            side_effects,
            changed,
        })
    }

    pub fn restore(
        &self,
        checkpoint_id: &str,
        policy: &SecurityPolicy,
    ) -> Result<CheckpointRestoreResult> {
        let stored = self.load_stored(checkpoint_id)?;
        let root = PathBuf::from(&stored.info.root);
        check_restore_policy(&root, policy)?;

        let diff = self.diff(checkpoint_id)?;
        let se = diff.side_effects;

        match stored.info.backend {
            CheckpointBackend::GitTree => {
                let saved_tree = stored
                    .info
                    .tree_hash
                    .as_deref()
                    .ok_or_else(|| miette::miette!("corrupt git checkpoint: missing tree_hash"))?;

                for rel in &se.created {
                    let target = safe_join_rel(&root, rel)?;
                    if target.exists() {
                        let _ = fs::remove_file(&target);
                        prune_empty_parents(&target, &root);
                    }
                }

                let tmp = TempIndexGuard::new(&self.base_dir);
                let rt_out = git_cmd(&root)
                    .env("GIT_INDEX_FILE", &tmp.path)
                    .args(["read-tree", saved_tree])
                    .output()
                    .into_diagnostic()?;
                if !rt_out.status.success() {
                    miette::bail!(
                        "git read-tree failed: {}",
                        String::from_utf8_lossy(&rt_out.stderr).trim()
                    );
                }

                let co_out = git_cmd(&root)
                    .env("GIT_INDEX_FILE", &tmp.path)
                    .args(["checkout-index", "-a", "-f"])
                    .output()
                    .into_diagnostic()?;
                if !co_out.status.success() {
                    miette::bail!(
                        "git checkout-index failed: {}",
                        String::from_utf8_lossy(&co_out.stderr).trim()
                    );
                }
            }
            CheckpointBackend::DirCopy => {
                let files_dir = self.files_dir(checkpoint_id);
                for rel in &se.created {
                    let target = safe_join_rel(&root, rel)?;
                    if target.exists() {
                        let _ = fs::remove_file(&target);
                        prune_empty_parents(&target, &root);
                    }
                }
                for rel in se.modified.iter().chain(se.deleted.iter()) {
                    let src = safe_join_rel(&files_dir, rel)?;
                    let dst = safe_join_rel(&root, rel)?;
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).into_diagnostic()?;
                    }
                    fs::copy(&src, &dst).into_diagnostic()?;
                }
            }
        }

        Ok(CheckpointRestoreResult {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            checkpoint_id: stored.info.checkpoint_id,
            root: stored.info.root,
            backend: stored.info.backend,
            restored: se,
        })
    }

    pub fn drop_checkpoint(&self, checkpoint_id: &str) -> Result<()> {
        validate_checkpoint_id(checkpoint_id)?;
        let meta = self.meta_path(checkpoint_id);
        if !meta.exists() {
            miette::bail!("checkpoint '{checkpoint_id}' not found");
        }
        fs::remove_file(&meta).into_diagnostic()?;
        let files_dir = self.files_dir(checkpoint_id);
        if files_dir.exists() {
            fs::remove_dir_all(&files_dir).into_diagnostic()?;
        }
        Ok(())
    }
}

// ── Lightweight Directory Snapshot for Envelope v2 `side_effects` ───────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct FastFingerprint {
    size: u64,
    mtime_nanos: u128,
    sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DirectorySnapshot {
    entries: BTreeMap<String, FastFingerprint>,
}

pub fn capture_dir_snapshot(root: &Path, skip_dir: Option<&Path>) -> Option<DirectorySnapshot> {
    let mut skips = Vec::new();
    if let Some(s) = skip_dir {
        skips.push(s.to_path_buf());
    }
    let files = collect_dir_files(root, &skips, MAX_FAST_TRACK_FILES).ok()?;
    let mut entries = BTreeMap::new();
    for (rel, path) in files {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let size = meta.len();
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let sha256 = if size <= MAX_FAST_HASH_BYTES {
            fs::read(&path).ok().map(|b| sha256_hex(&b))
        } else {
            None
        };
        entries.insert(
            rel,
            FastFingerprint {
                size,
                mtime_nanos,
                sha256,
            },
        );
    }
    Some(DirectorySnapshot { entries })
}

pub fn diff_snapshots(before: &DirectorySnapshot, after: &DirectorySnapshot) -> SideEffects {
    let mut se = SideEffects::default();
    for (rel, after_fp) in &after.entries {
        match before.entries.get(rel) {
            None => se.created.push(rel.clone()),
            Some(before_fp) if before_fp != after_fp => se.modified.push(rel.clone()),
            Some(_) => {}
        }
    }
    for rel in before.entries.keys() {
        if !after.entries.contains_key(rel) {
            se.deleted.push(rel.clone());
        }
    }
    se
}
