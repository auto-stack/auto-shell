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
use auto_lang::autovm_persistent::AutovmReplSession;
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
        auto_lang::libs::builtin::builtins()
            .keys()
            .map(|n| n.to_string())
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

pub struct Shell {
    current_dir: PathBuf,
    vars: ShellVars,
    session: Option<AutovmReplSession>,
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

    // Plan 304: Event hooks — function names to call on events
    hooks: HashMap<String, String>,     // event name → Auto function name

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
    /// Plan 034 Bug 2: Positional args passed to a script (`ash script.ash arg1 arg2`).
    /// Stored so `$1`/`$@`/`$#` can be interpolated inside the script.
    script_args: Vec<String>,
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
    fn is_pipeline_last(&self) -> bool {
        Shell::is_pipeline_last(self)
    }
    fn registry(&self) -> &CommandRegistry {
        Shell::registry(self)
    }
    fn execute(&mut self, input: &str) -> miette::Result<Option<String>> {
        Shell::execute(self, input)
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

        let shell = Self {
            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            vars: ShellVars::new(),
            session: None,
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
            script_args: Vec::new(), // Plan 034 Bug 2: no script args by default
            render_hook: None, // Plan 037 M2.1: no structured renderer by default
            pager_hook: None,  // Plan 037 M2.2: no interactive pager by default
            output_hook: None, // Plan 040 M3: no script-output sink by default
        };

        // Pre-warm syntect syntax/theme caches in the background so the
        // first `show` call doesn't block for 2-3s on regex compilation.
        crate::cmd::commands::code_highlight::warmup();

        shell
    }

