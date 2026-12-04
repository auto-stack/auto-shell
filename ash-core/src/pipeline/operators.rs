//! Structured pipeline operators — shell-level DSL for filtering, sorting,
//! selecting, and transforming structured data (Plan 320).
//!
//! These are NOT commands (they don't go through the command registry). The
//! pipeline parser detects DSL stages (`.field op value`, `sort .field`, etc.)
//! and translates them into [`PipelineOp`] variants. The executor calls
//! [`apply`] to transform `Value::Array` between pipe stages.

use auto_val::{Array, Obj, Value};

/// A shell-DSL pipeline operation (non-command pipe stage).
#[derive(Debug, Clone)]
pub enum PipelineOp {
    /// `.field op value` → filter rows where the comparison holds.
    Filter {
        field: String,
        op: CmpOp,
        value: Value,
    },
    /// `.f1 op1 v1 && .f2 op2 v2 && ...` → all conditions must hold.
    FilterAll {
        conditions: Vec<(String, CmpOp, Value)>,
    },
    /// `.f1 op1 v1 || .f2 op2 v2 || ...` → any condition holds.
    FilterAny {
        conditions: Vec<(String, CmpOp, Value)>,
    },
    /// `sort .field [desc]`
    SortBy {
        field: String,
        descending: bool,
    },
    /// `select .f1 .f2 ...` → keep only listed fields per object.
    Select {
        fields: Vec<String>,
    },
    /// `.field` → project to a list of single values.
    Map {
        field: String,
    },
    /// `first N`
    Take(usize),
    /// `last N`
    SkipBack(usize),
    /// `count`
    Count,
    /// `uniq` (deduplicate by string repr).
    Uniq,
    /// `reverse`
    Reverse,
    /// `group-by .field` → Obj keyed by field value, each → Array of items.
    GroupBy { field: String },
    /// `sum .field` → single numeric Value.
    Sum { field: String },
    /// `avg .field` → single Float Value.
    Avg { field: String },
    /// `min .field` → element with the smallest field value.
    Min { field: String },
    /// `max .field` → element with the largest field value.
    Max { field: String },
}

/// Comparison operators for predicates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CmpOp {
    Gt,
    Lt,
    Ge,
    Le,
    Eq,
    Neq,
    Contains,
    StartsWith,
    EndsWith,
    RegexMatch,
    RegexNotMatch,
    In,
    NotIn,
}

/// Aggregate operators for the lazy pipeline's `Aggregate` node (Plan 031).
///
/// Each variant mirrors the eager `PipelineOp` of the same name: `Count`,
/// `Uniq`, `GroupBy`, `Sum`, `Avg`, `Min`, `Max`.
#[derive(Debug, Clone, PartialEq)]
pub enum AggOp {
    Count,
    Uniq,
    GroupBy(String),
    Sum(String),
    Avg(String),
    Min(String),
    Max(String),
}

impl CmpOp {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            ">" => Some(Self::Gt),
            "<" => Some(Self::Lt),
            ">=" => Some(Self::Ge),
            "<=" => Some(Self::Le),
            "==" => Some(Self::Eq),
            "!=" => Some(Self::Neq),
            "=~" => Some(Self::RegexMatch),
            "!~" => Some(Self::RegexNotMatch),
            "in" => Some(Self::In),
            "not-in" => Some(Self::NotIn),
            "contains" => Some(Self::Contains),
            "starts-with" => Some(Self::StartsWith),
            "ends-with" => Some(Self::EndsWith),
            _ => None,
        }
    }
}

/// Join lines back into a string, preserving the original input's trailing
/// newline (bash uniq/sort keep the trailing newline if present).
fn join_lines(lines: Vec<&str>, original: &str) -> String {
    let joined = lines.join("\n");
    if joined.is_empty() {
        return String::new();
    }
    if original.ends_with('\n') {
        format!("{}\n", joined)
    } else {
        joined
    }
}

