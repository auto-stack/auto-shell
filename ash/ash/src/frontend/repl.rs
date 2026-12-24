use miette::Result;
use reedline::{
    default_emacs_keybindings, default_vi_insert_keybindings, default_vi_normal_keybindings,
    EditCommand, Emacs,
    KeyCode, KeyModifiers, Reedline, ReedlineEvent, ReedlineMenu, Signal, Vi,
};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use crate::menu::{AshMenu, AshMenuConfig};
use auto_shell::completions::CompletionSignature;
use auto_shell::completions::definitions;
use crate::completions_reedline::{CompletionState, ShellCompleter};
use auto_shell::script_engine::ScriptEngine;
use auto_shell::script_session::RunOutcome;
use crate::term::hinter::AshHinter;
use ash_core::completions::CompletionProvider;
use crate::prompt::AshPrompt;
use auto_shell::shell::Shell;
use crate::term::abbr_mode::AbbrEditMode;
use crate::term::highlight::{AshHighlighter, HighlightContext, LiveBuffer};
use crate::term::sqlite_history::AshSqliteHistory;
use auto_shell::history_store::HistoryStore;

/// Read-Eval-Print Loop for AutoShell
pub struct Repl {
    shell: Shell,
    line_editor: Reedline,
    prompt: AshPrompt,
    /// Shared completion state — updated after each cd/pushd/etc.
    completion_state: Arc<Mutex<CompletionState>>,
    /// Plan 322: Input mode state (Shell/AutoScript/AI + lock + continuation).
    mode_state: auto_shell::repl_mode::ModeState,
    /// Plan 027: Lazy-initialized persistent AI chat session.
    chat: Option<auto_shell::ai::ChatSession>,
    /// Plan 072 M2 (S-3): receiving end of the chat approval gate — the
    /// agent queues non-readonly commands here; each turn drains them for a
    /// user verdict ([Enter] run / [e] replace / anything else cancel).
    ai_proposals: Option<std::sync::mpsc::Receiver<String>>,
    /// PLAN-089: shared semantic context for live syntax highlighting.
    highlight_ctx: Arc<RwLock<HighlightContext>>,
    /// PLAN-089: whether OSC 133 shell integration markers are enabled.
    osc133_enabled: bool,
    /// PLAN-090: structured SQLite history store (file-backed or in-memory for --private).
    history_store: HistoryStore,
    /// PLAN-103: shared cwd kept in sync with `Shell::pwd()` for `AshHinter`.
    live_cwd: Arc<RwLock<PathBuf>>,
    /// PLAN-103: opt-in live tail preview viewport for single external commands.
    live_tail: bool,
    /// PLAN-103: requested exit code from `exit [N]` so `main()` exits after Drop.
    exit_code: i32,
}

impl Repl {
    /// Create a new REPL instance
    pub fn new() -> Result<Self> {
        Self::with_script_engine(ScriptEngine::default(), Default::default())
    }

    pub fn with_script_engine(
        engine: ScriptEngine,
        policy: ash_core::security::SecurityPolicy,
    ) -> Result<Self> {
        Self::with_script_engine_and_private(engine, policy, false)
    }

    pub fn with_script_engine_and_private(
        engine: ScriptEngine,
        policy: ash_core::security::SecurityPolicy,
        private_mode: bool,
    ) -> Result<Self> {
        Self::with_options(engine, policy, private_mode, false)
    }

    pub fn with_options(
        engine: ScriptEngine,
        policy: ash_core::security::SecurityPolicy,
        private_mode: bool,
        login_mode: bool,
    ) -> Result<Self> {
        let mut shell = Shell::with_script_engine(engine);
        if engine == ScriptEngine::Av && policy.active() {
            shell.set_policy(policy.clone());
        }
        // Plan 037 M2.1: inject the TUI render hook so structured data renders
        // as ratatui tables (decoupled from Shell via the RenderHook trait).
        shell.set_render_hook(Box::new(crate::renderer::TuiRenderHook));
        // Plan 037 M2.2: inject the interactive pager (for `show --pager`) and
        // register the terminal-only commands (less/more/color) that moved out
        // of auto-shell. Without these, --pager falls through to streamed
        // highlighting and those commands are unavailable.
        shell.set_pager_hook(Box::new(crate::commands::TuiPagerHook));
        shell.register_commands(crate::commands::terminal_commands());
        // PLAN-104: Login shell initialization — import /etc/profile env (Unix)
        // BEFORE user-persisted env.at so user overrides win.
        if login_mode {
            #[cfg(unix)]
            import_unix_etc_profile(&mut shell);
        }

        // Plan 309 Task 1.2 P4: apply persisted env from ~/.config/ash/env.at.
        shell.load_env_persistence();

        // Plan 302 Step 4.2: Load ~/.config/ash.toml
        let shell_config = auto_shell::config::AshShellConfig::load();

        // Apply aliases from config
        for (name, value) in &shell_config.aliases {
            shell.set_alias(name, value);
        }

        // Plan 302 Step 1.3: Load ~/.ashrc (user startup script — like .bashrc).
        // This is where user-defined functions (AutoLang `fn`) and aliases live.
        // On first start (file missing), seed it with example functions so users
        // discover the feature. Functions defined here register into the
        // persistent session and are callable from the prompt.
        if let Some(home) = auto_shell::auto_config::home_dir() {
            if login_mode {
                let profile_path = home.join(".ash_profile");
                if profile_path.is_file() {
                    if let Err(error) = shell.source_file(&profile_path) {
                        eprintln!("Error: {error}");
                    }
                }
            }
            let rc_path = home.join(".ashrc");
            if !rc_path.exists() {
                // First run: create a default .ashrc with example functions.
                if let Ok(content) = std::str::from_utf8(auto_shell::DEFAULT_ASHRC.as_bytes()) {
                    let _ = std::fs::write(&rc_path, content);
                }
            }
            if let Err(error) = shell.source_file(&rc_path) {
                if engine == ScriptEngine::Av {
                    eprintln!("Error: {error}");
                }
            }
        }

        // Plan 033: load installed plugins (sources plugin `functions.ash`,
        // records capability warnings). Completion & SmartCommand contributions
        // are picked up lazily by their respective loaders.
        let plugin_report = auto_shell::plugin::load_all_plugins(&mut shell)?;
        plugin_report.print_to_stderr();
        if engine == ScriptEngine::AutoVm && policy.active() {
            shell.set_policy(policy);
        }

        // PLAN-105: enable opt-in ecosystem bridges (`[integrations]`).
        if shell_config.integrations.zoxide {
            if let Err(e) = shell.enable_bridge("zoxide") {
                eprintln!("bridge zoxide: {e}");
            }
        }
        if shell_config.integrations.direnv {
            if let Err(e) = shell.enable_bridge("direnv") {
                eprintln!("bridge direnv: {e}");
            }
        }

        shell.enable_script_interrupts();
        // PLAN-105: pre-warm syntect grammars in background only for interactive REPL.
        auto_shell::cmd::commands::code_highlight::warmup();

        // PLAN-090: SQLite structured history (or in-memory for --private).
        let history_store = if private_mode {
            HistoryStore::open_in_memory()?
        } else {
            let db_path = Self::get_history_db_path()?;
            let legacy_txt = Self::get_history_path().ok();
            HistoryStore::open_file(&db_path, legacy_txt.as_deref())?
        };
        let session_id = Reedline::create_history_session_id();
        shell.set_history_store(history_store.clone(), session_id.map(i64::from));
        let history = Box::new(AshSqliteHistory::new(
            history_store.clone(),
            session_id,
            shell_config.history_size,
        ));

        // Create completer for Tab completion (with registry + custom def signatures)
        let completion_sigs: Vec<CompletionSignature> = shell.completion_signatures();

        // Create CompletionProvider and register external command definitions
        let mut provider = CompletionProvider::new();
        definitions::register_all(&mut provider);

        // Shared state for completion (cwd, etc.)
        let completion_state = Arc::new(Mutex::new(CompletionState::new(shell.pwd().to_path_buf())));

        let completer = Box::new(ShellCompleter::new(
            completion_sigs,
            provider,
            Arc::clone(&completion_state),
        ));

        // Use AshMenu (adaptive completion menu replacing ColumnarMenu)
        let completion_menu = Box::new(AshMenu::new(AshMenuConfig {
            name: "completion_menu".to_string(),
            ..Default::default()
        }));

        // History candidate menu — a separate list sourced from history
        // (NOT the command-based Tab completions). Bound to Ctrl+R. This is
        // the fzf-history style "popup of all matching history entries".
        let history_menu = Box::new(AshMenu::new(AshMenuConfig {
            name: "history_menu".to_string(),
            ..Default::default()
        }));

        // Plan 302 Step 3.2: Determine edit mode (Vi or Emacs)
        // Priority: $ASH_EDIT_MODE env var > ash.toml edit_mode > ~/.ashrc
        let use_vi = std::env::var("ASH_EDIT_MODE").map(|v| v == "vi").unwrap_or_else(|_| {
            if shell_config.is_vi_mode() {
                return true;
            }
            // Fallback: check ~/.ashrc for "set editing-mode vi"
            if let Some(home) = auto_shell::auto_config::home_dir() {
                let rc = home.join(".ashrc");
                if let Ok(content) = std::fs::read_to_string(&rc) {
                    return content.lines().any(|line| {
                        let line = line.trim();
                        line == "set editing-mode vi"
                    });
                }
            }
            false
        });

        // The editor's edit mode (Emacs/Vi + ash keybindings) is built by
        // `build_edit_mode`. Multi-line editing lives in the editor modal
        // (`editor_overlay`, Plan 070), not in reedline.
        let edit_mode = build_edit_mode(use_vi);

        // Create modular prompt (AshPrompt) with optional OSC 133 markers (PLAN-089)
        // and opt-in external Starship bridge (PLAN-105).
        let osc133_enabled = crate::term::osc133::should_enable_osc133(shell_config.shell_integration);
        let use_starship = shell_config.integrations.starship
            || std::env::var("ASH_PROMPT")
                .is_ok_and(|v| v.eq_ignore_ascii_case("starship"));
        let prompt = AshPrompt::new(auto_shell::prompt::AshConfig::load())
            .with_osc133(osc133_enabled)
            .with_starship(use_starship);
        prompt.set_venv_name(shell.active_venv_name());

        // PLAN-089: shared live buffer & semantic highlight context.
        let highlight_ctx = Arc::new(RwLock::new(HighlightContext::new(
            shell.builtin_command_names(),
            shell.aliases().keys().cloned().collect(),
            shell.abbr_table(),
            shell.pwd(),
            shell.get_env_var("PATH"),
        )));
        let live_buffer = Arc::new(Mutex::new(LiveBuffer::default()));
        let live_cwd = Arc::new(RwLock::new(shell.pwd()));
        let live_tail = shell_config.live_tail;

        let edit_mode: Box<dyn reedline::EditMode> = Box::new(AbbrEditMode::new(
            edit_mode,
            shell.abbr_table(),
            Arc::clone(&live_buffer),
            Some(history_store.clone()),
            shell_config.inline_abbr,
        ));

        // Plan 302: Fish-style autosuggestion hinter (configurable).
        // Plan 032 M1.2: replaced reedline's CwdAwareHinter with AshHinter,
        // which keeps the same prefix-match behavior and adds a fuzzy
        // (prefix-subsequence) fallback so typing `gcm` can ghost-complete to
        // `git commit -m`. No AI here — real-time ghost-text must stay local.
        let hinter: Option<Box<AshHinter>> = if shell_config.autosuggestion {
            // Explicit dim style so the hint is clearly distinguishable from typed
            // text — reedline's default `LightGray` is too close to the terminal's
            // default foreground on Windows and reads as normal text.
            let hint_style = nu_ansi_term::Style::new()
                .fg(nu_ansi_term::Color::DarkGray)
                .italic();
            Some(Box::new(
                AshHinter::default()
                    .with_style(hint_style)
                    .with_min_chars(shell_config.autosuggestion_min_chars)
                    .with_live_cwd(Arc::clone(&live_cwd)),
            ))
        } else {
            None
        };

        // Plan 302 Step 3.1 / PLAN-089 T-02: always install AshHighlighter so
        // LiveBuffer stays updated for inline `abbr` even if coloring is off.
        let highlighter = Box::new(AshHighlighter::with_context(
            Arc::clone(&highlight_ctx),
            live_buffer,
            shell_config.syntax_highlighting,
        ));

        let kitty_enabled = shell_config.kitty_keyboard
            && std::env::var("ASH_KITTY_KEYBOARD").as_deref() != Ok("0");

        let mut line_editor = Reedline::create()
            .with_history(history)
            .with_history_session_id(session_id)
            .with_history_exclusion_prefix(Some(" ".to_string()))
            .with_cwd(Some(shell.pwd().to_string_lossy().into_owned()))
            .with_completer(completer)
            .with_menu(ReedlineMenu::EngineCompleter(completion_menu))
            .with_menu(ReedlineMenu::HistoryMenu(history_menu))
            .with_quick_completions(true)
            .with_partial_completions(true)
            .use_bracketed_paste(shell_config.bracketed_paste)
            .use_kitty_keyboard_enhancement(kitty_enabled)
            .with_edit_mode(edit_mode)
            .with_highlighter(highlighter);

        if let Some(h) = hinter {
            line_editor = line_editor.with_hinter(h);
        }

        let repl = Self {
            shell,
            line_editor,
            prompt,
            completion_state,
            mode_state: Default::default(),
            chat: None,
            ai_proposals: None,
            highlight_ctx,
            osc133_enabled,
            history_store,
            live_cwd,
            live_tail,
            exit_code: 0,
        };
        // Populate completion state (aliases, abbrs, Auto fns, PATH, session vars)
        // immediately after loading ~/.ashrc and plugins.
        repl.sync_completion_state();
        Ok(repl)
    }

