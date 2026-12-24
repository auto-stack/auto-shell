use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

pub struct StrLengthCommand;

impl Command for StrLengthCommand {
    fn name(&self) -> &str {
        "str-length"
    }

    fn signature(&self) -> Signature {
        Signature::new("str-length", "Get string length (Unicode-aware)")
    }

    fn run_atom(
        &self,
        _args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let text = input
            .try_into_text()
            .ok_or_else(|| miette::miette!("str-length: input must be text"))?;
        let len = text.chars().count() as i32;
        Ok(AtomPipeline::from_atom(Atom::new(Value::Int(len), AtomType::Nothing)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_length_ascii() {
        assert_eq!("hello".chars().count(), 5);
    }

    #[test]
    fn test_length_unicode() {
        assert_eq!("你好世界".chars().count(), 4);
    }

    #[test]
    fn test_length_empty() {
        assert_eq!("".chars().count(), 0);
    }
}
