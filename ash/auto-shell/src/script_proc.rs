//! Script-mode background process handles (`proc` command, Design 044 / PLAN-111).
//!
//! Spawns direct child processes (no platform shell wrapper), captures stdout
//! and stderr into a bounded ring buffer (with optional log file teeing),
//! supports regex readiness waits, and reuses [`crate::agent::exec::ProcessTreeGuard`]
//! for full process-tree termination on Windows (Job Object) and Unix (`killpg`).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ash_core::cmd::encoding::decode_external_bytes;
use ash_core::cmd::external::ProcessEnv;
use miette::{IntoDiagnostic, Result};
use regex::Regex;

use crate::agent::exec::ProcessTreeGuard;

const MAX_PROC_LINES: usize = 20_000;
static PROC_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub id: String,
    pub pid: u32,
    pub command: String,
    pub state: String,
    pub exit_code: Option<i32>,
    pub total_lines: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcWaitInfo {
    pub id: String,
    pub state: String,
    pub exit_code: Option<i32>,
    pub matched: bool,
    pub matched_line: Option<String>,
    pub timed_out: bool,
    pub elapsed_ms: u64,
}

struct OutputBuf {
    lines: Vec<String>,
    evicted: usize,
    open_streams: u8,
}

impl OutputBuf {
    fn new(open_streams: u8) -> Self {
        Self {
            lines: Vec::new(),
            evicted: 0,
            open_streams,
        }
    }

    fn total_lines(&self) -> usize {
        self.evicted + self.lines.len()
    }

    fn push_line(&mut self, line: String) {
        self.lines.push(line);
        if self.lines.len() > MAX_PROC_LINES {
            let overflow = self.lines.len() - MAX_PROC_LINES;
            self.lines.drain(0..overflow);
            self.evicted = self.evicted.saturating_add(overflow);
        }
    }
}

fn spawn_stream_reader(
    pipe: Option<impl Read + Send + 'static>,
    shared: Arc<(Mutex<OutputBuf>, Condvar)>,
    log_file: Option<Arc<Mutex<File>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let Some(mut reader) = pipe else {
            let (lock, cvar) = &*shared;
            if let Ok(mut buf) = lock.lock() {
                buf.open_streams = buf.open_streams.saturating_sub(1);
                cvar.notify_all();
            }
            return;
        };

        let mut raw_acc = Vec::<u8>::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    // Tee raw bytes to log file before locking OutputBuf to avoid lock nesting.
                    if let Some(ref lf) = log_file {
                        if let Ok(mut f) = lf.lock() {
                            let _ = f.write_all(&chunk[..n]);
                            let _ = f.flush();
                        }
                    }
                    raw_acc.extend_from_slice(&chunk[..n]);
                    let mut complete_lines = Vec::new();
                    while let Some(pos) = raw_acc.iter().position(|&b| b == b'\n') {
                        let line_bytes: Vec<u8> = raw_acc.drain(..=pos).collect();
                        let without_nl = line_bytes.strip_suffix(b"\n").unwrap_or(&line_bytes);
                        let without_cr = without_nl.strip_suffix(b"\r").unwrap_or(without_nl);
                        complete_lines.push(decode_external_bytes(without_cr));
                    }
                    if !complete_lines.is_empty() {
                        let (lock, cvar) = &*shared;
                        if let Ok(mut buf) = lock.lock() {
                            for line in complete_lines {
                                buf.push_line(line);
                            }
                            cvar.notify_all();
                        }
                    }
                }
                Err(_) => break,
            }
        }

        let trailing = if !raw_acc.is_empty() {
            let without_cr = raw_acc.strip_suffix(b"\r").unwrap_or(&raw_acc);
            Some(decode_external_bytes(without_cr))
        } else {
            None
        };

        let (lock, cvar) = &*shared;
        if let Ok(mut buf) = lock.lock() {
            if let Some(line) = trailing {
                buf.push_line(line);
            }
            buf.open_streams = buf.open_streams.saturating_sub(1);
            cvar.notify_all();
        }
    })
}

struct ManagedProc {
    id: String,
    pid: u32,
    command: String,
    started_at: Instant,
    child: Child,
    tree_guard: ProcessTreeGuard,
    output: Arc<(Mutex<OutputBuf>, Condvar)>,
    _readers: Vec<JoinHandle<()>>,
    exit_code: Option<i32>,
    killed: bool,
}