    /// PLAN-084 T-03: select the script engine for the interactive session
    /// (`--script-engine av`). The default engine's submissions keep their
    /// historical path; the candidate runs each one as its own program and
    /// carries the session's bindings by text between them.
    pub fn set_script_engine(&mut self, engine: ScriptEngine) {
        self.shell.set_script_engine(engine);
    }

    /// Get the path to the legacy plain-text history file
    fn get_history_path() -> Result<PathBuf> {
        let mut history_path = auto_shell::auto_config::home_dir()
            .ok_or_else(|| miette::miette!("Could not determine home directory"))?;

        history_path.push(".auto-shell-history");
        Ok(history_path)
    }

    /// PLAN-090: Get the path to the SQLite structured history database
    fn get_history_db_path() -> Result<PathBuf> {
        let mut db_path = auto_shell::auto_config::home_dir()
            .ok_or_else(|| miette::miette!("Could not determine home directory"))?;

        db_path.push(".auto-shell-history.db");
        Ok(db_path)
    }

    /// Expand history references in the input line
    ///
    /// Supports: `!!` (last), `!n` (by number), `!-n` (relative),
    /// `!string` (prefix search), `!?string` (contains search).
    ///
    /// Returns Ok(true) if expansion occurred, Ok(false) if no expansion needed
    fn expand_line_history(&mut self, line: &mut String) -> Result<bool> {
        // Check if line contains history expansion character
        if !line.contains('!') {
            return Ok(false);
        }

        // Read history from SQLite store (works in --private mode too)
        let history_strings = self.history_store.recent_commands(1000);

        if history_strings.is_empty() {
            return Ok(false);
        }

        struct FileHistory {
            strings: Vec<String>,
        }
        impl ash_core::parser::history::History for FileHistory {
            fn search(&self, _query: Option<&str>) -> Vec<String> {
                self.strings.clone()
            }
        }

        let file_history = FileHistory { strings: history_strings };
        let expanded = ash_core::parser::history::expand_history(line, &file_history)?;

        if &expanded != line {
            *line = expanded;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Update the shared completion state with the current working directory
    /// and Plan 032 context plumbing (last command/exit code/recent
    /// history/aliases), so context-aware ranking and AI completion layers
    /// have a coherent snapshot on the next `complete()` call.
    fn sync_completion_state(&self) {
        // Pull history outside the lock: it does file I/O, and we never want
        // to hold the completion-state mutex across a read of the (potentially
        // large) history file.
        let recent = self.history_store.recent_commands(50);

        let cwd = self.shell.pwd();
        if let Ok(mut lc) = self.live_cwd.write() {
            *lc = cwd.clone();
        }
        if let Ok(mut state) = self.completion_state.lock() {
            state.current_dir = cwd.clone();
            // Plan 032 M0.3: mirror the shell accessors (029 §2.3) into the
            // completion context. `last_command_line()` is None before the
            // first command; map it so the Option round-trips faithfully.
            state.last_command = self.shell.last_command_line().map(String::from);
            state.last_exit_code = Some(self.shell.last_exit_code());
            state.history = recent;
            state.aliases = self.shell.aliases().clone();
            state.custom_signatures = self.shell.custom_def_signatures();
            state.path_env = self.shell.get_env_var("PATH");
            state.env_vars = self.shell.all_variable_names();
            state.abbrs = self.shell.abbr_entries();
            state.auto_functions = self.shell.auto_function_names();
        }
        if let Ok(mut ctx) = self.highlight_ctx.write() {
            ctx.cwd = cwd;
            let mut cmds: std::collections::HashSet<String> =
                self.shell.aliases().keys().cloned().collect();
            for name in self.shell.custom_def_names() {
                cmds.insert(name.to_string());
            }
            ctx.aliases = cmds;
            ctx.path_env = self.shell.get_env_var("PATH");
        }
        self.prompt.set_venv_name(self.shell.active_venv_name());
    }

    /// Plan 322: Update the AshPrompt character symbol based on ModeState.
    /// Also handles continuation prompt for multiline, and mirrors the lock
    /// into the Shell — the Shell owns the Auto/Shell dispatch (`locked_mode`),
    /// so without this the F2 lock only changed the prompt symbol and input
    /// still went through auto-detect.
    fn update_prompt(&mut self) {
        let symbol = self.mode_state.prompt();
        self.prompt.set_character_symbol(&symbol);
        self.shell.set_locked_mode(self.mode_state.locked);
    }

    /// Plan 322: apply a mode-switch prefix — toggle the lock (F1=\x11 Shell,
    /// F2=\x12 AutoScript) or unlock (Esc/F3 prefixes) and refresh the
    /// prompt. The mode is announced by the right-prompt tag (`auto`/`Shell`)
    /// and, for the AutoScript lock, by the editor box title — no banner
    /// lines in the transcript (Plan 070).
    fn apply_mode_switch(&mut self, prefix: char) {
        use auto_shell::repl_mode::InputMode;
        match prefix {
            '\x11' => self.mode_state.toggle_lock(InputMode::Shell),
            '\x12' => self.mode_state.toggle_lock(InputMode::AutoScript),
            _ => self.mode_state.unlock(),
        }
        self.update_prompt();
    }

    /// Plan 070: the AutoScript lock opens the editor box (single-shot). Any
    /// outcome — run (boxed echo + execute), cancel (boxed echo), or plain
    /// exit — returns to the normal inline mode afterwards. Mode keys pressed
    /// inside (F1-F3/Alt+1-3) exit and then switch modes like at the prompt.
    fn open_script_editor(&mut self) {
        let mut pending_prefix = None;
        match crate::editor_overlay::run_editor("", "▌# AutoScript") {
            crate::editor_overlay::EditorOutcome::Run(text) => {
                self.commit_script_echo("▌# AutoScript", &text, false);
                // PLAN-082 F2 follow-up: the AutoScript editor IS script mode —
                // route through the preprocessing layer (`execute_script_content`)
                // so the `>` five forms and top-level statements work here too,
                // instead of the single-command path that the AutoLang parser
                // rejects (`Expected term, got Gt`).
                let _ = self.execute_script_with_header(&text);
                self.after_editor_execute();
            }
            crate::editor_overlay::EditorOutcome::Cancelled(text) => {
                self.commit_script_echo("▌# AutoScript", &text, true);
            }
            crate::editor_overlay::EditorOutcome::Exit => {}
            // F2 inside the AutoScript editor means "leave" (we're already
            // there — unlock below, no reopen); other prefixes switch after.
            crate::editor_overlay::EditorOutcome::ExitThen('\x12') => {}
            crate::editor_overlay::EditorOutcome::ExitThen(p) => pending_prefix = Some(p),
        }
        self.mode_state.unlock();
        self.update_prompt();
        if let Some(p) = pending_prefix {
            self.dispatch_mode_prefix(p);
        }
    }

    /// Plan 070: Ctrl+O — one-shot editor box from any inline mode, seeded
    /// with the current line. Runs through the normal execution path (routing
    /// follows the current lock / auto-detect), then returns to the prompt.
    /// Mode keys pressed inside exit and then switch (F2 here re-enters the
    /// script editor via the lock, since Ctrl+O started outside it).
    fn run_editor_once(&mut self, prefill: &str) {
        match crate::editor_overlay::run_editor(prefill, "> 命令") {
            crate::editor_overlay::EditorOutcome::Run(text) => {
                self.commit_script_echo("> 命令", &text, false);
                let _ = self.execute_with_header(&text);
                self.after_editor_execute();
            }
            crate::editor_overlay::EditorOutcome::Cancelled(text) => {
                self.commit_script_echo("> 命令", &text, true);
            }
            crate::editor_overlay::EditorOutcome::Exit => {}
            crate::editor_overlay::EditorOutcome::ExitThen(p) => self.dispatch_mode_prefix(p),
        }
    }

    /// Apply a mode-switch prefix exactly like the run() keybinding branches
    /// do: F1/F2 toggle locks, F3 opens the AI chat. Shared by the editor's
    /// ExitThen outcomes (finish-plan finding ①).
    fn dispatch_mode_prefix(&mut self, prefix: char) {
        match prefix {
            '\x11' | '\x12' => self.apply_mode_switch(prefix),
            '\x13' => {
                let _ = self.run_chat_loop();
            }
            _ => {}
        }
    }

    /// Post-execution bookkeeping shared by both editor entry points — the
    /// same refreshes the inline run() loop does after a command.
    fn after_editor_execute(&mut self) {
        auto_shell::prompt::context::refresh_git_info_async(self.shell.pwd());
        self.sync_completion_state();
    }

    /// Plan 070: commit editor content into the linear transcript — a dim,
    /// rounded-border, line-numbered box (same visual language as the live
    /// editor box), so the echo reads as "what was in the box" and stays
    /// copy-friendly.
    fn commit_script_echo(&self, title: &str, text: &str, cancelled: bool) {
        println!(
            "{}",
            crate::editor_overlay::render_script_block(title, text, cancelled)
        );
    }


    /// Plan 027: the standalone AI chat loop. Owns the reedline editor until
    /// the user exits via Esc, F1/F2/F3 (mode switch), or
    /// `/exit`. Persists the conversation on exit.
    fn run_chat_loop(&mut self) -> Result<()> {
        // Lock AI mode so the prompt shows `▌?`.
        self.mode_state.locked = Some(auto_shell::repl_mode::InputMode::AI);
        self.update_prompt();

        // Lazily load the persistent session and print a banner.
        // `load()` builds the AiClient here, in a SYNCHRONOUS context — it
        // runs the blocking daemon probe, which must NOT happen inside the
        // async turn (see `frontend::ai::ChatSession` docs).
        //
        // Plan 072 M2 (S-3/S-5): the CLI session now carries the approval
        // gate (non-readonly commands become proposals, drained for a user
        // verdict after each turn) and runs under the interactive session's
        // security policy (`--read-only`/`--sandbox` constrain AI commands).
        if self.chat.is_none() {
            let (ptx, prx) = std::sync::mpsc::channel::<String>();
            match auto_shell::ai::ChatSession::load_with_script_engine(
                self.shell.policy.clone(),
                Some(ptx),
                self.shell.script_engine(),
            ) {
                Ok(session) => {
                    self.chat = Some(session);
                    self.ai_proposals = Some(prx);
                }
                Err(e) => {
                    eprintln!(
                        "  AI error: {}\n  (set ZHIPU_API_KEY / ANTHROPIC_API_KEY / \
                         OPENAI_API_KEY or start the aaid daemon)",
                        e
                    );
                    // Can't chat without a client — leave AI mode.
                    self.mode_state.locked = None;
                    self.update_prompt();
                    return Ok(());
                }
            }
        }
        let turns = self.chat.as_ref().expect("chat session initialized above").turn_count();
        if turns > 0 {
            println!("  * 已恢复 {} 轮对话 *", turns / 2);
            // Plan 079: replay the most recent rounds so "restored" is
            // visible — text turns only (⚙️/← tool lines are not replayed;
            // extract_transcript already skips them). Older rounds fold
            // into one line instead of flooding the screen.
            const RESTORE_REPLAY_ROUNDS: usize = 5;
            const RESTORE_MSG_LINES: usize = 8;
            const RESTORE_Q_CHARS: usize = 120;
            let transcript = self
                .chat
                .as_ref()
                .expect("chat session initialized above")
                .transcript();
            let mut rounds: Vec<Vec<&(bool, String)>> = Vec::new();
            for entry in &transcript {
                if entry.0 || rounds.is_empty() {
                    rounds.push(Vec::new());
                }
                rounds.last_mut().unwrap().push(entry);
            }
            let skip = rounds.len().saturating_sub(RESTORE_REPLAY_ROUNDS);
            if skip > 0 {
                println!("  \x1b[2m(更早 {skip} 轮已折叠)\x1b[0m");
            }
            for round in rounds.iter().skip(skip) {
                for (is_user, text) in round {
                    if *is_user {
                        println!("  \x1b[2m? {}\x1b[0m", brief_truncate(text, RESTORE_Q_CHARS));
                    } else {
                        let lines: Vec<&str> = text.lines().collect();
                        for line in lines.iter().take(RESTORE_MSG_LINES) {
                            println!("  {line}");
                        }
                        if lines.len() > RESTORE_MSG_LINES {
                            println!("  \x1b[2m…\x1b[0m");
                        }
                    }
                }
            }
        } else {
            println!("  * 开始新对话 *  (/clear 清空  /exit 退出  F1/F2/F3/Esc 离开)");
        }

        loop {
            let sig = self.line_editor.read_line(&self.prompt);
            let line = match sig {
                Ok(Signal::Success(l)) => l.trim().to_string(),
                Ok(Signal::CtrlD) => break,          // Ctrl-D exits chat
                Ok(Signal::CtrlC) => continue,       // Ctrl-C: new prompt, stay in chat
                Err(err) => {
                    eprintln!("Error: {}", err);
                    break;
                }
            };

            // Exit prefixes: Esc (\x14), F1/F2/F3 (\x11/\x12/\x13). Save,
            // then hand the prefix to the shared mode-switch helper
            // (toggle/unlock + prompt refresh + banner).
            if let Some(prefix) = line.chars().next() {
                if matches!(prefix, '\x11' | '\x12' | '\x13' | '\x14') {
                    if let Some(session) = self.chat.as_mut() {
                        let _ = session.save();
                    }
                    self.apply_mode_switch(prefix);
                    // If it was F1/F2/F3 with trailing text, we dropped it
                    // (chat doesn't interpret those). Acceptable for v1.
                    break;
                }
            }

            // Slash commands.
            if let Some(cmd) = auto_shell::ai::parse_slash_command(&line) {
                match cmd {
                    auto_shell::ai::SlashCommand::Exit => {
                        if let Some(session) = self.chat.as_mut() {
                            let _ = session.save();
                        }
                        self.mode_state.locked = None;
                        self.update_prompt();
                        break;
                    }
                    auto_shell::ai::SlashCommand::Clear => {
                        if let Some(session) = self.chat.as_mut() {
                            session.clear();
                            let _ = session.save();
                        }
                        println!("  * 对话已清空 *");
                        continue;
                    }
                }
            }

            // Unknown slash command → no-op notice.
            if line.starts_with('/') {
                println!("  未知命令: {} (可用: /clear /exit)", line);
                continue;
            }

            // Empty line → no-op.
            if line.is_empty() {
                continue;
            }

            // A real chat turn.
            let _ = self.handle_chat_turn(&line);
        }

        Ok(())
    }

    /// Plan 027/029: send one chat turn through the agent's ReAct loop. The
    /// agent may call ash command tools (pwd/ls/cat/...) mid-turn; tool events
    /// are rendered inline so the user sees what the agent is doing.
    fn handle_chat_turn(&mut self, user: &str) -> Result<()> {
        // Plan 075 E4: the turn rides the tail lease when possible — stream
        // events accumulate into TurnTailState (a render thread redraws the
        // dynamic viewport), and the whole transcript freezes linearly at
        // turn end. The user's input line is NOT erased: the question stays
        // in the transcript; the frozen block holds the reply only.
        let tail_state = if self.chat_tail_enabled() {
            Some(std::sync::Arc::new(std::sync::Mutex::new(
                crate::frontend::tail_chat::TurnTailState::new(),
            )))
        } else {
            None
        };

        let state_for_cb = tail_state.clone();
        let on_event: Arc<dyn Fn(auto_ai_agent::agent::StreamEvent) + Send + Sync> = Arc::new(
            move |ev| {
                // Sink: Live prints immediately (pre-075 fallback behavior);
                // Tail pushes into the turn state for the render thread.
                fn put_line(
                    state: &Option<
                        std::sync::Arc<
                            std::sync::Mutex<crate::frontend::tail_chat::TurnTailState>,
                        >,
                    >,
                    text: String,
                    kind: crate::frontend::tail_chat::LineKind,
                ) {
                    match state {
                        Some(st) => {
                            if let Ok(mut s) = st.lock() {
                                s.push_line(text, kind);
                            }
                        }
                        None => println!("{text}"),
                    }
                }
                match ev {
                    auto_ai_agent::agent::StreamEvent::Delta { text } => {
                        match &state_for_cb {
                            Some(st) => {
                                if let Ok(mut s) = st.lock() {
                                    s.push_delta(&text);
                                }
                            }
                            None => {
                                use std::io::Write;
                                print!("{text}");
                                let _ = std::io::stdout().flush();
                            }
                        }
                    }
                    auto_ai_agent::agent::StreamEvent::ToolStart { tool, args } => {
                        put_line(
                            &state_for_cb,
                            format!("  \x1b[2m\u{2699} {tool} {}\x1b[0m", brief_args(&args)),
                            crate::frontend::tail_chat::LineKind::Tool,
                        );
                    }
                    auto_ai_agent::agent::StreamEvent::Tool { tool, result, .. } => {
                        // Plan 079: line-count summary for multi-line output
                        // (a table's first line is its header — garbage to
                        // the user); skip the ← line entirely when empty.
                        let brief = brief_tool_result(&result);
                        if !brief.is_empty() {
                            put_line(
                                &state_for_cb,
                                format!("  \x1b[2m\u{2190} {tool}: {brief}\x1b[0m"),
                                crate::frontend::tail_chat::LineKind::Tool,
                            );
                        }
                    }
                    auto_ai_agent::agent::StreamEvent::Warning { text } => {
                        put_line(
                            &state_for_cb,
                            format!("  \x1b[2m\u{26a0}\u{fe0f} {text}\x1b[0m"),
                            crate::frontend::tail_chat::LineKind::Tool,
                        );
                    }
                    auto_ai_agent::agent::StreamEvent::Done { .. } => {} // keep chat output clean
                    // PLAN-083 T-03: thinking streams into the tail (dimmed,
                    // `·· ` prefix) and folds into a count line at freeze;
                    // without the tail lease it prints dimmed inline. No
                    // output at all while thinking is off.
                    auto_ai_agent::agent::StreamEvent::Thinking { text } => {
                        match &state_for_cb {
                            Some(st) => {
                                if let Ok(mut s) = st.lock() {
                                    s.push_thinking(&text);
                                }
                            }
                            None => {
                                use std::io::Write;
                                print!("\x1b[2m{text}\x1b[0m");
                                let _ = std::io::stdout().flush();
                            }
                        }
                    }
                    auto_ai_agent::agent::StreamEvent::TurnStart { .. }
                    | auto_ai_agent::agent::StreamEvent::TurnEnd { .. } => {}
                    auto_ai_agent::agent::StreamEvent::Error { message } => {
                        put_line(
                            &state_for_cb,
                            format!("  [error] {message}"),
                            crate::frontend::tail_chat::LineKind::Error,
                        );
                    }
                    auto_ai_agent::agent::StreamEvent::Cancelled { .. } => {
                        put_line(
                            &state_for_cb,
                            "  [cancelled]".to_string(),
                            crate::frontend::tail_chat::LineKind::Tool,
                        );
                    }
                }
            },
        );

        // Lease + render thread (single viewport writer; the REPL thread is
        // blocked inside block_on_async below). The done flag stays with the
        // REPL thread to stop the loop after the turn.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut render = None;
        let mut raw_guard = None;
        if let Some(state) = tail_state.clone() {
            if let Ok(lease) = crate::frontend::tail::TailLease::acquire(
                crate::frontend::tail_chat::CHAT_TAIL_HEIGHT,
            ) {
                let (terminal, guard) = lease.into_parts();
                let done_for_thread = done.clone();
                let start = std::time::Instant::now();
                render = Some(std::thread::spawn(move || {
                    let mut terminal = terminal;
                    while !done_for_thread.load(std::sync::atomic::Ordering::Relaxed) {
                        // Swallow key events so raw-mode bytes don't leak
                        // into the next reedline read_line.
                        while ratatui_crossterm::crossterm::event::poll(
                            std::time::Duration::from_millis(0),
                        )
                        .unwrap_or(false)
                        {
                            let _ = ratatui_crossterm::crossterm::event::read();
                        }
                        let _ = crate::frontend::tail_chat::draw_chat_frame(
                            &mut terminal,
                            &state,
                            start,
                        );
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                    crate::frontend::tail::freeze_viewport(&mut terminal);
                }));
                raw_guard = Some(guard);
            }
        }

        let session = self.chat.as_mut().expect("chat session initialized in run_chat_loop");
        // Plan 029 §7.2: refresh the agent's context (cwd/last-command/aliases)
        // before each turn — the user may have `cd`'d since the last turn.
        session.update_context(&self.shell);
        let result = auto_shell::ai::block_on_async(
            session.send_turn_streaming(user, on_event),
        );

        // Turn over: stop the render thread (it freezes the viewport on its
        // way out), restore cooked mode, print the frozen transcript, then
        // surface a transport error (if any) after the frozen block.
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = render {
            let _ = handle.join();
        }
        drop(raw_guard); // cooked mode before printing
        if let Some(state) = &tail_state {
            let mut s = match state.lock() {
                Ok(s) => s,
                Err(poisoned) => poisoned.into_inner(),
            };
            let frozen = s.frozen_lines();
            crate::frontend::tail_chat::print_frozen_turn(&frozen);
        }
        match result {
            Ok(_full_text) => {
                let _ = session.save();
            }
            Err(e) => {
                // PLAN-083 T-04: the API-key/daemon footer only helps when the
                // failure IS a connection/initialization problem. Turn-level
                // errors (loop detection, upstream refusal, quota) printed the
                // footer too, which misdirected diagnosis — the du reproduction
                // read as an auth problem when it was a loop cutoff.
                if wants_api_key_footer(&e) {
                    eprintln!(
                        "  AI error: {}\n  (set ZHIPU_API_KEY / ANTHROPIC_API_KEY / \
                         OPENAI_API_KEY or start the aaid daemon)",
                        e
                    );
                } else {
                    eprintln!("  AI error: {e}");
                }
            }
        }
        // Plan 072 M2 (S-3): approval gate — anything the agent proposed
        // (non-readonly commands) waits for the user's verdict here.
        self.drain_ai_proposals();
        Ok(())
    }
    /// Plan 075: chat turns use the dynamic tail unless disabled.
    fn chat_tail_enabled(&self) -> bool {
        !std::env::var("ASH_NO_TAIL")
            .map(|v| v == "1")
            .unwrap_or(false)
    }

    /// Plan 072 M2 (S-3): present each AI-proposed command for approval.
    /// `[Enter]` executes it (through the normal command path, under the
    /// session's security policy), `e` replaces it with an edited line,
    /// anything else (incl. Ctrl-C/Ctrl-D) cancels.
    fn drain_ai_proposals(&mut self) {
        // Drain first, then act — the verdict handling needs `&mut self`
        // (execute_with_header) which conflicts with the receiver borrow.
        let mut queued: Vec<String> = Vec::new();
        if let Some(rx) = self.ai_proposals.as_mut() {
            while let Ok(cmd) = rx.try_recv() {
                queued.push(cmd);
            }
        }
        for cmd in queued {
            println!("\n  \x1b[1m📋 建议命令\x1b[0m {cmd}");
            print!("  \x1b[2m[Enter] 执行 · [e] 输入替代命令 · 其他 取消\x1b[0m › ");
            use std::io::Write;
            let _ = std::io::stdout().flush();
            let verdict = match self.line_editor.read_line(&self.prompt) {
                Ok(Signal::Success(l)) => l.trim().to_string(),
                // Ctrl-C / Ctrl-D / EOF all cancel — never execute on abort.
                _ => {
                    println!("  已取消");
                    continue;
                }
            };
            match verdict.as_str() {
                "" => {
                    let _ = self.execute_with_header(&cmd);
                }
                "e" => {
                    print!("  \x1b[2m替代命令(空=取消):\x1b[0m ");
                    let _ = std::io::stdout().flush();
                    if let Ok(Signal::Success(edited)) = self.line_editor.read_line(&self.prompt) {
                        let edited = edited.trim();
                        if edited.is_empty() {
                            println!("  已取消");
                        } else {
                            let _ = self.execute_with_header(edited);
                        }
                    } else {
                        println!("  已取消");
                    }
                }
                _ => println!("  已取消"),
            }
        }
    }

    /// PLAN-082 F2 follow-up: run AutoScript-editor content through the
    /// script preprocessing layer (`execute_script_content`) — the `>` five
    /// forms, top-level statements, and heredocs live there. Mirrors
    /// [`Self::execute_with_header`]'s timing/failure-marker conventions;
    /// command output prints from within the script path (print_or_emit),
    /// so there is no returned snippet. Repeated runs reset the per-script
    /// bookkeeping first (error latch + pending `exit`) — file mode exits the
    /// process per script instead of reusing this.
    fn execute_script_with_header(&mut self, content: &str) -> i32 {
        let start = std::time::Instant::now();
        let exit_code = match self.shell.script_engine() {
            ScriptEngine::Av => self.execute_av_submission(content),
            ScriptEngine::AutoVm => self.execute_default_submission(content),
        };
        let elapsed = start.elapsed();
        self.prompt.set_last_status(Some(exit_code));
        self.prompt.set_cmd_duration_ms(Some(elapsed.as_millis() as u64));
        let term_width = crossterm::terminal::size().map(|(w, _)| w).unwrap_or(0);
        if let Some(status) =
            crate::block_header::render_failure_status(exit_code, elapsed, term_width)
        {
            println!("{}", status);
        }
        exit_code
    }

    /// The default engine's submission: the historical path, unchanged.
    fn execute_default_submission(&mut self, content: &str) -> i32 {
        self.shell.reset_script_state();
        let result = self.shell.execute_script_content(content);
        // Exit code contract mirrors main.rs's script mode: honor `exit(code)`,
        // then the error latch, then the shell's last code.
        let exit_code = match &result {
            Ok(()) => {
                if self.shell.script_exit_requested() {
                    self.shell.script_exit_code()
                } else if self.shell.script_had_error() {
                    1
                } else {
                    self.shell.last_exit_code()
                }
            }
            Err(_) => {
                let code = self.shell.last_exit_code();
                if code != 0 { code } else { 1 }
            }
        };
        if let Err(e) = &result {
            eprintln!("Error: {}", e);
        }
        exit_code
    }

    /// PLAN-084 T-03: one submission on the `av` candidate. While the run
    /// is in flight the shell survives Ctrl+C and the handler raises the
    /// run's cancel flag; the child process gets the console event itself
    /// and exits, the callback returns, and the run ends as cancelled —
    /// nothing after that point in the script runs. The session changes
    /// only on success.
    fn execute_av_submission(&mut self, content: &str) -> i32 {
        match self.shell.execute_av_editor(content) {
            RunOutcome::Success => 0,
            RunOutcome::Cancelled => {
                println!("  已取消");
                130
            }
            RunOutcome::Exit(code) => code,
            RunOutcome::Failed(message) => {
                eprintln!("Error: {message}");
                1
            }
        }
    }

    /// Plan 037 M3: execute a command and print its output, prefixed by a
    /// red right-aligned `✗` marker ONLY when the command failed. Success is
    /// silent — in the reedline CLI the typed input line sits directly above
    /// the result, and a "Nms ✓" line would carry no information (slow
    /// commands surface via the prompt's `$cmd_duration` module instead).
    ///
    /// Returns `(output_snippet, exit_code)`:
    /// - `output_snippet` — first 200 chars of output (for the suggest-next
    ///   context; empty on error or no output).
    /// - `exit_code` — the command's exit code (0 on success, non-zero on
    ///   error; for an `Err` from `execute` we report 1 since no code was set).
    ///
    /// reedline 0.44.0 cannot pin a header while output scrolls, so this is
    /// the plan's documented fallback. Non-interactive paths (`-c`/`-s`/script)
    /// do NOT go through here, keeping their machine-readable output free of
    /// decoration.
    fn execute_with_header(&mut self, command: &str) -> (String, i32) {
        // Plan 074 E2 / 077 E3: plain single external commands AND
        // instrumented structured commands get the live tail preview
        // (dynamic viewport while running → frozen linear output on
        // completion). Lease failure falls back to the normal path below.
        if let Some(kind) = self.should_tail(command) {
            if let Some(result) = self.try_execute_tail(command, kind) {
                return result;
            }
        }

        let start = std::time::Instant::now();
        let result = self.shell.execute(command);
        let elapsed = start.elapsed();

        // Exit code: Shell sets last_exit_code even on Err for security denies
        // etc.; for a generic Err with no code set, fall back to 1.
        let exit_code = result.as_ref().map(|_| self.shell.last_exit_code()).unwrap_or_else(|_| {
            let code = self.shell.last_exit_code();
            if code != 0 { code } else { 1 }
        });

        // Terminal width for right-aligning the marker (0 = unknown).
        let term_width = crossterm::terminal::size().map(|(w, _)| w).unwrap_or(0);

        // Print the failure marker (nothing on success), then the output.
        if let Some(status) = crate::block_header::render_failure_status(
            exit_code,
            elapsed,
            term_width,
        ) {
            println!("{}", status);
        }

        let snippet = match result {
            Ok(Some(s)) => {
                let snippet: String = s.chars().take(200).collect();
                auto_shell::shell::print_command_output(&s);
                snippet
            }
            Ok(None) => String::new(),
            Err(e) => {
                eprintln!("Error: {}", e);
                String::new()
            }
        };
        (snippet, exit_code)
    }

    /// Plan 074 E2 / 077 E3 / PLAN-103: eligibility for the live tail preview.
    /// Opt-in via `shell.live_tail = true` or `ASH_LIVE_TAIL=1` so ordinary
    /// external commands inherit the real TTY by default (preserving ANSI colors,
    /// pagers, progress bars, interactive prompts, and Ctrl+Z job control).
    /// `ASH_NO_TAIL=1` always forces off.
    fn should_tail(&self, command: &str) -> Option<crate::frontend::tail_cmd::TailKind> {
        if std::env::var("ASH_NO_TAIL").map(|v| v == "1").unwrap_or(false) {
            return None;
        }
        let enabled = self.live_tail
            || std::env::var("ASH_LIVE_TAIL").map(|v| v == "1").unwrap_or(false);
        if !enabled {
            return None;
        }
        if !crate::frontend::tail_cmd::tail_eligible_line(command) {
            return None;
        }
        let name = command.split_whitespace().next().unwrap_or("");
        if ash_core::cmd::interactive::is_interactive_command(command) {
            return None;
        }
        if self.shell.classify_is_external_pub(name) {
            Some(crate::frontend::tail_cmd::TailKind::External)
        } else if crate::frontend::tail_cmd::is_instrumented(name) {
            Some(crate::frontend::tail_cmd::TailKind::Structured)
        } else {
            None
        }
    }

    /// Plan 074 E2: run one command with the live tail preview. Returns the
    /// same `(snippet, exit_code)` contract as [`Self::execute_with_header`],
    /// or `None` when the lease can't be acquired (normal path takes over).
    ///
    /// Thread split: the REPL thread stays blocked inside `Shell::execute`
    /// (all engine semantics — policy, history, exit codes — unchanged);
    /// the lease's terminal moves to a render thread which is the viewport's
    /// single writer, draining the engine's line channel into a TailBuffer
    /// and redrawing on an 80ms cadence. Key events are drained and dropped
    /// so nothing leaks into the next reedline read (Ctrl+C cannot interrupt
    /// — known v1 limitation, plan 074 §3).
    fn try_execute_tail(&mut self, command: &str, kind: crate::frontend::tail_cmd::TailKind) -> Option<(String, i32)> {
        use crate::frontend::tail;
        use crate::frontend::tail_cmd;

        let start = std::time::Instant::now();
        if kind == crate::frontend::tail_cmd::TailKind::External {
            let _ = tail::TailLease::erase_inline_row();
        }
        let lease = tail::TailLease::acquire(tail_cmd::TAIL_HEIGHT).ok()?;
        let (terminal, guard) = lease.into_parts();

        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let buffer = std::sync::Arc::new(std::sync::Mutex::new(
            tail::TailBuffer::new(tail_cmd::VIEW_LINES),
        ));
        let label = tail_cmd::status_label(command);
        let render_start = start;

        let render = std::thread::spawn(move || {
            let mut terminal = terminal;
            loop {
                // Drain everything already queued, then wait for more.
                while let Ok(line) = rx.try_recv() {
                    if let Ok(mut b) = buffer.lock() {
                        b.push(line);
                    }
                }
                // Forward Ctrl+Z (suspend) / Ctrl+C (interrupt) while swallowing other
                // key events so raw-mode bytes don't leak into the next reedline read_line.
                while ratatui_crossterm::crossterm::event::poll(
                    std::time::Duration::from_millis(0),
                )
                .unwrap_or(false)
                {
                    if let Ok(ratatui_crossterm::crossterm::event::Event::Key(k)) =
                        ratatui_crossterm::crossterm::event::read()
                    {
                        if k.kind == ratatui_crossterm::crossterm::event::KeyEventKind::Press
                            && k.modifiers.contains(
                                ratatui_crossterm::crossterm::event::KeyModifiers::CONTROL,
                            )
                        {
                            match k.code {
                                ratatui_crossterm::crossterm::event::KeyCode::Char('z')
                                | ratatui_crossterm::crossterm::event::KeyCode::Char('Z') => {
                                    auto_shell::signal::request_suspend();
                                }
                                ratatui_crossterm::crossterm::event::KeyCode::Char('c')
                                | ratatui_crossterm::crossterm::event::KeyCode::Char('C') => {
                                    auto_shell::signal::request_interrupt();
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let _ = tail_cmd::draw_tail_frame(&mut terminal, &buffer, &label, render_start);
                match rx.recv_timeout(std::time::Duration::from_millis(80)) {
                    Ok(line) => {
                        if let Ok(mut b) = buffer.lock() {
                            b.push(line);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            // Final drain (lines raced with the disconnect), then freeze.
            while let Ok(line) = rx.try_recv() {
                if let Ok(mut b) = buffer.lock() {
                    b.push(line);
                }
            }
            tail::freeze_viewport(&mut terminal);
        });

        // Run through the engine — policy checks, history, exit-code and
        // did-you-mean all apply exactly as on the normal path.
        auto_shell::signal::clear_suspend_request();
        auto_shell::signal::clear_interrupt_request();
        self.shell.set_live_tail(Some(tx.clone()));
        let result = self.shell.execute(command);
        self.shell.set_live_tail(None);
        auto_shell::signal::clear_suspend_request();
        auto_shell::signal::clear_interrupt_request();
        drop(tx); // closes the channel → render thread exits and freezes.

        let _ = render.join();
        drop(guard); // cooked mode back before printing the frozen output.

        let elapsed = start.elapsed();
        let exit_code = result.as_ref().map(|_| self.shell.last_exit_code()).unwrap_or_else(|_| {
            let code = self.shell.last_exit_code();
            if code != 0 { code } else { 1 }
        });
        let term_width = crossterm::terminal::size().map(|(w, _)| w).unwrap_or(0);
        if let Some(status) = crate::block_header::render_failure_status(
            exit_code,
            elapsed,
            term_width,
        ) {
            println!("{}", status);
        }
        let snippet = match result {
            Ok(Some(s)) => {
                let snippet: String = s.chars().take(200).collect();
                if kind == crate::frontend::tail_cmd::TailKind::Structured {
                    // The frozen table is the artifact — print verbatim
                    // (E5 summary policy is for plain external output).
                    auto_shell::shell::print_command_output(&s);
                } else {
                    Self::print_frozen_output(&s);
                }
                snippet
            }
            Ok(None) => String::new(),
            Err(e) => {
                // Plan 076: a failing long build carries its whole stderr in
                // the message — summarize it like successful output instead
                // of dumping it in one eprintln.
                Self::print_frozen_output(&format!("Error: {e}"));
                String::new()
            }
        };
        Some((snippet, exit_code))
    }

    /// Plan 076 E5: freeze a completed command's output into the transcript
    /// — verbatim within [`tail_cmd::DEFAULT_FREEZE_MAX_LINES`], else a
    /// head+tail excerpt with the full text spilled to a temp file (pointed
    /// out for `show`).
    fn print_frozen_output(output: &str) {
        use crate::frontend::tail_cmd::{build_freeze_text, spill_full_output, FreezeText};
        match build_freeze_text(output) {
            FreezeText::Full => auto_shell::shell::print_command_output(output),
            FreezeText::Summary { excerpt, total_lines, total_bytes } => {
                println!("{excerpt}");
                match spill_full_output(output) {
                    Ok(path) => {
                        println!(
                            " 📄 完整输出({total_lines} 行 · {total_bytes} 字节):{}",
                            path.display()
                        );
                        println!("    查看: show {}", path.display());
                    }
                    Err(e) => println!(" ⚠️ 完整输出留存失败: {e}"),
                }
            }
        }
    }

    /// Open the current input line in $EDITOR (or vim/notepad) and return the result.
    /// Plan 304: Multi-line edit via Ctrl+E.
    fn edit_in_editor(&self, initial_content: &str) -> Result<String> {
        let tmp_dir = std::env::temp_dir();
        let tmp_file = tmp_dir.join("ash_edit_buffer.txt");
        std::fs::write(&tmp_file, initial_content)
            .map_err(|e| miette::miette!("editor: failed to write temp file: {}", e))?;

        // Determine editor: $VISUAL > $EDITOR > platform default
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| {
                if cfg!(windows) { "notepad".to_string() } else { "vim".to_string() }
            });

        // Parse editor command (may have args like "code --wait")
        let parts: Vec<&str> = editor.split_whitespace().collect();
        let (cmd, extra_args) = match parts.split_first() {
            Some((c, args)) => (*c, args.to_vec()),
            None => ("vim", vec![]),
        };

        let mut command = std::process::Command::new(cmd);
        command.args(&extra_args).arg(&tmp_file);

        // Inherit terminal for the editor
        let status = command.status()
            .map_err(|e| miette::miette!("editor: failed to launch '{}': {}", cmd, e))?;

        if !status.success() {
            return Err(miette::miette!("editor: exited with status {}", status));
        }

        let content = std::fs::read_to_string(&tmp_file)
            .map_err(|e| miette::miette!("editor: failed to read temp file: {}", e))?;

        // Clean up temp file
        let _ = std::fs::remove_file(&tmp_file);

        Ok(content.trim().to_string())
    }

    /// Plan 008 (MS2-A): apply a security policy to the underlying shell.
    pub fn set_policy(&mut self, policy: ash_core::security::SecurityPolicy) {
        self.shell.set_policy(policy);
    }

    /// PLAN-103: exit code requested by `exit [N]` inside the REPL.
    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    /// Run the REPL loop
    pub fn run(&mut self) -> Result<()> {
        // One-time Ctrl+C & job control handler init (protects ASH during commands)
        auto_shell::signal::init();
        auto_shell::signal::init_job_control();
        self.shell.set_interactive_job_control(true);
        let mut warned_active_jobs = false;

        // Plan 322: start with the mode-aware symbol (`>`) instead of the
        // pre-322 config default (`❯`), so the prompt looks the same before
        // and after the first F1/F2 switch.
        self.update_prompt();

        // Plan 070: one-time key legend; modes themselves live on the right
        // prompt (`auto` / `Shell` / `AI` tag).
        println!("{}", startup_legend());

        // Initial git cache: sync refresh + start filesystem watcher for cwd
        auto_shell::prompt::context::on_directory_changed(self.shell.pwd());

        loop {
            // PLAN-095: reap finished background jobs and update right-prompt badge.
            for note in self.shell.reap_job_notifications() {
                eprintln!("{note}");
            }
            let (running_jobs, stopped_jobs) = self.shell.job_counts();
            self.prompt.set_job_counts(running_jobs, stopped_jobs);

            // Plan 070: the AutoScript lock opens the editor box — any path
            // that leaves the lock set (F2 press, F2-exits-chat) enters it
            // here instead of showing an inline `▌#` prompt. Single-shot:
            // every outcome returns to the normal inline mode.
            if self.mode_state.locked == Some(auto_shell::repl_mode::InputMode::AutoScript) {
                self.open_script_editor();
                continue;
            }

            // Plan 029 §7.3: if a suggest-next fetch completed, show it before
            // the next prompt. (Best-effort: if it hasn't finished yet, nothing
            // shows — the fetch never blocks.)
            if let Some(suggestions) = auto_shell::ai::suggest::take_pending() {
                if !suggestions.is_empty() {
                    println!("\n  \x1b[2m\u{1f4a1} 接下来可能想:\x1b[0m");
                    for s in &suggestions {
                        println!("  \x1b[2m   {s}\x1b[0m");
                    }
                }
            }

            // Read input
            let sig = self.line_editor.read_line(&self.prompt);

            match sig {
                Ok(Signal::Success(line)) => {
                    let mut line = line.trim().to_string();

                    // Plan 322: Mode-switching prefix chars (from F1/F2/F3/Esc keybindings).
                    // \x11=F1 (toggle Shell lock), \x12=F2 (toggle Auto lock),
                    // \x14=Esc (unlock). Each switch prints a one-line mode banner.
                    if line.starts_with('\x11') {
                        self.apply_mode_switch('\x11');
                        continue;
                    }
                    if line.starts_with('\x12') {
                        self.apply_mode_switch('\x12');
                        continue;
                    }
                    if line.starts_with('\x14') {
                        self.apply_mode_switch('\x14');
                        continue;
                    }
                    // Plan 070: Ctrl+O — the embedded script editor. The \x0f
                    // marker lands AFTER any typed text (the keybinding appends
                    // it), so strip from the suffix and prefill the editor.
                    if let Some(prefill) = line.strip_suffix('\x0f') {
                        self.run_editor_once(prefill.trim_start_matches('\x0f'));
                        continue;
                    }
                    // F3 = AI mode: the persistent AI chat.
                    // Plan 069 (unified agent): one AI mode; the one-shot NL
                    // translate flow (ask_ai + approval card) is retired.
                    // F4 was retired alongside (2026-08-26 user decision:
                    // F3 is the only AI entry).
                    if line.starts_with('\x13') {
                        self.run_chat_loop()?;
                        continue;
                    }

                    // Plan 304 / PLAN-103: Alt+E — edit current line in $EDITOR
                    // (marker \x05 is appended after any typed text, matching Ctrl+O).
                    if let Some(prefill) = line.strip_suffix('\x05') {
                        line = match self.edit_in_editor(prefill.trim_start_matches('\x05').trim()) {
                            Ok(edited) => edited,
                            Err(e) => {
                                eprintln!("editor: {}", e);
                                continue;
                            }
                        };
                        if line.is_empty() {
                            continue;
                        }
                        println!("{}", line); // show edited command
                    }

                    // Plan 322: Multi-line input handling (syntax-based).
                    // Detects unclosed { } ( ) [ ] " ' or trailing backslash,
                    // then reads continuation lines with a `·` prompt.
                    loop {
                        if auto_shell::repl_mode::needs_continuation(&line) {
                            // For trailing backslash: strip it and join with space.
                            let trimmed = line.trim_end();
                            if trimmed.ends_with('\\') && !trimmed.ends_with("\\\\") {
                                line.truncate(line.trim_end().len() - 1);
                                line.push(' ');
                            } else {
                                line.push('\n'); // For unclosed delimiters: join with newline.
                            }
                            // Plan 322 #1: switch prompt to · during continuation.
                            self.mode_state.in_continuation = true;
                            self.update_prompt();
                            let cont = self.line_editor.read_line(&self.prompt);
                            self.mode_state.in_continuation = false;
                            self.update_prompt();
                            match cont {
                                Ok(Signal::Success(next)) => {
                                    line.push_str(&next);
                                }
                                Ok(Signal::CtrlD) => break, // Ctrl-D accepts what we have
                                _ => break,
                            }
                        } else {
                            break;
                        }
                    }

                    // Skip empty lines
                    if line.is_empty() {
                        continue;
                    }

                    // Plan 304: Expand abbreviations (abbr) in-line
                    let (expanded, was_expanded) = self.shell.expand_abbreviations(&line);
                    if was_expanded {
                        println!("{}", expanded); // show the expanded form
                        line = expanded;
                    }

                    // Expand history references (!!, !n, etc.)
                    match self.expand_line_history(&mut line) {
                        Ok(true) => {
                            // History was expanded, show the expanded command
                            println!("{}", line);
                        }
                        Ok(false) => {
                            // No history expansion needed
                        }
                        Err(e) => {
                            eprintln!("History expansion error: {}", e);
                            continue;
                        }
                    }

                    // Handle exit command (`exit`, `exit N`, `quit`; bare `q` removed to avoid accidental exit)
                    if let Some(exit_code) = parse_repl_exit(&line) {
                        for note in self.shell.reap_job_notifications() {
                            eprintln!("{note}");
                        }
                        let (r, s) = self.shell.job_counts();
                        if r + s > 0 && !warned_active_jobs {
                            eprintln!(
                                "There are active jobs ({r} running, {s} stopped). Run 'jobs' to inspect, or exit again to quit."
                            );
                            warned_active_jobs = true;
                            continue;
                        }
                        println!("Goodbye!");
                        self.exit_code = exit_code;
                        break;
                    }
                    warned_active_jobs = false;

                    // Handle interactive commands (vim, less, ssh, etc.)
                    // These need full terminal control — execute with inherited stdio
                    // through Shell so Unix SIGTSTP suspension is tracked as a job.
                    if ash_core::cmd::interactive::is_interactive_command(&line) {
                        if self.osc133_enabled {
                            print!("{}", crate::term::osc133::OSC_COMMAND_EXECUTED);
                            let _ = std::io::stdout().flush();
                        }
                        let cmd_cwd = self.shell.pwd().to_string_lossy().into_owned();
                        let cmd_start = std::time::Instant::now();
                        let result = self.shell.execute_interactive_external(&line);
                        let elapsed = cmd_start.elapsed();
                        let exit_code = match result {
                            Ok(code) => code,
                            Err(e) => {
                                eprintln!("Error: {}", e);
                                1
                            }
                        };
                        self.prompt.set_last_status(Some(exit_code));
                        self.prompt.set_cmd_duration_ms(Some(elapsed.as_millis() as u64));
                        let _ = self.line_editor.update_last_command_context(&|mut item| {
                            item.cwd = Some(cmd_cwd.clone());
                            item.exit_status = Some(exit_code as i64);
                            item.duration = Some(elapsed);
                            item
                        });
                        if self.osc133_enabled {
                            print!("{}", crate::term::osc133::command_finished(exit_code));
                            let _ = std::io::stdout().flush();
                        }
                        // Refresh git info after interactive command
                        auto_shell::prompt::context::refresh_git_info_async(
                            self.shell.pwd(),
                        );
                        self.sync_completion_state();
                        continue;
                    }

                    // Plan 322 #3: Update last_auto before execution (for AI mode restore).
                    if self.mode_state.locked.is_none() {
                        self.mode_state.last_auto = if self.shell.is_auto_expression_pub(&line) {
                            auto_shell::repl_mode::InputMode::AutoScript
                        } else {
                            auto_shell::repl_mode::InputMode::Shell
                        };
                    }

                    // Evaluate the line. Plan 037 M3: execute_with_header
                    // prints a red ✗ marker before the output on failure
                    // (silent on success) and returns the snippet for the
                    // suggest-next context (§7.3).
                    if self.osc133_enabled {
                        print!("{}", crate::term::osc133::OSC_COMMAND_EXECUTED);
                        let _ = std::io::stdout().flush();
                    }
                    let cmd_cwd = self.shell.pwd().to_string_lossy().into_owned();
                    let cmd_start = std::time::Instant::now();
                    let (output_snippet, exit_code) = self.execute_with_header(&line);
                    if self.shell.script_exit_requested() {
                        self.exit_code = self.shell.script_exit_code();
                        break;
                    }
                    let elapsed = cmd_start.elapsed();
                    self.prompt.set_last_status(Some(exit_code));
                    self.prompt.set_cmd_duration_ms(Some(elapsed.as_millis() as u64));
                    let _ = self.line_editor.update_last_command_context(&|mut item| {
                        item.cwd = Some(cmd_cwd.clone());
                        item.exit_status = Some(exit_code as i64);
                        item.duration = Some(elapsed);
                        item
                    });
                    if self.osc133_enabled {
                        print!("{}", crate::term::osc133::command_finished(exit_code));
                        let _ = std::io::stdout().flush();
                    }
                    // After command execution, async-refresh git cache (most
                    // changes are caught by filesystem watcher, but this covers
                    // edge cases like external git commands).
                    auto_shell::prompt::context::refresh_git_info_async(
                        self.shell.pwd(),
                    );

                    // Sync completion state (cwd may have changed after cd/pushd)
                    self.sync_completion_state();

                    // Plan 029 §7.3: async-suggest next command (opt-in). Fire
                    // a background fetch; the result shows before the next prompt
                    // if it arrived in time. Never blocks the shell.
                    if auto_shell::ai::suggest::is_enabled() {
                        auto_shell::ai::suggest::suggest_next_async(
                            self.shell.pwd().to_string_lossy().to_string(),
                            line.clone(),
                            output_snippet,
                        );
                    }
                }
                Ok(Signal::CtrlD) => {
                    for note in self.shell.reap_job_notifications() {
                        eprintln!("{note}");
                    }
                    let (r, s) = self.shell.job_counts();
                    if r + s > 0 && !warned_active_jobs {
                        eprintln!(
                            "\nThere are active jobs ({r} running, {s} stopped). Run 'jobs' to inspect, or press Ctrl+D again to quit."
                        );
                        warned_active_jobs = true;
                        continue;
                    }
                    println!();
                    println!("Goodbye!");
                    break;
                }
                Ok(Signal::CtrlC) => {
                    // User pressed Ctrl+C, just show new prompt
                    continue;
                }
                Err(err) => {
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::UnexpectedEof
                            | std::io::ErrorKind::BrokenPipe
                            | std::io::ErrorKind::NotFound
                    ) || err.raw_os_error() == Some(6)
                    {
                        break;
                    }
                    eprintln!("Error: {}", err);
                    break;
                }
            }
        }

        Ok(())
    }
}

/// PLAN-083 T-04: does this turn-error text point at a connection or
/// initialization problem, i.e. would the API-key/daemon footer help?
///
/// Matched against the lowercase error string. Turn-logic failures (loop
/// detection, max turns, tool errors, upstream quota/refusals) return false —
/// their message already says what went wrong, and the footer misdirected
/// diagnosis in the 2026-09-24 du reproduction.
fn wants_api_key_footer(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("daemon unavailable")
        || lower.contains("ai client init")
        || lower.contains("connection refused")
        || lower.contains("api key")
        || lower.contains("unauthorized")
        || lower.contains("401")
}

/// Check if a line has unclosed quotes (single or double).
///
/// Counts quote characters outside of the other quote type.
/// An odd count means the quote is unclosed.
fn has_unclosed_quote(line: &str) -> bool {
    let mut single_count = 0;
    let mut double_count = 0;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                // Skip escaped character
                chars.next();
            }
            '\'' if double_count % 2 == 0 => {
                single_count += 1;
            }
            '"' if single_count % 2 == 0 => {
                double_count += 1;
            }
            _ => {}
        }
    }

    single_count % 2 != 0 || double_count % 2 != 0
}

/// Read history entries from the reedline FileBackedHistory file.
///
/// The file format is simple: one command per line. Blank lines are skipped.
/// We deduplicate by keeping only the most recent occurrence of each command
/// (matches what users expect from `!!` — the last time they ran it).
fn read_history_file(path: &std::path::Path) -> Vec<String> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.to_string())
        .collect()
}

/// Read the last `n` history entries from the reedline history file
/// (Plan 032 M0.2).
///
/// Unlike [`read_history_file`], this only reads what's needed for completion
/// context (bounded to `n`), keeping the snapshot cheap even when the history
/// file grows large. Entries are returned in chronological order (oldest of
/// the window first), matching how callers feed them to ranking/AI prompts.
///
/// Returns an empty vec if the file is missing/unreadable or `n == 0`.
pub fn read_recent_history(path: &std::path::Path, n: usize) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }
    let all = read_history_file(path);
    let len = all.len();
    if len <= n {
        all
    } else {
        all[len - n..].to_vec()
    }
}

// Plan 030 M0: brief_args / brief_result / brief_truncate moved to the
// terminal-dep-free `super::brief` module so `ash ask` (frontend/ask.rs) can use
// them without the frontend-tui feature. This file re-exports them for its own
// StreamEvent rendering below.
use auto_shell::ai::brief::{brief_args, brief_tool_result, brief_truncate};

/// Common ash keybindings added to every edit-mode keybinding set (Tab
/// completion, Ctrl+F hint accept, Ctrl+R history menu, F1-F3 mode switches,
/// Esc unlock in Emacs / Alt+0 unlock everywhere, Alt+E external editor, Alt+1/2/3).
fn add_common_keybindings(keybindings: &mut reedline::Keybindings, is_vi: bool) {
    keybindings.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::UntilFound(vec![
                ReedlineEvent::Menu("completion_menu".to_string()),
                ReedlineEvent::MenuNext,
                ReedlineEvent::Edit(vec![EditCommand::Complete]),
            ]),
            ReedlineEvent::Repaint,
        ]),
    );
    // Plan 302: Ctrl+F accepts the full autosuggestion hint (Fish-style).
    // NOTE: must be `HistoryHintComplete`, NOT `EditCommand::Complete` —
    // the latter triggers the completion *menu* and never accepts a hint.
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('f'),
        ReedlineEvent::HistoryHintComplete,
    );
    // Plan 302 Step 3.4: Ctrl+→ accepts next word of autosuggestion
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Right,
        ReedlineEvent::HistoryHintWordComplete,
    );
    // Ctrl+R — pop up the history candidate menu (fzf-history style).
    // Separate from Tab (command-based) completions: this lists matching
    // entries from shell history. Supersedes the old inline SearchHistory.
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('r'),
        ReedlineEvent::Menu("history_menu".to_string()),
    );
    // Ctrl+S — forward history search (legacy inline search retained as a
    // non-popup fallback alongside the Ctrl+R menu).
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('s'),
        ReedlineEvent::SearchHistory,
    );
    // PLAN-103: Alt+E opens current line in $EDITOR (preserving Emacs Ctrl+E for end-of-line).
    keybindings.add_binding(
        KeyModifiers::ALT,
        KeyCode::Char('e'),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x05".to_string())]),
            ReedlineEvent::Submit,
        ]),
    );
    // Plan 070: Ctrl+O — open the embedded script editor with the
    // current line prefilled (sends \x0f AFTER any typed text; the
    // run() branch uses strip_suffix). Overrides reedline's own
    // OpenEditor default — the embedded modal replaces it.
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('o'),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x0f".to_string())]),
            ReedlineEvent::Submit,
        ]),
    );
    // Plan 070: Ctrl+Enter submits — same key as the editor modal's
    // run action, one muscle memory across inline and modal.
    keybindings.add_binding(KeyModifiers::CONTROL, KeyCode::Enter, ReedlineEvent::Submit);
    // Plan 322: F1/F2/F3 mode switching. Insert a prefix char + submit
    // immediately (no Enter needed). The run loop detects the prefix.
    keybindings.add_binding(
        KeyModifiers::NONE,
        KeyCode::F(1),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x11".to_string())]),
            ReedlineEvent::Submit,
        ]),
    );
    keybindings.add_binding(
        KeyModifiers::NONE,
        KeyCode::F(2),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x12".to_string())]),
            ReedlineEvent::Submit,
        ]),
    );
    keybindings.add_binding(
        KeyModifiers::NONE,
        KeyCode::F(3),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x13".to_string())]),
            ReedlineEvent::Submit,
        ]),
    );
    // (F4 retired 2026-08-26: F3 is the only AI entry — user decision.)
    // Esc — unlock mode in Emacs only; in Vi mode Esc MUST remain bound to
    // switching from Insert to Normal mode.
    if !is_vi {
        keybindings.add_binding(
            KeyModifiers::NONE,
            KeyCode::Esc,
            ReedlineEvent::Multiple(vec![
                ReedlineEvent::Edit(vec![EditCommand::InsertString("\x14".to_string())]),
                ReedlineEvent::Submit,
            ]),
        );
    }
    // Alt+0 — universal mode-unlock shortcut working in both Emacs and Vi modes.
    keybindings.add_binding(
        KeyModifiers::ALT,
        KeyCode::Char('0'),
        ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x14".to_string())]),
            ReedlineEvent::Submit,
        ]),
    );
    // Plan 322 #4: Alt+1/2/3 as laptop-friendly F1/F2/F3 aliases.
    for (key, prefix) in [('1', "\x11"), ('2', "\x12"), ('3', "\x13")] {
        keybindings.add_binding(
            KeyModifiers::ALT,
            KeyCode::Char(key),
            ReedlineEvent::Multiple(vec![
                ReedlineEvent::Edit(vec![EditCommand::InsertString(prefix.to_string())]),
                ReedlineEvent::Submit,
            ]),
        );
    }
}

