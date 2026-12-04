//! head command - Display first lines or bytes of files (streaming, PLAN-091 T-04)

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline};
use auto_val::{Array, Value};
use miette::{IntoDiagnostic, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};

pub struct HeadCommand;

impl Command for HeadCommand {
    fn name(&self) -> &str {
        "head"
    }

    fn signature(&self) -> Signature {
        Signature::new("head", "Display the first lines of a file or pipeline")
            .optional("file", "File to read (default: pipeline input)")
            .option_with_short("lines", 'n', "Number of lines to show (default: 10)")
            .option_with_short("bytes", 'c', "Number of bytes to show")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let num_lines = resolve_count(args, "lines", 10);
        let num_bytes = args.get_option("bytes").and_then(|s| s.parse::<usize>().ok());

        if let Some(path_str) = find_file_arg(args) {
            let path = shell.resolve_path(path_str, false)?;
            let file = File::open(&path)
                .into_diagnostic()
                .map_err(|e| miette::miette!("head: {}: {}", path_str, e))?;
            let result = if let Some(bytes) = num_bytes {
                read_first_bytes(BufReader::new(file), bytes)?
            } else {
                read_first_lines(BufReader::new(file), num_lines)
            };
            return Ok(PipelineData::from_text(result));
        }

        let text = match input {
            PipelineData::Text(s) => s,
            PipelineData::Value(Value::Str(s)) => s.to_string(),
            PipelineData::Value(Value::String(s)) => s.to_string(),
            _ => miette::bail!("head: no file argument and no pipeline input"),
        };
        let result = if let Some(bytes) = num_bytes {
            take_first_bytes_str(&text, bytes)
        } else {
            text.lines().take(num_lines).collect::<Vec<_>>().join("\n")
        };
        Ok(PipelineData::from_text(result))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let num_lines = resolve_count(args, "lines", 10);
        let num_bytes = args.get_option("bytes").and_then(|s| s.parse::<usize>().ok());

        if let Some(path_str) = find_file_arg(args) {
            let path = shell.resolve_path(path_str, false)?;
            let file = File::open(&path)
                .into_diagnostic()
                .map_err(|e| miette::miette!("head: {}: {}", path_str, e))?;
            let result = if let Some(bytes) = num_bytes {
                read_first_bytes(BufReader::new(file), bytes)?
            } else {
                read_first_lines(BufReader::new(file), num_lines)
            };
            return Ok(AtomPipeline::text(result));
        }

        match input {
            AtomPipeline::ExternalStream(es) if num_bytes.is_none() => {
                let kill_handle = es.kill_handle();
                let collected: Vec<String> = es
                    .lines()
                    .take(num_lines)
                    .filter_map(|r| r.ok())
                    .collect();
                ash_core::pipeline::ExternalStream::kill_from_handle(&kill_handle);
                Ok(AtomPipeline::text(collected.join("\n")))
            }
            AtomPipeline::Atom(atom) if num_bytes.is_none() => match atom.value {
                Value::Array(arr) => {
                    let items: Vec<Value> = arr.iter().take(num_lines).cloned().collect();
                    Ok(AtomPipeline::from_atom(Atom::new(
                        Value::Array(Array::from_vec(items)),
                        atom.atom_type,
                    )))
                }
                Value::Str(s) => Ok(AtomPipeline::text(
                    s.lines().take(num_lines).collect::<Vec<_>>().join("\n"),
                )),
                Value::String(s) => Ok(AtomPipeline::text(
                    s.as_str().lines().take(num_lines).collect::<Vec<_>>().join("\n"),
                )),
                other => miette::bail!("head: cannot take lines from {:?}", other),
            },
            other => {
                let text = other.into_text();
                if text.is_empty() {
                    miette::bail!("head: no file argument and no pipeline input");
                }
                let out = if let Some(bytes) = num_bytes {
                    take_first_bytes_str(&text, bytes)
                } else {
                    text.lines().take(num_lines).collect::<Vec<_>>().join("\n")
                };
                Ok(AtomPipeline::text(out))
            }
        }
    }
}

fn resolve_count(args: &ParsedArgs, key: &str, default: usize) -> usize {
    args.get_option(key)
        .and_then(|s| s.parse().ok())
        .or_else(|| {
            args.positionals
                .iter()
                .find_map(|p| p.parse::<usize>().ok())
        })
        .unwrap_or(default)
}

fn find_file_arg(args: &ParsedArgs) -> Option<&str> {
    args.positionals
        .iter()
        .find(|p| p.parse::<usize>().is_err())
        .map(|s| s.as_str())
}

fn read_first_lines<R: BufRead>(reader: R, n: usize) -> String {
    reader
        .lines()
        .take(n)
        .filter_map(|l| l.ok())
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_first_bytes<R: Read>(reader: R, n: usize) -> Result<String> {
    let mut buf = Vec::with_capacity(n.min(64 * 1024));
    reader.take(n as u64).read_to_end(&mut buf).into_diagnostic()?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn take_first_bytes_str(text: &str, n: usize) -> String {
    let end = text.len().min(n);
    String::from_utf8_lossy(&text.as_bytes()[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_head_command_name() {
        let cmd = HeadCommand;
        assert_eq!(cmd.name(), "head");
    }

    #[test]
    fn test_head_signature() {
        let cmd = HeadCommand;
        let sig = cmd.signature();
        assert_eq!(sig.name, "head");
    }

    #[test]
    fn test_head_lines() {
        let content = "line1\nline2\nline3\nline4\nline5";
        let lines: Vec<&str> = content.lines().take(3).collect();
        assert_eq!(lines, vec!["line1", "line2", "line3"]);
    }
}
