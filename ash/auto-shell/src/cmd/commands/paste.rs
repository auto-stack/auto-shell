use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::{IntoDiagnostic, Result};
use std::fs::File;
use std::io::{BufRead, BufReader};

pub struct PasteCommand;

impl Command for PasteCommand {
    fn name(&self) -> &str {
        "paste"
    }

    fn signature(&self) -> Signature {
        Signature::new("paste", "Merge lines of files")
            .optional("files", "Files to merge (default: stdin)")
            .flag_with_short("delimiters", 'd', "Delimiter between columns (default: TAB)")
            .flag_with_short("serial", 's', "Process files one at a time (serial)")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let has_delim = args.has_flag("delimiters");
        let mut delimiter = "\t".to_string();
        let mut file_paths = Vec::new();
        let mut consumed_delim = !has_delim;

        for arg in &args.positionals {
            if !consumed_delim {
                // If `-d` is active, the first non-existing positional (or explicit '-' / single-char delim)
                // is the delimiter; otherwise treat it as a file path.
                let is_existing_file = shell
                    .resolve_path(arg, false)
                    .map(|p| p.exists())
                    .unwrap_or(false);
                if !is_existing_file || arg.starts_with('-') {
                    delimiter = arg.clone();
                    consumed_delim = true;
                    continue;
                }
            }
            file_paths.push(shell.resolve_path(arg, false)?);
        }

        let serial = args.has_flag("serial");

        let result = if file_paths.is_empty() {
            let text = get_text(input)?;
            paste_single(&text, &delimiter, serial)
        } else if serial {
            let mut out = Vec::with_capacity(file_paths.len());
            for path in &file_paths {
                let reader = BufReader::new(File::open(path).into_diagnostic()?);
                let lines: Vec<String> = reader.lines().collect::<std::io::Result<_>>().into_diagnostic()?;
                out.push(lines.join(&delimiter));
            }
            out.join("\n")
        } else {
            // Lockstep streaming across all files: one line per file per row.
            let mut readers: Vec<BufReader<File>> = file_paths
                .iter()
                .map(|p| Ok(BufReader::new(File::open(p).into_diagnostic()?)))
                .collect::<Result<Vec<_>>>()?;
            let mut rows = Vec::new();
            let mut buf = String::new();
            loop {
                let mut row = Vec::with_capacity(readers.len());
                let mut any_read = false;
                for r in &mut readers {
                    buf.clear();
                    let n = r.read_line(&mut buf).into_diagnostic()?;
                    if n > 0 {
                        any_read = true;
                        let line = buf.trim_end_matches(&['\r', '\n'][..]).to_string();
                        row.push(line);
                    } else {
                        row.push(String::new());
                    }
                }
                if !any_read {
                    break;
                }
                rows.push(row.join(&delimiter));
            }
            rows.join("\n")
        };

        Ok(AtomPipeline::from_atom(Atom::new(
            Value::str(&result),
            AtomType::Text,
        )))
    }
}

/// Extract text from AtomPipeline
fn get_text(input: AtomPipeline) -> Result<String> {
    match input {
        AtomPipeline::Atom(a) => match a.value {
            Value::Str(s) => Ok(s.to_string()),
            Value::Array(arr) => {
                let lines: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
                Ok(lines.join("\n"))
            }
            _ => miette::bail!("paste: input must be text"),
        },
        AtomPipeline::Stream(s) => {
            let lines: Vec<String> = s.items.iter().map(|a| a.value.as_str().to_string()).collect();
            Ok(lines.join("\n"))
        }
        other => other
            .try_into_text()
            .ok_or_else(|| miette::miette!("paste: input must be text")),
    }
}

/// Paste single input: join all lines with delimiter (serial mode) or pass through
pub fn paste_single(text: &str, delimiter: &str, serial: bool) -> String {
    if serial {
        text.lines().collect::<Vec<&str>>().join(delimiter)
    } else {
        text.to_string()
    }
}

/// Merge multiple file contents side-by-side (parallel)
pub fn paste_parallel(contents: &[String], delimiter: &str) -> String {
    let all_lines: Vec<Vec<&str>> = contents.iter().map(|c| c.lines().collect()).collect();
    let max_lines = all_lines.iter().map(|l| l.len()).max().unwrap_or(0);

    let mut result = Vec::new();
    for i in 0..max_lines {
        let row: Vec<&str> = all_lines
            .iter()
            .map(|lines| lines.get(i).copied().unwrap_or(""))
            .collect();
        result.push(row.join(delimiter));
    }
    result.join("\n")
}

/// Merge files serially (one file per line, lines joined by delimiter)
pub fn paste_serial(contents: &[String], delimiter: &str) -> String {
    contents
        .iter()
        .map(|c| c.lines().collect::<Vec<&str>>().join(delimiter))
        .collect::<Vec<String>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paste_single_passthrough() {
        let text = "a\nb\nc";
        assert_eq!(paste_single(text, "\t", false), "a\nb\nc");
    }

    #[test]
    fn test_paste_single_serial() {
        let text = "a\nb\nc";
        assert_eq!(paste_single(text, ",", true), "a,b,c");
    }

    #[test]
    fn test_paste_parallel() {
        let f1 = "a1\na2\na3".to_string();
        let f2 = "b1\nb2".to_string();
        let result = paste_parallel(&[f1, f2], "\t");
        assert_eq!(result, "a1\tb1\na2\tb2\na3\t");
    }

    #[test]
    fn test_paste_parallel_custom_delim() {
        let f1 = "a\nb".to_string();
        let f2 = "c\nd".to_string();
        let result = paste_parallel(&[f1, f2], ",");
        assert_eq!(result, "a,c\nb,d");
    }

    #[test]
    fn test_paste_serial() {
        let f1 = "a\nb".to_string();
        let f2 = "c\nd".to_string();
        let result = paste_serial(&[f1, f2], "|");
        assert_eq!(result, "a|b\nc|d");
    }

    #[test]
    fn test_paste_parallel_single_file() {
        let f1 = "x\ny".to_string();
        let result = paste_parallel(&[f1], "\t");
        assert_eq!(result, "x\ny");
    }
}
