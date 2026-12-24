//! Structured abbreviation engine (PLAN-089 T-01).
//!
//! Models Fish-style abbreviations:
//! - `--position command | anywhere`
//! - `--regex <pattern>`
//! - `--set-cursor[=<marker>]`
//! - Cursor-aware matching (`match_at_cursor`) for inline Space expansion
//! - Line-level fallback (`expand_line`) for Enter submission

use std::collections::HashMap;

use ash_core::parser::{parse_chain, ChainOp};
use miette::{miette, Result};
use regex::Regex;

/// Where an abbreviation may expand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AbbrPosition {
    /// Only at a command-name position (start of line or after `|`, `&&`, `||`, `;`).
    #[default]
    Command,
    /// At any token position outside quotes.
    Anywhere,
}

/// A single abbreviation rule.
#[derive(Debug, Clone)]
pub struct AbbrEntry {
    pub name: String,
    pub expansion: String,
    pub position: AbbrPosition,
    pub regex: Option<String>,
    pub set_cursor: Option<String>,
    compiled_regex: Option<Regex>,
}

impl AbbrEntry {
    /// Create a simple command-position literal abbreviation.
    pub fn simple(name: impl Into<String>, expansion: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            expansion: expansion.into(),
            position: AbbrPosition::Command,
            regex: None,
            set_cursor: None,
            compiled_regex: None,
        }
    }

    /// Create a structured abbreviation entry, validating any regex pattern.
    pub fn new(
        name: impl Into<String>,
        expansion: impl Into<String>,
        position: AbbrPosition,
        regex: Option<String>,
        set_cursor: Option<String>,
    ) -> Result<Self> {
        let compiled_regex = match &regex {
            Some(pat) => Some(
                Regex::new(&format!("^(?:{pat})$"))
                    .map_err(|e| miette!("abbr: invalid regex '{}': {}", pat, e))?,
            ),
            None => None,
        };
        Ok(Self {
            name: name.into(),
            expansion: expansion.into(),
            position,
            regex,
            set_cursor,
            compiled_regex,
        })
    }

    fn matches_token(&self, token: &str) -> bool {
        if let Some(re) = &self.compiled_regex {
            re.is_match(token)
        } else {
            self.name == token
        }
    }

    /// Format as an `abbr -a ...` command string for `abbr -l`.
    pub fn format_declaration(&self) -> String {
        let mut parts = vec!["abbr -a".to_string()];
        if self.position == AbbrPosition::Anywhere {
            parts.push("--position anywhere".to_string());
        }
        if let Some(ref pat) = self.regex {
            parts.push(format!("--regex {}", quote_arg(pat)));
        }
        if let Some(ref marker) = self.set_cursor {
            if marker == "%" {
                parts.push("--set-cursor".to_string());
            } else {
                parts.push(format!("--set-cursor={}", quote_arg(marker)));
            }
        }
        parts.push(self.name.clone());
        parts.push(format!("'{}'", self.expansion.replace('\'', "\\'")));
        parts.join(" ")
    }
}

fn quote_arg(s: &str) -> String {
    if s.contains(|c: char| c.is_whitespace() || c == '\'' || c == '"') {
        format!("'{}'", s.replace('\'', "\\'"))
    } else {
        s.to_string()
    }
}

/// Result of matching an abbreviation right before the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbbrExpansion {
    /// Number of Unicode scalar values (`char`s) to delete before the cursor.
    pub replace_chars: usize,
    /// Expanded text to insert (with any `--set-cursor` marker removed).
    pub replacement: String,
    /// Number of `char`s to move the cursor left after insertion.
    pub cursor_back: usize,
    /// Whether the caller should also insert the triggering space.
    pub append_space: bool,
}

/// Table of configured abbreviations.
#[derive(Debug, Clone, Default)]
pub struct AbbrTable {
    entries: HashMap<String, AbbrEntry>,
}

