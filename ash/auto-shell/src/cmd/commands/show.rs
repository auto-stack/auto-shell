//! `show` command — read a file (or pipeline text) and parse it into the
//! pipeline based on its extension or an explicit `--as` flag.
//!
//! Formerly `open` (Plan 001); renamed in Plan 004 because `open` now means
//! "launch with the OS default application" across the auto-os ecosystem.

use std::io::IsTerminal;
use std::path::Path;

use auto_val::Value;
use miette::{IntoDiagnostic, Result};

use ash_core::pipeline::AtomPipeline;
use crate::cmd::commands::from_csv::parse_csv;
use crate::cmd::commands::from_json::parse_json;
use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;

/// The target output format for `show`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Format {
    Json,
    Csv,
    Text,
    /// Code file to be syntax-highlighted. Carries the file extension.
    Code(String),
}

/// Decide the output format from an explicit `--as` option, a file extension
/// hint, defaulting to text. Priority: `--as` > extension > text (rules 4 & 11).
fn resolve_format(args: &ParsedArgs, ext_hint: Option<&str>) -> Format {
    match args.get_option("as").map(|s| s.as_str()) {
        Some("json") => Format::Json,
        Some("csv") => Format::Csv,
        Some("text") => Format::Text,
        Some("code") => {
            Format::Code(ext_hint.map(|e| e.to_ascii_lowercase()).unwrap_or_else(|| "txt".to_string()))
        }
        Some(_other) => {
            // Unknown --as value: fall back to text rather than guessing.
            Format::Text
        }
        None => match ext_hint.map(|e| e.to_ascii_lowercase()).as_deref() {
            Some("json") => Format::Json,
            Some("csv") => Format::Csv,
            Some(ext) if super::code_highlight::is_code_file(ext) => {
                Format::Code(ext.to_string())
            }
            _ => Format::Text,
        },
    }
}

/// Validate and pretty-print JSON text (stripping an optional leading UTF-8 BOM).
fn pretty_json_text(text: &str) -> Result<String> {
    let clean = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let val: serde_json::Value = serde_json::from_str(clean)
        .into_diagnostic()
        .map_err(|e| miette::miette!("show: invalid JSON: {e}"))?;
    serde_json::to_string_pretty(&val)
        .into_diagnostic()
        .map_err(|e| miette::miette!("show: failed to format JSON: {e}"))
}

/// Parse already-loaded text according to a target format. Pure function,
/// extracted for unit testing without touching the filesystem (rules 5/6/7).
fn parse_text(text: &str, fmt: Format) -> Result<AtomPipeline> {
    match fmt {
        Format::Json => Ok(AtomPipeline::from_value(parse_json(text)?)),
        Format::Csv => Ok(AtomPipeline::from_value(Value::Array(parse_csv(
            text, ",", true,
        )?))),
        Format::Text => Ok(AtomPipeline::text_or_empty(text)),
        Format::Code(ext) => {
            // Syntax-highlight the code with ANSI color escapes.
            let highlighted = super::code_highlight::highlight_code(text, &ext);
            Ok(AtomPipeline::text_or_empty(highlighted))
        }
    }
}

/// Lower-cased file extension, or None if absent/empty.
fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map(|e| e.to_ascii_lowercase())
}

