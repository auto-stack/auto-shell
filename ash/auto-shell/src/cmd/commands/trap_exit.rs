//! `trap-exit` command — register LIFO cleanup commands for script teardown (Design 044 / PLAN-111).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Value};
use miette::Result;

pub struct TrapExitCommand;

impl Command for TrapExitCommand {
    fn name(&self) -> &str {
        "trap-exit"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "trap-exit",
            "Register a cleanup command to run in LIFO order when the current script exits",
        )
        .passthrough_flags()
        .extra_help(
            "USAGE:\n\
             \x20 trap-exit <command...>   Register a cleanup command (runs LIFO on exit)\n\
             \x20 trap-exit --list         List registered exit hooks\n\
             \x20 trap-exit --clear        Clear registered exit hooks for this scope",
        )
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let first = args.positionals.first().map(String::as_str);
        match first {
            Some("--list") | None => {
                let hooks = shell.list_exit_hooks();
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(Array {
                        values: hooks.into_iter().map(|s| Value::str(&s)).collect(),
                    }),
                    AtomType::Nothing,
                )))
            }
            Some("--clear") => {
                shell.clear_exit_hooks();
                Ok(AtomPipeline::atom(Value::str(""), AtomType::Text))
            }
            Some(_) => {
                let cmd_str = args
                    .positionals
                    .iter()
                    .map(|tok| quote_if_needed(tok))
                    .collect::<Vec<_>>()
                    .join(" ");
                let cmd_str = cmd_str.trim().to_string();
                if cmd_str.is_empty() {
                    miette::bail!("trap-exit: cleanup command cannot be empty");
                }
                shell.register_exit_hook(cmd_str)?;
                Ok(AtomPipeline::atom(Value::str(""), AtomType::Text))
            }
        }
    }
}

fn quote_if_needed(tok: &str) -> String {
    if tok.is_empty() || tok.chars().any(|c| c.is_whitespace() || c == '"') {
        let escaped = tok.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        tok.to_string()
    }
}
