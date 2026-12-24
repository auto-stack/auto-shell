use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

pub struct StrContainsCommand;

impl Command for StrContainsCommand {
    fn name(&self) -> &str {
        "str-contains"
    }

    fn signature(&self) -> Signature {
        Signature::new("str-contains", "Check if text contains pattern")
            .required("pattern", "Pattern to search for")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let pattern = args.first().unwrap_or("");
        let text = input
            .try_into_text()
            .ok_or_else(|| miette::miette!("str-contains: input must be text"))?;

        let found = text.contains(pattern);
        Ok(AtomPipeline::from_atom(Atom::new(Value::Bool(found), AtomType::Nothing)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_contains_found() {
        assert!("hello world".contains("world"));
    }

    #[test]
    fn test_contains_not_found() {
        assert!(!"hello world".contains("xyz"));
    }
}
