//! realpath command — print the resolved absolute path
//!
//! Resolves symlinks, `..`, `.` and relative paths to produce the canonical
//! absolute path. Mirrors `realpath(1)` from coreutils.

use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use miette::Result;
use auto_val::Value;

pub struct RealpathCommand;

impl Command for RealpathCommand {
    fn name(&self) -> &str {
        "realpath"
    }

    fn signature(&self) -> Signature {
        Signature::new("realpath", "Print the resolved absolute path")
            .required("path", "Path(s) to resolve")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        if args.positionals.is_empty() {
            miette::bail!("realpath: missing operand");
        }

        let mut results: Vec<String> = Vec::new();
        for arg in &args.positionals {
            let resolved = shell.resolve_path(arg, false)?;
            results.push(resolved.to_string_lossy().into_owned());
        }

        let value = if results.len() == 1 {
            Value::str(&results.into_iter().next().unwrap())
        } else {
            Value::Array(
                results.into_iter().map(Value::str).collect::<Vec<_>>().into(),
            )
        };
        Ok(AtomPipeline::from_atom(Atom::new(value, AtomType::Text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    #[test]
    fn test_realpath_command_name() {
        let cmd = RealpathCommand;
        assert_eq!(cmd.name(), "realpath");
    }

    #[test]
    fn test_realpath_resolves_absolute() {
        let mut shell = Shell::new();
        let args = ParsedArgs {
            positionals: vec![".".to_string()],
            ..Default::default()
        };
        let result = RealpathCommand.run_atom(&args, AtomPipeline::Empty, &mut shell);
        assert!(result.is_ok());
    }
}
