//! First-class unit parsing & formatting for Filesize and Duration (PLAN-091 T-01).
//!
//! Supports both Nushell bare suffixes (`10kb`, `1.5gb`, `500ms`, `5sec`) and
//! legacy dotted suffixes (`10.kb`, `10.mb`, `1.5.gb`, `2.tb`).

use auto_val::Value;

/// Parse a filesize literal into byte count (`i64`).
///
/// Uses 1024-based binary multipliers (`kb`/`kib` = 1024, `mb`/`mib` = 1024^2,
/// `gb`/`gib` = 1024^3, `tb`/`tib` = 1024^4, `b` = 1) to stay consistent with
/// existing `10.mb == 10_485_760` pipeline semantics.
pub fn parse_filesize(s: &str) -> Option<i64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    // Order longer suffixes before shorter ones (`tib` before `tb`, `.mb` before `b`).
    const SUFFIXES: &[(&str, f64)] = &[
        (".tib", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        (".gib", 1024.0 * 1024.0 * 1024.0),
        (".mib", 1024.0 * 1024.0),
        (".kib", 1024.0),
        ("tib", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("gib", 1024.0 * 1024.0 * 1024.0),
        ("mib", 1024.0 * 1024.0),
        ("kib", 1024.0),
        (".tb", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        (".gb", 1024.0 * 1024.0 * 1024.0),
        (".mb", 1024.0 * 1024.0),
        (".kb", 1024.0),
        (".b", 1.0),
        ("tb", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("gb", 1024.0 * 1024.0 * 1024.0),
        ("mb", 1024.0 * 1024.0),
        ("kb", 1024.0),
        ("b", 1.0),
    ];

    for (suffix, mult) in SUFFIXES {
        if let Some(num_part) = lower.strip_suffix(suffix) {
            if !num_part.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            let val: f64 = num_part.parse().ok()?;
            if !val.is_finite() || val < 0.0 {
                return None;
            }
            let bytes = (val * mult).round();
            if bytes > i64::MAX as f64 {
                return None;
            }
            return Some(bytes as i64);
        }
    }
    None
}

/// Format a byte count as a human-readable filesize string.
pub fn format_filesize(bytes: i64) -> String {
    let abs = bytes.unsigned_abs() as f64;
    let sign = if bytes < 0 { "-" } else { "" };
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
    if abs >= TIB {
        format!("{sign}{:.2} TiB", abs / TIB)
    } else if abs >= GIB {
        format!("{sign}{:.2} GiB", abs / GIB)
    } else if abs >= MIB {
        format!("{sign}{:.2} MiB", abs / MIB)
    } else if abs >= KIB {
        format!("{sign}{:.2} KiB", abs / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Parse a duration literal into milliseconds (`i64`).
///
/// Supports `ms`, `s`/`sec`, `min`, `hr`/`h`, `day`/`d`, `wk`/`w` and dotted
/// variants (`.ms`, `.sec`, `.min`, `.hr`, `.day`).
pub fn parse_duration_ms(s: &str) -> Option<i64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    const SUFFIXES: &[(&str, f64)] = &[
        (".sec", 1_000.0),
        (".min", 60_000.0),
        (".day", 86_400_000.0),
        (".ms", 1.0),
        (".hr", 3_600_000.0),
        (".wk", 604_800_000.0),
        ("sec", 1_000.0),
        ("min", 60_000.0),
        ("day", 86_400_000.0),
        ("ms", 1.0),
        ("hr", 3_600_000.0),
        ("wk", 604_800_000.0),
        ("s", 1_000.0),
        ("h", 3_600_000.0),
        ("d", 86_400_000.0),
        ("w", 604_800_000.0),
    ];

    for (suffix, mult) in SUFFIXES {
        if let Some(num_part) = lower.strip_suffix(suffix) {
            if !num_part.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            let val: f64 = num_part.parse().ok()?;
            if !val.is_finite() || val < 0.0 {
                return None;
            }
            let ms = (val * mult).round();
            if ms > i64::MAX as f64 {
                return None;
            }
            return Some(ms as i64);
        }
    }
    None
}

/// Format a millisecond count as a human-readable duration string.
pub fn format_duration_ms(ms: i64) -> String {
    let abs = ms.unsigned_abs();
    let sign = if ms < 0 { "-" } else { "" };
    if abs >= 86_400_000 {
        format!("{sign}{:.2} day", abs as f64 / 86_400_000.0)
    } else if abs >= 3_600_000 {
        format!("{sign}{:.2} hr", abs as f64 / 3_600_000.0)
    } else if abs >= 60_000 {
        format!("{sign}{:.2} min", abs as f64 / 60_000.0)
    } else if abs >= 1_000 {
        format!("{sign}{:.2} sec", abs as f64 / 1_000.0)
    } else {
        format!("{ms} ms")
    }
}

/// Try to parse a filesize or duration unit literal into `Value::I64`.
pub fn parse_unit_value(s: &str) -> Option<Value> {
    parse_filesize(s)
        .or_else(|| parse_duration_ms(s))
        .map(Value::I64)
}
