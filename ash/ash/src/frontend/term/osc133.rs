//! OSC 133 Shell Integration markers (PLAN-089 T-04).
//!
//! Emits FinalTerm / iTerm2 / WezTerm / Windows Terminal / VS Code semantic
//! prompt and command lifecycle sequences:
//! - `OSC 133 ; A` — prompt start
//! - `OSC 133 ; B` — command line start (after prompt indicator)
//! - `OSC 133 ; C` — command execution start
//! - `OSC 133 ; D ; <exit_code>` — command execution finished

use std::io::IsTerminal;

pub const OSC_PROMPT_START: &str = "\x1b]133;A\x07";
pub const OSC_COMMAND_START: &str = "\x1b]133;B\x07";
pub const OSC_COMMAND_EXECUTED: &str = "\x1b]133;C\x07";

pub fn command_finished(exit_code: i32) -> String {
    format!("\x1b]133;D;{exit_code}\x07")
}

/// Decide whether OSC 133 markers should be emitted for this session.
pub fn should_enable_osc133(config_enabled: bool) -> bool {
    let ash_override = std::env::var("ASH_OSC133").ok();
    let is_tty = std::io::stdout().is_terminal();
    let is_windows = cfg!(windows);
    let term = std::env::var("TERM").ok();
    let has_modern_win_term = [
        "WT_SESSION",
        "TERM_PROGRAM",
        "KITTY_WINDOW_ID",
        "ALACRITTY_SOCKET",
        "CONEMU_PID",
    ]
    .iter()
    .any(|k| std::env::var_os(k).is_some());

    detect_osc133_from_env(
        config_enabled,
        ash_override.as_deref(),
        is_tty,
        is_windows,
        term.as_deref(),
        has_modern_win_term,
    )
}

/// Pure decision helper for unit testing without mutating process env.
pub fn detect_osc133_from_env(
    config_enabled: bool,
    ash_override: Option<&str>,
    is_tty: bool,
    is_windows: bool,
    term: Option<&str>,
    has_modern_win_term: bool,
) -> bool {
    if !config_enabled {
        return false;
    }
    if ash_override == Some("0") {
        return false;
    }
    if ash_override == Some("1") {
        return true;
    }
    if !is_tty {
        return false;
    }
    if is_windows {
        return has_modern_win_term || matches!(term, Some(t) if !t.is_empty() && t != "dumb");
    }
    !matches!(term, Some("dumb"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc133_markers_format() {
        assert_eq!(OSC_PROMPT_START, "\x1b]133;A\x07");
        assert_eq!(OSC_COMMAND_START, "\x1b]133;B\x07");
        assert_eq!(OSC_COMMAND_EXECUTED, "\x1b]133;C\x07");
        assert_eq!(command_finished(0), "\x1b]133;D;0\x07");
        assert_eq!(command_finished(127), "\x1b]133;D;127\x07");
    }

    #[test]
    fn env_detection_respects_config_tty_and_windows_console() {
        assert!(!detect_osc133_from_env(false, Some("1"), true, false, None, true));
        assert!(!detect_osc133_from_env(true, Some("0"), true, false, None, true));
        assert!(detect_osc133_from_env(true, Some("1"), false, true, None, false));
        // Non-TTY never emits unless explicitly forced.
        assert!(!detect_osc133_from_env(true, None, false, false, Some("xterm-256color"), false));
        // Windows hidden console (no WT_SESSION/TERM) stays clean.
        assert!(!detect_osc133_from_env(true, None, true, true, None, false));
        // Windows Terminal enables it.
        assert!(detect_osc133_from_env(true, None, true, true, None, true));
        // Unix TTY enables unless TERM=dumb.
        assert!(detect_osc133_from_env(true, None, true, false, Some("xterm-256color"), false));
        assert!(!detect_osc133_from_env(true, None, true, false, Some("dumb"), false));
    }
}
