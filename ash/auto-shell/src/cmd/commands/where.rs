//! `where` command — Nushell-grade structured predicate filter (PLAN-091 T-02).
//!
//! Supports:
//! - Leading-dot or bare nested field paths (`size`, `.size`, `meta.size`, `.meta.size`)
//! - Numeric (`Int`, `I64`, `Float`, `Double`, `Uint`, `USize`), `Bool`, `Str`,
//!   first-class `Filesize`/`Duration` units (`10kb`, `10mb`, `5sec`), list `[a, b]`
//! - Operators: `==`, `!=`, `<`, `>`, `<=`, `>=`, `=~`, `!~`, `in`, `not-in`,
//!   `contains`, `starts-with`, `ends-with`
//! - Compound `and` / `or` conditions

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::parser::pipe_stages::parse_value_literal;
use ash_core::pipeline::closure::{is_truthy, parse_closure, Closure};
use ash_core::pipeline::operators::{compare, get_field, CmpOp};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Value};
use miette::Result;

pub struct WhereCommand;

impl Command for WhereCommand {
    fn name(&self) -> &str {
        "where"
    }

    fn signature(&self) -> Signature {
        Signature::new("where", "Filter objects in pipeline based on condition")
            .required("field", "Field name or path to compare (e.g. .size or meta.size)")
            .required(
                "operator",
                "Operator (==, !=, <, >, <=, >=, =~, !~, in, not-in, contains, starts-with, ends-with)",
            )
            .required("value", "Value, unit literal, regex, or [list] to compare against")
            .passthrough_flags()
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        _shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        if args.positionals.len() == 1 {
            if let Some(cl) = parse_closure(&args.positionals[0]) {
                let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
                let atom_out = run_closure_filter(atom_in, &cl)?;
                return Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out));
            }
        }
        let pred = parse_where_predicate(&args.positionals)?;
        match input {
            PipelineData::Value(Value::Array(arr)) => {
                let filtered = filter_array(&arr, &pred);
                Ok(PipelineData::from_value(Value::Array(filtered)))
            }
            PipelineData::Value(_) => {
                miette::bail!("where: input must be an array of objects");
            }
            PipelineData::Text(_) => {
                miette::bail!("where: cannot filter text input");
            }
        }
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let pred = if args.positionals.len() == 1 {
            if let Some(cl) = parse_closure(&args.positionals[0]) {
                return run_closure_filter(input, &cl);
            }
            parse_where_predicate(&args.positionals)?
        } else {
            parse_where_predicate(&args.positionals)?
        };
        match input {
            AtomPipeline::Atom(atom) => {
                let atom_type = atom.atom_type;
                match atom.value {
                    Value::Array(arr) => {
                        let filtered = filter_array(&arr, &pred);
                        Ok(AtomPipeline::from_atom(Atom::new(
                            Value::Array(filtered),
                            atom_type,
                        )))
                    }
                    _ => miette::bail!("where: input must be an array of objects"),
                }
            }
            AtomPipeline::Stream(mut stream) => {
                let items: Vec<Value> = stream
                    .collect_remaining()
                    .into_iter()
                    .map(|a| a.value)
                    .collect();
                let arr = Array::from_vec(items);
                let filtered = filter_array(&arr, &pred);
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(filtered),
                    AtomType::Table,
                )))
            }
            AtomPipeline::Text(_) | AtomPipeline::ExternalStream(_) | AtomPipeline::Code { .. } => {
                miette::bail!("where: cannot filter text input")
            }
            AtomPipeline::Empty => Ok(AtomPipeline::Empty),
        }
    }
}

fn run_closure_filter(input: AtomPipeline, cl: &Closure) -> Result<AtomPipeline> {
    match input {
        AtomPipeline::Atom(atom) => {
            let atom_type = atom.atom_type;
            match atom.value {
                Value::Array(arr) => {
                    let mut out = Vec::new();
                    for item in arr.iter() {
                        if is_truthy(&cl.eval_one(item)?) {
                            out.push(item.clone());
                        }
                    }
                    Ok(AtomPipeline::from_atom(Atom::new(
                        Value::Array(Array::from_vec(out)),
                        atom_type,
                    )))
                }
                _ => miette::bail!("where: input must be an array of objects"),
            }
        }
        AtomPipeline::Stream(mut stream) => {
            let mut out = Vec::new();
            for atom in stream.collect_remaining() {
                if is_truthy(&cl.eval_one(&atom.value)?) {
                    out.push(atom.value);
                }
            }
            Ok(AtomPipeline::from_atom(Atom::new(
                Value::Array(Array::from_vec(out)),
                AtomType::Table,
            )))
        }
        AtomPipeline::Empty => Ok(AtomPipeline::Empty),
        _ => miette::bail!("where: input must be a table or stream"),
    }
}

enum WherePred {
    Single(String, CmpOp, Value),
    And(Vec<(String, CmpOp, Value)>),
    Or(Vec<(String, CmpOp, Value)>),
}

impl WherePred {
    fn matches(&self, item: &Value) -> bool {
        match self {
            WherePred::Single(f, op, v) => compare(&get_field(item, f), *op, v),
            WherePred::And(conds) => conds
                .iter()
                .all(|(f, op, v)| compare(&get_field(item, f), *op, v)),
            WherePred::Or(conds) => conds
                .iter()
                .any(|(f, op, v)| compare(&get_field(item, f), *op, v)),
        }
    }
}

fn filter_array(arr: &Array, pred: &WherePred) -> Array {
    let items: Vec<Value> = arr.iter().filter(|item| pred.matches(item)).cloned().collect();
    Array::from_vec(items)
}

fn parse_where_predicate(tokens: &[String]) -> Result<WherePred> {
    if tokens.len() < 3 {
        miette::bail!("where: requires field, operator, and value arguments");
    }

    // Split on top-level `and` / `or` keywords
    let mut clauses: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut is_and = false;
    let mut is_or = false;

    for tok in tokens {
        if tok == "and" && current.len() >= 3 {
            if is_or {
                miette::bail!("where: cannot mix `and` and `or` in a single expression");
            }
            is_and = true;
            clauses.push(std::mem::take(&mut current));
        } else if tok == "or" && current.len() >= 3 {
            if is_and {
                miette::bail!("where: cannot mix `and` and `or` in a single expression");
            }
            is_or = true;
            clauses.push(std::mem::take(&mut current));
        } else {
            current.push(tok.clone());
        }
    }
    if !current.is_empty() {
        clauses.push(current);
    }

    let mut parsed = Vec::with_capacity(clauses.len());
    for clause in clauses {
        if clause.len() < 3 {
            miette::bail!("where: incomplete condition `{}`", clause.join(" "));
        }
        let field = clause[0].strip_prefix('.').unwrap_or(&clause[0]).to_string();
        let op = CmpOp::from_str(&clause[1])
            .ok_or_else(|| miette::miette!("where: unsupported operator `{}`", clause[1]))?;
        let raw_val = clause[2..].join(" ");
        let val = parse_value_literal(&raw_val);
        parsed.push((field, op, val));
    }

    if parsed.len() == 1 {
        let (f, o, v) = parsed.pop().unwrap();
        Ok(WherePred::Single(f, o, v))
    } else if is_or {
        Ok(WherePred::Or(parsed))
    } else {
        Ok(WherePred::And(parsed))
    }
}
