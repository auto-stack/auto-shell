//! Nushell-grade structured table & record transformation commands (PLAN-091 T-02):
//! `flatten`, `transpose`, `rename`, `reject`, `compact`, `default`, `upsert`, `join`, `merge`.

use crate::cmd::commands::from_json::parse_json;
use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::parser::pipe_stages::parse_value_literal;
use ash_core::pipeline::{AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::{IntoDiagnostic, Result};
use std::collections::HashMap;

fn strip_dot(s: &str) -> &str {
    s.strip_prefix('.').unwrap_or(s)
}

fn atom_to_value(input: AtomPipeline) -> Option<(Value, AtomType)> {
    match input {
        AtomPipeline::Atom(a) => Some((a.value, a.atom_type)),
        AtomPipeline::Stream(mut s) => {
            let items: Vec<Value> = s.collect_remaining().into_iter().map(|a| a.value).collect();
            Some((Value::Array(Array::from_vec(items)), AtomType::Table))
        }
        AtomPipeline::Text(s) => Some((Value::str(&s), AtomType::Text)),
        AtomPipeline::ExternalStream(es) => Some((
            Value::str(&es.read_all().unwrap_or_default()),
            AtomType::Text,
        )),
        AtomPipeline::Empty => None,
        AtomPipeline::Code { .. } => None,
    }
}

fn run_via_atom(
    cmd: &dyn Command,
    args: &ParsedArgs,
    input: PipelineData,
    shell: &mut dyn ShellContext,
) -> Result<PipelineData> {
    let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
    let atom_out = cmd.run_atom(args, atom_in, shell)?;
    Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
}

fn load_structured_source(arg: &str, shell: &dyn ShellContext) -> Result<Value> {
    let trimmed = arg.trim();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return parse_json(trimmed);
    }
    let path = shell.resolve_path(trimmed, false)?;
    let content = std::fs::read_to_string(&path).into_diagnostic()?;
    parse_json(&content)
}

// ── 1. flatten ─────────────────────────────────────────────────────────────

pub struct FlattenCommand;

impl Command for FlattenCommand {
    fn name(&self) -> &str {
        "flatten"
    }
    fn signature(&self) -> Signature {
        Signature::new("flatten", "Flatten nested arrays or an array column in a table")
            .optional("field", "Optional array field name to expand")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let Some((val, ty)) = atom_to_value(input) else {
            return Ok(AtomPipeline::Empty);
        };
        let field = args.first().map(strip_dot);
        let out = match val {
            Value::Array(arr) => {
                let mut rows = Vec::new();
                for item in arr.iter() {
                    match (field, item) {
                        (Some(f), Value::Obj(obj)) => {
                            if let Some(Value::Array(sub)) = obj.get(f) {
                                for elem in sub.iter() {
                                    let mut cloned = (**obj).clone();
                                    cloned.set(f, elem.clone());
                                    rows.push(Value::Obj(Box::new(cloned)));
                                }
                            } else {
                                rows.push(item.clone());
                            }
                        }
                        (None, Value::Array(sub)) => {
                            for elem in sub.iter() {
                                rows.push(elem.clone());
                            }
                        }
                        (None, Value::Obj(obj)) => {
                            let arr_key = obj
                                .iter()
                                .find(|(_, v)| matches!(v, Value::Array(_)))
                                .map(|(k, _)| k.to_string());
                            if let Some(k) = arr_key {
                                if let Some(Value::Array(sub)) = obj.get(k.as_str()) {
                                    for elem in sub.iter() {
                                        let mut cloned = (**obj).clone();
                                        cloned.set(k.as_str(), elem.clone());
                                        rows.push(Value::Obj(Box::new(cloned)));
                                    }
                                    continue;
                                }
                            }
                            rows.push(item.clone());
                        }
                        _ => rows.push(item.clone()),
                    }
                }
                Value::Array(Array::from_vec(rows))
            }
            other => other,
        };
        Ok(AtomPipeline::atom(out, if ty == AtomType::Nothing { AtomType::Table } else { ty }))
    }
}

