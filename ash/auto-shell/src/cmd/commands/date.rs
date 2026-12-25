//! `date` command - Display current date and time
//!
//! Shows the current date/time with configurable formatting.
//! Supports local time, UTC, and unix timestamp output.

use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::units::parse_duration_ms;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Obj, Value};
use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use miette::Result;

fn monotonic_elapsed() -> std::time::Duration {
    static PROCESS_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    PROCESS_EPOCH.get_or_init(std::time::Instant::now).elapsed()
}

pub struct DateCommand;

impl Command for DateCommand {
    fn name(&self) -> &str {
        "date"
    }

    fn signature(&self) -> Signature {
        Signature::new("date", "Display or manipulate date/time values")
            .optional(
                "subcommand",
                "Optional subcommand: now | to-record | format | humanize | add | sub | to-timezone | epoch-ms | monotonic-ms | monotonic-us | elapsed-ms | elapsed-us",
            )
            .optional("arg", "Subcommand argument (format string, duration, timezone, start tick, or input)")
            .flag("format", "strftime format string (default: \"%Y-%m-%d %H:%M:%S\")")
            .flag_with_short("utc", 'u', "Use UTC time instead of local")
            .flag("unix", "Show unix timestamp")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        if let Some(sub) = args.first() {
            if matches!(
                sub,
                "now"
                    | "to-record"
                    | "format"
                    | "humanize"
                    | "add"
                    | "sub"
                    | "to-timezone"
                    | "epoch-ms"
                    | "monotonic-ms"
                    | "monotonic-us"
                    | "elapsed-ms"
                    | "elapsed-us"
            ) {
                return run_date_subcommand(sub, &args.positionals[1..], args.has_flag("utc"), input);
            }
        }
        let value = build_date_value(args);
        Ok(AtomPipeline::from_atom(Atom::new(value, AtomType::Record)))
    }
}

fn input_to_datetime_str(input: AtomPipeline, fallback_arg: Option<&String>) -> Result<String> {
    if let Some(arg) = fallback_arg {
        return Ok(arg.clone());
    }
    match input {
        AtomPipeline::Atom(a) => Ok(match a.value {
            Value::Str(s) => s.to_string(),
            other => other.to_string(),
        }),
        AtomPipeline::Text(t) => Ok(t.trim().to_string()),
        AtomPipeline::ExternalStream(es) => Ok(es.read_all_trimmed().unwrap_or_default()),
        AtomPipeline::Empty => Ok(Local::now().to_rfc3339()),
        _ => miette::bail!("date: expected datetime string input"),
    }
}

pub fn parse_datetime_str(s: &str) -> Result<DateTime<FixedOffset>> {
    let trimmed = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt);
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Ok(dt);
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let local = Local
            .from_local_datetime(&ndt)
            .single()
            .unwrap_or_else(|| Local::now());
        return Ok(local.fixed_offset());
    }
    if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let ndt = nd.and_hms_opt(0, 0, 0).unwrap();
        let local = Local
            .from_local_datetime(&ndt)
            .single()
            .unwrap_or_else(|| Local::now());
        return Ok(local.fixed_offset());
    }
    if let Ok(ts) = trimmed.parse::<i64>() {
        if let Some(dt) = Utc.timestamp_opt(ts, 0).single() {
            return Ok(dt.fixed_offset());
        }
    }
    miette::bail!("date: cannot parse datetime '{}'", trimmed)
}

