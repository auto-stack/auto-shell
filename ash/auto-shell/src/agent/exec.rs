//! Anti-hang external command execution for Agent mode (PLAN-097).
//!
//! Guarantees:
//! - Direct spawn only (no `cmd.exe` / PowerShell / `/bin/sh` fallback)
//! - `stdin = Stdio::null()` unless explicit `stdin_data` is supplied
//! - Non-interactive env injection (`CI=1`, `TERM=dumb`, `NO_COLOR=1`, etc.)
//! - Secret env isolation (`*_API_KEY`, `*_TOKEN`, etc.) with `--pass-env`
//! - Dual timeout (wall-clock `timeout_ms` + output-idle `idle_timeout_ms`)
//! - Full process-tree kill on timeout (Windows Job Object / Unix `setpgid`)
//! - Windows CP936/GB18030 adaptive decoding via `ash_core::cmd::encoding`

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ash_core::cmd::encoding::decode_external_bytes;
use ash_core::cmd::external::ProcessEnv;
use ash_core::security::SecurityPolicy;

use super::envelope::{AgentOutcome, BinarySummary};
use super::sandbox::SandboxLimits;
use super::spill::{is_binary_bytes, summarize_binary};

/// Maximum raw bytes buffered per external invocation before stopping growth (16 MiB).
const MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;

pub const NON_INTERACTIVE_ENV: &[(&str, &str)] = &[
    ("CI", "1"),
    ("TERM", "dumb"),
    ("NO_COLOR", "1"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("DEBIAN_FRONTEND", "noninteractive"),
    ("PIP_NO_INPUT", "1"),
];

pub fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.ends_with("_API_KEY")
        || upper.ends_with("_TOKEN")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.starts_with("AWS_SECRET")
        || upper.starts_with("AWS_SESSION")
        || upper.starts_with("ANTHROPIC_")
        || upper.starts_with("OPENAI_")
        || upper.starts_with("GITHUB_TOKEN")
        || upper.starts_with("ZHIPU_")
        || upper.starts_with("DEEPSEEK_")
}

#[derive(Debug, Clone)]
pub struct ExternalExecOptions {
    pub timeout_ms: Option<u64>,
    pub idle_timeout_ms: Option<u64>,
    pub isolate_env: bool,
    pub pass_env: Vec<String>,
    pub stdin_data: Option<String>,
    pub limits: SandboxLimits,
    pub policy: Option<SecurityPolicy>,
}

