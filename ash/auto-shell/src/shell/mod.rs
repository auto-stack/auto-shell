use miette::{IntoDiagnostic, Result};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::{atomic::AtomicBool, Arc};

use ash_core::parser::{
    parse_chain, parse_env_prefixes, parse_redirect, ChainOp, Redirect,
    StderrRedirect,
};
use auto_val::Value;
use ash_core::pipeline::AtomPipeline;

use crate::script_engine::{ScriptEngine, ScriptEntry};
use crate::script_session::{AvSession, Carried, RunOutcome};

// Re-export vars from core
pub use crate::core::shell::vars;

use crate::bookmarks::BookmarkManager;
use crate::cmd::{commands, CommandRegistry, ShellContext};
use crate::job::JobManager;
use vars::ShellVars;

/// Help text for the `completions` builtin (Plan 315).
const COMPLETIONS_HELP: &str = "\
completions — manage three-tier completion specs (Plan 315)

USAGE:
  completions generate <cmd> [--refresh]   Probe `<cmd> --help` → write generated/<cmd>.at
  completions list                         List specs in user/generated/cache tiers
  completions clear <cmd>                  Delete the cache entry for <cmd>
  completions clear --cache                Delete the entire cache tier
  completions path                         Print the three tier directory paths

TIERS (highest priority first):
  user       ~/.config/ash/completions/<cmd>.at        (hand-written)
  generated  ~/.config/ash/completions/generated/...   (this command)
  cache      ~/.config/ash/completions/cache/...       (auto-probe on first Tab)

Format: Auto/Atom (.at). `generate` parses the command's --help output.
";

/// AutoLang builtin names, sourced from the engine's own registration map
/// (`auto_lang::libs::builtin::builtins()` — the same map
/// `ExecutionEngine::new` installs). Used by auto-detection so builtin calls
/// like `print("hello")` are recognized as Auto code. Cached once per
/// process; the map is deterministic.
fn auto_builtin_names() -> &'static std::collections::HashSet<String> {
    static NAMES: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        auto_host_runtime::BUILTIN_FN_NAMES
            .iter()
            .map(|n| (*n).to_string())
            .collect()
    })
}

/// Print the output of a shell command without adding a spurious trailing
/// newline. Commands like `echo` already end their captured output with `\n`;
/// using `println!("{}", output)` would emit a second `\n`, producing blank
/// lines between commands. This prints the output as-is when it already ends
/// in a newline, otherwise appends one (matching typical shell behavior where
/// command output is line-terminated).
pub fn print_command_output(output: &str) {
    if output.ends_with('\n') {
        print!("{}", output);
    } else {
        println!("{}", output);
    }
}

/// Plan 322: Check if text is an arithmetic expression (not just a bare number).
/// True for: "1 + 2", "3 * x", "(a + b)", "3.14 / 2", "41 + 1"
/// False for: "42" (bare number — could be a PID), "1234" (kill arg)
fn is_arithmetic_expression(text: &str) -> bool {
    let trimmed = text.trim();
    // Must contain a binary operator surrounded by operands.
    // We strip whitespace and check if the pattern matches.
    let no_ws: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();

    // Look for operator between digit/var/close-paren and digit/var/open-paren.
    let chars: Vec<char> = no_ws.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if matches!(c, '+' | '-' | '*' | '/' | '%') && i > 0 && i + 1 < chars.len() {
            let prev = chars[i - 1];
            let next = chars[i + 1];
            let prev_ok = prev.is_ascii_digit() || prev == ')' || prev == '_' || prev.is_ascii_alphabetic();
            let next_ok = next.is_ascii_digit() || next == '(' || next == '_' || next.is_ascii_alphabetic();
            if prev_ok && next_ok {
                return true;
            }
        }
    }

    // Fully parenthesized expression.
    if trimmed.starts_with('(') && trimmed.ends_with(')') {
        return true;
    }
    false
}

/// Shell state and context
/// Plan 037 M2.1: an injectable renderer for structured output.
///
/// `Shell::format_output` calls this hook (if set) to render structured Atom
/// data (file lists, tables, etc.) as a formatted string. The TUI frontend
/// (ash-tui) injects a ratatui-based implementation; without a hook, Shell
/// falls back to plain text. This decouples Shell from the terminal renderer
/// without changing the `execute → String` API.
pub trait RenderHook: Send {
    /// Render a structured `RenderedOutput` to a display string, or `None` to
    /// let Shell fall back to plain text. `term_width` is the terminal width.
    fn render_structured(
        &self,
        rendered: &ash_core::renderer::RenderedOutput,
        term_width: u16,
        icons: crate::config::IconStyle,
    ) -> Option<String>;
}

/// Plan 037 M2.2: an injectable interactive pager, used by `show --pager`.
///
/// `Shell` holds an optional `Box<dyn PagerHook>`; the `show` command calls it
/// (via `ShellContext::pager_hook`) when `--pager` is requested on a code
/// file. The TUI frontend (ash-tui) injects a crossterm-based implementation;
/// without a hook, `--pager` falls through to streamed highlighting. This
/// decouples `show` from the terminal pager without changing its behavior.
pub trait PagerHook: Send {
    /// Run an interactive pager over the given lines of code (`ext` is the
    /// file extension, used for lazy syntax highlighting). Returns `Ok(())`
    /// if the pager ran (command should emit nothing further), or `Err` on a
    /// terminal error. Implementations take over the terminal (raw mode +
    /// alternate screen) and restore it on exit.
    fn run_code_pager(&self, lines: Vec<String>, ext: String) -> miette::Result<()>;
}

/// Plan 040 M3: an injectable sink for command output emitted while running a
/// script (SmartCommand bodies, sourced files). By default Shell prints each
/// command's output to stdout via [`print_command_output`]; a frontend that
/// embeds Shell (e.g. the ash-gui-vue worker) injects an `OutputHook` to
/// *capture* that output instead — so a SmartCommand body's per-line output
/// reaches the GUI rather than the worker thread's invisible stdout.
///
/// Mirrors the `RenderHook`/`PagerHook` injection pattern: decouples Shell
/// from the frontend without changing the `execute → String` API.
pub trait OutputHook: Send {
    /// Handle one command's finished output (already stringified). Called in
    /// place of `print_command_output` from `execute_script_content`.
    fn emit(&self, output: &str);
}

/// Why an `av` capture did not produce output (PLAN-084).
#[derive(Debug)]
pub(crate) enum AvCaptureError {
    /// The security policy refused the command; the shell's own reason.
    Denied(String),
    /// The command failed for any other reason.
    Failed(miette::Report),
}

/// PLAN-105: A listener registered for a shell event (`chdir`, `preexec`, `precmd`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HookListener {
    /// User AutoLang function name, invoked as `func(arg1, arg2, ...)`.
    AutoFn(String),
    /// User shell command, invoked with `ASH_HOOK_EVENT` / `ASH_HOOK_ARG1` / `ASH_HOOK_ARG2`.
    ShellCmd(String),
    /// Built-in ecosystem bridge hook (e.g. `"zoxide"`, `"direnv"`).
    BuiltinBridge(String),
}

impl HookListener {
    pub(super) fn kind_label(&self) -> &'static str {
        match self {
            Self::AutoFn(_) => "fn",
            Self::ShellCmd(_) => "cmd",
            Self::BuiltinBridge(_) => "bridge",
        }
    }

    pub(super) fn target(&self) -> &str {
        match self {
            Self::AutoFn(s) | Self::ShellCmd(s) | Self::BuiltinBridge(s) => s.as_str(),
        }
    }
}

pub struct Shell {
    current_dir: PathBuf,
    #[cfg(windows)]
    drive_cwds: HashMap<char, PathBuf>,
    vars: ShellVars,
    av_session: Rc<AvSession>,
    pub(crate) av_prepared_cache: crate::script_engine_av::PreparedSessionCache,
    av_cancel: Option<Arc<AtomicBool>>,
    bookmarks: BookmarkManager,

    previous_dir: Option<PathBuf>,
    registry: CommandRegistry,
    last_exit_code: i32, // $? — exit code of the last command
    last_pipestatus: Vec<i32>, // $PIPESTATUS — per-stage exit codes of the last pipeline
    pending_pipe_statuses: Vec<(Option<std::sync::Arc<std::sync::Mutex<Option<std::process::ExitStatus>>>>, i32)>,
    overlays: ash_core::shell::overlay::OverlayManager,
    universal_vars: crate::universal_vars::UniversalVars,
    custom_defs: HashMap<String, crate::custom_def::CustomDef>,
    def_depth: usize,
    jobs: JobManager,    // Background/suspended job control
    aliases: HashMap<String, String>, // Plan 302 Step 1.4: alias map
    dir_stack: Vec<PathBuf>,           // Plan 302 Step 3.5: directory stack

    // Plan 304 / PLAN-089: Abbreviations (abbr) — expanded inline on Space or at submit
    abbreviations: std::sync::Arc<std::sync::RwLock<crate::abbr::AbbrTable>>,

    // Plan 304 / PLAN-105: Multi-listener event hooks (`chdir`, `preexec`, `precmd`).
    hooks: HashMap<String, Vec<HookListener>>,
    /// Re-entrancy guard preventing hooks from triggering nested hooks infinitely.
    hook_depth: usize,

    // Plan 304: Special variables
    last_command_line: Option<String>,   // $_ / !! — last executed command line
    last_command_args: Vec<String>,      // $@ — args of last command
    last_command_last_arg: Option<String>, // !$ — last arg of last command
    temp_files_for_cleanup: Vec<std::path::PathBuf>, // process substitution temp files
    /// `ls` icon column style (from `~/.config/ash.at`). Plan 309 / ls UX.
    ls_icons: crate::config::IconStyle,
    /// Plan 322: Locked input mode (None = auto-detect, Some = force this mode).
    locked_mode: Option<crate::repl_mode::InputMode>,
    /// PLAN-090: structured SQLite history store attached by REPL.
    history_store: Option<crate::history_store::HistoryStore>,
    /// PLAN-090: active REPL history session ID.
    history_session_id: Option<i64>,
    /// Plan 007: when true, format_output serializes to JSON (for `ash -c --json`).
    json_output: bool,
    /// Plan 036 P1: when true, format_output renders structured commands
    /// (ls/grep/wc/ps) in bash-compatible plain text instead of a ratatui
    /// table, so their stdout matches bash for parity testing.
    bash_compat: bool,
    /// Plan 008 (MS2-A): centralized security policy. Intercepts commands
    /// before spawn/dispatch (allow/deny, capability switches, dry-run, audit,
    /// dangerous-pattern detection). Default is a no-op (full pass-through).
    pub policy: ash_core::security::SecurityPolicy,
    /// Plan 072 M2 (S-5): the reason of the most recent policy denial within
    /// the current `execute()` call. Interactive execution swallows denials
    /// (print + `Ok(None)`), but agent callers (`execute_for_agent`) must see
    /// them as errors — otherwise the model reads "ran fine, empty output".
    last_denial: Option<String>,
    /// PLAN-081 T-01: when true, `execute()`'s policy-denial arm suppresses
    /// its own `Error: ...` eprintln so an agent surface (execute_for_agent)
    /// emits exactly ONE stderr line per denial. Interactive paths never set
    /// it — the REPL keeps its immediate print.
    suppress_denial_print: bool,
    /// PLAN-084 T-03: true while `execute_capture_for_av` runs a command the
    /// candidate's script handed to the shell. Only then is a command that
    /// exited non-zero not run again through the platform fallback: the
    /// candidate reports that exit as a result, and the command's effects
    /// must not happen twice.
    av_capture: bool,
    /// PLAN-084: true when the last command the candidate's capture ran
    /// could not run at all — the program does not exist (the runner's own
    /// report, `io::ErrorKind::NotFound` with "program not found"). That,
    /// and only that, is a host failure for the candidate; a command that
    /// ran and failed, builtin or external, is a result.
    last_command_missing: bool,
    /// PLAN-081 T-02: latch set when script execution hits an error the loop
    /// otherwise swallows (AutoLang block error, `> cmd` failure, capture
    /// assignment failure). Scripts keep running to completion (bash-style),
    /// but main.rs exits non-zero so agents can reliably judge script
    /// success. Explicit `exit(N)` still takes precedence.
    script_had_error: bool,
    /// PLAN-084: which engine evaluates script-mode source. The default is
    /// the historical AutoVM path; `av` is the explicit candidate, selected
    /// only through `--script-engine` (never implicitly).
    script_engine: ScriptEngine,
    /// PLAN-084: the script entry the current script came from — the
    /// attribution of the `ASH_ENGINE_TRACE` dispatch records.
    script_entry: ScriptEntry,
    /// PLAN-084: while `Some`, the preprocessing layer COLLECTS every Auto
    /// block here instead of flushing it to the AutoVM session: the `av`
    /// candidate runs one program per script.
    av_collect: Option<String>,
    /// PLAN-084: a preprocess-time construct the `av` candidate cannot serve
    /// (set during collection, refused once the pass is done).
    av_unsupported: Option<String>,
    /// PLAN-081 (R1): canonicalized forms of `policy.writable_roots`,
    /// computed once in `set_policy` so `resolve_path` does not re-canonicalize
    /// the roots on every write. Roots that fail to canonicalize (missing
    /// directory) are kept verbatim — the binary validates them at startup
    /// (exit 2), so this only affects library callers; a non-canonical form
    /// fails the prefix match, which fails closed.
    writable_roots_canon: Vec<PathBuf>,
    /// Plan 074 E2: when set, single external commands run with piped
    /// stdout/stderr and stream their lines to this channel (the frontend's
    /// live tail preview). Set/cleared around `execute()` by the REPL.
    live_tail_tx: Option<std::sync::mpsc::Sender<String>>,
    /// PLAN-095: enabled by interactive REPL so foreground external commands
    /// support Ctrl+Z suspension and `jobs`/`fg`/`bg` job control.
    interactive_job_control: bool,
    /// Plan 011 (MS3-B): shell-host bridge for AutoLang system()/exit()/
    /// export(). Installed on the VM so natives can call back into this Shell.
    pub host: crate::host::ShellHostImpl,
    /// Whether the currently-executing command is the final (or only) one in
    /// its pipeline.  Commands that own their output (e.g. `show` streaming)
    /// use this to decide between writing directly to stdout vs returning
    /// data in the pipeline.
    is_pipeline_last: bool,
    /// PLAN-117: true while executing `execute_query` for AV scripts so
    /// commands like `show file.json` return structured values instead of
    /// `AtomPipeline::Code`.
    structured_capture: bool,
    /// Plan 034 Bug 2: Positional args passed to a script (`ash script.ash arg1 arg2`).
    /// Stored so `$1`/`$@`/`$#` can be interpolated inside the script.
    script_args: Vec<String>,
    /// PLAN-110: Active script file path (when executing a script file or `source`).
    /// Exposed via `$0`, `$ASH_SCRIPT_PATH`, `$ASH_SCRIPT_DIR`, and `argv script`.
    script_path: Option<PathBuf>,
    /// PLAN-111: Background processes spawned via `proc spawn` in scripts.
    script_procs: crate::script_proc::ScriptProcManager,
    /// PLAN-111: IDs of `proc` handles spawned in the active script scope (auto-reaped on exit).
    script_proc_scope_ids: Vec<String>,
    /// PLAN-111: LIFO cleanup commands registered via `trap-exit` in the active script scope.
    script_exit_hooks: Vec<String>,
    /// PLAN-114: Advisory file locks acquired via `lock acquire` in scripts.
    script_locks: crate::script_lock::ScriptLockManager,
    /// PLAN-114: IDs of locks acquired in the active script scope (auto-released on exit after `trap-exit`).
    script_lock_scope_ids: Vec<u64>,
    /// Plan 037 M2.1: injectable structured-output renderer. `None` (default)
    /// means Shell renders structured data as plain text. The TUI frontend
    /// injects a ratatui-based hook via `set_render_hook`.
    render_hook: Option<Box<dyn RenderHook>>,
    /// Plan 037 M2.2: injectable interactive pager for `show --pager`. `None`
    /// (default) means `--pager` falls through to streamed highlighting. The
    /// TUI frontend injects a crossterm-based hook via `set_pager_hook`.
    pager_hook: Option<Box<dyn PagerHook>>,
    /// Plan 040 M3: injectable sink for script command output (SmartCommand
    /// bodies). `None` (default) prints to stdout via `print_command_output`;
    /// a frontend (ash-gui-vue worker) injects a hook to capture it instead.
    output_hook: Option<Box<dyn OutputHook>>,
    /// PLAN-097: when true, `format_output` snapshots the last structured
    /// `Atom` into `last_structured_atom` so `AgentSession` can attach typed
    /// JSON alongside text output without disrupting text pipelines.
    capture_structured_atom: bool,
    last_structured_atom: std::sync::Mutex<Option<ash_core::pipeline::Atom>>,
}

/// PLAN-081 (R3): structured path-scoped denial — keeps the human message
/// verbatim and attaches the machine-parseable `[rule=... path=...]` segment
/// (see `ash_core::security::DeniedReason`).
fn denied_path(rule_id: &'static str, path: Option<PathBuf>, message: String) -> miette::Report {
    // `Report::new` keeps the reason's type visible to a caller (PLAN-084
    // R-30); the rendering is the same as the ad-hoc report it replaces.
    miette::Report::new(ash_core::security::DeniedReason {
        rule_id,
        path,
        message,
    })
}

/// PLAN-084 R-45/R-49: whether a path names a Windows device rather than a
/// file — exactly `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1`…`COM9`,
/// `LPT1`…`LPT9`, in any directory, with trailing dots and spaces trimmed as
/// Windows does (`NUL.` is the device). The path policy and
/// `canonicalize_or_parent` do not apply: there is no file to guard, and the
/// `\\?\` form would turn the device into a literal file. The extension is not
/// stripped and `CLOCK$` is not in the list: on this Windows build `NUL.txt`
/// (and `NUL.log`) are ordinary files and `CLOCK$` is a file name (measured),
/// so they are path-checked like any other file (PLAN-084 R-49, R-53).
fn is_windows_device(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = name.trim_end_matches(['.', ' ']);
    let upper = name.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 4
        && (bytes[..3] == *b"COM" || bytes[..3] == *b"LPT")
        && bytes[3].is_ascii_digit()
        && bytes[3] != b'0'
}

