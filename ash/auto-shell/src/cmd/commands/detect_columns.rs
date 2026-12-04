//! `detect columns` / `detect-columns` command — parse whitespace/column-aligned text into a Table (PLAN-091 T-02).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;

pub struct DetectCommand {
    pub direct_columns: bool,
}

impl DetectCommand {
    pub fn detect() -> Self {
        Self {
            direct_columns: false,
        }
    }

    pub fn detect_columns() -> Self {
        Self {
            direct_columns: true,
        }
    }
}

impl Command for DetectCommand {
    fn name(&self) -> &str {
        if self.direct_columns {
            "detect-columns"
        } else {
            "detect"
        }
    }

    fn signature(&self) -> Signature {
        let mut sig = Signature::new(
            self.name(),
            "Detect column-aligned text output and convert to a structured table",
        );
        if !self.direct_columns {
            sig = sig.optional("subcommand", "Subcommand (`columns`)");
        }
        sig.option_with_short("skip", 's', "Number of leading lines to skip")
            .flag_with_short("no-headers", 'n', "Treat first row as data and name columns column0, column1, ...")
            .flag_with_short("guess", 'g', "Guess column boundaries heuristically")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        _shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let text = input.into_text();
        let table = run_detect(self.direct_columns, args, &text)?;
        Ok(PipelineData::from_value(Value::Array(table)))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        if input.is_empty() {
            return Ok(AtomPipeline::Empty);
        }
        let text = input.into_text();
        let table = run_detect(self.direct_columns, args, &text)?;
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Array(table),
            AtomType::Table,
        )))
    }
}

fn run_detect(direct_columns: bool, args: &ParsedArgs, text: &str) -> Result<Array> {
    if !direct_columns {
        if let Some(sub) = args.first() {
            if sub != "columns" {
                miette::bail!("detect: unknown subcommand `{sub}` (expected `columns`)");
            }
        }
    }
    let skip: usize = args
        .get_option("skip")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let no_headers = args.has_flag("no-headers");

    let lines: Vec<&str> = text
        .lines()
        .skip(skip)
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
        .collect();

    if lines.is_empty() {
        return Ok(Array::new());
    }

    if no_headers {
        let mut rows = Vec::with_capacity(lines.len());
        for line in lines {
            let cells = split_columns(line);
            let mut obj = Obj::new();
            for (idx, cell) in cells.into_iter().enumerate() {
                obj.set(format!("column{idx}").as_str(), Value::str(&cell));
            }
            rows.push(Value::Obj(Box::new(obj)));
        }
        return Ok(Array::from_vec(rows));
    }

    let headers = split_columns(lines[0]);
    if headers.is_empty() {
        return Ok(Array::new());
    }

    let mut rows = Vec::with_capacity(lines.len().saturating_sub(1));
    for line in &lines[1..] {
        let cells = split_n_columns(line, headers.len());
        let mut obj = Obj::new();
        for (idx, header) in headers.iter().enumerate() {
            let val = cells.get(idx).map(|s| s.as_str()).unwrap_or("");
            obj.set(header.as_str(), Value::str(val));
        }
        rows.push(Value::Obj(Box::new(obj)));
    }
    Ok(Array::from_vec(rows))
}

fn split_columns(line: &str) -> Vec<String> {
    // Prefer 2+ whitespace separation when present (handles column names with single spaces);
    // otherwise fall back to split_whitespace.
    let trimmed = line.trim();
    if trimmed.contains("  ") || trimmed.contains('\t') {
        let mut cols = Vec::new();
        let mut cur = String::new();
        let mut space_run = 0usize;
        for ch in trimmed.chars() {
            if ch == '\t' {
                if !cur.trim().is_empty() {
                    cols.push(cur.trim().to_string());
                    cur.clear();
                }
                space_run = 0;
            } else if ch == ' ' {
                space_run += 1;
                if space_run >= 2 {
                    if !cur.trim().is_empty() {
                        cols.push(cur.trim().to_string());
                        cur.clear();
                    }
                } else {
                    cur.push(ch);
                }
            } else {
                space_run = 0;
                cur.push(ch);
            }
        }
        if !cur.trim().is_empty() {
            cols.push(cur.trim().to_string());
        }
        cols
    } else {
        trimmed.split_whitespace().map(String::from).collect()
    }
}

fn split_n_columns(line: &str, max_cols: usize) -> Vec<String> {
    if max_cols <= 1 {
        return vec![line.trim().to_string()];
    }
    let cols = split_columns(line);
    if cols.len() <= max_cols {
        return cols;
    }
    let mut out = cols[..max_cols - 1].to_vec();
    out.push(cols[max_cols - 1..].join(" "));
    out
}