impl Default for ExternalExecOptions {
    fn default() -> Self {
        Self {
            timeout_ms: Some(30_000),
            idle_timeout_ms: None,
            isolate_env: true,
            pass_env: Vec::new(),
            stdin_data: None,
            limits: SandboxLimits::default(),
            policy: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExternalExecOutput {
    pub outcome: AgentOutcome,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stdout_binary: Option<BinarySummary>,
    pub stderr: String,
    pub diagnostic: Option<String>,
}

// ── Cross-platform process-tree termination guard ───────────────────────────

#[cfg(windows)]
pub(crate) struct ProcessTreeGuard {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for ProcessTreeGuard {}

#[cfg(windows)]
impl ProcessTreeGuard {
    pub(crate) fn attach(child: &Child) -> Self {
        Self::attach_with_limits(child, &SandboxLimits::default())
    }

    pub(crate) fn attach_with_limits(child: &Child, limits: &SandboxLimits) -> Self {
        use std::os::windows::io::AsRawHandle;
        const JOB_OBJECT_EXTENDED_LIMIT_INFO: u32 = 9;
        const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0008;
        const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0200;
        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

        #[repr(C)]
        struct JobObjectBasicLimitInformation {
            per_process_user_time_limit: i64,
            per_job_user_time_limit: i64,
            limit_flags: u32,
            minimum_working_set_size: usize,
            maximum_working_set_size: usize,
            active_process_limit: u32,
            affinity: usize,
            priority_class: u32,
            scheduling_class: u32,
        }
        #[repr(C)]
        struct IoCounters {
            read_operation_count: u64,
            write_operation_count: u64,
            other_operation_count: u64,
            read_transfer_count: u64,
            write_transfer_count: u64,
            other_transfer_count: u64,
        }
        #[repr(C)]
        struct JobObjectExtendedLimitInformation {
            basic_limit_information: JobObjectBasicLimitInformation,
            io_info: IoCounters,
            process_memory_limit: usize,
            job_memory_limit: usize,
            peak_process_memory_used: usize,
            peak_job_memory_used: usize,
        }
        extern "system" {
            fn CreateJobObjectW(
                lpJobAttributes: *mut std::ffi::c_void,
                lpName: *const u16,
            ) -> *mut std::ffi::c_void;
            fn SetInformationJobObject(
                hJob: *mut std::ffi::c_void,
                JobObjectInformationClass: u32,
                lpJobObjectInformation: *const std::ffi::c_void,
                cbJobObjectInformationLength: u32,
            ) -> i32;
            fn AssignProcessToJobObject(
                hJob: *mut std::ffi::c_void,
                hProcess: *mut std::ffi::c_void,
            ) -> i32;
            fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
        }

        let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
        if handle.is_null() {
            return Self {
                handle: std::ptr::null_mut(),
            };
        }
        let mut info: JobObjectExtendedLimitInformation = unsafe { std::mem::zeroed() };
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Some(mem) = limits.max_memory_bytes {
            info.basic_limit_information.limit_flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.job_memory_limit = mem as usize;
        }
        if let Some(procs) = limits.max_processes {
            if procs >= 1 {
                info.basic_limit_information.limit_flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                info.basic_limit_information.active_process_limit = procs;
            }
        }
        let mut ok_info = unsafe {
            SetInformationJobObject(
                handle,
                JOB_OBJECT_EXTENDED_LIMIT_INFO,
                (&info as *const JobObjectExtendedLimitInformation).cast(),
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        if ok_info == 0
            && info.basic_limit_information.limit_flags != JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        {
            info = unsafe { std::mem::zeroed() };
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            ok_info = unsafe {
                SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFO,
                    (&info as *const JobObjectExtendedLimitInformation).cast(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                )
            };
        }
        let ok_assign =
            unsafe { AssignProcessToJobObject(handle, child.as_raw_handle() as *mut _) };
        if ok_info == 0 || ok_assign == 0 {
            unsafe { CloseHandle(handle) };
            return Self {
                handle: std::ptr::null_mut(),
            };
        }
        Self { handle }
    }

    pub(crate) fn terminate(&self, _pid: u32) {
        extern "system" {
            fn TerminateJobObject(hJob: *mut std::ffi::c_void, uExitCode: u32) -> i32;
        }
        if !self.handle.is_null() {
            unsafe { TerminateJobObject(self.handle, 1) };
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        extern "system" {
            fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
        }
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(unix)]
pub(crate) struct ProcessTreeGuard;

#[cfg(unix)]
impl ProcessTreeGuard {
    pub(crate) fn attach(_child: &Child) -> Self {
        Self
    }

    pub(crate) fn attach_with_limits(_child: &Child, _limits: &SandboxLimits) -> Self {
        Self
    }

    pub(crate) fn terminate(&self, pid: u32) {
        const SIGKILL: i32 = 9;
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let pid = pid as i32;
        unsafe {
            if kill(-pid, SIGKILL) != 0 {
                let _ = kill(pid, SIGKILL);
            }
        }
    }
}

fn spawn_chunk_reader(
    pipe: Option<impl Read + Send + 'static>,
    start: Instant,
    last_activity_ms: Arc<AtomicU64>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let Some(mut reader) = pipe else {
            return buf;
        };
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let now_ms = start.elapsed().as_millis() as u64;
                    last_activity_ms.store(now_ms, Ordering::Relaxed);
                    if buf.len() < MAX_CAPTURE_BYTES {
                        let remaining = MAX_CAPTURE_BYTES - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remaining)]);
                    }
                }
                Err(_) => break,
            }
        }
        buf
    })
}

/// Build a direct external `Command` with non-interactive env, secret isolation,
/// and Unix process-group setup.
pub(crate) fn configure_agent_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    proc_env: &ProcessEnv,
    isolate_env: bool,
    pass_env: &[String],
) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);

    if isolate_env {
        cmd.env_clear();
        for (k, v) in std::env::vars() {
            let allowed = !is_sensitive_env_key(&k)
                || pass_env.iter().any(|p| p.eq_ignore_ascii_case(&k));
            if allowed {
                cmd.env(&k, &v);
            }
        }
    }
    proc_env.apply_to(&mut cmd);
    for (k, v) in NON_INTERACTIVE_ENV {
        cmd.env(k, v);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn setpgid(pid: i32, pgid: i32) -> i32;
        }
        unsafe {
            cmd.pre_exec(|| {
                setpgid(0, 0);
                Ok(())
            });
        }
    }

    cmd
}

