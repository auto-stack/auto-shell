//! Prompt rendering context
//!
//! Git info is discovered by reading .git files directly (branch name = microseconds).
//! A filesystem watcher monitors `.git/` for changes — only when the index, HEAD,
//! or refs change does the cache refresh. No polling, no timers, no disk I/O
//! during typing.
//!
//! Lifecycle:
//! - **cd into git repo** → sync refresh + start watching `.git/`
//! - **`.git/` changes** (index, HEAD, refs) → async refresh in background thread
//! - **command execution** → manual async refresh (fallback for edge cases)
//! - **user typing** → read cache only (zero I/O)

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use notify::EventKind;
use super::config::AshConfig;

const WATCHER_DEBOUNCE_MS: u64 = 150;

// ── Data types ──────────────────────────────────────────────────────

/// Git repository information
#[derive(Debug, Clone, Default)]
pub struct GitInfo {
    /// Current branch name
    pub branch: String,
    /// Working tree status counts
    pub status: GitStatus,
    /// Repository root path
    pub root: PathBuf,
}

/// Git working tree status summary
#[derive(Debug, Clone, Default)]
pub struct GitStatus {
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicted: usize,
    pub ahead: usize,
    pub behind: usize,
}

// ── Global git cache ────────────────────────────────────────────────

/// Shared git info cache with filesystem watcher.
static GIT_CACHE: std::sync::LazyLock<GitCache> =
    std::sync::LazyLock::new(GitCache::new);

/// Git info cache with optional filesystem watcher and coalesced async refresh.
struct GitCache {
    /// Current cached data: (cwd, git_info)
    data: Arc<Mutex<Option<(PathBuf, GitInfo)>>>,
    /// Latest requested working directory (prevents stale refresh overwrites)
    latest_cwd: Arc<Mutex<Option<PathBuf>>>,
    /// Single-flight flag: true while a background refresh worker is running
    refresh_in_flight: Arc<AtomicBool>,
    /// Coalescing flag: true when another refresh was requested during a run
    refresh_pending: Arc<AtomicBool>,
    /// Active filesystem watcher (None = not watching or not in a git repo)
    watcher: Arc<Mutex<Option<notify::RecommendedWatcher>>>,
}

