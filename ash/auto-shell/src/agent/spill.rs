//! Token-aware output cleaning, secret redaction, error highlight extraction,
//! and Spill-to-File pagination store (PLAN-097).

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use miette::{IntoDiagnostic, Result};
use regex::Regex;

use super::envelope::{OutputHandle, ReadOutputResult, AGENT_SCHEMA_VERSION};

static SPILL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Clean ANSI escape sequences (when `strip_ansi` is true) and collapse `\r`
/// progress-bar overwrites per `\n`-delimited line.
pub fn clean_output(raw: &str, strip_ansi: bool) -> String {
    static ANSI_RE: OnceLock<Regex> = OnceLock::new();
    let cleaned = if strip_ansi {
        let re = ANSI_RE.get_or_init(|| {
            Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
                .expect("valid ANSI regex")
        });
        re.replace_all(raw, "").into_owned()
    } else {
        raw.to_string()
    };

    if !cleaned.contains('\r') {
        return cleaned;
    }

    let had_trailing_nl = cleaned.ends_with('\n');
    let mut out_lines = Vec::new();
    for line in cleaned.split('\n') {
        // Strip trailing \r (from CRLF) first, then if internal \r overwrites exist,
        // keep the last non-empty segment (or empty if all segments are empty).
        let no_crlf = line.strip_suffix('\r').unwrap_or(line);
        if let Some((_, _)) = no_crlf.rsplit_once('\r') {
            let final_seg = no_crlf
                .rsplit('\r')
                .find(|seg| !seg.is_empty())
                .unwrap_or("");
            out_lines.push(final_seg.to_string());
        } else {
            out_lines.push(no_crlf.to_string());
        }
    }
    let mut joined = out_lines.join("\n");
    if had_trailing_nl && !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Redact common credential/secret patterns before returning output to an LLM.
pub fn redact_secrets(text: &str) -> String {
    static SECRET_PATTERNS: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let patterns = SECRET_PATTERNS.get_or_init(|| {
        vec![
            (
                "[REDACTED:private_key]",
                Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").expect("regex"),
            ),
            (
                "[REDACTED:github_token]",
                Regex::new(r"(?:ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})")
                    .expect("regex"),
            ),
            (
                "[REDACTED:aws_key]",
                Regex::new(r"AKIA[0-9A-Z]{16}").expect("regex"),
            ),
            (
                "Bearer [REDACTED:bearer_token]",
                Regex::new(r"Bearer\s+[A-Za-z0-9._\-]{20,}").expect("regex"),
            ),
            (
                "[REDACTED:api_key]",
                Regex::new(r"sk-[A-Za-z0-9_\-]{16,}").expect("regex"),
            ),
        ]
    });

    let mut current = text.to_string();
    for (replacement, re) in patterns {
        current = re.replace_all(&current, *replacement).into_owned();
    }
    current
}

/// Extract high-signal error/failure lines from long output (deduplicated).
pub fn extract_error_highlights(text: &str, max_items: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let is_signal = lower.starts_with("error:")
            || lower.contains("error[")
            || lower.contains("failed")
            || lower.contains("panic")
            || lower.contains("exception")
            || lower.contains("traceback")
            || lower.starts_with("fatal:");
        if is_signal && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
            if out.len() >= max_items {
                break;
            }
        }
    }
    out
}

/// Persistent session-scoped store for spilled command outputs.
#[derive(Debug, Clone)]
pub struct OutputSpillStore {
    base_dir: PathBuf,
}

impl OutputSpillStore {
    pub fn new(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    pub fn default_temp() -> Self {
        Self::new(std::env::temp_dir().join("ash-agent-outputs"))
    }

    pub fn base_dir(&self) -> &PathBuf {
        &self.base_dir
    }

    /// Strict allowlist validation to prevent path traversal (`..`, `/`, `\`).
    pub fn validate_output_id(id: &str) -> Result<()> {
        if id.is_empty() || id.len() > 128 {
            miette::bail!("invalid output_id: length must be 1..=128");
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            miette::bail!("invalid output_id '{}': only [A-Za-z0-9_-] allowed", id);
        }
        Ok(())
    }

    /// Persist full output to disk and return an [`OutputHandle`] summary.
    pub fn spill(&self, content: &str) -> Result<OutputHandle> {
        std::fs::create_dir_all(&self.base_dir).into_diagnostic()?;
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = SPILL_SEQ.fetch_add(1, Ordering::Relaxed);
        let output_id = format!("out_{}_{}_{}", epoch_ms, std::process::id(), seq);
        let path = self.base_dir.join(format!("{output_id}.log"));

        let mut file = File::create(&path).into_diagnostic()?;
        file.write_all(content.as_bytes()).into_diagnostic()?;
        file.flush().into_diagnostic()?;

        let lines: Vec<&str> = content.lines().collect();
        let total_lines = lines.len();
        let total_bytes = content.len();

        let head_n = 20.min(total_lines);
        let tail_n = 20.min(total_lines.saturating_sub(head_n));
        let preview_head = lines[..head_n].join("\n");
        let preview_tail = if tail_n > 0 {
            lines[total_lines - tail_n..].join("\n")
        } else {
            String::new()
        };
        let error_highlights = extract_error_highlights(content, 15);

        Ok(OutputHandle {
            output_id,
            total_bytes,
            total_lines,
            preview_head,
            preview_tail,
            error_highlights,
        })
    }

    /// Paginate and optionally grep a spilled output by `output_id`.
    pub fn read(
        &self,
        output_id: &str,
        offset: usize,
        limit: usize,
        grep: Option<&str>,
    ) -> Result<ReadOutputResult> {
        Self::validate_output_id(output_id)?;
        let path = self.base_dir.join(format!("{output_id}.log"));
        let file = File::open(&path).map_err(|e| {
            miette::miette!("read-output: output_id '{}' not found ({})", output_id, e)
        })?;
        let reader = BufReader::new(file);

        let capped_limit = limit.clamp(1, 2000);
        let grep_re = match grep {
            Some(pat) if !pat.is_empty() => {
                Some(Regex::new(&format!("(?i){}", pat)).unwrap_or_else(|_| {
                    Regex::new(&format!("(?i){}", regex::escape(pat))).expect("escaped regex")
                }))
            }
            _ => None,
        };

        let mut total_lines = 0usize;
        let mut matched_lines = 0usize;
        let mut lines = Vec::new();

        for line_res in reader.lines() {
            let line = line_res.into_diagnostic()?;
            total_lines += 1;
            let matches = match &grep_re {
                Some(re) => re.is_match(&line),
                None => true,
            };
            if matches {
                if matched_lines >= offset && lines.len() < capped_limit {
                    lines.push(line);
                }
                matched_lines += 1;
            }
        }

        let returned_lines = lines.len();
        let has_more = offset.saturating_add(returned_lines) < matched_lines;

        Ok(ReadOutputResult {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            output_id: output_id.to_string(),
            offset,
            limit: capped_limit,
            total_lines,
            matched_lines,
            returned_lines,
            has_more,
            lines,
        })
    }
}
