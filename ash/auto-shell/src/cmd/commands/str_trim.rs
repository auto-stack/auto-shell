use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

pub struct StrTrimCommand;

impl Command for StrTrimCommand {
    fn name(&self) -> &str {
        "str-trim"
    }

    fn signature(&self) -> Signature {
        Signature::new("str-trim", "Trim whitespace from text")
            .flag_with_short("left", 'l', "Trim only leading whitespace")
            .flag_with_short("right", 'r', "Trim only trailing whitespace")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let text = input
            .try_into_text()
            .ok_or_else(|| miette::miette!("str-trim: input must be text"))?;
        let trim_left = args.has_flag("left");
        let trim_right = args.has_flag("right");

        let result = if trim_left && !trim_right {
            text.trim_start()
        } else if trim_right && !trim_left {
            text.trim_end()
        } else {
            text.trim()
        };

        Ok(AtomPipeline::from_atom(Atom::new(Value::str(result), AtomType::Text)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_trim_both() {
        assert_eq!("  hello  ".trim(), "hello");
    }

    #[test]
    fn test_trim_left() {
        assert_eq!("  hello  ".trim_start(), "hello  ");
    }

    #[test]
    fn test_trim_right() {
        assert_eq!("  hello  ".trim_end(), "  hello");
    }

    #[test]
    fn test_trim_no_whitespace() {
        assert_eq!("hello".trim(), "hello");
    }
}