/// PLAN-103: parse interactive REPL exit commands (`exit`, `exit N`, `quit`).
/// Bare `q` is intentionally NOT matched to prevent accidental shell exits.
fn parse_repl_exit(line: &str) -> Option<i32> {
    let trimmed = line.trim();
    if trimmed == "exit" || trimmed == "quit" {
        return Some(0);
    }
    if let Some(rest) = trimmed.strip_prefix("exit ") {
        let code_str = rest.trim();
        if code_str.is_empty() {
            return Some(0);
        }
        return code_str.parse::<i32>().ok();
    }
    None
}

/// PLAN-103: parse a key spec like `ctrl+r`, `alt+left`, `f5`, `tab`.
fn parse_binding_key(spec: &str) -> Option<(KeyModifiers, KeyCode)> {
    let lower = spec.trim().to_ascii_lowercase();
    let mut mods = KeyModifiers::NONE;
    let parts: Vec<&str> = lower.split('+').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    for &m in &parts[..parts.len() - 1] {
        match m {
            "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
            "alt" | "meta" => mods |= KeyModifiers::ALT,
            "shift" => mods |= KeyModifiers::SHIFT,
            _ => return None,
        }
    }
    let key = parts[parts.len() - 1];
    let code = match key {
        "enter" | "return" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "esc" | "escape" => KeyCode::Esc,
        "backspace" | "bs" => KeyCode::Backspace,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "space" => KeyCode::Char(' '),
        k if k.starts_with('f') && k.len() >= 2 => {
            let n = k[1..].parse::<u8>().ok()?;
            if (1..=12).contains(&n) {
                KeyCode::F(n)
            } else {
                return None;
            }
        }
        k if k.chars().count() == 1 => KeyCode::Char(k.chars().next()?),
        _ => return None,
    };
    Some((mods, code))
}

