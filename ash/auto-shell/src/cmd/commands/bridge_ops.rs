//! Text-to-structured bridge commands: `url`, `path`, `from-ssv`, `from-ini`, `from` (PLAN-094 T-03).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::{IntoDiagnostic, Result};
use std::path::{Component, Path, PathBuf};

fn atom_to_text(input: AtomPipeline) -> Result<String> {
    match input {
        AtomPipeline::Text(t) => Ok(t),
        AtomPipeline::Atom(a) => Ok(match a.value {
            Value::Str(s) => s.to_string(),
            other => other.to_string(),
        }),
        AtomPipeline::Stream(mut s) => Ok(s
            .collect_remaining()
            .into_iter()
            .map(|a| a.value.to_string())
            .collect::<Vec<_>>()
            .join("\n")),
        AtomPipeline::ExternalStream(es) => Ok(es.read_all().unwrap_or_default()),
        AtomPipeline::Empty => Ok(String::new()),
        _ => miette::bail!("expected text or string input"),
    }
}

pub struct UrlCommand;
impl Command for UrlCommand {
    fn name(&self) -> &str {
        "url"
    }
    fn signature(&self) -> Signature {
        Signature::new("url", "Parse, join, encode, or decode URLs")
            .required("subcommand", "parse | join | encode | decode")
            .optional("input", "URL or string argument")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sub = args
            .first()
            .ok_or_else(|| miette::miette!("url: subcommand is required"))?;
        match sub {
            "parse" => {
                let raw = if let Some(u) = args.get_positional(1) {
                    u.clone()
                } else {
                    atom_to_text(input)?
                };
                let rec = parse_url_record(raw.trim());
                Ok(AtomPipeline::atom(Value::Obj(Box::new(rec)), AtomType::Record))
            }
            "join" => {
                let obj = match input {
                    AtomPipeline::Atom(a) => match a.value {
                        Value::Obj(o) => o,
                        _ => miette::bail!("url join: input must be a record"),
                    },
                    _ => miette::bail!("url join: input must be a record"),
                };
                Ok(AtomPipeline::atom(
                    Value::str(&join_url_record(&obj)),
                    AtomType::Text,
                ))
            }
            "encode" => {
                let raw = if let Some(s) = args.get_positional(1) {
                    s.clone()
                } else {
                    atom_to_text(input)?
                };
                Ok(AtomPipeline::atom(
                    Value::str(&percent_encode(&raw)),
                    AtomType::Text,
                ))
            }
            "decode" => {
                let raw = if let Some(s) = args.get_positional(1) {
                    s.clone()
                } else {
                    atom_to_text(input)?
                };
                Ok(AtomPipeline::atom(
                    Value::str(&percent_decode(&raw)),
                    AtomType::Text,
                ))
            }
            other => miette::bail!("url: unknown subcommand '{}'", other),
        }
    }
}

fn parse_url_record(raw: &str) -> Obj {
    let mut rest = raw;
    let mut scheme = String::new();
    if let Some(pos) = rest.find("://") {
        scheme = rest[..pos].to_string();
        rest = &rest[pos + 3..];
    }

    let (before_frag, fragment) = match rest.split_once('#') {
        Some((b, f)) => (b, f.to_string()),
        None => (rest, String::new()),
    };
    let (before_query, query) = match before_frag.split_once('?') {
        Some((b, q)) => (b, q.to_string()),
        None => (before_frag, String::new()),
    };
    let (authority, path) = if scheme.is_empty() && !before_query.contains('/') {
        (before_query, String::new())
    } else if let Some(slash) = before_query.find('/') {
        (&before_query[..slash], before_query[slash..].to_string())
    } else {
        (before_query, String::new())
    };

    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (u, h),
        None => ("", authority),
    };
    let (username, password) = if userinfo.is_empty() {
        (String::new(), String::new())
    } else if let Some((u, p)) = userinfo.split_once(':') {
        (u.to_string(), p.to_string())
    } else {
        (userinfo.to_string(), String::new())
    };
    let (host, port) = if let Some((h, p)) = hostport.rsplit_once(':') {
        if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() {
            (h.to_string(), p.to_string())
        } else {
            (hostport.to_string(), String::new())
        }
    } else {
        (hostport.to_string(), String::new())
    };

    let mut params = Obj::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            params.set(percent_decode(k).as_str(), Value::str(&percent_decode(v)));
        } else {
            params.set(percent_decode(pair).as_str(), Value::str(""));
        }
    }

    let mut obj = Obj::new();
    obj.set("scheme", Value::str(&scheme));
    obj.set("username", Value::str(&username));
    obj.set("password", Value::str(&password));
    obj.set("host", Value::str(&host));
    obj.set("port", Value::str(&port));
    obj.set("path", Value::str(&path));
    obj.set("query", Value::str(&query));
    obj.set("fragment", Value::str(&fragment));
    obj.set("params", Value::Obj(Box::new(params)));
    obj
}

