use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Value, Array};
use miette::Result;

pub struct MathMaxCommand;

impl Command for MathMaxCommand {
    fn name(&self) -> &str {
        "math-max"
    }

    fn signature(&self) -> Signature {
        Signature::new("math-max", "Find maximum value")
            .optional("field", "Field name for array of objects")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let field = args.first();
        match input.into_structured_value() {
            Some(Value::Array(arr)) => {
                let max = find_max(&arr, field)?;
                Ok(AtomPipeline::from_atom(Atom::new(max, AtomType::Nothing)))
            }
            _ => miette::bail!("math-max: input must be an array"),
        }
    }
}

fn find_max(arr: &Array, field: Option<&str>) -> Result<Value> {
    let mut max: Option<f64> = None;

    for val in arr.iter() {
        let num = if let Some(field_name) = field {
            match &val {
                Value::Obj(obj) => obj
                    .get(field_name)
                    .map(|v| value_to_f64(&v))
                    .unwrap_or(f64::NAN),
                _ => f64::NAN,
            }
        } else {
            value_to_f64(&val)
        };

        if num.is_nan() {
            continue;
        }

        max = Some(match max {
            Some(m) => m.max(num),
            None => num,
        });
    }

    match max {
        Some(m) => Ok(f64_to_value(m)),
        None => miette::bail!("math-max: no numeric values found"),
    }
}

fn value_to_f64(val: &Value) -> f64 {
    match val {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        _ => f64::NAN,
    }
}

fn f64_to_value(f: f64) -> Value {
    if f.fract() == 0.0 && f.is_finite() {
        Value::Int(f as i32)
    } else {
        Value::Float(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_val::{Array, Obj};

    #[test]
    fn test_max_integers() {
        let arr = Array::from(vec![Value::Int(3), Value::Int(1), Value::Int(2)]);
        let result = find_max(&arr, None).unwrap();
        assert_eq!(result, Value::Int(3));
    }

    #[test]
    fn test_max_with_field() {
        let mut obj1 = Obj::new();
        obj1.set("score", Value::Int(85));
        let mut obj2 = Obj::new();
        obj2.set("score", Value::Int(92));
        let arr = Array::from(vec![Value::Obj(Box::new(obj1)), Value::Obj(Box::new(obj2))]);
        let result = find_max(&arr, Some("score")).unwrap();
        assert_eq!(result, Value::Int(92));
    }
}