/// PLAN-103: map action names from `bindings.toml` to reedline events.
fn parse_binding_action(action: &str) -> Option<ReedlineEvent> {
    match action.trim().to_ascii_lowercase().as_str() {
        "history-search" => Some(ReedlineEvent::Menu("history_menu".to_string())),
        "complete" => Some(ReedlineEvent::HistoryHintComplete),
        "edit-line" => Some(ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x05".to_string())]),
            ReedlineEvent::Submit,
        ])),
        "open-editor" => Some(ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![EditCommand::InsertString("\x0f".to_string())]),
            ReedlineEvent::Submit,
        ])),
        "repaint" => Some(ReedlineEvent::Repaint),
        "clear-screen" => Some(ReedlineEvent::ClearScreen),
        "submit" => Some(ReedlineEvent::Submit),
        _ => None,
    }
}

/// Apply key->action bindings from TOML content (used by startup loader and tests).
fn apply_bindings_toml(keybindings: &mut reedline::Keybindings, content: &str) {
    let Ok(val) = toml::from_str::<toml::Value>(content) else {
        eprintln!("ash: warning: invalid TOML in bindings.toml");
        return;
    };
    let Some(table) = val.as_table() else {
        return;
    };
    for (k, v) in table {
        let Some(action_name) = v.as_str() else {
            continue;
        };
        let Some((mods, code)) = parse_binding_key(k) else {
            eprintln!("ash: warning: unknown key '{k}' in bindings.toml");
            continue;
        };
        let Some(event) = parse_binding_action(action_name) else {
            eprintln!("ash: warning: unknown action '{action_name}' in bindings.toml");
            continue;
        };
        keybindings.add_binding(mods, code, event);
    }
}