impl ManagedProc {
    fn refresh(&mut self) -> &'static str {
        if self.killed {
            return "killed";
        }
        if self.exit_code.is_some() {
            return "exited";
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exit_code = Some(status.code().unwrap_or(1));
                let (_, cvar) = &*self.output;
                cvar.notify_all();
                "exited"
            }
            Ok(None) => "running",
            Err(_) => {
                self.exit_code = Some(1);
                let (_, cvar) = &*self.output;
                cvar.notify_all();
                "exited"
            }
        }
    }

    fn info(&mut self) -> ProcInfo {
        let state = self.refresh();
        let total_lines = self
            .output
            .0
            .lock()
            .map(|b| b.total_lines())
            .unwrap_or(0);
        ProcInfo {
            id: self.id.clone(),
            pid: self.pid,
            command: self.command.clone(),
            state: state.to_string(),
            exit_code: self.exit_code,
            total_lines,
            elapsed_ms: self.started_at.elapsed().as_millis() as u64,
        }
    }

    fn terminate_and_reap(&mut self) {
        if !self.killed && self.exit_code.is_none() {
            let _ = self.refresh();
            if self.exit_code.is_some() {
                return;
            }
            self.tree_guard.terminate(self.pid);
            let _ = self.child.kill();
            if let Ok(status) = self.child.wait() {
                self.exit_code = status.code();
            }
            self.killed = true;
            let (_, cvar) = &*self.output;
            cvar.notify_all();
        }
    }
}

pub struct ScriptProcManager {
    procs: HashMap<String, ManagedProc>,
}

impl Default for ScriptProcManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptProcManager {
    pub fn new() -> Self {
        Self {
            procs: HashMap::new(),
        }
    }

    pub fn spawn(
        &mut self,
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &ProcessEnv,
        log_file: Option<&Path>,
    ) -> Result<ProcInfo> {
        let log_handle = if let Some(path) = log_file {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            let file = File::create(path)
                .into_diagnostic()
                .map_err(|e| miette::miette!("proc spawn: cannot create log file '{}': {e}", path.display()))?;
            Some(Arc::new(Mutex::new(file)))
        } else {
            None
        };

        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        env.apply_to(&mut cmd);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .into_diagnostic()
            .map_err(|e| miette::miette!("proc spawn: failed to start '{program}': {e}"))?;
        let pid = child.id();
        let tree_guard = ProcessTreeGuard::attach(&child);

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let shared = Arc::new((Mutex::new(OutputBuf::new(2)), Condvar::new()));
        let r1 = spawn_stream_reader(stdout, Arc::clone(&shared), log_handle.clone());
        let r2 = spawn_stream_reader(stderr, Arc::clone(&shared), log_handle);

        let id = format!("proc-{}", PROC_SEQ.fetch_add(1, Ordering::Relaxed));
        let display_cmd = if args.is_empty() {
            program.to_string()
        } else {
            format!("{program} {}", args.join(" "))
        };
        let mut proc_entry = ManagedProc {
            id: id.clone(),
            pid,
            command: display_cmd,
            started_at: Instant::now(),
            child,
            tree_guard,
            output: shared,
            _readers: vec![r1, r2],
            exit_code: None,
            killed: false,
        };
        let info = proc_entry.info();
        self.procs.insert(id, proc_entry);
        Ok(info)
    }

    pub fn status(&mut self, id: &str) -> Result<ProcInfo> {
        let entry = self
            .procs
            .get_mut(id)
            .ok_or_else(|| miette::miette!("proc: unknown handle '{id}'"))?;
        Ok(entry.info())
    }

    pub fn alive(&mut self, id: &str) -> Result<bool> {
        let info = self.status(id)?;
        Ok(info.state == "running")
    }

    pub fn tail(&mut self, id: &str, max_lines: usize) -> Result<Vec<String>> {
        let entry = self
            .procs
            .get_mut(id)
            .ok_or_else(|| miette::miette!("proc: unknown handle '{id}'"))?;
        let _ = entry.refresh();
        let guard = entry
            .output
            .0
            .lock()
            .map_err(|_| miette::miette!("proc tail: buffer lock poisoned"))?;
        let take = max_lines.min(guard.lines.len());
        let start = guard.lines.len().saturating_sub(take);
        Ok(guard.lines[start..].to_vec())
    }

