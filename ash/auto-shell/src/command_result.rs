//! PLAN-087: Structured single-foreground-command execution result (`--result-json` & `shell_exec`).
//!
//! Executes one validated foreground command without any platform-shell fallback
//! (`cmd.exe` / PowerShell / `/bin/sh`), collecting `stdout` and `stderr`
//! concurrently under a shared byte budget (`MAX_RESULT_BYTES = 1 MiB`),
//! enforcing Shell security policy, and reaping the child process on
//! cancellation or budget overrun.

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Schema version for JSON v1 command results.
pub const RESULT_SCHEMA_VERSION: u32 = 1;

/// Maximum combined raw byte count (`stdout.len() + stderr.len()`) before
/// `resource_exceeded` is reported and the child process is killed.
/// Leaves 4 KiB headroom inside ACE's 1 MiB `auto.json.parse.v1` text budget
/// so exact-budget payloads succeed identically on both CLI and AV.
pub const MAX_RESULT_BYTES: usize = (1 << 20) - 4096;

/// Terminal outcome of a single foreground command execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandOutcome {
    Exited,
    Denied,
    NotFound,
    Cancelled,
    ResourceExceeded,
    InvalidUtf8,
    InvalidInput,
    UnsupportedSyntax,
    Failed,
}

/// Named diagnostic accompanying any non-`exited` outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDiagnostic {
    pub code: String,
    pub message: String,
}

/// Structured command result shared by `ash --result-json -c` and AV `shell_exec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    pub version: u32,
    pub outcome: CommandOutcome,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub diagnostic: Option<CommandDiagnostic>,
}

impl CommandResult {
    pub fn exited(exit_code: i32, stdout: String, stderr: String) -> Self {
        Self {
            version: RESULT_SCHEMA_VERSION,
            outcome: CommandOutcome::Exited,
            exit_code: Some(exit_code),
            stdout,
            stderr,
            diagnostic: None,
        }
    }

    pub fn error(
        outcome: CommandOutcome,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            version: RESULT_SCHEMA_VERSION,
            outcome,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            diagnostic: Some(CommandDiagnostic {
                code: code.into(),
                message: message.into(),
            }),
        }
    }

    /// Process exit code for `ash --result-json -c <cmd>`.
    pub fn cli_exit_code(&self) -> i32 {
        match self.outcome {
            CommandOutcome::Exited => self.exit_code.unwrap_or(1),
            CommandOutcome::InvalidInput | CommandOutcome::UnsupportedSyntax => 2,
            CommandOutcome::NotFound => 127,
            CommandOutcome::Cancelled => 130,
            CommandOutcome::Denied
            | CommandOutcome::ResourceExceeded
            | CommandOutcome::InvalidUtf8
            | CommandOutcome::Failed => 1,
        }
    }
}