/// Load `~/.config/ash/bindings.toml` written by the `bind` builtin.
fn load_custom_keybindings(keybindings: &mut reedline::Keybindings) {
    let Some(cfg_dir) = dirs::config_dir() else {
        return;
    };
    let bindings_path = cfg_dir.join("ash").join("bindings.toml");
    if let Ok(content) = std::fs::read_to_string(&bindings_path) {
        apply_bindings_toml(keybindings, &content);
    }
}

/// Build the line editor's edit mode (Emacs or Vi + ash keybindings + bindings.toml).
///
/// Multi-line editing is NOT done here — Plan 070 moved it to the editor
/// modal (`editor_overlay`), which runs between `read_line` calls with its
/// own ratatui viewport. The inline editor keeps Enter=submit; Ctrl+Enter
/// also submits (see `add_common_keybindings`) so the muscle memory carries
/// across the inline/modal boundary.
fn build_edit_mode(use_vi: bool) -> Box<dyn reedline::EditMode> {
    if use_vi {
        let mut insert_kb = default_vi_insert_keybindings();
        let normal_kb = default_vi_normal_keybindings();
        add_common_keybindings(&mut insert_kb, true);
        load_custom_keybindings(&mut insert_kb);
        Box::new(Vi::new(insert_kb, normal_kb))
    } else {
        let mut keybindings = default_emacs_keybindings();
        add_common_keybindings(&mut keybindings, false);
        load_custom_keybindings(&mut keybindings);
        Box::new(Emacs::new(keybindings))
    }
}