fn join_url_record(obj: &Obj) -> String {
    let get_s = |k: &str| match obj.get(k) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    let mut out = String::new();
    let scheme = get_s("scheme");
    if !scheme.is_empty() {
        out.push_str(&scheme);
        out.push_str("://");
    }
    let user = get_s("username");
    let pass = get_s("password");
    if !user.is_empty() {
        out.push_str(&user);
        if !pass.is_empty() {
            out.push(':');
            out.push_str(&pass);
        }
        out.push('@');
    }
    out.push_str(&get_s("host"));
    let port = get_s("port");
    if !port.is_empty() {
        out.push(':');
        out.push_str(&port);
    }
    out.push_str(&get_s("path"));
    let query = get_s("query");
    if !query.is_empty() {
        out.push('?');
        out.push_str(&query);
    }
    let frag = get_s("fragment");
    if !frag.is_empty() {
        out.push('#');
        out.push_str(&frag);
    }
    out
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub struct PathCommand;
impl Command for PathCommand {
    fn name(&self) -> &str {
        "path"
    }
    fn signature(&self) -> Signature {
        Signature::new("path", "Inspect and manipulate filesystem paths")
            .required(
                "subcommand",
                "parse | join | basename | dirname | exists | type | expand | relative-to",
            )
            .optional("arg1", "Path or base directory")
            .optional("arg2", "Optional second path")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sub = args
            .first()
            .ok_or_else(|| miette::miette!("path: subcommand is required"))?;
        match sub {
            "parse" => {
                let raw = if let Some(p) = args.get_positional(1) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let p = Path::new(raw.trim());
                let mut prefix = String::new();
                for comp in p.components() {
                    if let Component::Prefix(pr) = comp {
                        prefix = pr.as_os_str().to_string_lossy().into_owned();
                    }
                }
                let parent = p
                    .parent()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let stem = p
                    .file_stem()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let ext = p
                    .extension()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut obj = Obj::new();
                obj.set("prefix", Value::str(&prefix));
                obj.set("parent", Value::str(&parent));
                obj.set("stem", Value::str(&stem));
                obj.set("extension", Value::str(&ext));
                Ok(AtomPipeline::atom(Value::Obj(Box::new(obj)), AtomType::Record))
            }
            "join" => {
                let mut buf = if matches!(input, AtomPipeline::Empty) {
                    PathBuf::new()
                } else {
                    PathBuf::from(atom_to_text(input)?.trim())
                };
                for part in &args.positionals[1..] {
                    buf.push(part);
                }
                Ok(AtomPipeline::atom(
                    Value::str(&*buf.to_string_lossy()),
                    AtomType::Text,
                ))
            }
            "basename" => {
                let raw = if let Some(p) = args.get_positional(1) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let name = Path::new(raw.trim())
                    .file_name()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Ok(AtomPipeline::atom(Value::str(&name), AtomType::Text))
            }
            "dirname" => {
                let raw = if let Some(p) = args.get_positional(1) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let dir = Path::new(raw.trim())
                    .parent()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Ok(AtomPipeline::atom(Value::str(&dir), AtomType::Text))
            }
            "exists" => {
                let raw = if let Some(p) = args.get_positional(1) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let p = resolve_path(shell, raw.trim());
                Ok(AtomPipeline::atom(
                    Value::Bool(p.exists()),
                    AtomType::CountResult,
                ))
            }
            "type" => {
                let raw = if let Some(p) = args.get_positional(1) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let p = resolve_path(shell, raw.trim());
                let ty = match std::fs::symlink_metadata(&p) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            "symlink"
                        } else if meta.is_dir() {
                            "dir"
                        } else {
                            "file"
                        }
                    }
                    Err(_) => "missing",
                };
                Ok(AtomPipeline::atom(Value::str(ty), AtomType::Text))
            }
            "expand" => {
                let raw = if let Some(p) = args.get_positional(1) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let expanded = if let Some(rest) = raw.trim().strip_prefix("~/") {
                    dirs::home_dir()
                        .unwrap_or_else(|| shell.pwd())
                        .join(rest)
                } else if raw.trim() == "~" {
                    dirs::home_dir().unwrap_or_else(|| shell.pwd())
                } else {
                    resolve_path(shell, raw.trim())
                };
                let norm = std::fs::canonicalize(&expanded).unwrap_or(expanded);
                Ok(AtomPipeline::atom(
                    Value::str(&*norm.to_string_lossy()),
                    AtomType::Text,
                ))
            }
            "relative-to" => {
                let base = args
                    .get_positional(1)
                    .ok_or_else(|| miette::miette!("path relative-to: base path is required"))?;
                let target = if let Some(p) = args.get_positional(2) {
                    p.clone()
                } else {
                    atom_to_text(input)?
                };
                let rel = Path::new(target.trim())
                    .strip_prefix(Path::new(base))
                    .map(|p| p.to_string_lossy().into_owned())
                    .into_diagnostic()?;
                Ok(AtomPipeline::atom(Value::str(&rel), AtomType::Text))
            }
            other => miette::bail!("path: unknown subcommand '{}'", other),
        }
    }
}

