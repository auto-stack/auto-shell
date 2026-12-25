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
use crate::script_session::{Carried, RunOutcome, StateCarry};
use crate::shell::Shell;
use auto_host_runtime::{AceOutcome, AceRunReport};
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const MAX_PREPARED_CACHE: usize = 64;

/// PLAN-088: Bounded per-Shell cache of verified [`PreparedShellScript`]s
/// keyed by `(session_id, schema_epoch, program_text)`.
#[cfg(any(windows, unix))]
#[derive(Default)]
pub(crate) struct PreparedSessionCache {
    entries: VecDeque<((u64, u64, String), auto_lang_ace_host::shell_bridge::PreparedShellScript)>,
}

#[cfg(any(windows, unix))]
impl PreparedSessionCache {
    pub(crate) fn get(
        &self,
        session_id: u64,
        schema_epoch: u64,
        program: &str,
    ) -> Option<&auto_lang_ace_host::shell_bridge::PreparedShellScript> {
        self.entries
            .iter()
            .rev()
            .find(|((sid, epoch, src), _)| *sid == session_id && *epoch == schema_epoch && src == program)
            .map(|(_, prepared)| prepared)
    }

    pub(crate) fn insert(
        &mut self,
        session_id: u64,
        schema_epoch: u64,
        program: String,
        prepared: auto_lang_ace_host::shell_bridge::PreparedShellScript,
    ) {
        if self.get(session_id, schema_epoch, &program).is_some() {
            return;
        }
        if self.entries.len() >= MAX_PREPARED_CACHE {
            self.entries.pop_front();
        }
        self.entries.push_back(((session_id, schema_epoch, program), prepared));
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(not(any(windows, unix)))]
#[derive(Default)]
pub(crate) struct PreparedSessionCache;

#[cfg(not(any(windows, unix)))]
impl PreparedSessionCache {
    pub(crate) fn clear(&mut self) {}
    pub(crate) fn len(&self) -> usize {
        0
    }
}

pub(crate) fn record_reuse_trace(
    session_id: u64,
    schema_epoch: u64,
    event: &str,
    compile_us: u128,
    exec_us: u128,
) {
    let Some(path) = std::env::var_os("ASH_AV_REUSE_TRACE") else {
        return;
    };
    if path.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(
            file,
            "session={session_id} epoch={schema_epoch} event={event} compile_us={compile_us} exec_us={exec_us}"
        );
    }
}

fn reuse_disabled() -> bool {
    std::env::var_os("ASH_AV_REUSE").is_some_and(|v| v == "0")
}

/// `exit(code)` on this path: the `av.exit` host failure whose message
/// carries the requested code (auto-lang's PLAN-973 convention).
const EXIT_CODE: &str = "av.exit";
const EXIT_PREFIX: &str = "process exit requested: ";

/// The bridge's refusal text for a host that carries no state.
const NO_STATE_CARRY: &str = "state carry is not supported by this host";

/// How one run reaches the bridge.
pub(crate) struct RunOptions<'a, 'b> {
    /// The interactive run's cancel flag (the CLI leaves it unset).
    pub cancel: Option<&'a AtomicBool>,
    /// The interactive session's carry table. The CLI has none: the state
    /// builtins refuse there, as they do on a host that carries no state.
    pub carry: Option<&'b mut dyn StateCarry>,
    /// Where the user's own text sits in the assembled program (a script
    /// file: nowhere else; an interactive session puts its carried
    /// declarations and bindings around it), and how many lines that text
    /// has. Diagnostic lines are reported in the text's own terms.
    pub lines: crate::script_session::ProgramLines,
    pub user_lines: usize,
    /// For a requested expression value, the original program can execute
    /// when the compiler determines that the expression returns Unit.
    pub unit_program: Option<&'a str>,
    /// PLAN-088: `(session_id, schema_epoch)` for same-session compilation reuse.
    pub scope: Option<(u64, u64)>,
}