#[cfg(test)]
mod build_edit_mode_tests {
    use super::{apply_bindings_toml, build_edit_mode, parse_repl_exit};
    use crossterm::event::{Event, KeyEvent, KeyEventKind, KeyEventState};
    use reedline::{
        default_emacs_keybindings, EditCommand, KeyCode, KeyModifiers,
        PromptEditMode, PromptViMode, ReedlineEvent, ReedlineRawEvent,
    };

    fn key(code: KeyCode, modifiers: KeyModifiers) -> ReedlineRawEvent {
        ReedlineRawEvent::try_from(Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        }))
        .unwrap()
    }

    #[test]
    fn plain_enter_submits() {
        let mut em = build_edit_mode(false);
        assert!(matches!(
            em.parse_event(key(KeyCode::Enter, KeyModifiers::NONE)),
            ReedlineEvent::Enter // default emacs binding (validator path → submit)
        ));
    }

    #[test]
    fn ctrl_enter_submits() {
        // Same key as the editor modal's run key — one muscle memory.
        let mut em = build_edit_mode(false);
        assert!(matches!(
            em.parse_event(key(KeyCode::Enter, KeyModifiers::CONTROL)),
            ReedlineEvent::Submit
        ));
    }

    #[test]
    fn ctrl_o_binds_to_editor_prefix() {
        // Ctrl+O (opens the editor modal) must be captured before reedline's
        // own OpenEditor default — the marker \x0f is appended after any
        // typed text, so the branch uses strip_suffix.
        let mut em = build_edit_mode(false);
        let ev = em.parse_event(key(KeyCode::Char('o'), KeyModifiers::CONTROL));
        match ev {
            ReedlineEvent::Multiple(events) => {
                assert!(events.iter().any(|e| matches!(
                    e,
                    ReedlineEvent::Edit(cmds) if matches!(
                        cmds.as_slice(),
                        [EditCommand::InsertString(s)] if s == "\x0f"
                    )
                )));
            }
            other => panic!("expected Multiple, got {other:?}"),
        }
    }

    #[test]
    fn emacs_ctrl_e_moves_to_line_end_and_alt_e_opens_editor() {
        let mut em = build_edit_mode(false);
        let ev_ctrl_e = em.parse_event(key(KeyCode::Char('e'), KeyModifiers::CONTROL));
        let moves_to_end = |ev: &ReedlineEvent| match ev {
            ReedlineEvent::Edit(cmds) => cmds.contains(&EditCommand::MoveToLineEnd { select: false }),
            ReedlineEvent::UntilFound(events) => events.iter().any(|sub| {
                matches!(sub, ReedlineEvent::Edit(cmds) if cmds.contains(&EditCommand::MoveToLineEnd { select: false }))
            }),
            _ => false,
        };
        assert!(
            moves_to_end(&ev_ctrl_e),
            "expected MoveToLineEnd for Ctrl+E, got {ev_ctrl_e:?}"
        );

        let ev_alt_e = em.parse_event(key(KeyCode::Char('e'), KeyModifiers::ALT));
        match ev_alt_e {
            ReedlineEvent::Multiple(events) => {
                assert!(events.iter().any(|e| matches!(
                    e,
                    ReedlineEvent::Edit(cmds) if matches!(
                        cmds.as_slice(),
                        [EditCommand::InsertString(s)] if s == "\x05"
                    )
                )));
            }
            other => panic!("expected Multiple for Alt+E, got {other:?}"),
        }
    }

    #[test]
    fn vi_esc_switches_to_normal_mode() {
        let mut em = build_edit_mode(true);
        assert!(matches!(em.edit_mode(), PromptEditMode::Vi(PromptViMode::Insert)));
        let _ = em.parse_event(key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(em.edit_mode(), PromptEditMode::Vi(PromptViMode::Normal)));
    }

    #[test]
    fn bindings_toml_applies_custom_keys() {
        let mut kb = default_emacs_keybindings();
        apply_bindings_toml(&mut kb, "f8 = \"clear-screen\"\n\"ctrl+g\" = \"repaint\"\n");
        assert!(matches!(
            kb.find_binding(KeyModifiers::NONE, KeyCode::F(8)),
            Some(ReedlineEvent::ClearScreen)
        ));
        assert!(matches!(
            kb.find_binding(KeyModifiers::CONTROL, KeyCode::Char('g')),
            Some(ReedlineEvent::Repaint)
        ));
    }

    #[test]
    fn parse_repl_exit_semantics() {
        assert_eq!(parse_repl_exit("exit"), Some(0));
        assert_eq!(parse_repl_exit("quit"), Some(0));
        assert_eq!(parse_repl_exit("exit 2"), Some(2));
        assert_eq!(parse_repl_exit("exit  -1"), Some(-1));
        assert_eq!(parse_repl_exit("q"), None);
        assert_eq!(parse_repl_exit("exit foo"), None);
        assert_eq!(parse_repl_exit("echo exit"), None);
    }
}

