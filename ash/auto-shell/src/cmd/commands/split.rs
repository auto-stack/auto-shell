use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::{IntoDiagnostic, Result};
use std::fs::File;
use std::io::{BufRead, BufReader};

pub struct SplitCommand;

impl Command for SplitCommand {
    fn name(&self) -> &str {
        "split"
    }

    fn signature(&self) -> Signature {
        Signature::new("split", "Split text into chunks, columns, or rows")
            .optional("sub_or_file", "Subcommand ('column'|'row') or file to split")
            .optional("sep", "Separator for split column/row")
            .flag_with_short("lines", 'l', "Lines per chunk (default: 1000)")
            .flag_with_short("number", 'n', "Split into N chunks")
            .flag_with_short("collapse-empty", 'c', "Collapse consecutive separators")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        match args.first() {
            Some("column") => {
                run_split_column(&args.positionals[1..], args.has_flag("collapse-empty"), input)
            }
            Some("row") => run_split_row(&args.positionals[1..], input),
            _ => {
                let file_arg = args.positionals.iter().find(|p| {
                    !((args.has_flag("lines") || args.has_flag("number"))
                        && p.parse::<usize>().is_ok())
                });
                let text = if let Some(path) = file_arg {
                    let resolved = shell.resolve_path(path, false)?;
                    let lines: Vec<String> =
                        BufReader::new(File::open(&resolved).into_diagnostic()?)
                            .lines()
                            .collect::<std::io::Result<_>>()
                            .into_diagnostic()?;
                    lines.join("\n")
                } else {
                    get_text(input)?
                };

                let lines_per_chunk = if args.has_flag("number") {
                    let n: usize = args
                        .positionals
                        .iter()
                        .find(|s| s.parse::<usize>().is_ok())
                        .map(|s| s.parse::<usize>().unwrap())
                        .unwrap_or(2);
                    let total_lines = text.lines().count();
                    if total_lines == 0 {
                        1
                    } else {
                        (total_lines + n - 1) / n
                    }
                } else if args.has_flag("lines") {
                    args.positionals
                        .iter()
                        .find(|s| s.parse::<usize>().is_ok())
                        .map(|s| s.parse::<usize>().unwrap())
                        .unwrap_or(1000)
                } else {
                    1000
                };

                let chunks = split_into_chunks(&text, lines_per_chunk);
                let arr = chunks_to_array(&chunks);
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(arr),
                    AtomType::Table,
                )))
            }
        }
    }
}

fn atom_input_to_text(input: AtomPipeline) -> Result<String> {
    match input {
        AtomPipeline::Text(t) => Ok(t),
        AtomPipeline::Atom(a) => Ok(match a.value {
            Value::Str(s) => s.to_string(),
            Value::Array(arr) => arr
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            other => other.to_string(),
        }),
        AtomPipeline::Stream(mut s) => Ok(s
            .collect_remaining()
            .into_iter()
            .map(|a| a.value.to_string())
            .collect::<Vec<_>>()
            .join("\n")),
        AtomPipeline::ExternalStream(es) => Ok(es.read_all().unwrap_or_default()),
        AtomPipeline::Empty => Ok(String::new()),
        _ => miette::bail!("split: unsupported pipeline input"),
    }
}

fn run_split_row(rest: &[String], input: AtomPipeline) -> Result<AtomPipeline> {
    let sep = rest
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .ok_or_else(|| miette::miette!("split row: separator is required"))?;
    let text = atom_input_to_text(input)?;
    let parts: Vec<Value> = text.split(sep).map(Value::str).collect();
    Ok(AtomPipeline::atom(
        Value::Array(Array::from_vec(parts)),
        AtomType::Table,
    ))
}

fn run_split_column(
    rest: &[String],
    collapse_flag: bool,
    input: AtomPipeline,
) -> Result<AtomPipeline> {
    let mut collapse_empty = collapse_flag;
    let mut pos = Vec::new();
    for a in rest {
        if a == "--collapse-empty" || a == "-c" {
            collapse_empty = true;
        } else {
            pos.push(a.as_str());
        }
    }
    let sep = pos
        .first()
        .copied()
        .ok_or_else(|| miette::miette!("split column: separator is required"))?;
    let col_names = &pos[1..];
    let text = atom_input_to_text(input)?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let fields: Vec<&str> = if collapse_empty {
            trimmed.split(sep).filter(|s| !s.is_empty()).collect()
        } else {
            trimmed.split(sep).collect()
        };
        let mut obj = Obj::new();
        for (idx, f) in fields.iter().enumerate() {
            let fallback = format!("column{}", idx + 1);
            let key = col_names.get(idx).copied().unwrap_or(&fallback);
            obj.set(key, Value::str(f.trim()));
        }
        rows.push(Value::Obj(Box::new(obj)));
    }
    Ok(AtomPipeline::atom(
        Value::Array(Array::from_vec(rows)),
        AtomType::Table,
    ))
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
            _ => miette::bail!("split: input must be text"),
        },
        AtomPipeline::Stream(s) => {
            let lines: Vec<String> = s.items.iter().map(|a| a.value.as_str().to_string()).collect();
            Ok(lines.join("\n"))
        }
        other => other
            .try_into_text()
            .ok_or_else(|| miette::miette!("split: input must be text")),
    }
}

/// Split text into chunks of N lines each
pub fn split_into_chunks(text: &str, lines_per_chunk: usize) -> Vec<Vec<&str>> {
    if lines_per_chunk == 0 {
        return vec![];
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut chunks = Vec::new();

    for chunk_lines in lines.chunks(lines_per_chunk) {
        chunks.push(chunk_lines.to_vec());
    }

    chunks
}

/// Convert chunks to an Array of Objects with index, lines, content
fn chunks_to_array(chunks: &[Vec<&str>]) -> Array {
    let mut arr = Array::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        let mut obj = Obj::new();
        obj.set("index", Value::Int(idx as i32));
        obj.set("lines", Value::Int(chunk.len() as i32));
        obj.set("content", Value::str(&chunk.join("\n")));
        arr.push(Value::Obj(Box::new(obj)));
    }
    arr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_basic() {
        let text = "line1\nline2\nline3\nline4\nline5";
        let chunks = split_into_chunks(text, 2);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0], vec!["line1", "line2"]);
        assert_eq!(chunks[1], vec!["line3", "line4"]);
        assert_eq!(chunks[2], vec!["line5"]);
    }

    #[test]
    fn test_split_exact() {
        let text = "a\nb\nc\nd";
        let chunks = split_into_chunks(text, 2);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], vec!["a", "b"]);
        assert_eq!(chunks[1], vec!["c", "d"]);
    }

    #[test]
    fn test_split_single_line() {
        let text = "only line";
        let chunks = split_into_chunks(text, 1000);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0], vec!["only line"]);
    }

    #[test]
    fn test_split_zero_lines() {
        let chunks = split_into_chunks("some text", 0);
        assert!(chunks.is_empty());
    }

    #[test]
    fn test_split_empty() {
        let chunks = split_into_chunks("", 10);
        assert!(chunks.is_empty());
    }

    #[test]
    fn test_chunks_to_array() {
        let chunks = vec![
            vec!["a", "b"],
            vec!["c"],
        ];
        let arr = chunks_to_array(&chunks);
        assert_eq!(arr.len(), 2);

        // Check first chunk
        if let Value::Obj(obj) = &arr.values[0] {
            assert_eq!(obj.get("index"), Some(Value::Int(0)));
            assert_eq!(obj.get("lines"), Some(Value::Int(2)));
        }
    }
}
