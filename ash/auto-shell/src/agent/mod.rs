//! AI Agent Deterministic Execution Runtime (`ash agent`, PLAN-097 Phase 1A).
//!
//! Provides Envelope v2 structured results, Token-Aware Spill-to-File
//! pagination, AST static pre-checking, anti-hang dual timeouts, secret
//! redaction, and a persistent Stdio JSON-RPC 2.0 / MCP server.

pub mod check;
pub mod checkpoint;
pub mod describe;
pub mod envelope;
pub mod exec;
pub mod jobs;
pub mod mcp;
pub mod sandbox;
pub mod spill;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use miette::Result;

use crate::shell::{OutputHook, Shell};

use self::check::check_command;
use self::describe::{describe_policy, describe_tools};
use self::checkpoint::{
    capture_dir_snapshot, diff_snapshots, CheckpointDiffResult, CheckpointInfo,
    CheckpointRestoreResult, CheckpointStore,
};
use self::envelope::{
    atom_to_structured_payload, AgentOutcome, AgentRunResult, AgentStatus, BinarySummary,
    CheckDecision, CheckResult, ReadOutputResult, SideEffects, TimingInfo, AGENT_SCHEMA_VERSION,
};
use self::exec::{run_external_agent_command, ExternalExecOptions, NON_INTERACTIVE_ENV};
use self::jobs::{AgentJobManager, JobInfo, JobTailResult, JobWaitResult};
use self::sandbox::SandboxLimits;
use self::spill::{clean_output, redact_secrets, OutputSpillStore};

/// In-memory OutputHook installed during `AgentSession` so script/host `>` prints
/// never leak to raw `stdout` (critical for `ash agent serve` Stdio JSON-RPC).
struct AgentOutputBuffer {
    buf: Arc<Mutex<String>>,
}

