use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Value, Array};
use miette::Result;

pub struct StrSplitCommand;

impl Command for StrSplitCommand {
    fn name(&self) -> &str {
        "str-split"
    }

    fn signature(&self) -> Signature {
        Signature::new("str-split", "Split text into array")
            .optional("separator", "Separator to split on (default: whitespace)")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let text = input
            .try_into_text()
            .ok_or_else(|| miette::miette!("str-split: input must be text"))?;
        let result = if let Some(sep) = args.first() {
            split_by_sep(&text, sep)
        } else {
            split_whitespace(&text)
        };
        Ok(AtomPipeline::from_atom(Atom::new(Value::Array(result), AtomType::Table)))
    }
}

fn split_by_sep(text: &str, sep: &str) -> Array {
    let parts: Vec<Value> = text.split(sep).map(|s| Value::str(s)).collect();
    Array::from(parts)
}

fn split_whitespace(text: &str) -> Array {
    let parts: Vec<Value> = text.split_whitespace().map(|s| Value::str(s)).collect();
    Array::from(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_by_sep() {
        let arr = split_by_sep("a,b,c", ",");
        let items: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
        assert_eq!(items, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_split_whitespace() {
        let arr = split_whitespace("  hello   world  ");
        let items: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
        assert_eq!(items, vec!["hello", "world"]);
    }

    #[test]
    fn test_split_empty() {
        let arr = split_by_sep("", ",");
        assert_eq!(arr.len(), 1);
    }
}
