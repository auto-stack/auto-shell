//! Command execution module
//!
//! Handles execution of built-in commands, external commands, and Auto functions.
//!
//! Pure logic submodules (data, value_helpers, external) live in `core::cmd`.
//! Terminal-dependent submodules (builtin, fs, pipeline, etc.) stay here.

use miette::Result;
use std::path::Path;

// Re-export core cmd submodules for backward compatibility
pub use crate::core::cmd::data;
pub use crate::core::cmd::external;
pub use crate::core::cmd::value_helpers;

// Frontend-only submodules (have terminal deps or complex cross-deps)
pub mod auto;
pub mod builtin;
pub mod commands;
pub mod format;
pub mod fs;
pub mod parser;
pub mod registry;

pub use registry::CommandRegistry;

/// Argument type for command signatures
#[derive(Clone, Debug)]
pub struct Argument {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub is_flag: bool,
    pub is_option: bool,  // Named option: --name VALUE (takes next arg as value)
    pub short: Option<char>,  // Short flag alias (e.g., 'a' for 'all')
    pub default: Option<String>, // Default value for optional positionals/options
}

// Bridge: auto-shell Signature → ash-core CompletionSignature
impl From<Signature> for crate::completions::CompletionSignature {
    fn from(sig: Signature) -> Self {
        Self {
            name: sig.name,
            description: sig.description,
            arguments: sig.arguments.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<Argument> for crate::completions::CompletionArgument {
    fn from(arg: Argument) -> Self {
        Self {
            name: arg.name,
            description: arg.description,
            required: arg.required,
            is_flag: arg.is_flag,
            short: arg.short,
            is_option: arg.is_option,
        }
    }
}

/// Command signature for help generation and validation
#[derive(Clone, Debug)]
pub struct Signature {
    pub name: String,
    pub description: String,
    pub arguments: Vec<Argument>,
    /// Extra text shown after the argument list in --help
    pub extra_help: Option<String>,
    /// PLAN-091: pass all non-help tokens verbatim as positionals (for `where`, `complete`, etc.)
    pub passthrough_flags: bool,
}

impl Signature {
    pub fn new(name: &str, description: &str) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            arguments: Vec::new(),
            extra_help: None,
            passthrough_flags: false,
        }
    }

    /// Pass all non-help arguments verbatim as positionals without flag validation.
    pub fn passthrough_flags(mut self) -> Self {
        self.passthrough_flags = true;
        self
    }

    /// Add a required positional argument.
    pub fn required(mut self, name: &str, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: true,
            is_flag: false,
            is_option: false,
            short: None,
            default: None,
        });
        self
    }

    /// Add an optional positional argument.
    pub fn optional(mut self, name: &str, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: false,
            is_flag: false,
            is_option: false,
            short: None,
            default: None,
        });
        self
    }

    /// Add an optional positional argument with a default value.
    pub fn optional_default(mut self, name: &str, default: &str, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: false,
            is_flag: false,
            is_option: false,
            short: None,
            default: Some(default.to_string()),
        });
        self
    }

    /// Add a boolean flag (--name).
    pub fn flag(mut self, name: &str, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: false,
            is_flag: true,
            is_option: false,
            short: None,
            default: None,
        });
        self
    }

    /// Add a boolean flag with a short alias (-s, --short).
    pub fn flag_with_short(mut self, name: &str, short: char, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: false,
            is_flag: true,
            is_option: false,
            short: Some(short),
            default: None,
        });
        self
    }

    /// Add a named option that takes a value (--name VALUE).
    pub fn option(mut self, name: &str, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: false,
            is_flag: false,
            is_option: true,
            short: None,
            default: None,
        });
        self
    }

    /// Add a named option with a short alias (-n VALUE, --name VALUE).
    pub fn option_with_short(mut self, name: &str, short: char, description: &str) -> Self {
        self.arguments.push(Argument {
            name: name.to_string(),
            description: description.to_string(),
            required: false,
            is_flag: false,
            is_option: true,
            short: Some(short),
            default: None,
        });
        self
    }

    /// Add extra help text shown at the bottom of --help output.
    pub fn extra_help(mut self, text: &str) -> Self {
        self.extra_help = Some(text.to_string());
        self
    }

    /// Generate a --help text string from this signature.
    pub fn format_help(&self) -> String {
        let mut help = String::new();

        // Usage line
        help.push_str(&format!("{} — {}\n\n", self.name, self.description));
        help.push_str("USAGE:\n");
        help.push_str(&format!("  {}", self.name));

        for arg in &self.arguments {
            if arg.is_flag {
                // Flags shown in options section
            } else if arg.is_option {
                help.push_str(&format!(" [--{} <{}>]", arg.name, arg.name));
            } else if arg.required {
                help.push_str(&format!(" <{}>", arg.name));
            } else {
                help.push_str(&format!(" [{}]", arg.name));
            }
        }
        help.push('\n');

        // Arguments section
        let has_args = self.arguments.iter().any(|a| !a.is_flag && !a.is_option);
        if has_args {
            help.push_str("\nARGS:\n");
            for arg in &self.arguments {
                if !arg.is_flag && !arg.is_option {
                    let default = arg.default.as_ref().map(|d| format!(" [default: {}]", d)).unwrap_or_default();
                    help.push_str(&format!("  <{}>  {}{}\n", arg.name, arg.description, default));
                }
            }
        }

        // Options section
        let has_opts = self.arguments.iter().any(|a| a.is_flag || a.is_option);
        if has_opts {
            help.push_str("\nOPTIONS:\n");
            for arg in &self.arguments {
                if arg.is_flag {
                    let short = arg.short.map(|s| format!("-{}, ", s)).unwrap_or_default();
                    help.push_str(&format!("  {}--{}  {}\n", short, arg.name, arg.description));
                } else if arg.is_option {
                    let short = arg.short.map(|s| format!("-{}, ", s)).unwrap_or_default();
                    help.push_str(&format!("  {}--{} <{}>  {}\n", short, arg.name, arg.name, arg.description));
                }
            }
            help.push_str("  --help  Show this help message\n");
        }

        // Extra help
        if let Some(ref extra) = self.extra_help {
            help.push_str(&format!("\n{}\n", extra));
        }

        help
    }
}

