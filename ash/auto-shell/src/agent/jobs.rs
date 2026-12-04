//! Managed Background Jobs for Agent mode (PLAN-098 Phase 1B).
//!
//! Provides deterministic `job_start`, `job_list`, `job_status`, `job_tail`,
//! `job_wait` (regex readiness + timeout), `job_send`, and `job_kill` handles
//! with SecurityPolicy pre-checking, ProcessTreeGuard cleanup, and output
//! sanitization/redaction.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ash_core::cmd::encoding::decode_external_bytes;
use miette::{IntoDiagnostic, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::shell::Shell;

use super::check::check_command;
use super::envelope::{CheckDecision, AGENT_SCHEMA_VERSION};
use super::exec::{configure_agent_command, ProcessTreeGuard};
use super::spill::{clean_output, redact_secrets};
use super::AgentConfig;

const MAX_JOB_LINES: usize = 20_000;
static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Exited,
    Killed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    pub schema_version: String,
    pub job_id: String,
    pub pid: u32,
    pub command: String,
    pub state: JobState,
    pub exit_code: Option<i32>,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobTailResult {
    pub schema_version: String,
    pub job_id: String,
    pub state: JobState,
    pub cursor: usize,
    pub next_cursor: usize,
    pub total_lines: usize,
    pub has_more: bool,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobWaitResult {
    pub schema_version: String,
    pub job_id: String,
    pub state: JobState,
    pub exit_code: Option<i32>,
    pub matched: bool,
    pub matched_line: Option<String>,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    pub total_lines: usize,
}

struct JobOutputBuffer {
    lines: Vec<String>,
    evicted_lines: usize,
    total_bytes: usize,
    open_streams: u8,
}

impl JobOutputBuffer {
    fn new(open_streams: u8) -> Self {
        Self {
            lines: Vec::new(),
            evicted_lines: 0,
            total_bytes: 0,
            open_streams,
        }
    }

    fn total_lines(&self) -> usize {
        self.evicted_lines + self.lines.len()
    }

    fn push_line(&mut self, line: String, strip_ansi: bool, redact: bool) {
        let mut cleaned = clean_output(&line, strip_ansi);
        if redact {
            cleaned = redact_secrets(&cleaned);
        }
        self.total_bytes = self.total_bytes.saturating_add(cleaned.len() + 1);
        self.lines.push(cleaned);
        if self.lines.len() > MAX_JOB_LINES {
            let overflow = self.lines.len() - MAX_JOB_LINES;
            self.lines.drain(0..overflow);
            self.evicted_lines = self.evicted_lines.saturating_add(overflow);
        }
    }
}

fn spawn_job_reader(
    pipe: Option<impl Read + Send + 'static>,
    shared: Arc<(Mutex<JobOutputBuffer>, Condvar)>,
    strip_ansi: bool,
    redact: bool,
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

        let mut raw_acc: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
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
                                buf.push_line(line, strip_ansi, redact);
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
                buf.push_line(line, strip_ansi, redact);
            }
            buf.open_streams = buf.open_streams.saturating_sub(1);
            cvar.notify_all();
        }
    })
}

struct ManagedJob {
    job_id: String,
    pid: u32,
    command: String,
    started_at: Instant,
    child: Child,
    stdin: Option<ChildStdin>,
    tree_guard: ProcessTreeGuard,
    output: Arc<(Mutex<JobOutputBuffer>, Condvar)>,
    _stdout_thread: JoinHandle<()>,
    _stderr_thread: JoinHandle<()>,
    exit_code: Option<i32>,
    killed: bool,
}