/// One run on the AV candidate path: the console bytes are written before
/// any diagnostic, then the outcome is recorded and latched.
pub(crate) fn run_with<'a>(
    shell: &mut Shell,
    mut program: &'a str,
    entry: ScriptEntry,
    options: RunOptions<'a, '_>,
) -> RunOutcome {
    let RunOptions {
        cancel,
        mut carry,
        lines,
        user_lines,
        unit_program,
        scope,
    } = options;
    let mut execute_with_carry = |program: &str| match &mut carry {
        Some(carry) => execute(shell, program, cancel, Some(&mut **carry), scope),
        None => execute(shell, program, cancel, None, scope),
    };
    let mut result = execute_with_carry(program);
    if let (Some(original), Ok(report)) = (unit_program, &result) {
        // This is a binding rejection, before any script or host dispatch.
        if matches!(&report.outcome, AceOutcome::Diagnostic { stage, code, message, .. }
            if stage == "bind" && code == "source.shell-host-argument"
                && message.ends_with("`state_save` has no overload for (str, unit)"))
        {
            program = original;
            result = execute_with_carry(program);
        }
    }
    let report = match result {
        Ok(report) => report,
        Err(code) => {
            return shell.av_script_failed(
                entry,
                code,
                "the reference ACE executor is not available in this process",
            );
        }
    };

    // Console bytes are the script's own output: on the streaming CLI path
    // these buffers are empty (already flushed live via `StdioConsoleSink`),
    // so this is a no-op; with an `OutputHook`, buffered bytes route through it.
    if let Some(console) = &report.console {
        shell.emit_av_console(&console.stdout, &console.stderr);
    }

    match &report.outcome {
        AceOutcome::Success { .. } => {
            shell.trace_script_engine(crate::script_engine::ScriptEngine::Av, entry, "ok");
            RunOutcome::Success
        }
        // `exit(code)`: the script asked to end. The request goes through the
        // same latch the default engine's `exit()` uses, so the CLI exits
        // with that code.
        AceOutcome::HostFailure { code, message } if code == EXIT_CODE => {
            match exit_code_of(message) {
                Some(code) => {
                    shell.av_script_exit(entry, code);
                    RunOutcome::Exit(code)
                }
                None => shell.av_script_failed(entry, EXIT_CODE, message),
            }
        }
        // A run cancelled through its flag is not a failure: the dispatch is
        // recorded and no error latch is set.
        AceOutcome::Cancelled => {
            shell.av_script_cancelled(entry);
            RunOutcome::Cancelled
        }
        failed => {
            let (code, message) = render(failed, program, lines, user_lines);
            shell.av_script_failed(entry, &code, &message)
        }
    }
}

fn exit_code_of(message: &str) -> Option<i32> {
    message.strip_prefix(EXIT_PREFIX)?.trim().parse().ok()
}

/// How long one run on the candidate may take, host calls included.
const RUN_WALL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// PLAN-112: Live stdout/stderr sink used by CLI/terminal AV script runs
/// (when no `OutputHook` is attached) so `print`/`eprint`/`shell_run` appear
/// immediately in true program order alongside external commands.
#[cfg(any(windows, unix))]
struct StdioConsoleSink;

#[cfg(any(windows, unix))]
impl auto_lang_ace_host::shell_bridge::ConsoleSink for StdioConsoleSink {
    fn write(&mut self, is_stderr: bool, bytes: &[u8]) {
        use std::io::Write;
        if bytes.is_empty() {
            return;
        }
        if is_stderr {
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(bytes);
            let _ = err.flush();
        } else {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(bytes);
            let _ = out.flush();
        }
    }
}