/// Parse a 1-based inclusive line range spec (`10..20`, `10..=20`, `10..`, `..20`, `15`).
pub fn parse_line_range(spec: &str) -> Result<(usize, Option<usize>)> {
    let s = spec.trim();
    if s.is_empty() {
        miette::bail!("show: --lines range cannot be empty");
    }
    if let Some((left, right)) = s.split_once("..=") {
        let start = if left.trim().is_empty() {
            1
        } else {
            left.trim()
                .parse::<usize>()
                .map_err(|_| miette::miette!("show: invalid start line in '{spec}'"))?
                .max(1)
        };
        let end = if right.trim().is_empty() {
            None
        } else {
            Some(
                right
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| miette::miette!("show: invalid end line in '{spec}'"))?,
            )
        };
        if let Some(e) = end {
            if e < start {
                miette::bail!("show: end line {e} is less than start line {start}");
            }
        }
        return Ok((start, end));
    }
    if let Some((left, right)) = s.split_once("..") {
        let start = if left.trim().is_empty() {
            1
        } else {
            left.trim()
                .parse::<usize>()
                .map_err(|_| miette::miette!("show: invalid start line in '{spec}'"))?
                .max(1)
        };
        let end = if right.trim().is_empty() {
            None
        } else {
            Some(
                right
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| miette::miette!("show: invalid end line in '{spec}'"))?,
            )
        };
        if let Some(e) = end {
            if e < start {
                miette::bail!("show: end line {e} is less than start line {start}");
            }
        }
        return Ok((start, end));
    }
    let single = s
        .parse::<usize>()
        .map_err(|_| miette::miette!("show: invalid line number '{spec}'"))?
        .max(1);
    Ok((single, Some(single)))
}