impl OutputHook for AgentOutputBuffer {
    fn emit(&self, output: &str) {
        if let Ok(mut guard) = self.buf.lock() {
            if !guard.is_empty() && !guard.ends_with('\n') {
                guard.push('\n');
            }
            guard.push_str(output);
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub max_output_bytes: usize,
    pub max_lines: usize,
    pub max_structured_rows: usize,
    pub timeout_ms: Option<u64>,
    pub idle_timeout_ms: Option<u64>,
    pub strip_ansi: bool,
    pub redact_secrets: bool,
    pub isolate_env: bool,
    pub pass_env: Vec<String>,
    pub spill_dir: Option<PathBuf>,
    pub checkpoint_dir: Option<PathBuf>,
    pub track_side_effects: bool,
    pub sandbox_limits: SandboxLimits,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_output_bytes: 32 * 1024,
            max_lines: 200,
            max_structured_rows: 100,
            timeout_ms: Some(30_000),
            idle_timeout_ms: None,
            strip_ansi: true,
            redact_secrets: true,
            isolate_env: true,
            pass_env: Vec::new(),
            spill_dir: None,
            checkpoint_dir: None,
            track_side_effects: false,
            sandbox_limits: SandboxLimits::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunOverrides {
    pub timeout_ms: Option<u64>,
    pub idle_timeout_ms: Option<u64>,
    pub max_output_bytes: Option<usize>,
    pub max_lines: Option<usize>,
    pub stdin_data: Option<String>,
    pub track_side_effects: Option<bool>,
}

/// Persistent stateful Agent session wrapping a `Shell` and `OutputSpillStore`.
pub struct AgentSession {
    pub shell: Shell,
    pub config: AgentConfig,
    pub spill_store: OutputSpillStore,
    pub checkpoints: CheckpointStore,
    pub jobs: AgentJobManager,
    script_output_buf: Arc<Mutex<String>>,
}

impl AgentSession {
    pub fn new(mut shell: Shell, config: AgentConfig) -> Self {
        shell.set_bash_compat(true);
        shell.set_capture_structured_atom(true);
        for (k, v) in NON_INTERACTIVE_ENV {
            shell.set_env_var(k, v);
        }
        let script_output_buf = Arc::new(Mutex::new(String::new()));
        shell.set_output_hook(Box::new(AgentOutputBuffer {
            buf: Arc::clone(&script_output_buf),
        }));

        let spill_store = match &config.spill_dir {
            Some(dir) => OutputSpillStore::new(dir.clone()),
            None => OutputSpillStore::default_temp(),
        };
        let checkpoints = match &config.checkpoint_dir {
            Some(dir) => CheckpointStore::new(dir.clone()),
            None => CheckpointStore::default_for_spill(spill_store.base_dir()),
        };

        Self {
            shell,
            config,
            spill_store,
            checkpoints,
            jobs: AgentJobManager::new(),
            script_output_buf,
        }
    }

    pub fn check(&self, command: &str) -> CheckResult {
        check_command(&self.shell, command)
    }

    pub fn read_output(
        &self,
        output_id: &str,
        offset: usize,
        limit: usize,
        grep: Option<&str>,
    ) -> Result<ReadOutputResult> {
        self.spill_store.read(output_id, offset, limit, grep)
    }

    pub fn job_start(&mut self, command: &str) -> Result<JobInfo> {
        self.jobs.start(command, &self.shell, &self.config)
    }

    pub fn job_list(&mut self) -> Vec<JobInfo> {
        self.jobs.list()
    }

    pub fn job_status(&mut self, job_id: &str) -> Result<JobInfo> {
        self.jobs.status(job_id)
    }

    pub fn job_tail(&mut self, job_id: &str, cursor: usize, limit: usize) -> Result<JobTailResult> {
        self.jobs.tail(job_id, cursor, limit)
    }

    pub fn job_wait(
        &mut self,
        job_id: &str,
        until_pattern: Option<&str>,
        timeout_ms: u64,
        from_cursor: Option<usize>,
    ) -> Result<JobWaitResult> {
        self.jobs.wait(job_id, until_pattern, timeout_ms, from_cursor)
    }

    pub fn job_send(&mut self, job_id: &str, text: &str) -> Result<JobInfo> {
        self.jobs.send(job_id, text)
    }

    pub fn job_kill(&mut self, job_id: &str) -> Result<JobInfo> {
        self.jobs.kill(job_id)
    }

    pub fn checkpoint_create(
        &self,
        label: Option<&str>,
        root: Option<&Path>,
    ) -> Result<CheckpointInfo> {
        let cwd = self.shell.pwd();
        let target = root.unwrap_or(&cwd);
        self.checkpoints.create(target, label)
    }

    pub fn checkpoint_list(&self) -> Result<Vec<CheckpointInfo>> {
        self.checkpoints.list()
    }

    pub fn checkpoint_diff(&self, checkpoint_id: &str) -> Result<CheckpointDiffResult> {
        self.checkpoints.diff(checkpoint_id)
    }

    pub fn checkpoint_restore(&self, checkpoint_id: &str) -> Result<CheckpointRestoreResult> {
        self.checkpoints.restore(checkpoint_id, &self.shell.policy)
    }

    pub fn checkpoint_drop(&self, checkpoint_id: &str) -> Result<()> {
        self.checkpoints.drop_checkpoint(checkpoint_id)
    }

    /// Execute a command/pipeline in this persistent session, returning Envelope v2.
    pub fn run(&mut self, command: &str, overrides: Option<RunOverrides>) -> AgentRunResult {
        let start = Instant::now();
        let trimmed = command.trim();
        let cwd = self.shell.pwd().display().to_string();

        if trimmed.is_empty() {
            return AgentRunResult {
                schema_version: AGENT_SCHEMA_VERSION.to_string(),
                status: AgentStatus::Failed,
                outcome: AgentOutcome::InvalidInput,
                exit_code: Some(2),
                pipe_statuses: Vec::new(),
                cwd,
                stdout: String::new(),
                stderr: "command string is empty".to_string(),
                structured: None,
                binary_output: None,
                output_handle: None,
                side_effects: None,
                denial: None,
                timing: TimingInfo {
                    wall_ms: start.elapsed().as_millis() as u64,
                },
                command_echo: command.to_string(),
            };
        }

        // 1. AST static pre-check against SecurityPolicy
        let check_res = self.check(trimmed);
        if check_res.decision == CheckDecision::Deny {
            let first_denial = check_res.denied_reasons.into_iter().next();
            let err_msg = first_denial
                .as_ref()
                .map(|d| d.message.clone())
                .unwrap_or_else(|| "denied by security policy".to_string());
            return AgentRunResult {
                schema_version: AGENT_SCHEMA_VERSION.to_string(),
                status: AgentStatus::Denied,
                outcome: AgentOutcome::Denied,
                exit_code: Some(1),
                pipe_statuses: Vec::new(),
                cwd,
                stdout: String::new(),
                stderr: err_msg,
                structured: None,
                binary_output: None,
                output_handle: None,
                side_effects: None,
                denial: first_denial,
                timing: TimingInfo {
                    wall_ms: start.elapsed().as_millis() as u64,
                },
                command_echo: if self.config.redact_secrets {
                    redact_secrets(trimmed)
                } else {
                    trimmed.to_string()
                },
            };
        }

        let ov = overrides.unwrap_or_default();
        let max_bytes = ov.max_output_bytes.unwrap_or(self.config.max_output_bytes);
        let max_lines = ov.max_lines.unwrap_or(self.config.max_lines);
        let track_se = ov
            .track_side_effects
            .unwrap_or(self.config.track_side_effects);
        let before_root = self.shell.pwd();
        let before_snap = if track_se {
            capture_dir_snapshot(&before_root, Some(self.spill_store.base_dir()))
        } else {
            None
        };

        // 2. Check if this is a single direct external command -> use anti-hang executor
        let mut raw_stdout = String::new();
        let mut raw_stderr = String::new();
        let mut outcome = AgentOutcome::Exited;
        let exit_code;
        let mut pipe_statuses = Vec::new();
        let mut structured = None;
        let mut binary_output = None;

        let single_external = crate::command_result::parse_single_foreground(trimmed)
            .ok()
            .filter(|parts| !parts.is_empty() && self.shell.classify_is_external_pub(&parts[0]));

        if let Some(parts) = single_external {
            let program = &parts[0];
            let args = &parts[1..];
            let proc_env = self.shell.process_env();
            let opts = ExternalExecOptions {
                timeout_ms: ov.timeout_ms.or(self.config.timeout_ms),
                idle_timeout_ms: ov.idle_timeout_ms.or(self.config.idle_timeout_ms),
                isolate_env: self.config.isolate_env,
                pass_env: self.config.pass_env.clone(),
                stdin_data: ov.stdin_data,
                limits: self.config.sandbox_limits.clone(),
                policy: Some(self.shell.policy.clone()),
            };
            let exec_out = run_external_agent_command(
                program,
                args,
                &self.shell.pwd(),
                &proc_env,
                &opts,
                None,
            );
            outcome = exec_out.outcome;
            exit_code = exec_out.exit_code;
            raw_stdout = exec_out.stdout;
            binary_output = exec_out.stdout_binary;
            raw_stderr = exec_out.stderr;
            if let Some(diag) = exec_out.diagnostic {
                if raw_stderr.is_empty() {
                    raw_stderr = diag;
                } else {
                    raw_stderr.push('\n');
                    raw_stderr.push_str(&diag);
                }
            }
        } else {
            // 3. Builtin / pipeline / chain / Auto function execution through persistent Shell
            if let Ok(mut buf) = self.script_output_buf.lock() {
                buf.clear();
            }
            match self.shell.execute(trimmed) {
                Ok(maybe_out) => {
                    let code = self.shell.last_exit_code();
                    exit_code = Some(code);
                    pipe_statuses = self.shell.last_pipestatus().to_vec();
                    if let Some(s) = maybe_out {
                        raw_stdout = s;
                    } else if let Ok(mut buf) = self.script_output_buf.lock() {
                        if !buf.is_empty() {
                            raw_stdout = std::mem::take(&mut *buf);
                        }
                    }
                    if let Some(atom) = self.shell.take_last_structured_atom() {
                        structured =
                            atom_to_structured_payload(&atom, self.config.max_structured_rows);
                    }
                }
                Err(e) => {
                    outcome = AgentOutcome::Failed;
                    let code = self.shell.last_exit_code();
                    exit_code = Some(if code != 0 { code } else { 1 });
                    raw_stderr = format!("{e}");
                }
            }
        }

        let side_effects = before_snap.and_then(|before| {
            capture_dir_snapshot(&before_root, Some(self.spill_store.base_dir()))
                .map(|after| diff_snapshots(&before, &after))
        });

        self.finalize_result(
            start,
            trimmed,
            outcome,
            exit_code,
            pipe_statuses,
            raw_stdout,
            raw_stderr,
            structured,
            binary_output,
            side_effects,
            max_bytes,
            max_lines,
        )
    }

    /// Evaluate an AutoLang/AV script block in the persistent session.
    pub fn eval_script(&mut self, script: &str) -> AgentRunResult {
        let start = Instant::now();
        if let Ok(mut buf) = self.script_output_buf.lock() {
            buf.clear();
        }
        let mut raw_stdout = String::new();
        let mut raw_stderr = String::new();
        let mut outcome = AgentOutcome::Exited;
        let mut exit_code = Some(0i32);

        self.shell.reset_script_state();
        match self.shell.execute_script_content(script) {
            Ok(()) => {
                if let Ok(mut buf) = self.script_output_buf.lock() {
                    raw_stdout = std::mem::take(&mut *buf);
                }
                if self.shell.script_exit_requested() {
                    exit_code = Some(self.shell.script_exit_code());
                } else if self.shell.script_had_error() {
                    exit_code = Some(1);
                    outcome = AgentOutcome::Failed;
                }
            }
            Err(e) => {
                outcome = AgentOutcome::Failed;
                exit_code = Some(1);
                raw_stderr = format!("{e}");
            }
        }

        self.finalize_result(
            start,
            "<script>",
            outcome,
            exit_code,
            Vec::new(),
            raw_stdout,
            raw_stderr,
            None,
            None,
            None,
            self.config.max_output_bytes,
            self.config.max_lines,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_result(
        &self,
        start: Instant,
        command_echo: &str,
        outcome: AgentOutcome,
        exit_code: Option<i32>,
        pipe_statuses: Vec<i32>,
        raw_stdout: String,
        raw_stderr: String,
        structured: Option<self::envelope::StructuredPayload>,
        binary_output: Option<BinarySummary>,
        side_effects: Option<SideEffects>,
        max_bytes: usize,
        max_lines: usize,
    ) -> AgentRunResult {
        let mut stdout = clean_output(&raw_stdout, self.config.strip_ansi);
        let mut stderr = clean_output(&raw_stderr, self.config.strip_ansi);
        let mut command_echo = command_echo.to_string();
        if self.config.redact_secrets {
            stdout = redact_secrets(&stdout);
            stderr = redact_secrets(&stderr);
            command_echo = redact_secrets(&command_echo);
        }

        let line_count = stdout.lines().count();
        let mut output_handle = None;
        if binary_output.is_none() && (stdout.len() > max_bytes || line_count > max_lines) {
            if let Ok(handle) = self.spill_store.spill(&stdout) {
                stdout = format!(
                    "[output spilled to {} ({} lines, {} bytes); use read-output to paginate]\n--- head ---\n{}\n--- tail ---\n{}",
                    handle.output_id,
                    handle.total_lines,
                    handle.total_bytes,
                    handle.preview_head,
                    handle.preview_tail,
                );
                output_handle = Some(handle);
            }
        }

        let status = match outcome {
            AgentOutcome::Denied => AgentStatus::Denied,
            AgentOutcome::Exited if exit_code == Some(0) => AgentStatus::Success,
            _ => AgentStatus::Failed,
        };

        AgentRunResult {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            status,
            outcome,
            exit_code,
            pipe_statuses,
            cwd: self.shell.pwd().display().to_string(),
            stdout,
            stderr,
            structured,
            binary_output,
            output_handle,
            side_effects,
            denial: None,
            timing: TimingInfo {
                wall_ms: start.elapsed().as_millis() as u64,
            },
            command_echo,
        }
    }
}

fn parse_int_flag<T: std::str::FromStr>(
    subcmd: &str,
    flag: &str,
    rest: &[String],
    idx: usize,
) -> std::result::Result<T, i32> {
    let Some(val) = rest.get(idx + 1) else {
        eprintln!("ash agent {subcmd}: missing value for {flag}");
        return Err(2);
    };
    val.parse::<T>().map_err(|_| {
        eprintln!("ash agent {subcmd}: invalid integer for {flag}: {val}");
        2
    })
}

fn parse_str_flag<'a>(
    subcmd: &str,
    flag: &str,
    rest: &'a [String],
    idx: usize,
) -> std::result::Result<&'a str, i32> {
    let Some(val) = rest.get(idx + 1) else {
        eprintln!("ash agent {subcmd}: missing value for {flag}");
        return Err(2);
    };
    Ok(val.as_str())
}

/// CLI entrypoint for `ash agent <subcommand>`.
pub fn run_cli(args: &[String], shell: Shell) -> Result<i32> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };

    match sub {
        "describe-tools" => {
            let mut format = "compact";
            let mut i = 0;
            while i < rest.len() {
                if rest[i] == "--format" {
                    match parse_str_flag("describe-tools", "--format", rest, i) {
                        Ok(v) => format = v,
                        Err(code) => return Ok(code),
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            println!("{}", serde_json::to_string(&describe_tools(&shell, format)).unwrap());
            Ok(0)
        }
        "describe-policy" => {
            println!("{}", serde_json::to_string(&describe_policy(&shell)).unwrap());
            Ok(0)
        }
        "check" => {
            let cmd = rest.join(" ");
            let res = check_command(&shell, &cmd);
            println!("{}", serde_json::to_string(&res).unwrap());
            Ok(if res.allowed { 0 } else { 1 })
        }
        "read-output" => {
            let mut output_id: Option<String> = None;
            let mut offset = 0usize;
            let mut limit = 100usize;
            let mut grep: Option<String> = None;
            let mut spill_dir: Option<PathBuf> = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--offset" => {
                        match parse_int_flag::<usize>("read-output", "--offset", rest, i) {
                            Ok(v) => offset = v,
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--limit" => {
                        match parse_int_flag::<usize>("read-output", "--limit", rest, i) {
                            Ok(v) => limit = v,
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--grep" => {
                        match parse_str_flag("read-output", "--grep", rest, i) {
                            Ok(v) => grep = Some(v.to_string()),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--spill-dir" => {
                        match parse_str_flag("read-output", "--spill-dir", rest, i) {
                            Ok(v) => spill_dir = Some(PathBuf::from(v)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    other if output_id.is_none() && !other.starts_with('-') => {
                        output_id = Some(other.to_string());
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            let Some(id) = output_id else {
                eprintln!("ash agent read-output: missing <output_id>");
                return Ok(2);
            };
            let store = match spill_dir {
                Some(d) => OutputSpillStore::new(d),
                None => OutputSpillStore::default_temp(),
            };
            match store.read(&id, offset, limit, grep.as_deref()) {
                Ok(res) => {
                    println!("{}", serde_json::to_string(&res).unwrap());
                    Ok(0)
                }
                Err(e) => {
                    eprintln!("ash agent read-output: {e}");
                    Ok(1)
                }
            }
        }
        "run" => {
            let mut cfg = AgentConfig::default();
            let mut ov = RunOverrides::default();
            let mut cmd_parts = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--max-output-bytes" => {
                        match parse_int_flag::<usize>("run", "--max-output-bytes", rest, i) {
                            Ok(v) => ov.max_output_bytes = Some(v),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--max-lines" => {
                        match parse_int_flag::<usize>("run", "--max-lines", rest, i) {
                            Ok(v) => ov.max_lines = Some(v),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--timeout-ms" => {
                        match parse_int_flag::<u64>("run", "--timeout-ms", rest, i) {
                            Ok(v) => ov.timeout_ms = Some(v),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--idle-timeout-ms" => {
                        match parse_int_flag::<u64>("run", "--idle-timeout-ms", rest, i) {
                            Ok(v) => ov.idle_timeout_ms = Some(v),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--pass-env" => {
                        match parse_str_flag("run", "--pass-env", rest, i) {
                            Ok(v) => cfg.pass_env.push(v.to_string()),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--spill-dir" => {
                        match parse_str_flag("run", "--spill-dir", rest, i) {
                            Ok(v) => cfg.spill_dir = Some(PathBuf::from(v)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--track-side-effects" => {
                        cfg.track_side_effects = true;
                        i += 1;
                    }
                    "--max-memory-mb" => {
                        match parse_int_flag::<u64>("run", "--max-memory-mb", rest, i) {
                            Ok(mb) => cfg.sandbox_limits.max_memory_bytes = Some(mb.saturating_mul(1024 * 1024)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--max-processes" => {
                        match parse_int_flag::<u32>("run", "--max-processes", rest, i) {
                            Ok(n) => cfg.sandbox_limits.max_processes = Some(n),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--no-redact" => {
                        cfg.redact_secrets = false;
                        i += 1;
                    }
                    "--no-env-isolation" => {
                        cfg.isolate_env = false;
                        i += 1;
                    }
                    _ => {
                        cmd_parts.push(rest[i].clone());
                        i += 1;
                    }
                }
            }
            let cmd = cmd_parts.join(" ");
            let mut session = AgentSession::new(shell, cfg);
            let res = session.run(&cmd, Some(ov));
            println!("{}", serde_json::to_string(&res).unwrap());
            Ok(match res.status {
                AgentStatus::Success => 0,
                AgentStatus::Denied | AgentStatus::Failed => res.exit_code.unwrap_or(1).max(1),
            })
        }
        "checkpoint" => {
            let action = rest.first().map(String::as_str).unwrap_or("");
            let cp_rest = if rest.is_empty() { &[][..] } else { &rest[1..] };
            let mut label: Option<String> = None;
            let mut root: Option<PathBuf> = None;
            let mut checkpoint_dir: Option<PathBuf> = None;
            let mut cp_id: Option<String> = None;
            let mut i = 0;
            while i < cp_rest.len() {
                match cp_rest[i].as_str() {
                    "--label" => {
                        match parse_str_flag("checkpoint", "--label", cp_rest, i) {
                            Ok(v) => label = Some(v.to_string()),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--root" => {
                        match parse_str_flag("checkpoint", "--root", cp_rest, i) {
                            Ok(v) => root = Some(PathBuf::from(v)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--checkpoint-dir" => {
                        match parse_str_flag("checkpoint", "--checkpoint-dir", cp_rest, i) {
                            Ok(v) => checkpoint_dir = Some(PathBuf::from(v)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    other if cp_id.is_none() && !other.starts_with('-') => {
                        cp_id = Some(other.to_string());
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            let mut cfg = AgentConfig::default();
            cfg.checkpoint_dir = checkpoint_dir;
            let session = AgentSession::new(shell, cfg);
            match action {
                "create" => match session.checkpoint_create(label.as_deref(), root.as_deref()) {
                    Ok(info) => {
                        println!("{}", serde_json::to_string(&info).unwrap());
                        Ok(0)
                    }
                    Err(e) => {
                        eprintln!("ash agent checkpoint create: {e}");
                        Ok(1)
                    }
                },
                "list" => match session.checkpoint_list() {
                    Ok(list) => {
                        println!("{}", serde_json::to_string(&list).unwrap());
                        Ok(0)
                    }
                    Err(e) => {
                        eprintln!("ash agent checkpoint list: {e}");
                        Ok(1)
                    }
                },
                "diff" => {
                    let Some(id) = cp_id else {
                        eprintln!("ash agent checkpoint diff: missing <checkpoint_id>");
                        return Ok(2);
                    };
                    match session.checkpoint_diff(&id) {
                        Ok(diff) => {
                            println!("{}", serde_json::to_string(&diff).unwrap());
                            Ok(0)
                        }
                        Err(e) => {
                            eprintln!("ash agent checkpoint diff: {e}");
                            Ok(1)
                        }
                    }
                }
                "restore" => {
                    let Some(id) = cp_id else {
                        eprintln!("ash agent checkpoint restore: missing <checkpoint_id>");
                        return Ok(2);
                    };
                    match session.checkpoint_restore(&id) {
                        Ok(res) => {
                            println!("{}", serde_json::to_string(&res).unwrap());
                            Ok(0)
                        }
                        Err(e) => {
                            eprintln!("ash agent checkpoint restore: {e}");
                            Ok(1)
                        }
                    }
                }
                "drop" => {
                    let Some(id) = cp_id else {
                        eprintln!("ash agent checkpoint drop: missing <checkpoint_id>");
                        return Ok(2);
                    };
                    match session.checkpoint_drop(&id) {
                        Ok(()) => {
                            println!(
                                "{}",
                                serde_json::json!({ "dropped": true, "checkpoint_id": id })
                            );
                            Ok(0)
                        }
                        Err(e) => {
                            eprintln!("ash agent checkpoint drop: {e}");
                            Ok(1)
                        }
                    }
                }
                _ => {
                    eprintln!("ash agent checkpoint: expected <create|list|diff|restore|drop>");
                    Ok(2)
                }
            }
        }
        "serve" => {
            let mut cfg = AgentConfig::default();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--spill-dir" => {
                        match parse_str_flag("serve", "--spill-dir", rest, i) {
                            Ok(v) => cfg.spill_dir = Some(PathBuf::from(v)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--pass-env" => {
                        match parse_str_flag("serve", "--pass-env", rest, i) {
                            Ok(v) => cfg.pass_env.push(v.to_string()),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    "--checkpoint-dir" => {
                        match parse_str_flag("serve", "--checkpoint-dir", rest, i) {
                            Ok(v) => cfg.checkpoint_dir = Some(PathBuf::from(v)),
                            Err(code) => return Ok(code),
                        }
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let mut session = AgentSession::new(shell, cfg);
            mcp::serve_stdio(&mut session)?;
            Ok(0)
        }
        "" | "-h" | "--help" => {
            println!("ash agent — deterministic AI Agent runtime");
            println!();
            println!("SUBCOMMANDS:");
            println!("  run <cmd>              Execute command and emit Envelope v2 JSON");
            println!("                         (--track-side-effects to record created/modified/deleted)");
            println!("  check <cmd>            AST static pre-check against SecurityPolicy");
            println!("  read-output <id>       Paginate/grep spilled command output");
            println!("  checkpoint <op>        Manage snapshots (create|list|diff|restore|drop)");
            println!("  describe-tools         Export registered command schemas (compact|mcp)");
            println!("  describe-policy        Export redacted SecurityPolicy summary");
            println!("  serve                  Run persistent Stdio JSON-RPC 2.0 / MCP server");
            println!("                         (includes ash_job_* and ash_checkpoint_* tools)");
            Ok(0)
        }
        other => {
            eprintln!("ash agent: unknown subcommand '{other}' (try `ash agent --help`)");
            Ok(2)
        }
    }
}
