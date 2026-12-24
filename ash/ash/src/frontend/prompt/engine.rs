//! AshPrompt engine — assembles modules and implements reedline::Prompt
//!
//! Modules are rendered in parallel via rayon, then concatenated into
//! the final prompt string.
//!
//! **Performance**: Git info comes from a global background cache (context.rs).
//! Prompt rendering never does I/O — it only reads the cached git info
//! and formats strings. No TTL, no timers, no disk access during typing.

use rayon::prelude::*;
use std::borrow::Cow;

use auto_shell::prompt::config::AshConfig;
use auto_shell::prompt::context::AshContext;
use crate::prompt::module::PromptModule;
use crate::prompt::modules::{
    character::CharacterModule, cmd_duration::CmdDurationModule, directory::DirectoryModule,
    git_branch::GitBranchModule, git_status::GitStatusModule, status::StatusModule,
    time::TimeModule,
};

/// Modular prompt engine implementing `reedline::Prompt`.
///
/// Each prompt render:
/// 1. Builds an `AshContext` from current environment (no I/O — reads global git cache)
/// 2. Renders all registered modules in parallel (rayon)
/// 3. Concatenates segments into the final ANSI-colored string
///
/// No caching needed here — the expensive work (git discovery) is done by
/// the global GitCache in context.rs, triggered by cd and command execution.
pub struct AshPrompt {
    /// Left prompt modules (rendered left-to-right)
    modules: Vec<Box<dyn PromptModule>>,
    /// Right prompt modules
    right_modules: Vec<Box<dyn PromptModule>>,
    /// Prompt indicator character module
    character: Box<dyn PromptModule>,
    /// Prompt configuration
    config: AshConfig,
    /// Plan 070: continuation indicator matching the current symbol's display
    /// width (`▌# ` → `·· `), so wrapped/continuation lines align with the
    /// first input line. Updated by `set_character_symbol`.
    multiline_indicator: String,
    /// Plan 070: compact mode tag shown on the right prompt before the time
    /// (`auto` / `Shell` / `AI`) — the persistent, zero-clutter replacement
    /// for the old one-line mode banners. Updated by `set_character_symbol`.
    mode_tag: String,
    /// PLAN-089: emit OSC 133 A/B prompt markers when enabled.
    osc133: bool,
    /// PLAN-095: active `(running, stopped)` background/suspended job counts.
    active_jobs: (usize, usize),
    /// PLAN-103: last command exit status and duration wired from REPL.
    last_status: Option<i32>,
    cmd_duration_ms: Option<u64>,
}

impl AshPrompt {
    /// Create a new AshPrompt with default module set
    pub fn new(config: AshConfig) -> Self {
        let mut p = Self {
            modules: Vec::new(),
            right_modules: Vec::new(),
            character: Box::new(CharacterModule::new(&config)),
            multiline_indicator: Self::indicator_for(&config.module_string(
                "character", "success", "❯",
            )),
            mode_tag: "auto".to_string(),
            osc133: false,
            active_jobs: (0, 0),
            last_status: None,
            cmd_duration_ms: None,
            config,
        };

        // Register left prompt modules (in display order)
        p.add_module(Box::new(DirectoryModule::new(&p.config)));
        p.add_module(Box::new(GitBranchModule::new(&p.config)));
        p.add_module(Box::new(GitStatusModule::new(&p.config)));
        p.add_module(Box::new(CmdDurationModule::new(&p.config)));
        p.add_module(Box::new(StatusModule::new(&p.config)));

        // Register right prompt modules
        p.add_right_module(Box::new(TimeModule::new(&p.config)));

        p
    }

    /// Add a module to the left prompt
    pub fn add_module(&mut self, module: Box<dyn PromptModule>) {
        if !self.config.is_module_disabled(module.name()) {
            self.modules.push(module);
        }
    }

    /// PLAN-089: enable or disable OSC 133 prompt markers.
    #[must_use]
    pub fn with_osc133(mut self, enabled: bool) -> Self {
        self.osc133 = enabled;
        self
    }

    /// PLAN-095: update active `(running, stopped)` job counts for right-prompt badge.
    pub fn set_job_counts(&mut self, running: usize, stopped: usize) {
        self.active_jobs = (running, stopped);
    }

    /// PLAN-103: update last command exit code shown by StatusModule/CharacterModule.
    pub fn set_last_status(&mut self, status: Option<i32>) {
        self.last_status = status;
    }

    /// PLAN-103: update last command duration (ms) shown by CmdDurationModule.
    pub fn set_cmd_duration_ms(&mut self, duration_ms: Option<u64>) {
        self.cmd_duration_ms = duration_ms;
    }

    /// PLAN-095: format active job badge (`None` when both counts are 0).
    pub fn format_job_badge(running: usize, stopped: usize) -> Option<String> {
        match (running, stopped) {
            (0, 0) => None,
            (r, 0) => Some(format!("[{} bg]", r)),
            (0, s) => Some(format!("[{} stopped]", s)),
            (r, s) => Some(format!("[{} bg, {} stopped]", r, s)),
        }
    }