/// PLAN-084 R-78/R-79: whether a line, parsed by the platform shell, carries
/// file syntax — a redirect, or a character the platform expands or escapes to
/// make one. `>&` and `<&` (fd duplication) are not redirects. A read redirect
/// (`<`) only matters when the policy restricts reads too; a write redirect and
/// every expansion/escape character matter under any path restriction.
fn has_platform_file_syntax(text: &str, covers_reads: bool) -> bool {
    let mut rest = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '>' | '<') && chars.peek() == Some(&'&') {
            chars.next();
            continue;
        }
        rest.push(c);
    }
    rest.contains('>')
        || (covers_reads && rest.contains('<'))
        || rest.contains(['%', '$', '`', '!', '^'])
}

/// Plan 009 (MS2-B): Canonicalize a path, resolving symlinks. If the path
/// itself doesn't exist (e.g. a file about to be created), canonicalize the
/// nearest existing ancestor and append the remaining components. This lets
/// the sandbox check "would this new path land inside the sandbox?".
fn canonicalize_or_parent(path: &std::path::Path) -> Result<PathBuf> {
    // Fast path: the target exists → canonicalize directly.
    if let Ok(c) = path.canonicalize() {
        return Ok(c);
    }
    // Walk up until we find an existing ancestor, then re-append the
    // non-existent tail components.
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if cur.as_os_str().is_empty() {
            break;
        }
        match cur.canonicalize() {
            Ok(canon) => {
                let mut result = canon;
                for component in tail.into_iter().rev() {
                    result.push(component);
                }
                return Ok(result);
            }
            Err(_) => {
                // Push current tail component and move to parent.
                if let Some(file_name) = cur.file_name() {
                    tail.push(file_name.to_os_string());
                }
                if !cur.pop() {
                    // Reached root without finding an existing ancestor.
                    return Ok(path.to_path_buf());
                }
            }
        }
    }
    Ok(path.to_path_buf())
}

/// Plan 037 M1: Shell implements the narrow `ShellContext` trait so commands
/// depend on the trait, not the concrete Shell type.
impl ShellContext for Shell {
    fn pwd(&self) -> std::path::PathBuf {
        Shell::pwd(self)
    }
    /// Plan 077 E3: forward to the live tail channel (no-op when unset).
    fn emit_tail(&mut self, line: &str) {
        if let Some(tx) = &self.live_tail_tx {
            let _ = tx.send(line.to_string());
        }
    }
    fn resolve_path(&self, arg: &str, for_write: bool) -> miette::Result<std::path::PathBuf> {
        Shell::resolve_path(self, arg, for_write)
    }
    fn resolve_path_no_follow(&self, arg: &str) -> miette::Result<std::path::PathBuf> {
        let p = std::path::Path::new(arg);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.current_dir.join(p)
        };
        let leaf_path = if let (Some(parent), Some(name)) = (joined.parent(), joined.file_name()) {
            if parent.as_os_str().is_empty() {
                joined.clone()
            } else {
                let parent_canon = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
                parent_canon.join(name)
            }
        } else {
            joined.canonicalize().unwrap_or(joined)
        };
        if let Some(ref sandbox) = self.policy.sandbox_dir {
            let sandbox_canon = sandbox.canonicalize().map_err(|e| {
                denied_path(
                    "sandbox-invalid",
                    Some(sandbox.clone()),
                    format!("sandbox: invalid --sandbox {}: {}", sandbox.display(), e),
                )
            })?;
            if !leaf_path.starts_with(&sandbox_canon) {
                return Err(denied_path(
                    "sandbox-outside",
                    Some(leaf_path.clone()),
                    format!(
                        "sandbox: {} is outside sandbox {}",
                        leaf_path.display(),
                        sandbox_canon.display()
                    ),
                ));
            }
        }
        Ok(leaf_path)
    }
    fn is_pipeline_last(&self) -> bool {
        Shell::is_pipeline_last(self)
    }
    fn wants_code_display(&self) -> bool {
        self.is_pipeline_last
            && !self.structured_capture
            && !self.capture_structured_atom
            && !self.json_output
            && !self.bash_compat
    }
    fn registry(&self) -> &CommandRegistry {
        Shell::registry(self)
    }
    fn execute(&mut self, input: &str) -> miette::Result<Option<String>> {
        Shell::execute(self, input)
    }
    fn execute_with_overrides(
        &mut self,
        input: &str,
        cwd: Option<&std::path::Path>,
        env_ops: &[ash_core::cmd::external::EnvOp],
    ) -> miette::Result<Option<String>> {
        let prev_dir = self.current_dir.clone();
        let prev_vars = self.vars.clone();
        for op in env_ops {
            match op {
                ash_core::cmd::external::EnvOp::Set(k, v) => {
                    self.vars.set_env(k.clone(), v.clone());
                }
                ash_core::cmd::external::EnvOp::Unset(k) => {
                    self.vars.unset_env(k);
                }
            }
        }
        let result = if let Some(dir) = cwd {
            self.current_dir = dir.to_path_buf();
            Shell::execute(self, input)
        } else {
            Shell::execute(self, input)
        };
        self.current_dir = prev_dir;
        self.vars = prev_vars;
        result
    }
    fn cd(&mut self, path: &str) -> miette::Result<()> {
        Shell::cd(self, path)
    }
    fn execute_script_file(&mut self, path: &std::path::Path) -> miette::Result<()> {
        Shell::execute_script_file(self, path)
    }
    fn pager_hook(&self) -> Option<&dyn PagerHook> {
        self.pager_hook.as_deref()
    }
    fn history_store(&self) -> Option<&crate::history_store::HistoryStore> {
        self.history_store.as_ref()
    }
    fn history_session_id(&self) -> Option<i64> {
        self.history_session_id
    }
    fn process_env(&self) -> ash_core::cmd::external::ProcessEnv {
        Shell::process_env(self)
    }
    fn get_env_var(&self, key: &str) -> Option<String> {
        Shell::get_env_var(self, key)
    }
    fn script_path(&self) -> Option<&std::path::Path> {
        Shell::script_path(self)
    }
    fn script_args(&self) -> &[String] {
        Shell::script_args(self)
    }
    fn script_proc_spawn(
        &mut self,
        program: &str,
        args: &[String],
        cwd: Option<&str>,
        log_file: Option<&str>,
        env_ops: &[ash_core::cmd::external::EnvOp],
    ) -> miette::Result<crate::script_proc::ProcInfo> {
        let args_vec = args.to_vec();
        match self.policy.check(program, &args_vec, true) {
            Ok(ash_core::security::Decision::Allow) => {}
            Ok(ash_core::security::Decision::DryRun) => {
                miette::bail!("dry-run: would spawn {} {}", program, args_vec.join(" "));
            }
            Err(e) => return Err(e),
        }
        let resolved_cwd = match cwd {
            Some(c) => self.resolve_path(c, false)?,
            None => self.current_dir.clone(),
        };
        let resolved_log = match log_file {
            Some(l) => Some(self.resolve_path(l, true)?),
            None => None,
        };
        let mut env = self.process_env();
        env.apply_ops(env_ops);
        let info = self.script_procs.spawn(
            program,
            args,
            &resolved_cwd,
            &env,
            resolved_log.as_deref(),
        )?;
        self.script_proc_scope_ids.push(info.id.clone());
        Ok(info)
    }
    fn script_proc_status(&mut self, id: &str) -> miette::Result<crate::script_proc::ProcInfo> {
        self.script_procs.status(id)
    }
    fn script_proc_wait(
        &mut self,
        id: &str,
        timeout_ms: Option<u64>,
        pattern: Option<&str>,
    ) -> miette::Result<crate::script_proc::ProcWaitInfo> {
        self.script_procs.wait(id, timeout_ms, pattern)
    }
    fn script_proc_tail(&mut self, id: &str, lines: usize) -> miette::Result<Vec<String>> {
        self.script_procs.tail(id, lines)
    }
    fn script_proc_kill(&mut self, id: &str) -> miette::Result<crate::script_proc::ProcInfo> {
        self.script_procs.kill(id)
    }
    fn script_proc_list(&mut self) -> Vec<crate::script_proc::ProcInfo> {
        self.script_procs.list()
    }
    fn register_exit_hook(&mut self, cmd: String) -> miette::Result<()> {
        self.script_exit_hooks.push(cmd);
        Ok(())
    }
    fn list_exit_hooks(&self) -> Vec<String> {
        self.script_exit_hooks.clone()
    }
    fn clear_exit_hooks(&mut self) {
        self.script_exit_hooks.clear();
    }
    fn check_policy(
        &self,
        command: &str,
        args: &[String],
        is_external: bool,
    ) -> miette::Result<ash_core::security::Decision> {
        self.policy.check(command, args, is_external)
    }
    fn lock_acquire(
        &mut self,
        path: &str,
        timeout_ms: u64,
    ) -> miette::Result<crate::script_lock::LockInfo> {
        let resolved = self.resolve_path(path, true)?;
        let info = self.script_locks.acquire(resolved, timeout_ms)?;
        self.script_lock_scope_ids.push(info.id);
        Ok(info)
    }
    fn lock_release(&mut self, id_or_path: &str) -> bool {
        let released = self.script_locks.release(id_or_path);
        if released {
            if let Ok(id) = id_or_path.parse::<u64>() {
                self.script_lock_scope_ids.retain(|&x| x != id);
            }
        }
        released
    }
    fn lock_list(&self) -> Vec<crate::script_lock::LockInfo> {
        self.script_locks.list()
    }
}

impl Shell {
    /// Create a new shell instance
    pub fn new() -> Self {
        Self::with_script_engine(ScriptEngine::default())
    }