/// Validate that `input` is a single supported foreground command (no unquoted
/// pipes, redirects, background `&`, chains `&&`/`||`/`;`, or command/process
/// substitutions), and return tokenized arguments.
pub fn parse_single_foreground(input: &str) -> Result<Vec<String>, CommandResult> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(CommandResult::error(
            CommandOutcome::InvalidInput,
            "command_result.empty_command",
            "command string is empty",
        ));
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let bytes = trimmed.as_bytes();
    let mut quote = Quote::None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Quote::Single => {
                if b == b'\'' {
                    quote = Quote::None;
                }
                i += 1;
            }
            Quote::Double => {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    quote = Quote::None;
                }
                i += 1;
            }
            Quote::None => {
                match b {
                    b'\'' => quote = Quote::Single,
                    b'"' => quote = Quote::Double,
                    b'\n' | b'\r' => {
                        return Err(CommandResult::error(
                            CommandOutcome::UnsupportedSyntax,
                            "command_result.unsupported_syntax",
                            "multi-line commands are not supported in single-command result mode",
                        ));
                    }
                    b'|' | b'>' | b'<' | b'&' | b';' | b'`' => {
                        let ch = b as char;
                        return Err(CommandResult::error(
                            CommandOutcome::UnsupportedSyntax,
                            "command_result.unsupported_syntax",
                            format!(
                                "unquoted shell operator `{ch}` is not supported in single-command result mode"
                            ),
                        ));
                    }
                    b'$' if bytes.get(i + 1) == Some(&b'(') => {
                        return Err(CommandResult::error(
                            CommandOutcome::UnsupportedSyntax,
                            "command_result.unsupported_syntax",
                            "command substitution `$(...)` is not supported in single-command result mode",
                        ));
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }

    if quote != Quote::None {
        return Err(CommandResult::error(
            CommandOutcome::InvalidInput,
            "command_result.unclosed_quote",
            "unclosed quote in command",
        ));
    }

    let parts = crate::parser::quote::parse_args(trimmed);
    if parts.is_empty() {
        return Err(CommandResult::error(
            CommandOutcome::InvalidInput,
            "command_result.empty_command",
            "command string is empty",
        ));
    }
    Ok(parts)
}

/// Spawn `program` directly with `args` in `cwd`, collecting `stdout` and `stderr`
/// concurrently under `MAX_RESULT_BYTES`, and killing/reaping the child on
/// cancellation or budget overrun. Never falls back to a platform shell.
pub(crate) fn spawn_direct_and_collect(
    program: &str,
    args: &[String],
    cwd: &Path,
    cancel: Option<&AtomicBool>,
) -> CommandResult {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) || crate::signal::run_cancelled() {
        return CommandResult::error(
            CommandOutcome::Cancelled,
            "command_result.cancelled",
            "command cancelled before start",
        );
    }

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CommandResult::error(
                CommandOutcome::NotFound,
                "command_result.not_found",
                format!("program not found: {program}"),
            );
        }
        Err(err) => {
            return CommandResult::error(
                CommandOutcome::Failed,
                "command_result.spawn_failed",
                format!("failed to start `{program}`: {err}"),
            );
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let total_bytes = Arc::new(AtomicUsize::new(0));
    let over_budget = Arc::new(AtomicBool::new(false));

    let out_handle = spawn_bounded_reader(stdout_pipe, Arc::clone(&total_bytes), Arc::clone(&over_budget));
    let err_handle = spawn_bounded_reader(stderr_pipe, Arc::clone(&total_bytes), Arc::clone(&over_budget));

    let mut was_cancelled = false;
    let mut status_opt = None;
    loop {
        if over_budget.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) || crate::signal::run_cancelled() {
            was_cancelled = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                status_opt = Some(status);
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return CommandResult::error(
                    CommandOutcome::Failed,
                    "command_result.wait_failed",
                    format!("failed waiting for `{program}`: {err}"),
                );
            }
        }
    }

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();

    if over_budget.load(Ordering::SeqCst) {
        return CommandResult::error(
            CommandOutcome::ResourceExceeded,
            "command_result.over_budget",
            format!("combined stdout+stderr exceeded {MAX_RESULT_BYTES} bytes"),
        );
    }
    if was_cancelled || cancel.is_some_and(|c| c.load(Ordering::SeqCst)) || crate::signal::run_cancelled() {
        return CommandResult::error(
            CommandOutcome::Cancelled,
            "command_result.cancelled",
            "command cancelled during execution",
        );
    }

    let stdout = match String::from_utf8(stdout_bytes) {
        Ok(s) => s,
        Err(_) => {
            return CommandResult::error(
                CommandOutcome::InvalidUtf8,
                "command_result.invalid_utf8",
                "command stdout is not valid UTF-8",
            );
        }
    };
    let stderr = match String::from_utf8(stderr_bytes) {
        Ok(s) => s,
        Err(_) => {
            return CommandResult::error(
                CommandOutcome::InvalidUtf8,
                "command_result.invalid_utf8",
                "command stderr is not valid UTF-8",
            );
        }
    };

    let code = status_opt.and_then(|s| s.code()).unwrap_or(1);
    CommandResult::exited(code, stdout, stderr)
}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    total_bytes: Arc<AtomicUsize>,
    over_budget: Arc<AtomicBool>,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let Some(mut reader) = pipe else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let prev = total_bytes.fetch_add(n, Ordering::SeqCst);
                    if prev.saturating_add(n) > MAX_RESULT_BYTES {
                        over_budget.store(true, Ordering::SeqCst);
                        break;
                    }
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
        out
    })
}