impl GitCache {
    fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(None)),
            latest_cwd: Arc::new(Mutex::new(None)),
            refresh_in_flight: Arc::new(AtomicBool::new(false)),
            refresh_pending: Arc::new(AtomicBool::new(false)),
            watcher: Arc::new(Mutex::new(None)),
        }
    }

    /// Get cached git info for a directory. Returns None if not yet cached
    /// or if the directory doesn't match.
    fn get(&self, cwd: &Path) -> Option<GitInfo> {
        let guard = self.data.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_ref() {
            Some((cached_cwd, info)) if cached_cwd == cwd => Some(info.clone()),
            _ => None,
        }
    }

    /// Set the active cwd for staleness checks.
    fn set_latest_cwd(&self, cwd: Option<PathBuf>) {
        *self.latest_cwd.lock().unwrap_or_else(|p| p.into_inner()) = cwd;
    }

    /// Schedule a coalesced, single-flight background refresh for `cwd`.
    fn schedule_refresh(&self, cwd: PathBuf, initial_debounce_ms: u64) {
        self.set_latest_cwd(Some(cwd));
        schedule_refresh_worker(
            self.data.clone(),
            self.latest_cwd.clone(),
            self.refresh_in_flight.clone(),
            self.refresh_pending.clone(),
            initial_debounce_ms,
        );
    }

    /// Start watching `.git/` directory for changes.
    /// When a change is detected, triggers a debounced single-flight async refresh.
    fn start_watch(&self, cwd: PathBuf) {
        // Find .git directory
        let git_path = match find_git_dir(&cwd) {
            Some(p) => p,
            None => return,
        };

        let git_dir = resolve_git_dir(&git_path);
        let watch_target = git_dir;

        let data = self.data.clone();
        let latest_cwd = self.latest_cwd.clone();
        let refresh_in_flight = self.refresh_in_flight.clone();
        let refresh_pending = self.refresh_pending.clone();
        let cwd_for_refresh = cwd;

        let result = notify::Config::default()
            .with_poll_interval(std::time::Duration::from_secs(2))
            .with_compare_contents(false);

        let mut watcher = match notify::RecommendedWatcher::new(
            move |res: Result<notify::Event, notify::Error>| {
                if let Ok(event) = res {
                    // Only react to content-changing events (ignore metadata-only)
                    match event.kind {
                        EventKind::Create(_)
                        | EventKind::Modify(notify::event::ModifyKind::Data(_))
                        | EventKind::Modify(notify::event::ModifyKind::Any)
                        | EventKind::Modify(notify::event::ModifyKind::Other) => {}
                        _ => return,
                    }

                    // Coalesced, debounced async refresh on .git change
                    let should_schedule = latest_cwd
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_deref()
                        == Some(cwd_for_refresh.as_path());
                    if should_schedule {
                        schedule_refresh_worker(
                            data.clone(),
                            latest_cwd.clone(),
                            refresh_in_flight.clone(),
                            refresh_pending.clone(),
                            WATCHER_DEBOUNCE_MS,
                        );
                    }
                }
            },
            result,
        ) {
            Ok(w) => w,
            Err(_) => return,
        };

        // Watch the .git directory
        use notify::Watcher;
        if watcher.watch(&watch_target, notify::RecursiveMode::Recursive).is_err() {
            return;
        }

        // Store watcher (drops old one if exists)
        *self.watcher.lock().unwrap_or_else(|p| p.into_inner()) = Some(watcher);
    }

    /// Stop the filesystem watcher.
    fn stop_watch(&self) {
        *self.watcher.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// Coalesced single-flight refresh worker with SeqCst lost-wakeup protection
/// (required on weakly-ordered ARM64 macOS/Linux) and strict lock ordering
/// (`latest_cwd` -> `data`) to prevent stale overwrites after a fast `cd`.
fn schedule_refresh_worker(
    data: Arc<Mutex<Option<(PathBuf, GitInfo)>>>,
    latest_cwd: Arc<Mutex<Option<PathBuf>>>,
    in_flight: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    initial_debounce_ms: u64,
) {
    pending.store(true, Ordering::SeqCst);
    if in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    std::thread::spawn(move || {
        let mut debounce_ms = initial_debounce_ms;
        loop {
            if debounce_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(debounce_ms));
            }
            pending.store(false, Ordering::SeqCst);

            let target = latest_cwd
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(target_cwd) = target {
                let info = discover_git_info_sync(&target_cwd);
                // Hold `latest_cwd` while writing `data` (lock order: latest_cwd -> data)
                // so a concurrent `on_directory_changed` cannot be overwritten by stale data.
                let latest_guard = latest_cwd.lock().unwrap_or_else(|p| p.into_inner());
                if latest_guard.as_deref() == Some(target_cwd.as_path()) {
                    let mut data_guard = data.lock().unwrap_or_else(|p| p.into_inner());
                    *data_guard = info.map(|i| (target_cwd, i));
                }
            }

            if pending.load(Ordering::SeqCst) {
                debounce_ms = WATCHER_DEBOUNCE_MS;
                continue;
            }
            in_flight.store(false, Ordering::SeqCst);
            // SeqCst lost-wakeup guard: if a new request arrived right before clearing
            // `in_flight`, re-acquire and continue instead of dropping the update.
            if pending.load(Ordering::SeqCst)
                && in_flight
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                debounce_ms = WATCHER_DEBOUNCE_MS;
                continue;
            }
            break;
        }
    });
}

// ── Public API ──────────────────────────────────────────────────────

/// Called when cd-ing into a new directory.
/// - If inside a git repo: instant `.git/HEAD` read + start watching `.git/`
///   + schedule single-flight async full status refresh
/// - If not in a git repo: clear cache + stop watcher
pub fn on_directory_changed(cwd: PathBuf) {
    if find_git_dir(&cwd).is_some() {
        // Instant branch name only (zero subprocesses, microseconds).
        let fast_info = discover_git_branch_fast(&cwd);
        {
            let mut latest_guard = GIT_CACHE
                .latest_cwd
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            *latest_guard = Some(cwd.clone());
            let mut data_guard = GIT_CACHE.data.lock().unwrap_or_else(|p| p.into_inner());
            *data_guard = fast_info.map(|i| (cwd.clone(), i));
        }
        // Start watching .git for future changes
        GIT_CACHE.start_watch(cwd.clone());
        // Full porcelain status + ahead/behind asynchronously
        GIT_CACHE.schedule_refresh(cwd, 0);
    } else {
        // Not a git repo — clear cache under consistent lock order (latest_cwd -> data)
        // and stop watching.
        {
            let mut latest_guard = GIT_CACHE
                .latest_cwd
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            *latest_guard = None;
            let mut data_guard = GIT_CACHE.data.lock().unwrap_or_else(|p| p.into_inner());
            data_guard.take();
        }
        GIT_CACHE.stop_watch();
    }
}

/// Trigger a coalesced background git info refresh. Called after command
/// execution as a fallback (most changes are caught by the filesystem watcher).
pub fn refresh_git_info_async(cwd: PathBuf) {
    GIT_CACHE.schedule_refresh(cwd, 0);
}

