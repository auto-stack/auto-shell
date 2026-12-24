use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

pub struct StrJoinCommand;

impl Command for StrJoinCommand {
    fn name(&self) -> &str {
        "str-join"
    }

    fn signature(&self) -> Signature {
        Signature::new("str-join", "Join array elements into string")
            .optional("separator", "Separator between elements (default: \"\")")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sep = args.first().unwrap_or("");
        let arr = match input.into_structured_value() {
            Some(Value::Array(arr)) => arr,
            _ => miette::bail!("str-join: input must be an array"),
        };

        let parts: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
        let result = parts.join(sep);
        Ok(AtomPipeline::from_atom(Atom::new(Value::str(&result), AtomType::Text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_val::Array;

    #[test]
    fn test_join_comma() {
        let arr = Array::from(vec![Value::str("a"), Value::str("b"), Value::str("c")]);
        let parts: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
        assert_eq!(parts.join(","), "a,b,c");
    }

    #[test]
    fn test_join_empty_sep() {
        let arr = Array::from(vec![Value::str("a"), Value::str("b")]);
        let parts: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
        assert_eq!(parts.join(""), "ab");
    }
}