    /// Create a Shell with its script engine selected before loading any source.
    pub fn with_script_engine(script_engine: ScriptEngine) -> Self {
        let registry = {
            let mut reg = CommandRegistry::new();
            reg.register(Box::new(commands::build::BuildCommand));
            reg.register(Box::new(commands::run::RunCommand));
            reg.register(Box::new(commands::ls::LsCommand));
            reg.register(Box::new(commands::cd::CdCommand));
            reg.register(Box::new(commands::pwd::PwdCommand));
            reg.register(Box::new(commands::realpath::RealpathCommand));
            reg.register(Box::new(commands::echo::EchoCommand));
            reg.register(Box::new(commands::help::HelpCommand));
            reg.register(Box::new(commands::get::GetCommand));
            reg.register(Box::new(commands::r#where::WhereCommand));
            reg.register(Box::new(commands::select::SelectCommand));
            reg.register(Box::new(commands::wc::WcCommand));
            reg.register(Box::new(commands::grep::GrepCommand));
            reg.register(Box::new(commands::ps::PsCommand));
            reg.register(Box::new(commands::sys::SysCommand));
            reg.register(Box::new(commands::cp::CpCommand));
            reg.register(Box::new(commands::mv::MvCommand));
            reg.register(Box::new(commands::rm::RmCommand));
            reg.register(Box::new(commands::mkdir::MkdirCommand));
            // Batch 1: File operations
            reg.register(Box::new(commands::cat::CatCommand));
            reg.register(Box::new(commands::open::OpenCommand));
            reg.register(Box::new(commands::show::ShowCommand));
            reg.register(Box::new(commands::head::HeadCommand));
            reg.register(Box::new(commands::tail::TailCommand));
            reg.register(Box::new(commands::touch::TouchCommand));
            reg.register(Box::new(commands::find::FindCommand));
            reg.register(Box::new(commands::tree::TreeCommand));
            reg.register(Box::new(commands::search::SearchCommand));
            reg.register(Box::new(commands::patch::PatchCommand));
            reg.register(Box::new(commands::glob::GlobCommand));
            reg.register(Box::new(commands::stat::StatCommand));
            reg.register(Box::new(commands::du::DuCommand));
            reg.register(Box::new(commands::file::FileCommand));
            reg.register(Box::new(commands::tee::TeeCommand));
            reg.register(Box::new(commands::ln::LnCommand));
            // Plan 037 M2.2: `less`/`more` pagers moved to ash-tui (crossterm).
            // They register via `Shell::register_commands` from the `ash` binary.
            // Batch 2: Text processing
            reg.register(Box::new(commands::sort::SortCommand));
            reg.register(Box::new(commands::source::SourceCommand));
            reg.register(Box::new(commands::source::DotCommand));
            reg.register(Box::new(commands::uniq::UniqCommand));
            reg.register(Box::new(commands::cut::CutCommand));
            reg.register(Box::new(commands::paste::PasteCommand));
            reg.register(Box::new(commands::tr::TrCommand));
            reg.register(Box::new(commands::split::SplitCommand));
            reg.register(Box::new(commands::rev::RevCommand));
            reg.register(Box::new(commands::column::ColumnCommand));
            reg.register(Box::new(commands::fmt::FmtCommand));
            reg.register(Box::new(commands::diff::DiffCommand));
            // Batch 3: Data format conversion
            reg.register(Box::new(commands::from_json::FromJsonCommand));
            reg.register(Box::new(commands::to_json::ToJsonCommand));
            reg.register(Box::new(commands::from_csv::FromCsvCommand));
            reg.register(Box::new(commands::to_csv::ToCsvCommand));
            reg.register(Box::new(commands::from_toml::FromTomlCommand));
            reg.register(Box::new(commands::to_toml::ToTomlCommand));
            reg.register(Box::new(commands::from_yaml::FromYamlCommand));
            reg.register(Box::new(commands::to_yaml::ToYamlCommand));
            reg.register(Box::new(commands::from_xml::FromXmlCommand));
            reg.register(Box::new(commands::to_xml::ToXmlCommand));
            // Batch 4: String, math, data transformation
            reg.register(Box::new(commands::str_replace::StrReplaceCommand));
            reg.register(Box::new(commands::str_contains::StrContainsCommand));
            reg.register(Box::new(commands::str_split::StrSplitCommand));
            reg.register(Box::new(commands::str_join::StrJoinCommand));
            reg.register(Box::new(commands::str_trim::StrTrimCommand));
            reg.register(Box::new(commands::str_case::StrCaseCommand));
            reg.register(Box::new(commands::str_length::StrLengthCommand));
            reg.register(Box::new(commands::math_sum::MathSumCommand));
            reg.register(Box::new(commands::math_avg::MathAvgCommand));
            reg.register(Box::new(commands::math_min::MathMinCommand));
            reg.register(Box::new(commands::math_max::MathMaxCommand));
            reg.register(Box::new(commands::math_round::MathRoundCommand));
            reg.register(Box::new(commands::update::UpdateCommand));
            reg.register(Box::new(commands::insert::InsertCommand));
            reg.register(Box::new(commands::each::EachCommand));
            reg.register(Box::new(commands::par_each::ParEachCommand));
            reg.register(Box::new(commands::parse::ParseCommand));
            reg.register(Box::new(commands::detect_columns::DetectCommand::detect()));
            reg.register(Box::new(commands::detect_columns::DetectCommand::detect_columns()));
            reg.register(Box::new(commands::table_ops::FlattenCommand));
            reg.register(Box::new(commands::table_ops::TransposeCommand));
            reg.register(Box::new(commands::table_ops::RenameCommand));
            reg.register(Box::new(commands::table_ops::RejectCommand));
            reg.register(Box::new(commands::table_ops::CompactCommand));
            reg.register(Box::new(commands::table_ops::DefaultCommand));
            reg.register(Box::new(commands::table_ops::UpsertCommand));
            reg.register(Box::new(commands::table_ops::JoinCommand));
            reg.register(Box::new(commands::table_ops::MergeCommand));
            reg.register(Box::new(commands::complete::CompleteCommand));
            reg.register(Box::new(commands::higher_order::ReduceCommand));
            reg.register(Box::new(commands::higher_order::WindowCommand));
            reg.register(Box::new(commands::higher_order::ChunksCommand));
            reg.register(Box::new(commands::higher_order::SkipWhileCommand));
            reg.register(Box::new(commands::higher_order::TakeWhileCommand));
            reg.register(Box::new(commands::higher_order::AppendCommand));
            reg.register(Box::new(commands::higher_order::PrependCommand));
            reg.register(Box::new(commands::higher_order::HeadersCommand));
            reg.register(Box::new(commands::value_types::BytesCommand));
            reg.register(Box::new(commands::value_types::RangeCommand));
            reg.register(Box::new(commands::bridge_ops::UrlCommand));
            reg.register(Box::new(commands::bridge_ops::PathCommand));
            reg.register(Box::new(commands::bridge_ops::FromSsvCommand));
            reg.register(Box::new(commands::bridge_ops::FromIniCommand));
            reg.register(Box::new(commands::bridge_ops::FromDispatchCommand));
            // Batch 5: HTTP, datetime, utilities
            reg.register(Box::new(commands::http_get::HttpGetCommand));
            reg.register(Box::new(commands::http_post::HttpPostCommand));
            reg.register(Box::new(commands::http_put::HttpPutCommand));
            reg.register(Box::new(commands::http_delete::HttpDeleteCommand));
            reg.register(Box::new(commands::http_head::HttpHeadCommand));
            reg.register(Box::new(commands::url_encode::UrlEncodeCommand));
            reg.register(Box::new(commands::date::DateCommand));
            reg.register(Box::new(commands::sleep::SleepCommand));
            reg.register(Box::new(commands::which::WhichCommand));
            reg.register(Box::new(commands::version::VersionCommand));
            reg.register(Box::new(commands::history::HistoryCommand));
            reg.register(Box::new(commands::argv::ArgvCommand));
            reg.register(Box::new(commands::proc::ProcCommand));
            reg.register(Box::new(commands::trap_exit::TrapExitCommand));
            reg.register(Box::new(commands::write_file::WriteFileCommand));
            reg.register(Box::new(commands::reparse::ReparseCommand));
            reg.register(Box::new(commands::hash::HashCommand));
            reg.register(Box::new(commands::random::RandomCommand));
            reg.register(Box::new(commands::mktemp::MktempCommand));
            reg.register(Box::new(commands::lock::LockCommand));
            reg.register(Box::new(commands::env_get::EnvGetCommand));
            reg
        };

        // Plan 008: load config once, derive both ls_icons and the base
        // security policy. CLI flags override the policy at runtime via
        // `Shell::set_policy`.
        let cfg = crate::config::AshShellConfig::load();
        let ls_icons = cfg.ls_icons;
        let policy = cfg.security.to_policy();
        // PLAN-081 (R1): canonicalize writable roots once (same rule as
        // set_policy — see canon_writable_roots).
        let writable_roots_canon = Self::canon_writable_roots(&policy);

        let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        #[cfg(windows)]
        let drive_cwds = {
            let mut map = HashMap::new();
            if let Some(drive) = windows_drive_letter(&current_dir) {
                map.insert(drive, current_dir.clone());
            }
            map
        };
        let mut vars = ShellVars::new();
        let next_shlvl = std::env::var("SHLVL")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .saturating_add(1);
        vars.set_env("SHLVL".to_string(), next_shlvl.to_string());

        let shell = Self {
            current_dir,
            #[cfg(windows)]
            drive_cwds,
            vars,
            av_session: Rc::default(),
            av_prepared_cache: crate::script_engine_av::PreparedSessionCache::default(),
            av_cancel: None,
            bookmarks: BookmarkManager::new(),

            previous_dir: None,
            registry,
            last_exit_code: 0,
            last_pipestatus: vec![0],
            pending_pipe_statuses: Vec::new(),
            overlays: ash_core::shell::overlay::OverlayManager::new(),
            universal_vars: crate::universal_vars::UniversalVars::default_store(),
            custom_defs: HashMap::new(),
            def_depth: 0,
            jobs: JobManager::new(),
            aliases: HashMap::new(),
            dir_stack: Vec::new(),
            abbreviations: std::sync::Arc::new(std::sync::RwLock::new(crate::abbr::AbbrTable::new())),
            hooks: HashMap::new(),
            hook_depth: 0,

            last_command_line: None,
            last_command_args: Vec::new(),
            last_command_last_arg: None,
            temp_files_for_cleanup: Vec::new(),
            ls_icons,
            locked_mode: None,
            history_store: None,
            history_session_id: None,
            json_output: false,
            bash_compat: false,
            policy,
            last_denial: None,
            suppress_denial_print: false,
            av_capture: false,
            last_command_missing: false,
            script_had_error: false,
            script_engine,
            script_entry: ScriptEntry::Repl,
            av_collect: None,
            av_unsupported: None,
            writable_roots_canon,
            live_tail_tx: None,
            interactive_job_control: false,
            host: crate::host::ShellHostImpl::new(),
            is_pipeline_last: true, // standalone commands act as pipeline-final
            structured_capture: false,
            script_args: Vec::new(), // Plan 034 Bug 2: no script args by default
            script_path: None,       // PLAN-110: no active script file by default
            script_procs: crate::script_proc::ScriptProcManager::new(),
            script_proc_scope_ids: Vec::new(),
            script_exit_hooks: Vec::new(),
            script_locks: crate::script_lock::ScriptLockManager::new(),
            script_lock_scope_ids: Vec::new(),
            render_hook: None, // Plan 037 M2.1: no structured renderer by default
            pager_hook: None,  // Plan 037 M2.2: no interactive pager by default
            output_hook: None, // Plan 040 M3: no script-output sink by default
            capture_structured_atom: false,
            last_structured_atom: std::sync::Mutex::new(None),
        };

        // PLAN-105: defer syntect grammar warmup to interactive Repl startup so
        // non-interactive `ash -c` and script runs stay fast.
        shell
    }

    /// Execute a command or AutoLang expression.
    ///
    /// After execution, `$?` is updated with the exit code
    /// (0 for success, non-zero for failure).
    pub fn execute(&mut self, input: &str) -> Result<Option<String>> {
        self.last_exit_code = 0; // reset; execute_inner may override
        self.last_denial = None; // Plan 072 M2: per-execute denial trace
        if self.capture_structured_atom {
            if let Ok(mut guard) = self.last_structured_atom.lock() {
                *guard = None;
            }
        }

        // Cleanup temp files from previous process substitution
        for path in self.temp_files_for_cleanup.drain(..) {
            let _ = std::fs::remove_file(path);
        }

        let _guard = crate::signal::CtrlCGuard::new();

        // Track special variables before execution
        let trimmed = input.trim();
        if !trimmed.is_empty() {
            self.last_command_line = Some(trimmed.to_string());
            // Parse args for $@, $#, !$ tracking
            let parts = crate::core::cmd::external::parse_command(trimmed);
            if !parts.is_empty() {
                self.last_command_args = parts[1..].to_vec();
                self.last_command_last_arg = parts.last().cloned();
            }
        }

        let result = self.execute_with_env_prefixes(input);
        if result.is_err() && self.last_exit_code == 0 {
            self.last_exit_code = 1;
        }
        if self.last_pipestatus.is_empty() {
            self.last_pipestatus = vec![self.last_exit_code];
        }
        // Fire precmd hook (after command execution, before returning)
        self.fire_hook("precmd", &[&self.last_exit_code.to_string()]);
        result
    }

    /// Plan 301 §3.4 / Plan 309 Task 1.2 — Phase 3 (execution side).
    ///
    /// Strips leading `KEY=VALUE` env prefixes from the command, then:
    /// - **Assignment-only** (`FOO=bar` with no command): sets the vars
    ///   persistently in the current shell (bash semantics).
    /// - **Prefix + command** (`FOO=bar cmd`): sets the vars in a temporary
    ///   scope, runs the command, then restores — so the change does not leak
    ///   past this command. The scope wraps `execute_inner` at its single call
    ///   site, so `pop_scope` runs on every path (ok or error).
    fn execute_with_env_prefixes(&mut self, input: &str) -> Result<Option<String>> {
        let (env_pairs, rest) = parse_env_prefixes(input.trim());

        // Assignment-only: persist, no command to run.
        if rest.is_empty() {
            for (k, v) in &env_pairs {
                self.vars.set_env(k.clone(), v.clone());
            }
            return Ok(None);
        }

        // Prefix + command: apply in a scope around execution.
        let scoped = !env_pairs.is_empty();
        if scoped {
            self.vars.push_scope();
            for (k, v) in &env_pairs {
                self.vars.set_env_scoped(k.clone(), v.clone());
            }
        }
        let result = self.execute_inner(&rest);
        if scoped {
            self.vars.pop_scope();
        }
        result
    }

    /// Get the exit code of the last executed command.
    pub fn last_exit_code(&self) -> i32 {
        self.last_exit_code
    }

    /// Get per-stage exit codes of the last pipeline (`$PIPESTATUS`).
    pub fn last_pipestatus(&self) -> &[i32] {
        &self.last_pipestatus
    }

    /// Override the Universal Variables backing file (used for isolated tests).
    pub fn set_universal_vars_path(&mut self, path: PathBuf) {
        self.universal_vars = crate::universal_vars::UniversalVars::open(path);
    }

    /// Build `ProcessEnv` from session `ShellVars` + exported universal variables.
    pub fn process_env(&self) -> ash_core::cmd::external::ProcessEnv {
        let (mut set, remove) = self.vars.env_deltas();
        for (k, v) in self.universal_vars.exported_entries() {
            if !remove.iter().any(|r| r == &k) && !set.iter().any(|(sk, _)| sk == &k) {
                set.push((k, v));
            }
        }
        ash_core::cmd::external::ProcessEnv { set, remove }
    }

    /// Plan 029 §7.2: the last executed command line (for AI context). `None`
    /// before any command has run.
    pub fn last_command_line(&self) -> Option<&str> {
        self.last_command_line.as_deref()
    }

    /// Plan 029 §7.2: the args of the last executed command (for AI context).
    pub fn last_command_args(&self) -> &[String] {
        &self.last_command_args
    }

    /// Plan 029 §7.2: user aliases (for AI context — the model learns the
    /// user's shortcuts).
    pub fn aliases(&self) -> &HashMap<String, String> {
        &self.aliases
    }

    /// PLAN-089: shared abbreviation table for inline Space expansion and highlighting.
    pub fn abbr_table(&self) -> std::sync::Arc<std::sync::RwLock<crate::abbr::AbbrTable>> {
        std::sync::Arc::clone(&self.abbreviations)
    }

    /// PLAN-103: return all variable names visible to this session
    /// (local vars + effective env vars + universal vars).
    pub fn all_variable_names(&self) -> Vec<String> {
        let mut names = std::collections::BTreeSet::new();
        for (k, _) in self.vars.list_locals() {
            names.insert(k);
        }
        for k in self.vars.effective_env().into_keys() {
            names.insert(k);
        }
        for (k, _) in self.universal_vars.list() {
            names.insert(k);
        }
        names.into_iter().collect()
    }

    /// PLAN-103: return `(name, expansion)` pairs for all abbreviations.
    pub fn abbr_entries(&self) -> Vec<(String, String)> {
        self.abbreviations
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .list()
            .into_iter()
            .map(|e| (e.name.clone(), e.expansion.clone()))
            .collect()
    }

    /// PLAN-103: return known Auto function names from the active AV session.
    pub fn auto_function_names(&self) -> Vec<String> {
        match self.script_engine {
            ScriptEngine::AutoVm => Vec::new(),
            ScriptEngine::Av => self.av_session.function_names(),
        }
    }

    /// PLAN-089 / PLAN-104: read an environment variable from the shell's view
    /// (session env vars, universal vars, then inherited process env).
    pub fn get_env_var(&self, key: &str) -> Option<String> {
        self.vars
            .get_env(key)
            .or_else(|| self.universal_vars.get(key))
    }

    /// PLAN-089: collect all built-in / registered / AutoLang builtin command names
    /// for semantic syntax highlighting.
    pub fn builtin_command_names(&self) -> std::collections::HashSet<String> {
        let mut names: std::collections::HashSet<String> = self
            .registry
            .params()
            .into_iter()
            .map(|p| p.name)
            .collect();
        for name in [
            "cd", "pwd", "echo", "help", "clear", "exit", "quit",
            "alias", "unalias", "abbr", "source", ".", "set", "export",
            "unset", "use", "jobs", "fg", "bg", "suspend", "history",
            "up", "u", "b", "pushd", "popd", "dirs", "hook", "config",
            "bind", "completions", "def", "env", "path", "with", "type",
            "which", "l", "command", "true", "false", "kill", "read",
            "time", "eval", "exec", "bridge", "z", "zi",
        ] {
            names.insert(name.to_string());
        }
        for name in auto_builtin_names() {
            names.insert(name.clone());
        }
        names
    }

    /// Plan 062 T3: public "did you mean?" oracle — frontends that run
    /// commands outside `execute()` (e.g. the GUI streaming path) use it to
    /// annotate command-not-found failures the same way the REPL does.
    pub fn suggest_command_for(&self, name: &str) -> Option<String> {
        suggest_command(self, name)
    }

    /// Plan 029 §7.2: the directory stack (pushd/popd, for AI context).
    pub fn dir_stack(&self) -> &[PathBuf] {
        &self.dir_stack
    }

    /// Plan 322: Set the locked input mode (None = auto-detect).
    pub fn set_locked_mode(&mut self, mode: Option<crate::repl_mode::InputMode>) {
        self.locked_mode = mode;
    }

    /// Plan 322: Get the locked input mode.
    pub fn locked_mode(&self) -> Option<crate::repl_mode::InputMode> {
        self.locked_mode
    }

    /// PLAN-090: attach the SQLite history store and session ID for the `history` builtin.
    pub fn set_history_store(
        &mut self,
        store: crate::history_store::HistoryStore,
        session_id: Option<i64>,
    ) {
        self.history_store = Some(store);
        self.history_session_id = session_id;
    }

    /// Plan 322 #3: Public wrapper for is_auto_expression (used by Repl to
    /// update last_auto for mode restore after AI mode).
    pub fn is_auto_expression_pub(&self, input: &str) -> bool {
        self.is_auto_expression(input)
    }

    /// Plan 008 (MS2-A): Replace the security policy (used by CLI flags).
    pub fn set_policy(&mut self, policy: ash_core::security::SecurityPolicy) {
        // PLAN-081 (R1): canonicalize writable roots once, up front, so every
        // later `resolve_path(for_write)` compares canonical-to-canonical
        // (Windows `\\?\` forms) without per-command filesystem IO.
        self.writable_roots_canon = Self::canon_writable_roots(&policy);
        self.policy = policy;
    }

    /// PLAN-081 (R1): canonicalize each writable whitelist root. A root that
    /// fails to canonicalize (missing directory) is kept verbatim — the ash
    /// binary validates roots at startup (exit 2), so this only affects
    /// library callers; a non-canonical form fails the prefix match, which
    /// fails closed.
    fn canon_writable_roots(policy: &ash_core::security::SecurityPolicy) -> Vec<PathBuf> {
        policy
            .writable_roots
            .iter()
            .map(|r| r.canonicalize().unwrap_or_else(|_| r.clone()))
            .collect()
    }

    /// Plan 034 Bug 2: Set positional args for script execution.
    /// These are accessible inside scripts via `$1`, `$2`, ..., `$@`, `$#`.
    pub fn set_script_args(&mut self, args: Vec<String>) {
        self.script_args = args;
    }

    /// PLAN-110: Positional args currently bound for script execution.
    pub fn script_args(&self) -> &[String] {
        &self.script_args
    }

    /// PLAN-110: Set the active script file path (`$0`, `argv script`).
    pub fn set_script_path(&mut self, path: Option<PathBuf>) {
        self.script_path = path;
    }

    /// PLAN-110: Active script file path, if running a script file.
    pub fn script_path(&self) -> Option<&std::path::Path> {
        self.script_path.as_deref()
    }

    /// Plan 011 (MS3-B): Set an environment variable (used by the ShellHost
    /// bridge so AutoLang `export(k, v)` reaches the shell's env scope).
    pub fn set_env_var(&mut self, key: &str, val: &str) {
        self.vars.set_env(key.to_string(), val.to_string());
    }

    /// Plan 011 (MS3-B): True if an AutoLang `exit(code)` was requested
    /// during the last script run. Callers (main.rs) check this after
    /// `execute_script_*` to propagate the exit code.
    pub fn script_exit_requested(&self) -> bool {
        self.host.exit_requested()
    }

    /// Plan 011 (MS3-B): The exit code requested by the last `exit()`.
    pub fn script_exit_code(&self) -> i32 {
        self.host.exit_code()
    }

    /// PLAN-081 T-02: true when script execution hit an error the loop
    /// swallowed (AutoLang block failure, `> cmd` failure, capture-assignment
    /// failure). main.rs checks this after `execute_script_*` and exits 1 —
    /// fixing the historic "script failed but exit 0" contract gap that made
    /// auto-ai's FailureClassifier classify failed scripts as RanOk.
    pub fn script_had_error(&self) -> bool {
        self.script_had_error
    }

    /// PLAN-082 F2 follow-up: reset per-script bookkeeping (the error latch
    /// and a pending `exit(code)` from a previous script) so REPL-driven
    /// script runs — the F2 AutoScript editor — start clean. File mode never
    /// reuses this: it exits the process per script instead.
    pub fn reset_script_state(&mut self) {
        self.script_had_error = false;
        self.host.reset_exit_state();
    }

    /// PLAN-084: select the engine for script-mode source. The default
    /// ([`ScriptEngine::AutoVm`]) is the historical path; `av` is the
    /// explicit candidate. The CLI validates the name — there is no
    /// implicit selection.
    pub fn set_script_engine(&mut self, engine: ScriptEngine) {
        self.script_engine = engine;
    }

    /// Give interactive AV runs a Ctrl-C cancellation flag.
    pub fn enable_script_interrupts(&mut self) {
        self.av_cancel = Some(Arc::new(AtomicBool::new(false)));
    }

    /// PLAN-084: the engine currently selected for script-mode source.
    pub fn script_engine(&self) -> ScriptEngine {
        self.script_engine
    }

    /// PLAN-084: append one engine-dispatch record to the file named by
    /// `ASH_ENGINE_TRACE` — the observation channel for engine attribution
    /// ("which engine ran this script, and did anything run besides it").
    /// Unset (the default) records nothing.
    pub(crate) fn trace_script_engine(
        &self,
        engine: ScriptEngine,
        entry: ScriptEntry,
        outcome: &str,
    ) {
        use std::io::Write;
        let Some(path) = std::env::var_os("ASH_ENGINE_TRACE") else {
            return;
        };
        let line = format!(
            "engine={} entry={} outcome={}\n",
            engine.as_str(),
            entry.as_str(),
            outcome
        );
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// PLAN-084: the `av` candidate refused or failed a script — report on
    /// stderr, record the dispatch, latch the script failure (the CLI exits
    /// non-zero). Nothing is retried on another engine.
    pub(crate) fn av_script_failed(&mut self, entry: ScriptEntry, code: &str, message: &str) -> RunOutcome {
        self.trace_script_engine(ScriptEngine::Av, entry, code);
        self.script_had_error = true;
        self.last_exit_code = 1;
        RunOutcome::Failed(format!("script engine 'av': {message}"))
    }

    pub(crate) fn av_script_cancelled(&mut self, entry: ScriptEntry) {
        self.trace_script_engine(ScriptEngine::Av, entry, "cancelled");
        self.last_exit_code = 130;
    }

    /// PLAN-084: the `av` candidate ran a script that called `exit(code)` —
    /// record the dispatch and latch the request through the same host flag
    /// the default engine's `exit()` sets, so the CLI exits with `code`
    /// whichever engine ran the script.
    pub(crate) fn av_script_exit(&mut self, entry: ScriptEntry, code: i32) {
        self.host.request_exit(code);
        self.last_exit_code = code;
        self.trace_script_engine(ScriptEngine::Av, entry, &format!("exit/{code}"));
    }

    /// Plan 008: Classify whether a command name will resolve to an external
    /// process (i.e. not a registry command, legacy builtin, or Auto function).
    /// Used by the security policy to decide if `--no-exec` / `--no-network`
    /// apply.
    fn classify_is_external(&self, cmd_name: &str) -> bool {
        if self.registry.get(cmd_name).is_some() {
            return false;
        }
        if crate::cmd::builtin::is_legacy_builtin(cmd_name) {
            return false;
        }
        if matches!(cmd_name, "true" | "false" | "type" | "read" | "time" | "eval" | "bridge" | "z" | "zi") {
            return false;
        }
        if self.has_auto_function(cmd_name) || self.custom_defs.contains_key(cmd_name) {
            return false;
        }
        true
    }

    /// Public wrapper around `classify_is_external` — needed by the security
    /// policy's dry-run path to decide whether a command would spawn an
    /// external process (for --no-exec / --no-network enforcement).
    pub fn classify_is_external_pub(&self, cmd_name: &str) -> bool {
        self.classify_is_external(cmd_name)
    }

    /// Internal: actual command dispatch.
    fn execute_inner(&mut self, input: &str) -> Result<Option<String>> {
        // Fire preexec hook (before command execution)
        self.fire_hook("preexec", &[input.trim()]);

        // Reap any finished background jobs and notify
        self.reap_jobs();

        // Plan 304: Process substitution — expand <(cmd) into temp file paths
        let processed = self.expand_process_substitution(input.trim());
        let trimmed = processed.trim();

        // Check for background execution suffix: `cmd &`
        if trimmed.ends_with('&') {
            // Strip the trailing `&` and any whitespace before it
            let cmd_part = trimmed.trim_end_matches('&').trim();
            if !cmd_part.is_empty() {
                return self.execute_background(cmd_part);
            }
        }

        // Handle job control builtins
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if !parts.is_empty() {
            match parts[0] {
                "jobs" => return self.cmd_jobs(),
                "fg" => return self.cmd_fg(parse_job_id_arg(parts.get(1).copied())),
                "bg" => return self.cmd_bg(parse_job_id_arg(parts.get(1).copied())),
                "disown" => return self.cmd_disown(parse_job_id_arg(parts.get(1).copied())),
                "wait" => return self.cmd_wait(parse_job_id_arg(parts.get(1).copied())),
                "suspend" => return self.cmd_suspend(parse_job_id_arg(parts.get(1).copied())),
                "overlay" => {
                    let parsed = ash_core::parser::quote::parse_args(trimmed);
                    let refs: Vec<&str> = parsed.iter().map(String::as_str).collect();
                    return self.cmd_overlay(&refs);
                }
                "env-conv" => return self.cmd_env_conv(&parts),
                "alias" => return self.cmd_alias(trimmed),
                "unalias" => return self.cmd_unalias(&parts),
                "source" | "." => return self.cmd_source(&parts),
                "pushd" => return self.cmd_pushd(&parts),
                "popd" => return self.cmd_popd(&parts),
                "dirs" => return self.cmd_dirs(&parts),
                "path"
                    if !trimmed.contains('|')
                        && matches!(
                            parts.get(1).copied(),
                            None | Some("add" | "prepend" | "append" | "remove" | "rm" | "list" | "ls" | "clear")
                        ) =>
                {
                    return self.cmd_path(&parts)
                }
                "env" | "env.path"
                    if !trimmed.contains('|')
                        && !trimmed.contains("&&")
                        && !trimmed.contains("||")
                        && !trimmed.contains('>')
                        && !trimmed.contains('<') =>
                {
                    return self.cmd_env(&parts)
                }
                "completions" => return self.cmd_completions(&parts),
                // Plan 037 M2.2: `color` moved to the ash-tui crate and is
                // registered as a `Command` via `Shell::register_commands`.
                "def" => return self.cmd_def(trimmed),
                "hook" => return self.cmd_hook(&parts),
                "abbr" => return self.cmd_abbr(&parts),
                "config" => return self.cmd_config(&parts),
                "bind" => return self.cmd_bind(&parts),
                _ => {}
            }
        }

        // PLAN-104 / PLAN-105: top-level `time <cmd...>` runs BEFORE command/var
        // substitution so `$(...)` and backticks execute exactly once inside the timer.
        // Skip when locked to AutoScript so `time = 1` routes to AutoLang.
        if !matches!(self.locked_mode, Some(crate::repl_mode::InputMode::AutoScript)) {
            if trimmed == "time" {
                let empty: Vec<String> = Vec::new();
                if !self.check_policy_and_audit(trimmed, "time", &empty, false) {
                    return Ok(None);
                }
                return self.cmd_time("");
            }
            if let Some(rest) = trimmed.strip_prefix("time") {
                if rest.starts_with(|c: char| c.is_whitespace()) {
                    let segs = parse_chain(trimmed);
                    let has_chain = segs
                        .iter()
                        .any(|s| matches!(s.op, Some(ChainOp::And | ChainOp::Or | ChainOp::Seq)));
                    if !has_chain {
                        let args_vec: Vec<String> = rest.split_whitespace().map(str::to_string).collect();
                        if !self.check_policy_and_audit(trimmed, "time", &args_vec, false) {
                            return Ok(None);
                        }
                        return self.cmd_time(rest);
                    }
                }
            }
        }

        // Plan 322: Locked mode overrides auto-detection.
        match self.locked_mode {
            Some(crate::repl_mode::InputMode::AutoScript) => {
                // Locked Auto: force everything to the Auto VM.
                return self.execute_auto(input);
            }
            Some(crate::repl_mode::InputMode::Shell) => {
                // Locked Shell: skip Auto detection, fall through to Shell path.
            }
            _ => {
                // Auto-detect mode: try Auto expression, with Shell fallback.
                if self.is_auto_expression(input) {
                    match self.execute_auto(input) {
                        Ok(result) => return Ok(result),
                        Err(auto_err) => {
                            if self.script_engine == ScriptEngine::AutoVm && !self.is_likely_genuine_auto(input) {
                                match self.execute_shell_path(input) {
                                    Ok(result) => return Ok(result),
                                    Err(_shell_err) => return Err(auto_err),
                                }
                            }
                            return Err(auto_err);
                        }
                    }
                }
            }
        }

        // Plan 302 Step 2.4: Expand command substitution ($() and backticks)
        let expanded = self.expand_command_substitution(input)?;
        // Expand variables in input
        let expanded = self.expand_variables(&expanded);
        // Plan 309 Task 2.4: Arithmetic expansion $(( ))
        let expanded = expand_arithmetic(&expanded);

        // Plan 302 Step 1.4: Expand aliases (only first word of each segment)
        let expanded = self.expand_aliases(&expanded);

        // Plan 302 Step 2.2: Expand ~ and ~/path (outside quotes)
        let expanded = self.expand_tilde(&expanded);

        // Plan 309 Task 2.4: Brace expansion {a,b,c}
        let expanded = expand_braces(&expanded);

        // Parse command chain (|, &&, ||) and group pipe segments
        let segments = parse_chain(&expanded);

        // Check if there are any &&, ||, or ; operators
        let has_logic_ops = segments
            .iter()
            .any(|s| matches!(s.op, Some(ChainOp::And | ChainOp::Or | ChainOp::Seq)));

        if has_logic_ops {
            // Execute as a chain with short-circuit evaluation / sequential `;`
            let groups = ash_core::parser::pipeline::group_pipe_stages(segments);
            return self.execute_chain_stages(&groups);
        }

        // Simple pipeline (no &&/||)
        let has_multi = segments.len() > 1;
        if has_multi {
            let mut groups = ash_core::parser::pipeline::group_pipe_stages(segments);
            if let Some((stages, _)) = groups.pop() {
                return self.execute_pipeline_stages_with_auto(&stages);
            }
        }

        self.execute_simple_command(&expanded)
    }

    /// Execute a single non-piped, non-chained command (variable/env builtins,
    /// module import, navigation, or general command dispatch).
    pub(super) fn execute_simple_command(&mut self, expanded: &str) -> Result<Option<String>> {
        let parsed = ash_core::parser::quote::parse_args(expanded);
        let parts: Vec<&str> = parsed.iter().map(String::as_str).collect();
        if let Some(&first) = parts.first() {
            #[cfg(windows)]
            if parts.len() == 1
                && is_bare_windows_drive(first).is_some()
                && !expanded.contains('>')
                && !expanded.contains('<')
            {
                self.cd(first)?;
                return Ok(None);
            }
            match first {
                "set" | "export" | "unset" => return self.execute_var_command(&parts),
                "overlay" => return self.cmd_overlay(&parts),
                "env" | "env.path" if !expanded.contains('>') && !expanded.contains('<') => {
                    return self.cmd_env(&parts);
                }
                "use" => {
                    if parts.len() < 2 {
                        miette::bail!("use: missing module name");
                    }
                    return self.import_module(parts[1]);
                }
                "up" | "u" => return self.execute_up_command(&parts),
                "b" => return self.execute_bookmark_command(&parts),
                "true" if !expanded.contains('>') && !expanded.contains('<') => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "true", &args_vec, false) {
                        return Ok(None);
                    }
                    self.last_exit_code = 0;
                    return Ok(None);
                }
                "false" if !expanded.contains('>') && !expanded.contains('<') => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "false", &args_vec, false) {
                        return Ok(None);
                    }
                    self.last_exit_code = 1;
                    return Ok(None);
                }
                "read" => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "read", &args_vec, false) {
                        return Ok(None);
                    }
                    return self.cmd_read(&parts[1..]);
                }
                "time" => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "time", &args_vec, false) {
                        return Ok(None);
                    }
                    let rest = expanded
                        .trim_start()
                        .strip_prefix("time")
                        .unwrap_or("")
                        .trim_start();
                    return self.cmd_time(rest);
                }
                "eval" => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "eval", &args_vec, false) {
                        return Ok(None);
                    }
                    return self.cmd_eval(&parts[1..]);
                }
                "exec" => {
                    let owned: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    return self.cmd_exec(&owned);
                }
                "bridge" => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "bridge", &args_vec, false) {
                        return Ok(None);
                    }
                    return self.cmd_bridge(&parts[1..]);
                }
                "z" => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "z", &args_vec, false) {
                        return Ok(None);
                    }
                    return self.cmd_z(&args_vec, false);
                }
                "zi" => {
                    let args_vec: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
                    if !self.check_policy_and_audit(expanded, "zi", &args_vec, false) {
                        return Ok(None);
                    }
                    return self.cmd_z(&args_vec, true);
                }
                _ => {}
            }
        }
        self.execute_single_command(expanded)
    }

    /// Centralized security policy check + audit logging helper.
    /// Returns `true` when execution may proceed, `false` when denied or dry-run.
    pub(super) fn check_policy_and_audit(
        &mut self,
        raw_cmd: &str,
        cmd_name: &str,
        args: &[String],
        is_external: bool,
    ) -> bool {
        match self.policy.check(cmd_name, args, is_external) {
            Ok(ash_core::security::Decision::Allow) => {
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: raw_cmd.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "allowed".into(),
                    exit_code: Some(self.last_exit_code),
                    reason: None,
                });
                true
            }
            Ok(ash_core::security::Decision::DryRun) => {
                eprintln!("[dry-run] would execute: {}", raw_cmd.trim());
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: raw_cmd.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "dry-run".into(),
                    exit_code: Some(0),
                    reason: None,
                });
                false
            }
            Err(e) => {
                if !self.suppress_denial_print {
                    eprintln!("Error: {e}");
                }
                self.last_exit_code = 1;
                self.last_denial = Some(format!("{e}"));
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: raw_cmd.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "denied".into(),
                    exit_code: Some(1),
                    reason: Some(format!("{e}")),
                });
                false
            }
        }
    }

    /// Execute a single command (built-in, Auto function, or external)
    ///
    /// Handles I/O redirection (`>`, `>>`, `<`, `2>`, `2>&1`) by stripping redirect
    /// operators from the command, executing the core command, then applying
    /// file I/O as needed.
    fn execute_single_command(&mut self, input: &str) -> Result<Option<String>> {
        use crate::cmd::{auto, builtin, external};
        use crate::parser::quote::parse_args_with_meta;

        // Plan 302 Step 1.1: Parse and strip redirections
        let (clean_input, redirect) = parse_redirect(input);

        let tokens = parse_args_with_meta(&clean_input);
        if tokens.is_empty() {
            return Ok(None);
        }
        let head_quoted = tokens[0].quoted;

        // Plan 302 Step 2.1: Expand globs in unquoted arguments (skip command name)
        let parts = if tokens.len() > 1 {
            self.expand_globs_tokens(&tokens)
        } else {
            tokens.into_iter().map(|t| t.value).collect()
        };

        // PLAN-103: Builtin escape prefix (`command <cmd>` or `^<cmd>`), unquoted only.
        let (force_external, cmd_name, args, external_input_owned) =
            extract_force_external(&parts, head_quoted, input);
        let cmd_name = cmd_name.as_str();
        let args_slice: Vec<String> = args;
        let args = args_slice.as_slice();
        let external_line = external_input_owned.as_str();

        // Plan 008 (MS2-A): centralized security policy check.
        // Decide *before* dispatch whether this command will be an external
        // process (not in registry / builtins / Auto functions), since
        // --no-exec / --no-network depend on that classification.
        let is_external = force_external || self.classify_is_external(cmd_name);

        // PLAN-084 R-78/R-79: an external command's text is parsed again by the
        // platform (quotes stripped, `^` and `%` handled), so what remains
        // after the redirects this shell opens is checked as the platform will
        // see it — a redirect or an expansion there is refused under a path
        // restriction. The redirect this shell opens is checked at its open.
        // PLAN-084 R-82: with no redirect taken over (`redirect == None`) the
        // branches below run the *original* text, so that is what is checked —
        // `parse_redirect` drops a redirect whose target is empty (`> ""..\x`)
        // from `clean_input` while the `>` stays live for the platform.
        if is_external {
            let checked = if redirect.is_some() {
                clean_input.as_str()
            } else {
                input
            };
            self.check_redirect_targets(checked)?;
        }

        let args_vec: Vec<String> = args.to_vec();
        match self.policy.check(cmd_name, &args_vec, is_external) {
            Ok(ash_core::security::Decision::Allow) => {
                // Audit: record that the command was permitted to run.
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: input.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "allowed".into(),
                    exit_code: Some(self.last_exit_code),
                    reason: None,
                });
            }
            Ok(ash_core::security::Decision::DryRun) => {
                eprintln!("[dry-run] would execute: {}", input.trim());
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: input.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "dry-run".into(),
                    exit_code: Some(0),
                    reason: None,
                });
                return Ok(None);
            }
            Err(e) => {
                // PLAN-081 T-01 (single-line denial): the agent surface
                // (execute_for_agent) re-surfaces this denial as an error, so
                // it suppresses the interactive print to avoid the historic
                // double line ("Error: security: ..." twice, once doubled).
                if !self.suppress_denial_print {
                    eprintln!("Error: {}", e);
                }
                self.last_exit_code = 1;
                self.last_denial = Some(format!("{e}")); // Plan 072 M2
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: input.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "denied".into(),
                    exit_code: Some(1),
                    reason: Some(format!("{}", e)),
                });
                return Ok(None);
            }
        }

        // If there are redirects AND it's an external command, use redirect-aware execution
        if let Some(ref redir) = redirect {
            if !force_external {
                if cmd_name == "type" {
                    let out = self.cmd_type(args)?.unwrap_or_default();
                    if redir.stdout.is_some() {
                        self.apply_output_redirect(&out, redir)?;
                        return Ok(None);
                    }
                    return Ok(Some(out));
                }
                if cmd_name == "kill" {
                    let out = self.cmd_kill(args)?;
                    if let Some(ref s) = out {
                        if redir.stdout.is_some() {
                            self.apply_output_redirect(s, redir)?;
                            return Ok(None);
                        }
                    }
                    return Ok(out);
                }
                // For registry/builtin/auto commands: execute normally, then write output to file
                self.set_pipeline_last(false); // redirect target is a file, not terminal
                if let Some(cmd) = self.registry.get(cmd_name) {
                    let signature = cmd.signature();
                    match crate::cmd::parser::parse_args(&signature, args) {
                        Ok(parsed_args) => {
                            // Auto --help generation
                            if parsed_args.help_requested {
                                return Ok(Some(signature.format_help()));
                            }
                            let atom_out = cmd.run_atom(&parsed_args, AtomPipeline::empty(), self)?;
                            let output = self.format_output(atom_out);
                            // If stdout is redirected (> file), the output goes to the
                            // file and nothing returns to the caller. But a stderr-only
                            // redirect (2>/dev/null) must NOT swallow stdout — the
                            // command's normal output should still be returned.
                            if redir.stdout.is_some() {
                                self.apply_output_redirect(&output, redir)?;
                                return Ok(None); // output went to file
                            }
                            return Ok(Some(output));
                        }
                        Err(e) => return Err(e),
                    }
                }

                if let Some(output) = builtin::execute_builtin(&clean_input, &self.current_dir)? {
                    if redir.stdout.is_some() {
                        self.apply_output_redirect(&output, redir)?;
                        return Ok(None);
                    }
                    return Ok(Some(output));
                }

                if self.has_auto_function(cmd_name) {
                    let result = auto::execute_auto_function(self, cmd_name, args, None)?;
                    if let Some(ref output) = result {
                        if redir.stdout.is_some() {
                            self.apply_output_redirect(output, redir)?;
                            return Ok(None);
                        }
                    }
                    return Ok(result);
                }
            }

            // External command with redirects
            let ext_clean = if force_external {
                strip_force_external_prefix(&clean_input)
            } else {
                clean_input.as_str()
            };
            return self.execute_external_with_redirect(ext_clean, redir);
        }

        // No redirects — normal execution path
        if !force_external {
            if cmd_name == "type" {
                return self.cmd_type(args);
            }
            if cmd_name == "kill" {
                return self.cmd_kill(args);
            }
            // Check user-defined structured `def` commands first
            if let Some(def) = self.custom_defs.get(cmd_name).cloned() {
                self.set_pipeline_last(true);
                let owned_args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
                let atom_out = self.execute_custom_def(&def, &owned_args, AtomPipeline::empty())?;
                return Ok(Some(self.format_output(atom_out)));
            }

            // Check registry first
            self.set_pipeline_last(true); // single command = pipeline final
            if let Some(cmd) = self.registry.get(cmd_name) {
                let signature = cmd.signature();
                match crate::cmd::parser::parse_args(&signature, args) {
                    Ok(parsed_args) => {
                        // Auto --help generation
                        if parsed_args.help_requested {
                            return Ok(Some(signature.format_help()));
                        }
                        let atom_out = cmd.run_atom(&parsed_args, AtomPipeline::empty(), self)?;
                        return Ok(Some(self.format_output(atom_out)));
                    }
                    Err(e) => return Err(e),
                }
            }

            // Check for built-in commands first
            if let Some(output) = builtin::execute_builtin(input, &self.current_dir)? {
                return Ok(Some(output));
            }

            // Check if it's an Auto function
            if self.has_auto_function(cmd_name) {
                return auto::execute_auto_function(self, cmd_name, args, None);
            }

            // Plan 304: Auto-load from ~/.config/ash/functions/<name>.at (Fish-style)
            if let Some(loaded) = self.try_autoload(cmd_name)? {
                // Function was loaded, now execute it
                if self.has_auto_function(cmd_name) {
                    return auto::execute_auto_function(self, cmd_name, args, None);
                }
                // The file was sourced but didn't define a matching function
                if let Some(output) = loaded {
                    return Ok(Some(output));
                }
            }

            // Plan 036: If the command looks like a script path (./script.ash,
            // ../script.ash, /abs/script.ash, or bare script.ash/.at/.as/.au),
            // auto-source it before falling through to external execution.
            // This gives bash-like `./script` behaviour for ash scripts.
            if self.try_source_script_path(cmd_name, args) {
                // Script was found and sourced; any remaining args after the
                // script path become $1, $2, ... for the sourced script.
                return Ok(Some(String::new()));
            }
        }

        // Otherwise, execute as external command. Plan 074 E2: with a tail
        // channel installed, single external commands run piped and stream
        // lines to it (frontend live preview); the policy/exit-code/
        // suggestion logic below is shared with the normal path.
        let proc_env = self.process_env();
        let result = if let Some(tx) = self.live_tail_tx.clone() {
            if self.interactive_job_control {
                match external::execute_external_tailed_suspendable_with_env(
                    external_line,
                    &self.current_dir,
                    &tx,
                    &proc_env,
                    &crate::signal::take_suspend_request,
                    &crate::signal::take_interrupt_request,
                ) {
                    external::TailedOutcome::Completed(res) => res,
                    external::TailedOutcome::Suspended(child) => {
                        let id = self.jobs.add_stopped(external_line.to_string(), child);
                        eprintln!("\n[{}]  Stopped  {}", id, external_line);
                        self.last_exit_code = 148;
                        return Ok(None);
                    }
                }
            } else {
                external::execute_external_tailed_with_env(external_line, &self.current_dir, &tx, &proc_env)
            }
        } else if self.interactive_job_control && !self.av_capture {
            let _guard = crate::signal::CtrlCGuard::new();
            match external::execute_external_foreground_with_env(
                external_line,
                &self.current_dir,
                &proc_env,
                true,
                &crate::signal::take_suspend_request,
            ) {
                Ok(external::ForegroundOutcome::Exited(0)) => Ok(None),
                Ok(external::ForegroundOutcome::Exited(code)) => {
                    Err(miette::miette!("Command failed with exit code: {}", code))
                }
                Ok(external::ForegroundOutcome::Suspended(child)) => {
                    let id = self.jobs.add_stopped(external_line.to_string(), child);
                    eprintln!("\n[{}]  Stopped  {}", id, external_line);
                    self.last_exit_code = 148;
                    return Ok(None);
                }
                Err(e) => Err(e),
            }
        } else {
            // PLAN-084 T-03: under the `av` candidate's capture a command is
            // not run again through PowerShell or CMD once it ran — a Ctrl+C
            // that ended it cancels the run, and a non-zero exit is its
            // result — so its effects never happen twice. Every other caller
            // keeps the fallback as it was.
            external::execute_external_if_with_env(external_line, &self.current_dir, false, &proc_env, &|direct| {
                !(self.av_capture
                    && (crate::signal::run_cancelled()
                        || crate::shell::reported_exit_code(&direct.to_string()).is_some()))
            })
        };
        if let Err(ref e) = result {
            self.last_exit_code = extract_exit_code(&e.to_string());
            self.last_command_missing = is_missing_program(e);
            // Plan 304 + 062 T3: fold the "did you mean?" suggestion into the
            // error text — every frontend (CLI error report, GUI failed
            // block) shows it; previously an eprintln only the terminal saw.
            if let Some(suggestion) = suggest_command(self, cmd_name) {
                return Err(miette::miette!("{e}\n  did you mean: {suggestion}?"));
            }
        }
        result
    }

    /// Write command output to a redirect target file.
    pub(super) fn apply_output_redirect(&self, output: &str, redirect: &Redirect) -> Result<()> {
        use std::fs::File;
        use std::io::Write;

        if let Some(ref path) = redirect.stdout {
            // Plan 009: resolve redirect target via sandbox/read-only policy.
            let resolved = self.resolve_path(path, true)?;
            let file = if redirect.append_stdout {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&resolved)
                    .into_diagnostic()?
            } else {
                File::create(&resolved).into_diagnostic()?
            };
            let mut writer = std::io::BufWriter::new(file);
            writer.write_all(output.as_bytes()).into_diagnostic()?;
            // Only append a newline if the output doesn't already end with one.
            // Commands like `echo` terminate their output with `\n`; the previous
            // unconditional `write_all(b"\n")` produced `hi\n\n` for `echo hi > f`,
            // diverging from bash (which writes the command's raw stdout).
            if !output.ends_with('\n') {
                writer.write_all(b"\n").into_diagnostic()?;
            }
        }

        Ok(())
    }

    /// Execute an external command with I/O redirection via std::process::Command.
    fn execute_external_with_redirect(
        &mut self,
        clean_input: &str,
        redirect: &Redirect,
    ) -> Result<Option<String>> {
        use std::fs::File;

        let parts = crate::parser::quote::parse_args(clean_input);
        if parts.is_empty() {
            return Ok(None);
        }

        let cmd_name = &parts[0];
        let args = &parts[1..];

        let mut cmd = ash_core::cmd::external::build_direct_command(
            cmd_name,
            args,
            &self.current_dir,
            &self.process_env(),
        );

        // stdin redirect: < file
        if let Some(ref path) = redirect.stdin {
            // PLAN-084 R-39: the policy applies to an external command's
            // redirect targets too — the shell opens the file, so it is the
            // same path level a builtin's redirect goes through.
            let resolved = self.resolve_path(path, false)?;
            let file = File::open(&resolved).into_diagnostic()?;
            cmd.stdin(Stdio::from(file));
        }

        // stdout redirect: > file or >> file
        let mut stdout_file: Option<File> = None;
        if let Some(ref path) = redirect.stdout {
            // PLAN-084 R-39: resolved before it is opened (see the stdin arm).
            let resolved = self.resolve_path(path, true)?;
            let file = if redirect.append_stdout {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&resolved)
                    .into_diagnostic()?
            } else {
                File::create(&resolved).into_diagnostic()?
            };
            stdout_file = Some(file.try_clone().into_diagnostic()?);
            cmd.stdout(Stdio::from(file));
        } else {
            cmd.stdout(Stdio::inherit());
        }

        // stderr redirect: 2> file, 2>> file, or 2>&1
        match &redirect.stderr {
            Some(StderrRedirect::File(path)) => {
                // PLAN-084 R-39: resolved before it is opened.
                let resolved = self.resolve_path(path, true)?;
                let file = File::create(&resolved).into_diagnostic()?;
                cmd.stderr(Stdio::from(file));
            }
            Some(StderrRedirect::Append(path)) => {
                // PLAN-084 R-39: resolved before it is opened.
                let resolved = self.resolve_path(path, true)?;
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&resolved)
                    .into_diagnostic()?;
                cmd.stderr(Stdio::from(file));
            }
            Some(StderrRedirect::ToStdout) => {
                if let Some(ref f) = stdout_file {
                    cmd.stderr(Stdio::from(f.try_clone().into_diagnostic()?));
                } else {
                    cmd.stderr(Stdio::inherit());
                }
            }
            None => {
                cmd.stderr(Stdio::inherit());
            }
        }

        // PLAN-084 R-31: the runner's typed report, so a program that does
        // not exist is told apart here as well as on the plain path.
        let status = cmd.status().map_err(crate::cmd::external::not_started)?;

        if status.success() {
            Ok(None) // output went to file
        } else {
            self.last_exit_code = status.code().unwrap_or(1);
            Err(miette::miette!(
                "Command failed with exit code: {}",
                status.code().unwrap_or(-1)
            ))
        }
    }

    /// Format an AtomPipeline for terminal display.
    ///
    /// Structured data (file lists, etc.) gets rendered as a ratatui table
    /// with borders. Everything else falls back to plain text.
    fn format_output(&self, pipeline: AtomPipeline) -> String {
        if self.capture_structured_atom {
            if let AtomPipeline::Atom(ref atom) = pipeline {
                if atom.is_structured() {
                    if let Ok(mut guard) = self.last_structured_atom.lock() {
                        *guard = Some(atom.clone());
                    }
                }
            }
        }
        // Plan 007: agent mode (--json) serializes the terminal pipeline
        // to JSON instead of the human-readable table.
        if self.json_output {
            return self.pipeline_to_json(pipeline);
        }

        // Plan 036 P1: bash-compat mode renders structured commands as
        // bash-style plain text instead of a ratatui table, for parity.
        if self.bash_compat {
            if let AtomPipeline::Atom(ref atom) = pipeline {
                if let Some(rendered) = ash_core::cmd::value_helpers::format_atom_as_bash(
                    atom.atom_type,
                    &atom.value,
                ) {
                    return rendered;
                }
            }
            // No bash-classic rendering for this atom type → plain text.
            return pipeline.into_text();
        }

        // Try structured rendering for Atom data.
        // Plan 037 M2.1: now goes through the injectable RenderHook (if set).
        // The TUI frontend injects a ratatui renderer; without a hook, structured
        // data falls through to plain text. This replaces the old
        // #[cfg(feature="frontend-tui")] direct call to frontend::renderer.
        // Plan 042 M6: also handle AtomPipeline::Code (structured code spans).
        let is_structured_pipeline = match &pipeline {
            AtomPipeline::Atom(atom) => atom.is_structured(),
            AtomPipeline::Code { .. } => true,
            _ => false,
        };
        if is_structured_pipeline {
            if let Some(rendered) = ash_core::renderer::render_pipeline_to_structured(&pipeline)
            {
                if let Some(hook) = &self.render_hook {
                    let term_width = 80; // width hint; the hook may override
                    if let Some(out) =
                        hook.render_structured(&rendered, term_width, self.ls_icons)
                    {
                        return out;
                    }
                }
            }
        }

        // Fallback: plain text
        pipeline.into_text()
    }

    /// Serialize the terminal pipeline result to JSON (Plan 007 / MS1 --json).
    ///
    /// Structured Atoms reuse the hand-written `value_to_json`; plain text is
    /// emitted as a JSON string; empty output becomes `null`.
    fn pipeline_to_json(&self, pipeline: AtomPipeline) -> String {
        use crate::cmd::commands::to_json::value_to_json;
        match pipeline {
            AtomPipeline::Atom(atom) => value_to_json(&atom.value, 0, 0),
            AtomPipeline::Text(s) => json_string_escape(&s),
            AtomPipeline::Empty => "null".to_string(),
            // Streams/external: materialize to text then JSON-encode.
            other => json_string_escape(&other.into_text()),
        }
    }

    /// Execute a command and return output formatted for an agent caller
    /// (Plan 007 / MS1). When `json_mode` is true, the terminal pipeline
    /// result is serialized to JSON instead of the human-readable table.
    /// When `bash_compat` is true (Plan 036 P1), structured commands render
    /// as bash-style plain text.
    pub fn execute_for_agent(
        &mut self,
        input: &str,
        json_mode: bool,
        bash_compat: bool,
    ) -> Result<Option<String>> {
        self.json_output = json_mode;
        self.bash_compat = bash_compat;
        // PLAN-081 T-01 (single-line denial): the denial is surfaced as this
        // function's return error — the caller (main.rs) prints it once with
        // the `Error: ` prefix. Suppress execute()'s own eprintln; the reason
        // already carries its `security:`/`sandbox:` prefix (auto-ai's
        // DENIED_MARKERS substring contract), so no second prefix is added.
        self.suppress_denial_print = true;
        let result = self.execute(input);
        self.suppress_denial_print = false;
        self.json_output = false; // always reset (interactive default)
        self.bash_compat = false;
        // Plan 072 M2 (S-5): interactive `execute` prints a policy denial and
        // returns Ok(None); the agent caller must see it as an error instead
        // of "ran fine, empty output".
        if let Some(reason) = self.last_denial.take() {
            return Err(miette::miette!("{reason}"));
        }
        result
    }

    /// Take the most recent policy-denial reason (if any) within the last
    /// `execute()` call. Plan 072 M2: used by agent bridges (`eval_auto`'s
    /// `system()`) to surface denials to the model.
    pub fn take_denial(&mut self) -> Option<String> {
        self.last_denial.take()
    }

    /// Plan 074 E2 / 077 E3: install/remove the live-output channel shared
    /// by tailed external execution AND instrumented structured commands
    /// (`emit_tail`). The frontend sets it around `execute()` so its render
    /// thread can show a dynamic tail preview while the REPL thread is
    /// blocked inside the engine.
    pub fn set_live_tail(&mut self, tx: Option<std::sync::mpsc::Sender<String>>) {
        self.live_tail_tx = tx;
    }

    /// PLAN-095: enable/disable interactive job control (`Ctrl+Z` suspension
    /// of foreground external commands). Enabled by the REPL; disabled in
    /// non-interactive/script/agent contexts.
    pub fn set_interactive_job_control(&mut self, enabled: bool) {
        self.interactive_job_control = enabled;
    }

    /// PLAN-095: execute an interactive fullscreen external command (e.g.
    /// `vim`, `less`, `ssh`) with inherited stdio and Unix `SIGTSTP`
    /// suspension support (without stealing Windows `Ctrl+Z` EOF).
    pub fn execute_interactive_external(&mut self, line: &str) -> Result<i32> {
        let proc_env = self.process_env();
        let _guard = crate::signal::CtrlCGuard::new();
        match crate::core::cmd::external::execute_external_foreground_with_env(
            line,
            &self.current_dir,
            &proc_env,
            false,
            &crate::signal::take_suspend_request,
        )? {
            crate::core::cmd::external::ForegroundOutcome::Exited(code) => {
                self.last_exit_code = code;
                Ok(code)
            }
            crate::core::cmd::external::ForegroundOutcome::Suspended(child) => {
                let id = self.jobs.add_stopped(line.to_string(), child);
                eprintln!("\n[{}]  Stopped  {}", id, line);
                self.last_exit_code = 148;
                Ok(148)
            }
        }
    }

    /// Execute a command in bash-compatible capture mode and return its
    /// stdout (Plan 036 defect-A fix).
    ///
    /// Used by the `system()` host bridge (AutoLang `system("cmd")`) so that
    /// structured commands (find/ls/wc/grep) render as bash-style plain text
    /// instead of interactive ratatui tables. This separates "programmatic
    /// capture" (machine-readable stdout for `system()` callers) from
    /// "interactive display" (`execute`). Mirrors `execute_for_agent`'s
    /// bash_compat toggling, but restores the prior state rather than forcing
    /// false, so it is safe to nest inside an already-bash_compat context
    /// (e.g. a `--bash-compat` script).
    pub fn execute_capture(&mut self, input: &str) -> Result<Option<String>> {
        let was_compat = self.bash_compat;
        self.bash_compat = true;
        // Plan 034 Bug 2: interpolate $1/$@/$#/$VAR before execution so scripts
        // can read their positional args via system("echo $1"). The general
        // execute() path does NOT interpolate (the interactive REPL handles $
        // differently), but system() is the script↔shell bridge and must
        // honor script_args like bash does.
        let interpolated = self.interpolate_auto_vars(input);
        let result = self.execute(&interpolated);
        self.bash_compat = was_compat;
        result
    }

    /// PLAN-084: capture for the `av` candidate. Same rendering and argument
    /// interpolation as [`Self::execute_capture`], but a policy denial comes
    /// back as [`AvCaptureError::Denied`] with the shell's own reason instead
    /// of being printed here and treated as empty output: on the candidate a
    /// refused command ends the script with a non-zero exit and one
    /// diagnostic line, printed by the script path (PLAN-084 V-02).
    pub(crate) fn execute_capture_for_av(
        &mut self,
        input: &str,
    ) -> Result<Option<String>, AvCaptureError> {
        let was_compat = self.bash_compat;
        self.bash_compat = true;
        self.suppress_denial_print = true;
        self.last_denial = None;
        // PLAN-084 T-03: the input-mode lock says how typed input is read. An
        // F2 session holds the AutoScript lock while its submission runs, and
        // under it every line went to the Auto VM — `system("ping -n 60
        // 127.0.0.1")` was parsed as an Auto expression. A command the script
        // hands to the shell is a command: it runs under the same detection
        // as the CLI's `system()`.
        let lock = self.locked_mode.take();
        let was_capture = self.av_capture;
        self.av_capture = true;
        self.last_command_missing = false;
        let interpolated = self.interpolate_auto_vars(input);
        let result = self.execute(&interpolated);
        self.av_capture = was_capture;
        self.locked_mode = lock;
        self.suppress_denial_print = false;
        self.bash_compat = was_compat;
        if let Some(reason) = self.last_denial.take() {
            return Err(AvCaptureError::Denied(reason));
        }
        match result {
            Err(error) => {
                // A refusal the policy raises on a path — a redirect target
                // under `--read-only`, a read or write outside `--sandbox` —
                // comes back as an error rather than through `last_denial`
                // (there is no shell-level check to record it): it is a
                // refusal all the same, and ends the script (PLAN-084 R-30).
                if is_path_refusal(&error) {
                    return Err(AvCaptureError::Denied(format!("{error}")));
                }
                // The flag is read off the final error too: a redirect, a
                // chain, a pipeline or a background job need not pass through
                // the single-command branch that sets it.
                self.last_command_missing |= is_missing_program(&error);
                Err(AvCaptureError::Failed(error))
            }
            Ok(captured) => Ok(captured),
        }
    }

    /// PLAN-084: whether the command the last [`Self::execute_capture_for_av`]
    /// ran could not run at all (the program does not exist).
    pub(crate) fn last_command_missing(&self) -> bool {
        self.last_command_missing
    }

    /// PLAN-084 R-78/R-79: the path policy for a line the *platform* shell
    /// parses — a pipeline stage, a `shell_query` line, a background line, or
    /// the remainder of an external single command after the redirects this
    /// shell opens are stripped.
    ///
    /// The platform does not parse the text ash reads: it drops quotes, `^`
    /// and percent pairs first, so a name ash resolves can be a different name
    /// where the platform opens it (twelve review rounds found one such
    /// divergence each). The check is therefore structural rather than
    /// faithful: while a path restriction covers what a line could do, a line
    /// carrying a redirect (`>`, `<`; `>&`/`<&` fd duplication excluded) or an
    /// expansion/escape character (`%`, `$`, backtick, `!`, `^`) is refused
    /// whole (`rule=platform-line`). With no restriction the platform's own
    /// behaviour is unchanged.
    fn check_redirect_targets(&self, command: &str) -> Result<()> {
        if !self.path_policy_active() {
            return Ok(());
        }
        let covers_reads =
            self.policy.sandbox_dir.is_some() || !self.policy.writable_roots.is_empty();
        if has_platform_file_syntax(command, covers_reads) {
            return Err(denied_path(
                "platform-line",
                None,
                format!(
                    "security: the platform shell would open a file on the line '{}' (a redirect or an expansion it parses, which ash does not take over here); refused under the path policy",
                    command.trim()
                ),
            ));
        }
        Ok(())
    }

    /// Whether a path restriction is in force (the two other restrictions do
    /// not change which paths a redirect may take).
    fn path_policy_active(&self) -> bool {
        self.policy.read_only
            || self.policy.sandbox_dir.is_some()
            || !self.policy.writable_roots.is_empty()
    }

    /// PLAN-087: Execute a single validated foreground command and return its
    /// structured [`crate::command_result::CommandResult`]. Never falls back to
    /// a platform shell (`cmd.exe` / PowerShell / `/bin/sh`).
    pub fn execute_command_result(
        &mut self,
        input: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> crate::command_result::CommandResult {
        use crate::cmd::{auto, builtin};
        use crate::command_result::{
            spawn_direct_and_collect, CommandOutcome, CommandResult, MAX_RESULT_BYTES,
        };

        let raw_parts = match crate::command_result::parse_single_foreground(input) {
            Ok(parts) => parts,
            Err(err_result) => return err_result,
        };
        let parts = if raw_parts.len() > 1 {
            self.expand_globs(&raw_parts)
        } else {
            raw_parts
        };
        let cmd_name = &parts[0];
        let args = &parts[1..];
        let is_external = self.classify_is_external(cmd_name);
        let args_vec: Vec<String> = args.to_vec();

        match self.policy.check(cmd_name, &args_vec, is_external) {
            Ok(ash_core::security::Decision::Allow) => {
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: input.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "allowed".into(),
                    exit_code: Some(self.last_exit_code),
                    reason: None,
                });
            }
            Ok(ash_core::security::Decision::DryRun) => {
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: input.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "dry-run".into(),
                    exit_code: Some(0),
                    reason: None,
                });
                return CommandResult::error(
                    CommandOutcome::Denied,
                    "command_result.dry_run",
                    format!("dry-run: would execute {}", input.trim()),
                );
            }
            Err(e) => {
                self.last_exit_code = 1;
                self.policy.audit(&ash_core::security::AuditRecord {
                    command: input.trim().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    decision: "denied".into(),
                    exit_code: Some(1),
                    reason: Some(format!("{e}")),
                });
                return CommandResult::error(
                    CommandOutcome::Denied,
                    "command_result.denied",
                    format!("{e}"),
                );
            }
        }

        if !is_external {
            let was_compat = self.bash_compat;
            self.bash_compat = true;
            self.set_pipeline_last(true);
            let outcome = if let Some(cmd) = self.registry.get(cmd_name) {
                let signature = cmd.signature();
                match crate::cmd::parser::parse_args(&signature, args) {
                    Ok(parsed_args) => {
                        if parsed_args.help_requested {
                            Ok(Some(signature.format_help()))
                        } else {
                            cmd.run_atom(&parsed_args, AtomPipeline::empty(), self)
                                .map(|atom_out| Some(self.format_output(atom_out)))
                        }
                    }
                    Err(e) => Err(e),
                }
            } else if let Some(output) = match builtin::execute_builtin(input.trim(), &self.current_dir) {
                Ok(o) => o,
                Err(e) => {
                    self.bash_compat = was_compat;
                    self.last_exit_code = 1;
                    return CommandResult::error(
                        CommandOutcome::Failed,
                        "command_result.builtin_failed",
                        format!("{e}"),
                    );
                }
            } {
                Ok(Some(output))
            } else if self.has_auto_function(cmd_name) {
                auto::execute_auto_function(self, cmd_name, args, None)
            } else {
                Ok(None)
            };
            self.bash_compat = was_compat;

            return match outcome {
                Ok(maybe_out) => {
                    let stdout = maybe_out.unwrap_or_default();
                    if stdout.len() > MAX_RESULT_BYTES {
                        self.last_exit_code = 1;
                        return CommandResult::error(
                            CommandOutcome::ResourceExceeded,
                            "command_result.over_budget",
                            format!("combined stdout+stderr exceeded {MAX_RESULT_BYTES} bytes"),
                        );
                    }
                    self.last_exit_code = 0;
                    CommandResult::exited(0, stdout, String::new())
                }
                Err(e) => {
                    self.last_exit_code = 1;
                    CommandResult::error(
                        CommandOutcome::Failed,
                        "command_result.builtin_failed",
                        format!("{e}"),
                    )
                }
            };
        }

        let result = spawn_direct_and_collect(cmd_name, args, &self.current_dir, cancel);
        self.last_exit_code = match result.outcome {
            CommandOutcome::Exited => result.exit_code.unwrap_or(1),
            CommandOutcome::NotFound => 127,
            CommandOutcome::Cancelled => 130,
            _ => 1,
        };
        result
    }

    /// PLAN-087: [`Self::execute_command_result`] for the AV `shell_exec` host
    /// callback (applies `$1`/`$VAR` interpolation and honors the active run's
    /// cancel flag).
    pub(crate) fn execute_command_result_for_av(
        &mut self,
        input: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> crate::command_result::CommandResult {
        let lock = self.locked_mode.take();
        let interpolated = self.interpolate_auto_vars(input);
        let result = self.execute_command_result(&interpolated, cancel);
        self.locked_mode = lock;
        result
    }

    /// PLAN-084: [`Self::execute_query`] with the denial surfacing of
    /// [`Self::execute_capture_for_av`].
    pub(crate) fn execute_query_for_av(
        &mut self,
        input: &str,
    ) -> Result<auto_val::Value, AvCaptureError> {
        self.suppress_denial_print = true;
        self.last_denial = None;
        let result = self.execute_query(input);
        self.suppress_denial_print = false;
        if let Some(reason) = self.last_denial.take() {
            return Err(AvCaptureError::Denied(reason));
        }
        result.map_err(|error| {
            if is_path_refusal(&error) {
                AvCaptureError::Denied(format!("{error}"))
            } else {
                AvCaptureError::Failed(error)
            }
        })
    }

    /// PLAN-082: Execute a `>` query pipeline and return its **final-stage
    /// structured value** — records arrive as `Value::Array` of `Value::Obj`
    /// (registry commands like `ls`/`du`), external-command output as an
    /// array of per-line strings, plain text as a single string. This is the
    /// "execute but don't render" sibling of the top-level `>` path: the
    /// value is intercepted from the pipeline core *before* `format_output`.
    pub fn execute_query(&mut self, input: &str) -> Result<auto_val::Value> {
        let interpolated = self.interpolate_auto_vars(input.trim());
        let expanded = self.expand_tilde(&interpolated);
        let segments = parse_chain(&expanded);
        if segments
            .iter()
            .any(|s| matches!(s.op, Some(ChainOp::And | ChainOp::Or)))
        {
            miette::bail!("`>` 查询暂不支持 &&/|| 逻辑链：{}", input.trim());
        }
        let commands: Vec<String> = segments.into_iter().map(|s| s.command).collect();
        if commands.is_empty() {
            return Ok(auto_val::Value::Array(auto_val::Array::new()));
        }
        let prev = self.structured_capture;
        self.structured_capture = true;
        let res = self.execute_pipeline_to_atom(&commands);
        self.structured_capture = prev;
        let pipeline = res?.unwrap_or_else(AtomPipeline::empty);
        Ok(pipeline.into_dsl_input())
    }

    /// PLAN-082: host-bridge arm of the bare `> cmd` form (`shell_run`).
    /// Interpolates script args, executes through the normal shell path, and
    /// routes output through the same print path as top-level `>` lines —
    /// in-body commands print instead of silently dropping. Latches script
    /// errors like the other script-line paths.
    pub(crate) fn execute_host_run(&mut self, cmd: &str) {
        let interpolated = self.interpolate_auto_vars(cmd);
        match self.execute(&interpolated) {
            Ok(Some(output)) => self.print_or_emit(&output),
            Ok(None) => {}
            Err(e) => {
                eprintln!("Error: {}", e);
                self.script_had_error = true;
            }
        }
    }

    /// Enable/disable JSON output for non-interactive script execution
    /// (Plan 007: `ash -s --json` / `ash script.ash --json`). Each command's
    /// output is serialized to a JSON line (NDJSON), since format_output
    /// honors `self.json_output`.
    pub fn set_json_output(&mut self, on: bool) {
        self.json_output = on;
    }

    /// Plan 036 P1: enable/disable bash-compatible plain-text output for
    /// structured commands (ls/grep/wc/ps). When on, format_output renders
    /// these as bash-style text instead of a ratatui table.
    pub fn set_bash_compat(&mut self, on: bool) {
        self.bash_compat = on;
    }

    /// Plan 037 M2.1: inject a structured-output renderer. The TUI frontend
    /// calls this to give Shell a ratatui-based `RenderHook`; without it,
    /// structured data renders as plain text.
    pub fn set_render_hook(&mut self, hook: Box<dyn RenderHook>) {
        self.render_hook = Some(hook);
    }

    /// Plan 037 M2.2: register terminal-dependent commands (`less`/`more`/
    /// `color`) that live in the `ash-tui` crate. The composition root (the
    /// `ash` binary) calls this after `Shell::new()` so the pure-logic
    /// `auto-shell` crate stays free of terminal dependencies while still
    /// allowing those commands to participate in dispatch.
    pub fn register_commands(&mut self, commands: Vec<Box<dyn crate::cmd::Command>>) {
        for cmd in commands {
            self.registry.register(cmd);
        }
    }

    /// Plan 037 M2.2: inject an interactive pager. The TUI frontend calls
    /// this to give Shell a crossterm-based `PagerHook`; without it,
    /// `show --pager` falls through to streamed highlighting.
    pub fn set_pager_hook(&mut self, hook: Box<dyn PagerHook>) {
        self.pager_hook = Some(hook);
    }

    /// Plan 040 M3: inject a sink for script command output. The GUI worker
    /// calls this so a SmartCommand body's per-command output reaches the
    /// frontend (as `command-output` events) instead of the worker's stdout.
    pub fn set_output_hook(&mut self, hook: Box<dyn OutputHook>) {
        self.output_hook = Some(hook);
    }

    /// PLAN-097: enable/disable capturing the final structured `Atom` for
    /// `AgentSession` Envelope v2 responses.
    pub fn set_capture_structured_atom(&mut self, enabled: bool) {
        self.capture_structured_atom = enabled;
        if !enabled {
            if let Ok(mut guard) = self.last_structured_atom.lock() {
                *guard = None;
            }
        }
    }

    /// PLAN-097: take and clear the last captured structured `Atom`.
    pub fn take_last_structured_atom(&self) -> Option<ash_core::pipeline::Atom> {
        self.last_structured_atom
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    /// Plan 040 M3: route command output to the injected `OutputHook` if set,
    /// otherwise print to stdout via [`print_command_output`]. Used by the
    /// script execution path (`execute_script_content`) for each `> cmd` line.
    fn print_or_emit(&self, output: &str) {
        if let Some(hook) = &self.output_hook {
            hook.emit(output);
        } else {
            print_command_output(output);
        }
    }

    /// PLAN-112: whether an embedder attached an `OutputHook` (buffered delivery).
    pub(crate) fn has_output_hook(&self) -> bool {
        self.output_hook.is_some()
    }

    /// Route captured AV console bytes to the injected `OutputHook` when set
    /// (so GUI frontends receive `CommandOutput` / `Text` instead of losing it
    /// to process stdout/stderr), otherwise write directly to stdout/stderr.
    pub(crate) fn emit_av_console(&self, stdout: &[u8], stderr: &[u8]) {
        if let Some(hook) = &self.output_hook {
            if !stdout.is_empty() {
                hook.emit(&ash_core::cmd::encoding::decode_external_bytes(stdout));
            }
            if !stderr.is_empty() {
                hook.emit(&ash_core::cmd::encoding::decode_external_bytes(stderr));
            }
        } else {
            crate::script_engine_av::write_console(stdout, stderr);
        }
    }

    /// Whether the currently-executing command is the final (or only) one in
    /// its pipeline. Commands like `show` use this to decide between streaming
    /// directly to stdout vs returning data through the pipeline.
    pub fn is_pipeline_last(&self) -> bool {
        self.is_pipeline_last
    }

    pub(crate) fn set_pipeline_last(&mut self, v: bool) {
        self.is_pipeline_last = v;
    }

    /// Execute a command chain with short-circuit `&&` / `||` evaluation.
    pub fn execute_script_file(&mut self, path: &std::path::Path) -> Result<()> {
        let content = std::fs::read_to_string(path)
            .into_diagnostic()
            .map_err(|e| miette::miette!("ash: {}: {}", path.display(), e))?;

        self.with_script_scope(Some(path), |shell| {
            shell.execute_script_content_as(&content, ScriptEntry::File)
        })
    }

    /// PLAN-110 / PLAN-111: Establish an isolated script scope carrying
    /// optional script identity (`$0`, `ASH_SCRIPT_PATH`, `ASH_SCRIPT_DIR`),
    /// `trap-exit` cleanup hooks, and tracked `proc` child handles. On exit
    /// (ok, error, `exit(code)`, or cancelled), hooks run in LIFO order,
    /// still-running scoped children are killed and reaped, and the script's
    /// exit status and error latch are preserved.
    pub(super) fn with_script_scope<T>(
        &mut self,
        path: Option<&std::path::Path>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved_identity = path.map(|p| {
            let resolved_path = normalize_script_path(p, &self.current_dir);
            let resolved_dir = resolved_path
                .parent()
                .map(|d| d.to_path_buf())
                .unwrap_or_else(|| self.current_dir.clone());
            let prev_script_path = self.script_path.replace(resolved_path.clone());
            let prev_local_path = self.vars.get_local("ASH_SCRIPT_PATH").cloned();
            let prev_local_dir = self.vars.get_local("ASH_SCRIPT_DIR").cloned();
            self.vars.set_local(
                "ASH_SCRIPT_PATH".to_string(),
                resolved_path.to_string_lossy().to_string(),
            );
            self.vars.set_local(
                "ASH_SCRIPT_DIR".to_string(),
                resolved_dir.to_string_lossy().to_string(),
            );
            (prev_script_path, prev_local_path, prev_local_dir)
        });

        let prev_hooks = std::mem::take(&mut self.script_exit_hooks);
        let prev_proc_ids = std::mem::take(&mut self.script_proc_scope_ids);
        let prev_lock_ids = std::mem::take(&mut self.script_lock_scope_ids);

        let res = f(self);

        // Snapshot exit/error state before running teardown hooks so `exit(code)`
        // and script failure flags are preserved.
        let saved_exit_req = self.host.exit_requested();
        let saved_exit_code = self.host.exit_code();
        let saved_script_had_error = self.script_had_error;
        let saved_last_exit_code = self.last_exit_code;

        let hooks = std::mem::take(&mut self.script_exit_hooks);
        let mut scope_proc_ids = std::mem::take(&mut self.script_proc_scope_ids);
        let mut scope_lock_ids = std::mem::take(&mut self.script_lock_scope_ids);

        for hook in hooks.into_iter().rev() {
            if let Err(e) = self.execute(&hook) {
                eprintln!("ash: trap-exit warning: {e}");
            }
            // Reap any child spawned by the hook itself inside this teardown frame.
            scope_proc_ids.extend(self.script_proc_scope_ids.drain(..));
            scope_lock_ids.extend(self.script_lock_scope_ids.drain(..));
            self.script_exit_hooks.clear();
        }
        self.script_procs.kill_ids(&scope_proc_ids);
        // Release locks AFTER trap-exit hooks so cleanup runs while locks remain held.
        self.script_locks.release_ids(&scope_lock_ids);

        self.script_exit_hooks = prev_hooks;
        self.script_proc_scope_ids = prev_proc_ids;
        self.script_lock_scope_ids = prev_lock_ids;

        if saved_exit_req {
            self.host.request_exit(saved_exit_code);
        } else {
            self.host.reset_exit_state();
        }
        self.script_had_error = saved_script_had_error;
        self.last_exit_code = saved_last_exit_code;

        if let Some((prev_script_path, prev_local_path, prev_local_dir)) = saved_identity {
            self.script_path = prev_script_path;
            match prev_local_path {
                Some(v) => self.vars.set_local("ASH_SCRIPT_PATH".to_string(), v),
                None => self.vars.unset_local("ASH_SCRIPT_PATH"),
            }
            match prev_local_dir {
                Some(v) => self.vars.set_local("ASH_SCRIPT_DIR".to_string(), v),
                None => self.vars.unset_local("ASH_SCRIPT_DIR"),
            }
        }

        res
    }

    /// Execute script content on the selected engine (PLAN-084), attributed
    /// to the interactive entry. `ash -s` names its entry explicitly through
    /// [`Self::execute_script_content_as`].
    pub fn execute_script_content(&mut self, content: &str) -> Result<()> {
        self.execute_script_content_as(content, ScriptEntry::Repl)
    }

    /// Execute script content with `>` shell syntax and heredoc support on
    /// the engine selected by [`Self::set_script_engine`]. The default
    /// (`autovm`) is the historical path, unchanged; `av` is PLAN-084's
    /// explicit candidate.
    pub fn execute_script_content_as(&mut self, content: &str, entry: ScriptEntry) -> Result<()> {
        let run = |shell: &mut Self| match shell.script_engine {
            ScriptEngine::AutoVm => {
                shell.script_entry = entry;
                shell.execute_script_content_autovm(content)
            }
            ScriptEngine::Av => {
                if let RunOutcome::Failed(message) = shell.run_av_submission(content, entry, false).0 {
                    eprintln!("Error: {message}");
                }
                Ok(())
            }
        };
        if entry == ScriptEntry::Stdin {
            self.with_script_scope(None, run)
        } else {
            run(self)
        }
    }

    /// Execute script content on the selected engine and return an `Err`
    /// whenever the script fails, exits non-zero, or is cancelled.
    pub fn execute_script_content_checked(
        &mut self,
        content: &str,
        entry: ScriptEntry,
    ) -> Result<()> {
        match self.script_engine {
            ScriptEngine::AutoVm => {
                self.script_entry = entry;
                self.execute_script_content_autovm(content)?;
                if self.script_had_error {
                    let code = if self.last_exit_code != 0 {
                        self.last_exit_code
                    } else {
                        1
                    };
                    return Err(miette::miette!("script exited with status {code}"));
                }
                Ok(())
            }
            ScriptEngine::Av => match self.run_av_submission(content, entry, false).0 {
                RunOutcome::Success | RunOutcome::Exit(0) => Ok(()),
                RunOutcome::Exit(code) => Err(miette::miette!("script exited with status {code}")),
                RunOutcome::Cancelled => Err(miette::miette!("script cancelled")),
                RunOutcome::Failed(message) => Err(miette::miette!("{message}")),
            },
        }
    }

    /// PLAN-088: Close the Shell's AV session, releasing all cached prepared
    /// scripts and refusing subsequent AV submissions.
    pub fn close_av_session(&mut self) {
        let sid = self.av_session.session_id();
        let ep = self.av_session.schema_epoch();
        Rc::make_mut(&mut self.av_session).close();
        self.av_prepared_cache.clear();
        crate::script_engine_av::record_reuse_trace(sid, ep, "close", 0, 0);
    }

    /// PLAN-088: Current number of cached prepared scripts in this Shell.
    pub fn av_prepared_cache_len(&self) -> usize {
        self.av_prepared_cache.len()
    }

    /// Run an editor submission using the same AV session as the prompt.
    pub fn execute_av_editor(&mut self, content: &str) -> RunOutcome {
        self.run_av_submission(content, ScriptEntry::Repl, false).0
    }

    fn run_av_submission(
        &mut self,
        content: &str,
        entry: ScriptEntry,
        capture_result: bool,
    ) -> (RunOutcome, Option<String>) {
        if self.av_session.is_closed() {
            let outcome = self.av_script_failed(
                entry,
                "ace.shell/session-closed",
                "denied `ace.shell/session-closed`: AV session has been closed",
            );
            return (outcome, None);
        }
        // The running submission holds the only extra reference. A callback
        // may inspect the committed state, but cannot start a nested run.
        if Rc::strong_count(&self.av_session) > 1 {
            let outcome = self.av_script_failed(
                entry,
                "denied/host.reentry",
                "denied `host.reentry`: reentrant shell host call: a script run started from inside a shell host callback is refused",
            );
            return (outcome, None);
        }
        self.reset_script_state();
        if crate::script_session::is_blank_or_comments(content) {
            self.trace_script_engine(ScriptEngine::Av, entry, "empty");
            return (RunOutcome::Success, None);
        }

        let session = Rc::clone(&self.av_session);
        let original = match self.prepare_av_source(&session.program(content), entry) {
            Ok(source) => source,
            Err(outcome) => return (outcome, None),
        };
        let captured = if capture_result {
            if let Some(expression) = crate::script_session::capture_tail_expression(content) {
                match self.prepare_av_source(&session.program(&expression), entry) {
                    Ok(source) => Some(source),
                    Err(outcome) => return (outcome, None),
                }
            } else {
                None
            }
        } else {
            None
        };
        let mut staged = session.stage();
        let cancel = self.av_cancel.clone();
        let guard = cancel.as_deref().map(|flag| {
            flag.store(false, std::sync::atomic::Ordering::SeqCst);
            crate::signal::AvRunGuard::new(flag)
        });
        let outcome = crate::script_engine_av::run_with(
            self,
            captured.as_deref().unwrap_or(&original),
            entry,
            crate::script_engine_av::RunOptions {
                cancel: guard.as_ref().map(|guard| guard.flag()),
                carry: Some(&mut staged),
                lines: session.lines(content),
                user_lines: content.lines().count(),
                unit_program: captured.as_ref().map(|_| original.as_str()),
                scope: Some((session.session_id(), session.schema_epoch())),
            },
        );
        let mut staged = AvSession::into_staged(staged);
        let result = captured.and_then(|_| staged.remove(crate::script_session::EVAL_RESULT_KEY));
        drop(session);
        if outcome == RunOutcome::Success && !self.script_had_error {
            Rc::make_mut(&mut self.av_session).commit(staged, content);
        }
        (outcome, result.and_then(|value| value.shell_text()))
    }

    fn prepare_av_source(
        &mut self,
        content: &str,
        entry: ScriptEntry,
    ) -> std::result::Result<String, RunOutcome> {
        self.av_unsupported = None;
        self.av_collect = Some(String::new());
        let prepared = self.execute_script_content_autovm(content);
        let mut program = self.av_collect.take().unwrap_or_default();
        let unsupported = self.av_unsupported.take();
        if let Err(error) = prepared {
            return Err(self.av_script_failed(entry, "preprocess/error", &error.to_string()));
        }
        if let Some(what) = unsupported {
            return Err(self.av_script_failed(
                entry,
                "unsupported/heredoc",
                &format!(
                    "heredoc command line {what} has no ordering-preserving form on this path (one program per script); use a `> cmd` line instead"
                ),
            ));
        }
        // AV synthesizes its script entry from top-level statements. A file
        // containing only declarations still needs an entry to validate it.
        if crate::script_session::declarations_only(&program) {
            program.push_str("\n0\n");
        }
        Ok(program)
    }

    /// The historical path: Auto blocks flushed to the persistent AutoVM
    /// session as the preprocessing pass reaches them.
    ///
    /// Pre-processes lines into categories:
    /// 1. **Auto blocks** (non-`>` lines) — accumulated and sent to the VM as
    ///    a single block so multi-line constructs (`fn`, `for`, `if`) work.
    /// 2. **Shell lines** (`>` prefix) — interpolated and executed one-by-one.
    /// 3. **Here documents** (`<<MARKER`) — collect lines until marker, feed as stdin.
    ///
    /// PLAN-084: the `av` candidate reuses this pass unchanged in collect
    /// mode — see [`Self::flush_auto_block`] and [`Self::prepare_av_source`].
    fn execute_script_content_autovm(&mut self, content: &str) -> Result<()> {
        let mut auto_block = String::new();
        let mut lines = content.lines().peekable();
        // Plan 034 Bug 3 lineage: brace depth tracks fn/if/for bodies so `>`
        // forms inside bodies are rewritten into the AutoLang block instead
        // of flushing it. PLAN-082: depth is counted from the *rewritten*
        // lines (same braces as their originals).
        let mut brace_depth: i32 = 0;

        while let Some(line) = lines.next() {
            let trimmed = line.trim();

            // Plan 011 (MS3-B): honor a pending `exit(code)` from AutoLang.
            if self.host.exit_requested() {
                break;
            }

            // Skip empty lines
            if trimmed.is_empty() {
                if !auto_block.is_empty() || self.av_collect.is_some() {
                    auto_block.push('\n');
                }
                continue;
            }

            // Skip comments (both // and #)
            if trimmed.starts_with('#') || trimmed.starts_with("//") {
                if !auto_block.is_empty() || self.av_collect.is_some() {
                    auto_block.push('\n');
                }
                continue;
            }

            // ── PLAN-082: the `>` forms ─────────────────────────────────
            // Five shapes, all rewritten into AutoLang lines that go through
            // the shell_query / shell_run natives (VM-side host bridge):
            //   1. `for pat in > cmd {`        → `for pat in shell_query(...) {`
            //   2. `var/let x = > cmd`         → `var x = shell_query(...)`
            //   3. bare `> cmd` (any depth)    → `shell_run(...)` — prints
            //      through the shell path (in-body commands no longer
            //      silently drop; top-level no longer flushes the block —
            //      ordering is preserved inside one VM program)
            //   4. `$rec.field` interpolation inside any cmd text
            //   5. `> { A; B; C }` blocks — statement position runs every
            //      segment; capture positions (var/for) run the earlier
            //      segments and take the LAST segment's records.

            // Forms 1+5(for): `for pat in > <cmd|block> {`
            if trimmed.starts_with("for ") {
                if let Some((pat, cmd)) = Self::parse_for_in_gt(trimmed) {
                    let emitted = if cmd.starts_with('{') {
                        // Block in for-capture position: prior segments run,
                        // the last one is the record query. The loop body's
                        // `{` may follow the closing `}` on the same line
                        // (consumed here) or on the next line (left to the
                        // normal accumulate path).
                        let (segs, tail) = Self::collect_gt_block(&cmd[1..], &mut lines);
                        for seg in segs.iter().take(segs.len().saturating_sub(1)) {
                            auto_block.push_str(&format!(
                                "{}\n",
                                self.rewrite_shell_statement(seg, brace_depth)
                            ));
                        }
                        let last = segs.last().cloned().unwrap_or_default();
                        let query =
                            Self::rewrite_shell_cmd_to_bridge(&last, "shell_query");
                        if tail.starts_with('{') {
                            format!("for {} in {} {{\n", pat, query)
                        } else {
                            if !tail.is_empty() {
                                eprintln!(
                                    "ash: warning: `> {{` 块后多余文本被忽略：{}",
                                    tail
                                );
                            }
                            format!("for {} in {}\n", pat, query)
                        }
                    } else {
                        let query = Self::rewrite_shell_cmd_to_bridge(&cmd, "shell_query");
                        format!("for {} in {} {{\n", pat, query)
                    };
                    brace_depth += Self::count_net_braces(&emitted);
                    auto_block.push_str(&emitted);
                    continue;
                }
            }

            // Form 2+5(var): `var/let x = > <cmd|block>`
            if let Some((keyword, var_name, cmd)) = Self::parse_capture_parts(trimmed) {
                let emitted = if cmd.starts_with('{') {
                    let (segs, tail) = Self::collect_gt_block(&cmd[1..], &mut lines);
                    if !tail.is_empty() {
                        eprintln!("ash: warning: `> {{` 块后多余文本被忽略：{}", tail);
                    }
                    let mut out = String::new();
                    for seg in segs.iter().take(segs.len().saturating_sub(1)) {
                        out.push_str(&format!(
                            "{}\n",
                            self.rewrite_shell_statement(seg, brace_depth)
                        ));
                    }
                    let last = segs.last().cloned().unwrap_or_default();
                    out.push_str(&format!(
                        "{} {} = {}\n",
                        keyword,
                        var_name,
                        Self::rewrite_shell_cmd_to_bridge(&last, "shell_query")
                    ));
                    out
                } else {
                    format!(
                        "{} {} = {}\n",
                        keyword,
                        var_name,
                        Self::rewrite_shell_cmd_to_bridge(&cmd, "shell_query")
                    )
                };
                brace_depth += Self::count_net_braces(&emitted);
                auto_block.push_str(&emitted);
                continue;
            }

            // Forms 3+5(statement): bare `> cmd` / `> { A; B; C }`
            if let Some(after_gt) = trimmed.strip_prefix('>') {
                let after_gt = after_gt.trim_start();
                let emitted = if after_gt.starts_with('{') {
                    let (segs, tail) = Self::collect_gt_block(&after_gt[1..], &mut lines);
                    if !tail.is_empty() {
                        eprintln!("ash: warning: `> {{` 块后多余文本被忽略：{}", tail);
                    }
                    let mut out = String::new();
                    for seg in &segs {
                        out.push_str(&format!(
                            "{}\n",
                            self.rewrite_shell_statement(seg, brace_depth)
                        ));
                    }
                    out
                } else {
                    let cmd = after_gt.trim();
                    if cmd.is_empty() {
                        continue;
                    }
                    format!(
                        "{}\n",
                        self.rewrite_shell_statement(cmd, brace_depth)
                    )
                };
                brace_depth += Self::count_net_braces(&emitted);
                auto_block.push_str(&emitted);
                continue;
            }

            // ── PLAN-111: Multi-line `"""` raw block strings ────────────
            // Fold standalone `"""` ... `"""` blocks into escaped single-line
            // string literals followed by matching blank lines so downstream
            // AV diagnostic line numbers stay 1:1 with the source file.
            if let Some(prefix) = strip_opening_triple_quote(line) {
                let mut raw_lines: Vec<&str> = Vec::new();
                let mut closing_suffix: Option<String> = None;
                let mut consumed_lines: usize = 0;
                while let Some(body_line) = lines.next() {
                    consumed_lines += 1;
                    let body_trimmed = body_line.trim();
                    if let Some(rest) = body_trimmed.strip_prefix("\"\"\"") {
                        closing_suffix = Some(rest.to_string());
                        break;
                    }
                    raw_lines.push(body_line);
                }
                let Some(suffix) = closing_suffix else {
                    miette::bail!("unterminated multi-line `\"\"\"` string literal");
                };
                brace_depth += Self::count_net_braces(prefix);
                brace_depth += Self::count_net_braces(&suffix);
                if brace_depth < 0 {
                    brace_depth = 0;
                }
                let raw_body = raw_lines.join("\n");
                let escaped = escape_triple_quote_body(&raw_body);
                auto_block.push_str(prefix);
                auto_block.push('"');
                auto_block.push_str(&escaped);
                auto_block.push('"');
                auto_block.push_str(&suffix);
                auto_block.push('\n');
                for _ in 0..consumed_lines {
                    auto_block.push('\n');
                }
                continue;
            }

            // ── Regular Auto line ────────────────────────────────────────
            // Plan 034 Bug 3: Track brace depth (rough heuristic — string
            // literals with braces are rare in scripts).
            brace_depth += Self::count_net_braces(trimmed);
            if brace_depth < 0 {
                brace_depth = 0;
            }

            // ── Plan 304: Heredoc detection in shell/command lines ──
            // Lines containing <<MARKER (but not in Auto code) are shell heredocs.
            // Pattern: `command <<MARKER` or `command << MARKER` or `command <<-MARKER`
            if let Some(heredoc) = Self::parse_heredoc_start(trimmed) {
                if self.av_collect.is_some() {
                    // PLAN-084: the `av` candidate runs ONE program per
                    // script, so a command that must execute at this point
                    // of the pass cannot keep its output order. Refuse it
                    // by name below instead of silently reordering; nothing
                    // executes while collecting.
                    self.av_unsupported
                        .get_or_insert_with(|| format!("`{}`", heredoc.command));
                    continue;
                }
                self.flush_auto_block(&mut auto_block)?;

                // Collect heredoc body lines until the marker
                let mut body = String::new();
                let mut found_end = false;
                while let Some(body_line) = lines.next() {
                    let body_trimmed = if heredoc.strip_tabs {
                        body_line.trim_start_matches('\t')
                    } else {
                        body_line
                    };
                    if body_trimmed.trim() == heredoc.marker {
                        found_end = true;
                        break;
                    }
                    body.push_str(body_line);
                    body.push('\n');
                }
                if !found_end {
                    eprintln!("ash: warning: heredoc delimited by end-of-file (wanted '{}')", heredoc.marker);
                }

                // Execute the command with heredoc body as stdin
                let mut cmd = heredoc.command.clone();
                if heredoc.expand_vars {
                    cmd = self.interpolate_auto_vars(&cmd);
                    // Also expand vars in heredoc body
                    let expanded_body = self.interpolate_auto_vars(&body);
                    self.execute_with_stdin(&cmd, &expanded_body)?;
                } else {
                    self.execute_with_stdin(&cmd, &body)?;
                }
                continue;
            }

            // Regular Auto line: accumulate
            auto_block.push_str(line);
            auto_block.push('\n');
        }

        self.flush_auto_block(&mut auto_block)?;

        Ok(())
    }

    /// Parse a heredoc start: `command <<MARKER` or `command << MARKER` or `command <<-MARKER`
    ///
    /// Returns a `HeredocInfo` if the line contains a heredoc, or `None`.
    fn parse_heredoc_start(line: &str) -> Option<HeredocInfo> {
        // Find << that is NOT inside quotes
        let mut in_single = false;
        let mut in_double = false;
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;

        while i < chars.len() {
            match chars[i] {
                '\'' if !in_double => in_single = !in_single,
                '"' if !in_single => in_double = !in_double,
                '<' if !in_single && !in_double && i + 1 < chars.len() && chars[i + 1] == '<' => {
                    // Found << — extract the rest
                    let strip_tabs = i + 2 < chars.len() && chars[i + 2] == '-';
                    let start = if strip_tabs { i + 3 } else { i + 2 };

                    // Skip whitespace
                    let mut j = start;
                    while j < chars.len() && chars[j] == ' ' { j += 1; }

                    // Read marker
                    let mut marker = String::new();
                    while j < chars.len() && !chars[j].is_whitespace() {
                        marker.push(chars[j]);
                        j += 1;
                    }

                    if marker.is_empty() {
                        return None; // << without a marker is invalid
                    }

                    // Check for quoted marker (no expansion)
                    let expand_vars = !marker.starts_with('\'') && !marker.starts_with('"');
                    // Strip quotes from marker
                    let clean_marker = marker.trim_matches('\'').trim_matches('"').to_string();

                    // Command is everything before <<
                    let command = line[..i].trim().to_string();
                    if command.is_empty() {
                        return None;
                    }

                    return Some(HeredocInfo {
                        command,
                        marker: clean_marker,
                        strip_tabs,
                        expand_vars,
                    });
                }
                _ => {}
            }
            i += 1;
        }
        None
    }

    /// Execute a command with the given string piped to stdin.
    fn execute_with_stdin(&mut self, command: &str, stdin_data: &str) -> Result<Option<String>> {
        use std::process::{Command, Stdio};
        use std::io::Write;

        let parts = crate::parser::quote::parse_args(command);
        if parts.is_empty() {
            return Ok(None);
        }

        // Check builtins first — for heredoc, feed stdin_data as pipeline input
        if let Some(output) = crate::cmd::builtin::execute_builtin_with_input(
            command, &self.current_dir, Some(stdin_data))?
        {
            print_command_output(&output);
            return Ok(None);
        }

        // External command: pipe stdin_data
        let mut cmd = Command::new(&parts[0]);
        cmd.args(&parts[1..])
            .current_dir(&self.current_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        self.process_env().apply_to(&mut cmd);

        let mut child = cmd.spawn().into_diagnostic()?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(stdin_data.as_bytes());
        }

        let status = child.wait().into_diagnostic()?;
        if !status.success() {
            self.last_exit_code = status.code().unwrap_or(1);
        }

        Ok(None)
    }

    /// Flush accumulated Auto code block to the VM.
    fn flush_auto_block(&mut self, block: &mut String) -> Result<()> {
        if block.trim().is_empty() {
            return Ok(());
        }
        if std::env::var("ASH_DUMP_BLOCK").is_ok() {
            eprintln!("--- auto_block ---\n{}------------------", block);
        }
        if let Some(collected) = self.av_collect.as_mut() {
            // PLAN-084 collect mode: the `av` candidate runs the whole
            // script as one program once the pass is done.
            collected.push_str(block);
            block.clear();
            return Ok(());
        }
        // Plan 011 (MS3-B): session_run brackets the call with begin/end_run
        // so AutoLang natives (system/exit/export) can call back into Shell.
        let result = self.session_run(block);
        // PLAN-084: one dispatch record per AutoVM block (engine attribution).
        let outcome = if result.is_err() { "error" } else { "ok" };
        let entry = self.script_entry;
        if let Err(e) = result {
            eprintln!("Error: {}", e);
            // PLAN-081 T-02: latch the failure (historic bug: swallowed here,
            // so a script with a runtime error like an undefined function
            // exited 0 and agents classified it as success).
            self.script_had_error = true;
            self.last_exit_code = 1;
        }
        self.trace_script_engine(ScriptEngine::AutoVm, entry, outcome);
        block.clear();
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Plan 303 Step 5: Assignment capture (let x = > cmd)
    // -----------------------------------------------------------------------

    /// Parse a capture-assignment line (`var x = > cmd` / `let x = > cmd`)
    /// into its parts: (keyword, var_name, raw_command). PLAN-082: the
    /// command is rewritten into a `shell_query(...)` expression by the
    /// caller (top level and fn/if/for bodies share the one path — the old
    /// parse-time execute-and-embed-text route was removed with
    /// `try_capture_assignment`).
    fn parse_capture_parts(line: &str) -> Option<(&'static str, String, String)> {
        let (keyword, rest) = if let Some(r) = line.strip_prefix("let ") {
            ("let", r)
        } else if let Some(r) = line.strip_prefix("var ") {
            ("var", r)
        } else {
            return None;
        };
        // Find '=' followed (after spaces) by '>'.
        let bytes = rest.as_bytes();
        let mut eq_pos = None;
        let mut gt_pos = None;
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'=' && eq_pos.is_none() {
                eq_pos = Some(i);
                i += 1;
                while i < bytes.len() && bytes[i] == b' ' { i += 1; }
                if i < bytes.len() && bytes[i] == b'>' {
                    gt_pos = Some(i);
                    break;
                }
                eq_pos = None;
            }
            i += 1;
        }
        let eq_pos = eq_pos?;
        let gt_pos = gt_pos?;
        let var_name = rest[..eq_pos].trim();
        if var_name.is_empty() || var_name.chars().next()?.is_ascii_digit() {
            return None;
        }
        let cmd = rest[gt_pos + 1..].trim();
        if cmd.is_empty() {
            return None;
        }
        Some((keyword, var_name.to_string(), cmd.to_string()))
    }

    /// PLAN-082: net `{`/`}` balance of a line (Plan 034 Bug 3 heuristic —
    /// string literals with braces are rare in scripts).
    fn count_net_braces(s: &str) -> i32 {
        s.matches('{').count() as i32 - s.matches('}').count() as i32
    }

    /// PLAN-082: parse a `for <pat> in > <cmd> {` line. `<pat>` may itself
    /// contain spaces (`for (k, v) in > ...`); `<cmd>` runs to the loop
    /// body's `{` (which must be the trailing brace of the line), or opens a
    /// `> {` block when it starts with `{`. First-occurrence `" in >"`
    /// matching — commands rarely contain that literal.
    fn parse_for_in_gt(line: &str) -> Option<(String, String)> {
        let rest = line.strip_prefix("for ")?;
        let idx = rest.find(" in >")?;
        let pat = rest[..idx].trim();
        if pat.is_empty() {
            return None;
        }
        let after = rest[idx + " in >".len()..].trim_end();
        let cmd = after.strip_suffix('{')?.trim().to_string();
        if cmd.is_empty() {
            return None;
        }
        Some((pat.to_string(), cmd))
    }

    /// PLAN-082: collect a `> { ... }` block — `open_rest` is the text after
    /// the opening `{`, `lines` supplies the rest. Returns the `;`/newline
    /// separated command segments plus the text after the closing `}` on its
    /// line (e.g. a for-loop body's `{`). Nested blocks are not allowed
    /// (first unbalanced `}` closes); unterminated blocks warn at EOF.
    fn collect_gt_block(
        open_rest: &str,
        lines: &mut std::iter::Peekable<std::str::Lines>,
    ) -> (Vec<String>, String) {
        let mut depth: i32 = 1;
        let mut body = String::new();
        let mut tail = String::new();
        let mut pending: String = open_rest.to_string();
        loop {
            let mut closed = false;
            for (i, c) in pending.char_indices() {
                if c == '{' {
                    depth += 1;
                } else if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        body.push_str(&pending[..i]);
                        tail = pending[i + 1..].trim().to_string();
                        closed = true;
                        break;
                    }
                }
            }
            if closed {
                break;
            }
            body.push_str(&pending);
            body.push('\n');
            match lines.next() {
                Some(l) => pending = l.to_string(),
                None => {
                    eprintln!("ash: warning: `> {{` 块 delimited by end-of-file");
                    break;
                }
            }
        }
        let segments: Vec<String> = body
            .split(|c| c == ';' || c == '\n')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        (segments, tail)
    }

    fn rewrite_shell_statement(&self, command: &str, brace_depth: i32) -> String {
        let call = Self::rewrite_shell_cmd_to_bridge(command, "shell_run");
        if self.av_collect.is_some() && brace_depth > 0 {
            // A nested AV statement cannot discard a non-unit call. Testing
            // the status evaluates it once without introducing a binding.
            format!("if {call} == 0 {{}}")
        } else {
            call
        }
    }

    /// Rewrite a shell command (from a `>` form) into an AutoLang bridge
    /// call expression. `$var` references become AutoLang string
    /// concatenation because the variable's value is only known at runtime
    /// (loop iteration), not at parse time. PLAN-082 extends the tokens to
    /// field paths: `$d.name` → `d.name`.
    ///
    /// Examples (callee = "shell_run" / "shell_query"):
    ///   `echo hello`        → `shell_run("echo hello")`
    ///   `cat $f`            → `shell_run("cat " + f)`
    ///   `du $d.name`        → `shell_run("du " + d.name)`
    ///   `grep $pat $f`      → `shell_run("grep " + pat + " " + f)`
    fn rewrite_shell_cmd_to_bridge(cmd: &str, callee: &str) -> String {
        // Walk the command, splitting on $var references.
        // Literal segments are escaped and quoted; $var becomes `+ var +`.
        let chars: Vec<char> = cmd.chars().collect();
        let mut i = 0;
        let mut literal = String::new();
        let mut expr = String::from(callee);
        expr.push('(');
        let mut first = true;

        macro_rules! flush_literal {
            () => {
                if !literal.is_empty() {
                    let escaped = literal.replace('\\', "\\\\").replace('"', "\\\"");
                    if !first { expr.push_str(" + "); }
                    expr.push('"');
                    expr.push_str(&escaped);
                    expr.push('"');
                    first = false;
                    literal.clear();
                }
            };
        }

        while i < chars.len() {
            if chars[i] == '$' && i + 1 < chars.len()
                && (chars[i + 1].is_alphabetic() || chars[i + 1] == '_')
            {
                flush_literal!();
                // Read variable name
                i += 1;
                let mut name = String::new();
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    name.push(chars[i]);
                    i += 1;
                }
                // PLAN-082: field paths — $d.name / $u.path.size
                while i + 1 < chars.len()
                    && chars[i] == '.'
                    && (chars[i + 1].is_alphanumeric() || chars[i + 1] == '_')
                {
                    name.push('.');
                    i += 1;
                    while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                        name.push(chars[i]);
                        i += 1;
                    }
                }
                if !first { expr.push_str(" + "); }
                expr.push_str(&name);
                first = false;
            } else {
                literal.push(chars[i]);
                i += 1;
            }
        }
        flush_literal!();

        // Edge case: cmd was empty or only whitespace
        if first {
            expr.push_str("\"\"");
        }

        expr.push(')');
        expr
    }

    // -----------------------------------------------------------------------
    // Plan 303 Step 3: Auto variable interpolation
    // -----------------------------------------------------------------------

    /// Replace `$var` in shell command text with Auto VM variable values.
    ///
    /// Lookup priority: Script args ($1/$@/$#) → Auto VM locals → Shell local vars → Environment vars.
    fn interpolate_auto_vars(&self, cmd: &str) -> String {
        let mut result = String::with_capacity(cmd.len());
        let mut chars = cmd.chars().peekable();

        while let Some(c) = chars.next() {
            if c == '$' {
                // Plan 034 Bug 2: Check for positional args ($1, $2, ...) and specials ($@, $#)
                if let Some(&next) = chars.peek() {
                    if next.is_ascii_digit() {
                        // $0 = active script path, $1..$9 = positional args
                        chars.next();
                        let idx = next.to_digit(10).unwrap_or(0) as usize;
                        if idx == 0 {
                            if let Some(path) = &self.script_path {
                                result.push_str(&path.to_string_lossy());
                            }
                        } else if idx <= self.script_args.len() {
                            result.push_str(&self.script_args[idx - 1]);
                        }
                        continue;
                    } else if next == '@' {
                        // $@ — all args space-joined
                        chars.next();
                        result.push_str(&self.script_args.join(" "));
                        continue;
                    } else if next == '#' {
                        // $# — arg count
                        chars.next();
                        result.push_str(&self.script_args.len().to_string());
                        continue;
                    }
                }

                // Read variable name
                let mut name = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_alphanumeric() || ch == '_' {
                        name.push(ch);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if name.is_empty() {
                    result.push('$');
                    continue;
                }

                // Priority: Auto VM vars (retired) > Shell vars > Env vars
                let value = match self.script_engine {
                    ScriptEngine::AutoVm => None,
                    ScriptEngine::Av => self.av_session.binding(&name).and_then(Carried::shell_text),
                }
                    .or_else(|| self.vars.get_local(&name).cloned())
                    .or_else(|| self.vars.get_env(&name))
                    .unwrap_or_default();

                result.push_str(&value);
            } else {
                result.push(c);
            }
        }

        result
    }

}