/// Apply a pipeline operation to a `Value::Array`, returning the transformed value.
pub fn apply(op: &PipelineOp, data: &Value) -> Value {
    // Text-line operators (uniq/sort/reverse) also work on multi-line
    // Value::Str input (e.g. `cat file | uniq`), matching bash semantics.
    // Without this, a Str input hits the non-array passthrough below and
    // the operator is a silent no-op (the uniq-doesn't-dedupe bug).
    if let Value::Str(s) = data {
        return match op {
            PipelineOp::Uniq => {
                let lines: Vec<&str> = s.lines().collect();
                let mut out: Vec<&str> = Vec::new();
                let mut prev: Option<&str> = None;
                for line in &lines {
                    // bash uniq dedupes *adjacent* identical lines
                    if Some(*line) != prev {
                        out.push(*line);
                        prev = Some(*line);
                    }
                }
                Value::str(&join_lines(out, s))
            }
            _ => data.clone(), // other ops fall through to array handling below
        };
    }

    let arr = match data {
        Value::Array(a) => a,
        _ => return data.clone(), // Non-array passthrough (no-op).
    };

    match op {
        PipelineOp::Filter { field, op, value } => {
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|item| {
                    let field_val = get_field(item, field);
                    compare(&field_val, *op, value)
                })
                .cloned()
                .collect();
            Value::Array(Array::from_vec(filtered))
        }
        PipelineOp::FilterAll { conditions } => {
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|item| {
                    conditions.iter().all(|(field, op, value)| {
                        let fv = get_field(item, field);
                        compare(&fv, *op, value)
                    })
                })
                .cloned()
                .collect();
            Value::Array(Array::from_vec(filtered))
        }
        PipelineOp::FilterAny { conditions } => {
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|item| {
                    conditions.iter().any(|(field, op, value)| {
                        let fv = get_field(item, field);
                        compare(&fv, *op, value)
                    })
                })
                .cloned()
                .collect();
            Value::Array(Array::from_vec(filtered))
        }
        PipelineOp::SortBy { field, descending } => {
            let mut items: Vec<Value> = arr.iter().cloned().collect();
            items.sort_by(|a, b| {
                let va = get_field(a, field);
                let vb = get_field(b, field);
                let ord = compare_order(&va, &vb);
                if *descending {
                    ord.reverse()
                } else {
                    ord
                }
            });
            Value::Array(Array::from_vec(items))
        }
        PipelineOp::Select { fields } => {
            let selected: Vec<Value> = arr
                .iter()
                .map(|item| {
                    // Only project objects; non-objects pass through unchanged.
                    if !matches!(item, Value::Obj(_)) {
                        return item.clone();
                    }
                    let mut out = Obj::new();
                    for f in fields {
                        // Nested fields (e.g. ".user.name") keep the leaf value
                        // under the full dotted key so downstream stages can
                        // still reference it. A missing leaf is skipped.
                        let v = get_field(item, f.as_str());
                        if !matches!(v, Value::Nil) {
                            out.set(f.as_str(), v);
                        }
                    }
                    Value::Obj(Box::new(out))
                })
                .collect();
            Value::Array(Array::from_vec(selected))
        }
        PipelineOp::Map { field } => {
            let mapped: Vec<Value> = arr
                .iter()
                .map(|item| get_field(item, field))
                .collect();
            Value::Array(Array::from_vec(mapped))
        }
        PipelineOp::Take(n) => {
            let taken: Vec<Value> = arr.iter().take(*n).cloned().collect();
            Value::Array(Array::from_vec(taken))
        }
        PipelineOp::SkipBack(n) => {
            let len = arr.len();
            let skip = len.saturating_sub(*n);
            let taken: Vec<Value> = arr.iter().skip(skip).cloned().collect();
            Value::Array(Array::from_vec(taken))
        }
        PipelineOp::Count => Value::USize(arr.len()),

        PipelineOp::Uniq => {
            let mut seen = std::collections::HashSet::new();
            let deduped: Vec<Value> = arr
                .iter()
                .filter(|v| seen.insert(v.to_string()))
                .cloned()
                .collect();
            Value::Array(Array::from_vec(deduped))
        }

        PipelineOp::Reverse => {
            let mut items: Vec<Value> = arr.iter().cloned().collect();
            items.reverse();
            Value::Array(Array::from_vec(items))
        }

        PipelineOp::GroupBy { field } => {
            let mut groups: std::collections::HashMap<String, Vec<Value>> =
                std::collections::HashMap::new();
            let mut order: Vec<String> = Vec::new();
            for item in arr.iter() {
                let key = get_field(item, field).to_string();
                if !groups.contains_key(&key) {
                    order.push(key.clone());
                }
                groups.entry(key).or_default().push(item.clone());
            }
            let mut out = Obj::new();
            for key in &order {
                out.set(key.as_str(), Value::Array(Array::from_vec(groups[key].clone())));
            }
            Value::Obj(Box::new(out))
        }

        PipelineOp::Sum { field } => {
            let total: f64 = arr.iter().filter_map(|v| as_f64(&get_field(v, field))).sum();
            Value::Float(total)
        }

        PipelineOp::Avg { field } => {
            let nums: Vec<f64> = arr.iter().filter_map(|v| as_f64(&get_field(v, field))).collect();
            if nums.is_empty() {
                Value::Float(0.0)
            } else {
                Value::Float(nums.iter().sum::<f64>() / nums.len() as f64)
            }
        }

        PipelineOp::Min { field } => {
            arr.iter()
                .min_by(|a, b| compare_order(&get_field(a, field), &get_field(b, field)))
                .cloned()
                .unwrap_or(Value::Nil)
        }

        PipelineOp::Max { field } => {
            arr.iter()
                .max_by(|a, b| compare_order(&get_field(a, field), &get_field(b, field)))
                .cloned()
                .unwrap_or(Value::Nil)
        }
    }
}

