//! Structured custom `def` commands with typed parameters, defaults,
//! pipeline input forwarding, `--help` generation, and completion export (PLAN-094 T-04).

use miette::Result;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefParam {
    pub name: String,
    pub param_type: Option<String>,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomDef {
    pub name: String,
    pub description: Option<String>,
    pub params: Vec<DefParam>,
    pub body: String,
}

impl CustomDef {
    /// Generate Nushell-style `--help` text for this custom command.
    pub fn format_help(&self) -> String {
        let mut out = String::new();
        if let Some(ref desc) = self.description {
            out.push_str(desc);
            out.push_str("\n\n");
        }
        out.push_str("USAGE:\n  ");
        out.push_str(&self.name);
        for p in &self.params {
            if p.default.is_some() {
                out.push_str(&format!(" [<{}>]", p.name));
            } else {
                out.push_str(&format!(" <{}>", p.name));
            }
        }
        out.push('\n');
        if !self.params.is_empty() {
            out.push_str("\nPARAMETERS:\n");
            for p in &self.params {
                let ty = p.param_type.as_deref().unwrap_or("any");
                let def = p
                    .default
                    .as_deref()
                    .map(|d| format!(" (default: {d})"))
                    .unwrap_or_default();
                out.push_str(&format!("  {}: {}{}\n", p.name, ty, def));
            }
        }
        out
    }

    /// Bind positional args (falling back to defaults) and expand `$param` / `${param}`
    /// in a single pass with identifier-boundary checks (no cross-param re-expansion).
    pub fn expand_body(&self, args: &[String]) -> Result<String> {
        let mut map: HashMap<String, String> = HashMap::new();
        for (idx, param) in self.params.iter().enumerate() {
            if let Some(val) = args.get(idx) {
                map.insert(param.name.clone(), val.clone());
            } else if let Some(ref def) = param.default {
                map.insert(param.name.clone(), def.clone());
            } else {
                miette::bail!(
                    "{}: missing required parameter '{}'{}",
                    self.name,
                    param.name,
                    param
                        .param_type
                        .as_deref()
                        .map(|t| format!(" ({t})"))
                        .unwrap_or_default()
                );
            }
        }

        let mut out = String::with_capacity(self.body.len());
        let bytes = self.body.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'$' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    if let Some(rel_end) = self.body[i + 2..].find('}') {
                        let name = &self.body[i + 2..i + 2 + rel_end];
                        if let Some(val) = map.get(name) {
                            out.push_str(val);
                            i = i + 2 + rel_end + 1;
                            continue;
                        }
                    }
                } else {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    if end > start {
                        let name = &self.body[start..end];
                        if let Some(val) = map.get(name) {
                            out.push_str(val);
                            i = end;
                            continue;
                        }
                    }
                }
            }
            let ch = self.body[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        Ok(out)
    }
}

/// Returns `true` when `body` contains AutoLang script statements that should
/// continue using the AutoLang/AV `fn` compilation path rather than shell pipeline `CustomDef`.
pub fn body_is_autolang_script(body: &str) -> bool {
    body.lines().any(|line| {
        let t = line.trim();
        t.starts_with("let ")
            || t.starts_with("var ")
            || t.starts_with("fn ")
            || t.starts_with("for ")
            || t.starts_with("while ")
            || t.starts_with("return ")
            || t.starts_with("print(")
    })
}