    /// Add a module to the right prompt
    pub fn add_right_module(&mut self, module: Box<dyn PromptModule>) {
        if !self.config.is_module_disabled(module.name()) {
            self.right_modules.push(module);
        }
    }

    /// Plan 322: Override the character module's success symbol at runtime
    /// (used for mode switching: > / # / ? / ·). When locked, uses Blue color.
    /// Also refreshes the width-matched continuation indicator and the right
    /// -prompt mode tag derived from the symbol.
    pub fn set_character_symbol(&mut self, symbol: &str) {
        let locked = symbol.starts_with("▌");
        let clean = symbol.trim_start_matches("▌");
        self.multiline_indicator = Self::indicator_for(symbol);
        if let Some(tag) = Self::mode_tag_for(symbol) {
            self.mode_tag = tag.to_string();
        }
        self.character = Box::new(CharacterModule::with_symbol_locked(clean, locked));
    }

    /// Plan 070: map the mode symbol to the compact right-prompt tag. The
    /// continuation symbol `·` keeps the previous tag (it isn't a mode).
    fn mode_tag_for(symbol: &str) -> Option<&'static str> {
        match symbol {
            ">" | "❯" => Some("auto"),
            "▌>" => Some("Shell"),
            "▌#" | "#" => Some("Auto"),
            "▌?" | "?" => Some("AI"),
            _ => None, // "·" (continuation) — keep the current tag
        }
    }

    /// Plan 070: build a continuation indicator with the SAME display width as
    /// `{symbol} ` — `·` per symbol column plus the trailing space — so
    /// reedline's continuation lines line up under the first input line.
    fn indicator_for(symbol: &str) -> String {
        use unicode_width::UnicodeWidthStr;
        let width = UnicodeWidthStr::width(symbol);
        let dots = "·".repeat(width);
        format!("{dots} ")
    }

    /// Render left prompt (parallel module computation)
    fn render_left(&self, ctx: &AshContext) -> String {
        let newline_before = if self.config.add_newline { "\n" } else { "" };
        let segments: Vec<_> = self
            .modules
            .par_iter()
            .filter_map(|m| m.render(ctx))
            .collect();

        let content: String = segments
            .iter()
            .map(|s| s.to_ansi_string())
            .collect::<Vec<_>>()
            .join("");

        // Plan 036: multi-line prompt — move indicator to next line so
        // long directory paths don't squeeze the command input area.
        let newline_after = if self.config.multiline && !content.is_empty() {
            "\n"
        } else {
            ""
        };

        let osc_a = if self.osc133 {
            crate::term::osc133::OSC_PROMPT_START
        } else {
            ""
        };
        format!("{}{}{}{}", newline_before, osc_a, content, newline_after)
    }

    /// Render right prompt (parallel module computation)
    fn render_right(&self, ctx: &AshContext) -> String {
        let segments: Vec<_> = self
            .right_modules
            .par_iter()
            .filter_map(|m| m.render(ctx))
            .collect();

        // Plan 070: the mode tag leads the right prompt (dim), e.g.
        // `auto [15:53]` — the persistent replacement for mode banners.
        let tag = crate::prompt::module::PromptSegment::new(
            format!("{} ", self.mode_tag),
            crate::prompt::module::SegmentStyle {
                fg: Some(nu_ansi_term::Color::DarkGray),
                ..Default::default()
            },
        );
        let job_badge = Self::format_job_badge(self.active_jobs.0, self.active_jobs.1).map(|b| {
            crate::prompt::module::PromptSegment::new(
                format!("{} ", b),
                crate::prompt::module::SegmentStyle {
                    fg: Some(nu_ansi_term::Color::Yellow),
                    ..Default::default()
                },
            )
            .to_ansi_string()
        });
        job_badge
            .into_iter()
            .chain(std::iter::once(tag.to_ansi_string()))
            .chain(segments.iter().map(|s| s.to_ansi_string()))
            .collect::<Vec<_>>()
            .join("")
    }

    /// Render prompt indicator (❯)
    fn render_indicator(&self, ctx: &AshContext) -> String {
        let mut s = self
            .character
            .render(ctx)
            .map(|seg| seg.to_ansi_string())
            .unwrap_or_else(|| "⟩ ".to_string());
        if self.osc133 {
            s.push_str(crate::term::osc133::OSC_COMMAND_START);
        }
        s
    }

    /// Build context and render all prompt parts at once.
    /// No I/O — only reads from the global git cache.
    pub fn render_all(&self) -> (String, String, String) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
        let ctx = AshContext::new(
            cwd,
            home,
            self.cmd_duration_ms,
            self.last_status,
            self.config.clone(),
        );
        let left = self.render_left(&ctx);
        let right = self.render_right(&ctx);
        let indicator = self.render_indicator(&ctx);
        (left, right, indicator)
    }
}