/// One `AceRequest` through the public shell bridge, on the caller's thread.
#[cfg(any(windows, unix))]
fn execute(
    shell: &mut Shell,
    program: &str,
    cancel: Option<&AtomicBool>,
    carry: Option<&mut dyn StateCarry>,
    scope: Option<(u64, u64)>,
) -> std::result::Result<AceRunReport, &'static str> {
    use auto_lang_ace_host::shell_bridge::{
        execute_prepared_shell_script, execute_prepared_shell_script_streaming,
        prepare_shell_script, run_shell_script, run_shell_script_streaming, ShellCompileScope,
    };
    use auto_host_runtime::AceRequest;
    let stream_to_stdio = !shell.has_output_hook();
    // The lane takes its console authority from `console` alone; grants,
    // argv, stdin text and capabilities are refused by name, so none is sent.
    let request = AceRequest {
        source: program,
        entry_def_id: "d_main",
        capabilities: &[],
        grants: &[],
        provider: None,
        // The wall is the one budget the public surface lets ash choose, and
        // the lane's default (2 s) would end any `system()` that takes longer
        // after it ran, and turn a Ctrl+C later than that into a resource
        // failure. A shell script has no time limit on the default engine;
        // the interactive one ends through Ctrl+C.
        wall: Some(RUN_WALL),
        cancel,
        console: true,
        args: &[],
        input: None,
    };
    if let Some((session_id, schema_epoch)) = scope.filter(|_| !reuse_disabled()) {
        let compile_scope = ShellCompileScope::current(session_id, schema_epoch);
        if shell
            .av_prepared_cache
            .get(session_id, schema_epoch, program)
            .is_some()
        {
            let exec_start = Instant::now();
            // Temporarily move cache entry out to satisfy `&mut Shell` borrow
            // for `ShellCallbacks`? No: `execute_prepared_shell_script` takes
            // `&PreparedShellScript` and `&mut dyn ShellHost` separately, so we
            // clone-free borrow? Wait: `shell.av_prepared_cache` is inside
            // `shell`, so we `std::mem::take` the cache for the call and put
            // it back right after!
            let cache = std::mem::take(&mut shell.av_prepared_cache);
            let report = {
                let prepared = cache
                    .get(session_id, schema_epoch, program)
                    .expect("checked above");
                let mut callbacks = ShellCallbacks {
                    shell,
                    carry,
                    cancel,
                };
                if stream_to_stdio {
                    execute_prepared_shell_script_streaming(
                        prepared,
                        &compile_scope,
                        &request,
                        &mut callbacks,
                        &mut StdioConsoleSink,
                    )
                } else {
                    execute_prepared_shell_script(
                        prepared,
                        &compile_scope,
                        &request,
                        &mut callbacks,
                    )
                }
            };
            shell.av_prepared_cache = cache;
            let exec_us = exec_start.elapsed().as_micros();
            record_reuse_trace(session_id, schema_epoch, "hit", 0, exec_us);
            return Ok(report);
        }

        let compile_start = Instant::now();
        match prepare_shell_script(program, &compile_scope) {
            Ok(prepared) => {
                let compile_us = compile_start.elapsed().as_micros();
                let exec_start = Instant::now();
                let mut callbacks = ShellCallbacks {
                    shell,
                    carry,
                    cancel,
                };
                let report = if stream_to_stdio {
                    execute_prepared_shell_script_streaming(
                        &prepared,
                        &compile_scope,
                        &request,
                        &mut callbacks,
                        &mut StdioConsoleSink,
                    )
                } else {
                    execute_prepared_shell_script(
                        &prepared,
                        &compile_scope,
                        &request,
                        &mut callbacks,
                    )
                };
                let exec_us = exec_start.elapsed().as_micros();
                shell.av_prepared_cache.insert(
                    session_id,
                    schema_epoch,
                    program.to_string(),
                    prepared,
                );
                record_reuse_trace(session_id, schema_epoch, "compile", compile_us, exec_us);
                return Ok(report);
            }
            Err(report) => {
                let compile_us = compile_start.elapsed().as_micros();
                record_reuse_trace(session_id, schema_epoch, "compile_err", compile_us, 0);
                return Ok(report);
            }
        }
    }

    let t0 = Instant::now();
    let mut callbacks = ShellCallbacks {
        shell,
        carry,
        cancel,
    };
    let report = if stream_to_stdio {
        run_shell_script_streaming(&request, &mut callbacks, &mut StdioConsoleSink)
    } else {
        run_shell_script(&request, &mut callbacks)
    };
    if let Some((sid, ep)) = scope {
        record_reuse_trace(sid, ep, "uncached", t0.elapsed().as_micros(), 0);
    }
    Ok(report)
}

