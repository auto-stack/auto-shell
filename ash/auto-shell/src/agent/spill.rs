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

use super::envelope::{BinarySummary, OutputHandle, ReadOutputResult, AGENT_SCHEMA_VERSION};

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
                Regex::new(
                    r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
                )
                .expect("regex"),
            ),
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


/// Heuristic check for binary byte streams.
///
/// Inspects up to the first 8 KiB: any NUL byte or >5% suspicious C0 control
/// bytes (excluding `\t`, `\n`, `\r`, `\x1b`) classifies the stream as binary,
/// while preserving valid UTF-8 and Windows CP936/GBK text.
pub fn is_binary_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.contains(&0) {
        return true;
    }
    let suspicious = sample
        .iter()
        .filter(|&&b| b < 0x08 || (b >= 0x0e && b < 0x20 && b != 0x1b))
        .count();
    suspicious * 20 > sample.len()
}

/// Pure-Rust FIPS 180-4 SHA-256 digest encoded as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}

/// Summarize binary stdout as `{ binary: true, bytes, sha256 }`.
pub fn summarize_binary(data: &[u8]) -> BinarySummary {
    BinarySummary {
        binary: true,
        bytes: data.len(),
        sha256: sha256_hex(data),
    }
}
