use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::Result;

pub struct RevCommand;

impl Command for RevCommand {
    fn name(&self) -> &str {
        "rev"
    }

    fn signature(&self) -> Signature {
        Signature::new("rev", "Reverse each line of text")
    }

    fn run_atom(
        &self,
        _args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let text = get_text(input)?;
        let result = reverse_lines(&text);
        Ok(AtomPipeline::from_atom(Atom::new(Value::str(&result), AtomType::Text)))
    }
}

/// Extract text from AtomPipeline
fn get_text(input: AtomPipeline) -> Result<String> {
    match input {
        AtomPipeline::Atom(a) => match a.value {
            Value::Str(s) => Ok(s.to_string()),
            Value::Array(arr) => {
                let lines: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
                Ok(lines.join("\n"))
            }
            _ => miette::bail!("rev: input must be text"),
        },
        AtomPipeline::Stream(s) => {
            let lines: Vec<String> = s.items.iter().map(|a| a.value.as_str().to_string()).collect();
            Ok(lines.join("\n"))
        }
        other => other
            .try_into_text()
            .ok_or_else(|| miette::miette!("rev: input must be text")),
    }
}

/// Reverse each line of text
pub fn reverse_lines(text: &str) -> String {
    text.lines().map(|line| line.chars().rev().collect()).collect::<Vec<String>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reverse_basic() {
        assert_eq!(reverse_lines("hello"), "olleh");
    }

    #[test]
    fn test_reverse_multiline() {
        assert_eq!(reverse_lines("abc\ndef"), "cba\nfed");
    }

    #[test]
    fn test_reverse_palindrome() {
        assert_eq!(reverse_lines("madam"), "madam");
    }

    #[test]
    fn test_reverse_empty() {
        assert_eq!(reverse_lines(""), "");
    }

    #[test]
    fn test_reverse_unicode() {
        assert_eq!(reverse_lines("rust"), "tsur");
    }

    #[test]
    fn test_reverse_spaces() {
        assert_eq!(reverse_lines("hello world"), "dlrow olleh");
    }
}