/// Prompt rendering context, shared by all modules.
pub struct AshContext {
    /// Current working directory
    pub cwd: PathBuf,
    /// User HOME directory
    pub home: PathBuf,
    /// Last command duration in milliseconds (None = first prompt)
    pub cmd_duration_ms: Option<u64>,
    /// Last command exit code (None = first prompt)
    pub last_status: Option<i32>,
    /// Prompt configuration
    pub config: AshConfig,
    /// PLAN-105: active virtual environment or conda badge name
    pub venv_name: Option<String>,
}

impl AshContext {
    /// Build context from current environment (no I/O — reads global cache only)
    pub fn from_current() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            home: dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")),
            cmd_duration_ms: None,
            last_status: None,
            config: AshConfig::default(),
            venv_name: None,
        }
    }

    /// Build context with explicit shell state
    pub fn new(
        cwd: PathBuf,
        home: PathBuf,
        cmd_duration_ms: Option<u64>,
        last_status: Option<i32>,
        config: AshConfig,
    ) -> Self {
        Self {
            cwd,
            home,
            cmd_duration_ms,
            last_status,
            config,
            venv_name: None,
        }
    }

    /// Attach an active virtual environment / conda environment badge name.
    pub fn with_venv_name(mut self, venv_name: Option<String>) -> Self {
        self.venv_name = venv_name;
        self
    }

    /// Get git info from the global cache. Never blocks, never does I/O.
    /// Returns None if not yet cached for this directory.
    pub fn git_info(&self) -> Option<GitInfo> {
        GIT_CACHE.get(&self.cwd)
    }
}

// ── Fast git discovery ──────────────────────────────────────────────

/// Instant branch discovery by reading `.git/HEAD` directly (zero subprocesses).
fn discover_git_branch_fast(cwd: &Path) -> Option<GitInfo> {
    let git_path = find_git_dir(cwd)?;
    let git_dir = resolve_git_dir(&git_path);
    let head_content = read_file(&git_dir.join("HEAD"))?;
    let head_trimmed = head_content.trim();
    let branch = head_trimmed
        .strip_prefix("ref: refs/heads/")
        .map(|s| s.to_string())
        .unwrap_or_else(|| head_trimmed.chars().take(7).collect());
    if branch.is_empty() {
        return None;
    }
    let root = git_path.parent()?.to_path_buf();
    Some(GitInfo {
        branch,
        status: GitStatus::default(),
        root,
    })
}

/// Synchronous git discovery — called from background thread.
fn discover_git_info_sync(cwd: &Path) -> Option<GitInfo> {
    let git_path = find_git_dir(cwd)?;

    // Resolve .git file (worktrees have `gitdir: ...` pointer)
    let git_dir = resolve_git_dir(&git_path);

    let mut info = discover_git_branch_fast(cwd)?;

    // Get status (this is the only subprocess call)
    let status = read_porcelain_status(cwd).unwrap_or_default();
    let (ahead, behind) = read_ahead_behind(&git_dir, cwd);
    info.status = GitStatus { ahead, behind, ..status };
    Some(info)
}

/// Find the .git directory by walking up from `cwd`.
fn find_git_dir(cwd: &Path) -> Option<PathBuf> {
    let mut dir = cwd;
    loop {
        let git = dir.join(".git");
        if git.exists() {
            return Some(git);
        }
        dir = dir.parent()?;
    }
}

/// Resolve a `.git` path to the actual git directory.
/// Handles worktree `.git` files that contain `gitdir: ...` pointers.
fn resolve_git_dir(git_path: &Path) -> PathBuf {
    if git_path.is_file() {
        if let Some(content) = read_file(git_path) {
            if let Some(gitdir) = content.trim().strip_prefix("gitdir: ") {
                let resolved = git_path.parent()
                    .map(|p| p.join(gitdir))
                    .unwrap_or_else(|| gitdir.into());
                if resolved.exists() {
                    return resolved;
                }
            }
        }
    }
    git_path.to_path_buf()
}

/// Read a file to string, returning None on any error.
fn read_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Read ahead/behind counts by comparing HEAD and upstream refs.
fn read_ahead_behind(git_dir: &Path, cwd: &Path) -> (usize, usize) {
    let head_content = read_file(&git_dir.join("HEAD")).unwrap_or_default();
    let head_ref = head_content.trim().strip_prefix("ref: ").unwrap_or("").to_string();
    let head_hash = if head_ref.starts_with("refs/") {
        read_file(&git_dir.join(&head_ref)).unwrap_or_default()
    } else {
        head_content
    };
    let head_hash = head_hash.trim().to_string();

    if head_hash.is_empty() {
        return (0, 0);
    }

    let branch = head_ref.strip_prefix("refs/heads/").unwrap_or("");
    if branch.is_empty() {
        return (0, 0);
    }

    let upstream_path = git_dir.join(format!("refs/remotes/origin/{}", branch));
    let upstream_hash = match read_file(&upstream_path) {
        Some(s) => s.trim().to_string(),
        None => return (0, 0),
    };

    if upstream_hash.is_empty() || head_hash == upstream_hash {
        return (0, 0);
    }

    // Hashes differ — need git to count. This only runs when actually diverged.
    if let Ok(output) = std::process::Command::new("git")
        .args(["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
        .current_dir(cwd)
        .output()
    {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout);
            if let Some((a, b)) = s.trim().split_once('\t') {
                return (
                    a.trim().parse().unwrap_or(0),
                    b.trim().parse().unwrap_or(0),
                );
            }
        }
    }

    (0, 0)
}