// ── 2. transpose ───────────────────────────────────────────────────────────

pub struct TransposeCommand;

impl Command for TransposeCommand {
    fn name(&self) -> &str {
        "transpose"
    }
    fn signature(&self) -> Signature {
        Signature::new("transpose", "Transpose a record or table (swap rows and columns)")
            .optional("key_col", "Name for the key/column-name column (default: column0)")
            .optional("val_col", "Name for the value column on records (default: column1)")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let Some((val, _)) = atom_to_value(input) else {
            return Ok(AtomPipeline::Empty);
        };
        let key_col = args.positional_or(0, "column0");
        let val_col = args.positional_or(1, "column1");

        let rows: Vec<Value> = match val {
            Value::Obj(obj) => obj
                .iter()
                .map(|(k, v)| {
                    let mut row = Obj::new();
                    let ks = k.to_string();
                    row.set(key_col, Value::str(ks.as_str()));
                    row.set(val_col, v.clone());
                    Value::Obj(Box::new(row))
                })
                .collect(),
            Value::Array(arr) => {
                let mut col_names: Vec<String> = Vec::new();
                for item in arr.iter() {
                    if let Value::Obj(obj) = item {
                        for k in obj.key_names() {
                            let ks = k.to_string();
                            if !col_names.contains(&ks) {
                                col_names.push(ks);
                            }
                        }
                    }
                }
                col_names
                    .into_iter()
                    .map(|col| {
                        let mut row = Obj::new();
                        row.set(key_col, Value::str(&col));
                        for (idx, item) in arr.iter().enumerate() {
                            let cell = if let Value::Obj(obj) = item {
                                obj.get(col.as_str()).unwrap_or(Value::Nil)
                            } else {
                                Value::Nil
                            };
                            row.set(format!("column{idx}").as_str(), cell);
                        }
                        Value::Obj(Box::new(row))
                    })
                    .collect()
            }
            other => return Ok(AtomPipeline::atom(other, AtomType::Nothing)),
        };

        Ok(AtomPipeline::atom(Value::Array(Array::from_vec(rows)), AtomType::Table))
    }
}

// ── 3. rename ──────────────────────────────────────────────────────────────

pub struct RenameCommand;

impl Command for RenameCommand {
    fn name(&self) -> &str {
        "rename"
    }
    fn signature(&self) -> Signature {
        Signature::new("rename", "Rename columns/fields in a record or table")
            .required("old", "Existing field name")
            .required("new", "New field name")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        if args.positionals.len() < 2 || args.positionals.len() % 2 != 0 {
            miette::bail!("rename: requires pairs of <old> <new> field names");
        }
        let pairs: Vec<(&str, &str)> = args
            .positionals
            .chunks_exact(2)
            .map(|c| (strip_dot(&c[0]), strip_dot(&c[1])))
            .collect();
        let Some((val, ty)) = atom_to_value(input) else {
            return Ok(AtomPipeline::Empty);
        };
        let rename_obj = |obj: &Obj| -> Value {
            let mut out = Obj::new();
            for (k, v) in obj.iter() {
                let ks = k.to_string();
                let new_k = pairs
                    .iter()
                    .find(|(old, _)| *old == ks.as_str())
                    .map(|(_, new_n)| *new_n)
                    .unwrap_or(ks.as_str());
                out.set(new_k, v.clone());
            }
            Value::Obj(Box::new(out))
        };
        let out = match val {
            Value::Obj(obj) => rename_obj(&obj),
            Value::Array(arr) => Value::Array(Array::from_vec(
                arr.iter()
                    .map(|v| match v {
                        Value::Obj(o) => rename_obj(o),
                        other => other.clone(),
                    })
                    .collect(),
            )),
            other => other,
        };
        Ok(AtomPipeline::atom(out, ty))
    }
}