/// Slice 1-based inclusive line range and optionally prefix line numbers.
pub fn slice_lines(text: &str, range: Option<(usize, Option<usize>)>, numbered: bool) -> String {
    let (start, end) = range.unwrap_or((1, None));
    let mut out = String::new();
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if line_no < start {
            continue;
        }
        if let Some(max_line) = end {
            if line_no > max_line {
                break;
            }
        }
        if numbered {
            out.push_str(&format!("{line_no:>4} | {line}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

pub struct ShowCommand;

impl Command for ShowCommand {
    fn name(&self) -> &str {
        "show"
    }

    fn signature(&self) -> Signature {
        Signature::new("show", "Read a file and parse it into the pipeline by extension")
            .optional("file", "Path to the file to show (default: parse pipeline text)")
            .option_with_short(
                "as",
                'a',
                "Force a format: json | csv | text | code (default: infer from extension)",
            )
            .option_with_short(
                "lines",
                'L',
                "1-based inclusive line range (e.g. 10..20, 10..=20, 10.., ..20, 15)",
            )
            .flag_with_short(
                "number",
                'n',
                "Prefix output lines with 1-based line numbers",
            )
            .flag_with_short(
                "pager",
                'p',
                "Display code/JSON in an interactive pager (like `less` with lazy syntax highlighting)",
            )
            .extra_help(
                "Formatting rules:\n  \
                 .json  → pretty-printed syntax-highlighted JSON at pipeline end; structured Value when piped/queried\n  \
                 .csv   → parsed to a table (Array of Obj)\n  \
                 .toml/.rs/.py/.js/... → syntax-highlighted code\n  \
                 other  → raw file text (same as `cat`)\n  \
                 -p / --pager → view code/JSON interactively with lazy highlighting",
            )
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let want_slice = args.get_option("lines").is_some() || args.has_flag("number");

        // ── Streaming path for code files in a pipeline ──
        if !want_slice
            && !shell.is_pipeline_last()
            && args.get_option("as").is_none()
            && args.positionals.len() == 1
        {
            let path = &args.positionals[0];
            if let Ok(resolved) = shell.resolve_path(path, false) {
                if resolved.exists() {
                    if let Some(ext) = extension_of(&resolved) {
                        if matches!(resolve_format(args, Some(&ext)), Format::Code(_)) {
                            let cmd_str = format!("show {}", path);
                            if let Ok(ash_exe) = std::env::current_exe() {
                                let mut child_cmd = std::process::Command::new(&ash_exe);
                                child_cmd
                                    .arg("-c")
                                    .arg(&cmd_str)
                                    .current_dir(shell.pwd())
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::piped())
                                    .stderr(std::process::Stdio::inherit());
                                if let Ok(child) = child_cmd.spawn() {
                                    let stream =
                                        ash_core::pipeline::ExternalStream::new(child);
                                    return Ok(AtomPipeline::ExternalStream(stream));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Rule 10: only a single file is supported this iteration.
        if args.positionals.len() > 1 {
            miette::bail!("show: only one file argument is supported");
        }

        let (text, ext_hint) = if let Some(path) = args.positionals.first() {
            let resolved = shell.resolve_path(path, false)?;
            if !resolved.exists() {
                miette::bail!("show: {}: No such file or directory", path);
            }
            let content = std::fs::read_to_string(&resolved)
                .into_diagnostic()
                .map_err(|e| miette::miette!("show: {}: {}", path, e))?;
            (content, extension_of(&resolved))
        } else {
            match input.try_into_text() {
                Some(s) => (s, None),
                None => miette::bail!("show: no input (provide a file or pipe text)"),
            }
        };

        let range = match args.get_option("lines") {
            Some(spec) => Some(parse_line_range(spec)?),
            None => None,
        };
        let numbered = args.has_flag("number");
        if range.is_some() || numbered {
            let sliced = slice_lines(&text, range, numbered);
            return Ok(AtomPipeline::text_or_empty(sliced));
        }

        let fmt = resolve_format(args, ext_hint.as_deref());
        let want_pager = args.has_flag("pager");

        if want_pager && std::io::stdout().is_terminal() {
            if let Some(pager) = shell.pager_hook() {
                match fmt {
                    Format::Code(ref ext) => {
                        let lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
                        pager.run_code_pager(lines, ext.clone())?;
                        return Ok(AtomPipeline::Empty);
                    }
                    Format::Json => {
                        let pretty = pretty_json_text(&text)?;
                        let lines: Vec<String> = pretty.lines().map(|l| l.to_string()).collect();
                        pager.run_code_pager(lines, "json".to_string())?;
                        return Ok(AtomPipeline::Empty);
                    }
                    _ => {}
                }
            }
        }

        if let Format::Code(ref lang) = fmt {
            if shell.wants_code_display() && args.positionals.len() == 1 {
                let spans = super::code_highlight::highlight_code_spans(&text, lang);
                return Ok(AtomPipeline::Code {
                    spans,
                    language: lang.clone(),
                });
            }
        }

        if fmt == Format::Json && shell.wants_code_display() {
            let pretty = pretty_json_text(&text)?;
            let spans = super::code_highlight::highlight_code_spans(&pretty, "json");
            return Ok(AtomPipeline::Code {
                spans,
                language: "json".to_string(),
            });
        }

        parse_text(&text, fmt)
    }

    // Note: `show` does NOT set is_streamable_producer() = true because it
    // produces structured Values for JSON/CSV files (which need in-process
    // AtomPipeline passing).  Code-file streaming is handled inside run_atom().
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_with_as(value: Option<&str>) -> ParsedArgs {
        let mut args = ParsedArgs::default();
        if let Some(v) = value {
            args.named.insert("as".to_string(), v.to_string());
        }
        args
    }

    #[test]
    fn resolve_format_uses_extension_when_no_as() {
        assert_eq!(resolve_format(&args_with_as(None), Some("json")), Format::Json);
        assert_eq!(resolve_format(&args_with_as(None), Some("csv")), Format::Csv);
    }

    #[test]
    fn resolve_format_defaults_to_text_for_unknown_extension() {
        assert_eq!(resolve_format(&args_with_as(None), Some("txt")), Format::Text);
        assert_eq!(resolve_format(&args_with_as(None), Some("log")), Format::Text);
    }

    #[test]
    fn resolve_format_detects_code_files() {
        assert_eq!(resolve_format(&args_with_as(None), Some("toml")), Format::Code("toml".into()));
        assert_eq!(resolve_format(&args_with_as(None), Some("rs")), Format::Code("rs".into()));
        assert_eq!(resolve_format(&args_with_as(None), Some("py")), Format::Code("py".into()));
        assert_eq!(resolve_format(&args_with_as(None), Some("TOML")), Format::Code("toml".into()));
    }

    #[test]
    fn resolve_format_defaults_to_text_when_no_extension() {
        assert_eq!(resolve_format(&args_with_as(None), None), Format::Text);
    }

    #[test]
    fn resolve_format_as_overrides_extension() {
        // rule 11: --as json on a .csv file → Json
        assert_eq!(
            resolve_format(&args_with_as(Some("json")), Some("csv")),
            Format::Json
        );
        assert_eq!(
            resolve_format(&args_with_as(Some("csv")), Some("json")),
            Format::Csv
        );
    }

    #[test]
    fn resolve_format_as_works_without_extension_hint() {
        // pipe mode: no extension, explicit --as
        assert_eq!(resolve_format(&args_with_as(Some("csv")), None), Format::Csv);
        assert_eq!(resolve_format(&args_with_as(Some("json")), None), Format::Json);
    }

    #[test]
    fn resolve_format_extension_is_case_insensitive() {
        assert_eq!(resolve_format(&args_with_as(None), Some("JSON")), Format::Json);
        assert_eq!(resolve_format(&args_with_as(None), Some("CSV")), Format::Csv);
    }

    // ---- parse_text: the actual parsing, filesystem-free ----

    #[test]
    fn parse_text_csv_produces_array_of_obj() {
        let csv = "name,age\nalice,30\nbob,25\n";
        let out = parse_text(csv, Format::Csv).unwrap();
        match out.into_structured_value() {
            Some(Value::Array(arr)) => {
                assert_eq!(arr.len(), 2, "two data rows");
                let row0 = arr.get(0).unwrap();
                match row0 {
                    Value::Obj(obj) => {
                        let name = obj.get_str("name").map(|s| s.to_string());
                        let age = obj.get_str("age").map(|s| s.to_string());
                        assert_eq!(name, Some("alice".to_string()));
                        assert_eq!(age, Some("30".to_string()));
                    }
                    other => panic!("expected Obj row, got {:?}", other),
                }
            }
            other => panic!("expected Array value, got {:?}", other),
        }
    }

    #[test]
    fn parse_text_json_array_produces_value() {
        let json = r#"[{"x":1},{"x":2}]"#;
        let out = parse_text(json, Format::Json).unwrap();
        assert!(matches!(out.into_structured_value(), Some(Value::Array(_))));
    }

    #[test]
    fn parse_text_json_object_produces_value() {
        let json = r#"{"a":1,"b":"two"}"#;
        let out = parse_text(json, Format::Json).unwrap();
        assert!(matches!(out.into_structured_value(), Some(Value::Obj(_))));
    }

    #[test]
    fn parse_text_text_passes_through() {
        let out = parse_text("plain contents\n", Format::Text).unwrap();
        match out {
            AtomPipeline::Text(s) => assert_eq!(s, "plain contents\n"),
            other => panic!("expected Text, got {:?}", other.atom_type()),
        }
    }

    #[test]
    fn parse_text_invalid_json_errors() {
        let result = parse_text("{ not valid json", Format::Json);
        assert!(result.is_err(), "malformed JSON should error");
    }

    #[test]
    fn parse_text_empty_csv_yields_empty_table() {
        let out = parse_text("", Format::Csv).unwrap();
        match out.into_structured_value() {
            Some(Value::Array(arr)) => assert_eq!(arr.len(), 0),
            other => panic!("expected empty Array, got {:?}", other),
        }
    }

    // ---- extension_of ----

    #[test]
    fn extension_of_lowercase_known_extensions() {
        assert_eq!(extension_of(Path::new("a.csv")), Some("csv".to_string()));
        assert_eq!(extension_of(Path::new("a.JSON")), Some("json".to_string()));
    }

    #[test]
    fn extension_of_none_when_absent() {
        assert_eq!(extension_of(Path::new("README")), None);
        assert_eq!(extension_of(Path::new("a.")), None);
    }
}

#[cfg(test)]
mod integration {
    use crate::shell::Shell;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Strip ANSI escape sequences so assertions can match plain text in
    /// rendered (colorized) table output.
    fn strip_ansi(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for cc in chars.by_ref() {
                        if cc.is_ascii_alphabetic() {
                            break;
                        }
                    }
                    continue;
                }
            }
            out.push(c);
        }
        out
    }

    /// Create a temp file with the given name suffix and contents, returning
    /// its absolute path as a forward-slash string (parse_args treats a bare
    /// `\` as an escape char, so backslash Windows paths get mangled).
    fn write_temp(name: &str, contents: &str) -> String {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("ash_show_test_{}_{}", pid, n));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        path.to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn show_csv_file_renders_table() {
        let path = write_temp("data.csv", "name,age\nalice,30\nbob,25\n");
        let mut shell = Shell::new();
        let out = shell
            .execute(&format!("show {}", path))
            .unwrap_or(None)
            .unwrap_or_default();
        let plain = strip_ansi(&out);
        assert!(plain.contains("alice"), "row 'alice' should appear: {plain}");
        assert!(plain.contains("bob"), "row 'bob' should appear: {plain}");
        assert!(plain.contains("30"), "value '30' should appear: {plain}");
        let dir = std::path::Path::new(&path).parent().unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn show_json_array_file_renders_table() {
        let path = write_temp("data.json", r#"[{"x":1},{"x":2}]"#);
        let mut shell = Shell::new();
        let out = shell
            .execute(&format!("show {}", path))
            .unwrap_or(None)
            .unwrap_or_default();
        let plain = strip_ansi(&out);
        assert!(plain.contains('1'), "value should appear: {plain}");
        let dir = std::path::Path::new(&path).parent().unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn show_unknown_extension_is_text() {
        let path = write_temp("notes.txt", "hello world\nsecond line\n");
        let mut shell = Shell::new();
        let out = shell
            .execute(&format!("show {}", path))
            .unwrap_or(None)
            .unwrap_or_default();
        assert_eq!(out.trim(), "hello world\nsecond line");
        let dir = std::path::Path::new(&path).parent().unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn show_nonexistent_file_errors() {
        let mut shell = Shell::new();
        let result = shell.execute("show /no/such/file_xyz.csv");
        assert!(result.is_err(), "missing file should error");
    }

    #[test]
    fn show_as_overrides_extension() {
        let path = write_temp("data.txt", "a,b\n1,2\n");
        let mut shell = Shell::new();
        let out = shell
            .execute(&format!("show {} --as csv", path))
            .unwrap_or(None)
            .unwrap_or_default();
        let plain = strip_ansi(&out);
        assert!(plain.contains('1'), "csv value should appear: {plain}");
        let dir = std::path::Path::new(&path).parent().unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn show_help_lists_options() {
        let mut shell = Shell::new();
        let out = shell.execute("show --help").unwrap_or(None).unwrap_or_default();
        assert!(out.contains("--as"), "--as should be in help: {out}");
        assert!(out.contains("show"), "usage should mention show: {out}");
    }

    #[test]
    fn show_json_terminal_returns_pretty_highlighted_code() {
        use super::{Command, ShowCommand};
        use ash_core::pipeline::AtomPipeline;
        use std::collections::BTreeSet;

        let path = write_temp(
            "s3.json",
            r#"{"jsonrpc":"2.0","id":36,"result":{"content":[{"type":"text","text":"ok"}],"isError":false}}"#,
        );
        let mut shell = Shell::new();
        let sig = ShowCommand.signature();
        let parsed = crate::cmd::parser::parse_args(&sig, &[path.clone()]).unwrap();
        let out = ShowCommand
            .run_atom(&parsed, AtomPipeline::Empty, &mut shell)
            .unwrap();
        match out {
            AtomPipeline::Code { spans, language } => {
                assert_eq!(language, "json");
                assert!(spans.len() > 5, "expected pretty-printed multi-line JSON, got {} lines", spans.len());
                let colors: BTreeSet<(u8, u8, u8)> = spans
                    .iter()
                    .flat_map(|line| line.iter().map(|s| (s.r, s.g, s.b)))
                    .collect();
                assert!(colors.len() >= 3, "expected multiple distinct syntax colors, got {colors:?}");
                let flat: String = spans
                    .iter()
                    .map(|line| line.iter().map(|s| s.text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(flat.contains("  \"jsonrpc\": \"2.0\""), "expected indented JSON:\n{flat}");
                assert!(flat.contains("\"isError\": false"), "expected bool field:\n{flat}");
            }
            other => panic!("expected AtomPipeline::Code, got {:?}", other.atom_type()),
        }
        std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap()).ok();
    }

    #[test]
    fn show_json_preserves_structured_output_for_pipes_queries_and_json_mode() {
        let path = write_temp(
            "s3.json",
            r#"{"jsonrpc":"2.0","id":36,"result":{"isError":false}}"#,
        );
        let mut shell = Shell::new();

        // Downstream pipe receives structured Value::Obj.
        let piped = shell
            .execute(&format!("show {} | get id", path))
            .unwrap()
            .unwrap_or_default();
        assert_eq!(piped.trim(), "36");

        // AV script execute_query receives structured Value::Obj.
        let q = shell.execute_query(&format!("show {}", path)).unwrap();
        match q {
            auto_val::Value::Obj(obj) => {
                assert_eq!(obj.get("id").map(|v| v.to_astr().to_string()), Some("36".to_string()));
            }
            other => panic!("expected Value::Obj from execute_query, got {other:?}"),
        }

        // --json mode emits valid unescaped JSON object (not a string of ANSI spans).
        let json_out = shell
            .execute_for_agent(&format!("show {}", path), true, false)
            .unwrap()
            .unwrap_or_default();
        let parsed: serde_json::Value = serde_json::from_str(json_out.trim()).unwrap();
        assert_eq!(parsed["id"], 36);
        assert_eq!(parsed["jsonrpc"], "2.0");

        std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap()).ok();
    }

    #[test]
    fn show_json_bom_invalid_and_piped_as_json() {
        use super::{Command, ShowCommand};
        use ash_core::pipeline::AtomPipeline;

        let bom_path = write_temp("bom.json", "\u{FEFF}{\"a\":1,\"ok\":true}");
        let bad_path = write_temp("bad.json", "{ not valid json");
        let mut shell = Shell::new();
        let sig = ShowCommand.signature();

        let bom_args = crate::cmd::parser::parse_args(&sig, &[bom_path.clone()]).unwrap();
        let bom_out = ShowCommand
            .run_atom(&bom_args, AtomPipeline::Empty, &mut shell)
            .unwrap();
        assert!(matches!(bom_out, AtomPipeline::Code { ref language, .. } if language == "json"));

        let bad_args = crate::cmd::parser::parse_args(&sig, &[bad_path.clone()]).unwrap();
        assert!(ShowCommand.run_atom(&bad_args, AtomPipeline::Empty, &mut shell).is_err());

        // --as code on invalid JSON stays raw highlighted code (both terminal and piped).
        let as_code_out = shell
            .execute(&format!("show {} --as code | head -n 1", bad_path))
            .unwrap()
            .unwrap_or_default();
        assert!(as_code_out.contains("\x1b["), "expected ANSI highlighting: {as_code_out:?}");
        assert!(
            strip_ansi(&as_code_out).contains("not valid json"),
            "got: {}",
            strip_ansi(&as_code_out)
        );

        // Agent capture and bash-compat keep structured output (no ANSI Code spans).
        let mut agent_shell = Shell::new();
        agent_shell.set_capture_structured_atom(true);
        let agent_out = agent_shell
            .execute(&format!("show {}", bom_path))
            .unwrap()
            .unwrap_or_default();
        assert!(!agent_out.contains("\x1b["), "agent capture should not emit ANSI: {agent_out:?}");

        let pipe_args = crate::cmd::parser::parse_args(&sig, &["--as", "json"].map(String::from)).unwrap();
        let pipe_out = ShowCommand
            .run_atom(&pipe_args, AtomPipeline::Text(r#"{"a":1}"#.to_string()), &mut shell)
            .unwrap();
        assert!(matches!(pipe_out, AtomPipeline::Code { ref language, .. } if language == "json"));

        std::fs::remove_dir_all(std::path::Path::new(&bom_path).parent().unwrap()).ok();
        std::fs::remove_dir_all(std::path::Path::new(&bad_path).parent().unwrap()).ok();
    }
}