/// Run `git status --porcelain` and parse the output.
fn read_porcelain_status(cwd: &Path) -> Option<GitStatus> {
    let output = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(cwd)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let mut status = GitStatus::default();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if line.len() < 2 {
            continue;
        }
        let x = line.as_bytes()[0];
        let y = line.as_bytes()[1];

        if x != b' ' && x != b'?' {
            status.staged += 1;
        }
        if y != b' ' && y != b'?' {
            status.unstaged += 1;
        }
        if x == b'?' && y == b'?' {
            status.untracked += 1;
        }
        if x == b'U' || y == b'U' || (x == b'A' && y == b'A') || (x == b'D' && y == b'D') {
            status.conflicted += 1;
        }
    }

    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_context_from_current() {
        let ctx = AshContext::from_current();
        assert!(ctx.cwd.exists());
        assert!(ctx.home.exists());
        assert!(ctx.cmd_duration_ms.is_none());
        assert!(ctx.last_status.is_none());
    }

    #[test]
    fn test_context_with_explicit_state() {
        let ctx = AshContext::new(
            PathBuf::from("/tmp"),
            PathBuf::from("/home/user"),
            Some(1500),
            Some(0),
            AshConfig::default(),
        );
        assert_eq!(ctx.cwd, PathBuf::from("/tmp"));
        assert_eq!(ctx.cmd_duration_ms, Some(1500));
        assert_eq!(ctx.last_status, Some(0));
    }

    #[test]
    fn plan104_discover_git_branch_fast_normal_and_worktree() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "ash-p104-git-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        // Non-git dir returns None
        assert!(discover_git_branch_fast(&tmp_dir).is_none());

        // Normal .git directory
        let repo = tmp_dir.join("repo");
        let dot_git = repo.join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::write(dot_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let info = discover_git_branch_fast(&repo).expect("normal repo branch");
        assert_eq!(info.branch, "main");
        assert_eq!(info.root, repo);

        // Detached HEAD
        std::fs::write(dot_git.join("HEAD"), "abcdef1234567890\n").unwrap();
        let detached = discover_git_branch_fast(&repo).expect("detached HEAD");
        assert_eq!(detached.branch, "abcdef1");

        // Worktree .git pointer file
        let wt = tmp_dir.join("wt");
        let wt_gitdir = tmp_dir.join("real-gitdir");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::write(wt_gitdir.join("HEAD"), "ref: refs/heads/feat/wt\n").unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();
        let wt_info = discover_git_branch_fast(&wt).expect("worktree branch");
        assert_eq!(wt_info.branch, "feat/wt");
        assert_eq!(wt_info.root, wt);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn plan104_burst_refresh_coalesces_cleanly() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "ash-p104-git-burst-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let data = Arc::new(Mutex::new(None));
        let latest_cwd = Arc::new(Mutex::new(Some(tmp_dir.clone())));
        let in_flight = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        for _ in 0..20 {
            schedule_refresh_worker(
                data.clone(),
                latest_cwd.clone(),
                in_flight.clone(),
                pending.clone(),
                10,
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(!in_flight.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn plan104_stale_cwd_does_not_overwrite_newer_cache() {
        let base = std::env::temp_dir().join(format!(
            "ash-p104-git-stale-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old_dir = base.join("old");
        let new_dir = base.join("new");
        let new_git = new_dir.join(".git");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&new_git).unwrap();
        std::fs::write(new_git.join("HEAD"), "ref: refs/heads/new-branch\n").unwrap();
        let data = Arc::new(Mutex::new(Some((
            old_dir.clone(),
            GitInfo {
                branch: "old-branch".into(),
                status: GitStatus::default(),
                root: old_dir.clone(),
            },
        ))));
        let latest_cwd = Arc::new(Mutex::new(Some(new_dir.clone())));
        let in_flight = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));

        schedule_refresh_worker(data.clone(), latest_cwd.clone(), in_flight.clone(), pending, 0);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let guard = data.lock().unwrap();
        assert_eq!(guard.as_ref().map(|(p, _)| p.as_path()), Some(new_dir.as_path()));
        assert_eq!(guard.as_ref().map(|(_, info)| info.branch.as_str()), Some("new-branch"));
        drop(guard);
        let _ = std::fs::remove_dir_all(&base);
    }
}
