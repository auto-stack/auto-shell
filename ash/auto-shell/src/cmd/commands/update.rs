use crate::cmd::{Command, PipelineData, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::shell::Shell;
use crate::cmd::ShellContext;
use ash_core::pipeline::closure::{parse_closure, Closure};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Value};
use miette::Result;

pub struct UpdateCommand;

impl Command for UpdateCommand {
    fn name(&self) -> &str {
        "update"
    }

    fn signature(&self) -> Signature {
        Signature::new("update", "Update a field in each record")
            .required("field", "Field name to update")
            .required("value", "New value for the field")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        _shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let field = args.first().unwrap_or("");
        let raw_value = args.second().unwrap_or("");

        if field.is_empty() {
            miette::bail!("update: field name is required");
        }

        let new_value = parse_value(raw_value);
        let closure = parse_closure(raw_value);

        match &input {
            PipelineData::Value(Value::Array(arr)) => {
                let result = if let Some(ref cl) = closure {
                    update_array_closure(arr, field, cl)?
                } else {
                    update_array(arr, field, &new_value)
                };
                Ok(PipelineData::from_value(Value::Array(result)))
            }
            PipelineData::Value(Value::Obj(obj)) => {
                let mut updated = obj.clone();
                let val = if let Some(ref cl) = closure {
                    cl.eval_one(&Value::Obj(obj.clone()))?
                } else {
                    new_value
                };
                updated.set(field, val);
                Ok(PipelineData::from_value(Value::Obj(updated)))
            }
            _ => miette::bail!("update: input must be an object or array of objects"),
        }
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let field = args.first().unwrap_or("");
        let raw_value = args.second().unwrap_or("");
        if field.is_empty() {
            miette::bail!("update: field name is required");
        }
        let closure = parse_closure(raw_value);
        let literal = parse_value(raw_value);
        let (val, atom_type) = match input {
            AtomPipeline::Atom(atom) => (atom.value, atom.atom_type),
            AtomPipeline::Stream(mut stream) => {
                let items: Vec<Value> = stream.collect_remaining().into_iter().map(|a| a.value).collect();
                (Value::Array(Array::from_vec(items)), AtomType::Table)
            }
            AtomPipeline::Empty => return Ok(AtomPipeline::Empty),
            _ => miette::bail!("update: input must be a record or table"),
        };
        match val {
            Value::Array(arr) => {
                let result = if let Some(ref cl) = closure {
                    update_array_closure(&arr, field, cl)?
                } else {
                    update_array(&arr, field, &literal)
                };
                Ok(AtomPipeline::from_atom(Atom::new(Value::Array(result), atom_type)))
            }
            Value::Obj(obj) => {
                let mut updated = obj.clone();
                let v = if let Some(ref cl) = closure {
                    cl.eval_one(&Value::Obj(obj))?
                } else {
                    literal
                };
                updated.set(field, v);
                Ok(AtomPipeline::from_atom(Atom::new(Value::Obj(updated), AtomType::Record)))
            }
            _ => miette::bail!("update: input must be an object or array of objects"),
        }
    }
}

fn update_array_closure(arr: &Array, field: &str, cl: &Closure) -> Result<Array> {
    let mut result = Array::new();
    for val in arr.iter() {
        if let Value::Obj(obj) = val {
            let mut updated = obj.clone();
            updated.set(field, cl.eval_one(val)?);
            result.push(Value::Obj(updated));
        } else {
            result.push(val.clone());
        }
    }
    Ok(result)
}

fn update_array(arr: &Array, field: &str, new_value: &Value) -> Array {
    let mut result = Array::new();
    for val in arr.iter() {
        if let Value::Obj(obj) = val {
            let mut updated = obj.clone();
            updated.set(field, new_value.clone());
            result.push(Value::Obj(updated));
        } else {
            result.push(val.clone());
        }
    }
    result
}

/// Parse a raw string value into a typed Value
fn parse_value(s: &str) -> Value {
    if s == "true" {
        Value::Bool(true)
    } else if s == "false" {
        Value::Bool(false)
    } else if s == "null" || s == "nil" {
        Value::Nil
    } else if let Ok(i) = s.parse::<i32>() {
        Value::Int(i)
    } else if let Ok(f) = s.parse::<f64>() {
        Value::Float(f)
    } else {
        Value::str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_val::{Array, Obj};

    #[test]
    fn test_parse_value() {
        assert_eq!(parse_value("42"), Value::Int(42));
        assert_eq!(parse_value("3.14"), Value::Float(3.14));
        assert_eq!(parse_value("true"), Value::Bool(true));
        assert_eq!(parse_value("false"), Value::Bool(false));
        assert_eq!(parse_value("null"), Value::Nil);
        assert!(matches!(parse_value("hello"), Value::Str(_)));
    }

    #[test]
    fn test_update_array() {
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("alice"));
        obj1.set("age", Value::Int(30));
        let mut obj2 = Obj::new();
        obj2.set("name", Value::str("bob"));
        obj2.set("age", Value::Int(25));

        let arr = Array::from(vec![Value::Obj(Box::new(obj1)), Value::Obj(Box::new(obj2))]);
        let result = update_array(&arr, "age", &Value::Int(99));

        let items: Vec<Value> = result.iter().cloned().collect();
        assert_eq!(items.len(), 2);
        for item in &items {
            if let Value::Obj(obj) = item {
                assert_eq!(obj.get("age"), Some(Value::Int(99)));
            }
        }
    }
}