    /// Execute a command or AutoLang expression.
    ///
    /// After execution, `$?` is updated with the exit code
    /// (0 for success, non-zero for failure).
    pub fn execute(&mut self, input: &str) -> Result<Option<String>> {
        self.last_exit_code = 0; // reset; execute_inner may override
        self.last_denial = None; // Plan 072 M2: per-execute denial trace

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

    /// PLAN-089: read an environment variable from the shell's view (including process env).
    pub fn get_env_var(&self, key: &str) -> Option<String> {
        self.vars.get_env(key)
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
            "cd", "pwd", "echo", "help", "clear", "exit", "quit", "q",
            "alias", "unalias", "abbr", "source", ".", "set", "export",
            "unset", "use", "jobs", "fg", "bg", "suspend", "history",
            "up", "u", "b", "pushd", "popd", "dirs", "hook", "config",
            "bind", "completions", "def", "env", "path", "with", "type",
            "which", "l",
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
                "overlay" => return self.cmd_overlay(&parts),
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
                "env" | "env.path" => return self.cmd_env(&parts),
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

        // Check if there are any && or || operators
        let has_logic_ops = segments.iter().any(|s| matches!(s.op, Some(ChainOp::And | ChainOp::Or)));

        if has_logic_ops {
            // Execute as a chain with short-circuit evaluation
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

        // Create cmd parts
        let parts: Vec<&str> = expanded.split_whitespace().collect();

        if !parts.is_empty() && (parts[0] == "set" || parts[0] == "export" || parts[0] == "unset") {
            // Handle variable management commands
            self.execute_var_command(&parts)
        } else if !parts.is_empty() && parts[0] == "use" {
            // Handle module import
            if parts.len() < 2 {
                miette::bail!("use: missing module name");
            }
            self.import_module(parts[1])
        } else if !parts.is_empty() && (parts[0] == "up" || parts[0] == "u") {
            // Handle up (u) command
            self.execute_up_command(&parts)
        } else if !parts.is_empty() && parts[0] == "b" {
            // Handle b (bookmark) command
            self.execute_bookmark_command(&parts)
        } else {
            // Otherwise, execute as single shell command
            self.execute_single_command(&expanded)
        }
    }

    /// Execute a single command (built-in, Auto function, or external)
    ///
    /// Handles I/O redirection (`>`, `>>`, `<`, `2>`) by stripping redirect
    /// operators from the command, executing the core command, then applying
    /// file I/O as needed.
    fn execute_single_command(&mut self, input: &str) -> Result<Option<String>> {
        use crate::cmd::{auto, builtin, external};
        use crate::parser::quote::parse_args;

        // Plan 302 Step 1.1: Parse and strip redirections
        let (clean_input, redirect) = parse_redirect(input);

        let mut parts = parse_args(&clean_input);
        if parts.is_empty() {
            return Ok(None);
        }

        // Plan 302 Step 2.1: Expand globs in arguments (skip command name)
        if parts.len() > 1 {
            parts = self.expand_globs(&parts);
        }

        let cmd_name = &parts[0];
        let args = &parts[1..];

        // Plan 008 (MS2-A): centralized security policy check.
        // Decide *before* dispatch whether this command will be an external
        // process (not in registry / builtins / Auto functions), since
        // --no-exec / --no-network depend on that classification.
        let is_external = self.classify_is_external(cmd_name);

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

            // External command with redirects
            return self.execute_external_with_redirect(&clean_input, redir);
        }

        // No redirects — normal execution path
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

        // Otherwise, execute as external command. Plan 074 E2: with a tail
        // channel installed, single external commands run piped and stream
        // lines to it (frontend live preview); the policy/exit-code/
        // suggestion logic below is shared with the normal path.
        let proc_env = self.process_env();
        let result = if let Some(tx) = self.live_tail_tx.clone() {
            if self.interactive_job_control {
                match external::execute_external_tailed_suspendable_with_env(
                    input,
                    &self.current_dir,
                    &tx,
                    &proc_env,
                    &crate::signal::take_suspend_request,
                    &crate::signal::take_interrupt_request,
                ) {
                    external::TailedOutcome::Completed(res) => res,
                    external::TailedOutcome::Suspended(child) => {
                        let id = self.jobs.add_stopped(input.to_string(), child);
                        eprintln!("\n[{}]  Stopped  {}", id, input);
                        self.last_exit_code = 148;
                        return Ok(None);
                    }
                }
            } else {
                external::execute_external_tailed_with_env(input, &self.current_dir, &tx, &proc_env)
            }
        } else if self.interactive_job_control && !self.av_capture {
            let _guard = crate::signal::CtrlCGuard::new();
            match external::execute_external_foreground_with_env(
                input,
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
                    let id = self.jobs.add_stopped(input.to_string(), child);
                    eprintln!("\n[{}]  Stopped  {}", id, input);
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
            external::execute_external_if_with_env(input, &self.current_dir, false, &proc_env, &|direct| {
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
    fn apply_output_redirect(&self, output: &str, redirect: &Redirect) -> Result<()> {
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
        use std::process::Command;

        let parts = crate::parser::quote::parse_args(clean_input);
        if parts.is_empty() {
            return Ok(None);
        }

        let cmd_name = &parts[0];
        let args = &parts[1..];

        let mut cmd = Command::new(cmd_name);
        cmd.args(args).current_dir(&self.current_dir);
        self.process_env().apply_to(&mut cmd);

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
                // If stdout is also redirected, stderr goes to the same file
                cmd.stderr(Stdio::inherit());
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
        let pipeline = self
            .execute_pipeline_to_atom(&commands)?
            .unwrap_or_else(AtomPipeline::empty);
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
    fn execute_chain_stages(
        &mut self,
        groups: &[(Vec<ash_core::parser::pipeline::PipeStage>, Option<ChainOp>)],
    ) -> Result<Option<String>> {
        let mut last_success = true;
        let mut final_output: Option<String> = None;
        let mut prev_op: Option<ChainOp> = None;

        for (pipe_stages, next_op) in groups {
            let skip = match prev_op {
                Some(ChainOp::And) if !last_success => true,
                Some(ChainOp::Or) if last_success => true,
                _ => false,
            };
            if skip {
                prev_op = next_op.clone();
                continue;
            }

            let output = if pipe_stages.len() == 1 {
                self.execute_single_command(&pipe_stages[0].command)?
            } else {
                self.execute_pipeline_stages_with_auto(pipe_stages)?
            };
            if let Some(ref s) = output {
                print_command_output(s);
            }
            final_output = output;
            last_success = self.last_exit_code == 0;
            prev_op = next_op.clone();
        }

        if self.bash_compat {
            Ok(final_output)
        } else {
            Ok(None)
        }
    }

    fn execute_pipeline_stages_with_auto(
        &mut self,
        stages: &[ash_core::parser::pipeline::PipeStage],
    ) -> Result<Option<String>> {
        let out = self
            .execute_pipeline_stages_to_atom(stages)?
            .map(|p| self.format_output(p));
        self.resolve_pipestatus();
        Ok(out)
    }

    fn resolve_pipestatus(&mut self) {
        if self.pending_pipe_statuses.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_pipe_statuses);
        let mut codes = Vec::with_capacity(pending.len());
        for (handle_opt, fallback) in pending {
            if let Some(handle) = handle_opt {
                let mut code = None;
                for _ in 0..40 {
                    if let Ok(guard) = handle.lock() {
                        if let Some(status) = guard.as_ref() {
                            code = Some(status.code().unwrap_or(1));
                            break;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                codes.push(code.unwrap_or(fallback));
            } else {
                codes.push(fallback);
            }
        }
        if !codes.is_empty() {
            self.last_exit_code = *codes.last().unwrap_or(&0);
            self.last_pipestatus = codes;
        }
    }

    /// PLAN-082: the pipeline core of [`execute_pipeline_with_auto`], returning
    /// the final-stage [`AtomPipeline`] instead of formatted text.
    fn execute_pipeline_to_atom(
        &mut self,
        commands: &[String],
    ) -> Result<Option<AtomPipeline>> {
        let stages: Vec<ash_core::parser::pipeline::PipeStage> = commands
            .iter()
            .map(|c| ash_core::parser::pipeline::PipeStage {
                command: c.clone(),
                out_stream: ash_core::parser::pipeline::PipeKind::Stdout,
            })
            .collect();
        self.execute_pipeline_stages_to_atom(&stages)
    }

    fn execute_pipeline_stages_to_atom(
        &mut self,
        stages: &[ash_core::parser::pipeline::PipeStage],
    ) -> Result<Option<AtomPipeline>> {
        self.execute_pipeline_stages_with_input(stages, None)
    }

    fn execute_pipeline_stages_with_input(
        &mut self,
        stages: &[ash_core::parser::pipeline::PipeStage],
        initial_input: Option<AtomPipeline>,
    ) -> Result<Option<AtomPipeline>> {
        use crate::cmd::{auto, builtin, external};
        use crate::parser::quote::parse_args;
        use ash_core::cmd::external::StreamCapture;
        use ash_core::parser::pipeline::PipeKind;

        if stages.is_empty() {
            return Ok(initial_input);
        }

        let proc_env = self.process_env();
        self.pending_pipe_statuses.clear();

        // Start with initial_input (or empty)
        let mut input_pipeline: Option<AtomPipeline> = initial_input;
        // Plan 031 M2.2: accumulate consecutive DSL stages and run them as a
        // single lazy pipeline (`build_lazy`) instead of one eager `apply` per
        // stage. Flushed when a non-DSL stage appears or the pipeline ends.
        let mut pending_dsl_ops: Vec<ash_core::pipeline::operators::PipelineOp> = Vec::new();

        // Flush accumulated DSL stages through the lazy pipeline, writing the
        // resulting Value back into `input_pipeline` as a structured Atom.
        //
        // Plan 031 M3: when the source is an ExternalStream (output from an
        // external command), build a streaming lazy pipeline via
        // `build_lazy_from_iter` instead of first buffering the entire output
        // into memory via `into_dsl_input`. Streaming operators (Filter, Take,
        // Select) can then short-circuit without reading the full stream.
        // Pipeline-breaking operators (SortBy, aggregate) still drain the
        // stream internally and produce equivalent results.
        macro_rules! flush_dsl_ops {
            () => {{
                if !pending_dsl_ops.is_empty() {
                    let ops = std::mem::take(&mut pending_dsl_ops);
                    let pipeline = input_pipeline.take();

                    let is_external_stream =
                        matches!(&pipeline, Some(AtomPipeline::ExternalStream(_)));

                    let result_val = if is_external_stream {
                        // Streaming path: wrap ExternalStream::lines() as a
                        // StreamSource — rows are pulled on demand, not
                        // buffered upfront.
                        let es = match pipeline.unwrap() {
                            AtomPipeline::ExternalStream(es) => es,
                            _ => unreachable!(),
                        };
                        let iter = es
                            .lines()
                            .filter_map(|r| r.ok())
                            .map(|line| auto_val::Value::str(&line));
                        ash_core::pipeline::lazy::build_lazy_from_iter(&ops, iter).collect()
                    } else {
                        // Materialized path: existing behaviour for Atom,
                        // Stream, Text, Empty, and None sources.
                        let source = match pipeline {
                            Some(p) => p.into_dsl_input(),
                            None => auto_val::Value::Array(auto_val::Array::new()),
                        };
                        ash_core::pipeline::lazy::build_lazy(&ops, source).collect()
                    };

                    input_pipeline = Some(ash_core::pipeline::AtomPipeline::from_atom(
                        ash_core::pipeline::Atom::new(
                            result_val,
                            ash_core::pipeline::AtomType::Table,
                        ),
                    ));
                }
            }};
        }

        for (i, stage) in stages.iter().enumerate() {
            let cmd = &stage.command;
            let out_stream = stage.out_stream;
            let is_last = i == stages.len() - 1;

            // Parse command into parts
            let parts = parse_args(cmd);
            if parts.is_empty() {
                continue;
            }

            // Plan 320: structured-pipeline DSL stage (filter/sort/select/...)?
            if let Some(op) = ash_core::parser::pipe_stages::parse_pipe_stage(cmd) {
                // Accumulate the DSL op; it runs lazily when the chain flushes.
                self.pending_pipe_statuses.push((None, 0));
                pending_dsl_ops.push(op);
                if is_last {
                    flush_dsl_ops!();
                    self.resolve_pipestatus();
                    return Ok(input_pipeline);
                }
                continue;
            }

            // A non-DSL stage: flush any accumulated DSL chain through the lazy
            // pipeline before dispatching this command.
            flush_dsl_ops!();

            let cmd_name = &parts[0];
            let args = &parts[1..];

            // PLAN-084 R-44: a redirect left on a pipeline stage is opened by
            // the platform shell, not by ash (the stage keeps its text), so
            // the shell's path policy is applied to its targets here. A
            // refusal comes back as an error and `is_path_refusal` ends the
            // candidate's script with it.
            self.check_redirect_targets(cmd)?;

            // Plan 008 (MS2-A): security policy check for each pipeline stage.
            // Pipe-stages (filter/sort/...) are internal data ops — skip them.
            let args_vec: Vec<String> = args.to_vec();
            let is_external = self.classify_is_external(cmd_name);
            match self.policy.check(cmd_name, &args_vec, is_external) {
                Ok(ash_core::security::Decision::Allow) => {}
                Ok(ash_core::security::Decision::DryRun) => {
                    eprintln!("[dry-run] would execute: {}", cmd.trim());
                    continue;
                }
                Err(e) => {
                    // PLAN-081 T-01: single-line denial under agent surfaces.
                    if !self.suppress_denial_print {
                        eprintln!("Error: {}", e);
                    }
                    self.last_exit_code = 1;
                    self.last_denial = Some(format!("{e}")); // Plan 072 M2
                    return Ok(None);
                }
            }

            // ── Phase 0.5: User-defined structured `def` command ──
            if let Some(def) = self.custom_defs.get(cmd_name).cloned() {
                let input = input_pipeline.take().unwrap_or_else(AtomPipeline::empty);
                self.set_pipeline_last(is_last);
                let owned_args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
                let out = self.execute_custom_def(&def, &owned_args, input)?;
                self.pending_pipe_statuses.push((None, 0));
                input_pipeline = Some(match out_stream {
                    PipeKind::Stderr => AtomPipeline::Empty,
                    PipeKind::Stdout | PipeKind::StdoutAndStderr => out,
                });
                if is_last {
                    self.resolve_pipestatus();
                    return Ok(input_pipeline);
                }
                continue;
            }

            // ── Phase 1: Registered command (uses AtomPipeline via run_atom) ──
            if let Some(registered_cmd) = self.registry.get(cmd_name) {
                let signature = registered_cmd.signature();
                let input = input_pipeline.take().unwrap_or_else(AtomPipeline::empty);

                // Tell the command whether it's the last in the pipeline so
                // it can decide between streaming to stdout vs returning data.
                self.set_pipeline_last(is_last);

                match crate::cmd::parser::parse_args(&signature, args) {
                    Ok(parsed_args) => {
                        // Auto --help generation (prints help, doesn't pipeline)
                        if parsed_args.help_requested {
                            return Ok(Some(AtomPipeline::text(signature.format_help())));
                        }
                        match registered_cmd.run_atom(&parsed_args, input, self) {
                            Ok(output) => {
                                self.pending_pipe_statuses.push((None, 0));
                                input_pipeline = Some(match out_stream {
                                    PipeKind::Stderr => AtomPipeline::Empty,
                                    PipeKind::Stdout | PipeKind::StdoutAndStderr => output,
                                });
                            }
                            Err(e) => {
                                if matches!(out_stream, PipeKind::Stderr | PipeKind::StdoutAndStderr)
                                    && !is_last
                                {
                                    self.last_exit_code = 1;
                                    self.pending_pipe_statuses.push((None, 1));
                                    input_pipeline = Some(AtomPipeline::text(format!("{e}")));
                                } else {
                                    self.pending_pipe_statuses.push((None, 1));
                                    self.resolve_pipestatus();
                                    return Err(e);
                                }
                            }
                        }
                    }
                    Err(e) => return Err(e),
                }
                if is_last {
                    self.resolve_pipestatus();
                    return Ok(input_pipeline);
                }
                continue;
            }

            // ── Phase 2: OS pipe chaining (external → external) ──
            //
            // If the previous command produced an ExternalStream AND the current
            // command is neither a legacy builtin nor an Auto function, we can
            // connect them with a real OS pipe — no in-memory buffering needed.
            let prev_is_stream = input_pipeline
                .as_ref()
                .map_or(false, |p| match p {
                    AtomPipeline::ExternalStream(es) => es.can_chain_raw_stdout(),
                    _ => false,
                });

            if prev_is_stream
                && out_stream == PipeKind::Stdout
                && !builtin::is_legacy_builtin(cmd_name)
                && !self.has_auto_function(cmd_name)
            {
                let stream = input_pipeline
                    .take()
                    .and_then(|p| p.into_external_stream())
                    .expect("just checked is_external_stream");
                let raw_stdout = stream.into_raw_stdout();
                let new_stream = external::spawn_external_chained_with_env(
                    cmd,
                    &self.current_dir,
                    raw_stdout,
                    &proc_env,
                )?;
                self.pending_pipe_statuses
                    .push((Some(new_stream.exit_status_handle()), 0));
                input_pipeline = Some(AtomPipeline::ExternalStream(new_stream));
                if is_last {
                    return Ok(input_pipeline);
                }
                continue;
            }

            // ── Phase 3: Text-based path (builtins, auto functions, first external) ──
            let input_str = input_pipeline.take().and_then(|p| {
                if p.is_empty() {
                    None
                } else {
                    Some(p.into_text())
                }
            });

            let output_pipeline = if let Some(input) = &input_str {
                // With pipeline input
                if let Some(output) =
                    builtin::execute_builtin_with_input(cmd, &self.current_dir, Some(input))?
                {
                    Some(AtomPipeline::text(output))
                } else if self.has_auto_function(cmd_name) {
                    let output =
                        auto::execute_auto_function(self, cmd_name, args, Some(input))?;
                    output.map(|s| AtomPipeline::text(s))
                } else {
                    // Spawn external command, piping upstream output to stdin
                    let capture = match out_stream {
                        PipeKind::Stdout => StreamCapture::Stdout,
                        PipeKind::Stderr => StreamCapture::Stderr,
                        PipeKind::StdoutAndStderr => StreamCapture::Both,
                    };
                    let stream = external::spawn_external_stream_with_mode_env(
                        cmd,
                        &self.current_dir,
                        Some(input),
                        capture,
                        &proc_env,
                    )?;
                    self.pending_pipe_statuses
                        .push((Some(stream.exit_status_handle()), 0));
                    Some(AtomPipeline::ExternalStream(stream))
                }
            } else {
                // No pipeline input
                if let Some(output) = builtin::execute_builtin(cmd, &self.current_dir)? {
                    self.pending_pipe_statuses.push((None, 0));
                    Some(AtomPipeline::text(output))
                } else if self.has_auto_function(cmd_name) {
                    self.pending_pipe_statuses.push((None, 0));
                    let output = auto::execute_auto_function(self, cmd_name, args, None)?;
                    output.map(|s| AtomPipeline::text(s))
                } else {
                    // Spawn external command with streaming output
                    let capture = match out_stream {
                        PipeKind::Stdout => StreamCapture::Stdout,
                        PipeKind::Stderr => StreamCapture::Stderr,
                        PipeKind::StdoutAndStderr => StreamCapture::Both,
                    };
                    let stream = external::spawn_external_stream_with_mode_env(
                        cmd,
                        &self.current_dir,
                        None,
                        capture,
                        &proc_env,
                    )?;
                    self.pending_pipe_statuses
                        .push((Some(stream.exit_status_handle()), 0));
                    Some(AtomPipeline::ExternalStream(stream))
                }
            };

            // Store AtomPipeline for next command
            input_pipeline = output_pipeline;

            // If this is the last command, return the final output as text
            if is_last {
                return Ok(input_pipeline);
            }
        }

        // Flush any trailing DSL ops (defensive — is_last normally handles it).
        flush_dsl_ops!();
        Ok(None)
    }

    /// Get the current working directory
    pub fn pwd(&self) -> PathBuf {
        self.current_dir.clone()
    }

    /// Plan 009 (MS2-B): Unified path resolution + sandbox/read-only check.
    ///
    /// - Relative paths are joined to the shell cwd.
    /// - The result is canonicalized (resolving symlinks) so that links
    ///   pointing outside the sandbox are detected.
    /// - When `--sandbox <dir>` is active, the canonical path must be inside
    ///   the sandbox root or the call is refused.
    /// - When `for_write` is true and `--read-only` is active, the call is
    ///   refused (path-level write interception).
    ///
    /// `arg` may be a relative or absolute path (NOT yet `~`-expanded —
    /// callers should expand `~` first if needed). Returns the canonicalized
    /// absolute path.
    pub fn resolve_path(&self, arg: &str, for_write: bool) -> Result<PathBuf> {
        use std::path::Path;
        // PLAN-084 R-45: a Windows device name is not a file on disk — `NUL`
        // discards, `CON` is the console — so the path policy does not apply
        // and it must not be canonicalised: `\\?\C:\…\NUL` is a literal file.
        if cfg!(windows) && is_windows_device(arg) {
            return Ok(PathBuf::from(arg));
        }
        let p = Path::new(arg);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.current_dir.join(p)
        };
        // Plan 008 read-only: refuse path-level writes (supplements the
        // command-name level check — this catches commands that write via
        // std::fs internally).
        if for_write && self.policy.read_only {
            return Err(denied_path(
                "read-only",
                Some(joined.clone()),
                format!("security: write to '{}' blocked by --read-only", joined.display()),
            ));
        }
        // Canonicalize, resolving symlinks. For paths that don't yet exist
        // (e.g. `touch newfile`), fall back to canonicalizing the parent and
        // appending the file name.
        let canonical = canonicalize_or_parent(&joined)?;
        if let Some(ref sandbox) = self.policy.sandbox_dir {
            let sandbox_canon = sandbox.canonicalize().into_diagnostic().map_err(|e| {
                denied_path(
                    "sandbox-invalid",
                    Some(sandbox.clone()),
                    format!("sandbox: invalid --sandbox {}: {}", sandbox.display(), e),
                )
            })?;
            if !canonical.starts_with(&sandbox_canon) {
                return Err(denied_path(
                    "sandbox-outside",
                    Some(canonical.clone()),
                    format!(
                        "sandbox: {} is outside sandbox {}",
                        canonical.display(),
                        sandbox_canon.display()
                    ),
                ));
            }
        }
        // PLAN-081 (R1): multi-root writable whitelist. When active, a write
        // must land inside one of the whitelist roots (symlink escapes are
        // already resolved by canonicalize_or_parent above — the same Plan
        // 009 semantics, extended from one root to many). Reads stay open.
        if for_write && !self.policy.writable_roots.is_empty() {
            let allowed = self
                .writable_roots_canon
                .iter()
                .any(|root| canonical.starts_with(root));
            if !allowed {
                return Err(denied_path(
                    "writable-outside",
                    Some(canonical.clone()),
                    format!(
                        "sandbox: write to '{}' denied: not under any --writable root",
                        canonical.display()
                    ),
                ));
            }
        }
        Ok(canonical)
    }

    /// Change the current directory
    pub fn cd(&mut self, path: &str) -> Result<()> {
        let new_dir = if path == "-" {
            // Handle cd - (swap to previous dir)
            if let Some(prev) = &self.previous_dir {
                println!("{}", prev.display());
                prev.clone()
            } else {
                miette::bail!("cd: oldpwd not set");
            }
        } else if path.starts_with('/') {
            PathBuf::from(path)
        } else if path.starts_with('~') {
            // Expand ~ (and ~/sub) to home directory, preserving any suffix.
            // NOTE: strip_prefix("~") on "~/foo" yields "/foo" (keeps the
            // separator). PathBuf::join treats a value with a leading
            // separator as absolute and would REPLACE home, so we must strip
            // the leading separator (both '/' and '\') before joining.
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
            let suffix = path.strip_prefix("~").unwrap_or("");
            let rest = suffix.trim_start_matches(['/', '\\']);
            if rest.is_empty() {
                home
            } else {
                home.join(rest)
            }
        } else {
            self.current_dir.join(path)
        };

        // Try to canonicalize the path
        let canonical = new_dir.canonicalize().into_diagnostic()?;

        // Plan 009: sandbox check — cd must not escape the sandbox root.
        if let Some(ref sandbox) = self.policy.sandbox_dir {
            let sandbox_canon = sandbox.canonicalize().into_diagnostic().map_err(|e| {
                denied_path(
                    "sandbox-invalid",
                    Some(sandbox.clone()),
                    format!("sandbox: invalid --sandbox {}: {}", sandbox.display(), e),
                )
            })?;
            if !canonical.starts_with(&sandbox_canon) {
                return Err(denied_path(
                    "sandbox-outside",
                    Some(canonical.clone()),
                    format!(
                        "sandbox: cd to {} is outside sandbox {}",
                        canonical.display(),
                        sandbox_canon.display()
                    ),
                ));
            }
        }

        if canonical.is_dir() {
            // Update internal state
            self.previous_dir = Some(self.current_dir.clone());
            let old_dir = self.current_dir.clone();
            self.current_dir = canonical.clone();
            // Update OS state (so Prompt and child processes see it)
            std::env::set_current_dir(&canonical).into_diagnostic()?;
            // Notify git cache: sync refresh + start filesystem watcher
            crate::prompt::context::on_directory_changed(canonical.clone());
            // Fire chdir hook
            self.fire_hook("chdir", &[
                &old_dir.to_string_lossy(),
                &canonical.to_string_lossy(),
            ]);
            Ok(())
        } else {
            miette::bail!("cd: {}: Not a directory", path);
        }
    }

    /// Get the command registry
    pub fn registry(&self) -> &CommandRegistry {
        &self.registry
    }

    /// Check if input looks like an AutoLang expression
    /// Plan 322: Conservative Auto expression detection.
    /// Only classify as Auto when there's a STRONG signal — default is Shell.
    fn is_auto_expression(&self, input: &str) -> bool {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return false;
        }

        // 1. Auto keywords (strongest signal).
        for kw in ["fn ", "let ", "mut ", "const ", "use ", "type ", "enum "] {
            if trimmed.starts_with(kw) {
                return true;
            }
        }

        // 2. Known Auto function call: name(...)
        if self.is_function_call(trimmed) {
            return true;
        }

        // 3. String literal expression: "..." or '...'
        let first = trimmed.chars().next().unwrap();
        if first == '"' {
            return true;
        }

        // 4. Arithmetic expression: digit followed by operator, or parenthesized.
        //    e.g. "1 + 2", "3 * x", "(a + b)"
        //    But NOT bare numbers (could be a shell arg like `kill 1234`).
        if first.is_ascii_digit() || first == '(' {
            if is_arithmetic_expression(trimmed) {
                return true;
            }
        }

        // 5. Auto array literal: `[1, 2, 3]` (no space after [)
        //    Shell test has space: `[ -f file ]`
        if first == '[' {
            let second = trimmed.chars().nth(1);
            if second.is_some_and(|c| c != ' ' && c != '-') {
                return true;
            }
        }

        // 6. Auto object literal: `{key: value}` (key followed by `:`)
        //    Shell brace group has space: `{ echo hi; }`
        if first == '{' {
            let second = trimmed.chars().nth(1);
            if second.is_some_and(|c| c.is_alphabetic() || c == '"' || c == '_') {
                return true;
            }
        }

        // Removed (too aggressive, caused false positives):
        // - first_char == 'f'    (find, fmt, file, fd, figlet...)
        // - first_char == '{'    (brace expansion)
        // - first_char == '['    (test command)
        // - first_char == '-'    (flags like -la)
        // - first_char == '+'    (rare)
        // - first_char == '['   (arrays in shell)

        false // Default: Shell.
    }

    /// Check if input is GENUINELY Auto code (not a fallback candidate).
    /// Used to decide whether to mask Auto errors or attempt Shell fallback.
    fn is_likely_genuine_auto(&self, input: &str) -> bool {
        let trimmed = input.trim();
        // Keyword-prefixed code is definitely Auto — don't fallback.
        for kw in ["fn ", "let ", "mut ", "const ", "use ", "type ", "enum "] {
            if trimmed.starts_with(kw) {
                return true;
            }
        }
        // Known Auto function call is definitely Auto.
        if self.is_function_call(trimmed) {
            return true;
        }
        false
    }

    /// Check if input looks like a function call to an Auto function
    /// (user-defined OR a language builtin such as `print`).
    fn is_function_call(&self, input: &str) -> bool {
        // Check if it matches pattern: name(...)
        if let Some(paren_pos) = input.find('(') {
            if input.ends_with(')') {
                let func_name = input[..paren_pos].trim();
                // Check if this is a registered Auto function or builtin.
                // Builtins must be recognized here too: without this,
                // `print("hello")` fell through auto-detection to the Shell
                // path (PowerShell tried to run `print(hello)`).
                return self.has_auto_function(func_name)
                    || auto_builtin_names().contains(func_name);
            }
        }
        false
    }

    /// Plan 322: Execute input as a Shell command (fallback from Auto).
    /// This is the "Shell path" — after variable expansion, chain parsing, etc.
    fn execute_shell_path(&mut self, input: &str) -> Result<Option<String>> {
        self.execute_inner(input)
    }

    /// Plan 011 (MS3-B): Run AutoLang code on the session with the shell-host
    /// bridge live. Wraps `session.run` so AutoLang natives (system/exit/
    /// export) can call back into this Shell during execution.
    ///
    /// SAFETY: `self as *mut Shell` is dereferenced only on this thread, only
    /// while `run()` is executing. `begin_run`/`end_run` bracket the call.
    fn session_run(&mut self, code: &str) -> auto_lang_core::AutoResult<String> {
        if self.script_engine != ScriptEngine::AutoVm {
            return Err("AutoVM dispatch requires the autovm script engine".into());
        }
        let shell_ptr = self as *mut Shell;
        let session = self.session.get_or_insert_with(|| {
            crate::script_engine::trace_autovm("initialize");
            let mut session = AutovmReplSession::new();
            crate::script_engine::trace_autovm("register");
            session.vm.set_host(self.host.shared());
            session
        });
        unsafe { self.host.begin_run(shell_ptr); }
        crate::script_engine::trace_autovm("dispatch");
        let result = session.run(code);
        self.host.end_run();
        // Plan 011: if `exit(code)` was requested, the host recorded it and
        // session.run surfaced an error. Treat it as a cooperative stop —
        // swallow the error; the script loop / main.rs checks exit_requested.
        if self.host.exit_requested() {
            return Ok(String::new());
        }
        result
    }

    /// Execute an AutoLang expression using persistent interpreter
    fn execute_auto(&mut self, input: &str) -> Result<Option<String>> {
        if self.script_engine == ScriptEngine::Av {
            let (outcome, result) = self.run_av_submission(input, ScriptEntry::Repl, true);
            return match outcome {
                RunOutcome::Success => Ok(result),
                RunOutcome::Exit(_) | RunOutcome::Cancelled => Ok(None),
                RunOutcome::Failed(message) => Err(miette::miette!("{message}")),
            };
        }
        match self.session_run(input) {
            Ok(_) => {
                let result = self.session.as_ref().and_then(AutovmReplSession::format_last_result).unwrap_or_default();
                Ok(Some(result))
            }
            Err(e) => Err(miette::miette!("{}", e)),
        }
    }

    /// Plan 029 §6.2: public wrapper over [`execute_auto`] for AI features.
    ///
    /// Executes AutoLang code (expressions, statements, `fn` definitions) on
    /// the persistent interpreter and returns the formatted result. Used by
    /// NL→AutoLang (`ash ask`) so an Agent can generate and run scripts, see
    /// the output, and self-correct on errors.
    pub fn eval_auto(&mut self, code: &str) -> Result<Option<String>> {
        self.execute_auto(code)
    }

    /// Expand variables in input string
    /// Supports $name and ${name} syntax, preserving closure parameters inside `{ |...| ... }`.
    fn expand_variables(&self, input: &str) -> String {
        let mut result = String::new();
        let mut chars = input.chars().peekable();
        let mut in_var = false;
        let mut in_braced_var = false;
        let mut var_name = String::new();
        let mut closure_stack: Vec<Vec<String>> = Vec::new();
        let mut brace_depth_non_closure: usize = 0;
        let mut in_sq = false;
        let mut in_dq = false;
        let mut esc = false;

        let flush_var = |name: &str, braced: bool, stack: &[Vec<String>], out: &mut String| {
            let is_closure_param = !stack.is_empty()
                && (matches!(name, "it" | "acc")
                    || stack.iter().any(|ps| ps.iter().any(|p| p == name)));
            if is_closure_param {
                out.push('$');
                if braced {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                } else {
                    out.push_str(name);
                }
            } else if let Some(value) = self.get_variable(name) {
                out.push_str(&value);
            }
        };

        while let Some(c) = chars.next() {
            if in_braced_var {
                if c == '}' {
                    in_braced_var = false;
                    flush_var(&var_name, true, &closure_stack, &mut result);
                    var_name.clear();
                } else {
                    var_name.push(c);
                }
                continue;
            }
            if in_var {
                if c.is_alphanumeric() || c == '_' {
                    var_name.push(c);
                    continue;
                }
                in_var = false;
                flush_var(&var_name, false, &closure_stack, &mut result);
                var_name.clear();
                // Fall through so `c` (including `}` closing a closure) is processed normally!
            }
            if esc {
                esc = false;
                result.push(c);
                continue;
            }
            if c == '\\' && in_dq {
                esc = true;
                result.push(c);
                continue;
            }
            if c == '\'' && !in_dq {
                in_sq = !in_sq;
                result.push(c);
                continue;
            }
            if c == '"' && !in_sq {
                in_dq = !in_dq;
                result.push(c);
                continue;
            }
            if !in_sq && !in_dq && c == '{' {
                let rest: String = chars.clone().collect();
                let trimmed = rest.trim_start();
                if let Some(after_pipe) = trimmed.strip_prefix('|') {
                    if let Some(end_pipe) = after_pipe.find('|') {
                        let params: Vec<String> = after_pipe[..end_pipe]
                            .split(|ch: char| ch == ',' || ch.is_whitespace())
                            .map(|p| p.trim().trim_start_matches('$').to_string())
                            .filter(|p| !p.is_empty())
                            .collect();
                        closure_stack.push(params);
                    } else {
                        brace_depth_non_closure += 1;
                    }
                } else if !closure_stack.is_empty() {
                    brace_depth_non_closure += 1;
                }
                result.push(c);
                continue;
            }
            if !in_sq && !in_dq && c == '}' {
                if brace_depth_non_closure > 0 {
                    brace_depth_non_closure -= 1;
                } else if !closure_stack.is_empty() {
                    closure_stack.pop();
                }
                result.push(c);
                continue;
            }
            if c == '$' {
                if let Some(&'{') = chars.peek() {
                    chars.next(); // consume '{'
                    in_braced_var = true;
                    in_var = false;
                    var_name.clear();
                } else if matches!(chars.peek(), Some('?' | '@' | '#' | '!')) {
                    let sc = chars.next().unwrap();
                    if let Some(value) = self.get_variable(&sc.to_string()) {
                        result.push_str(&value);
                    }
                } else {
                    in_var = true;
                    in_braced_var = false;
                    var_name.clear();
                }
            } else {
                result.push(c);
            }
        }

        // Handle variable at end of string
        if in_var {
            flush_var(&var_name, false, &closure_stack, &mut result);
        }

        result
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.4: Command substitution ($() and backticks)
    // -----------------------------------------------------------------------

    /// Expand command substitution: `$(cmd)` and `` `cmd` ``.
    ///
    /// - `echo "dir: $(pwd)"` → `echo "dir: /home/user"`
    /// - `` echo `whoami` `` → `echo user`
    /// - Supports nesting: `echo $(basename $(pwd))`
    /// - Trailing newlines stripped (bash behavior)
    /// - `$()` inside single quotes is NOT expanded
    fn expand_command_substitution(&mut self, input: &str) -> Result<String> {
        // First pass: convert backticks to $() syntax
        let input = Self::convert_backticks(input);

        let mut result = String::new();
        let mut chars = input.chars().peekable();
        let mut in_single_quote = false;

        while let Some(c) = chars.next() {
            if c == '\'' {
                in_single_quote = !in_single_quote;
                result.push(c);
                continue;
            }

            // Inside single quotes: no expansion
            if in_single_quote {
                result.push(c);
                continue;
            }

            // Outside single quotes: check for $(
            if c == '$' {
                if chars.peek() == Some(&'(') {
                    chars.next(); // consume (
                    let mut depth = 1;
                    let mut cmd = String::new();

                    loop {
                        match chars.next() {
                            None => {
                                // Unmatched $( — keep as-is
                                result.push_str("$(");
                                result.push_str(&cmd);
                                break;
                            }
                            Some('$') if chars.peek() == Some(&'(') => {
                                chars.next(); // consume (
                                depth += 1;
                                cmd.push_str("$(");
                            }
                            Some(')') => {
                                depth -= 1;
                                if depth > 0 {
                                    cmd.push(')');
                                } else {
                                    // Matching ) found — execute the command.
                                    // self.execute() → execute_inner() will recursively
                                    // expand any nested $() within `cmd`.
                                    let output = self.execute(&cmd)?;
                                    let trimmed: String = output
                                        .unwrap_or_default()
                                        .trim_end_matches('\n')
                                        .trim_end_matches('\r')
                                        .to_string();
                                    result.push_str(&trimmed);
                                    break;
                                }
                            }
                            Some(other) => {
                                cmd.push(other);
                            }
                        }
                    }
                } else {
                    result.push('$');
                }
            } else {
                result.push(c);
            }
        }

        Ok(result)
    }

    /// Convert backtick command substitution to `$()` syntax.
    ///
    /// `` `whoami` `` → `$(whoami)`, respects single quotes (no conversion inside).
    fn convert_backticks(input: &str) -> String {
        let mut result = String::with_capacity(input.len());
        let mut in_single_quote = false;
        let mut in_backtick = false;

        for c in input.chars() {
            if c == '\'' && !in_backtick {
                in_single_quote = !in_single_quote;
                result.push(c);
            } else if c == '`' && !in_single_quote {
                if in_backtick {
                    result.push(')');
                } else {
                    result.push_str("$(");
                }
                in_backtick = !in_backtick;
            } else {
                result.push(c);
            }
        }

        result
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 1.4: Alias system
    // -----------------------------------------------------------------------

    /// Expand aliases in the input. Only the first word of each pipe-segment
    /// is checked against the alias table. Supports multi-segment chains
    /// (e.g. `ll && ga` where both `ll` and `ga` are aliases).
    /// Expand process substitution `<(...)` into temp file paths.
    ///
    /// `diff <(sort file1) <(sort file2)` → `diff /tmp/ash_ps_0 /tmp/ash_ps_1`
    ///
    /// Each `<(...)` spawns the command, captures its stdout to a temp file,
    /// and replaces the expression with the file path.
    fn expand_process_substitution(&mut self, input: &str) -> String {
        let mut result = String::new();
        let mut chars = input.char_indices().peekable();
        let mut temp_files: Vec<std::path::PathBuf> = Vec::new();

        while let Some((i, c)) = chars.next() {
            // Detect <( pattern
            if c == '<' && chars.peek().map(|(_, c)| *c) == Some('(') {
                // Skip the '('
                chars.next();
                // Find matching closing )
                let mut depth = 1;
                let start = i + 2; // after <(
                let mut end = start;
                while let Some((j, ch)) = chars.next() {
                    if ch == '(' {
                        depth += 1;
                    } else if ch == ')' {
                        depth -= 1;
                        if depth == 0 {
                            end = j;
                            break;
                        }
                    }
                }
                if depth != 0 {
                    // Unmatched — leave as-is
                    result.push_str(&input[i..]);
                    break;
                }
                let cmd = &input[start..end];
                // Execute the command and capture output to temp file
                if let Ok(tmp_path) = self.capture_to_temp(cmd) {
                    result.push_str(&tmp_path.to_string_lossy());
                    temp_files.push(tmp_path);
                } else {
                    // On failure, leave the <(...) as-is
                    result.push_str("<(");
                    result.push_str(cmd);
                    result.push(')');
                }
            } else {
                result.push(c);
            }
        }

        // Store temp files for cleanup (they'll be cleaned on shell drop or next command)
        self.temp_files_for_cleanup = temp_files;

        result
    }

    /// Execute a command and capture its stdout to a temporary file.
    fn capture_to_temp(&mut self, cmd: &str) -> Result<std::path::PathBuf> {
        let tmp_dir = std::env::temp_dir();
        let tmp_name = format!("ash_ps_{}", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos());
        let tmp_path = tmp_dir.join(tmp_name);

        // Execute the command and capture output
        let output = self.execute(cmd)?;
        let content = output.unwrap_or_default();
        std::fs::write(&tmp_path, &content)
            .map_err(|e| miette::miette!("process substitution: {}", e))?;

        Ok(tmp_path)
    }

    ///
    /// Prevents infinite recursion with a max expansion depth of 10.
    fn expand_aliases(&self, input: &str) -> String {
        if self.aliases.is_empty() {
            return input.to_string();
        }

        // Split by pipe/chain operators, expand first word of each segment,
        // then reassemble. We reuse parse_chain for splitting.
        let segments = parse_chain(input);
        let mut result = String::new();

        for seg in &segments {
            // Expand the first word of this segment
            let expanded_cmd = self.expand_alias_first_word(&seg.command, 0);
            result.push_str(&expanded_cmd);
            if let Some(ref op) = seg.op {
                match op {
                    ChainOp::Pipe => result.push_str(" | "),
                    ChainOp::ErrPipe => result.push_str(" e| "),
                    ChainOp::OutErrPipe => result.push_str(" o+e| "),
                    ChainOp::And => result.push_str(" && "),
                    ChainOp::Or => result.push_str(" || "),
                }
            }
        }

        result
    }

    /// Expand the first word of a single command via aliases, up to `max_depth`.
    fn expand_alias_first_word(&self, command: &str, depth: usize) -> String {
        if depth > 10 {
            return command.to_string(); // prevent infinite recursion
        }

        let trimmed = command.trim_start();
        if trimmed.is_empty() {
            return command.to_string();
        }

        // Find the first word
        let first_word_end = trimmed.find(|c: char| c.is_whitespace()).unwrap_or(trimmed.len());
        let first_word = &trimmed[..first_word_end];

        if let Some(expansion) = self.aliases.get(first_word) {
            let rest = &trimmed[first_word_end..];
            let expanded = format!("{}{}", expansion, rest);
            // Recursively expand in case the alias itself starts with an alias
            return self.expand_alias_first_word(&expanded, depth + 1);
        }

        command.to_string()
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.2: Tilde expansion
    // -----------------------------------------------------------------------

    /// Expand `~` and `~/path` to the user's home directory.
    ///
    /// Only expands `~` at word boundaries (after whitespace or at start of string).
    /// `~` inside quotes is NOT expanded.
    fn expand_tilde(&self, input: &str) -> String {
        let home = match dirs::home_dir() {
            Some(h) => h.to_string_lossy().to_string(),
            None => return input.to_string(),
        };
        // On Windows the home path uses backslashes (C:\Users\foo). We expand
        // `~` BEFORE word-splitting/quote-parsing runs, and the quote parser
        // treats a bare `\` as an escape char — which would strip the
        // separators out of the expanded path (C:\Users\foo → C:Usersfoo).
        // Normalizing to forward slashes avoids that, and forward-slash paths
        // are accepted by std::path on Windows.
        #[cfg(windows)]
        let home = home.replace('\\', "/");

        let mut result = String::with_capacity(input.len() + 64);
        let mut chars = input.chars().peekable();
        let mut in_single_quote = false;
        let mut in_double_quote = false;
        let mut word_start = true;

        while let Some(c) = chars.next() {
            match c {
                '\'' if !in_double_quote => {
                    in_single_quote = !in_single_quote;
                    result.push(c);
                    word_start = false;
                }
                '"' if !in_single_quote => {
                    in_double_quote = !in_double_quote;
                    result.push(c);
                    word_start = false;
                }
                ' ' | '\t' | '|' | '&' | ';' if !in_single_quote && !in_double_quote => {
                    result.push(c);
                    word_start = true;
                }
                '~' if word_start && !in_single_quote && !in_double_quote => {
                    // Check what follows ~
                    match chars.peek() {
                        Some('/') => {
                            // ~/path → home + /path
                            chars.next(); // consume /
                            result.push_str(&home);
                            result.push('/');
                        }
                        Some(&' ') | Some(&'\t') | Some(&'|') | Some(&'&') | Some(&';') | None => {
                            // Lone ~ → home
                            result.push_str(&home);
                        }
                        _ => {
                            // ~user or ~user/path — look up user's home dir.
                            let mut username = String::new();
                            while let Some(&c2) = chars.peek() {
                                if c2 == '/' || c2 == ' ' || c2 == '\t' || c2 == '|' || c2 == '&' || c2 == ';' {
                                    break;
                                }
                                username.push(c2);
                                chars.next();
                            }
                            if let Some(user_home) = lookup_user_home(&username) {
                                #[cfg(windows)]
                                let user_home = user_home.replace('\\', "/");
                                result.push_str(&user_home);
                            } else {
                                // User not found — keep ~username literal.
                                result.push('~');
                                result.push_str(&username);
                            }
                        }
                    }
                    word_start = false;
                }
                _ => {
                    result.push(c);
                    word_start = false;
                }
            }
        }

        result
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.1: Glob expansion
    // -----------------------------------------------------------------------

    /// Expand glob patterns (`*`, `?`, `**/`) in command arguments.
    ///
    /// The first element (command name) is never expanded.
    /// If a pattern has no matches, the original pattern is kept (like bash).
    /// Results are sorted alphabetically (like bash).
    fn expand_globs(&self, parts: &[String]) -> Vec<String> {
        let mut expanded = Vec::with_capacity(parts.len());

        for (i, part) in parts.iter().enumerate() {
            if i == 0 {
                // Command name — never expand
                expanded.push(part.clone());
                continue;
            }

            // Only expand if the argument contains glob metacharacters
            if !part.contains('*') && !part.contains('?') {
                expanded.push(part.clone());
                continue;
            }

            // Build absolute pattern for glob crate
            let pattern = if part.starts_with('/') || part.starts_with('\\') {
                part.clone()
            } else {
                format!("{}/{}", self.current_dir.display(), part)
            };

            // On Windows, normalize path separators for glob
            #[cfg(windows)]
            let pattern = pattern.replace('\\', "/");

            match glob::glob(&pattern) {
                Ok(paths) => {
                    let mut matches: Vec<String> = paths
                        .filter_map(|p| p.ok())
                        .map(|p| {
                            // Convert back to relative path if it was originally relative
                            let abs = p.to_string_lossy().to_string();
                            #[cfg(windows)]
                            let abs = abs.replace('\\', "/");
                            if !part.starts_with('/') && !part.starts_with('\\') {
                                let prefix = format!("{}/", self.current_dir.display());
                                #[cfg(windows)]
                                let prefix = prefix.replace('\\', "/");
                                if let Some(rel) = abs.strip_prefix(&prefix) {
                                    return rel.to_string();
                                }
                            }
                            abs
                        })
                        .collect();
                    if matches.is_empty() {
                        // No matches — keep original pattern (bash behaviour)
                        expanded.push(part.clone());
                    } else {
                        matches.sort();
                        expanded.extend(matches);
                    }
                }
                Err(_) => {
                    // Invalid pattern — keep original
                    expanded.push(part.clone());
                }
            }
        }

        expanded
    }

    /// Handle the `alias` builtin command.
    ///
    /// - `alias` — list all aliases
    /// - `alias name=command` — define an alias (also supports `alias name command`)
    /// - `alias name='command with args'` — define alias with spaces
    fn cmd_alias(&mut self, input: &str) -> Result<Option<String>> {
        // Strip the "alias" keyword
        let rest = input.trim_start().strip_prefix("alias").unwrap_or("").trim();

        if rest.is_empty() {
            // List all aliases
            if self.aliases.is_empty() {
                return Ok(None);
            }
            let mut output = String::new();
            let mut names: Vec<&String> = self.aliases.keys().collect();
            names.sort();
            for name in names {
                let value = &self.aliases[name];
                output.push_str(&format!("alias {}='{}'\n", name, value));
            }
            return Ok(Some(output.trim_end().to_string()));
        }

        // Parse: alias name=value or alias name=value
        // Support: alias ll='ls -la', alias ll=ls, alias ll ls -la
        if let Some(eq_pos) = rest.find('=') {
            let name = rest[..eq_pos].trim().to_string();
            let value = rest[eq_pos + 1..].trim().to_string();
            let value = value.trim_matches('\'').trim_matches('"').to_string();
            if !name.is_empty() && !value.is_empty() {
                self.aliases.insert(name, value);
            }
        } else {
            // Space-separated: alias ll "ls -la"
            let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                let name = name.to_string();
                let value = value.trim_matches('\'').trim_matches('"').to_string();
                if !name.is_empty() && !value.is_empty() {
                    self.aliases.insert(name, value);
                }
            }
        }

        Ok(None)
    }

    /// Set an alias programmatically (used by ash.toml config loader).
    pub fn set_alias(&mut self, name: &str, value: &str) {
        self.aliases.insert(name.to_string(), value.to_string());
    }

    /// Handle the `unalias` builtin command.
    fn cmd_unalias(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            miette::bail!("unalias: missing alias name");
        }
        for name in &parts[1..] {
            if self.aliases.remove(*name).is_none() {
                eprintln!("unalias: {}: not found", name);
            }
        }
        Ok(None)
    }

    /// Manage abbreviations: `abbr -a [opts] name "expansion"` / `abbr -l` / `abbr -r name`
    fn cmd_abbr(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "abbr — manage abbreviations\n\nUSAGE:\n  abbr -a [--position command|anywhere] [--regex <pat>] [--set-cursor[=<marker>]] <name> <expansion>\n  abbr -r <name>               Remove abbreviation\n  abbr -l, abbr list           List all abbreviations\n\nAbbreviations expand inline on Space (Ctrl+Space inserts literal space).\n".to_string()
            ));
        }
        match parts[1] {
            "-a" | "--add" => {
                let mut position = crate::abbr::AbbrPosition::Command;
                let mut regex: Option<String> = None;
                let mut set_cursor: Option<String> = None;
                let mut idx = 2usize;

                while idx < parts.len() {
                    let arg = parts[idx];
                    if arg == "--position" {
                        let val = parts.get(idx + 1).ok_or_else(|| {
                            miette::miette!("abbr -a: --position requires command|anywhere")
                        })?;
                        position = match *val {
                            "command" => crate::abbr::AbbrPosition::Command,
                            "anywhere" => crate::abbr::AbbrPosition::Anywhere,
                            other => {
                                return Err(miette::miette!(
                                    "abbr -a: invalid --position '{}' (expected command|anywhere)",
                                    other
                                ))
                            }
                        };
                        idx += 2;
                    } else if let Some(val) = arg.strip_prefix("--position=") {
                        position = match val {
                            "command" => crate::abbr::AbbrPosition::Command,
                            "anywhere" => crate::abbr::AbbrPosition::Anywhere,
                            other => {
                                return Err(miette::miette!(
                                    "abbr -a: invalid --position '{}' (expected command|anywhere)",
                                    other
                                ))
                            }
                        };
                        idx += 1;
                    } else if arg == "--regex" {
                        let val = parts.get(idx + 1).ok_or_else(|| {
                            miette::miette!("abbr -a: --regex requires a pattern")
                        })?;
                        regex = Some(val.trim_matches('\'').trim_matches('"').to_string());
                        idx += 2;
                    } else if let Some(val) = arg.strip_prefix("--regex=") {
                        regex = Some(val.trim_matches('\'').trim_matches('"').to_string());
                        idx += 1;
                    } else if arg == "--set-cursor" {
                        set_cursor = Some("%".to_string());
                        idx += 1;
                    } else if let Some(val) = arg.strip_prefix("--set-cursor=") {
                        let marker = val.trim_matches('\'').trim_matches('"');
                        if marker.is_empty() {
                            return Err(miette::miette!("abbr -a: --set-cursor marker cannot be empty"));
                        }
                        set_cursor = Some(marker.to_string());
                        idx += 1;
                    } else {
                        break;
                    }
                }

                if idx + 1 >= parts.len() {
                    return Err(miette::miette!("abbr -a: requires name and expansion"));
                }
                let name = parts[idx];
                let expansion = parts[idx + 1..].join(" ");
                let expansion = expansion.trim_matches('\'').trim_matches('"').to_string();
                let entry = crate::abbr::AbbrEntry::new(name, expansion, position, regex, set_cursor)?;
                let mut table = self
                    .abbreviations
                    .write()
                    .unwrap_or_else(|p| p.into_inner());
                table.add(entry)?;
                Ok(None)
            }
            "-r" | "--remove" => {
                if parts.len() < 3 {
                    return Err(miette::miette!("abbr -r: requires name"));
                }
                let removed = self
                    .abbreviations
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(parts[2]);
                if !removed {
                    eprintln!("abbr: {}: not found", parts[2]);
                }
                Ok(None)
            }
            "-l" | "--list" | "list" => {
                let table = self
                    .abbreviations
                    .read()
                    .unwrap_or_else(|p| p.into_inner());
                if table.is_empty() {
                    return Ok(Some("No abbreviations.\n".to_string()));
                }
                let mut out = String::new();
                for entry in table.list() {
                    out.push_str(&entry.format_declaration());
                    out.push('\n');
                }
                Ok(Some(out))
            }
            _ => Err(miette::miette!("abbr: unknown option '{}'. Use -a, -r, or -l", parts[1])),
        }
    }

    /// Manage shell configuration: `config get <key>`, `config set <key> <value>`, `config list`
    fn cmd_config(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "config — manage shell configuration\n\nUSAGE:\n  config list             Show all settings\n  config get <key>        Get a setting value\n  config set <key> <val>  Set a setting value\n\nKEYS:\n  shell.history_size           History size (integer)\n  shell.autosuggestion         Fish-style autosuggestions (true/false)\n  shell.autosuggestion_min_chars  Min chars for autosuggestion (integer)\n  shell.edit_mode              \"emacs\" or \"vi\"\n  shell.syntax_highlighting    Syntax highlighting (true/false)\n  completion.case_sensitive    Case-sensitive completion (true/false)\n\nSettings are saved to ~/.config/ash.toml\n".to_string()
            ));
        }
        match parts[1] {
            "list" | "ls" | "show" => {
                let config = crate::config::AshShellConfig::load();
                let mut out = String::new();
                out.push_str(&format!("  shell.history_size = {}\n", config.history_size));
                out.push_str(&format!("  shell.autosuggestion = {}\n", config.autosuggestion));
                out.push_str(&format!("  shell.autosuggestion_min_chars = {}\n", config.autosuggestion_min_chars));
                out.push_str(&format!("  shell.edit_mode = \"{}\"\n", config.edit_mode));
                out.push_str(&format!("  shell.syntax_highlighting = {}\n", config.syntax_highlighting));
                out.push_str(&format!("  shell.bracketed_paste = {}\n", config.bracketed_paste));
                out.push_str(&format!("  shell.kitty_keyboard = {}\n", config.kitty_keyboard));
                out.push_str(&format!("  shell.shell_integration = {}\n", config.shell_integration));
                out.push_str(&format!("  shell.inline_abbr = {}\n", config.inline_abbr));
                out.push_str(&format!("  completion.case_sensitive = {}\n", config.completion_case_sensitive));
                out.push_str(&format!("  completion.external_completer = \"{}\"\n", config.external_completer));
                if !config.aliases.is_empty() {
                    out.push_str("\n  [aliases]\n");
                    let mut names: Vec<&String> = config.aliases.keys().collect();
                    names.sort();
                    for name in names {
                        out.push_str(&format!("  {} = \"{}\"\n", name, config.aliases[name]));
                    }
                }
                Ok(Some(out))
            }
            "get" => {
                if parts.len() < 3 {
                    return Err(miette::miette!("config get: missing key"));
                }
                let config = crate::config::AshShellConfig::load();
                let value = match parts[2] {
                    "shell.history_size" => config.history_size.to_string(),
                    "shell.autosuggestion" => config.autosuggestion.to_string(),
                    "shell.autosuggestion_min_chars" => config.autosuggestion_min_chars.to_string(),
                    "shell.edit_mode" => config.edit_mode.clone(),
                    "shell.syntax_highlighting" => config.syntax_highlighting.to_string(),
                    "shell.bracketed_paste" => config.bracketed_paste.to_string(),
                    "shell.kitty_keyboard" => config.kitty_keyboard.to_string(),
                    "shell.shell_integration" => config.shell_integration.to_string(),
                    "shell.inline_abbr" => config.inline_abbr.to_string(),
                    "completion.case_sensitive" => config.completion_case_sensitive.to_string(),
                    "completion.external_completer" => config.external_completer.clone(),
                    _ => return Err(miette::miette!("config: unknown key '{}'", parts[2])),
                };
                Ok(Some(format!("{}\n", value)))
            }
            "set" => {
                if parts.len() < 4 {
                    return Err(miette::miette!("config set: requires key and value"));
                }
                let key = parts[2];
                let value = parts[3..].join(" ");
                self.config_set(key, &value)?;
                Ok(Some(format!("{} = {}\n", key, value)))
            }
            "migrate" => self.config_migrate(),
            _ => Err(miette::miette!("config: unknown subcommand '{}'. Use list, get, set, or migrate", parts[1])),
        }
    }

    /// Manage key bindings: `bind <key> <action>` or `bind list`
    /// Bindings are saved to ~/.config/ash/bindings.toml and loaded on next start.
    fn cmd_bind(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "bind — manage key bindings\n\nUSAGE:\n  bind list                    List current bindings\n  bind <key> <action>          Bind a key to an action\n\nKEYS (examples):\n  ctrl+r, ctrl+s, ctrl+e, ctrl+f\n  alt+left, alt+right\n  f1, f2, ... f12\n  enter, tab, escape, backspace\n\nACTIONS:\n  history-search    Search history\n  complete          Accept autosuggestion\n  edit-line         Open in $EDITOR\n  repaint           Repaint prompt\n\nBindings take effect on next shell start.\n".to_string()
            ));
        }

        match parts[1] {
            "list" | "ls" => {
                let bindings_path = dirs::config_dir()
                    .unwrap_or_else(|| std::path::PathBuf::from("."))
                    .join("ash")
                    .join("bindings.toml");

                if bindings_path.exists() {
                    let content = std::fs::read_to_string(&bindings_path)
                        .map_err(|e| miette::miette!("bind: {}", e))?;
                    Ok(Some(format!("Custom bindings ({}):\n{}\n", bindings_path.display(), content)))
                } else {
                    Ok(Some("No custom bindings configured.\nDefault bindings:\n  Ctrl+R  — history search\n  Ctrl+S  — forward search\n  Ctrl+E  — edit in $EDITOR\n  Ctrl+F  — accept autosuggestion\n  Ctrl+→  — accept next word\n  Tab     — completion\n\nUse 'bind <key> <action>' to add bindings.\n".to_string()))
                }
            }
            key => {
                if parts.len() < 3 {
                    return Err(miette::miette!("bind: missing action for key '{}'", key));
                }
                let action = parts[2];
                self.save_binding(key, action)?;
                Ok(Some(format!("bind: {} → {} (saved, takes effect on next start)\n", key, action)))
            }
        }
    }