impl reedline::Prompt for AshPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        let (left, _, _) = self.render_all();
        Cow::Owned(left)
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        let (_, right, _) = self.render_all();
        Cow::Owned(right)
    }

    fn render_prompt_indicator(
        &self,
        mode: reedline::PromptEditMode,
    ) -> Cow<'_, str> {
        let (_, _, indicator) = self.render_all();
        let prefix = match mode {
            reedline::PromptEditMode::Vi(reedline::PromptViMode::Normal) => {
                nu_ansi_term::Style::new()
                    .fg(nu_ansi_term::Color::Yellow)
                    .bold()
                    .paint("[N] ")
                    .to_string()
            }
            reedline::PromptEditMode::Vi(reedline::PromptViMode::Insert) => {
                nu_ansi_term::Style::new()
                    .fg(nu_ansi_term::Color::Green)
                    .paint("[I] ")
                    .to_string()
            }
            _ => String::new(),
        };
        Cow::Owned(format!("{prefix}{indicator}"))
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        // Plan 070: width-matched to the current symbol so continuation lines
        // align with the first input line (was hardcoded "..> ").
        Cow::Borrowed(&self.multiline_indicator)
    }

    fn render_prompt_history_search_indicator(
        &self,
        search: reedline::PromptHistorySearch,
    ) -> Cow<'_, str> {
        Cow::Owned(format!("({}): ", search.term))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_ash_prompt_renders() {
        let prompt = AshPrompt::new(AshConfig::default());
        let ctx = AshContext::new(
            PathBuf::from("/tmp"),
            PathBuf::from("/home"),
            None,
            Some(0),
            AshConfig::default(),
        );
        let left = prompt.render_left(&ctx);
        // Should contain the directory
        assert!(!left.is_empty());
    }

    #[test]
    fn test_ash_prompt_indicator() {
        let prompt = AshPrompt::new(AshConfig::default());
        let ctx = AshContext::new(
            PathBuf::from("/tmp"),
            PathBuf::from("/home"),
            None,
            Some(0),
            AshConfig::default(),
        );
        let indicator = prompt.render_indicator(&ctx);
        assert!(indicator.contains("❯"));
    }

    #[test]
    fn test_reedline_prompt_trait() {
        use reedline::Prompt;
        let prompt = AshPrompt::new(AshConfig::default());
        let left = prompt.render_prompt_left();
        assert!(!left.is_empty());
        let _right = prompt.render_prompt_right();
        let indicator = prompt.render_prompt_indicator(reedline::PromptEditMode::Default);
        assert!(indicator.contains("❯"));
    }

    /// Plan 070: the continuation indicator must be exactly as wide as
    /// `{symbol} ` so continuation lines align under the first input line.
    #[test]
    fn test_multiline_indicator_matches_symbol_width() {
        use reedline::Prompt;
        use unicode_width::UnicodeWidthStr;

        let mut prompt = AshPrompt::new(AshConfig::default());
        for symbol in [">", "▌#", "?", "·", "▌>"] {
            prompt.set_character_symbol(symbol);
            let indicator = prompt.render_prompt_multiline_indicator();
            let expected = UnicodeWidthStr::width(symbol) + 1; // symbol + one space
            assert_eq!(
                UnicodeWidthStr::width(indicator.as_ref()),
                expected,
                "symbol {symbol:?}: indicator {indicator:?}"
            );
        }
    }

    /// Plan 070: the right-prompt mode tag derives from the symbol; the
    /// continuation `·` keeps the previous tag.
    #[test]
    fn test_mode_tag_follows_symbol() {
        use reedline::Prompt;

        let mut prompt = AshPrompt::new(AshConfig::default());
        prompt.set_character_symbol("▌>");
        assert!(prompt.render_prompt_right().contains("Shell"));
        prompt.set_character_symbol("▌?");
        assert!(prompt.render_prompt_right().contains("AI"));
        // Continuation keeps the previous tag (AI), then a real mode resets it.
        prompt.set_character_symbol("·");
        assert!(prompt.render_prompt_right().contains("AI"));
        prompt.set_character_symbol(">");
        assert!(prompt.render_prompt_right().contains("auto"));
    }

    #[test]
    fn test_prompt_renders_status_duration_and_vi_indicator() {
        use reedline::{Prompt, PromptEditMode, PromptViMode};

        let mut prompt = AshPrompt::new(AshConfig::default());
        prompt.set_last_status(Some(42));
        prompt.set_cmd_duration_ms(Some(3500));
        let left = prompt.render_prompt_left();
        assert!(left.contains("42"), "expected status 42 in left prompt: {left:?}");
        assert!(left.contains("3.5s"), "expected duration 3.5s in left prompt: {left:?}");

        let vi_norm = prompt.render_prompt_indicator(PromptEditMode::Vi(PromptViMode::Normal));
        assert!(vi_norm.contains("[N]"), "expected [N] in Vi normal indicator: {vi_norm:?}");
        let vi_ins = prompt.render_prompt_indicator(PromptEditMode::Vi(PromptViMode::Insert));
        assert!(vi_ins.contains("[I]"), "expected [I] in Vi insert indicator: {vi_ins:?}");
    }
}