fn resolve_path(shell: &dyn ShellContext, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        shell.pwd().join(p)
    }
}

pub struct FromSsvCommand;
impl Command for FromSsvCommand {
    fn name(&self) -> &str {
        "from-ssv"
    }
    fn signature(&self) -> Signature {
        Signature::new("from-ssv", "Parse space-separated values (SSV) into a table")
            .option_with_short("minimum-spaces", 'm', "Minimum spaces between columns (default: 1)")
            .flag_with_short("noheaders", 'n', "Treat first row as data instead of headers")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let text = atom_to_text(input)?;
        let min_spaces: usize = match args.get_option("minimum-spaces") {
            Some(s) => s
                .parse::<usize>()
                .ok()
                .filter(|&n| n >= 1)
                .ok_or_else(|| miette::miette!("from-ssv: invalid --minimum-spaces '{}'", s))?,
            None => 1,
        };
        let noheaders = args.has_flag("noheaders");
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            return Ok(AtomPipeline::atom(Value::Array(Array::new()), AtomType::Table));
        }

        let split_ssv = |line: &str| -> Vec<String> {
            if min_spaces == 1 {
                line.split_whitespace().map(str::to_string).collect()
            } else {
                let delim = " ".repeat(min_spaces);
                line.trim()
                    .split(&delim)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
        };

        let (headers, data_lines) = if noheaders {
            (Vec::new(), &lines[..])
        } else {
            (split_ssv(lines[0]), &lines[1..])
        };
        let mut rows = Vec::new();
        for line in data_lines {
            let cols = split_ssv(line);
            let mut obj = Obj::new();
            for (idx, val) in cols.into_iter().enumerate() {
                let fallback = format!("column{}", idx + 1);
                let key = headers.get(idx).unwrap_or(&fallback);
                obj.set(key.as_str(), Value::str(&val));
            }
            rows.push(Value::Obj(Box::new(obj)));
        }
        Ok(AtomPipeline::atom(
            Value::Array(Array::from_vec(rows)),
            AtomType::Table,
        ))
    }
}

pub struct FromIniCommand;
impl Command for FromIniCommand {
    fn name(&self) -> &str {
        "from-ini"
    }
    fn signature(&self) -> Signature {
        Signature::new("from-ini", "Parse INI configuration text into a nested record")
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        _args: &ParsedArgs,
        input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let text = atom_to_text(input)?;
        let mut root = Obj::new();
        let mut current_section: Option<String> = None;
        let mut section_obj = Obj::new();

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                if let Some(sec) = current_section.take() {
                    root.set(sec.as_str(), Value::Obj(Box::new(section_obj)));
                    section_obj = Obj::new();
                }
                current_section = Some(line[1..line.len() - 1].trim().to_string());
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if current_section.is_some() {
                    section_obj.set(key, Value::str(val));
                } else {
                    root.set(key, Value::str(val));
                }
            }
        }
        if let Some(sec) = current_section {
            root.set(sec.as_str(), Value::Obj(Box::new(section_obj)));
        }

        Ok(AtomPipeline::atom(Value::Obj(Box::new(root)), AtomType::Record))
    }
}

pub struct FromDispatchCommand;
impl Command for FromDispatchCommand {
    fn name(&self) -> &str {
        "from"
    }
    fn signature(&self) -> Signature {
        Signature::new("from", "Parse structured text formats (ssv, ini, json, csv, toml, yaml, xml)")
            .required("format", "Format name: ssv | ini | json | csv | toml | yaml | xml")
            .passthrough_flags()
    }
    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = crate::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(crate::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }
    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let fmt = args
            .first()
            .ok_or_else(|| miette::miette!("from: format is required (ssv/ini/json/csv/toml/yaml/xml)"))?;
        let sub_raw = &args.positionals[1..];
        let target: Box<dyn Command> = match fmt {
            "ssv" => Box::new(FromSsvCommand),
            "ini" => Box::new(FromIniCommand),
            "json" => Box::new(crate::cmd::commands::from_json::FromJsonCommand),
            "csv" => Box::new(crate::cmd::commands::from_csv::FromCsvCommand),
            "toml" => Box::new(crate::cmd::commands::from_toml::FromTomlCommand),
            "yaml" => Box::new(crate::cmd::commands::from_yaml::FromYamlCommand),
            "xml" => Box::new(crate::cmd::commands::from_xml::FromXmlCommand),
            other => miette::bail!("from: unsupported format '{}'", other),
        };
        let sub_args = crate::cmd::parser::parse_args(&target.signature(), sub_raw)?;
        target.run_atom(&sub_args, input, shell)
    }
}