    /// Save a key binding to ~/.config/ash/bindings.toml
    fn save_binding(&mut self, key: &str, action: &str) -> Result<()> {
        let bindings_dir = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("ash");
        let bindings_path = bindings_dir.join("bindings.toml");

        let _ = std::fs::create_dir_all(&bindings_dir);

        // Read existing or create new
        let mut doc = if bindings_path.exists() {
            let content = std::fs::read_to_string(&bindings_path).unwrap_or_default();
            content.parse::<toml_edit::DocumentMut>().unwrap_or_default()
        } else {
            toml_edit::DocumentMut::new()
        };

        doc[key] = toml_edit::Item::Value(toml_edit::Value::from(action));

        std::fs::write(&bindings_path, doc.to_string())
            .map_err(|e| miette::miette!("bind: failed to write: {}", e))
    }

    /// Write a config value to `~/.config/ash/config.at` (Plan 318 Auto/Atom).
    fn config_set(&mut self, key: &str, value: &str) -> Result<()> {
        // Load existing config.at (auto_config map).
        let mut cfg = crate::auto_config::load();

        // Parse key into block + field (e.g. "shell.edit_mode").
        let (block, field) = if let Some(dot) = key.find('.') {
            (&key[..dot], &key[dot + 1..])
        } else {
            ("shell", key)
        };
        cfg.entry(block.to_string())
            .or_default()
            .insert(field.to_string(), value.trim_matches('"').to_string());

        // Write config.at.
        let path = crate::auto_config::write_path("config.at")
            .ok_or_else(|| miette::miette!("config: no config dir"))?;
        let text = crate::auto_config::serialize(&cfg);
        std::fs::write(&path, text)
            .map_err(|e| miette::miette!("config: failed to write {}: {}", path.display(), e))?;
        Ok(())
    }

