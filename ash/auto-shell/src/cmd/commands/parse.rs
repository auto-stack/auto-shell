//! `parse` command — parse structured fields from text lines using template or regex (PLAN-091 T-02).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;
use regex::Regex;

pub struct ParseCommand;

impl Command for ParseCommand {
    fn name(&self) -> &str {
        "parse"
    }

    fn signature(&self) -> Signature {
        Signature::new("parse", "Parse lines of text into a structured table")
            .required(
                "pattern",
                "Template with {field} placeholders or regex with (?P<field>...) when -r is set",
            )
            .flag_with_short(
                "regex",
                'r',
                "Treat pattern as a regular expression instead of a {field} template",
            )
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        _shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let pattern = args
            .first()
            .ok_or_else(|| miette::miette!("parse: pattern argument is required"))?;
        let is_regex = args.has_flag("regex");
        let regex = compile_parse_regex(pattern, is_regex)?;
        let lines = pipeline_data_to_lines(input);
        let rows = parse_lines(&lines, &regex);
        Ok(PipelineData::from_value(Value::Array(Array::from_vec(rows))))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let pattern = args
            .first()
            .ok_or_else(|| miette::miette!("parse: pattern argument is required"))?;
        let is_regex = args.has_flag("regex");
        let regex = compile_parse_regex(pattern, is_regex)?;

        let lines: Vec<String> = match input {
            AtomPipeline::Text(s) => s.lines().map(String::from).collect(),
            AtomPipeline::ExternalStream(es) => es.lines().filter_map(|r| r.ok()).collect(),
            AtomPipeline::Atom(atom) => match atom.value {
                Value::Str(s) => s.lines().map(String::from).collect(),
                Value::String(s) => s.as_str().lines().map(String::from).collect(),
                Value::Array(arr) => arr.iter().map(plain_str).collect(),
                other => vec![plain_str(&other)],
            },
            AtomPipeline::Stream(mut stream) => stream
                .collect_remaining()
                .into_iter()
                .map(|a| plain_str(&a.value))
                .collect(),
            AtomPipeline::Empty => return Ok(AtomPipeline::Empty),
            AtomPipeline::Code { .. } => miette::bail!("parse: cannot parse code spans"),
        };

        let rows = parse_lines(&lines, &regex);
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Array(Array::from_vec(rows)),
            AtomType::Table,
        )))
    }
}

fn plain_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::String(s) => s.to_string(),
        other => other.to_string(),
    }
}

fn pipeline_data_to_lines(input: PipelineData) -> Vec<String> {
    match input {
        PipelineData::Text(s) => s.lines().map(String::from).collect(),
        PipelineData::Value(Value::Str(s)) => s.lines().map(String::from).collect(),
        PipelineData::Value(Value::String(s)) => s.as_str().lines().map(String::from).collect(),
        PipelineData::Value(Value::Array(arr)) => arr.iter().map(plain_str).collect(),
        PipelineData::Value(v) => vec![plain_str(&v)],
    }
}

fn compile_parse_regex(pattern: &str, is_regex: bool) -> Result<Regex> {
    let regex_src = if is_regex {
        pattern.to_string()
    } else {
        template_to_regex(pattern)?
    };
    Regex::new(&regex_src).map_err(|e| miette::miette!("parse: invalid pattern `{pattern}`: {e}"))
}

fn template_to_regex(template: &str) -> Result<String> {
    let mut out = String::from("^");
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '}') {
                let name: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let name = name.trim();
                if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    miette::bail!("parse: invalid placeholder `{{{name}}}`");
                }
                let at_end = i + 1 + rel_end + 1 == chars.len();
                if at_end {
                    out.push_str(&format!("(?P<{name}>.*)"));
                } else {
                    out.push_str(&format!("(?P<{name}>.*?)"));
                }
                i += rel_end + 2;
                continue;
            }
        }
        let mut s = String::new();
        s.push(chars[i]);
        out.push_str(&regex::escape(&s));
        i += 1;
    }
    out.push('$');
    Ok(out)
}

fn parse_lines(lines: &[String], regex: &Regex) -> Vec<Value> {
    let names: Vec<Option<String>> = regex
        .capture_names()
        .skip(1)
        .map(|n| n.map(String::from))
        .collect();

    let mut rows = Vec::new();
    for line in lines {
        let trimmed = line.trim_end_matches('\r');
        if let Some(caps) = regex.captures(trimmed) {
            let mut obj = Obj::new();
            for (idx, name_opt) in names.iter().enumerate() {
                let val = caps.get(idx + 1).map(|m| m.as_str()).unwrap_or("");
                let key = match name_opt {
                    Some(n) => n.clone(),
                    None => format!("capture{idx}"),
                };
                obj.set(key.as_str(), Value::str(val));
            }
            rows.push(Value::Obj(Box::new(obj)));
        }
    }
    rows
}
