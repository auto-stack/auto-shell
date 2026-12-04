//! Higher-order pipeline operators: `reduce`, `window`, `chunks`,
//! `skip-while`, `take-while`, `append`, `prepend`, `headers` (PLAN-094 T-01).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::parser::pipe_stages::parse_value_literal;
use ash_core::pipeline::closure::{is_truthy, parse_closure};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;

fn collect_items(input: AtomPipeline) -> Result<Vec<Value>> {
    match input {
        AtomPipeline::Atom(atom) => match atom.value {
            Value::Array(arr) => Ok(arr.iter().cloned().collect()),
            other => Ok(vec![other]),
        },
        AtomPipeline::Stream(mut stream) => Ok(stream
            .collect_remaining()
            .into_iter()
            .map(|a| a.value)
            .collect()),
        AtomPipeline::Text(s) => Ok(s.lines().map(Value::str).collect()),
        AtomPipeline::ExternalStream(es) => Ok(es
            .lines()
            .filter_map(|r| r.ok())
            .map(|l| Value::str(&l))
            .collect()),
        AtomPipeline::Empty => Ok(Vec::new()),
        AtomPipeline::Code { .. } => miette::bail!("cannot iterate code spans"),
    }
}

pub struct ReduceCommand;
impl Command for ReduceCommand {
    fn name(&self) -> &str {
        "reduce"
    }
    fn signature(&self) -> Signature {
        Signature::new("reduce", "Fold list/table items using a two-arg closure")
            .option_with_short("fold", 'f', "Initial accumulator value")
            .required("closure", "Closure { |acc, item| ... }")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let cl_str = args
            .first()
            .ok_or_else(|| miette::miette!("reduce: closure is required"))?;
        let cl = parse_closure(cl_str)
            .ok_or_else(|| miette::miette!("reduce: expected closure '{{ |acc, it| ... }}'"))?;
        let items = collect_items(input)?;
        if items.is_empty() {
            if let Some(init) = args.get_option("fold") {
                return Ok(AtomPipeline::atom(parse_value_literal(init), AtomType::Record));
            }
            return Ok(AtomPipeline::Empty);
        }
        let (mut acc, start_idx) = if let Some(init) = args.get_option("fold") {
            (parse_value_literal(init), 0)
        } else {
            (items[0].clone(), 1)
        };
        for item in &items[start_idx..] {
            acc = cl.eval_two(&acc, item)?;
        }
        let ty = match &acc {
            Value::Array(_) => AtomType::Table,
            Value::Obj(_) => AtomType::Record,
            Value::Str(_) => AtomType::Text,
            _ => AtomType::CountResult,
        };
        Ok(AtomPipeline::from_atom(Atom::new(acc, ty)))
    }
}

pub struct WindowCommand;
impl Command for WindowCommand {
    fn name(&self) -> &str {
        "window"
    }
    fn signature(&self) -> Signature {
        Signature::new("window", "Group items into sliding windows")
            .required("size", "Window size (>= 1)")
            .option("stride", "Step stride between windows (default: 1)")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let size: usize = args
            .first()
            .and_then(|s| s.parse().ok())
            .filter(|&n| n > 0)
            .ok_or_else(|| miette::miette!("window: positive size is required"))?;
        let stride: usize = match args.get_option("stride") {
            Some(s) => s
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| miette::miette!("window: invalid --stride '{}'", s))?,
            None => 1,
        };
        let items = collect_items(input)?;
        let mut windows = Vec::new();
        let mut idx = 0;
        while idx + size <= items.len() {
            windows.push(Value::Array(Array::from_vec(items[idx..idx + size].to_vec())));
            idx += stride;
        }
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(windows)),
            AtomType::Table,
        ))
    }
}

pub struct ChunksCommand;
impl Command for ChunksCommand {
    fn name(&self) -> &str {
        "chunks"
    }
    fn signature(&self) -> Signature {
        Signature::new("chunks", "Split items into non-overlapping chunks")
            .required("size", "Chunk size (>= 1)")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let size: usize = args
            .first()
            .and_then(|s| s.parse().ok())
            .filter(|&n| n > 0)
            .ok_or_else(|| miette::miette!("chunks: positive size is required"))?;
        let items = collect_items(input)?;
        let chunks: Vec<Value> = items
            .chunks(size)
            .map(|c| Value::Array(Array::from_vec(c.to_vec())))
            .collect();
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(chunks)),
            AtomType::Table,
        ))
    }
}

