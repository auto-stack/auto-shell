//! `par-each` command — parallel `each` over array/table items using rayon (PLAN-091 T-02).

use crate::cmd::commands::each::render_item_template;
use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::cmd::external::execute_external_complete_with_env;
use ash_core::pipeline::closure::parse_closure;
use ash_core::pipeline::operators::get_field;
use ash_core::pipeline::{AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;
use rayon::prelude::*;

pub struct ParEachCommand;

impl Command for ParEachCommand {
    fn name(&self) -> &str {
        "par-each"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "par-each",
            "Parallel transform/extract/execute across each element using rayon",
        )
        .required("expr", "Field name (.name / name) or template (\"{name}: {size}\")")
        .flag_with_short(
            "exec",
            'x',
            "Execute each rendered string as an external command in parallel",
        )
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
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let expr = args
            .first()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| miette::miette!("par-each: expression is required"))?;
        let exec_mode = args.has_flag("exec");

        let items: Vec<Value> = match input {
            AtomPipeline::Atom(atom) => match atom.value {
                Value::Array(arr) => arr.iter().cloned().collect(),
                other => vec![other],
            },
            AtomPipeline::Stream(mut stream) => stream
                .collect_remaining()
                .into_iter()
                .map(|a| a.value)
                .collect(),
            AtomPipeline::Text(s) => s.lines().map(Value::str).collect(),
            AtomPipeline::ExternalStream(es) => {
                es.lines().filter_map(|r| r.ok()).map(|l| Value::str(&l)).collect()
            }
            AtomPipeline::Empty => return Ok(AtomPipeline::Empty),
            AtomPipeline::Code { .. } => miette::bail!("par-each: cannot iterate code spans"),
        };

        let cwd = shell.pwd();
        let proc_env = shell.process_env();
        let closure = if !exec_mode { parse_closure(expr) } else { None };
        let is_template = closure.is_none() && expr.contains('{') && expr.contains('}');
        let field = expr.strip_prefix('.').unwrap_or(expr);

        let results: Vec<Value> = if let Some(ref cl) = closure {
            items
                .par_iter()
                .map(|item| cl.eval_one(item))
                .collect::<Result<Vec<Value>>>()?
        } else {
            items
                .par_iter()
                .filter_map(|item| {
                    if exec_mode {
                        let cmd_str = if is_template {
                            render_item_template(expr, item)
                        } else {
                            let v = get_field(item, field);
                            if matches!(v, Value::Nil) {
                                item.to_string()
                            } else {
                                v.to_string()
                            }
                        };
                        let (stdout, stderr, exit_code) =
                            match execute_external_complete_with_env(&cmd_str, &cwd, &proc_env) {
                                Ok(res) => res,
                                Err(e) => (String::new(), format!("{e}"), 1),
                            };
                        let mut obj = Obj::new();
                        obj.set("command", Value::str(&cmd_str));
                        obj.set("stdout", Value::str(&stdout));
                        obj.set("stderr", Value::str(&stderr));
                        obj.set("exit_code", Value::I64(exit_code as i64));
                        Some(Value::Obj(Box::new(obj)))
                    } else if is_template {
                        Some(Value::str(&render_item_template(expr, item)))
                    } else {
                        let v = get_field(item, field);
                        if matches!(v, Value::Nil) {
                            None
                        } else {
                            Some(v)
                        }
                    }
                })
                .collect()
        };

        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(results)),
            AtomType::Table,
        ))
    }
}
