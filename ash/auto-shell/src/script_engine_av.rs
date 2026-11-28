//! PLAN-084 T-02: the ACE/AV candidate for script-mode source.
//!
//! One script is ONE program on this path. The shared preprocessing layer
//! hands over the rewritten source (the `>` forms already expanded into
//! `shell_run(..)`/`shell_query(..)` calls) and it runs once through the
//! public Shell host bridge of `auto-lang-ace-host` (auto-lang PLAN-1150).
//! Every shell callback reaches the SAME `Shell` through the same execution
//! paths the default engine's callbacks use, so policy, argument
//! interpolation and rendering do not depend on the engine. Console bytes go
//! to the real stdout/stderr; every non-success outcome is a stderr
//! diagnostic plus a non-zero script exit. Nothing here retries the AutoVM or
//! the system shell — a selected engine reports its own failures.
//!
//! Support range: PLAN-084 §8.3 (the `console` lane dialect) plus the shell
//! host callbacks `system`, `system_status`, `shell_query`, `shell_run`,
//! `export` and `exit`.

use crate::script_engine::ScriptEntry;
use crate::shell::Shell;
use auto_lang_core::{AceOutcome, AceRunReport};
use miette::Result;

/// `exit(code)` on this path: the `av.exit` host failure whose message
/// carries the requested code (auto-lang's PLAN-973 convention).
const EXIT_CODE: &str = "av.exit";
const EXIT_PREFIX: &str = "process exit requested: ";

/// Run one rewritten script program on the AV candidate path.
pub(crate) fn run(shell: &mut Shell, program: &str, entry: ScriptEntry) -> Result<()> {
    let report = match execute(shell, program) {
        Ok(report) => report,
        Err(code) => {
            shell.av_script_failed(
                entry,
                code,
                "the reference ACE executor is not available in this process",
            );
            return Ok(());
        }
    };

    // Console bytes are the script's own output: write them exactly as
    // captured, stdout before stderr, before any diagnostic.
    if let Some(console) = &report.console {
        write_console(&console.stdout, &console.stderr);
    }

    match &report.outcome {
        AceOutcome::Success { .. } => {
            shell.trace_script_engine(crate::script_engine::ScriptEngine::Av, entry, "ok");
            Ok(())
        }
        // `exit(code)`: the script asked to end. The request goes through the
        // same latch the default engine's `exit()` uses, so the CLI exits
        // with that code.
        AceOutcome::HostFailure { code, message } if code == EXIT_CODE => {
            match exit_code_of(message) {
                Some(code) => shell.av_script_exit(entry, code),
                None => shell.av_script_failed(entry, EXIT_CODE, message),
            }
            Ok(())
        }
        failed => {
            let (code, message) = render(failed, program);
            shell.av_script_failed(entry, &code, &message);
            Ok(())
        }
    }
}

fn exit_code_of(message: &str) -> Option<i32> {
    message.strip_prefix(EXIT_PREFIX)?.trim().parse().ok()
}

/// One `AceRequest` through the public shell bridge, on the caller's thread.
#[cfg(windows)]
fn execute(shell: &mut Shell, program: &str) -> std::result::Result<AceRunReport, &'static str> {
    use auto_lang_core::AceRequest;
    // The lane takes its console authority from `console` alone; grants,
    // argv, stdin text and capabilities are refused by name, so none is sent.
    let request = AceRequest {
        source: program,
        entry_def_id: "d_main",
        capabilities: &[],
        grants: &[],
        provider: None,
        wall: None,
        cancel: None,
        console: true,
        args: &[],
        input: None,
    };
    Ok(auto_lang_ace_host::shell_bridge::run_shell_script(
        &request,
        &mut ShellCallbacks { shell },
    ))
}

/// `auto-lang-ace-host` is a Windows-only crate: this target has no ACE lane.
#[cfg(not(windows))]
fn execute(_shell: &mut Shell, _program: &str) -> std::result::Result<AceRunReport, &'static str> {
    Err("ace.host/lane-unavailable")
}

/// The shell side of the bridge. One callback, one shell path — the same the
/// default engine's native uses — so policy (`--read-only`, `--no-exec`),
/// argument interpolation and rendering do not depend on the engine. Unlike
/// the default engine, which prints a policy denial and carries on with empty
/// output, a denial here ends the script: the shell's reason comes back as
/// the host's refusal and the CLI exits non-zero. Nothing is printed by the
/// host: `system()` returns what it captured, and `shell_run`'s output is
/// written to the run's console by the executor, in program order.
#[cfg(windows)]
struct ShellCallbacks<'a> {
    shell: &'a mut Shell,
}