/// Parse `def [--desc "..."] <name> [p1: type = default, p2 ...] { <body> }`.
pub fn parse_def(input: &str) -> Result<CustomDef> {
    let mut rest = input
        .trim()
        .strip_prefix("def")
        .ok_or_else(|| miette::miette!("def: expected 'def' keyword"))?
        .trim();

    let mut description: Option<String> = None;
    if let Some(after_flag) = rest.strip_prefix("--desc") {
        let after_flag = after_flag.trim_start();
        if let Some(q) = after_flag.chars().next().filter(|&c| c == '"' || c == '\'') {
            let inner = &after_flag[1..];
            if let Some(end_q) = inner.find(q) {
                description = Some(inner[..end_q].to_string());
                rest = inner[end_q + 1..].trim_start();
            }
        }
    }

    let name_end = rest
        .find(|c: char| c.is_whitespace() || c == '[' || c == '{')
        .ok_or_else(|| miette::miette!("def: expected function name"))?;
    let name = rest[..name_end].trim().to_string();
    if name.is_empty() {
        miette::bail!("def: expected function name");
    }
    let after_name = rest[name_end..].trim_start();

    let (params, after_params) = if after_name.starts_with('[') {
        let end_bracket = after_name
            .find(']')
            .ok_or_else(|| miette::miette!("def: unclosed '[' in parameter list"))?;
        let raw_params = &after_name[1..end_bracket];
        let parsed = parse_param_list(raw_params);
        (parsed, after_name[end_bracket + 1..].trim_start())
    } else {
        (Vec::new(), after_name)
    };

    let body_raw = after_params
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| miette::miette!("def: expected '{{ body }}'"))?
        .trim()
        .to_string();

    Ok(CustomDef {
        name,
        description,
        params,
        body: body_raw,
    })
}

fn parse_param_list(raw: &str) -> Vec<DefParam> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let item_strings: Vec<String> = if trimmed.contains(',') {
        trimmed.split(',').map(str::to_string).collect()
    } else if trimmed.contains(':') || trimmed.contains('=') {
        split_param_tokens(trimmed)
    } else {
        trimmed.split_whitespace().map(str::to_string).collect()
    };

    item_strings
        .into_iter()
        .filter_map(|item| {
            let s = item.trim();
            if s.is_empty() {
                return None;
            }
            let (left, default) = match s.split_once('=') {
                Some((l, d)) => (l.trim(), Some(d.trim().trim_matches('"').trim_matches('\'').to_string())),
                None => (s, None),
            };
            let (name, param_type) = match left.split_once(':') {
                Some((n, t)) => (n.trim().trim_start_matches('$').to_string(), Some(t.trim().to_string())),
                None => (left.trim_start_matches('$').to_string(), None),
            };
            if name.is_empty() {
                None
            } else {
                Some(DefParam {
                    name,
                    param_type,
                    default,
                })
            }
        })
        .collect()
}

fn split_param_tokens(s: &str) -> Vec<String> {
    // Group space-separated typed/defaulted params like `a: int b: str = hi c`
    let tokens: Vec<&str> = s.split_whitespace().collect();
    let mut groups: Vec<String> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let mut cur = tokens[i].to_string();
        i += 1;
        if cur.ends_with(':') && i < tokens.len() {
            cur.push(' ');
            cur.push_str(tokens[i]);
            i += 1;
        }
        if i < tokens.len() && tokens[i] == "=" {
            cur.push_str(" = ");
            i += 1;
            if i < tokens.len() {
                cur.push_str(tokens[i]);
                i += 1;
            }
        }
        groups.push(cur);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_typed_default_def_and_expand() {
        let def = parse_def(
            r#"def --desc "Filter large entries" big [min: filesize = 10kb] { where { |r| r.size > $min } }"#,
        )
        .unwrap();
        assert_eq!(def.name, "big");
        assert_eq!(def.description.as_deref(), Some("Filter large entries"));
        assert_eq!(def.params.len(), 1);
        assert_eq!(def.params[0].name, "min");
        assert_eq!(def.params[0].param_type.as_deref(), Some("filesize"));
        assert_eq!(def.params[0].default.as_deref(), Some("10kb"));

        assert_eq!(
            def.expand_body(&[]).unwrap(),
            "where { |r| r.size > 10kb }"
        );
        assert_eq!(
            def.expand_body(&["1mb".into()]).unwrap(),
            "where { |r| r.size > 1mb }"
        );
        assert!(def.format_help().contains("min: filesize (default: 10kb)"));
    }
}