impl AbbrTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or overwrite an abbreviation entry.
    pub fn add(&mut self, entry: AbbrEntry) -> Result<()> {
        let entry = if entry.regex.is_some() && entry.compiled_regex.is_none() {
            AbbrEntry::new(
                entry.name,
                entry.expansion,
                entry.position,
                entry.regex,
                entry.set_cursor,
            )?
        } else {
            entry
        };
        self.entries.insert(entry.name.clone(), entry);
        Ok(())
    }

    /// Remove an abbreviation by name. Returns true if it existed.
    pub fn remove(&mut self, name: &str) -> bool {
        self.entries.remove(name).is_some()
    }

    /// List all abbreviations sorted by name.
    pub fn list(&self) -> Vec<&AbbrEntry> {
        let mut items: Vec<&AbbrEntry> = self.entries.values().collect();
        items.sort_by(|a, b| a.name.cmp(&b.name));
        items
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True if `name` is registered as an exact abbreviation.
    pub fn contains_name(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Match an abbreviation immediately preceding `cursor` (byte offset in `line`).
    pub fn match_at_cursor(&self, line: &str, cursor: usize) -> Option<AbbrExpansion> {
        if self.entries.is_empty() {
            return None;
        }
        let pos = clamp_char_boundary(line, cursor);
        if pos == 0 {
            return None;
        }
        let prefix = &line[..pos];
        if prefix.ends_with(char::is_whitespace) {
            return None;
        }
        if is_inside_quotes(prefix) {
            return None;
        }

        let (token_start, token) = extract_preceding_token(prefix);
        if token.is_empty() {
            return None;
        }
        let at_command_pos = is_command_position(&prefix[..token_start]);

        let matched = self.find_match(token, at_command_pos)?;
        Some(build_expansion(token, matched))
    }

    /// Fallback line-level expansion used on Enter submission.
    /// Preserves legacy `Shell::expand_abbreviations` chain semantics while also
    /// supporting `Anywhere` and `regex` rules and stripping `--set-cursor` markers.
    pub fn expand_line(&self, line: &str) -> (String, bool) {
        if self.entries.is_empty() {
            return (line.to_string(), false);
        }
        let segments = parse_chain(line);
        let mut result = String::new();
        let mut any_expanded = false;

        for seg in &segments {
            let trimmed_cmd = seg.command.trim();
            if !trimmed_cmd.is_empty() {
                let expanded_seg = self.expand_segment(trimmed_cmd, &mut any_expanded);
                result.push_str(&expanded_seg);
            }
            if let Some(ref op) = seg.op {
                match op {
                    ChainOp::Pipe => result.push_str(" | "),
                    ChainOp::ErrPipe => result.push_str(" e| "),
                    ChainOp::OutErrPipe => result.push_str(" o+e| "),
                    ChainOp::And => result.push_str(" && "),
                    ChainOp::Or => result.push_str(" || "),
                    ChainOp::Seq => result.push_str("; "),
                }
            }
        }
        if any_expanded {
            (result, true)
        } else {
            (line.to_string(), false)
        }
    }

    fn expand_segment(&self, segment: &str, any_expanded: &mut bool) -> String {
        // Split into whitespace-separated tokens while preserving quote boundaries.
        let mut out = String::with_capacity(segment.len());
        let mut in_single = false;
        let mut in_double = false;
        let mut i = 0;
        let bytes = segment.as_bytes();
        let mut token_idx = 0usize;

        while i < segment.len() {
            // Preserve whitespace runs verbatim.
            if !in_single && !in_double && segment[i..].starts_with(char::is_whitespace) {
                let ws_start = i;
                while i < segment.len() && segment[i..].starts_with(char::is_whitespace) {
                    let ch = segment[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
                out.push_str(&segment[ws_start..i]);
                continue;
            }

            let tok_start = i;
            let mut has_quotes = false;
            while i < segment.len() {
                let ch = segment[i..].chars().next().unwrap();
                if ch == '\'' && !in_double {
                    in_single = !in_single;
                    has_quotes = true;
                    i += 1;
                    continue;
                }
                if ch == '"' && !in_single {
                    in_double = !in_double;
                    has_quotes = true;
                    i += 1;
                    continue;
                }
                if ch == '\\' && in_double && i + 1 < bytes.len() {
                    i += 1;
                    let next_ch = segment[i..].chars().next().unwrap();
                    i += next_ch.len_utf8();
                    continue;
                }
                if !in_single && !in_double && ch.is_whitespace() {
                    break;
                }
                i += ch.len_utf8();
            }

            let token = &segment[tok_start..i];
            let at_cmd = token_idx == 0;
            if !has_quotes {
                if let Some(entry) = self.find_match(token, at_cmd) {
                    let exp = build_expansion(token, entry);
                    out.push_str(&exp.replacement);
                    *any_expanded = true;
                    token_idx += 1;
                    continue;
                }
            }
            out.push_str(token);
            token_idx += 1;
        }
        out
    }

    fn find_match(&self, token: &str, at_command_pos: bool) -> Option<&AbbrEntry> {
        // 1. Exact literal match first (higher priority than regex).
        if let Some(entry) = self.entries.get(token) {
            if entry.regex.is_none()
                && (entry.position == AbbrPosition::Anywhere || at_command_pos)
            {
                return Some(entry);
            }
        }
        // 2. Regex rules in deterministic name order.
        let mut regex_matches: Vec<&AbbrEntry> = self
            .entries
            .values()
            .filter(|e| {
                e.regex.is_some()
                    && (e.position == AbbrPosition::Anywhere || at_command_pos)
                    && e.matches_token(token)
            })
            .collect();
        regex_matches.sort_by(|a, b| a.name.cmp(&b.name));
        regex_matches.into_iter().next()
    }
}

fn build_expansion(token: &str, entry: &AbbrEntry) -> AbbrExpansion {
    let replace_chars = token.chars().count();
    if let Some(ref marker) = entry.set_cursor {
        if !marker.is_empty() {
            if let Some(idx) = entry.expansion.find(marker.as_str()) {
                let before = &entry.expansion[..idx];
                let after = &entry.expansion[idx + marker.len()..];
                let replacement = format!("{before}{after}");
                let cursor_back = after.chars().count();
                return AbbrExpansion {
                    replace_chars,
                    replacement,
                    cursor_back,
                    append_space: false,
                };
            }
        }
    }
    AbbrExpansion {
        replace_chars,
        replacement: entry.expansion.clone(),
        cursor_back: 0,
        append_space: true,
    }
}

fn clamp_char_boundary(s: &str, cursor: usize) -> usize {
    let mut pos = cursor.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn is_inside_quotes(prefix: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = prefix.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_double => {
                let _ = chars.next();
            }
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            _ => {}
        }
    }
    in_single || in_double
}

fn extract_preceding_token(prefix: &str) -> (usize, &str) {
    let mut start = prefix.len();
    for (idx, ch) in prefix.char_indices().rev() {
        if ch.is_whitespace() || matches!(ch, '|' | '&' | ';') {
            break;
        }
        start = idx;
    }
    (start, &prefix[start..])
}

fn is_command_position(before_token: &str) -> bool {
    let trimmed = before_token.trim_end();
    trimmed.is_empty()
        || trimmed.ends_with('|')
        || trimmed.ends_with("&&")
        || trimmed.ends_with("||")
        || trimmed.ends_with(';')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_position_matches_start_pipe_and_chain() {
        let mut tbl = AbbrTable::new();
        tbl.add(AbbrEntry::simple("gs", "git status")).unwrap();

        let exp = tbl.match_at_cursor("gs", 2).unwrap();
        assert_eq!(exp.replace_chars, 2);
        assert_eq!(exp.replacement, "git status");
        assert!(exp.append_space);
        assert_eq!(exp.cursor_back, 0);

        assert!(tbl.match_at_cursor("ls | gs", 7).is_some());
        assert!(tbl.match_at_cursor("cd /tmp && gs", 13).is_some());
        assert!(tbl.match_at_cursor("echo gs", 7).is_none());
    }

    #[test]
    fn anywhere_position_matches_argument_position() {
        let mut tbl = AbbrTable::new();
        tbl.add(
            AbbrEntry::new("NE", "2>/dev/null", AbbrPosition::Anywhere, None, None).unwrap(),
        )
        .unwrap();

        let exp = tbl.match_at_cursor("ls NE", 5).unwrap();
        assert_eq!(exp.replace_chars, 2);
        assert_eq!(exp.replacement, "2>/dev/null");
    }

    #[test]
    fn regex_abbr_matches_whole_token() {
        let mut tbl = AbbrTable::new();
        tbl.add(
            AbbrEntry::new(
                "dots",
                "cd ../..",
                AbbrPosition::Command,
                Some(r"\.\.\.".to_string()),
                None,
            )
            .unwrap(),
        )
        .unwrap();

        let exp = tbl.match_at_cursor("...", 3).unwrap();
        assert_eq!(exp.replacement, "cd ../..");
        assert!(tbl.match_at_cursor("....", 4).is_none());
    }

    #[test]
    fn set_cursor_computes_char_back_and_suppresses_space() {
        let mut tbl = AbbrTable::new();
        tbl.add(
            AbbrEntry::new(
                "gc",
                "git commit -m '%'",
                AbbrPosition::Command,
                None,
                Some("%".to_string()),
            )
            .unwrap(),
        )
        .unwrap();

        let exp = tbl.match_at_cursor("gc", 2).unwrap();
        assert_eq!(exp.replacement, "git commit -m ''");
        assert_eq!(exp.cursor_back, 1);
        assert!(!exp.append_space);
    }

    #[test]
    fn quotes_and_unicode_boundary_are_respected() {
        let mut tbl = AbbrTable::new();
        tbl.add(AbbrEntry::simple("gs", "git status")).unwrap();
        tbl.add(AbbrEntry::simple("状态", "git status")).unwrap();

        assert!(tbl.match_at_cursor("echo \"gs", 8).is_none());
        let line = "状态";
        let exp = tbl.match_at_cursor(line, line.len()).unwrap();
        assert_eq!(exp.replace_chars, 2); // 2 Unicode chars, not 6 bytes
    }

    #[test]
    fn expand_line_handles_chains_and_anywhere() {
        let mut tbl = AbbrTable::new();
        tbl.add(AbbrEntry::simple("gs", "git status")).unwrap();
        tbl.add(
            AbbrEntry::new("NE", "2>/dev/null", AbbrPosition::Anywhere, None, None).unwrap(),
        )
        .unwrap();

        let (out, changed) = tbl.expand_line("gs && ls NE");
        assert!(changed);
        assert_eq!(out, "git status && ls 2>/dev/null");
    }
}