/// Execute a single external command directly with anti-hang, env hygiene, and dual timeouts.
pub fn run_external_agent_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    proc_env: &ProcessEnv,
    opts: &ExternalExecOptions,
    cancel: Option<&AtomicBool>,
) -> ExternalExecOutput {
    #[cfg(target_os = "macos")]
    let (eff_program, eff_args): (String, Vec<String>) = {
        let needs_sbpl = opts.limits.enforce_os_sandbox
            && opts.policy.as_ref().is_some_and(|p| {
                p.read_only
                    || p.no_network
                    || p.sandbox_dir.is_some()
                    || !p.writable_roots.is_empty()
            })
            && Path::new("/usr/bin/sandbox-exec").exists();
        if needs_sbpl {
            let profile = super::sandbox::build_seatbelt_profile(opts.policy.as_ref().unwrap());
            let mut wrapped = vec!["-p".to_string(), profile, "--".to_string(), program.to_string()];
            wrapped.extend(args.iter().cloned());
            ("/usr/bin/sandbox-exec".to_string(), wrapped)
        } else {
            (program.to_string(), args.to_vec())
        }
    };
    #[cfg(not(target_os = "macos"))]
    let (eff_program, eff_args) = (program.to_string(), args.to_vec());

    let mut cmd = configure_agent_command(
        &eff_program,
        &eff_args,
        cwd,
        proc_env,
        opts.isolate_env,
        &opts.pass_env,
    );

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let policy_clone = opts.policy.clone();
        let limits_clone = opts.limits.clone();
        unsafe {
            cmd.pre_exec(move || {
                super::sandbox::apply_unix_pre_exec_sandbox(
                    policy_clone.as_ref(),
                    &limits_clone,
                );
                Ok(())
            });
        }
    }

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    if opts.stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return ExternalExecOutput {
                outcome: AgentOutcome::NotFound,
                exit_code: Some(127),
                stdout: String::new(),
                stdout_binary: None,
                stderr: String::new(),
                diagnostic: Some(format!("program not found: {program}")),
            };
        }
        Err(e) => {
            return ExternalExecOutput {
                outcome: AgentOutcome::Failed,
                exit_code: Some(1),
                stdout: String::new(),
                stdout_binary: None,
                stderr: String::new(),
                diagnostic: Some(format!("failed to start '{program}': {e}")),
            };
        }
    };

    if let Some(ref data) = opts.stdin_data {
        if let Some(mut stdin_pipe) = child.stdin.take() {
            let owned = data.clone();
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stdin_pipe.write_all(owned.as_bytes());
                let _ = stdin_pipe.flush();
            });
        }
    }

    let tree_guard = ProcessTreeGuard::attach_with_limits(&child, &opts.limits);
    let child_pid = child.id();
    let start = Instant::now();
    let last_activity_ms = Arc::new(AtomicU64::new(0));

    let out_handle = spawn_chunk_reader(child.stdout.take(), start, Arc::clone(&last_activity_ms));
    let err_handle = spawn_chunk_reader(child.stderr.take(), start, Arc::clone(&last_activity_ms));

    let mut timed_out_outcome: Option<AgentOutcome> = None;

    let final_status = loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            timed_out_outcome = Some(AgentOutcome::Cancelled);
            tree_guard.terminate(child_pid);
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }

        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let elapsed_ms = start.elapsed().as_millis() as u64;
                if let Some(limit) = opts.timeout_ms {
                    if elapsed_ms >= limit {
                        timed_out_outcome = Some(AgentOutcome::TimedOut);
                        tree_guard.terminate(child_pid);
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
                if let Some(idle_limit) = opts.idle_timeout_ms {
                    let last = last_activity_ms.load(Ordering::Relaxed);
                    if elapsed_ms.saturating_sub(last) >= idle_limit {
                        timed_out_outcome = Some(AgentOutcome::IdleTimedOut);
                        tree_guard.terminate(child_pid);
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();
    let (stdout, stdout_binary) = if is_binary_bytes(&stdout_bytes) {
        let summary = summarize_binary(&stdout_bytes);
        let msg = format!(
            "[binary output: {} bytes, sha256={}]",
            summary.bytes, summary.sha256
        );
        (msg, Some(summary))
    } else {
        (decode_external_bytes(&stdout_bytes), None)
    };
    let stderr = decode_external_bytes(&stderr_bytes);

    if let Some(outcome) = timed_out_outcome {
        let diag = match outcome {
            AgentOutcome::TimedOut => Some(format!(
                "command timed out after {} ms",
                opts.timeout_ms.unwrap_or(0)
            )),
            AgentOutcome::IdleTimedOut => Some(format!(
                "command idle-timed out after {} ms with no output",
                opts.idle_timeout_ms.unwrap_or(0)
            )),
            AgentOutcome::Cancelled => Some("command cancelled".to_string()),
            _ => None,
        };
        return ExternalExecOutput {
            outcome,
            exit_code: Some(124),
            stdout,
            stdout_binary,
            stderr,
            diagnostic: diag,
        };
    }

    let code = final_status.and_then(|s| s.code()).unwrap_or(1);
    ExternalExecOutput {
        outcome: AgentOutcome::Exited,
        exit_code: Some(code),
        stdout,
        stdout_binary,
        stderr,
        diagnostic: None,
    }
}