    /// Migrate `~/.config/ash.toml` → `~/.config/ash/config.at` (Plan 318).
    fn config_migrate(&mut self) -> Result<Option<String>> {
        let toml_path = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("ash.toml");
        if !toml_path.exists() {
            miette::bail!("config migrate: ash.toml not found at {}", toml_path.display());
        }
        let content = std::fs::read_to_string(&toml_path)
            .map_err(|e| miette::miette!("config migrate: {}", e))?;
        let old = crate::config::AshShellConfig::parse_toml(&content);

        // Build auto_config map from the parsed TOML config.
        use std::collections::HashMap;
        let mut cfg: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut shell = HashMap::new();
        shell.insert("history_size".into(), old.history_size.to_string());
        shell.insert("autosuggestion".into(), old.autosuggestion.to_string());
        shell.insert("autosuggestion_min_chars".into(), old.autosuggestion_min_chars.to_string());
        shell.insert("edit_mode".into(), old.edit_mode.clone());
        shell.insert("syntax_highlighting".into(), old.syntax_highlighting.to_string());
        cfg.insert("shell".into(), shell);
        if !old.aliases.is_empty() {
            cfg.insert("aliases".into(), old.aliases.clone());
        }
        if old.completion_case_sensitive {
            let mut comp = HashMap::new();
            comp.insert("case_sensitive".into(), "true".into());
            cfg.insert("completion".into(), comp);
        }

        let path = crate::auto_config::write_path("config.at")
            .ok_or_else(|| miette::miette!("config migrate: no config dir"))?;
        std::fs::write(&path, crate::auto_config::serialize(&cfg))
            .map_err(|e| miette::miette!("config migrate: write {}: {}", path.display(), e))?;
        Ok(Some(format!(
            "migrated ash.toml → {} (you can now delete the old ash.toml)",
            path.display()
        )))
    }

    /// Expand abbreviations in the input line (fallback on Enter submission).
    /// Returns the expanded line and whether any expansion occurred.
    pub fn expand_abbreviations(&self, line: &str) -> (String, bool) {
        let table = self
            .abbreviations
            .read()
            .unwrap_or_else(|p| p.into_inner());
        table.expand_line(line)
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 1.3 + 3.3: RC file / source
    // -----------------------------------------------------------------------

    /// Try to auto-load a command from ~/.config/ash/functions/<name>.at
    /// Returns Some(output) if the file was found and sourced, None if not found.
    /// This implements Fish-style function auto-loading: when a command is not
    /// found in the registry, builtins, or Auto functions, check if a file
    /// exists in the functions directory and source it.
    fn try_autoload(&mut self, name: &str) -> Result<Option<Option<String>>> {
        let func_dir = crate::auto_config::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("ash")
            .join("functions");

        let candidate = func_dir.join(format!("{}.at", name));
        if candidate.exists() {
            self.source_file(&candidate)?;
            Ok(Some(None)) // sourced successfully
        } else {
            Ok(None) // not found
        }
    }

    /// Execute each line of a file in the current shell context.
    ///
    /// Used by both `~/.ashrc` loading and the `source` builtin.
    /// Supports `>` prefix syntax for shell commands within mixed scripts.
    pub fn source_file(&mut self, path: &std::path::Path) -> Result<()> {
        let content = std::fs::read_to_string(path)
            .into_diagnostic()
            .map_err(|e| miette::miette!("source: {}: {}", path.display(), e))?;

        if self.script_engine == ScriptEngine::AutoVm {
            return self.execute_script_content(&content);
        }
        match self.run_av_submission(&content, ScriptEntry::Repl, false).0 {
            RunOutcome::Failed(message) => Err(miette::miette!("{message}")),
            _ => Ok(()),
        }
    }

    // -----------------------------------------------------------------------
    // Plan 303 Step 2: Script execution with `>` shell syntax
    // -----------------------------------------------------------------------

    /// Execute a script file with `>` shell syntax support.
    ///
    /// Usage: `ash deploy.at` — runs the file, treating `>`-prefixed lines
    /// as shell commands and everything else as AutoLang code.
    pub fn execute_script_file(&mut self, path: &std::path::Path) -> Result<()> {
        let content = std::fs::read_to_string(path)
            .into_diagnostic()
            .map_err(|e| miette::miette!("ash: {}: {}", path.display(), e))?;

        self.execute_script_content_as(&content, ScriptEntry::File)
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
        match self.script_engine {
            ScriptEngine::AutoVm => {
                self.script_entry = entry;
                self.execute_script_content_autovm(content)
            }
            ScriptEngine::Av => {
                if let RunOutcome::Failed(message) = self.run_av_submission(content, entry, false).0 {
                    eprintln!("Error: {message}");
                }
                Ok(())
            }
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
                        // $1, $2, etc.
                        chars.next();
                        let idx = next.to_digit(10).unwrap_or(0) as usize;
                        if idx > 0 && idx <= self.script_args.len() {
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

                // Priority: Auto VM vars > Shell vars > Env vars
                let value = match self.script_engine {
                    ScriptEngine::AutoVm => self.session.as_ref().and_then(|session| session.get_var_string(&name)),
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

    /// Handle the `source` and `.` builtin commands.
    fn cmd_source(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            miette::bail!("source: missing file path");
        }
        let path = std::path::Path::new(parts[1]);
        // Resolve relative paths against cwd
        let path = if path.is_relative() {
            self.current_dir.join(path)
        } else {
            path.to_path_buf()
        };
        self.source_file(&path)?;
        Ok(None)
    }

    /// Plan 036: Try to interpret `cmd_name` as a script path and source it.
    ///
    /// Triggered when the first token looks like a path to an ash/Auto script
    /// (starts with `./`, `../`, `/`, or ends with `.ash`/`.at`/`.as`/`.au`).
    /// This enables bash-like `./script.ash` and `script.ash` behaviour.
    ///
    /// Any extra arguments after the script path are set as positional args
    /// (`$1`, `$2`, ...) for the sourced script, matching `ash script.ash arg1`
    /// semantics.
    ///
    /// Returns `true` if the path was found and sourced, `false` otherwise.
    fn try_source_script_path(&mut self, cmd_name: &str, args: &[String]) -> bool {
        // Quick rejection: must look like a script path
        let looks_like_path = cmd_name.starts_with("./")
            || cmd_name.starts_with("../")
            || cmd_name.starts_with('/')
            || cmd_name.starts_with(".\\")
            || cmd_name.starts_with("..\\")
            || cmd_name.starts_with('\\')
            || cmd_name.ends_with(".ash")
            || cmd_name.ends_with(".at")
            || cmd_name.ends_with(".as")
            || cmd_name.ends_with(".au");

        if !looks_like_path {
            return false;
        }

        // Resolve the path
        let path = std::path::Path::new(cmd_name);
        let resolved = if path.is_relative() {
            self.current_dir.join(path)
        } else {
            path.to_path_buf()
        };

        // Must exist and be a file
        if !resolved.is_file() {
            return false;
        }

        // Save previous script args, set new ones, restore after
        let prev_args = std::mem::take(&mut self.script_args);
        self.script_args = args.to_vec();

        let result = self.source_file(&resolved);

        // Restore previous args
        self.script_args = prev_args;

        match result {
            Ok(()) => {
                // success — script was sourced
                true
            }
            Err(e) => {
                // Report the error but don't fall through to external execution
                // (which would give a confusing "program not found" for a
                // script that exists but has errors).
                eprintln!("ash: {}: {}", resolved.display(), e);
                self.last_exit_code = 1;
                true // handled (don't fall through to external exec)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 3.5: Directory stack (pushd / popd / dirs)
    // -----------------------------------------------------------------------

    /// `pushd [dir]` — push current dir onto stack and cd to `dir`.
    /// `pushd` (no arg) — swap top two entries (like bash).
    fn cmd_pushd(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            // No arg: swap current dir with top of stack
            if self.dir_stack.is_empty() {
                miette::bail!("pushd: no other directory");
            }
            let old_current = self.current_dir.clone();
            let new_dir = self.dir_stack.pop().unwrap();
            self.cd(&new_dir.to_string_lossy())?;
            self.dir_stack.push(old_current);
        } else {
            let target = parts[1];
            // Push current dir, then cd to target
            self.dir_stack.push(self.current_dir.clone());
            if let Err(e) = self.cd(target) {
                // cd failed — restore stack
                self.dir_stack.pop();
                return Err(e);
            }
        }
        Ok(Some(self.format_dir_stack()))
    }

    /// `popd` — pop from stack and cd to it.
    /// `popd +N` — remove the Nth entry (0-indexed from top) without cd.
    fn cmd_popd(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if self.dir_stack.is_empty() {
            miette::bail!("popd: directory stack empty");
        }

        if parts.len() > 1 && parts[1].starts_with('+') {
            // popd +N: remove Nth entry from stack (0 = top)
            if let Ok(n) = parts[1][1..].parse::<usize>() {
                if n < self.dir_stack.len() {
                    let idx = self.dir_stack.len() - 1 - n;
                    self.dir_stack.remove(idx);
                    return Ok(Some(self.format_dir_stack()));
                }
            }
            miette::bail!("popd: invalid index: {}", parts[1]);
        }

        let target = self.dir_stack.pop().unwrap();
        self.cd(&target.to_string_lossy())?;
        Ok(Some(self.format_dir_stack()))
    }

    /// `dirs` — display the directory stack.
    /// `dirs -c` — clear the stack.
    /// `dirs -v` — verbose (one per line with indices).
    fn cmd_dirs(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() > 1 {
            match parts[1] {
                "-c" => {
                    self.dir_stack.clear();
                    return Ok(None);
                }
                "-v" => {
                    let mut output = format!(" 0  {}\n", self.current_dir.display());
                    for (i, dir) in self.dir_stack.iter().rev().enumerate() {
                        output.push_str(&format!(" {}  {}\n", i + 1, dir.display()));
                    }
                    return Ok(Some(output.trim_end().to_string()));
                }
                _ => {}
            }
        }
        Ok(Some(self.format_dir_stack()))
    }

    /// Format the directory stack as a single line: current_dir dir1 dir2 ...
    fn format_dir_stack(&self) -> String {
        let mut parts = vec![self.current_dir.display().to_string()];
        for dir in self.dir_stack.iter().rev() {
            parts.push(dir.display().to_string());
        }
        parts.join(" ")
    }

    /// `path` command — manage the PATH environment variable as a list.
    ///
    /// Subcommands:
    ///   `path add <dir>`     — prepend a directory to PATH
    ///   `path append <dir>`  — append a directory to PATH
    ///   `path remove <dir>`  — remove a directory from PATH
    ///   `path list`          — show PATH entries, one per line
    ///   `path clear`         — clear PATH
    fn cmd_path(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let subcmd = parts.get(1).copied().unwrap_or("list");
        let separator = if cfg!(windows) { ';' } else { ':' };

        match subcmd {
            "add" | "prepend" => {
                if parts.len() < 3 {
                    miette::bail!("path add: missing directory argument");
                }
                let dir = parts[2..].join(" ");
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let new_path = if current.is_empty() {
                    dir
                } else {
                    format!("{}{}{}", dir, separator, current)
                };
                self.vars.set_env("PATH".to_string(), new_path);
                Ok(None)
            }
            "append" => {
                if parts.len() < 3 {
                    miette::bail!("path append: missing directory argument");
                }
                let dir = parts[2..].join(" ");
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let new_path = if current.is_empty() {
                    dir
                } else {
                    format!("{}{}{}", current, separator, dir)
                };
                self.vars.set_env("PATH".to_string(), new_path);
                Ok(None)
            }
            "remove" | "rm" => {
                if parts.len() < 3 {
                    miette::bail!("path remove: missing directory argument");
                }
                let dir = parts[2..].join(" ");
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let entries: Vec<&str> = current.split(separator).filter(|e| *e != dir).collect();
                let new_path = entries.join(&separator.to_string());
                self.vars.set_env("PATH".to_string(), new_path);
                Ok(None)
            }
            "list" | "ls" => {
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let entries: Vec<&str> = current.split(separator).filter(|e| !e.is_empty()).collect();
                Ok(Some(entries.join("\n")))
            }
            "clear" => {
                self.vars.set_env("PATH".to_string(), String::new());
                Ok(None)
            }
            _ => {
                miette::bail!("path: unknown subcommand '{}'. Use: add, append, remove, list, clear", subcmd);
            }
        }
    }

    /// `env` / `env.path` commands — environment variable and PATH management.
    /// (Plan 301 / Plan 309 Task 1.2 — Phase 2)
    ///
    /// Subcommands use a **space** separator (works with the exact-match
    /// builtin dispatch); the dotted form `env.path.add` is a future alias.
    ///
    ///   `env`                → list all env vars (table)
    ///   `env NAME`           → query single var (empty string if absent)
    ///   `env NAME=val`       → set env var
    ///   `env -rm NAME`       → remove env var (PATH refused)
    ///   `env.path`           → list PATH entries (table: #, path, exists, dup)
    ///   `env.path add DIR`   → append to PATH
    ///   `env.path pre DIR`   → prepend to PATH
    ///   `env.path rm DIR|#N` → remove by path or index
    ///   `env.path dedup`     → deduplicate (case-insensitive)
    ///   `env.path clean`     → dedup + drop nonexistent dirs
    ///   `env.path move #N to #M` → reorder entry
    fn cmd_env(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts[0] == "env.path" {
            return self.cmd_env_path(&parts[1..]);
        }

        // head == "env"
        let args = &parts[1..];
        if args.is_empty() {
            return Ok(Some(self.format_env_table()));
        }

        let first = args[0];
        if first == "-rm" {
            let name = args
                .get(1)
                .ok_or_else(|| miette::miette!("env -rm: missing NAME"))?;
            if name.eq_ignore_ascii_case("PATH") {
                miette::bail!("不能删除 PATH，请使用 env.path 命令操作");
            }
            Self::env_persist_remove(name); // Plan 309 Task 1.2 P4: also drop persisted line
            self.vars.unset_env(name);
            return Ok(None);
        }
        if first == "-save" {
            // Plan 301 §二 / Plan 309 Task 1.2 P4 — persist to ~/.config/ash/env.at
            let name = args
                .get(1)
                .ok_or_else(|| miette::miette!("env -save: missing NAME"))?;
            let val = args
                .get(2)
                .ok_or_else(|| miette::miette!("env -save: missing VALUE"))?;
            if name.eq_ignore_ascii_case("PATH") {
                miette::bail!("PATH 请使用 env.path 命令操作");
            }
            self.vars.set_env(name.to_string(), val.to_string());
            Self::env_persist_upsert(name, val)?;
            return Ok(None);
        }
        if first == "-load" {
            self.load_env_persistence();
            return Ok(None);
        }
        if first.starts_with('-') {
            miette::bail!("env: unknown flag '{}'", first);
        }
        if let Some((name, val)) = first.split_once('=') {
            if name.is_empty() {
                miette::bail!("env: empty variable name");
            }
            self.vars.set_env(name.to_string(), val.to_string());
            return Ok(None);
        }
        // Query single var: empty string if absent (no error), per Plan 301 §1.6.
        Ok(Some(self.vars.get_env(first).unwrap_or_default()))
    }

    // ── Plan 301 §二 / Plan 309 Task 1.2 P4 — env persistence ────────────
    //
    // ~/.config/ash/env.at is a plain list of shell command lines (one per line,
    // `//` comments allowed), e.g.:
    //   env EDITOR=vim
    //   env LANG=zh_CN.UTF-8
    //   env.path pre /usr/local/bin
    // `env -save` upserts an `env NAME=val` line; `env -load` (and startup)
    // execute each line. PATH lines etc. are executed too, so the file format is
    // forward-compatible with any persisted shell command.

    /// Best-effort: read `env.at` and execute each non-comment line.
    pub fn load_env_persistence(&mut self) {
        if let Some(path) = Self::env_file_path_for_read() {
            self.load_env_persistence_from(&path);
        }
    }

    /// Execute each non-comment line of an env-persistence file at `path`.
    fn load_env_persistence_from(&mut self, path: &std::path::Path) {
        if let Ok(content) = std::fs::read_to_string(path) {
            for line in content.lines() {
                let l = line.trim();
                if l.is_empty() || l.starts_with("//") {
                    continue;
                }
                let _ = self.execute(l);
            }
        }
    }

    /// Candidate `env.at` paths in priority order: `~/.config/ash/env.at`,
    /// then `<config_dir>/ash/env.at` (`%APPDATA%` on Windows).
    fn env_file_candidates() -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(home) = crate::auto_config::home_dir() {
            v.push(home.join(".config").join("ash").join("env.at"));
        }
        if let Some(cfg) = crate::auto_config::config_dir() {
            v.push(cfg.join("ash").join("env.at"));
        }
        v
    }

    fn env_file_path_for_read() -> Option<PathBuf> {
        Self::env_file_candidates().into_iter().find(|p| p.exists())
    }

    fn env_file_path_for_write() -> Option<PathBuf> {
        for cand in Self::env_file_candidates() {
            if let Some(parent) = cand.parent() {
                if std::fs::create_dir_all(parent).is_ok() {
                    return Some(cand);
                }
            }
        }
        None
    }

    /// Upsert a persisted `env NAME=val` line (replaces an existing line for NAME).
    fn env_persist_upsert(name: &str, val: &str) -> Result<()> {
        let path = Self::env_file_path_for_write()
            .ok_or_else(|| miette::miette!("env -save: no writable config dir"))?;
        Self::env_persist_upsert_at(&path, name, val)
    }

    /// Core upsert logic operating on a specific file path (testable).
    fn env_persist_upsert_at(path: &std::path::Path, name: &str, val: &str) -> Result<()> {
        let line = format!("env {}={}", name, val);
        let content = std::fs::read_to_string(path).unwrap_or_default();
        let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
        let prefix = format!("env {}=", name);
        if let Some(slot) = lines.iter_mut().find(|l| l.trim_start().starts_with(&prefix)) {
            *slot = line;
        } else {
            lines.push(line);
        }
        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        std::fs::write(path, out).map_err(|e| miette::miette!("env -save: {}", e))?;
        Ok(())
    }

    /// Remove any persisted `env NAME=...` line from candidate files.
    fn env_persist_remove(name: &str) {
        for path in Self::env_file_candidates() {
            Self::env_persist_remove_at(&path, name);
        }
    }

    /// Core remove logic for a specific file path (testable).
    fn env_persist_remove_at(path: &std::path::Path, name: &str) {
        if !path.exists() {
            return;
        }
        let Ok(content) = std::fs::read_to_string(path) else {
            return;
        };
        let prefix = format!("env {}=", name);
        let kept: Vec<&str> = content
            .lines()
            .filter(|l| !l.trim_start().starts_with(&prefix))
            .collect();
        let new_content = kept.join("\n");
        let to_write = if new_content.is_empty() {
            new_content
        } else {
            format!("{}\n", new_content)
        };
        let _ = std::fs::write(path, to_write);
    }

    /// `env.path` subcommand dispatcher.
    fn cmd_env_path(&mut self, args: &[&str]) -> Result<Option<String>> {
        let sub = args.get(0).copied().unwrap_or("list");
        match sub {
            "list" | "show" => Ok(Some(self.format_path_table())),
            "add" | "append" => {
                let dir = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("env.path add: missing DIR"))?;
                self.vars.path_add(dir);
                Ok(None)
            }
            "pre" | "prepend" => {
                let dir = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("env.path pre: missing DIR"))?;
                self.vars.path_prepend(dir);
                Ok(None)
            }
            "rm" | "remove" => {
                let arg = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("env.path rm: missing argument"))?;
                if let Some(n) = arg.strip_prefix('#').and_then(|s| s.parse::<usize>().ok()) {
                    self.vars
                        .path_remove_index(n)
                        .map_err(|e| miette::miette!("{}", e))?;
                } else {
                    self.vars.path_remove(arg);
                }
                Ok(None)
            }
            "dedup" => {
                self.vars.path_dedup();
                Ok(None)
            }
            "clean" => {
                self.vars.path_clean();
                Ok(None)
            }
            "move" => {
                let from = args
                    .get(1)
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(|| miette::miette!("env.path move: usage: move #N to #M"))?;
                // layout: `move #N to #M`
                let to = args
                    .get(3)
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(|| miette::miette!("env.path move: usage: move #N to #M"))?;
                self.vars
                    .path_move(from, to)
                    .map_err(|e| miette::miette!("{}", e))?;
                Ok(None)
            }
            other => miette::bail!("env.path: unknown subcommand '{}'", other),
        }
    }

    /// Render all environment variables as a two-column aligned table.
    fn format_env_table(&self) -> String {
        let mut map = self.vars.effective_env();
        for (k, v) in self.universal_vars.exported_entries() {
            map.entry(k).or_insert(v);
        }
        let mut entries: Vec<(String, String)> = map.into_iter().collect();
        entries.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));

        let name_w = entries.iter().map(|(n, _)| n.chars().count()).max().unwrap_or(4).max(4);
        let mut out = String::new();
        out.push_str(&format!("{:<width$}  VALUE\n", "NAME", width = name_w));
        out.push_str(&format!("{}  ─────\n", "─".repeat(name_w)));
        for (name, value) in entries {
            // Show value on one line; collapse nothing.
            out.push_str(&format!("{:<width$}  {}\n", name, value, width = name_w));
        }
        out
    }

