use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;
use ash_core::pipeline::AtomPipeline;
use auto_val::{Value, Array};
use miette::Result;

pub struct SelectCommand;

impl Command for SelectCommand {
    fn name(&self) -> &str {
        "select"
    }

    fn signature(&self) -> Signature {
        Signature::new("select", "Select specific fields from objects in pipeline")
            .required("fields", "Field name(s) to select (can specify multiple)")
    }

    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        if args.positionals.is_empty() {
            miette::bail!("select: requires at least one field name");
        }

        let fields: Vec<&str> = args.positionals.iter().map(|s| s.as_str()).collect();

        match input.into_structured_value() {
            Some(Value::Array(arr)) => {
                let mut result = Array::new();
                for item in arr.iter() {
                    if let Value::Obj(obj) = item {
                        let mut new_obj = auto_val::Obj::new();
                        for field in &fields {
                            if let Some(value) = obj.get(*field) {
                                new_obj.set(*field, value.clone());
                            }
                        }
                        result.push(Value::Obj(Box::new(new_obj)));
                    }
                }
                Ok(AtomPipeline::from_value(Value::Array(result)))
            }
            Some(Value::Obj(obj)) => {
                let mut new_obj = auto_val::Obj::new();
                for field in &fields {
                    if let Some(value) = obj.get(*field) {
                        new_obj.set(*field, value.clone());
                    }
                }
                Ok(AtomPipeline::from_value(Value::Obj(Box::new(new_obj))))
            }
            Some(_) => {
                miette::bail!("select: input must be an object or array of objects");
            }
            None => {
                miette::bail!("select: cannot select fields from text input");
            }
        }
    }
}