fn run_date_subcommand(
    sub: &str,
    rest: &[String],
    utc_flag: bool,
    input: AtomPipeline,
) -> Result<AtomPipeline> {
    match sub {
        "now" => {
            let utc = utc_flag || rest.iter().any(|a| a == "-u" || a == "--utc");
            let s = if utc {
                Utc::now().to_rfc3339()
            } else {
                Local::now().to_rfc3339()
            };
            Ok(AtomPipeline::atom(Value::str(&s), AtomType::Text))
        }
        "to-record" => {
            let dt_str = input_to_datetime_str(input, rest.first())?;
            let dt = parse_datetime_str(&dt_str)?;
            use chrono::{Datelike, Timelike};
            let mut obj = Obj::new();
            obj.set("year", Value::I64(dt.year() as i64));
            obj.set("month", Value::I64(dt.month() as i64));
            obj.set("day", Value::I64(dt.day() as i64));
            obj.set("hour", Value::I64(dt.hour() as i64));
            obj.set("minute", Value::I64(dt.minute() as i64));
            obj.set("second", Value::I64(dt.second() as i64));
            obj.set("timezone", Value::str(&dt.offset().to_string()));
            obj.set("timestamp", Value::I64(dt.timestamp()));
            Ok(AtomPipeline::atom(Value::Obj(Box::new(obj)), AtomType::Record))
        }
        "format" => {
            let fmt = rest
                .first()
                .ok_or_else(|| miette::miette!("date format: format string is required"))?;
            let dt_str = input_to_datetime_str(input, rest.get(1))?;
            let dt = parse_datetime_str(&dt_str)?;
            let mut formatted = String::new();
            std::fmt::write(&mut formatted, format_args!("{}", dt.format(fmt)))
                .map_err(|_| miette::miette!("date format: invalid format string '{}'", fmt))?;
            Ok(AtomPipeline::atom(
                Value::str(&formatted),
                AtomType::Text,
            ))
        }
        "humanize" => {
            let dt_str = input_to_datetime_str(input, rest.first())?;
            let dt = parse_datetime_str(&dt_str)?;
            let diff = Utc::now().signed_duration_since(dt.with_timezone(&Utc));
            let secs = diff.num_seconds();
            let abs = secs.abs();
            let text = if abs < 5 {
                "just now".to_string()
            } else if abs < 60 {
                if secs >= 0 { format!("{abs} seconds ago") } else { format!("in {abs} seconds") }
            } else if abs < 3600 {
                let m = abs / 60;
                if secs >= 0 { format!("{m} minutes ago") } else { format!("in {m} minutes") }
            } else if abs < 86400 {
                let h = abs / 3600;
                if secs >= 0 { format!("{h} hours ago") } else { format!("in {h} hours") }
            } else {
                let d = abs / 86400;
                if secs >= 0 { format!("{d} days ago") } else { format!("in {d} days") }
            };
            Ok(AtomPipeline::atom(Value::str(&text), AtomType::Text))
        }
        "add" | "sub" => {
            let dur_str = rest
                .first()
                .ok_or_else(|| miette::miette!("date {sub}: duration is required"))?;
            let ms = parse_duration_ms(dur_str)
                .ok_or_else(|| miette::miette!("date {sub}: invalid duration '{dur_str}'"))?;
            let dt_str = input_to_datetime_str(input, rest.get(1))?;
            let dt = parse_datetime_str(&dt_str)?;
            let delta = chrono::Duration::milliseconds(ms);
            let shifted = if sub == "add" { dt + delta } else { dt - delta };
            Ok(AtomPipeline::atom(
                Value::str(&shifted.to_rfc3339()),
                AtomType::Text,
            ))
        }
        "to-timezone" => {
            let tz = rest
                .first()
                .ok_or_else(|| miette::miette!("date to-timezone: timezone is required"))?;
            let dt_str = input_to_datetime_str(input, rest.get(1))?;
            let dt = parse_datetime_str(&dt_str)?;
            let converted = match tz.to_ascii_lowercase().as_str() {
                "utc" | "z" => dt.with_timezone(&Utc).fixed_offset(),
                "local" => dt.with_timezone(&Local).fixed_offset(),
                _ => {
                    let sign = if tz.starts_with('-') { -1 } else { 1 };
                    let digits = tz.trim_start_matches(['+', '-']).replace(':', "");
                    if digits.is_ascii()
                        && digits.len() == 4
                        && digits.bytes().all(|b| b.is_ascii_digit())
                    {
                        let h: i32 = digits[0..2].parse().map_err(|_| {
                            miette::miette!("date to-timezone: invalid offset '{tz}'")
                        })?;
                        let m: i32 = digits[2..4].parse().map_err(|_| {
                            miette::miette!("date to-timezone: invalid offset '{tz}'")
                        })?;
                        if h >= 24 || m >= 60 {
                            miette::bail!("date to-timezone: offset out of range '{tz}'");
                        }
                        let off = FixedOffset::east_opt(sign * (h * 3600 + m * 60))
                            .ok_or_else(|| miette::miette!("date to-timezone: invalid offset '{tz}'"))?;
                        dt.with_timezone(&off)
                    } else {
                        miette::bail!("date to-timezone: unsupported timezone '{}'", tz);
                    }
                }
            };
            Ok(AtomPipeline::atom(
                Value::str(&converted.to_rfc3339()),
                AtomType::Text,
            ))
        }
        "epoch-ms" => Ok(AtomPipeline::atom(
            Value::I64(Utc::now().timestamp_millis()),
            AtomType::CountResult,
        )),
        "monotonic-ms" => Ok(AtomPipeline::atom(
            Value::I64(monotonic_elapsed().as_millis() as i64),
            AtomType::CountResult,
        )),
        "monotonic-us" => Ok(AtomPipeline::atom(
            Value::I64(monotonic_elapsed().as_micros() as i64),
            AtomType::CountResult,
        )),
        "elapsed-ms" => {
            let start_str = rest
                .first()
                .ok_or_else(|| miette::miette!("date elapsed-ms: start_ms argument is required"))?;
            let start_ms: i64 = start_str
                .trim()
                .parse()
                .map_err(|_| miette::miette!("date elapsed-ms: invalid integer '{}'", start_str))?;
            if start_ms < 0 {
                miette::bail!("date elapsed-ms: start_ms must be non-negative, got {}", start_ms);
            }
            let now_ms = monotonic_elapsed().as_millis() as i64;
            let elapsed = now_ms.saturating_sub(start_ms).max(0);
            Ok(AtomPipeline::atom(Value::I64(elapsed), AtomType::CountResult))
        }
        "elapsed-us" => {
            let start_str = rest
                .first()
                .ok_or_else(|| miette::miette!("date elapsed-us: start_us argument is required"))?;
            let start_us: i64 = start_str
                .trim()
                .parse()
                .map_err(|_| miette::miette!("date elapsed-us: invalid integer '{}'", start_str))?;
            if start_us < 0 {
                miette::bail!("date elapsed-us: start_us must be non-negative, got {}", start_us);
            }
            let now_us = monotonic_elapsed().as_micros() as i64;
            let elapsed = now_us.saturating_sub(start_us).max(0);
            Ok(AtomPipeline::atom(Value::I64(elapsed), AtomType::CountResult))
        }
        _ => unreachable!(),
    }
}