/// Get a field value from a Value, supporting dotted nested access.
///
/// `.user.name` splits on `.` and descends through nested `Obj`s. Returns
/// `Value::Nil` as soon as any segment is missing or non-Obj.
///
/// Plan 031 M1.0: promoted to `pub` so the lazy pipeline (`pipeline::lazy`)
/// can reuse the same field-access logic instead of duplicating it.
pub fn get_field(item: &Value, field: &str) -> Value {
    let mut cur = item.clone();
    for part in field.split('.') {
        cur = match cur {
            Value::Obj(obj) => obj.get(part).unwrap_or(Value::Nil),
            _ => return Value::Nil,
        };
    }
    cur
}

/// Compare two Values using a CmpOp. Returns true if the comparison holds.
pub fn compare(a: &Value, op: CmpOp, b: &Value) -> bool {
    match op {
        CmpOp::RegexMatch => {
            return regex::Regex::new(&as_string(b))
                .map(|re| re.is_match(&as_string(a)))
                .unwrap_or(false);
        }
        CmpOp::RegexNotMatch => {
            return regex::Regex::new(&as_string(b))
                .map(|re| !re.is_match(&as_string(a)))
                .unwrap_or(false);
        }
        CmpOp::In => return value_in(a, b),
        CmpOp::NotIn => return !value_in(a, b),
        _ => {}
    }

    // Boolean equality
    if let Value::Bool(ba) = a {
        let bb = match b {
            Value::Bool(bb) => Some(*bb),
            Value::Str(s) => s.as_str().parse::<bool>().ok(),
            Value::String(s) => s.as_str().parse::<bool>().ok(),
            _ => None,
        };
        if let Some(bb) = bb {
            return match op {
                CmpOp::Eq => *ba == bb,
                CmpOp::Neq => *ba != bb,
                _ => false,
            };
        }
    }

    // Numeric comparison (with unit string fallback on RHS).
    let rhs_unit = if as_f64(b).is_none() {
        super::units::parse_unit_value(&as_string(b))
    } else {
        None
    };
    let effective_b = rhs_unit.as_ref().unwrap_or(b);
    if let (Some(na), Some(nb)) = (as_f64(a), as_f64(effective_b)) {
        return match op {
            CmpOp::Gt => na > nb,
            CmpOp::Lt => na < nb,
            CmpOp::Ge => na >= nb,
            CmpOp::Le => na <= nb,
            CmpOp::Eq => (na - nb).abs() < f64::EPSILON,
            CmpOp::Neq => (na - nb).abs() >= f64::EPSILON,
            _ => false,
        };
    }

    // String comparison.
    let sa = as_string(a);
    let sb = as_string(b);
    match op {
        CmpOp::Eq => sa == sb,
        CmpOp::Neq => sa != sb,
        CmpOp::Contains => sa.contains(&sb),
        CmpOp::StartsWith => sa.starts_with(&sb),
        CmpOp::EndsWith => sa.ends_with(&sb),
        _ => false,
    }
}