/// Plan 070: one-time key legend, printed at REPL startup. Mode changes are
/// announced by the right-prompt tag (`auto`/`Shell`/`AI`) instead of the
/// old per-switch banners — the transcript stays clean.
fn startup_legend() -> &'static str {
    "  \x1b[2mF1 命令锁 · F2 脚本编辑器 · F3 AI 对话 · Ctrl+O 编辑当前行 · Tab 补全 · Ctrl+R 历史\x1b[0m"
}

#[cfg(test)]
mod startup_legend_tests {
    use super::startup_legend;

    #[test]
    fn legend_covers_every_mode_key() {
        let l = startup_legend();
        for key in ["F1", "F2", "F3", "Ctrl+O", "Tab", "Ctrl+R"] {
            assert!(l.contains(key), "legend should mention {key}: {l}");
        }
    }
}

#[cfg(test)]
mod wants_api_key_footer_tests {
    use super::wants_api_key_footer;

    // PLAN-083 T-04: only connection/init errors carry the footer.

    #[test]
    fn connect_and_init_errors_get_footer() {
        for e in [
            "client error: daemon unavailable",
            "AI client init: missing key",
            "client error: HTTP error: connection refused",
            "API error: invalid api key",
            "upstream returned unauthorized",
            "auth failed (401)",
        ] {
            assert!(wants_api_key_footer(e), "should get footer: {e}");
        }
    }