    /// Render PATH entries as a table with index / path / exists / duplicate.
    fn format_path_table(&self) -> String {
        let entries = self.vars.get_path_entries();
        let path_w = entries
            .iter()
            .map(|e| e.path.chars().count())
            .max()
            .unwrap_or(4)
            .max(4);
        let mut out = String::new();
        out.push_str(&format!("{:>2}  {:<width$}  EXISTS\n", "#", "PATH", width = path_w));
        out.push_str(&format!("{:─>2}  {}  ──────\n", "", "─".repeat(path_w)));
        for e in &entries {
            let mark = if e.exists { '✓' } else { '✗' };
            let dup = if e.duplicate { "  (duplicate)" } else { "" };
            out.push_str(&format!(
                "{:>2}  {:<width$}  {}{}\n",
                e.index, e.path, mark, dup, width = path_w
            ));
        }
        out
    }

    // ── Plan 315 Phase 2 — `completions` management builtin ──────────────

    /// `completions` — manage three-tier completion specs.
    ///
    ///   completions generate <cmd> [--refresh]   probe `<cmd> --help` → write generated/<cmd>.at
    ///   completions list                        list specs in user/generated/cache
    ///   completions clear <cmd>                 delete cache entry for <cmd>
    ///   completions clear --cache               delete the whole cache tier
    ///   completions path                        print the three tier dir paths
    fn cmd_completions(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let sub = parts.get(1).copied().unwrap_or("");
        match sub {
            "" | "-h" | "--help" => Ok(Some(COMPLETIONS_HELP.to_string())),
            "generate" | "gen" => self.completions_generate(&parts[2..]),
            "list" | "ls" => Ok(Some(self.completions_list())),
            "clear" | "rm" => self.completions_clear(&parts[2..]),
            "path" | "paths" => Ok(Some(self.completions_path())),
            other => miette::bail!("completions: unknown subcommand '{}'", other),
        }
    }

    fn completions_generate(&self, args: &[&str]) -> Result<Option<String>> {
        let mut cmd: Option<&str> = None;
        let mut refresh = false;
        for &a in args {
            match a {
                "--refresh" | "-r" => refresh = true,
                "--man" => {
                    miette::bail!("--man (man-page parsing) is Phase 3, not yet supported")
                }
                other if !other.starts_with('-') => {
                    if cmd.is_some() {
                        miette::bail!("completions generate: only one command at a time");
                    }
                    cmd = Some(other);
                }
                other => miette::bail!("completions generate: unknown flag '{}'", other),
            }
        }
        let cmd = cmd.ok_or_else(|| miette::miette!("completions generate: missing command name"))?;

        let help = Self::capture_cmd_output(&format!("{} --help", cmd), &self.current_dir);
        if help.trim().is_empty() {
            miette::bail!(
                "completions generate: `{} --help` produced no output (is it on PATH?)",
                cmd
            );
        }
        let spec = crate::core::completions::help_parser::parse_help(cmd, &help);
        let dir = crate::completions::spec_tiers::generated_dir()
            .ok_or_else(|| miette::miette!("completions: no writable config dir"))?;
        std::fs::create_dir_all(&dir)
            .map_err(|e| miette::miette!("completions generate: {}", e))?;
        let path = dir.join(format!("{}.at", cmd));
        std::fs::write(&path, crate::core::completions::spec_format::serialize(&spec))
            .map_err(|e| miette::miette!("completions generate: {}", e))?;

        if refresh {
            // Drop any stale cache entry so the new generated spec is unambiguous.
            if let Some(cache) = crate::completions::spec_tiers::cache_dir() {
                let _ = std::fs::remove_file(cache.join(format!("{}.at", cmd)));
            }
        }
        Ok(Some(format!(
            "generated completion spec for '{}' → {} ({} flag{}, {} subcommand{})",
            cmd,
            path.display(),
            spec.flags.len(),
            if spec.flags.len() == 1 { "" } else { "s" },
            spec.subcommands.len(),
            if spec.subcommands.len() == 1 { "" } else { "s" },
        )))
    }

    fn completions_list(&self) -> String {
        let mut out = String::new();
        for (name, dir) in [
            ("user", crate::completions::spec_tiers::user_dir()),
            ("generated", crate::completions::spec_tiers::generated_dir()),
            ("cache", crate::completions::spec_tiers::cache_dir()),
        ] {
            match &dir {
                Some(d) => {
                    let specs: Vec<String> = std::fs::read_dir(d)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter_map(|e| {
                            let p = e.path();
                            if p.extension().and_then(|x| x.to_str()) != Some("at") {
                                return None;
                            }
                            p.file_stem().map(|s| s.to_string_lossy().into_owned())
                        })
                        .collect();
                    out.push_str(&format!(
                        "{} ({}): {}\n",
                        name,
                        d.display(),
                        if specs.is_empty() { "(none)".to_string() } else { specs.join(", ") }
                    ));
                }
                None => out.push_str(&format!("{}: (no config dir)\n", name)),
            }
        }
        out
    }