fn build_date_value(args: &ParsedArgs) -> Value {
    if args.has_flag("unix") {
        let ts = if args.has_flag("utc") {
            Utc::now().timestamp()
        } else {
            Local::now().timestamp()
        };
        return Value::I64(ts);
    }

    // Format precedence: explicit --format wins, else POSIX +format operand.
    let fmt = args
        .named
        .get("format")
        .map(|s| s.as_str())
        .or_else(|| args.positionals.iter().find_map(|p| p.strip_prefix('+')))
        .unwrap_or("%Y-%m-%d %H:%M:%S");

    let formatted = if args.has_flag("utc") {
        Utc::now().format(fmt).to_string()
    } else {
        Local::now().format(fmt).to_string()
    };

    Value::str(&formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_date_command_name() {
        let cmd = DateCommand;
        assert_eq!(cmd.name(), "date");
    }

    #[test]
    fn test_date_signature() {
        let cmd = DateCommand;
        let sig = cmd.signature();
        assert_eq!(sig.name, "date");
    }

    #[test]
    fn test_date_default_format() {
        let now = Local::now();
        let formatted = now.format("%Y-%m-%d %H:%M:%S").to_string();
        // Verify format pattern: YYYY-MM-DD HH:MM:SS
        assert_eq!(formatted.len(), 19);
        assert_eq!(&formatted[4..5], "-");
        assert_eq!(&formatted[7..8], "-");
        assert_eq!(&formatted[10..11], " ");
        assert_eq!(&formatted[13..14], ":");
        assert_eq!(&formatted[16..17], ":");
    }

    #[test]
    fn test_date_utc_vs_local() {
        let local_ts = Local::now().timestamp();
        let utc_ts = Utc::now().timestamp();
        // Should be within 2 seconds of each other
        assert!((local_ts - utc_ts).abs() <= 2);
    }

    #[test]
    fn test_date_custom_format() {
        let now = Local::now();
        let formatted = now.format("%Y/%m/%d").to_string();
        assert_eq!(formatted.len(), 10);
        assert_eq!(&formatted[4..5], "/");
    }

    #[test]
    fn test_unix_timestamp_is_i64() {
        let ts = Local::now().timestamp();
        assert!(ts > 1_700_000_000); // Sometime after 2023
    }

    // ---- Plan 006 P0-2: POSIX -u short form + +format operand ----

    #[test]
    fn date_short_u_flag_parses() {
        use crate::cmd::parser::parse_args;
        let sig = DateCommand.signature();
        let parsed = parse_args(&sig, &["-u".to_string()]).expect("-u should parse");
        assert!(parsed.has_flag("utc"));
    }

    #[test]
    fn date_plus_format_operand_uses_year() {
        use crate::cmd::parser::parse_args;
        let sig = DateCommand.signature();
        let parsed = parse_args(&sig, &["+%Y".to_string()]).expect("+format should parse");
        let val = build_date_value(&parsed);
        let s = match &val {
            Value::Str(s) => s.to_string(),
            other => panic!("expected string, got {:?}", other),
        };
        let year = chrono::Local::now().format("%Y").to_string();
        assert_eq!(s, year);
    }

    #[test]
    fn date_monotonic_and_epoch_subcommands() {
        let extract_i64 = |pipe: AtomPipeline| match pipe {
            AtomPipeline::Atom(a) => match a.value {
                Value::I64(n) => n,
                other => panic!("expected I64, got {:?}", other),
            },
            _ => panic!("expected Atom pipeline"),
        };
        let epoch_ms = extract_i64(run_date_subcommand("epoch-ms", &[], false, AtomPipeline::empty()).unwrap());
        assert!(epoch_ms > 1_700_000_000_000);

        let t0_ms = extract_i64(run_date_subcommand("monotonic-ms", &[], false, AtomPipeline::empty()).unwrap());
        let t0_us = extract_i64(run_date_subcommand("monotonic-us", &[], false, AtomPipeline::empty()).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(2));
        let e_ms = extract_i64(run_date_subcommand("elapsed-ms", &[t0_ms.to_string()], false, AtomPipeline::empty()).unwrap());
        let e_us = extract_i64(run_date_subcommand("elapsed-us", &[t0_us.to_string()], false, AtomPipeline::empty()).unwrap());
        assert!(e_ms >= 0);
        assert!(e_us >= 0);

        // Future start saturates at 0 for both ms and us.
        let future_ms = (t0_ms + 999_999_999).to_string();
        assert_eq!(
            extract_i64(run_date_subcommand("elapsed-ms", &[future_ms], false, AtomPipeline::empty()).unwrap()),
            0
        );
        let future = (t0_us + 999_999_999).to_string();
        let clamped = extract_i64(run_date_subcommand("elapsed-us", &[future], false, AtomPipeline::empty()).unwrap());
        assert_eq!(clamped, 0);

        // Negative start is rejected.
        assert!(run_date_subcommand("elapsed-ms", &["-1".to_string()], false, AtomPipeline::empty()).is_err());
        assert!(run_date_subcommand("elapsed-us", &["-1".to_string()], false, AtomPipeline::empty()).is_err());
    }
}