/// This target has no ACE lane.
#[cfg(not(any(windows, unix)))]
fn execute(
    _shell: &mut Shell,
    _program: &str,
    _cancel: Option<&AtomicBool>,
    _carry: Option<&mut dyn StateCarry>,
    _scope: Option<(u64, u64)>,
) -> std::result::Result<AceRunReport, &'static str> {
    Err("ace.host/lane-unavailable")
}

/// The shell's capture hands back what a command wrote without its final
/// line break. `system()` trims the text anyway, but a statement-position
/// block (`> { … }`) has its captured stream written to the console as is,
/// and the next `print` would land on the last line (`bravototal bytes …`).
/// A non-empty stream therefore ends on a line of its own. The one byte
/// counts against the captured-text budget, so a capture that fills the
/// budget exactly and lacks the break is refused as over budget.
#[cfg(any(windows, unix))]
fn line_terminated(mut text: String) -> String {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// The shell side of the bridge. One callback, one shell path — the same the
/// default engine's native uses — so policy (`--read-only`, `--no-exec`),
/// argument interpolation and rendering do not depend on the engine. Unlike
/// the default engine, which prints a policy denial and carries on with empty
/// output, a denial here ends the script: the shell's reason comes back as
/// the host's refusal and the CLI exits non-zero. Nothing is printed by the
/// host: `system()` returns what it captured, and `shell_run`'s output is
/// written to the run's console by the executor, in program order.
#[cfg(any(windows, unix))]
struct ShellCallbacks<'a, 'b> {
    shell: &'a mut Shell,
    /// The interactive session's carry table behind `state_save` and the
    /// `state_load*` builtins; `None` keeps the bridge's refusing default.
    /// Its borrow is the caller's, independent of the shell's (a `&mut dyn`
    /// borrow is invariant, so the two cannot be folded into one lifetime).
    carry: Option<&'b mut dyn StateCarry>,
    /// Active run's cancel flag (used by `shell_exec` to kill/reap running
    /// child processes on cancellation).
    cancel: Option<&'a AtomicBool>,
}

#[cfg(any(windows, unix))]
impl auto_lang_ace_host::shell_bridge::ShellHost for ShellCallbacks<'_, '_> {
    /// `system()` and `shell_run()`: the command runs with plain-text
    /// rendering and what the shell captured of it comes back. A command
    /// that ran and exited non-zero is a result, not a host failure — the
    /// bridge's own contract for `ShellRun::status`: the script goes on and
    /// `system_status()` reads the code. A command that Ctrl+C ended is the
    /// interrupted run's own business: its status comes back the same way,
    /// so the run ends as cancelled on the flag (the executor reads it once
    /// this callback returns) and not as a host failure. Only a command that
    /// could not run at all is a host failure.
    fn run(
        &mut self,
        cmd: &str,
    ) -> std::result::Result<
        auto_lang_ace_host::shell_bridge::ShellRun,
        auto_lang_ace_host::shell_bridge::ShellHostError,
    > {
        use crate::shell::AvCaptureError;
        let stdout = match self.shell.execute_capture_for_av(cmd) {
            Ok(stdout) => stdout,
            // The command ran: its exit code is the result — a builtin or
            // an external command that failed, a Ctrl+C that ended it
            // included (the shell recorded the code it died with). Only a
            // program that does not exist is a host failure.
            Err(AvCaptureError::Failed(report)) => {
                let code = self.shell.last_exit_code();
                let status = if self.shell.last_command_missing() {
                    None
                } else if crate::signal::run_cancelled() || code != 0 {
                    Some(code)
                } else {
                    crate::shell::reported_exit_code(&report.to_string())
                };
                match status {
                    Some(status) if status != 0 => {
                        // A denied nested script is reported even when its
                        // status returns normally to the outer program.
                        if self.shell.script_had_error() {
                            eprintln!("Error: {report}");
                        }
                        return Ok(auto_lang_ace_host::shell_bridge::ShellRun {
                            status,
                            stdout: Vec::new(),
                            stderr: Vec::new(),
                        });
                    }
                    _ => return Err(capture_error(AvCaptureError::Failed(report))),
                }
            }
            Err(error) => return Err(capture_error(error)),
        };
        Ok(auto_lang_ace_host::shell_bridge::ShellRun {
            status: self.shell.last_exit_code(),
            stdout: line_terminated(stdout.unwrap_or_default()).into_bytes(),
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

    /// PLAN-087: `shell_exec(cmd)` structured single-command result as JSON v1.
    fn exec(
        &mut self,
        cmd: &str,
    ) -> std::result::Result<String, auto_lang_ace_host::shell_bridge::ShellHostError> {
        let result = self.shell.execute_command_result_for_av(cmd, self.cancel);
        serde_json::to_string(&result).map_err(|e| {
            auto_lang_ace_host::shell_bridge::ShellHostError::Failed(format!(
                "command result serialization failed: {e}"
            ))
        })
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

    /// `state_save`: the interactive session's carry table. Without a
    /// session the builtin refuses, as it does on a host that carries no
    /// state.
    fn save(
        &mut self,
        key: &str,
        value: auto_lang_ace_host::shell_bridge::StateValue,
    ) -> std::result::Result<(), auto_lang_ace_host::shell_bridge::ShellHostError> {
        use auto_lang_ace_host::shell_bridge::StateValue;
        let carried = match value {
            StateValue::Text(text) => Carried::Text(text),
            StateValue::Int(int) => Carried::Int(int),
            StateValue::Bool(bool) => Carried::Bool(bool),
            StateValue::Float(float) => Carried::Float(float),
            StateValue::Records(json) => Carried::Records(json),
        };
        match self.carry.as_mut() {
            Some(carry) => {
                carry.save(key, carried);
                Ok(())
            }
            None => Err(no_carry()),
        }
    }

    /// `state_load*`: the JSON text the session keeps under the key.
    fn load(
        &mut self,
        key: &str,
    ) -> std::result::Result<String, auto_lang_ace_host::shell_bridge::ShellHostError> {
        match self.carry.as_mut() {
            Some(carry) => carry
                .load(key)
                .map_err(auto_lang_ace_host::shell_bridge::ShellHostError::Failed),
            None => Err(no_carry()),
        }
    }
}

/// The refusal of a run without a carry table.
#[cfg(any(windows, unix))]
fn no_carry() -> auto_lang_ace_host::shell_bridge::ShellHostError {
    auto_lang_ace_host::shell_bridge::ShellHostError::Failed(NO_STATE_CARRY.into())
}

/// A capture that produced nothing: the security policy's denials keep their
/// own kind, so the diagnostic says the host refused rather than failed.
#[cfg(any(windows, unix))]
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

pub(crate) fn write_console(stdout: &[u8], stderr: &[u8]) {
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

/// `(trace code, stderr message)` for a non-success outcome. The user's own
/// text sits where `lines` says in `program` and spans `user_lines` lines; a
/// diagnostic names its line in the text's own terms, or says it fell in
/// what the session added around it.
fn render(
    outcome: &AceOutcome,
    program: &str,
    lines: crate::script_session::ProgramLines,
    user_lines: usize,
) -> (String, String) {
    match outcome {
        AceOutcome::Diagnostic {
            stage,
            code,
            message,
            span,
        } => {
            let where_ = span
                .map(|span| {
                    let line = line_of(program, span.start);
                    // A diagnostic at the end of the text (a bracket, a string
                    // or a block left open) belongs to the text's last line.
                    // A construct left open swallows the trailer the session
                    // appends, so a text-stage diagnostic there is the
                    // text's too: the trailer is generated and well-formed.
                    let open_text = span.start as usize >= program.len()
                        || (stage == "text" && line > lines.last_line(user_lines));
                    let relative = if open_text {
                        Some(user_lines.max(1))
                    } else {
                        lines.submission_line(line)
                    };
                    match relative {
                        Some(relative) if (1..=user_lines.max(1)).contains(&relative) => {
                            format!(" (line {relative} of the rewritten program)")
                        }
                        _ => " (in the session's declarations or saves around it)".to_string(),
                    }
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