/// The minimal Shell API that commands need (Plan 037 M1).
///
/// Commands access the Shell exclusively through these 7 methods — never via
/// direct field access. Defining them as a trait decouples `Command::run` from
/// the concrete `Shell` type, so the command layer doesn't depend on the full
/// Shell implementation (a prerequisite for splitting the TUI into its own
/// crate in M2).
pub trait ShellContext {
    /// Current working directory.
    fn pwd(&self) -> std::path::PathBuf;
    /// Resolve a path argument relative to cwd, with sandbox enforcement.
    fn resolve_path(&self, arg: &str, for_write: bool) -> Result<std::path::PathBuf>;
    /// PLAN-111: Resolve a path relative to cwd without following a leaf symlink
    /// or Windows junction (enforcing `--sandbox` against the parent directory).
    fn resolve_path_no_follow(&self, arg: &str) -> Result<std::path::PathBuf> {
        let p = std::path::Path::new(arg);
        if p.is_absolute() {
            Ok(p.to_path_buf())
        } else {
            Ok(self.pwd().join(p))
        }
    }
    /// Whether this command is the last stage of a pipeline (writes to terminal).
    fn is_pipeline_last(&self) -> bool;
    /// PLAN-117: whether this command's output is being rendered directly for
    /// human terminal display (pipeline-final, not structured AV query capture,
    /// not agent structured capture, not `--json`, not `--bash-compat`).
    fn wants_code_display(&self) -> bool {
        self.is_pipeline_last()
    }
    /// The command registry (for help/introspection).
    fn registry(&self) -> &crate::cmd::registry::CommandRegistry;
    /// Execute a sub-command string (returns captured stdout, if any).
    fn execute(&mut self, input: &str) -> Result<Option<String>>;
    /// PLAN-115: execute a sub-command string with temporary cwd/env overrides,
    /// unconditionally restoring the caller's cwd and session env afterward.
    fn execute_with_overrides(
        &mut self,
        input: &str,
        _cwd: Option<&std::path::Path>,
        _env_ops: &[ash_core::cmd::external::EnvOp],
    ) -> Result<Option<String>> {
        self.execute(input)
    }
    /// Change the working directory.
    fn cd(&mut self, path: &str) -> Result<()>;
    /// Source (execute) a script file.
    fn execute_script_file(&mut self, path: &std::path::Path) -> Result<()>;
    /// Plan 037 M2.2: the interactive pager hook, if one is injected by the
    /// frontend (ash's `frontend/` module tree, ex-ash-tui). `None` for
    /// dep-free/embedded consumers; `show
    /// --pager` then falls through to streamed highlighting. Commands access
    /// this via the trait rather than the concrete `Shell`.
    fn pager_hook(&self) -> Option<&dyn crate::shell::PagerHook>;
    /// Plan 077 E3: emit one live-progress line to the frontend's dynamic
    /// tail (when a live channel is installed around `execute`). Long-running
    /// structured commands call this as results arrive; the default no-op
    /// keeps every other implementor untouched.
    fn emit_tail(&mut self, _line: &str) {}
    /// PLAN-090: structured SQLite history store, when attached by the REPL.
    fn history_store(&self) -> Option<&crate::history_store::HistoryStore> {
        None
    }
    /// PLAN-090: active REPL history session ID, when attached.
    fn history_session_id(&self) -> Option<i64> {
        None
    }
    /// PLAN-092: session-scoped child process environment deltas.
    fn process_env(&self) -> ash_core::cmd::external::ProcessEnv {
        ash_core::cmd::external::ProcessEnv::default()
    }
    /// PLAN-104: look up an environment variable from the shell's session view.
    fn get_env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
    /// PLAN-110: active script file path (when executing a script file via `ash <file>` or `source`).
    fn script_path(&self) -> Option<&std::path::Path> {
        None
    }
    /// PLAN-110: positional arguments passed to the active script (`ash <file> arg1 arg2 ...`).
    fn script_args(&self) -> &[String] {
        &[]
    }
    /// PLAN-111: spawn a managed background child process in the current script scope.
    fn script_proc_spawn(
        &mut self,
        _program: &str,
        _args: &[String],
        _cwd: Option<&str>,
        _log_file: Option<&str>,
        _env_ops: &[ash_core::cmd::external::EnvOp],
    ) -> Result<crate::script_proc::ProcInfo> {
        miette::bail!("proc spawn is not supported in this shell context")
    }
    fn script_proc_status(&mut self, _id: &str) -> Result<crate::script_proc::ProcInfo> {
        miette::bail!("proc status is not supported in this shell context")
    }
    fn script_proc_wait(
        &mut self,
        _id: &str,
        _timeout_ms: Option<u64>,
        _pattern: Option<&str>,
    ) -> Result<crate::script_proc::ProcWaitInfo> {
        miette::bail!("proc wait is not supported in this shell context")
    }
    fn script_proc_tail(&mut self, _id: &str, _lines: usize) -> Result<Vec<String>> {
        miette::bail!("proc tail is not supported in this shell context")
    }
    fn script_proc_kill(&mut self, _id: &str) -> Result<crate::script_proc::ProcInfo> {
        miette::bail!("proc kill is not supported in this shell context")
    }
    fn script_proc_list(&mut self) -> Vec<crate::script_proc::ProcInfo> {
        Vec::new()
    }
    fn register_exit_hook(&mut self, _cmd: String) -> Result<()> {
        miette::bail!("trap-exit is not supported in this shell context")
    }
    fn list_exit_hooks(&self) -> Vec<String> {
        Vec::new()
    }
    fn clear_exit_hooks(&mut self) {}
    /// PLAN-114: evaluate the active `SecurityPolicy` before spawning an external command.
    fn check_policy(
        &self,
        _command: &str,
        _args: &[String],
        _is_external: bool,
    ) -> Result<ash_core::security::Decision> {
        Ok(ash_core::security::Decision::Allow)
    }
    /// PLAN-114: acquire an exclusive advisory file lock scoped to the current script.
    fn lock_acquire(&mut self, _path: &str, _timeout_ms: u64) -> Result<crate::script_lock::LockInfo> {
        miette::bail!("lock acquire is not supported in this shell context")
    }
    fn lock_release(&mut self, _id_or_path: &str) -> bool {
        false
    }
    fn lock_list(&self) -> Vec<crate::script_lock::LockInfo> {
        Vec::new()
    }
}

/// Trait that all shell commands must implement
pub trait Command {
    /// Get the command name
    fn name(&self) -> &str;

    /// Get the command signature
    fn signature(&self) -> Signature;

    /// Execute the command with typed AtomPipeline data (primary method).
    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        input: ash_core::pipeline::AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<ash_core::pipeline::AtomPipeline>;

    /// Whether this command can be safely re-spawned as an `ash -c`
    /// subprocess to produce a true OS-pipe stream when it appears in the
    /// middle of a pipeline (e.g. `show file.rs | less`).
    ///
    /// Commands that depend on shell state (aliases, variables, working
    /// directory beyond `cwd`) or that consume pipeline input should return
    /// `false`.  Default is `false`; opt in by overriding.
    fn is_streamable_producer(&self) -> bool {
        false
    }
}

/// Execute a command (built-in or external)
pub fn execute_command(input: &str, current_dir: &Path) -> Result<Option<String>> {
    let input = input.trim();

    // Check for built-in commands
    if let Some(output) = builtin::execute_builtin(input, current_dir)? {
        return Ok(Some(output));
    }

    // Otherwise, execute as external command
    external::execute_external(input, current_dir, false)
}
