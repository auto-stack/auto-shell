//! tail command - Display last lines or bytes of files (streaming ring buffer / Seek, PLAN-091 T-04)

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline};
use auto_val::{Array, Value};
use miette::{IntoDiagnostic, Result};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

pub struct TailCommand;

impl Command for TailCommand {
    fn name(&self) -> &str {
        "tail"
    }

    fn signature(&self) -> Signature {
        Signature::new("tail", "Display the last lines of a file or pipeline")
            .optional("file", "File to read (default: pipeline input)")
            .option_with_short("lines", 'n', "Number of lines to show (default: 10)")
            .option_with_short("bytes", 'c', "Number of bytes to show")
            .flag_with_short("follow", 'f', "Follow file changes (stub)")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let _follow = args.has_flag("follow");
        let num_lines = resolve_count(args, "lines", 10);
        let num_bytes = args.get_option("bytes").and_then(|s| s.parse::<usize>().ok());

        if let Some(path_str) = find_file_arg(args) {
            let path = shell.resolve_path(path_str, false)?;
            let file = File::open(&path)
                .into_diagnostic()
                .map_err(|e| miette::miette!("tail: {}: {}", path_str, e))?;
            let result = if let Some(bytes) = num_bytes {
                read_last_bytes(file, bytes)?
            } else {
                read_last_lines(BufReader::new(file).lines().filter_map(|r| r.ok()), num_lines)
            };
            return Ok(PipelineData::from_text(result));
        }

        let content = match input {
            PipelineData::Text(s) => s,
            PipelineData::Value(Value::Str(s)) => s.to_string(),
            PipelineData::Value(Value::String(s)) => s.to_string(),
            _ => miette::bail!("tail: no file argument and no pipeline input"),
        };

        let result = if let Some(bytes) = num_bytes {
            let total = content.len();
            if bytes >= total {
                content
            } else {
                String::from_utf8_lossy(&content.as_bytes()[total - bytes..]).into_owned()
            }
        } else {
            read_last_lines(content.lines().map(String::from), num_lines)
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
                .map_err(|e| miette::miette!("tail: {}: {}", path_str, e))?;
            let result = if let Some(bytes) = num_bytes {
                read_last_bytes(file, bytes)?
            } else {
                read_last_lines(BufReader::new(file).lines().filter_map(|r| r.ok()), num_lines)
            };
            return Ok(AtomPipeline::text(result));
        }

        match input {
            AtomPipeline::ExternalStream(es) if num_bytes.is_none() => {
                let result = read_last_lines(es.lines().filter_map(|r| r.ok()), num_lines);
                Ok(AtomPipeline::text(result))
            }
            AtomPipeline::Atom(atom) if num_bytes.is_none() => match atom.value {
                Value::Array(arr) => {
                    let skip = arr.len().saturating_sub(num_lines);
                    let items: Vec<Value> = arr.iter().skip(skip).cloned().collect();
                    Ok(AtomPipeline::from_atom(Atom::new(
                        Value::Array(Array::from_vec(items)),
                        atom.atom_type,
                    )))
                }
                Value::Str(s) => Ok(AtomPipeline::text(read_last_lines(
                    s.lines().map(String::from),
                    num_lines,
                ))),
                Value::String(s) => Ok(AtomPipeline::text(read_last_lines(
                    s.as_str().lines().map(String::from),
                    num_lines,
                ))),
                other => miette::bail!("tail: cannot take lines from {:?}", other),
            },
            other => {
                let text = other.into_text();
                if text.is_empty() {
                    miette::bail!("tail: no file argument and no pipeline input");
                }
                let result = if let Some(bytes) = num_bytes {
                    let total = text.len();
                    if bytes >= total {
                        text
                    } else {
                        String::from_utf8_lossy(&text.as_bytes()[total - bytes..]).into_owned()
                    }
                } else {
                    read_last_lines(text.lines().map(String::from), num_lines)
                };
                Ok(AtomPipeline::text(result))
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

fn read_last_lines(lines: impl Iterator<Item = String>, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let mut ring = VecDeque::with_capacity(n);
    for line in lines {
        if ring.len() == n {
            ring.pop_front();
        }
        ring.push_back(line);
    }
    Vec::from(ring).join("\n")
}

fn read_last_bytes(mut file: File, n: usize) -> Result<String> {
    if n == 0 {
        return Ok(String::new());
    }
    let len = file.metadata().into_diagnostic()?.len();
    let offset = len.saturating_sub(n as u64);
    file.seek(SeekFrom::Start(offset)).into_diagnostic()?;
    let mut buf = Vec::with_capacity((len - offset).min(64 * 1024) as usize);
    file.read_to_end(&mut buf).into_diagnostic()?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tail_command_name() {
        let cmd = TailCommand;
        assert_eq!(cmd.name(), "tail");
    }

    #[test]
    fn test_tail_lines() {
        let content = "line1\nline2\nline3\nline4\nline5";
        let result = read_last_lines(content.lines().map(String::from), 3);
        assert_eq!(result, "line3\nline4\nline5");
    }
}