/// Check whether `needle` is contained in `haystack` (Array or `[a, b]` list or substring).
fn value_in(needle: &Value, haystack: &Value) -> bool {
    match haystack {
        Value::Array(arr) => arr.iter().any(|elem| compare(needle, CmpOp::Eq, elem)),
        Value::Str(s) => str_in(needle, s.as_str()),
        Value::String(s) => str_in(needle, s.as_str()),
        _ => false,
    }
}

fn str_in(needle: &Value, s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        let needle_str = as_string(needle);
        return inner
            .split(',')
            .map(|part| part.trim().trim_matches('"').trim_matches('\''))
            .any(|elem| elem == needle_str);
    }
    s.contains(&as_string(needle))
}

/// Ordering for sort: compare two Values (numeric then string).
pub fn compare_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if let (Some(na), Some(nb)) = (as_f64(a), as_f64(b)) {
        return na.partial_cmp(&nb).unwrap_or(Ordering::Equal);
    }
    as_string(a).cmp(&as_string(b))
}

/// Extract a numeric value from a Value (Int/I64/Float/Uint/USize/etc.).
pub fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::I64(i) => Some(*i as f64),
        Value::Uint(u) => Some(*u as f64),
        Value::USize(u) => Some(*u as f64),
        Value::Float(f) => Some(*f),
        Value::Double(f) => Some(*f),
        Value::Byte(b) => Some(*b as f64),
        Value::I8(i) => Some(*i as f64),
        Value::U8(u) => Some(*u as f64),
        _ => None,
    }
}