// ── 4. reject ──────────────────────────────────────────────────────────────

pub struct RejectCommand;

impl Command for RejectCommand {
    fn name(&self) -> &str {
        "reject"
    }
    fn signature(&self) -> Signature {
        Signature::new("reject", "Remove specified columns/fields from a record or table")
            .required("fields", "One or more field names to drop")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        if args.positionals.is_empty() {
            miette::bail!("reject: at least one field name is required");
        }
        let drops: Vec<&str> = args.positionals.iter().map(|s| strip_dot(s)).collect();
        let Some((val, ty)) = atom_to_value(input) else {
            return Ok(AtomPipeline::Empty);
        };
        let reject_obj = |obj: &Obj| -> Value {
            let mut out = obj.clone();
            for f in &drops {
                out.remove(*f);
            }
            Value::Obj(Box::new(out))
        };
        let out = match val {
            Value::Obj(obj) => reject_obj(&obj),
            Value::Array(arr) => Value::Array(Array::from_vec(
                arr.iter()
                    .map(|v| match v {
                        Value::Obj(o) => reject_obj(o),
                        other => other.clone(),
                    })
                    .collect(),
            )),
            other => other,
        };
        Ok(AtomPipeline::atom(out, ty))
    }
}

// ── 5. compact ─────────────────────────────────────────────────────────────

pub struct CompactCommand;

