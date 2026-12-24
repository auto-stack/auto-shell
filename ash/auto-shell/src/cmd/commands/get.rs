use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;
use ash_core::pipeline::AtomPipeline;
use auto_val::{Value, Array};
use miette::Result;

pub struct GetCommand;

impl Command for GetCommand {
    fn name(&self) -> &str {
        "get"
    }

    fn signature(&self) -> Signature {
        Signature::new("get", "Extract fields from objects in pipeline")
            .required("field", "Field name(s) to extract (can specify multiple)")
    }

    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        // Extract field names from positionals
        if args.positionals.is_empty() {
            miette::bail!("get: requires at least one field name");
        }

        let fields: Vec<String> = args.positionals.clone();

        match input.into_structured_value() {
            Some(Value::Array(arr)) => {
                // Extract fields from array of objects
                let mut result = Array::new();

                for item in arr.iter() {
                    if let Value::Obj(obj) = item {
                        // Extract single field
                        if fields.len() == 1 {
                            let field = &fields[0];
                            if let Some(value) = obj.get(field.as_ref()) {
                                result.push(value.clone());
                            }
                        } else {
                            // Extract multiple fields into a new object
                            let mut new_obj = auto_val::Obj::new();
                            for field in &fields {
                                if let Some(value) = obj.get(field.as_ref()) {
                                    new_obj.set(field.as_ref(), value.clone());
                                }
                            }
                            result.push(Value::Obj(Box::new(new_obj)));
                        }
                    }
                }

                Ok(AtomPipeline::from_value(Value::Array(result)))
            }
            Some(Value::Obj(obj)) => {
                // Extract field from single object
                if fields.len() == 1 {
                    let field = &fields[0];
                    if let Some(value) = obj.get(field.as_ref()) {
                        Ok(AtomPipeline::from_value(value.clone()))
                    } else {
                        Ok(AtomPipeline::from_value(Value::Nil))
                    }
                } else {
                    // Extract multiple fields into a new object
                    let mut new_obj = auto_val::Obj::new();
                    for field in &fields {
                        if let Some(value) = obj.get(field.as_ref()) {
                            new_obj.set(field.as_ref(), value.clone());
                        }
                    }
                    Ok(AtomPipeline::from_value(Value::Obj(Box::new(new_obj))))
                }
            }
            Some(_) => {
                // Non-object input
                miette::bail!("get: input must be an object or array of objects");
            }
            None => {
                miette::bail!("get: cannot extract fields from text input");
            }
        }
    }
}
