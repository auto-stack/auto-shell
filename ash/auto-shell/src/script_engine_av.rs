//! PLAN-084 T-02: the ACE/AV candidate for script-mode source.
//!
//! One script is ONE program on this path. The shared preprocessing layer
//! hands over the rewritten source (the `>` forms already expanded into
//! `shell_run(..)`/`shell_query(..)` calls) and it runs through the public
//! console lane of `auto-lang-ace-host`. Console bytes go to the real
//! stdout/stderr; every non-success outcome is a stderr diagnostic plus a
//! non-zero script exit. Nothing here retries the AutoVM or the system
//! shell — a selected engine reports its own failures.
//!
//! Support range today (T-01 probe, PLAN-084 §8.3): top-level statements,
//! int/str/bool scalars, `if`, typed `fn`, `for <cond> {}`, `.len()`,
//! `print`/`eprint`. The shell host callbacks (`system`, `shell_query`,
//! `shell_run`, `export`, `exit`) have no lane in the installed public
//! interface yet (ACE-CB-1): they are bind-time diagnostics here, and the
//! whole script is refused before anything runs.

use crate::script_engine::ScriptEntry;
use crate::shell::Shell;
use auto_lang_core::{AceOutcome, AceRunReport};
use miette::Result;

/// The shell host callbacks the preprocessing layer emits and legacy
/// scripts call. None of them resolves on the AV path today.
const BRIDGE_NATIVES: &[&str] = &[
    "system",
    "system_status",
    "shell_query",
    "shell_run",
    "export",
    "exit",
];

/// Run one rewritten script program on the AV candidate path.
pub(crate) fn run(shell: &mut Shell, program: &str, entry: ScriptEntry) -> Result<()> {
    let report = match execute(program) {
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
        failed => {
            let (code, message) = render(failed, program);
            shell.av_script_failed(entry, &code, &message);
            Ok(())
        }
    }
}

/// One `AceRequest` through the reference executor, on the caller's thread.
#[cfg(windows)]
fn execute(program: &str) -> std::result::Result<AceRunReport, &'static str> {
    use auto_lang_core::{AceEngineChoice, AceRequest};

    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*INSTALLED.get_or_init(|| auto_lang_ace_host::install().is_ok()) {
        return Err("ace.host/executor-unregistered");
    }
    let grants = ["console.stdout".to_string(), "console.stderr".to_string()];
    let no_capabilities: Vec<String> = Vec::new();
    let request = AceRequest {
        source: program,
        entry_def_id: "d_main",
        capabilities: &no_capabilities,
        grants: &grants,
        provider: None,
        wall: None,
        cancel: None,
        console: true,
        args: &[],
        input: None,
    };
    Ok(auto_lang_core::run_ace(AceEngineChoice::AceAV, &request))
}

/// `auto-lang-ace-host` is a Windows-only crate: this target has no ACE lane.
#[cfg(not(windows))]
fn execute(_program: &str) -> std::result::Result<AceRunReport, &'static str> {
    Err("ace.host/lane-unavailable")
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
                .map(|span| format!(" (line {} of the rewritten program)", line_of(program, span.start)))
                .unwrap_or_default();
            let mut text = format!("{stage} diagnostic `{code}`{where_}: {message}");
            if let Some(native) = BRIDGE_NATIVES
                .iter()
                .find(|native| message.contains(&format!("`{native}`")))
            {
                text.push_str(&format!(
                    " — `{native}` is a shell host callback; the installed ACE interface \
                     has no host-callback lane (PLAN-084 ACE-CB-1)"
                ));
            }
            (format!("{stage}/{code}"), text)
        }
        AceOutcome::Denied { code, message } => {
            (format!("denied/{code}"), format!("denied `{code}`: {message}"))
        }
        AceOutcome::ResourceDenied { kind, message } => (
            format!("resource/{kind}"),
            format!("resource denied ({kind}): {message}"),
        ),
        AceOutcome::Cancelled => ("cancelled".to_string(), "cancelled".to_string()),
        AceOutcome::HostFailure { code, message } => {
            (format!("host/{code}"), format!("host failure `{code}`: {message}"))
        }
        AceOutcome::Success { .. } => ("ok".to_string(), String::new()),
    }
}

/// 1-based line of a byte offset in the rewritten program.
fn line_of(source: &str, byte: u64) -> usize {
    let end = (byte as usize).min(source.len());
    let end = (0..=end).rev().find(|at| source.is_char_boundary(*at)).unwrap_or(0);
    source[..end].matches('\n').count() + 1
}
