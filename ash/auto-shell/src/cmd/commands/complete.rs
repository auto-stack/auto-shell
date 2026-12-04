//! `complete` command — run a command and return `{stdout, stderr, exit_code}` record (PLAN-091 T-02).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::cmd::external::execute_external_complete_with_env;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Obj, Value};
use miette::Result;

pub struct CompleteCommand;

impl Command for CompleteCommand {
    fn name(&self) -> &str {
        "complete"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "complete",
            "Execute a command and return a {stdout, stderr, exit_code} record",
        )
        .optional("command", "Command and arguments to execute")
        .passthrough_flags()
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
        let (stdout, stderr, exit_code) = if args.positionals.is_empty() {
            (input.into_text(), String::new(), 0)
        } else {
            let cmd_line = args
                .positionals
                .iter()
                .map(|a| {
                    if a.is_empty() || a.contains(' ') || a.contains('\t') {
                        format!("\"{}\"", a.replace('"', "\\\""))
                    } else {
                        a.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");

            match execute_external_complete_with_env(&cmd_line, &shell.pwd(), &shell.process_env()) {
                Ok(res) => res,
                Err(e) => {
                    // Fall back to shell execution for builtins/auto commands
                    match shell.execute(&cmd_line) {
                        Ok(out) => (out.unwrap_or_default(), String::new(), 0),
                        Err(se) => (String::new(), format!("{e}; {se}"), 1),
                    }
                }
            }
        };

        let mut rec = Obj::new();
        rec.set("stdout", Value::str(&stdout));
        rec.set("stderr", Value::str(&stderr));
        rec.set("exit_code", Value::I64(exit_code as i64));
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Obj(Box::new(rec)),
            AtomType::Record,
        )))
    }
}