#[cfg(windows)]
impl auto_lang_ace_host::shell_bridge::ShellHost for ShellCallbacks<'_> {
    /// `system()` and `shell_run()`: the command runs with plain-text
    /// rendering and its stdout is captured.
    fn run(
        &mut self,
        cmd: &str,
    ) -> std::result::Result<
        auto_lang_ace_host::shell_bridge::ShellRun,
        auto_lang_ace_host::shell_bridge::ShellHostError,
    > {
        let stdout = self
            .shell
            .execute_capture_for_av(cmd)
            .map_err(capture_error)?;
        Ok(auto_lang_ace_host::shell_bridge::ShellRun {
            status: self.shell.last_exit_code(),
            stdout: stdout.unwrap_or_default().into_bytes(),
            stderr: Vec::new(),
        })
    }

    /// `system_status()`: whatever the shell last exited with, through
    /// `system()` or `shell_query()` alike.
    fn last_status(&mut self) -> i32 {
        self.shell.last_exit_code()
    }

    /// `shell_query()`: the pipeline's final-stage value as JSON — the same
    /// rendering the shell's `to_json` command produces.
    fn query(
        &mut self,
        cmd: &str,
    ) -> std::result::Result<String, auto_lang_ace_host::shell_bridge::ShellHostError> {
        let value = self
            .shell
            .execute_query_for_av(cmd)
            .map_err(capture_error)?;
        Ok(crate::cmd::commands::to_json::value_to_json(&value, 0, 0))
    }

    /// `export(key, value)`: the shell's environment.
    fn export(
        &mut self,
        key: &str,
        value: &str,
    ) -> std::result::Result<(), auto_lang_ace_host::shell_bridge::ShellHostError> {
        self.shell.set_env_var(key, value);
        Ok(())
    }
}

/// A capture that produced nothing: the security policy's denials keep their
/// own kind, so the diagnostic says the host refused rather than failed.
#[cfg(windows)]
fn capture_error(
    error: crate::shell::AvCaptureError,
) -> auto_lang_ace_host::shell_bridge::ShellHostError {
    use crate::shell::AvCaptureError;
    use auto_lang_ace_host::shell_bridge::ShellHostError;
    match error {
        AvCaptureError::Denied(reason) => ShellHostError::Denied(reason),
        AvCaptureError::Failed(e) => ShellHostError::Failed(e.to_string()),
    }
}

fn write_console(stdout: &[u8], stderr: &[u8]) {
    use std::io::Write;
    if !stdout.is_empty() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(stdout);
        let _ = out.flush();
    }
    if !stderr.is_empty() {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(stderr);
        let _ = err.flush();
    }
}

/// `(trace code, stderr message)` for a non-success outcome.
fn render(outcome: &AceOutcome, program: &str) -> (String, String) {
    match outcome {
        AceOutcome::Diagnostic {
            stage,
            code,
            message,
            span,
        } => {
            let where_ = span
                .map(|span| {
                    format!(
                        " (line {} of the rewritten program)",
                        line_of(program, span.start)
                    )
                })
                .unwrap_or_default();
            (
                format!("{stage}/{code}"),
                format!("{stage} diagnostic `{code}`{where_}: {message}"),
            )
        }
        AceOutcome::Denied { code, message } => (
            format!("denied/{code}"),
            format!("denied `{code}`: {message}"),
        ),
        AceOutcome::ResourceDenied { kind, message } => (
            format!("resource/{kind}"),
            format!("resource denied ({kind}): {message}"),
        ),
        AceOutcome::Cancelled => ("cancelled".to_string(), "cancelled".to_string()),
        AceOutcome::HostFailure { code, message } => (
            format!("host/{code}"),
            format!("host failure `{code}`: {message}"),
        ),
        AceOutcome::Success { .. } => ("ok".to_string(), String::new()),
    }
}

/// 1-based line of a byte offset in the rewritten program.
fn line_of(source: &str, byte: u64) -> usize {
    let end = (byte as usize).min(source.len());
    let end = (0..=end)
        .rev()
        .find(|at| source.is_char_boundary(*at))
        .unwrap_or(0);
    source[..end].matches('\n').count() + 1
}