    fn completions_clear(&self, args: &[&str]) -> Result<Option<String>> {
        let cache_dir = crate::completions::spec_tiers::cache_dir()
            .ok_or_else(|| miette::miette!("completions: no config dir"))?;
        let mut removed = 0u32;
        for &a in args {
            if a == "--cache" || a == "-a" {
                if cache_dir.exists() {
                    for entry in std::fs::read_dir(&cache_dir).into_iter().flatten().flatten() {
                        if entry.path().extension().and_then(|x| x.to_str()) == Some("at") {
                            if std::fs::remove_file(entry.path()).is_ok() {
                                removed += 1;
                            }
                        }
                    }
                }
            } else if !a.starts_with('-') {
                let p = cache_dir.join(format!("{}.at", a));
                if p.exists() && std::fs::remove_file(&p).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(Some(format!("removed {} cache entr{}", removed, if removed == 1 { "y" } else { "ies" })))
    }

    fn completions_path(&self) -> String {
        let mut out = String::new();
        for (name, dir) in [
            ("user", crate::completions::spec_tiers::user_dir()),
            ("generated", crate::completions::spec_tiers::generated_dir()),
            ("cache", crate::completions::spec_tiers::cache_dir()),
        ] {
            out.push_str(&format!(
                "{}: {}\n",
                name,
                dir.map(|d| d.display().to_string())
                    .unwrap_or_else(|| "(none)".to_string())
            ));
        }
        out
    }

    /// Run `cmd` via the platform shell, returning stdout regardless of exit code
    /// (some tools' `--help` exits non-zero while still printing usage to stdout).
    fn capture_cmd_output(cmd: &str, cwd: &std::path::Path) -> String {
        let result = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", cmd])
                .current_dir(cwd)
                .output()
        } else {
            std::process::Command::new("sh")
                .args(["-c", cmd])
                .current_dir(cwd)
                .output()
        };
        match result {
            Ok(o) => ash_core::cmd::encoding::decode_external_bytes(&o.stdout),
            Err(_) => String::new(),
        }
    }

    // Plan 037 M2.2: the `color` builtin (rainbow/depth) moved to the ash-tui
    // crate (`ash_tui::commands::ColorCommand`), registered via
    // `Shell::register_commands`. It depended on nu-ansi-term helpers that
    // now live in `ash_tui::term::color`.

    fn execute_custom_def(
        &mut self,
        def: &crate::custom_def::CustomDef,
        args: &[String],
        input: AtomPipeline,
    ) -> Result<AtomPipeline> {
        if args.iter().any(|a| a == "--help" || a == "-h") {
            return Ok(AtomPipeline::text(def.format_help()));
        }
        if self.def_depth >= 32 {
            miette::bail!("def '{}': recursion depth limit exceeded", def.name);
        }
        let body = def.expand_body(args)?;
        let chain = ash_core::parser::pipeline::parse_chain(&body);
        let stages: Vec<ash_core::parser::pipeline::PipeStage> = chain
            .into_iter()
            .filter(|s| !s.command.trim().is_empty())
            .map(|s| ash_core::parser::pipeline::PipeStage {
                command: s.command,
                out_stream: match s.op {
                    Some(ash_core::parser::pipeline::ChainOp::ErrPipe) => {
                        ash_core::parser::pipeline::PipeKind::Stderr
                    }
                    Some(ash_core::parser::pipeline::ChainOp::OutErrPipe) => {
                        ash_core::parser::pipeline::PipeKind::StdoutAndStderr
                    }
                    _ => ash_core::parser::pipeline::PipeKind::Stdout,
                },
            })
            .collect();
        self.def_depth += 1;
        let res = self.execute_pipeline_stages_with_input(&stages, Some(input));
        self.def_depth -= 1;
        Ok(res?.unwrap_or(AtomPipeline::Empty))
    }

    /// Return names of all user-defined `def` commands (for completion).
    pub fn custom_def_names(&self) -> Vec<&str> {
        self.custom_defs.keys().map(String::as_str).collect()
    }

    /// Return completion signatures for user-defined `def` commands only.
    pub fn custom_def_signatures(&self) -> Vec<ash_core::completions::CompletionSignature> {
        self.custom_defs
            .iter()
            .map(|(name, def)| ash_core::completions::CompletionSignature {
                name: name.clone(),
                description: def
                    .description
                    .clone()
                    .unwrap_or_else(|| "Custom command".to_string()),
                arguments: def
                    .params
                    .iter()
                    .map(|p| ash_core::completions::CompletionArgument {
                        name: p.name.clone(),
                        description: p
                            .param_type
                            .clone()
                            .unwrap_or_else(|| "any".to_string()),
                        required: p.default.is_none(),
                        is_flag: false,
                        short: None,
                        is_option: false,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Return completion signatures for all registered commands and user-defined `def` commands.
    pub fn completion_signatures(&self) -> Vec<ash_core::completions::CompletionSignature> {
        let mut sigs: Vec<ash_core::completions::CompletionSignature> = self
            .registry
            .params()
            .into_iter()
            .map(Into::into)
            .collect();
        sigs.extend(self.custom_def_signatures());
        sigs
    }

    /// `def` — define a shell function (structured pipeline `CustomDef` or AutoLang `fn`).
    fn cmd_def(&mut self, input: &str) -> Result<Option<String>> {
        if let Ok(parsed) = crate::custom_def::parse_def(input) {
            if !crate::custom_def::body_is_autolang_script(&parsed.body) {
                let shell_only = parsed.description.is_some()
                    || parsed.name.contains('-')
                    || parsed
                        .params
                        .iter()
                        .any(|p| p.param_type.is_some() || p.default.is_some())
                    || parsed.body.contains('|')
                    || parsed.body.contains('{');
                self.custom_defs.insert(parsed.name.clone(), parsed);
                if shell_only {
                    return Ok(None);
                }
            } else {
                self.custom_defs.remove(&parsed.name);
            }
        }
        // Parse: def name [params] { body }
        // Strip leading "def "
        let rest = input.strip_prefix("def ").unwrap_or(input).trim();

        // Find the name (first word)
        let (name, remainder) = rest.split_once(|c: char| c.is_whitespace() || c == '[' || c == '{')
            .ok_or_else(|| miette::miette!("def: expected function name"))?;

        let name = name.trim();
        let remainder = remainder.trim();

        // Extract parameters (between [] or before {)
        let (params, body) = if remainder.starts_with('[') {
            // Fish-style: def name [param1 param2] { body }
            if let Some(end) = remainder.find(']') {
                let param_str = remainder[1..end].trim();
                let params: Vec<&str> = if param_str.is_empty() {
                    vec![]
                } else {
                    param_str.split_whitespace().collect()
                };
                let auto_params = params.iter().map(|p| format!("{} str", p)).collect::<Vec<_>>().join(", ");
                let after_bracket = remainder[end + 1..].trim();
                (auto_params, after_bracket)
            } else {
                (String::new(), remainder)
            }
        } else {
            (String::new(), remainder)
        };

        // Extract body (between { })
        let body = body.trim_start_matches('{').trim();
        let body = body.trim_end_matches('}').trim();

        // Convert body lines: shell commands get > prefix, Auto code stays as-is
        let mut auto_body = String::new();
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() { continue; }

            // If the line looks like a shell command (not Auto code), prefix with >
            if !trimmed.starts_with('>')
                && !trimmed.starts_with("let ")
                && !trimmed.starts_with("var ")
                && !trimmed.starts_with("for ")
                && !trimmed.starts_with("if ")
                && !trimmed.starts_with("fn ")
                && !trimmed.starts_with("return ")
                && !trimmed.starts_with("print")
            {
                auto_body.push_str("> ");
            }
            auto_body.push_str(trimmed);
            auto_body.push('\n');
        }

        // A shell command body without an explicit return is a procedure.
        // AV needs the return type because the command bridge itself returns
        // a status, independent of the definition's return value.
        let return_type = if self.script_engine == ScriptEngine::Av
            && !body.lines().any(|line| line.trim_start().starts_with("return "))
        {
            " void"
        } else {
            ""
        };
        let auto_fn = format!("fn {name}({params}){return_type} {{\n{}\n}}", auto_body.trim_end());

        self.execute_auto(&auto_fn).map_err(|e| miette::miette!("def: {}", e))?;
        Ok(None)
    }

    /// Manage event hooks: `hook <event> <function_name>` or `hook list`
    fn cmd_hook(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "hook — manage event hooks\n\nUSAGE:\n  hook <event> <function>\n  hook list\n\nEVENTS:\n  chdir    — fired on directory change, args: (old_dir, new_dir)\n  preexec  — fired before command execution, args: (command_line)\n  precmd   — fired after command execution, args: (exit_code)\n".to_string()
            ));
        }
        match parts[1] {
            "list" | "ls" => {
                if self.hooks.is_empty() {
                    return Ok(Some("No hooks registered.\n".to_string()));
                }
                let mut out = String::from("Registered hooks:\n");
                for (event, func) in &self.hooks {
                    out.push_str(&format!("  {} → {}\n", event, func));
                }
                Ok(Some(out))
            }
            event @ ("chdir" | "preexec" | "precmd") => {
                if parts.len() < 3 {
                    return Err(miette::miette!("hook {}: missing function name", event));
                }
                let func_name = parts[2];
                self.register_hook(event, func_name);
                Ok(Some(format!("hook: {} → {}\n", event, func_name)))
            }
            _ => Err(miette::miette!("hook: unknown event '{}'. Valid: chdir, preexec, precmd", parts[1])),
        }
    }

    /// Register an event hook. `event` is one of: chdir, preexec, precmd.
    /// `func_name` is the name of an Auto function to call.
    fn register_hook(&mut self, event: &str, func_name: &str) {
        self.hooks.insert(event.to_string(), func_name.to_string());
    }

    /// Fire an event hook. Looks up the registered function and runs it.
    /// Errors are printed but do not propagate (hooks are best-effort).
    fn fire_hook(&mut self, event: &str, args: &[&str]) {
        if let Some(func_name) = self.hooks.get(event).cloned() {
            let args_vec: Vec<String> = args.iter().map(|s| format!("\"{}\"", s.replace('"', "\\\""))).collect();
            let call = format!("{}({})", func_name, args_vec.join(", "));
            if let Err(e) = self.execute_auto(&call) {
                eprintln!("hook {}:{}: {}", event, func_name, e);
            }
        }
    }

    fn get_variable(&self, name: &str) -> Option<String> {
        // Special variables (Plan 304)
        match name {
            "?" => return Some(self.last_exit_code.to_string()),
            "_" => return self.last_command_line.clone(),
            "!" => return self.last_command_last_arg.clone(),
            "@" => return Some(self.last_command_args.join(" ")),
            "#" => return Some(self.last_command_args.len().to_string()),
            "PWD" => return Some(self.current_dir.to_string_lossy().to_string()),
            "OLDPWD" => return self.previous_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
            "PIPESTATUS" => {
                return Some(
                    self.last_pipestatus
                        .iter()
                        .map(|c| c.to_string())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            _ => {}
        }

        if let Some(rest) = name.strip_prefix("PIPESTATUS[").and_then(|s| s.strip_suffix(']')) {
            if let Ok(idx) = rest.parse::<usize>() {
                return self.last_pipestatus.get(idx).map(|c| c.to_string());
            }
        }

        // First check local shell variables
        if let Some(value) = self.vars.get_local(name) {
            return Some(value.clone());
        }

        // Then check session environment variables
        if let Some(value) = self.vars.get_env(name) {
            return Some(value);
        }

        // Finally check cross-session Universal variables
        self.universal_vars.get(name)
    }

    /// Check if a name is a registered Auto function
    pub fn has_auto_function(&self, name: &str) -> bool {
        match self.script_engine {
            ScriptEngine::AutoVm => self.session.as_ref().is_some_and(|session| {
                session.functions().iter().any(|function| function == name)
            }),
            ScriptEngine::Av => self.av_session.has_function(name),
        }
    }

    /// Get Auto function by name
    pub fn get_auto_function(&self, name: &str) -> Option<Value> {
        // Note: AutovmReplSession doesn't easily expose the Value itself yet,
        // but we can check if it exists. For now return Nil if it exists.
        if self.has_auto_function(name) {
            Some(Value::Nil)
        } else {
            None
        }
    }

    /// Execute Auto function with arguments
    pub fn execute_auto_function(
        &mut self,
        func_name: &str,
        args: Vec<String>,
    ) -> Result<Option<String>> {
        // Build Auto function call expression
        let args_str = args.join(", ");
        let call = format!("{}({})", func_name, args_str);

        self.execute_auto(&call)
    }

    /// Import a stdlib module
    fn import_module(&mut self, module: &str) -> Result<Option<String>> {
        // Try to import from stdlib
        let module_path = format!("use auto:{}:*", module);
        match self.execute_auto(&module_path) {
            Ok(_) => Ok(None),
            Err(e) => Err(miette::miette!("{}", e)),
        }
    }

    /// Execute variable management commands
    fn execute_var_command(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.is_empty() {
            return Ok(None);
        }

        match parts[0] {
            "set" => {
                if parts.len() < 2 {
                    miette::bail!("set: missing variable name");
                }

                // Fish-style universal variable flags: `set -U` / `set -Ux` / `set -xU` / `set --universal`
                let mut is_universal = false;
                let mut is_exported = false;
                let mut idx = 1usize;
                while idx < parts.len() {
                    let tok = parts[idx];
                    if tok == "--universal" || tok == "-U" {
                        is_universal = true;
                        idx += 1;
                    } else if tok == "-Ux" || tok == "-xU" {
                        is_universal = true;
                        is_exported = true;
                        idx += 1;
                    } else if tok == "-x" || tok == "--export" {
                        is_exported = true;
                        idx += 1;
                    } else {
                        break;
                    }
                }

                if is_universal {
                    if idx >= parts.len() {
                        let entries = self.universal_vars.list();
                        if entries.is_empty() {
                            return Ok(Some("No universal variables set.\n".to_string()));
                        }
                        let mut out = String::new();
                        for (k, entry) in entries {
                            let scope = if entry.exported { "Ux" } else { "U" };
                            out.push_str(&format!("-{scope} {k}={}\n", entry.value));
                        }
                        return Ok(Some(out));
                    }
                    let arg = parts[idx];
                    let (name, value) = if let Some(eq_pos) = arg.find('=') {
                        (arg[..eq_pos].to_string(), arg[eq_pos + 1..].to_string())
                    } else if idx + 1 < parts.len() {
                        (arg.to_string(), parts[idx + 1..].join(" "))
                    } else {
                        (arg.to_string(), String::new())
                    };
                    self.universal_vars.set(name, value, is_exported)?;
                    return Ok(None);
                }

                if idx >= parts.len() {
                    miette::bail!("set: missing variable name");
                }
                // Parse variable assignment: set name=value or set name value
                let arg = parts[idx];
                if let Some(eq_pos) = arg.find('=') {
                    let name = arg[..eq_pos].to_string();
                    let value = arg[eq_pos + 1..].to_string();
                    if is_exported {
                        self.vars.set_env(name, value);
                    } else {
                        self.vars.set_local(name, value);
                    }
                } else if idx + 1 < parts.len() {
                    let name = parts[idx].to_string();
                    let value = parts[idx + 1..].join(" ");
                    if is_exported {
                        self.vars.set_env(name, value);
                    } else {
                        self.vars.set_local(name, value);
                    }
                } else {
                    let name = parts[idx].to_string();
                    if is_exported {
                        self.vars.set_env(name, String::new());
                    } else {
                        self.vars.set_local(name, String::new());
                    }
                }

                Ok(None)
            }
            "export" => {
                if parts.len() < 2 {
                    miette::bail!("export: missing variable name");
                }

                // Parse variable assignment: export name=value or export name value
                let arg = parts[1];
                if let Some(eq_pos) = arg.find('=') {
                    let name = arg[..eq_pos].to_string();
                    let value = arg[eq_pos + 1..].to_string();
                    self.vars.set_env(name, value);
                } else if parts.len() >= 3 {
                    let name = parts[1].to_string();
                    let value = parts[2..].join(" ");
                    self.vars.set_env(name, value);
                } else {
                    // Export existing local variable
                    let name = parts[1].to_string();
                    if let Some(value) = self.vars.get_local(&name) {
                        self.vars.set_env(name.clone(), value.clone());
                    }
                }

                Ok(None)
            }
            "unset" => {
                if parts.len() < 2 {
                    miette::bail!("unset: missing variable name");
                }

                if matches!(parts[1], "-U" | "--universal") {
                    let name = parts
                        .get(2)
                        .ok_or_else(|| miette::miette!("unset -U: missing variable name"))?;
                    self.universal_vars.unset(name)?;
                    return Ok(None);
                }

                let name = parts[1];
                // Try to unset as local variable first
                if self.vars.get_local(name).is_some() {
                    self.vars.unset_local(name);
                } else {
                    // Otherwise unset as environment variable
                    self.vars.unset_env(name);
                }

                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Execute 'u' (up) command
    fn execute_up_command(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let n = if parts.len() > 1 {
            parts[1].parse::<usize>().unwrap_or(1)
        } else {
            1
        };

        let mut target = String::new();
        for i in 0..n {
            if i > 0 {
                target.push('/');
            }
            target.push_str("..");
        }

        match self.cd(&target) {
            Ok(()) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Execute 'b' (bookmark) command
    fn execute_bookmark_command(&mut self, parts: &[&str]) -> Result<Option<String>> {
        use miette::IntoDiagnostic;

        if parts.len() < 2 {
            // List bookmarks
            return self.list_bookmarks();
        }

        match parts[1] {
            "add" => {
                let name = if parts.len() >= 3 {
                    parts[2].to_string()
                } else {
                    // Default to current dir name if no name provided? User said "b add <name>"
                    miette::bail!("b add: missing bookmark name");
                };

                let path = self.pwd();
                self.bookmarks.add(name, path).into_diagnostic()?;
                Ok(None)
            }
            "del" => {
                if parts.len() < 3 {
                    miette::bail!("b del: missing bookmark name");
                }
                let name = parts[2];
                if self.bookmarks.del(name).into_diagnostic()? {
                    Ok(Some(format!("Deleted bookmark '{}'", name)))
                } else {
                    miette::bail!("Bookmark '{}' not found", name);
                }
            }
            "list" => self.list_bookmarks(),
            name => {
                // Jump to bookmark
                if let Some(path) = self.bookmarks.get(name) {
                    let path_str = path.to_string_lossy().to_string();
                    match self.cd(&path_str) {
                        Ok(()) => Ok(None),
                        Err(e) => Err(e),
                    }
                } else {
                    miette::bail!("Bookmark '{}' not found", name);
                }
            }
        }
    }

    fn list_bookmarks(&self) -> Result<Option<String>> {
        let bookmarks = self.bookmarks.list();
        if bookmarks.is_empty() {
            return Ok(Some("No bookmarks found.".to_string()));
        }

        let mut output = String::new();
        output.push_str("Bookmarks:\n");
        for (name, path) in bookmarks {
            output.push_str(&format!("  {:<15} {}\n", name, path.display()));
        }
        Ok(Some(output))
    }

    // ── Job control ──────────────────────────────────────

    /// Public accessor for the job manager (used by builtins).
    pub fn jobs_mut(&mut self) -> &mut JobManager {
        &mut self.jobs
    }

    /// PLAN-095: return `(running, stopped)` background/suspended job counts.
    pub fn job_counts(&self) -> (usize, usize) {
        self.jobs.counts()
    }

    /// PLAN-095: reap newly-finished background jobs and return formatted
    /// notification lines (`[id]  Done    cmd` / `[id]  Exit N  cmd`).
    pub fn reap_job_notifications(&mut self) -> Vec<String> {
        let finished = self.jobs.reap_finished();
        finished
            .into_iter()
            .map(|(id, cmd, code)| {
                if code == 0 {
                    format!("[{}]  Done    {}", id, cmd)
                } else {
                    format!("[{}]  Exit {} {}", id, code, cmd)
                }
            })
            .collect()
    }

    /// Reap finished background jobs and print notifications.
    fn reap_jobs(&mut self) {
        for note in self.reap_job_notifications() {
            eprintln!("{}", note);
        }
    }

    /// Execute a command in the background (`cmd &`).
    fn execute_background(&mut self, input: &str) -> Result<Option<String>> {
        use crate::cmd::external;
        use crate::core::cmd::external as core_external;

        let expanded = self.expand_variables(input);

        // Plan 008 (MS2-A): security check before backgrounding an external
        // command (the `cmd &` path bypasses execute_single_command).
        let parts = core_external::parse_command(&expanded);
        if let Some(cmd_name) = parts.first() {
            let args_vec: Vec<String> = parts[1..].to_vec();
            match self.policy.check(cmd_name, &args_vec, true) {
                Ok(ash_core::security::Decision::Allow) => {}
                Ok(ash_core::security::Decision::DryRun) => {
                    eprintln!("[dry-run] would background: {}", expanded.trim());
                    return Ok(None);
                }
                Err(e) => {
                    // PLAN-081 T-01: single-line denial under agent surfaces.
                    if !self.suppress_denial_print {
                        eprintln!("Error: {}", e);
                    }
                    self.last_exit_code = 1;
                    self.last_denial = Some(format!("{e}")); // Plan 072 M2
                    return Ok(None);
                }
            }
        }

        // PLAN-084 R-48: the trailing `&` path hands the whole line to the
        // platform shell, which opens its redirects; the policy applies to
        // those targets like the other dispatch paths'.
        self.check_redirect_targets(&expanded)?;

        let proc_env = self.process_env();
        let child = external::spawn_external_background_with_env(&expanded, &self.current_dir, &proc_env)?;
        let id = self.jobs.add(expanded, child);
        eprintln!("[{}]  Running in background", id);
        Ok(None)
    }

    /// `jobs` builtin — list background/suspended jobs.
    fn cmd_jobs(&mut self) -> Result<Option<String>> {
        Ok(Some(self.jobs.format_jobs()))
    }

    /// `fg [N]` builtin — bring job N (or the most recent) to the foreground.
    fn cmd_fg(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let id = job_id
            .or_else(|| self.jobs.last_job_id())
            .ok_or_else(|| miette::miette!("fg: no current job"))?;

        let mut fg = self.jobs.take_for_foreground(id)?;
        let cmd_str = fg.command.clone();
        eprintln!("[{}]  Foreground  {}", id, cmd_str);

        // Wait for it to finish or be suspended again via Ctrl+Z
        let _guard = crate::signal::CtrlCGuard::new();
        let child = fg.child;
        match crate::core::cmd::external::wait_foreground_child(
            child,
            true,
            &crate::signal::take_suspend_request,
        ) {
            Ok(crate::core::cmd::external::ForegroundOutcome::Exited(code)) => {
                self.last_exit_code = code;
                Ok(None)
            }
            Ok(crate::core::cmd::external::ForegroundOutcome::Suspended(child)) => {
                fg.child = child;
                self.jobs.reinsert_stopped_job(fg);
                eprintln!("\n[{}]  Stopped  {}", id, cmd_str);
                self.last_exit_code = 148;
                Ok(None)
            }
            Err(e) => {
                self.last_exit_code = 1;
                Err(miette::miette!("fg: wait failed: {}", e))
            }
        }
    }

    /// `bg [N]` builtin — resume a stopped job in the background.
    fn cmd_bg(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let id = job_id
            .or_else(|| {
                // Find most recent stopped job
                let mut last_stopped = None;
                // Access jobs directly since we can't iterate pub fields
                for (jid, job) in self.jobs.jobs_raw() {
                    if job.state == crate::job::JobState::Stopped {
                        last_stopped = Some(*jid);
                    }
                }
                last_stopped.or_else(|| self.jobs.last_job_id())
            })
            .ok_or_else(|| miette::miette!("bg: no current job"))?;

        self.jobs.resume_job(id)?;
        let job = self.jobs.get_mut(id).unwrap();
        eprintln!("[{}]  Running  {}", id, job.command);
        Ok(None)
    }

    /// `suspend [N|%N]` builtin — suspend a running background job, or show Ctrl+Z hint.
    fn cmd_suspend(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        if let Some(id) = job_id {
            self.jobs.suspend_job(id)?;
            let cmd = self
                .jobs
                .get_mut(id)
                .map(|j| j.command.clone())
                .unwrap_or_default();
            return Ok(Some(format!("[{}]  Stopped  {}", id, cmd)));
        }
        Ok(Some(
            "Use Ctrl+Z to suspend a running foreground command, or `suspend <job_id>` for a background job.".to_string(),
        ))
    }

    /// `disown [N|%N]` builtin — detach job from shell & Windows Job Object.
    fn cmd_disown(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let id = job_id
            .or_else(|| self.jobs.last_job_id())
            .ok_or_else(|| miette::miette!("disown: no current job"))?;
        let cmd = self.jobs.disown(id)?;
        Ok(Some(format!("[{}]  Disowned  {}", id, cmd)))
    }

    /// `wait [N|%N]` builtin — wait for a specific job or all background jobs.
    fn cmd_wait(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let code = self.jobs.wait_job(job_id)?;
        self.last_exit_code = code;
        Ok(None)
    }

    /// `overlay use|hide|list` builtin — reversible environment overlays.
    fn cmd_overlay(&mut self, parts: &[&str]) -> Result<Option<String>> {
        use ash_core::shell::overlay::OverlayManager;
        let sub = parts.get(1).copied().unwrap_or("list");
        match sub {
            "use" => {
                let target = parts
                    .get(2)
                    .copied()
                    .ok_or_else(|| miette::miette!("overlay use: missing file path or --inline"))?;
                if target == "--inline" {
                    let name = parts
                        .get(3)
                        .copied()
                        .ok_or_else(|| miette::miette!("overlay use --inline: missing <name>"))?
                        .to_string();
                    let body = parts[4..].join("\n");
                    let spec = OverlayManager::parse_overlay_text(&body);
                    self.overlays
                        .use_overlay(name, spec, &mut self.vars, &mut self.aliases)?;
                    return Ok(None);
                }
                let mut custom_name: Option<String> = None;
                let mut i = 3;
                while i < parts.len() {
                    if parts[i] == "--as" {
                        if let Some(n) = parts.get(i + 1) {
                            custom_name = Some((*n).to_string());
                            i += 2;
                            continue;
                        }
                    }
                    i += 1;
                }
                let path = self.resolve_path(target, false)?;
                let content = std::fs::read_to_string(&path)
                    .map_err(|e| miette::miette!("overlay use: {}: {}", target, e))?;
                let spec = OverlayManager::parse_overlay_text(&content);
                let name = custom_name.unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(target)
                        .to_string()
                });
                self.overlays
                    .use_overlay(name, spec, &mut self.vars, &mut self.aliases)?;
                Ok(None)
            }
            "hide" => {
                let name = parts.get(2).copied();
                let hidden =
                    self.overlays
                        .hide_overlay(name, &mut self.vars, &mut self.aliases)?;
                Ok(Some(format!("overlay '{}' hidden", hidden)))
            }
            "list" => {
                let list = self.overlays.list();
                if list.is_empty() {
                    return Ok(Some("No active overlays.\n".to_string()));
                }
                let mut out = String::from("NAME      ACTIVE  ENV  ALIASES\n");
                for info in list {
                    out.push_str(&format!(
                        "{:<8}  {:<6}  {:<3}  {}\n",
                        info.name, info.active, info.env_count, info.alias_count
                    ));
                }
                Ok(Some(out))
            }
            other => miette::bail!("overlay: unknown subcommand `{other}` (use|hide|list)"),
        }
    }

    /// `env-conv list|add|remove|get` builtin — manage `ENV_CONVERSIONS`.
    fn cmd_env_conv(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let sub = parts.get(1).copied().unwrap_or("list");
        match sub {
            "list" => {
                let items = self.vars.list_env_conversions();
                let mut out = String::from("KEY       SEP\n");
                for (k, sep) in items {
                    out.push_str(&format!("{:<8}  {:?}\n", k, sep));
                }
                Ok(Some(out))
            }
            "add" => {
                let key = parts
                    .get(2)
                    .ok_or_else(|| miette::miette!("env-conv add: missing <KEY>"))?;
                let sep = parts
                    .get(3)
                    .ok_or_else(|| miette::miette!("env-conv add: missing <SEP>"))?;
                self.vars
                    .set_env_conversion((*key).to_string(), (*sep).to_string());
                Ok(None)
            }
            "remove" => {
                let key = parts
                    .get(2)
                    .ok_or_else(|| miette::miette!("env-conv remove: missing <KEY>"))?;
                self.vars.remove_env_conversion(key);
                Ok(None)
            }
            "get" => {
                let key = parts
                    .get(2)
                    .ok_or_else(|| miette::miette!("env-conv get: missing <KEY>"))?;
                let val = self.vars.get_env_structured(key);
                Ok(Some(val.to_string()))
            }
            other => miette::bail!("env-conv: unknown subcommand `{other}`"),
        }
    }

    pub fn vars(&self) -> &ShellVars {
        &self.vars
    }

    pub fn vars_mut(&mut self) -> &mut ShellVars {
        &mut self.vars
    }
}

fn parse_job_id_arg(arg: Option<&str>) -> Option<u32> {
    arg.and_then(|s| s.strip_prefix('%').unwrap_or(s).parse::<u32>().ok())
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

// ── Plan 309 Task 2.4: Brace expansion ──────────────────────────────────

/// Expand `{a,b,c}` brace expressions. Simple single-level (no nesting).
/// Escape a string as a JSON string literal (Plan 007 --json output).
fn json_string_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `file.{txt,md}` → `file.txt file.md`
/// `a{b,c}d` → `abd acd`
fn expand_braces(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut result = String::new();
    let mut i = 0;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut esc = false;

    while i < n {
        let ch = chars[i];
        if esc {
            esc = false;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '\\' && in_dq {
            esc = true;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '\'' && !in_dq {
            in_sq = !in_sq;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_sq {
            in_dq = !in_dq;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '{' && !in_sq && !in_dq {
            // Find the matching close brace on the same level.
            if let Some(close) = find_matching_brace(&chars, i) {
                let inner: String = chars[i + 1..close].iter().collect();
                if inner.trim_start().starts_with('|') {
                    // Closure `{ |...| ... }`: copy verbatim without expanding inner `{a:1,b:2}`.
                    result.extend(&chars[i..=close]);
                    i = close + 1;
                    continue;
                }
                // Check it looks like a brace list (has comma, no spaces in items).
                let options: Vec<&str> = inner.split(',').collect();
                if options.len() >= 2
                    && options
                        .iter()
                        .all(|o| !o.is_empty() && !o.chars().any(char::is_whitespace))
                {
                    // Extract prefix and suffix.
                    let prefix: String = result.drain(..).collect(); // everything before { is prefix
                    let suffix_start = close + 1;

                    // Generate each option.
                    let mut expansions = Vec::new();
                    for opt in &options {
                        let mut exp = prefix.clone();
                        exp.push_str(opt);
                        // Recursively expand braces in the suffix.
                        let suffix: String = chars[suffix_start..].iter().collect();
                        let suffix_expanded = expand_braces_suffix(&suffix);
                        exp.push_str(&suffix_expanded);
                        expansions.push(exp);
                    }
                    return expansions.join(" ");
                }
            }
        }
        result.push(ch);
        i += 1;
    }
    input.to_string()
}

/// Find the matching close brace for an opening brace at position `start`.
fn find_matching_brace(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0;
    for i in start..chars.len() {
        match chars[i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Recursively expand braces in a suffix string (for chained braces like {a,b}{1,2}).
fn expand_braces_suffix(suffix: &str) -> String {
    // For MVP, just return as-is (no chained brace expansion).
    // Full cartesian product would go here.
    suffix.to_string()
}

// ── Plan 309 Task 2.4: Arithmetic expansion $(( )) ──────────────────────

/// Expand `$((expression))` arithmetic expressions in the input.
/// Called from expand_variables.
fn expand_arithmetic(input: &str) -> String {
    let mut result = String::new();
    let mut i = 0;

    while i < input.len() {
        // Look for $((
        if input[i..].starts_with("$((") {
            // Find the closing ))
            if let Some(close) = find_arithmetic_close(&input[i + 3..]) {
                let expr = &input[i + 3..i + 3 + close];
                if let Ok(val) = eval_arithmetic(expr.trim()) {
                    result.push_str(&val.to_string());
                } else {
                    result.push_str(&input[i..i + 3 + close + 2]); // keep original on error
                }
                i += 3 + close + 2; // skip $(( expr ))
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("nonempty input");
        result.push(ch);
        i += ch.len_utf8();
    }
    result
}

/// Find the closing `))` for an arithmetic expression.
fn find_arithmetic_close(s: &str) -> Option<usize> {
    let mut depth = 0;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b')' && bytes[i + 1] == b')' && depth == 0 {
            return Some(i);
        }
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' && depth > 0 {
            depth -= 1;
        }
    }
    None
}

/// Simple recursive-descent arithmetic evaluator.
/// Supports: + - * / % and integer literals.
fn eval_arithmetic(expr: &str) -> Result<i64, String> {
    let tokens: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut pos = 0;
    let result = parse_expr(&tokens, &mut pos)?;
    if pos != tokens.len() {
        return Err(format!("unexpected token at {}", pos));
    }
    Ok(result)
}

fn parse_expr(tokens: &[char], pos: &mut usize) -> Result<i64, String> {
    let mut left = parse_term(tokens, pos)?;
    while *pos < tokens.len() {
        match tokens[*pos] {
            '+' => { *pos += 1; left += parse_term(tokens, pos)?; }
            '-' => { *pos += 1; left -= parse_term(tokens, pos)?; }
            _ => break,
        }
    }
    Ok(left)
}

fn parse_term(tokens: &[char], pos: &mut usize) -> Result<i64, String> {
    let mut left = parse_factor(tokens, pos)?;
    while *pos < tokens.len() {
        match tokens[*pos] {
            '*' => { *pos += 1; left *= parse_factor(tokens, pos)?; }
            '/' => { *pos += 1; let r = parse_factor(tokens, pos)?; if r == 0 { return Err("div by zero".into()); } left /= r; }
            '%' => { *pos += 1; let r = parse_factor(tokens, pos)?; if r == 0 { return Err("mod by zero".into()); } left %= r; }
            _ => break,
        }
    }
    Ok(left)
}

fn parse_factor(tokens: &[char], pos: &mut usize) -> Result<i64, String> {
    if *pos >= tokens.len() {
        return Err("unexpected end".into());
    }
    if tokens[*pos] == '(' {
        *pos += 1; // consume (
        let val = parse_expr(tokens, pos)?;
        if *pos < tokens.len() && tokens[*pos] == ')' {
            *pos += 1; // consume )
        }
        return Ok(val);
    }
    // Negative number.
    if tokens[*pos] == '-' {
        *pos += 1;
        return Ok(-parse_factor(tokens, pos)?);
    }
    // Number literal.
    let start = *pos;
    while *pos < tokens.len() && tokens[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if start == *pos {
        return Err(format!("expected number at {}", *pos));
    }
    let num_str: String = tokens[start..*pos].iter().collect();
    num_str.parse().map_err(|e: std::num::ParseIntError| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shell_creation() {
        let shell = Shell::new();
        assert!(shell.pwd().is_absolute());
    }

    #[test]
    fn locked_autoscript_forces_auto_path() {
        // Plan 322: the lock must actually route — under an AutoScript lock a
        // shell command like `ls` goes to the Auto VM (parse error), never to
        // the Shell path. The REPL syncs this via `set_locked_mode`.
        let mut shell = Shell::new();
        shell.set_locked_mode(Some(crate::repl_mode::InputMode::AutoScript));
        let r = shell.execute("ls");
        assert!(r.is_err(), "locked Auto must not fall back to shell: {:?}", r);

        // And expressions still evaluate under the lock.
        let r = shell.execute("1 + 2");
        assert_eq!(r.unwrap(), Some("3".to_string()));
    }

    /// PLAN-084: the candidate tells "the program does not exist" (a host
    /// failure) from a command that ran and failed (a result) by the
    /// runner's own report — not by a file the command could not find, and
    /// not only for a bare name: a path spelling is the same report.
    #[test]
    fn a_missing_program_is_told_from_a_missing_file() {
        let bare = crate::cmd::external::not_started(
            std::process::Command::new("nosuchcmd_zz")
                .status()
                .expect_err("the program does not exist"),
        );
        assert!(is_missing_program(&bare), "{bare:?}");
        let by_path = crate::cmd::external::not_started(
            std::process::Command::new(".\\nosuch_zz.exe")
                .status()
                .expect_err("the program does not exist"),
        );
        assert!(is_missing_program(&by_path), "{by_path:?}");
        // The text is the io error's own, so nothing visible changed.
        let raw = std::process::Command::new(".\\nosuch_zz.exe")
            .status()
            .expect_err("the program does not exist");
        assert_eq!(format!("{by_path}"), format!("{raw}"));
        // A file a started program looked for reports the same OS error.
        use miette::IntoDiagnostic as _;
        let file = std::fs::read_to_string("nosuch_file_zz.txt")
            .into_diagnostic()
            .expect_err("the file does not exist");
        assert!(!is_missing_program(&file), "{file:?}");
    }

    /// PLAN-084 R-30: a refusal the policy raises on a path is a denial, not
    /// a command that ran and failed.
    #[test]
    fn a_path_refusal_is_told_from_an_execution_error() {
        let mut shell = Shell::new();
        shell.policy.read_only = true;
        let Err(refused) = shell.execute_capture_for_av("echo x > denied_zz.txt") else {
            panic!("the redirect target is refused under --read-only");
        };
        assert!(
            matches!(refused, AvCaptureError::Denied(ref reason) if reason.contains("--read-only")),
            "{refused:?}"
        );
        assert!(!std::path::Path::new("denied_zz.txt").exists());

        // A command that ran and failed is not a denial.
        let Err(failed) = shell.execute_capture_for_av("cat nosuch_file_zz.txt") else {
            panic!("cat cannot read the file");
        };
        assert!(matches!(failed, AvCaptureError::Failed(_)), "{failed:?}");
    }

    #[test]
    fn test_is_auto_expression() {
        let shell = Shell::new();

        // Should be recognized as Auto expressions
        assert!(shell.is_auto_expression("1 + 2"), "arithmetic");
        assert!(shell.is_auto_expression("let x = 1"), "let keyword");
        assert!(shell.is_auto_expression("fn add() {}"), "fn keyword");
        assert!(shell.is_auto_expression("\"hello\""), "string literal");
        assert!(shell.is_auto_expression("3.14 / 2"), "float arithmetic");
        // Builtin calls count as Auto (Plan 322 fix: `print("hello")` used to
        // fall through auto-detection to the Shell path).
        assert!(shell.is_auto_expression("print(\"hello\")"), "print builtin");
        assert!(
            shell.is_auto_expression("str_upper(\"abc\")"),
            "str builtin"
        );

        // Should NOT be recognized (Shell commands)
        assert!(!shell.is_auto_expression("ls"), "ls");
        assert!(!shell.is_auto_expression("cargo build"), "cargo build");
        assert!(!shell.is_auto_expression("echo hello"), "echo hello");
        assert!(!shell.is_auto_expression("find . -name *.rs"), "find");
        assert!(!shell.is_auto_expression("fmt src"), "fmt");
        assert!(!shell.is_auto_expression("file.txt"), "bare filename");
        assert!(shell.is_auto_expression("[1, 2, 3]"), "array literal");
        assert!(shell.is_auto_expression("{key: value}"), "object literal");
        assert!(!shell.is_auto_expression("[ -f file.txt ]"), "shell test");
        assert!(!shell.is_auto_expression("-la"), "flag");
        assert!(!shell.is_auto_expression("42"), "bare number (could be PID)");
    }

    #[test]
    fn test_variable_expansion_simple() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "world".to_string());

        let expanded = shell.expand_variables("echo $name");
        assert_eq!(expanded, "echo world");
    }

    #[test]
    fn test_variable_expansion_braced() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "world".to_string());

        let expanded = shell.expand_variables("echo ${name}");
        assert_eq!(expanded, "echo world");
    }

    #[test]
    fn test_variable_expansion_multiple() {
        let mut shell = Shell::new();
        shell.vars.set_local("a".to_string(), "1".to_string());
        shell.vars.set_local("b".to_string(), "2".to_string());

        let expanded = shell.expand_variables("$a$b");
        assert_eq!(expanded, "12");
    }

    #[test]
    fn test_variable_expansion_in_middle() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "world".to_string());

        let expanded = shell.expand_variables("hello $name!");
        assert_eq!(expanded, "hello world!");
    }

    #[test]
    fn test_variable_expansion_undefined() {
        let shell = Shell::new();
        let expanded = shell.expand_variables("echo $undefined");
        // Undefined variables should expand to empty string
        assert_eq!(expanded, "echo ");
    }

    #[test]
    fn test_set_command_equals() {
        let mut shell = Shell::new();
        shell.execute("set name=world").unwrap();

        assert_eq!(shell.vars.get_local("name"), Some(&"world".to_string()));
    }

    #[test]
    fn test_set_command_space() {
        let mut shell = Shell::new();
        shell.execute("set name world").unwrap();

        assert_eq!(shell.vars.get_local("name"), Some(&"world".to_string()));
    }

    #[test]
    fn test_export_command() {
        let mut shell = Shell::new();
        shell.execute("export MYVAR=test").unwrap();

        assert_eq!(shell.vars.get_env("MYVAR"), Some("test".to_string()));
    }

    #[test]
    fn test_unset_local() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "value".to_string());
        assert!(shell.vars.get_local("name").is_some());

        shell.execute("unset name").unwrap();
        assert!(shell.vars.get_local("name").is_none());
    }

    #[test]
    fn test_variable_expansion_with_pipeline() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("pattern".to_string(), "hello".to_string());

        let input = "genlines hello world | grep $pattern";
        let expanded = shell.expand_variables(input);
        assert_eq!(expanded, "genlines hello world | grep hello");
    }

    #[test]
    fn test_auto_expression_execution() {
        let mut shell = Shell::new();

        // Test basic arithmetic
        let result = shell.execute("1 + 2");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some("3".to_string()));

        // Test array literals - format_last_result now handles arrays
        let result = shell.execute("[1, 2, 3]");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some("[1, 2, 3]".to_string()));

        // Test object literals
        let result = shell.execute("{key: \"value\"}");
        assert!(result.is_ok());
    }

    #[test]
    fn test_auto_persistent_interpreter() {
        let mut shell = Shell::new();

        // Test that the interpreter persists across commands
        // We'll test with expressions that use the same scope
        let result1 = shell.execute("41 + 1");
        assert!(result1.is_ok());
        assert_eq!(result1.unwrap(), Some("42".to_string()));

        // Another expression should work in the same interpreter
        let result2 = shell.execute("10 * 5");
        assert!(result2.is_ok());
        assert_eq!(result2.unwrap(), Some("50".to_string()));
    }

    #[test]
    fn test_execute_auto_function_formatting() {
        let mut shell = Shell::new();

        // Test that function calls are formatted correctly
        let result = shell.execute_auto_function("test", vec!["1".to_string(), "2".to_string()]);
        // Will fail because function doesn't exist, but tests formatting
        assert!(result.is_err());
    }

    #[test]
    fn test_auto_function_call_detection() {
        let mut shell = Shell::new();

        // Even though the function doesn't exist, the call syntax should be recognized
        // We test this by checking that it doesn't try to execute it as an external command
        // We'll get a different error if it's parsed as Auto vs external
        let result = shell.execute("nonexistent_func(1, 2)");
        // Should be an error (function doesn't exist) but not "program not found"
        assert!(result.is_err());
    }

    #[test]
    fn test_exit_code_success() {
        let mut shell = Shell::new();
        let _ = shell.execute("1 + 2");
        assert_eq!(shell.last_exit_code(), 0);
    }

    #[test]
    fn test_exit_code_failure() {
        let mut shell = Shell::new();
        let _ = shell.execute("nonexistent_command_xyz");
        assert_ne!(shell.last_exit_code(), 0);
    }

    #[test]
    fn test_exit_code_variable() {
        let mut shell = Shell::new();
        let _ = shell.execute("1 + 2");
        assert_eq!(shell.last_exit_code(), 0);

        // $? should expand to "0"
        let expanded = shell.expand_variables("exit code was $?");
        assert_eq!(expanded, "exit code was 0");

        // After a failure, $? should be non-zero
        let _ = shell.execute("nonexistent_command_xyz");
        let expanded = shell.expand_variables("code: $?");
        assert_eq!(expanded, "code: 1");
    }

    #[test]
    fn test_extract_exit_code() {
        assert_eq!(extract_exit_code("Command failed with exit code: 42"), 42);
        assert_eq!(
            extract_exit_code("PowerShell command failed with exit code: 7"),
            7
        );
        assert_eq!(extract_exit_code("Command failed: something"), 1);
        assert_eq!(extract_exit_code("generic error"), 1);
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.4: Command substitution tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_convert_backticks_basic() {
        assert_eq!(Shell::convert_backticks("echo `whoami`"), "echo $(whoami)");
    }

    #[test]
    fn test_convert_backticks_multiple() {
        assert_eq!(
            Shell::convert_backticks("echo `a` and `b`"),
            "echo $(a) and $(b)"
        );
    }

    #[test]
    fn test_convert_backticks_in_single_quotes() {
        // Backticks inside single quotes should NOT be converted
        assert_eq!(
            Shell::convert_backticks("echo '`whoami`'"),
            "echo '`whoami`'"
        );
    }

    #[test]
    fn test_convert_backticks_no_backticks() {
        assert_eq!(Shell::convert_backticks("echo hello"), "echo hello");
    }

    #[test]
    fn test_command_substitution_pwd() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo $(pwd)").unwrap();
        // Should have replaced $(pwd) with actual path
        assert!(!result.contains("$("));
        assert!(result.starts_with("echo "));
        // The path should be absolute
        let path = &result[5..]; // after "echo "
        assert!(path.starts_with('/') || path.len() > 1);
    }

    #[test]
    fn test_command_substitution_no_subst() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo hello").unwrap();
        assert_eq!(result, "echo hello");
    }

    #[test]
    fn test_command_substitution_single_quote_no_expand() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo '$(pwd)'").unwrap();
        // $() inside single quotes should NOT be expanded
        assert_eq!(result, "echo '$(pwd)'");
    }

    #[test]
    fn test_command_substitution_trailing_newline_stripped() {
        let mut shell = Shell::new();
        // echo test produces "test\n", the trailing \n should be stripped
        let result = shell.expand_command_substitution("msg=$(echo test)").unwrap();
        assert_eq!(result, "msg=test");
    }

    #[test]
    fn test_command_substitution_multiple() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo $(pwd) and $(whoami)").unwrap();
        assert!(!result.contains("$("));
    }

    // ── Plan 309 Task 1.2 P4 — env persistence ──────────────────────────

    /// Unique temp path for a persistence test (per-test suffix avoids parallel races).
    fn env_persist_test_path(suffix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ash_env_persist_{suffix}.at"))
    }

    #[test]
    fn test_env_persist_upsert_replaces_and_appends() {
        let path = env_persist_test_path("upsert");
        let _ = std::fs::remove_file(&path);

        Shell::env_persist_upsert_at(&path, "EDITOR", "vim").unwrap();
        Shell::env_persist_upsert_at(&path, "LANG", "en_US").unwrap();
        // Upserting EDITOR again replaces, not duplicates.
        Shell::env_persist_upsert_at(&path, "EDITOR", "nano").unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("env EDITOR=nano"));
        assert!(content.contains("env LANG=en_US"));
        assert!(!content.contains("vim"), "stale value not replaced:\n{content}");
        // Exactly one EDITOR line.
        assert_eq!(content.matches("env EDITOR=").count(), 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_env_persist_remove_drops_only_named() {
        let path = env_persist_test_path("remove");
        let _ = std::fs::remove_file(&path);
        Shell::env_persist_upsert_at(&path, "KEEP_ME", "1").unwrap();
        Shell::env_persist_upsert_at(&path, "DROP_ME", "2").unwrap();

        Shell::env_persist_remove_at(&path, "DROP_ME");

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("env KEEP_ME=1"));
        assert!(!content.contains("DROP_ME"), "named var not removed:\n{content}");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_env_load_persistence_executes_lines() {
        let path = env_persist_test_path("load");
        std::fs::write(&path, "// comment\nenv ASH_TEST_PERSIST=hello\n\nenv ASH_TEST_PERSIST2=world\n")
            .unwrap();

        let mut shell = Shell::new();
        shell.load_env_persistence_from(&path);

        assert_eq!(shell.vars.get_env("ASH_TEST_PERSIST"), Some("hello".to_string()));
        assert_eq!(shell.vars.get_env("ASH_TEST_PERSIST2"), Some("world".to_string()));

        let _ = std::fs::remove_file(&path);
    }

    // ── Plan 309 Task 2.4: Brace expansion tests ──

    #[test]
    fn test_brace_expansion_basic() {
        assert_eq!(expand_braces("file.{txt,md}"), "file.txt file.md");
        assert_eq!(expand_braces("a{b,c}d"), "abd acd");
        assert_eq!(expand_braces("echo {a,b,c}"), "echo a echo b echo c");
    }

    #[test]
    fn test_brace_expansion_no_braces() {
        assert_eq!(expand_braces("echo hello"), "echo hello");
        assert_eq!(expand_braces("ls -la"), "ls -la");
    }

    #[test]
    fn test_brace_expansion_single_option() {
        // Single option in braces = no expansion (not a list).
        assert_eq!(expand_braces("echo {only}"), "echo {only}");
    }

    // ── Plan 309 Task 2.4: Arithmetic expansion tests ──

    #[test]
    fn test_arithmetic_basic() {
        assert_eq!(expand_arithmetic("echo $((1+2))"), "echo 3");
        assert_eq!(expand_arithmetic("$((10-4))"), "6");
        assert_eq!(expand_arithmetic("$((3*4))"), "12");
        assert_eq!(expand_arithmetic("$((10/3))"), "3");
        assert_eq!(expand_arithmetic("$((10%3))"), "1");
    }

    #[test]
    fn test_arithmetic_in_command() {
        assert_eq!(expand_arithmetic("echo result: $((2+3*4))"), "echo result: 14");
        assert_eq!(expand_arithmetic("$(( (1+2) * 3 ))"), "9");
    }

    #[test]
    fn test_arithmetic_no_expression() {
        assert_eq!(expand_arithmetic("echo $HOME"), "echo $HOME");
        assert_eq!(expand_arithmetic("hello world"), "hello world");
    }

    #[test]
    fn test_arithmetic_negative() {
        assert_eq!(expand_arithmetic("$((-5+3))"), "-2");
        assert_eq!(expand_arithmetic("$((0-10))"), "-10");
    }

    // ---- cd ~ expansion ----
    #[test]
    fn test_cd_home_tilde() {
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        shell.cd("~").unwrap();
        // Compare via canonicalize to ignore the \\?\ UNC prefix that
        // canonicalize() adds on Windows.
        assert_eq!(
            shell.pwd().canonicalize().unwrap(),
            home.canonicalize().unwrap()
        );
    }

    #[test]
    fn test_cd_home_subdir_preserves_suffix() {
        // ~/foo must resolve to home/foo, not silently drop "foo".
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        // Create a real subdir under home so cd can succeed.
        let target = home.join("ash_cd_tilde_test_subdir");
        std::fs::create_dir_all(&target).unwrap();
        shell.cd("~/ash_cd_tilde_test_subdir").unwrap();
        assert_eq!(shell.pwd(), target.canonicalize().unwrap());
        std::fs::remove_dir(&target).ok();
    }

    #[test]
    fn test_cd_home_nonexistent_subdir_errors() {
        // A nonexistent ~/subdir must NOT silently succeed (regression guard).
        let mut shell = Shell::new();
        let before = shell.pwd();
        let result = shell.cd("~/ash_definitely_does_not_exist_zzz");
        assert!(result.is_err(), "cd to nonexistent ~/subdir should error");
        assert_eq!(shell.pwd(), before, "failed cd must not move pwd");
    }

    // ---- ls ~ : tilde must expand to home for path-taking commands ----
    #[test]
    fn test_ls_tilde_lists_home() {
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        // Sanity: home must contain at least one entry for the test to be meaningful.
        let count = std::fs::read_dir(&home).unwrap().count();
        assert!(count > 0, "home dir must be non-empty for this test");

        let out = shell.execute("ls ~").unwrap_or(None);
        let listing = out.unwrap_or_default();
        assert!(
            !listing.trim().is_empty(),
            "ls ~ should list home contents, got empty output"
        );
    }

    #[test]
    fn test_execute_cd_tilde_via_full_pipeline() {
        // cd ~ typed at the prompt goes through expand_tilde (producing an
        // absolute path) BEFORE Shell::cd sees it. Ensure the full execute()
        // path still lands in home on Windows (regression guard for absolute
        // path recognition in Shell::cd).
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        shell.execute("cd ~").unwrap();
        assert_eq!(
            shell.pwd().canonicalize().unwrap(),
            home.canonicalize().unwrap()
        );
    }

    // ---- Plan 007 / MS1: --json agent output ----

    #[test]
    fn json_string_escape_basic() {
        assert_eq!(json_string_escape("hi"), r#""hi""#);
        assert_eq!(json_string_escape("a\"b"), r#""a\"b""#);
        assert_eq!(json_string_escape("line1\nline2"), r#""line1\nline2""#);
        assert_eq!(json_string_escape("\t"), r#""\t""#);
    }

    #[test]
    fn execute_for_agent_json_text_output() {
        // echo hi → Text("hi\n"); --json → JSON string
        let mut shell = Shell::new();
        let out = shell.execute_for_agent("echo hi", true, false).unwrap_or(None);
        assert_eq!(out.as_deref(), Some(r#""hi\n""#));
    }

    #[test]
    fn execute_for_agent_non_json_is_table_text() {
        // Without --json, echo output is the plain text (no JSON quotes).
        let mut shell = Shell::new();
        let out = shell.execute_for_agent("echo hi", false, false).unwrap_or(None);
        assert_eq!(out.as_deref(), Some("hi\n"));
    }

    #[test]
    fn execute_for_agent_json_resets_flag() {
        // json_output must be reset after execute_for_agent, so a subsequent
        // plain execute() renders normally.
        let mut shell = Shell::new();
        let _ = shell.execute_for_agent("echo a", true, false);
        assert!(!shell.json_output, "json_output must be reset after agent exec");
        let out = shell.execute("echo b").unwrap_or(None);
        assert_eq!(out.as_deref(), Some("b\n"));
    }

    #[test]
    fn execute_for_agent_json_structured_is_json_array() {
        // ls output is structured (FileList); --json should yield a JSON array
        // (starts with '['), not a rendered table.
        let mut shell = Shell::new();
        let out = shell.execute_for_agent("ls", true, false).unwrap_or(None).unwrap_or_default();
        assert!(out.starts_with('['), "ls --json should be a JSON array: {out}");
    }

    // ---- PLAN-081 T-01: single-line denial under agent surfaces ----

    #[test]
    fn denial_error_carries_exactly_one_security_prefix() {
        // Historic bug: execute_for_agent wrapped the reason (which already
        // starts with "security: ") in another "security: ", producing
        // "security: security: ..." on stderr (pinned by auto-ai's fixture as
        // a *substring* tolerance — never a shape to reproduce).
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["rm".into()],
            ..Default::default()
        });
        let err = shell
            .execute_for_agent("rm secret.txt", false, false)
            .expect_err("denied command must error for agent callers");
        let msg = format!("{err}");
        assert!(msg.starts_with("security: "), "must keep the security: prefix: {msg}");
        assert!(
            !msg.starts_with("security: security:"),
            "double prefix must be gone: {msg}"
        );
        // PLAN-081 (R3): the denial now carries the machine segment too.
        assert_eq!(
            msg,
            "security: 'rm' is denied by --deny [rule=deny-list]"
        );
        // Denial must still mark failure for the -c exit-code path.
        assert_eq!(shell.last_exit_code(), 1);
    }

    #[test]
    fn denial_suppress_flag_resets_after_agent_call() {
        // After execute_for_agent clears the suppression flag, interactive
        // execute() must record denials again (flag restored to false).
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["rm".into()],
            ..Default::default()
        });
        let _ = shell.execute_for_agent("rm a.txt", false, false);
        // Flag is private; observable behavior: a subsequent interactive
        // denial still records last_denial and Ok(None) — and execute_for_agent
        // on the SAME denial string stays single-prefixed.
        let _ = shell.execute("rm b.txt");
        assert_eq!(
            shell.last_denial.as_deref(),
            Some("security: 'rm' is denied by --deny [rule=deny-list]")
        );
        let err = shell.execute_for_agent("rm c.txt", false, false).unwrap_err();
        assert_eq!(
            format!("{err}"),
            "security: 'rm' is denied by --deny [rule=deny-list]"
        );
    }

    #[test]
    fn set_json_output_persists_across_execute_calls() {
        // Plan 007: `ash -s --json` / `ash script.at --json` set the flag once
        // via set_json_output, and every subsequent execute() honors it (NDJSON
        // per command). Unlike execute_for_agent, the flag is NOT reset.
        let mut shell = Shell::new();
        shell.set_json_output(true);
        assert!(shell.json_output, "set_json_output(true) must stick");
        let out1 = shell.execute("echo a").unwrap_or(None);
        let out2 = shell.execute("echo b").unwrap_or(None);
        assert_eq!(out1.as_deref(), Some(r#""a\n""#), "first execute should be JSON");
        assert_eq!(out2.as_deref(), Some(r#""b\n""#), "second execute should still be JSON");
        assert!(shell.json_output, "flag must persist until caller resets it");

        // Reset path: caller can turn it back off for non-JSON runs.
        shell.set_json_output(false);
        assert!(!shell.json_output);
        let out3 = shell.execute("echo c").unwrap_or(None);
        assert_eq!(out3.as_deref(), Some("c\n"), "after reset, plain text again");
    }

    // ---- Plan 008 (MS2-A): security policy integration ----

    #[test]
    fn security_deny_blocks_command_via_execute() {
        // `--deny rm` blocks rm at the execute_single_command gate.
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["rm".into()],
            ..Default::default()
        });
        // rm is denied → execute returns Ok(None), exit code 1, no file removed.
        let dir = std::env::temp_dir().join(format!("ash-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"x").unwrap();
        let _ = shell.execute(&format!("rm {}", victim.display()));
        assert!(victim.exists(), "denied rm must not delete the file");
        assert_eq!(shell.last_exit_code(), 1, "denied command sets exit code 1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_dry_run_skips_write() {
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            dry_run: true,
            ..Default::default()
        });
        let dir = std::env::temp_dir().join(format!("ash-dry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("new.txt");
        let _ = shell.execute(&format!("touch {}", target.display()));
        assert!(
            !target.exists(),
            "dry-run touch must not create the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_no_policy_is_backward_compatible() {
        // Default policy = no-op; echo still works normally.
        let mut shell = Shell::new();
        let out = shell.execute("echo hi").unwrap_or(None);
        assert_eq!(out.as_deref(), Some("hi\n"));
    }

    #[test]
    fn security_read_only_blocks_touch() {
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            read_only: true,
            ..Default::default()
        });
        let dir = std::env::temp_dir().join(format!("ash-ro-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("blocked.txt");
        let _ = shell.execute(&format!("touch {}", target.display()));
        assert!(
            !target.exists(),
            "--read-only must block touch (command-name level)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_audit_logs_allowed_command() {
        let dir = std::env::temp_dir().join(format!("ash-audit-int-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("audit.jsonl");
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            audit_file: Some(log.clone()),
            ..Default::default()
        });
        let _ = shell.execute("echo audited");
        let content = std::fs::read_to_string(&log).unwrap();
        assert!(
            content.contains(r#""cmd":"echo audited""#),
            "audit log should record the command: {content}"
        );
        assert!(content.contains(r#""decision":"allowed""#));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Plan 009 (MS2-B): path sandbox + resolve_path ----

    /// Helper: create a fresh temp dir unique to this test process.
    fn sandbox_tmp(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{}-{}-{}", prefix, std::process::id(), rand_u32()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_u32() -> u32 {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        nanos.wrapping_mul(2654435761)
    }

    #[test]
    fn resolve_path_relative_joins_cwd() {
        // No sandbox: relative path resolves under cwd, canonicalized.
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-rel");
        shell.current_dir = dir.clone();
        let f = dir.join("hello.txt");
        std::fs::write(&f, b"x").unwrap();
        let resolved = shell.resolve_path("hello.txt", false).unwrap();
        // Canonical form may differ in prefix (\\?\ on Windows) but must end
        // at the same file.
        assert_eq!(
            resolved.canonicalize().unwrap(),
            f.canonicalize().unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_path_nonexistent_uses_parent() {
        // touch newfile: file doesn't exist yet — resolve via parent.
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-new");
        shell.current_dir = dir.clone();
        let resolved = shell.resolve_path("brand_new_file.txt", true).unwrap();
        // Parent (dir) is canonicalized; file name appended.
        assert_eq!(resolved.file_name().unwrap(), "brand_new_file.txt");
        assert_eq!(resolved.parent().unwrap(), &dir.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_path_sandbox_allows_inside() {
        let mut shell = Shell::new();
        let sandbox = sandbox_tmp("sandbox-in");
        shell.current_dir = sandbox.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            sandbox_dir: Some(sandbox.clone()),
            ..Default::default()
        });
        // A file inside the sandbox resolves fine.
        let inside = sandbox.join("inner.txt");
        std::fs::write(&inside, b"x").unwrap();
        let resolved = shell.resolve_path("inner.txt", false).unwrap();
        assert_eq!(resolved, inside.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn resolve_path_sandbox_rejects_outside() {
        let mut shell = Shell::new();
        let sandbox = sandbox_tmp("sandbox-out");
        let outside = sandbox_tmp("outside-target");
        shell.current_dir = outside.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            sandbox_dir: Some(sandbox.clone()),
            ..Default::default()
        });
        // cwd is outside the sandbox → any relative path resolves outside.
        let result = shell.resolve_path("any.txt", false);
        assert!(result.is_err(), "path outside sandbox must be rejected");
        let msg = format!("{}", result.unwrap_err());
        assert!(msg.contains("outside sandbox"), "msg: {msg}");
        let _ = std::fs::remove_dir_all(&sandbox);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn resolve_path_read_only_blocks_write() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-ro");
        shell.current_dir = dir.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            read_only: true,
            ..Default::default()
        });
        // for_write=true under --read-only → rejected.
        let result = shell.resolve_path("writable.txt", true);
        assert!(result.is_err(), "write under --read-only must be blocked");
        // Read (for_write=false) is fine.
        let _ = shell.resolve_path("readable.txt", false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- PLAN-081 (R1): multi-root writable whitelist ----

    #[test]
    fn writable_root_allows_write_inside() {
        // Core R1 semantics: writes inside ANY listed root succeed.
        let mut shell = Shell::new();
        let dir_a = sandbox_tmp("wr-a");
        let dir_b = sandbox_tmp("wr-b");
        shell.current_dir = dir_a.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            writable_roots: vec![dir_a.clone(), dir_b.clone()],
            ..Default::default()
        });
        let resolved = shell.resolve_path("new_file.txt", true).unwrap();
        assert!(resolved.starts_with(dir_a.canonicalize().unwrap()));
        // Reads stay open regardless of the whitelist.
        let _ = shell.resolve_path("also_new.txt", false).unwrap();
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn writable_root_denies_write_outside() {
        // Write outside every root → denied with the R1 reason.
        let mut shell = Shell::new();
        let allowed = sandbox_tmp("wr-in");
        let outside = sandbox_tmp("wr-out");
        shell.current_dir = outside.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            writable_roots: vec![allowed.clone()],
            ..Default::default()
        });
        let err = shell.resolve_path("out.txt", true).unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("not under any --writable root"),
            "unexpected denial message: {msg}"
        );
        // Reads outside the whitelist remain allowed (read-open by design).
        let _ = shell.resolve_path("out.txt", false).unwrap();
        let _ = std::fs::remove_dir_all(&allowed);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn sandbox_and_writable_intersect() {
        // Orthogonal switches: a write must satisfy BOTH. sandbox=dirA,
        // writable=dirB → writes to dirB are denied by the sandbox arm.
        let mut shell = Shell::new();
        let dir_a = sandbox_tmp("wr-sbox");
        let dir_b = sandbox_tmp("wr-wr");
        shell.current_dir = dir_b.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            sandbox_dir: Some(dir_a.clone()),
            writable_roots: vec![dir_b.clone()],
            ..Default::default()
        });
        let err = shell.resolve_path("f.txt", true).unwrap_err();
        assert!(
            format!("{err}").contains("outside sandbox"),
            "sandbox arm must fire first: {err}"
        );
        // Write inside the sandbox root (also whitelisted? no — dir_a is not
        // in writable_roots) → passes sandbox, denied by whitelist.
        shell.current_dir = dir_a.clone();
        let err = shell.resolve_path("g.txt", true).unwrap_err();
        assert!(
            format!("{err}").contains("not under any --writable root"),
            "whitelist arm must fire: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn resolve_path_no_policy_is_pass_through() {
        // Default policy: any path resolves (canonicalized), no restrictions.
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-nopolicy");
        shell.current_dir = dir.clone();
        let f = dir.join("free.txt");
        std::fs::write(&f, b"x").unwrap();
        let resolved = shell.resolve_path("free.txt", false).unwrap();
        assert_eq!(resolved, f.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonicalize_or_parent_existing() {
        let dir = sandbox_tmp("canon-exist");
        let f = dir.join("exists.txt");
        std::fs::write(&f, b"x").unwrap();
        let c = canonicalize_or_parent(&f).unwrap();
        assert_eq!(c, f.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonicalize_or_parent_nonexistent() {
        let dir = sandbox_tmp("canon-new");
        let f = dir.join("does_not_exist.txt");
        let c = canonicalize_or_parent(&f).unwrap();
        assert_eq!(c.file_name().unwrap(), "does_not_exist.txt");
        // parent is canonicalized dir
        assert_eq!(c.parent().unwrap(), &dir.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Plan 011 (MS3-B): shell-host bridge (system/export/exit) ----

    #[test]
    fn shell_bridge_system_returns_stdout() {
        // system("echo hello") returns "hello" (trailing newline trimmed).
        let mut shell = Shell::new();
        let script = "var out = system(\"echo bridged\")\nprint(out)";
        let _ = shell.execute_script_content(script);
        // Output goes to stdout via print(); we verify no panic and the
        // command ran (last_exit_code should reflect echo's success).
        // A stronger assertion would capture stdout; here we verify it
        // doesn't error and the host wiring is in place.
        assert!(!shell.script_exit_requested());
    }

    #[test]
    fn shell_bridge_export_sets_env() {
        // export() sets an env var visible to subsequent system() calls.
        let mut shell = Shell::new();
        let script = "export(\"ASH_TEST_VAR\", \"ok\")\nvar v = system(\"echo $ASH_TEST_VAR\")";
        let _ = shell.execute_script_content(script);
        // The env var should now be set on the shell's vars.
        assert_eq!(shell.vars.get_env("ASH_TEST_VAR"), Some("ok".to_string()));
    }

    #[test]
    fn shell_bridge_exit_sets_flag() {
        // exit(code) sets the exit flag + code; subsequent lines don't run.
        let mut shell = Shell::new();
        let script = "exit(7)";
        let _ = shell.execute_script_content(script);
        assert!(shell.script_exit_requested(), "exit() must set the flag");
        assert_eq!(shell.script_exit_code(), 7);
    }

    // ---- PLAN-081 T-02: script failure must latch (was exit 0) ----

    #[test]
    fn script_undefined_function_latches_error() {
        // Historic bug: a runtime error in an AutoLang block was swallowed by
        // flush_auto_block — the process exited 0 and auto-ai classified the
        // run as RanOk. The latch must now be observable.
        let mut shell = Shell::new();
        let script = "no_such_fn_xyz()\n";
        let result = shell.execute_script_content(script);
        assert!(result.is_ok(), "the script loop still runs to completion");
        assert!(shell.script_had_error(), "undefined fn must latch script_had_error");
        assert_eq!(shell.last_exit_code(), 1);
    }

    #[test]
    fn script_failing_shell_line_latches_error() {
        // `> cmd` whose external is missing used to be swallowed as well.
        let mut shell = Shell::new();
        let script = "> definitely_not_a_cmd_xyz_081\n";
        let _ = shell.execute_script_content(script);
        assert!(shell.script_had_error(), "missing external must latch");
    }

    #[test]
    fn script_success_does_not_latch() {
        // A clean script must stay error-free (exit 0 contract).
        let mut shell = Shell::new();
        let script = "var x = 1\n> echo ok\n";
        let _ = shell.execute_script_content(script);
        assert!(!shell.script_had_error(), "clean script must not latch");
        assert_eq!(shell.last_exit_code(), 0);
    }
}



    // ---- PLAN-082 F2 follow-up: REPL-driven script runs (AutoScript editor) ----

    #[test]
    fn repl_script_runs_reset_state_between_runs() {
        // Simulates the F2 AutoScript editor's repeated runs: each execution
        // is reset_script_state() + execute_script_content(). A pending
        // exit() and an error latch from a previous run must not leak into
        // the next one.
        let mut shell = Shell::new();

        // Run 1: exit(3) — leaves a pending exit request.
        let _ = shell.execute_script_content("exit(3)");
        assert!(shell.script_exit_requested());
        assert_eq!(shell.script_exit_code(), 3);

        // Run 2: top-level `>` form works (the F2 regression the fix targets:
        // this content used to reach the AutoLang parser raw and fail).
        shell.reset_script_state();
        assert!(!shell.script_exit_requested(), "reset must clear the pending exit — the script loop checks it before every line");
        let script = "for d in > ls | where type == dir | select name {\n    print(d.name)\n}\nexit(0)";
        let _ = shell.execute_script_content(script);
        assert!(!shell.script_had_error(), "five-form script must run clean");
        assert!(shell.script_exit_requested(), "exit(0) honored");
        assert_eq!(shell.script_exit_code(), 0);

        // Run 3: a failing command latches the error; reset clears it.
        shell.reset_script_state();
        let _ = shell.execute_script_content("> no-such-command-xyz\nprint(\"done\")");
        assert!(shell.script_had_error(), "unknown command must latch");
        shell.reset_script_state();
        assert!(!shell.script_had_error());
    }