pub struct SkipWhileCommand;
impl Command for SkipWhileCommand {
    fn name(&self) -> &str {
        "skip-while"
    }
    fn signature(&self) -> Signature {
        Signature::new("skip-while", "Skip leading items while predicate closure is true")
            .required("closure", "Predicate closure { |it| ... }")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let cl_str = args
            .first()
            .ok_or_else(|| miette::miette!("skip-while: closure is required"))?;
        let cl = parse_closure(cl_str)
            .ok_or_else(|| miette::miette!("skip-while: expected closure '{{ |it| ... }}'"))?;
        let items = collect_items(input)?;
        let mut skipping = true;
        let mut out = Vec::new();
        for item in items {
            if skipping && is_truthy(&cl.eval_one(&item)?) {
                continue;
            }
            skipping = false;
            out.push(item);
        }
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(out)),
            AtomType::Table,
        ))
    }
}

pub struct TakeWhileCommand;
impl Command for TakeWhileCommand {
    fn name(&self) -> &str {
        "take-while"
    }
    fn signature(&self) -> Signature {
        Signature::new("take-while", "Take leading items while predicate closure is true")
            .required("closure", "Predicate closure { |it| ... }")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let cl_str = args
            .first()
            .ok_or_else(|| miette::miette!("take-while: closure is required"))?;
        let cl = parse_closure(cl_str)
            .ok_or_else(|| miette::miette!("take-while: expected closure '{{ |it| ... }}'"))?;
        let items = collect_items(input)?;
        let mut out = Vec::new();
        for item in items {
            if !is_truthy(&cl.eval_one(&item)?) {
                break;
            }
            out.push(item);
        }
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(out)),
            AtomType::Table,
        ))
    }
}

pub struct AppendCommand;
impl Command for AppendCommand {
    fn name(&self) -> &str {
        "append"
    }
    fn signature(&self) -> Signature {
        Signature::new("append", "Append a value to a list/table")
            .required("value", "Value to append")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let raw = args
            .first()
            .ok_or_else(|| miette::miette!("append: value is required"))?;
        let mut items = collect_items(input)?;
        items.push(parse_value_literal(raw));
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(items)),
            AtomType::Table,
        ))
    }
}

pub struct PrependCommand;
impl Command for PrependCommand {
    fn name(&self) -> &str {
        "prepend"
    }
    fn signature(&self) -> Signature {
        Signature::new("prepend", "Prepend a value to a list/table")
            .required("value", "Value to prepend")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let raw = args
            .first()
            .ok_or_else(|| miette::miette!("prepend: value is required"))?;
        let mut items = Vec::with_capacity(1);
        items.push(parse_value_literal(raw));
        items.extend(collect_items(input)?);
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(items)),
            AtomType::Table,
        ))
    }
}

pub struct HeadersCommand;
impl Command for HeadersCommand {
    fn name(&self) -> &str {
        "headers"
    }
    fn signature(&self) -> Signature {
        Signature::new("headers", "Promote the first row of a table to column headers")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        _args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let items = collect_items(input)?;
        if items.is_empty() {
            return Ok(AtomPipeline::atom(Value::Array(Array::new()), AtomType::Table));
        }
        let header_row = &items[0];
        let plain = |v: &Value| match v {
            Value::Str(s) => s.to_string(),
            other => other.to_string(),
        };
        let headers: Vec<String> = match header_row {
            Value::Array(arr) => arr.iter().map(plain).collect(),
            Value::Obj(obj) => obj.iter().map(|(_, v)| plain(v)).collect(),
            other => vec![plain(other)],
        };
        let mut rows = Vec::new();
        for item in &items[1..] {
            let mut obj = Obj::new();
            match item {
                Value::Array(arr) => {
                    for (idx, h) in headers.iter().enumerate() {
                        let val = arr.get(idx).cloned().unwrap_or(Value::Nil);
                        obj.set(h.as_str(), val);
                    }
                }
                Value::Obj(src) => {
                    for (idx, (_, val)) in src.iter().enumerate() {
                        let fallback = format!("column{}", idx + 1);
                        let key = headers.get(idx).unwrap_or(&fallback);
                        obj.set(key.as_str(), val.clone());
                    }
                }
                other => {
                    if let Some(h) = headers.first() {
                        obj.set(h.as_str(), other.clone());
                    }
                }
            }
            rows.push(Value::Obj(Box::new(obj)));
        }
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(rows)),
            AtomType::Table,
        ))
    }
}
