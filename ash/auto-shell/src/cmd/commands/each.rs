//! `each` command — extract a field or interpolate a template for each item (PLAN-091 T-02).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::closure::parse_closure;
use ash_core::pipeline::operators::get_field;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Value};
use miette::Result;

pub struct EachCommand;

impl Command for EachCommand {
    fn name(&self) -> &str {
        "each"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "each",
            "Extract a field or apply a {field}/{it} template to each element",
        )
        .required("expr", "Field name (.name / name) or template (\"{name}: {size}\")")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        _shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let expr = args.first().unwrap_or("");
        if expr.is_empty() {
            miette::bail!("each: field or template expression is required");
        }

        match &input {
            PipelineData::Value(Value::Array(arr)) => {
                let result = apply_each_array(arr, expr)?;
                Ok(PipelineData::from_value(Value::Array(result)))
            }
            _ => miette::bail!("each: input must be an array"),
        }
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let expr = args.first().unwrap_or("");
        if expr.is_empty() {
            miette::bail!("each: field or template expression is required");
        }

        let arr = match input {
            AtomPipeline::Atom(atom) => match atom.value {
                Value::Array(arr) => arr,
                other => Array::from_vec(vec![other]),
            },
            AtomPipeline::Stream(mut stream) => {
                let items: Vec<Value> = stream
                    .collect_remaining()
                    .into_iter()
                    .map(|a| a.value)
                    .collect();
                Array::from_vec(items)
            }
            AtomPipeline::Text(s) => {
                let items: Vec<Value> = s.lines().map(Value::str).collect();
                Array::from_vec(items)
            }
            AtomPipeline::ExternalStream(es) => {
                let items: Vec<Value> = es
                    .lines()
                    .filter_map(|r| r.ok())
                    .map(|l| Value::str(&l))
                    .collect();
                Array::from_vec(items)
            }
            AtomPipeline::Empty => return Ok(AtomPipeline::Empty),
            AtomPipeline::Code { .. } => miette::bail!("each: cannot iterate code spans"),
        };

        let result = apply_each_array(&arr, expr)?;
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Array(result),
            AtomType::Table,
        )))
    }
}

pub(crate) fn apply_each_array(arr: &Array, expr: &str) -> Result<Array> {
    if let Some(cl) = parse_closure(expr) {
        let mut items = Vec::with_capacity(arr.len());
        for item in arr.iter() {
            items.push(cl.eval_one(item)?);
        }
        return Ok(Array::from_vec(items));
    }
    if expr.contains('{') && expr.contains('}') {
        let items: Vec<Value> = arr
            .iter()
            .map(|item| Value::str(&render_item_template(expr, item)))
            .collect();
        Ok(Array::from_vec(items))
    } else {
        let field = expr.strip_prefix('.').unwrap_or(expr);
        Ok(extract_field(arr, field))
    }
}

pub(crate) fn render_item_template(template: &str, item: &Value) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            let mut key = String::new();
            let mut closed = false;
            for kc in chars.by_ref() {
                if kc == '}' {
                    closed = true;
                    break;
                }
                key.push(kc);
            }
            if !closed {
                out.push('{');
                out.push_str(&key);
                break;
            }
            let key_trimmed = key.trim();
            if key_trimmed == "it" || key_trimmed.is_empty() {
                out.push_str(&value_to_plain_str(item));
            } else {
                let field = key_trimmed.strip_prefix('.').unwrap_or(key_trimmed);
                let val = get_field(item, field);
                if !matches!(val, Value::Nil) {
                    out.push_str(&value_to_plain_str(&val));
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn value_to_plain_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::String(s) => s.to_string(),
        Value::Nil => String::new(),
        other => other.to_string(),
    }
}

fn extract_field(arr: &Array, field: &str) -> Array {
    let mut result = Array::new();
    for val in arr.iter() {
        let extracted = get_field(val, field);
        if !matches!(extracted, Value::Nil) {
            result.push(extracted);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_val::{Array, Obj};

    #[test]
    fn test_extract_field() {
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("alice"));
        obj1.set("age", Value::Int(30));
        let mut obj2 = Obj::new();
        obj2.set("name", Value::str("bob"));
        obj2.set("age", Value::Int(25));

        let arr = Array::from(vec![Value::Obj(Box::new(obj1)), Value::Obj(Box::new(obj2))]);
        let result = extract_field(&arr, "name");

        let names: Vec<String> = result.iter().map(|v| v.as_str().to_string()).collect();
        assert_eq!(names, vec!["alice", "bob"]);
    }

    #[test]
    fn test_extract_missing_field() {
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("alice"));
        let mut obj2 = Obj::new();
        obj2.set("age", Value::Int(25));

        let arr = Array::from(vec![Value::Obj(Box::new(obj1)), Value::Obj(Box::new(obj2))]);
        let result = extract_field(&arr, "name");

        assert_eq!(result.len(), 1);
    }

    #[test]
    fn test_template_rendering() {
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("app.rs"));
        obj1.set("size", Value::Int(128));
        let rendered = render_item_template("{name}: {size}", &Value::Obj(Box::new(obj1)));
        assert_eq!(rendered, "app.rs: 128");
    }
}
