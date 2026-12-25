//! `env-get` command — dynamic environment/shell variable lookup (Design 044 / PLAN-114).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

pub struct EnvGetCommand;

impl Command for EnvGetCommand {
    fn name(&self) -> &str {
        "env-get"
    }

    fn signature(&self) -> Signature {
        Signature::new("env-get", "Look up an environment or shell variable dynamically")
            .required("name", "Variable name")
            .optional("default", "Fallback value if unset (default: empty string)")
            .flag("has", "Return true/false indicating whether the variable is set")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let name = args
            .first()
            .ok_or_else(|| miette::miette!("env-get: missing variable name"))?;
        let found = shell.get_env_var(name);

        if args.has_flag("has") {
            return Ok(AtomPipeline::from_atom(Atom::new(
                Value::Bool(found.is_some()),
                AtomType::Nothing,
            )));
        }

        let out = found.unwrap_or_else(|| {
            args.get_positional(1)
                .map(String::as_str)
                .unwrap_or("")
                .to_string()
        });
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::str(&out),
            AtomType::Text,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run(shell: &mut Shell, raw: &[&str]) -> Value {
        let sig = EnvGetCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned).unwrap();
        match EnvGetCommand.run_atom(&parsed, AtomPipeline::Empty, shell).unwrap() {
            AtomPipeline::Atom(a) => a.value,
            _ => panic!("expected atom"),
        }
    }

    #[test]
    fn env_get_value_default_and_has() {
        let mut shell = Shell::new();
        let key = "ASH_PLAN114_ENV_GET_TEST";
        assert_eq!(run(&mut shell, &[key, "--has"]), Value::Bool(false));
        assert_eq!(run(&mut shell, &[key]).to_astr().as_str(), "");
        assert_eq!(run(&mut shell, &[key, "fallback"]).to_astr().as_str(), "fallback");

        shell.set_env_var(key, "present-value");
        assert_eq!(run(&mut shell, &[key, "--has"]), Value::Bool(true));
        assert_eq!(run(&mut shell, &[key, "fallback"]).to_astr().as_str(), "present-value");
    }
}