    #[test]
    fn turn_logic_errors_print_bare() {
        for e in [
            "loop detected: tool 'du' called with identical args repeatedly",
            "max turns (8) exceeded without completion",
            "tool error: refused: command matches danger pattern",
            "API error: upstream quota exceeded (429)",
            "config error: role malformed",
        ] {
            assert!(!wants_api_key_footer(e), "should print bare: {e}");
        }
    }
}

#[cfg(test)]
mod read_recent_history_tests {
    use super::read_recent_history;
    use std::io::Write;

    fn write_history(entries: &[&str]) -> std::path::PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "ash-032-history-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut f = std::fs::File::create(&dir).unwrap();
        for e in entries {
            writeln!(f, "{e}").unwrap();
        }
        dir
    }

    #[test]
    fn returns_all_when_fewer_than_n() {
        let path = write_history(&["ls", "cd /tmp", "git status"]);
        let got = read_recent_history(&path, 50);
        assert_eq!(got, vec!["ls", "cd /tmp", "git status"]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn returns_last_n_in_chronological_order() {
        let cmds: Vec<String> = (0..100).map(|i| format!("cmd{i}")).collect();
        let refs: Vec<&str> = cmds.iter().map(String::as_str).collect();
        let path = write_history(&refs);
        let got = read_recent_history(&path, 50);
        // Exactly 50, and they are the LAST 50 (cmd50..cmd99), oldest-first.
        assert_eq!(got.len(), 50);
        assert_eq!(got.first().map(String::as_str), Some("cmd50"));
        assert_eq!(got.last().map(String::as_str), Some("cmd99"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn n_zero_returns_empty() {
        let path = write_history(&["ls"]);
        assert!(read_recent_history(&path, 0).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_returns_empty() {
        let bogus = std::path::PathBuf::from("/this/path/does/not/exist/032");
        assert!(read_recent_history(&bogus, 50).is_empty());
    }

    #[test]
    fn skips_blank_lines() {
        let path = write_history(&["ls", "", "   ", "cd"]);
        let got = read_recent_history(&path, 50);
        assert_eq!(got, vec!["ls", "cd"]);
        let _ = std::fs::remove_file(&path);
    }
}

/// Parse a single `KEY=VALUE` line from `env` output, skipping keys that
/// should not clobber the shell's own state (`PWD`, `OLDPWD`, `_`, `SHLVL`).
#[cfg(any(unix, test))]
fn parse_env_output_line(line: &str) -> Option<(String, String)> {
    let (key, val) = line.split_once('=')?;
    let mut chars = key.chars();
    let valid_first = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let valid_rest = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid_first || !valid_rest || matches!(key, "PWD" | "OLDPWD" | "_" | "SHLVL") {
        return None;
    }
    Some((key.to_string(), val.to_string()))
}

#[cfg(unix)]
fn import_unix_etc_profile(shell: &mut Shell) {
    let etc_profile = std::path::Path::new("/etc/profile");
    if !etc_profile.exists() {
        return;
    }
    if let Ok(output) = std::process::Command::new("sh")
        .arg("-c")
        .arg("if [ -r /etc/profile ]; then . /etc/profile >/dev/null 2>&1; fi; env")
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                if let Some((k, v)) = parse_env_output_line(line) {
                    shell.set_env_var(&k, &v);
                }
            }
        }
    }
}

#[cfg(test)]
mod plan104_login_env_tests {
    use super::parse_env_output_line;

    #[test]
    fn parses_key_val_and_skips_protected_keys() {
        assert_eq!(
            parse_env_output_line("FOO=bar=baz"),
            Some(("FOO".to_string(), "bar=baz".to_string()))
        );
        assert_eq!(parse_env_output_line("EMPTY="), Some(("EMPTY".to_string(), String::new())));
        assert_eq!(parse_env_output_line("PWD=/tmp"), None);
        assert_eq!(parse_env_output_line("OLDPWD=/"), None);
        assert_eq!(parse_env_output_line("_=/bin/sh"), None);
        assert_eq!(parse_env_output_line("SHLVL=3"), None);
        assert_eq!(parse_env_output_line("=noval"), None);
        assert_eq!(parse_env_output_line("noequals"), None);
        assert_eq!(parse_env_output_line("1BAD=x"), None);
        assert_eq!(parse_env_output_line("a-b=x"), None);
    }
}