/// Extract a string from a Value.
fn as_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::String(s) => s.to_string(),
        _ => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_obj(name: &str, ty: &str, size: i64) -> Value {
        let mut o = Obj::new();
        o.set("name", Value::str(name));
        o.set("type", Value::str(ty));
        o.set("size", Value::I64(size));
        Value::Obj(Box::new(o))
    }

    fn sample_list() -> Value {
        Value::Array(Array::from_vec(vec![
            file_obj("app", "dir", 0),
            file_obj("big.tar", "file", 20_000_000),
            file_obj("small.txt", "file", 500),
            file_obj("docs", "dir", 0),
        ]))
    }

    #[test]
    fn filter_size_gt() {
        let data = sample_list();
        let op = PipelineOp::Filter {
            field: "size".into(),
            op: CmpOp::Gt,
            value: Value::I64(1000),
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 1);
            assert!(a.get(0).unwrap().to_string().contains("big.tar"));
        } else {
            panic!("expected array");
        }
    }

    #[test]
    fn filter_type_eq_string() {
        let data = sample_list();
        let op = PipelineOp::Filter {
            field: "type".into(),
            op: CmpOp::Eq,
            value: Value::str("dir"),
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 2); // app, docs
        }
    }

    #[test]
    fn filter_contains() {
        let data = sample_list();
        let op = PipelineOp::Filter {
            field: "name".into(),
            op: CmpOp::Contains,
            value: Value::str("tar"),
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 1);
        }
    }

    #[test]
    fn sort_by_size_ascending() {
        let data = sample_list();
        let op = PipelineOp::SortBy {
            field: "size".into(),
            descending: false,
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            // Smallest first: 0 (app), 0 (docs), 500, 20000000
            let sizes: Vec<i64> = a.iter().map(|v| {
                if let Value::Obj(o) = v { o.get("size").and_then(|s| if let Value::I64(n) = s { Some(n) } else { None }).unwrap_or(0) } else { 0 }
            }).collect();
            assert_eq!(sizes, vec![0, 0, 500, 20_000_000]);
        }
    }

    #[test]
    fn sort_by_size_descending() {
        let data = sample_list();
        let op = PipelineOp::SortBy {
            field: "size".into(),
            descending: true,
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            let sizes: Vec<i64> = a.iter().map(|v| {
                if let Value::Obj(o) = v { o.get("size").and_then(|s| if let Value::I64(n) = s { Some(n) } else { None }).unwrap_or(0) } else { 0 }
            }).collect();
            assert_eq!(sizes[0], 20_000_000);
        }
    }

    #[test]
    fn select_fields() {
        let data = sample_list();
        let op = PipelineOp::Select {
            fields: vec!["name".into(), "size".into()],
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            if let Value::Obj(o) = a.get(0).unwrap() {
                assert!(o.get("name").is_some());
                assert!(o.get("size").is_some());
                assert!(o.get("type").is_none()); // type was dropped
            }
        }
    }

    #[test]
    fn map_to_field() {
        let data = sample_list();
        let op = PipelineOp::Map { field: "name".into() };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 4);
            // Each element should be the name value. Value::Str.to_string() may
            // add quotes, so check substring containment.
            let names: String = a.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
            assert!(names.contains("app"), "names: {names}");
            assert!(names.contains("big.tar"), "names: {names}");
        }
    }

    #[test]
    fn take_and_skipback() {
        let data = sample_list();
        let take_op = PipelineOp::Take(2);
        let result = apply(&take_op, &data);
        if let Value::Array(a) = &result {
            assert_eq!(a.len(), 2);
        }
        let skip_op = PipelineOp::SkipBack(2);
        let result = apply(&skip_op, &data);
        if let Value::Array(a) = &result {
            assert_eq!(a.len(), 2); // last 2 of 4
        }
    }

    #[test]
    fn count() {
        let data = sample_list();
        let op = PipelineOp::Count;
        let result = apply(&op, &data);
        assert!(matches!(result, Value::USize(4)));
    }

    #[test]
    fn cmp_op_from_str() {
        assert_eq!(CmpOp::from_str(">"), Some(CmpOp::Gt));
        assert_eq!(CmpOp::from_str("=="), Some(CmpOp::Eq));
        assert_eq!(CmpOp::from_str("contains"), Some(CmpOp::Contains));
        assert_eq!(CmpOp::from_str("??"), None);
    }

    #[test]
    fn uniq_deduplicates() {
        let data = Value::Array(Array::from_vec(vec![
            Value::str("a"), Value::str("b"), Value::str("a"), Value::str("c"), Value::str("b"),
        ]));
        let result = apply(&PipelineOp::Uniq, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 3); // a, b, c
        }
    }

    #[test]
    fn reverse_flips_order() {
        let data = Value::Array(Array::from_vec(vec![
            Value::I64(1), Value::I64(2), Value::I64(3),
        ]));
        let result = apply(&PipelineOp::Reverse, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 3);
        }
    }

    #[test]
    fn sum_numeric_field() {
        let data = sample_list();
        let result = apply(&PipelineOp::Sum { field: "size".into() }, &data);
        // 0 + 20000000 + 500 + 0 = 20000500
        if let Value::Float(f) = result {
            assert!((f - 20_000_500.0).abs() < 0.1);
        } else {
            panic!("expected Float, got {:?}", result);
        }
    }

    #[test]
    fn avg_numeric_field() {
        let data = sample_list();
        let result = apply(&PipelineOp::Avg { field: "size".into() }, &data);
        if let Value::Float(f) = result {
            // 20000500 / 4 = 5000125
            assert!((f - 5_000_125.0).abs() < 0.1, "avg = {f}");
        }
    }

    #[test]
    fn min_max_by_field() {
        let data = sample_list();
        let min_result = apply(&PipelineOp::Min { field: "size".into() }, &data);
        assert!(min_result.to_string().contains("app")); // size 0
        let max_result = apply(&PipelineOp::Max { field: "size".into() }, &data);
        assert!(max_result.to_string().contains("big.tar")); // size 20000000
    }

    /// Build an object with a nested {user: {name: .., active: ..}} sub-object.
    fn nested_obj(name: &str, active: bool) -> Value {
        let mut user = Obj::new();
        user.set("name", Value::str(name));
        user.set("active", Value::Bool(active));
        let mut o = Obj::new();
        o.set("user", Value::Obj(Box::new(user)));
        Value::Obj(Box::new(o))
    }

    fn nested_list() -> Value {
        Value::Array(Array::from_vec(vec![
            nested_obj("alice", true),
            nested_obj("bob", false),
            nested_obj("carol", true),
        ]))
    }

    #[test]
    fn filter_nested_field() {
        let data = nested_list();
        let op = PipelineOp::Filter {
            field: "user.name".into(),
            op: CmpOp::Eq,
            value: Value::str("bob"),
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 1);
            assert!(a.get(0).unwrap().to_string().contains("bob"));
        } else {
            panic!("expected Array, got {:?}", result);
        }
    }

    #[test]
    fn filter_nested_field_missing_returns_nil_no_match() {
        // A missing nested segment → Nil → does not equal "x" → filtered out.
        let data = nested_list();
        let op = PipelineOp::Filter {
            field: "user.missing".into(),
            op: CmpOp::Eq,
            value: Value::str("x"),
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 0); // none match a missing field
        }
    }

    #[test]
    fn select_nested_field() {
        let data = nested_list();
        let op = PipelineOp::Select {
            fields: vec!["user.name".into()],
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 3);
            // Each projected object keeps the leaf under the dotted key.
            let first = a.get(0).unwrap().to_string();
            assert!(first.contains("alice"));
        } else {
            panic!("expected Array, got {:?}", result);
        }
    }

    #[test]
    fn filter_any_conditions() {
        // `.user.name == "alice" or .user.active == false`
        // → alice (name) + bob (active=false) = 2 matches.
        let data = nested_list();
        let op = PipelineOp::FilterAny {
            conditions: vec![
                ("user.name".into(), CmpOp::Eq, Value::str("alice")),
                ("user.active".into(), CmpOp::Eq, Value::Bool(false)),
            ],
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 2, "or should match alice+bob");
            let names: String = a.iter().map(|v| v.to_string()).collect();
            assert!(names.contains("alice"));
            assert!(names.contains("bob"));
        } else {
            panic!("expected Array, got {:?}", result);
        }
    }

    #[test]
    fn filter_all_still_works() {
        // Regression: FilterAll (`and`) still intersects conditions.
        // active==true (alice, carol) AND name=="carol" → just carol = 1.
        let data = nested_list();
        let op = PipelineOp::FilterAll {
            conditions: vec![
                ("user.active".into(), CmpOp::Eq, Value::Bool(true)),
                ("user.name".into(), CmpOp::Eq, Value::str("carol")),
            ],
        };
        let result = apply(&op, &data);
        if let Value::Array(a) = result {
            assert_eq!(a.len(), 1);
            assert!(a.get(0).unwrap().to_string().contains("carol"));
        }
    }
}
