//! External completer protocol bridge (Carapace / Fish) (PLAN-090 T-02).
//!
//! Queries `carapace <cmd> nushell <args...>` or `fish -c "complete -C '...'"`
//! with a strict 500ms timeout and `OnceLock` binary discovery cache.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{Completion, CompletionKind};

const EXTERNAL_COMPLETER_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalCompleterKind {
    Carapace,
    Fish,
}

#[derive(Debug, Deserialize)]
struct CarapaceItem {
    value: String,
    #[serde(default)]
    description: Option<String>,
}

fn has_carapace() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| command_exists("carapace"))
}

fn has_fish() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| command_exists("fish"))
}

fn command_exists(name: &str) -> bool {
    let Ok(path_var) = std::env::var("PATH") else {
        return false;
    };
    #[cfg(windows)]
    let candidates = [format!("{name}.exe"), name.to_string()];
    #[cfg(not(windows))]
    let candidates = [name.to_string()];

    for dir in std::env::split_paths(&path_var) {
        for cand in &candidates {
            if dir.join(cand).is_file() {
                return true;
            }
        }
    }
    false
}

/// Resolve which external completer to use (`ASH_EXTERNAL_COMPLETER` overrides config).
pub fn detect_available_completer(mode: &str) -> Option<ExternalCompleterKind> {
    let effective = std::env::var("ASH_EXTERNAL_COMPLETER")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| mode.to_string());
    match effective.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "false" | "0" => None,
        "carapace" => has_carapace().then_some(ExternalCompleterKind::Carapace),
        "fish" => has_fish().then_some(ExternalCompleterKind::Fish),
        _ => {
            if has_carapace() {
                Some(ExternalCompleterKind::Carapace)
            } else if has_fish() {
                Some(ExternalCompleterKind::Fish)
            } else {
                None
            }
        }
    }
}

/// Parse Carapace `nushell` JSON output: `[{"value": "...", "description": "..."}]`.
pub fn parse_carapace_json(stdout: &str) -> Vec<Completion> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(items) = serde_json::from_str::<Vec<CarapaceItem>>(trimmed) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|i| !i.value.is_empty())
        .map(|i| {
            let kind = if i.value.starts_with('-') {
                CompletionKind::Flag
            } else {
                CompletionKind::Subcommand
            };
            match i.description.filter(|d| !d.trim().is_empty()) {
                Some(desc) => Completion::with_description(i.value.clone(), i.value, desc, kind),
                None => Completion::with_kind(i.value.clone(), i.value, kind),
            }
        })
        .collect()
}

/// Parse Fish `complete -C` output (`value\tdescription` per line).
pub fn parse_fish_completions(stdout: &str) -> Vec<Completion> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        let (val, desc) = match trimmed.split_once('\t') {
            Some((v, d)) => (v.trim(), Some(d.trim()).filter(|s| !s.is_empty())),
            None => (trimmed.trim(), None),
        };
        if val.is_empty() {
            continue;
        }
        let kind = if val.starts_with('-') {
            CompletionKind::Flag
        } else {
            CompletionKind::Subcommand
        };
        match desc {
            Some(d) => out.push(Completion::with_description(val, val, d, kind)),
            None => out.push(Completion::with_kind(val, val, kind)),
        }
    }
    out
}

/// Query the configured external completer for `before_cursor` in `cwd` (500ms hard timeout).
pub fn query_external_completer(before_cursor: &str, cwd: &Path, mode: &str) -> Vec<Completion> {
    let Some(kind) = detect_available_completer(mode) else {
        return Vec::new();
    };

    let mut cmd = match kind {
        ExternalCompleterKind::Carapace => {
            let ends_with_space = before_cursor.ends_with(char::is_whitespace);
            let mut parts: Vec<String> = ash_core::parser::parse_args(before_cursor.trim_end());
            if parts.is_empty() {
                return Vec::new();
            }
            if ends_with_space {
                parts.push(String::new());
            }
            let target = parts[0].clone();
            let mut c = Command::new("carapace");
            c.arg(&target).arg("nushell").args(&parts);
            c
        }
        ExternalCompleterKind::Fish => {
            let escaped = before_cursor.replace('\'', "\\'");
            let mut c = Command::new("fish");
            c.args(["--no-config", "-c", &format!("complete -C '{escaped}'")]);
            c
        }
    };

    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let Some(stdout) = run_with_timeout(cmd, EXTERNAL_COMPLETER_TIMEOUT) else {
        return Vec::new();
    };

    match kind {
        ExternalCompleterKind::Carapace => parse_carapace_json(&stdout),
        ExternalCompleterKind::Fish => parse_fish_completions(&stdout),
    }
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Option<String> {
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut rd = stdout;
        let _ = rd.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                if !status.success() {
                    return None;
                }
                return String::from_utf8(bytes).ok();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_carapace_json_extracts_values_and_descriptions() {
        let json = r#"[
            {"value": "checkout", "description": "Switch branches"},
            {"value": "--verbose", "description": "Verbose output"},
            {"value": "", "description": "skip empty"}
        ]"#;
        let items = parse_carapace_json(json);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].replacement, "checkout");
        assert_eq!(items[0].description.as_deref(), Some("Switch branches"));
        assert_eq!(items[0].kind, CompletionKind::Subcommand);
        assert_eq!(items[1].replacement, "--verbose");
        assert_eq!(items[1].kind, CompletionKind::Flag);

        assert!(parse_carapace_json("not json").is_empty());
        assert!(parse_carapace_json("").is_empty());
    }

    #[test]
    fn parse_fish_completions_parses_tab_separated_lines() {
        let raw = "status\tShow the working tree status\n--short\tGive output in short format\nbare_item\n";
        let items = parse_fish_completions(raw);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].replacement, "status");
        assert_eq!(
            items[0].description.as_deref(),
            Some("Show the working tree status")
        );
        assert_eq!(items[1].kind, CompletionKind::Flag);
        assert_eq!(items[2].replacement, "bare_item");
        assert!(items[2].description.is_none());
    }

    #[test]
    fn off_mode_returns_none_and_zero_completions() {
        // When ASH_EXTERNAL_COMPLETER isn't overriding in this process, mode="off"
        // short-circuits immediately without spawning.
        if std::env::var_os("ASH_EXTERNAL_COMPLETER").is_none() {
            assert!(detect_available_completer("off").is_none());
            assert!(query_external_completer("git ", Path::new("."), "off").is_empty());
        }
    }
}
