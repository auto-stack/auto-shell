//! cat command - Concatenate and display files
//!
//! Reads files (or stdin via pipeline) and outputs their contents,
//! with optional line numbering and blank-line squeezing.

use crate::cmd::{Command, PipelineData, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::shell::Shell;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline};
use auto_val::Value;
use miette::{IntoDiagnostic, Result};

use std::fs::File;
use std::io::{BufRead, BufReader};

pub struct CatCommand;

impl Command for CatCommand {
    fn name(&self) -> &str {
        "cat"
    }

    fn signature(&self) -> Signature {
        Signature::new("cat", "Concatenate files and print on the standard output")
            .optional("file", "Files to concatenate (default: read from pipeline)")
            .flag_with_short("number", 'n', "Number all output lines")
            .flag_with_short("number-nonblank", 'b', "Number non-blank output lines")
            .flag_with_short("squeeze-blank", 's', "Suppress repeated blank lines")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let number = args.has_flag("number");
        let number_nonblank = args.has_flag("number-nonblank");
        let squeeze = args.has_flag("squeeze-blank");

        if !args.positionals.is_empty() {
            let mut out = String::new();
            let mut line_num = 1usize;
            let mut prev_blank = false;
            for arg in &args.positionals {
                let path = shell.resolve_path(arg, false)?;
                let file = File::open(&path)
                    .into_diagnostic()
                    .map_err(|e| miette::miette!("cat: {}: {}", arg, e))?;
                let mut reader = BufReader::new(file);
                let mut line = String::new();
                while reader.read_line(&mut line).into_diagnostic()? > 0 {
                    let has_nl = line.ends_with('\n');
                    let trimmed_line = line.trim_end_matches(['\r', '\n']);
                    if !number && !number_nonblank && !squeeze {
                        out.push_str(trimmed_line);
                        if has_nl || args.positionals.len() > 1 {
                            out.push('\n');
                        }
                    } else {
                        append_cat_line(
                            &mut out,
                            trimmed_line,
                            has_nl,
                            number,
                            number_nonblank,
                            squeeze,
                            &mut line_num,
                            &mut prev_blank,
                        );
                    }
                    line.clear();
                }
            }
            return Ok(PipelineData::from_text(out));
        }

        let content = match input {
            PipelineData::Text(s) => s,
            PipelineData::Value(Value::Str(s)) => s.to_string(),
            PipelineData::Value(Value::String(s)) => s.to_string(),
            PipelineData::Value(_) => {
                miette::bail!("cat: no files given and pipeline input is not text");
            }
        };

        let result = apply_cat_options(&content, number, number_nonblank, squeeze);
        Ok(PipelineData::from_text(result))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let number = args.has_flag("number");
        let number_nonblank = args.has_flag("number-nonblank");
        let squeeze = args.has_flag("squeeze-blank");

        if !args.positionals.is_empty() {
            let pd = self.run(args, PipelineData::empty(), shell)?;
            return Ok(AtomPipeline::from_atom(Atom::text(pd.into_text())));
        }

        match input {
            AtomPipeline::ExternalStream(es) => {
                let mut out = String::new();
                let mut line_num = 1usize;
                let mut prev_blank = false;
                for line in es.lines().filter_map(|r| r.ok()) {
                    if !number && !number_nonblank && !squeeze {
                        out.push_str(&line);
                        out.push('\n');
                    } else {
                        append_cat_line(
                            &mut out,
                            &line,
                            true,
                            number,
                            number_nonblank,
                            squeeze,
                            &mut line_num,
                            &mut prev_blank,
                        );
                    }
                }
                Ok(AtomPipeline::text(out))
            }
            other => {
                let content = other.into_text();
                let result = apply_cat_options(&content, number, number_nonblank, squeeze);
                Ok(AtomPipeline::text(result))
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_cat_line(
    out: &mut String,
    line: &str,
    has_nl: bool,
    number: bool,
    number_nonblank: bool,
    squeeze: bool,
    line_num: &mut usize,
    prev_blank: &mut bool,
) {
    let is_blank = line.trim().is_empty();
    if squeeze && is_blank && *prev_blank {
        return;
    }
    *prev_blank = is_blank;

    if number_nonblank {
        if is_blank {
            out.push('\n');
        } else {
            out.push_str(&format!("{:6}\t{}\n", *line_num, line));
            *line_num += 1;
        }
    } else if number {
        out.push_str(&format!("{:6}\t{}\n", *line_num, line));
        *line_num += 1;
    } else {
        out.push_str(line);
        if has_nl {
            out.push('\n');
        }
    }
}

/// Apply cat options: line numbering and blank-line squeezing.
fn apply_cat_options(content: &str, number: bool, number_nonblank: bool, squeeze: bool) -> String {
    let mut out = String::new();
    let mut line_num = 1;
    let mut prev_blank = false;

    for line in content.lines() {
        let is_blank = line.trim().is_empty();

        // Squeeze blank lines
        if squeeze && is_blank && prev_blank {
            continue;
        }
        prev_blank = is_blank;

        if number_nonblank {
            // -b: number only non-blank lines
            if is_blank {
                out.push('\n');
            } else {
                out.push_str(&format!("{:6}\t{}\n", line_num, line));
                line_num += 1;
            }
        } else if number {
            // -n: number all lines
            out.push_str(&format!("{:6}\t{}\n", line_num, line));
            line_num += 1;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }

    // Remove trailing newline if the original didn't have one
    if !content.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cat_number_all() {
        let content = "hello\n\nworld";
        let result = apply_cat_options(content, true, false, false);
        assert!(result.contains("1\thello"));
        assert!(result.contains("2\t"));
        assert!(result.contains("3\tworld"));
    }

    #[test]
    fn test_cat_number_nonblank() {
        let content = "hello\n\nworld";
        let result = apply_cat_options(content, false, true, false);
        assert!(result.contains("1\thello"));
        assert!(result.contains("2\tworld"));
    }

    #[test]
    fn test_cat_squeeze_blank() {
        let content = "a\n\n\n\nb";
        let result = apply_cat_options(content, false, false, true);
        // Should have at most one blank line between a and b
        let lines: Vec<&str> = result.lines().collect();
        assert!(lines.len() <= 3);
    }

    #[test]
    fn test_cat_plain() {
        let content = "hello\nworld";
        let result = apply_cat_options(content, false, false, false);
        assert_eq!(result, "hello\nworld");
    }

    #[test]
    fn test_cat_command_name() {
        let cmd = CatCommand;
        assert_eq!(cmd.name(), "cat");
    }
}