/// Extract the exit code from an external command error message.
///
/// External command errors follow the pattern `"... exit code: N"`.
/// If no code can be parsed, returns 1 (generic failure).
fn extract_exit_code(error_msg: &str) -> i32 {
    reported_exit_code(error_msg).unwrap_or(1)
}

/// Whether an external command's failure is that its process could not be
/// started — the program, or the path to it, does not exist — by the runner's
/// typed report ([`ash_core::cmd::external::ProgramNotFound`]), not by the
/// error text: a file a *started* program looked for reports the same OS error
/// and is not this (PLAN-084 R-31).
fn is_missing_program(error: &miette::Report) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<ash_core::cmd::external::ProgramNotFound>()
            .is_some()
    })
}

/// Whether an error is the policy's refusal of a path — the structured
/// `denied_path` report of PLAN-081 ([`ash_core::security::DeniedReason`]) —
/// rather than a command that ran and failed. A refusal raised where a
/// shell-level check records it never reaches here (`last_denial` carries it);
/// this is the one raised on a path (PLAN-084 R-30).
fn is_path_refusal(error: &miette::Report) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<ash_core::security::DeniedReason>()
            .is_some()
    })
}

/// PLAN-084: the exit code a command reported, when the error text carries
/// one ("exit code: <number>" — how the external runner spells a command
/// that ran and exited non-zero). `None` for an error that says the command
/// could not run at all.
pub(crate) fn reported_exit_code(error_msg: &str) -> Option<i32> {
    let pos = error_msg.rfind("exit code: ")?;
    let rest = error_msg[pos + "exit code: ".len()..].trim_start();
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

/// Parsed heredoc start: `command <<MARKER`
struct HeredocInfo {
    command: String,
    marker: String,
    strip_tabs: bool,
    expand_vars: bool,
}

/// Suggest a similar command name when the user types an unknown command.
///
/// Uses simple edit-distance heuristics to find the closest match among:
/// registered commands, legacy builtins, aliases, and common shell commands.
///
/// Returns `None` if no good suggestion is found.
fn suggest_command(shell: &Shell, name: &str) -> Option<String> {
    if name.is_empty() || name.len() < 2 {
        return None;
    }

    // Collect all known command names
    let mut candidates: Vec<&str> = Vec::new();
    let mut path_candidates: Vec<String> = Vec::new();

    // Registered commands
    for cmd_name in shell.registry.names() {
        candidates.push(cmd_name);
    }

    // Legacy builtins not in registry
    const EXTRA_BUILTINS: &[&str] = &[
        "pwd", "echo", "help", "clear", "ls", "mkdir", "rm", "mv", "cp",
        "sort", "uniq", "head", "tail", "wc", "grep", "count", "first",
        "last", "genlines", "set", "export", "unset", "alias", "unalias",
        "source", "pushd", "popd", "dirs", "jobs", "fg", "bg", "exit",
    ];
    for &b in EXTRA_BUILTINS {
        if !candidates.contains(&b) {
            candidates.push(b);
        }
    }

    // Aliases & custom defs
    for alias_name in shell.aliases.keys() {
        candidates.push(alias_name.as_str());
    }
    for def_name in shell.custom_def_names() {
        candidates.push(def_name);
    }

    // PATH executables (scan dirs for entries with same first char, bounded).
    if let Some(first_char) = name.chars().next() {
        if let Some(path_var) = shell.vars.get_env("PATH") {
            let sep = if cfg!(windows) { ';' } else { ':' };
            for dir in path_var.split(sep).take(10) {
                // Only collect owned strings for PATH matches (lifetime).
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        if let Some(fname) = entry.file_name().to_str() {
                            // Strip .exe on Windows for matching.
                            let clean = fname.trim_end_matches(".exe");
                            if clean.starts_with(first_char) {
                                path_candidates.push(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    // Find the best match using simple edit distance
    let mut best: Option<(&str, usize)> = None;
    let threshold = if name.len() <= 3 { 1 } else { 2 };

    for candidate in &candidates {
        let dist = levenshtein_distance(name, candidate);
        if dist <= threshold {
            match best {
                None => best = Some((*candidate, dist)),
                Some((_, best_dist)) if dist < best_dist => best = Some((*candidate, dist)),
                _ => {}
            }
        }
    }
    // Also check PATH executables.
    for candidate in &path_candidates {
        let dist = levenshtein_distance(name, candidate);
        if dist <= threshold {
            match &best {
                None => best = Some((candidate.as_str(), dist)),
                Some((_, best_dist)) if dist < *best_dist => best = Some((candidate.as_str(), dist)),
                _ => {}
            }
        }
    }

    best.map(|(name, _)| name.to_string())
}

/// Simple Levenshtein edit distance for short strings.
fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());

    if n == 0 { return m; }
    if m == 0 { return n; }

    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr: Vec<usize> = vec![0; m + 1];

    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            curr[j] = (prev[j] + 1)
                .min(curr[j - 1] + 1)
                .min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[m]
}

/// Look up a user's home directory by username (Plan 309 Task 2.4: ~user).
fn lookup_user_home(username: &str) -> Option<String> {
    if username.is_empty() {
        return dirs::home_dir().map(|h| h.to_string_lossy().to_string());
    }
    // Platform-specific lookup.
    #[cfg(unix)]
    {
        // Try common locations first (fast), then fall back to /etc/passwd scan.
        let candidates = [
            format!("/home/{}", username),
            format!("/Users/{}", username),
        ];
        for c in &candidates {
            if std::path::Path::new(c).is_dir() {
                return Some(c.clone());
            }
        }
        // Fallback: scan /etc/passwd.
        if let Ok(passwd) = std::fs::read_to_string("/etc/passwd") {
            for line in passwd.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() >= 6 && fields[0] == username {
                    return Some(fields[5].to_string());
                }
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        // Windows: C:\Users\username
        let path = format!("C:\\Users\\{}", username);
        if std::path::Path::new(&path).is_dir() {
            Some(path)
        } else {
            None
        }
    }
}


/// PLAN-103: Detect unquoted `command <cmd>` or `^<cmd>` builtin-escape prefixes.
///
/// Only unquoted token 0 triggers the escape so `"command" echo` / `"^echo"`
/// can never cause a policy-vs-execution mismatch.
/// Returns `(force_external, cmd_name, args, external_line)`.
pub(super) fn extract_force_external(
    parts: &[String],
    head_quoted: bool,
    raw_input: &str,
) -> (bool, String, Vec<String>, String) {
    if !head_quoted && parts.first().map(String::as_str) == Some("command") && parts.len() >= 2 {
        let stripped = strip_force_external_prefix(raw_input).to_string();
        (true, parts[1].clone(), parts[2..].to_vec(), stripped)
    } else if let Some(first) = parts.first() {
        if !head_quoted {
            if let Some(rest) = first.strip_prefix('^') {
                if !rest.is_empty() {
                    let stripped = strip_force_external_prefix(raw_input).to_string();
                    return (true, rest.to_string(), parts[1..].to_vec(), stripped);
                }
            }
        }
        (false, first.clone(), parts[1..].to_vec(), raw_input.to_string())
    } else {
        (false, String::new(), Vec::new(), raw_input.to_string())
    }
}

/// Strip a leading `command ` or `^` prefix from a command line while keeping
/// the remainder (arguments, quotes, redirects) intact.
pub(super) fn strip_force_external_prefix(input: &str) -> &str {
    let trimmed = input.trim_start();
    if let Some(after) = trimmed.strip_prefix("command") {
        if after.starts_with(|c: char| c.is_whitespace()) {
            return after.trim_start();
        }
    }
    if let Some(after) = trimmed.strip_prefix('^') {
        if !after.is_empty() && !after.starts_with(|c: char| c.is_whitespace()) {
            return after;
        }
    }
    trimmed
}

#[cfg(windows)]
pub(super) fn is_bare_windows_drive(s: &str) -> Option<char> {
    let bytes = s.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

#[cfg(windows)]
pub(super) fn windows_drive_letter(path: &std::path::Path) -> Option<char> {
    use std::path::{Component, Prefix};
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        return match prefix.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some((d as char).to_ascii_uppercase()),
            _ => None,
        };
    }
    let s = path.to_str()?;
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

/// PLAN-110: Normalize a script path relative to `cwd`, canonicalizing when
/// possible, stripping Windows verbatim (`\\?\` / `\\?\UNC\`) prefixes, and
/// normalizing Windows separators to `/` so quoted command interpolation inside
/// `.ash` scripts never loses backslashes.
fn normalize_script_path(path: &std::path::Path, cwd: &std::path::Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let resolved = std::fs::canonicalize(&joined).unwrap_or(joined);
    strip_windows_verbatim_prefix(resolved)
}

#[cfg(windows)]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    let stripped = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    };
    PathBuf::from(stripped.replace('\\', "/"))
}

#[cfg(not(windows))]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// PLAN-111: If `line` ends with an opening standalone `"""` (and does not
/// contain an earlier `"""` on the same line), return the prefix before it.
fn strip_opening_triple_quote(line: &str) -> Option<&str> {
    let trimmed_end = line.trim_end();
    if !trimmed_end.ends_with("\"\"\"") {
        return None;
    }
    let prefix = &trimmed_end[..trimmed_end.len() - 3];
    if prefix.contains("\"\"\"") {
        return None;
    }
    Some(prefix)
}

/// PLAN-111: Escape a raw multi-line `"""` block body into a standard double-quoted literal.
fn escape_triple_quote_body(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for ch in body.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

mod builtins;
mod ecosystem;
mod expand;
mod jobs;
mod pipeline;
use expand::{expand_arithmetic, expand_braces, json_string_escape};
use jobs::parse_job_id_arg;
#[cfg(test)]
mod tests;