fn is_empty_or_nil(v: &Value) -> bool {
    match v {
        Value::Nil | Value::Void => true,
        Value::Str(s) => s.is_empty(),
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

impl Command for CompactCommand {
    fn name(&self) -> &str {
        "compact"
    }
    fn signature(&self) -> Signature {
        Signature::new("compact", "Filter out nil/empty items or rows with missing/empty fields")
            .optional("fields", "Optional field names to require non-empty")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let Some((val, ty)) = atom_to_value(input) else {
            return Ok(AtomPipeline::Empty);
        };
        let fields: Vec<&str> = args.positionals.iter().map(|s| strip_dot(s)).collect();
        let out = match val {
            Value::Array(arr) => {
                let kept: Vec<Value> = arr
                    .iter()
                    .filter(|item| {
                        if is_empty_or_nil(item) {
                            return false;
                        }
                        if let Value::Obj(obj) = item {
                            if fields.is_empty() {
                                return obj.iter().all(|(_, v)| !is_empty_or_nil(v));
                            }
                            return fields
                                .iter()
                                .all(|f| obj.get(*f).is_some_and(|v| !is_empty_or_nil(&v)));
                        }
                        true
                    })
                    .cloned()
                    .collect();
                Value::Array(Array::from_vec(kept))
            }
            other => other,
        };
        Ok(AtomPipeline::atom(out, ty))
    }
}

// ── 6. default ─────────────────────────────────────────────────────────────

pub struct DefaultCommand;

impl Command for DefaultCommand {
    fn name(&self) -> &str {
        "default"
    }
    fn signature(&self) -> Signature {
        Signature::new("default", "Replace nil/missing values with a default value")
            .required("value", "Default value")
            .optional("field", "Optional field name on records/table rows")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let raw_default = args
            .first()
            .ok_or_else(|| miette::miette!("default: value argument is required"))?;
        let default_val = parse_value_literal(raw_default);
        let field = args.second().map(strip_dot);

        let Some((val, ty)) = atom_to_value(input) else {
            return Ok(AtomPipeline::atom(default_val, AtomType::Nothing));
        };

        let fill_obj = |obj: &Obj| -> Value {
            let mut out = obj.clone();
            if let Some(f) = field {
                let missing = out.get(f).is_none_or(|v| matches!(v, Value::Nil | Value::Void));
                if missing {
                    out.set(f, default_val.clone());
                }
            }
            Value::Obj(Box::new(out))
        };

        let out = match val {
            Value::Nil | Value::Void => default_val,
            Value::Obj(obj) => fill_obj(&obj),
            Value::Array(arr) => Value::Array(Array::from_vec(
                arr.iter()
                    .map(|item| match item {
                        Value::Nil | Value::Void => default_val.clone(),
                        Value::Obj(o) if field.is_some() => fill_obj(o),
                        other => other.clone(),
                    })
                    .collect(),
            )),
            other => other,
        };
        Ok(AtomPipeline::atom(out, ty))
    }
}

// ── 7. upsert ──────────────────────────────────────────────────────────────

pub struct UpsertCommand;

impl Command for UpsertCommand {
    fn name(&self) -> &str {
        "upsert"
    }
    fn signature(&self) -> Signature {
        Signature::new("upsert", "Insert or update a field on a record or every row in a table")
            .required("field", "Field name")
            .required("value", "Value to set")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, _shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let field = args
            .first()
            .map(strip_dot)
            .ok_or_else(|| miette::miette!("upsert: field argument is required"))?;
        let raw_val = args
            .second()
            .ok_or_else(|| miette::miette!("upsert: value argument is required"))?;
        let new_val = parse_value_literal(raw_val);

        let Some((val, ty)) = atom_to_value(input) else {
            let mut obj = Obj::new();
            obj.set(field, new_val);
            return Ok(AtomPipeline::atom(Value::Obj(Box::new(obj)), AtomType::Record));
        };

        let out = match val {
            Value::Obj(obj) => {
                let mut cloned = (*obj).clone();
                cloned.set(field, new_val);
                Value::Obj(Box::new(cloned))
            }
            Value::Array(arr) => Value::Array(Array::from_vec(
                arr.iter()
                    .map(|item| match item {
                        Value::Obj(o) => {
                            let mut cloned = (**o).clone();
                            cloned.set(field, new_val.clone());
                            Value::Obj(Box::new(cloned))
                        }
                        other => other.clone(),
                    })
                    .collect(),
            )),
            other => other,
        };
        Ok(AtomPipeline::atom(out, ty))
    }
}

// ── 8. join ────────────────────────────────────────────────────────────────

pub struct JoinCommand;

impl Command for JoinCommand {
    fn name(&self) -> &str {
        "join"
    }
    fn signature(&self) -> Signature {
        Signature::new("join", "Join pipeline table with another JSON table on a key column")
            .required("right", "Right table JSON file path or inline JSON array")
            .required("left_on", "Left table join column")
            .optional("right_on", "Right table join column (defaults to left_on)")
            .flag_with_short("left", 'l', "Left outer join")
            .flag_with_short("right", 'r', "Right outer join")
            .flag_with_short("outer", 'o', "Full outer join")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let right_src = args
            .first()
            .ok_or_else(|| miette::miette!("join: right table argument is required"))?;
        let left_on = strip_dot(
            args.second()
                .ok_or_else(|| miette::miette!("join: left_on column is required"))?,
        );
        let right_on = args.get_positional(2).map(|s| strip_dot(s)).unwrap_or(left_on);
        let outer = args.has_flag("outer");
        let keep_left = outer || args.has_flag("left");
        let keep_right = outer || args.has_flag("right");

        let right_val = load_structured_source(right_src, shell)?;
        let right_rows: Vec<Obj> = match right_val {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|v| match v {
                    Value::Obj(o) => Some((**o).clone()),
                    _ => None,
                })
                .collect(),
            _ => miette::bail!("join: right source must be a JSON array of objects"),
        };

        let Some((left_val, _)) = atom_to_value(input) else {
            return Ok(AtomPipeline::Empty);
        };
        let left_rows: Vec<Obj> = match left_val {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|v| match v {
                    Value::Obj(o) => Some((**o).clone()),
                    _ => None,
                })
                .collect(),
            _ => miette::bail!("join: left pipeline input must be a table"),
        };

        let mut index: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, r) in right_rows.iter().enumerate() {
            if let Some(k) = r.get(right_on) {
                index.entry(key_str(&k)).or_default().push(idx);
            }
        }

        let mut right_matched = vec![false; right_rows.len()];
        let mut out_rows: Vec<Value> = Vec::new();

        for l in &left_rows {
            let lkey = l.get(left_on).map(|k| key_str(&k));
            let matches = lkey.as_deref().and_then(|k| index.get(k));
            if let Some(r_indices) = matches {
                for &r_idx in r_indices {
                    right_matched[r_idx] = true;
                    out_rows.push(Value::Obj(Box::new(combine_rows(l, &right_rows[r_idx], right_on))));
                }
            } else if keep_left {
                out_rows.push(Value::Obj(Box::new(l.clone())));
            }
        }

        if keep_right {
            for (idx, r) in right_rows.iter().enumerate() {
                if !right_matched[idx] {
                    let mut row = r.clone();
                    if left_on != right_on {
                        if let Some(v) = r.get(right_on) {
                            row.set(left_on, v);
                        }
                    }
                    out_rows.push(Value::Obj(Box::new(row)));
                }
            }
        }

        Ok(AtomPipeline::atom(Value::Array(Array::from_vec(out_rows)), AtomType::Table))
    }
}