    pub fn wait(
        &mut self,
        id: &str,
        timeout_ms: Option<u64>,
        pattern: Option<&str>,
    ) -> Result<ProcWaitInfo> {
        let regex = match pattern {
            Some(pat) => Some(
                Regex::new(pat)
                    .map_err(|e| miette::miette!("proc wait: invalid regex '{pat}': {e}"))?,
            ),
            None => None,
        };

        let entry = self
            .procs
            .get_mut(id)
            .ok_or_else(|| miette::miette!("proc: unknown handle '{id}'"))?;
        let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
        let mut scan_from = 0usize;

        loop {
            let mut found_match: Option<String> = None;
            if let Some(ref re) = regex {
                if let Ok(buf) = entry.output.0.lock() {
                    let abs_start = buf.evicted;
                    let start_idx = scan_from.saturating_sub(abs_start).min(buf.lines.len());
                    for line in &buf.lines[start_idx..] {
                        if re.is_match(line) {
                            found_match = Some(line.clone());
                            break;
                        }
                    }
                    scan_from = buf.total_lines();
                }
            }
            if let Some(matched_line) = found_match {
                let state = entry.refresh().to_string();
                return Ok(ProcWaitInfo {
                    id: entry.id.clone(),
                    state,
                    exit_code: entry.exit_code,
                    matched: true,
                    matched_line: Some(matched_line),
                    timed_out: false,
                    elapsed_ms: entry.started_at.elapsed().as_millis() as u64,
                });
            }

            let state = entry.refresh();
            if state != "running" {
                // Drain reader threads until EOF (bounded by remaining deadline
                // or a short grace window) so fast-exiting commands never race
                // pattern matching against pipe closure.
                let mut matched_line = None;
                if let Some(ref re) = regex {
                    let drain_deadline = deadline
                        .unwrap_or_else(|| Instant::now() + Duration::from_millis(500));
                    if let Ok(mut guard) = entry.output.0.lock() {
                        loop {
                            let start_idx =
                                scan_from.saturating_sub(guard.evicted).min(guard.lines.len());
                            for line in &guard.lines[start_idx..] {
                                if re.is_match(line) {
                                    matched_line = Some(line.clone());
                                    break;
                                }
                            }
                            scan_from = guard.total_lines();
                            if matched_line.is_some() || guard.open_streams == 0 {
                                break;
                            }
                            let now = Instant::now();
                            if now >= drain_deadline {
                                break;
                            }
                            let wait_dur = (drain_deadline - now).min(Duration::from_millis(25));
                            match entry.output.1.wait_timeout(guard, wait_dur) {
                                Ok((g, _)) => guard = g,
                                Err(_) => break,
                            }
                        }
                    }
                }
                return Ok(ProcWaitInfo {
                    id: entry.id.clone(),
                    state: state.to_string(),
                    exit_code: entry.exit_code,
                    matched: matched_line.is_some(),
                    matched_line,
                    timed_out: false,
                    elapsed_ms: entry.started_at.elapsed().as_millis() as u64,
                });
            }

            if let Some(dl) = deadline {
                let now = Instant::now();
                if now >= dl {
                    return Ok(ProcWaitInfo {
                        id: entry.id.clone(),
                        state: "running".to_string(),
                        exit_code: None,
                        matched: false,
                        matched_line: None,
                        timed_out: true,
                        elapsed_ms: entry.started_at.elapsed().as_millis() as u64,
                    });
                }
                let wait_dur = (dl - now).min(Duration::from_millis(25));
                if let Ok(guard) = entry.output.0.lock() {
                    let _ = entry.output.1.wait_timeout(guard, wait_dur);
                }
            } else if let Ok(guard) = entry.output.0.lock() {
                let _ = entry.output.1.wait_timeout(guard, Duration::from_millis(25));
            }
        }
    }

    pub fn kill(&mut self, id: &str) -> Result<ProcInfo> {
        let entry = self
            .procs
            .get_mut(id)
            .ok_or_else(|| miette::miette!("proc: unknown handle '{id}'"))?;
        entry.terminate_and_reap();
        Ok(entry.info())
    }

    pub fn kill_ids(&mut self, ids: &[String]) {
        for id in ids {
            if let Some(entry) = self.procs.get_mut(id) {
                entry.terminate_and_reap();
            }
        }
    }

    pub fn list(&mut self) -> Vec<ProcInfo> {
        let mut keys: Vec<String> = self.procs.keys().cloned().collect();
        keys.sort();
        keys.into_iter()
            .filter_map(|k| self.procs.get_mut(&k).map(ManagedProc::info))
            .collect()
    }
}

impl Drop for ScriptProcManager {
    fn drop(&mut self) {
        for entry in self.procs.values_mut() {
            entry.terminate_and_reap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_wait_tail_and_kill_lifecycle() {
        let mut mgr = ScriptProcManager::new();
        let cwd = std::env::temp_dir();
        let env = ProcessEnv::default();
        #[cfg(windows)]
        let (prog, args) = (
            "cmd",
            vec!["/c".to_string(), "echo ready && ping -n 6 127.0.0.1 >nul".to_string()],
        );
        #[cfg(unix)]
        let (prog, args) = (
            "sh",
            vec!["-c".to_string(), "echo ready; sleep 5".to_string()],
        );

        let info = mgr.spawn(prog, &args, &cwd, &env, None).unwrap();
        assert_eq!(info.state, "running");

        let wait = mgr.wait(&info.id, Some(5_000), Some("ready")).unwrap();
        assert!(wait.matched);
        assert!(!wait.timed_out);

        let tail = mgr.tail(&info.id, 10).unwrap();
        assert!(tail.iter().any(|l| l.contains("ready")));

        let killed = mgr.kill(&info.id).unwrap();
        assert_eq!(killed.state, "killed");
        assert!(!mgr.alive(&info.id).unwrap());
    }
}
