use crate::cmd::{Command, PipelineData, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::shell::Shell;
use crate::cmd::ShellContext;
use ash_core::pipeline::closure::{parse_closure, Closure};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Value};
use miette::Result;

pub struct InsertCommand;

impl Command for InsertCommand {
    fn name(&self) -> &str {
        "insert"
    }

    fn signature(&self) -> Signature {
        Signature::new("insert", "Insert a new field in each record (only if not present)")
            .required("field", "Field name to insert")
            .required("value", "Value to set for the field")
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
            miette::bail!("insert: field name is required");
        }

        let new_value = parse_value(raw_value);
        let closure = parse_closure(raw_value);

        match &input {
            PipelineData::Value(Value::Array(arr)) => {
                let result = if let Some(ref cl) = closure {
                    insert_array_closure(arr, field, cl)?
                } else {
                    insert_array(arr, field, &new_value)
                };
                Ok(PipelineData::from_value(Value::Array(result)))
            }
            PipelineData::Value(Value::Obj(obj)) => {
                let mut updated = obj.clone();
                // Only insert if field doesn't exist
                if updated.get(field).is_none() {
                    let val = if let Some(ref cl) = closure {
                        cl.eval_one(&Value::Obj(obj.clone()))?
                    } else {
                        new_value
                    };
                    updated.set(field, val);
                }
                Ok(PipelineData::from_value(Value::Obj(updated)))
            }
            _ => miette::bail!("insert: input must be an object or array of objects"),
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
            miette::bail!("insert: field name is required");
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
            _ => miette::bail!("insert: input must be a record or table"),
        };
        match val {
            Value::Array(arr) => {
                let result = if let Some(ref cl) = closure {
                    insert_array_closure(&arr, field, cl)?
                } else {
                    insert_array(&arr, field, &literal)
                };
                Ok(AtomPipeline::from_atom(Atom::new(Value::Array(result), atom_type)))
            }
            Value::Obj(obj) => {
                let mut updated = obj.clone();
                if updated.get(field).is_none() {
                    let v = if let Some(ref cl) = closure {
                        cl.eval_one(&Value::Obj(obj))?
                    } else {
                        literal
                    };
                    updated.set(field, v);
                }
                Ok(AtomPipeline::from_atom(Atom::new(Value::Obj(updated), AtomType::Record)))
            }
            _ => miette::bail!("insert: input must be an object or array of objects"),
        }
    }
}

fn insert_array_closure(arr: &Array, field: &str, cl: &Closure) -> Result<Array> {
    let mut result = Array::new();
    for val in arr.iter() {
        if let Value::Obj(obj) = val {
            let mut updated = obj.clone();
            if updated.get(field).is_none() {
                updated.set(field, cl.eval_one(val)?);
            }
            result.push(Value::Obj(updated));
        } else {
            result.push(val.clone());
        }
    }
    Ok(result)
}

fn insert_array(arr: &Array, field: &str, new_value: &Value) -> Array {
    let mut result = Array::new();
    for val in arr.iter() {
        if let Value::Obj(obj) = val {
            let mut updated = obj.clone();
            // Only insert if field doesn't exist
            if updated.get(field).is_none() {
                updated.set(field, new_value.clone());
            }
            result.push(Value::Obj(updated));
        } else {
            result.push(val.clone());
        }
    }
    result
}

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
    fn test_insert_new_field() {
        let mut obj = Obj::new();
        obj.set("name", Value::str("alice"));
        let arr = Array::from(vec![Value::Obj(Box::new(obj))]);
        let result = insert_array(&arr, "age", &Value::Int(30));
        for item in result.iter() {
            if let Value::Obj(o) = item {
                assert_eq!(o.get("age"), Some(Value::Int(30)));
            }
        }
    }

    #[test]
    fn test_insert_existing_field_skipped() {
        let mut obj = Obj::new();
        obj.set("name", Value::str("alice"));
        obj.set("age", Value::Int(25));
        let arr = Array::from(vec![Value::Obj(Box::new(obj))]);
        let result = insert_array(&arr, "age", &Value::Int(99));
        for item in result.iter() {
            if let Value::Obj(o) = item {
                // Should keep original value
                assert_eq!(o.get("age"), Some(Value::Int(25)));
            }
        }
    }
}