fn key_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::String(s) => s.to_string(),
        other => other.to_string(),
    }
}

fn combine_rows(left: &Obj, right: &Obj, right_on: &str) -> Obj {
    let mut out = left.clone();
    for (k, v) in right.iter() {
        let ks = k.to_string();
        if ks.as_str() == right_on && out.has(ks.as_str()) {
            continue;
        }
        if out.has(ks.as_str()) {
            out.set(format!("{}_right", ks).as_str(), v.clone());
        } else {
            out.set(ks.as_str(), v.clone());
        }
    }
    out
}

// ── 9. merge ───────────────────────────────────────────────────────────────

pub struct MergeCommand;

impl Command for MergeCommand {
    fn name(&self) -> &str {
        "merge"
    }
    fn signature(&self) -> Signature {
        Signature::new("merge", "Merge a record or table with another JSON record/table")
            .required("right", "Right JSON file path or inline JSON value")
    }
    fn run(&self, args: &ParsedArgs, input: PipelineData, shell: &mut dyn ShellContext) -> Result<PipelineData> {
        run_via_atom(self, args, input, shell)
    }
    fn run_atom(&self, args: &ParsedArgs, input: AtomPipeline, shell: &mut dyn ShellContext) -> Result<AtomPipeline> {
        let right_src = args
            .first()
            .ok_or_else(|| miette::miette!("merge: right source argument is required"))?;
        let right_val = load_structured_source(right_src, shell)?;

        let Some((left_val, ty)) = atom_to_value(input) else {
            return Ok(AtomPipeline::atom(right_val, AtomType::Table));
        };

        let merged = match (left_val, right_val) {
            (Value::Obj(mut lo), Value::Obj(ro)) => {
                lo.merge(&ro);
                Value::Obj(lo)
            }
            (Value::Array(la), Value::Array(ra)) => {
                let len = la.len().max(ra.len());
                let mut rows = Vec::with_capacity(len);
                for i in 0..len {
                    match (la.get(i), ra.get(i)) {
                        (Some(Value::Obj(lo)), Some(Value::Obj(ro))) => {
                            let mut cloned = (**lo).clone();
                            cloned.merge(ro);
                            rows.push(Value::Obj(Box::new(cloned)));
                        }
                        (Some(lv), None) => rows.push(lv.clone()),
                        (None, Some(rv)) => rows.push(rv.clone()),
                        (_, Some(rv)) => rows.push(rv.clone()),
                        (None, None) => {}
                    }
                }
                Value::Array(Array::from_vec(rows))
            }
            (_, right) => right,
        };
        Ok(AtomPipeline::atom(merged, ty))
    }
}