impl ManagedJob {
    fn refresh(&mut self) -> JobState {
        if self.killed {
            return JobState::Killed;
        }
        if self.exit_code.is_some() {
            return JobState::Exited;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exit_code = Some(status.code().unwrap_or(1));
                self.stdin = None;
                let (_, cvar) = &*self.output;
                cvar.notify_all();
                JobState::Exited
            }
            Ok(None) => JobState::Running,
            Err(_) => {
                self.exit_code = Some(1);
                self.stdin = None;
                JobState::Exited
            }
        }
    }

    fn info(&mut self) -> JobInfo {
        let state = self.refresh();
        let (total_lines, total_bytes) = self
            .output
            .0
            .lock()
            .map(|b| (b.total_lines(), b.total_bytes))
            .unwrap_or((0, 0));
        JobInfo {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            job_id: self.job_id.clone(),
            pid: self.pid,
            command: self.command.clone(),
            state,
            exit_code: self.exit_code,
            total_lines,
            total_bytes,
            elapsed_ms: self.started_at.elapsed().as_millis() as u64,
        }
    }

    fn terminate_and_reap(&mut self) {
        self.stdin = None;
        if !self.killed && self.exit_code.is_none() {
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

/// Manages persistent background processes inside an `AgentSession`.
pub struct AgentJobManager {
    jobs: HashMap<String, ManagedJob>,
}

impl Default for AgentJobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentJobManager {
    pub fn new() -> Self {
        Self {
            jobs: HashMap::new(),
        }
    }

    pub fn start(&mut self, command_line: &str, shell: &Shell, cfg: &AgentConfig) -> Result<JobInfo> {
        let trimmed = command_line.trim();
        if trimmed.is_empty() {
            miette::bail!("job_start: command string is empty");
        }

        let check = check_command(shell, trimmed);
        if check.decision == CheckDecision::Deny {
            let reason = check
                .denied_reasons
                .first()
                .map(|d| format!("{} ({})", d.message, d.remediation))
                .unwrap_or_else(|| "denied by security policy".to_string());
            miette::bail!("job_start denied: {reason}");
        }

        let parts = crate::command_result::parse_single_foreground(trimmed)
            .map_err(|e| miette::miette!("job_start requires a single foreground command: {}", e.stderr))?;
        if parts.is_empty() {
            miette::bail!("job_start: command string is empty");
        }

        let program = &parts[0];
        let args = &parts[1..];
        let proc_env = shell.process_env();
        let mut cmd = configure_agent_command(
            program,
            args,
            &shell.pwd(),
            &proc_env,
            cfg.isolate_env,
            &cfg.pass_env,
        );
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .into_diagnostic()
            .map_err(|e| miette::miette!("job_start failed to spawn '{program}': {e}"))?;

        let pid = child.id();
        let tree_guard = ProcessTreeGuard::attach(&child);
        let stdin = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let output = Arc::new((Mutex::new(JobOutputBuffer::new(2)), Condvar::new()));
        let stdout_thread = spawn_job_reader(
            stdout_pipe,
            Arc::clone(&output),
            cfg.strip_ansi,
            cfg.redact_secrets,
        );
        let stderr_thread = spawn_job_reader(
            stderr_pipe,
            Arc::clone(&output),
            cfg.strip_ansi,
            cfg.redact_secrets,
        );

        let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("job-{seq}");
        let mut job = ManagedJob {
            job_id: job_id.clone(),
            pid,
            command: trimmed.to_string(),
            started_at: Instant::now(),
            child,
            stdin,
            tree_guard,
            output,
            _stdout_thread: stdout_thread,
            _stderr_thread: stderr_thread,
            exit_code: None,
            killed: false,
        };
        let info = job.info();
        self.jobs.insert(job_id, job);
        Ok(info)
    }

    pub fn list(&mut self) -> Vec<JobInfo> {
        let mut ids: Vec<String> = self.jobs.keys().cloned().collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|id| self.jobs.get_mut(&id).map(ManagedJob::info))
            .collect()
    }

    pub fn status(&mut self, job_id: &str) -> Result<JobInfo> {
        let job = self
            .jobs
            .get_mut(job_id)
            .ok_or_else(|| miette::miette!("unknown job_id: {job_id}"))?;
        Ok(job.info())
    }

    pub fn tail(&mut self, job_id: &str, cursor: usize, limit: usize) -> Result<JobTailResult> {
        let job = self
            .jobs
            .get_mut(job_id)
            .ok_or_else(|| miette::miette!("unknown job_id: {job_id}"))?;
        let state = job.refresh();
        let capped_limit = limit.clamp(1, 2000);

        let guard = job
            .output
            .0
            .lock()
            .map_err(|_| miette::miette!("job output mutex poisoned"))?;
        let total_lines = guard.total_lines();
        let effective_cursor = cursor.max(guard.evicted_lines);
        let start_idx = effective_cursor.saturating_sub(guard.evicted_lines);
        let lines: Vec<String> = guard
            .lines
            .iter()
            .skip(start_idx)
            .take(capped_limit)
            .cloned()
            .collect();
        let next_cursor = effective_cursor + lines.len();
        let has_more = next_cursor < total_lines;

        Ok(JobTailResult {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            job_id: job_id.to_string(),
            state,
            cursor: effective_cursor,
            next_cursor,
            total_lines,
            has_more,
            lines,
        })
    }

    pub fn wait(
        &mut self,
        job_id: &str,
        until_pattern: Option<&str>,
        timeout_ms: u64,
        from_cursor: Option<usize>,
    ) -> Result<JobWaitResult> {
        let re = match until_pattern {
            Some(pat) => Some(
                Regex::new(pat)
                    .map_err(|e| miette::miette!("invalid until_pattern regex '{pat}': {e}"))?,
            ),
            None => None,
        };

        let job = self
            .jobs
            .get_mut(job_id)
            .ok_or_else(|| miette::miette!("unknown job_id: {job_id}"))?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);

        loop {
            let state = job.refresh();
            let (lock, cvar) = &*job.output;
            let guard = lock
                .lock()
                .map_err(|_| miette::miette!("job output mutex poisoned"))?;

            let total_lines = guard.total_lines();
            if let Some(ref regex) = re {
                let scan_from = from_cursor.unwrap_or(0).max(guard.evicted_lines);
                let start_idx = scan_from.saturating_sub(guard.evicted_lines);
                if let Some(line) = guard.lines.iter().skip(start_idx).find(|l| regex.is_match(l))
                {
                    return Ok(JobWaitResult {
                        schema_version: AGENT_SCHEMA_VERSION.to_string(),
                        job_id: job_id.to_string(),
                        state,
                        exit_code: job.exit_code,
                        matched: true,
                        matched_line: Some(line.clone()),
                        timed_out: false,
                        elapsed_ms: job.started_at.elapsed().as_millis() as u64,
                        total_lines,
                    });
                }
            }

            if state != JobState::Running && (re.is_none() || guard.open_streams == 0) {
                return Ok(JobWaitResult {
                    schema_version: AGENT_SCHEMA_VERSION.to_string(),
                    job_id: job_id.to_string(),
                    state,
                    exit_code: job.exit_code,
                    matched: false,
                    matched_line: None,
                    timed_out: false,
                    elapsed_ms: job.started_at.elapsed().as_millis() as u64,
                    total_lines,
                });
            }

            let now = Instant::now();
            if now >= deadline {
                return Ok(JobWaitResult {
                    schema_version: AGENT_SCHEMA_VERSION.to_string(),
                    job_id: job_id.to_string(),
                    state,
                    exit_code: job.exit_code,
                    matched: false,
                    matched_line: None,
                    timed_out: true,
                    elapsed_ms: job.started_at.elapsed().as_millis() as u64,
                    total_lines,
                });
            }

            let remaining = deadline.saturating_duration_since(now);
            let step = remaining.min(Duration::from_millis(50));
            let _ = cvar.wait_timeout(guard, step);
        }
    }

    pub fn send(&mut self, job_id: &str, text: &str) -> Result<JobInfo> {
        let job = self
            .jobs
            .get_mut(job_id)
            .ok_or_else(|| miette::miette!("unknown job_id: {job_id}"))?;
        let state = job.refresh();
        if state != JobState::Running {
            miette::bail!("job '{job_id}' is not running (state: {state:?})");
        }
        let Some(ref mut stdin) = job.stdin else {
            miette::bail!("job '{job_id}' stdin is closed");
        };
        stdin.write_all(text.as_bytes()).into_diagnostic()?;
        stdin.flush().into_diagnostic()?;
        Ok(job.info())
    }

    pub fn kill(&mut self, job_id: &str) -> Result<JobInfo> {
        let job = self
            .jobs
            .get_mut(job_id)
            .ok_or_else(|| miette::miette!("unknown job_id: {job_id}"))?;
        job.terminate_and_reap();
        Ok(job.info())
    }
}

impl Drop for AgentJobManager {
    fn drop(&mut self) {
        for job in self.jobs.values_mut() {
            job.terminate_and_reap();
        }
    }
}
