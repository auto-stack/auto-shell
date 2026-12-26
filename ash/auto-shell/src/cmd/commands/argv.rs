//! `argv` command — inspect script positional arguments, flags, options, and script identity (PLAN-110).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;

pub struct ArgvCommand;

impl Command for ArgvCommand {
    fn name(&self) -> &str {
        "argv"
    }

    fn signature(&self) -> Signature {
        Signature::new("argv", "Inspect script arguments and script identity")
            .passthrough_flags()
            .extra_help(
                "SUBCOMMANDS:\n\
                 \x20 all                 List all script arguments (default)\n\
                 \x20 count               Number of script arguments\n\
                 \x20 get <idx> [default] 0-based argument lookup\n\
                 \x20 has <flag> [alias]  Return true if any flag/alias (or --flag=...) is present\n\
                 \x20 opt <flag> [default] Read --flag <value> or --flag=<value>\n\
                 \x20 positionals         List non-flag positional arguments (honoring `--`)\n\
                 \x20 rest                List arguments strictly after the first `--` separator\n\
                 \x20 script              Record with {path, dir, name} of active script file",
            )
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sub = args.positionals.first().map(String::as_str).unwrap_or("all");
        let rest = if args.positionals.is_empty() {
            &[]
        } else {
            &args.positionals[1..]
        };
        let script_args = shell.script_args();

        let (value, atom_type) = match sub {
            "all" => (
                Value::Array(Array {
                    values: script_args.iter().map(|s| Value::str(s)).collect(),
                }),
                AtomType::Nothing,
            ),
            "count" => (Value::Int(script_args.len() as i32), AtomType::CountResult),
            "get" => {
                let idx_str = rest
                    .first()
                    .ok_or_else(|| miette::miette!("argv get: missing index operand"))?;
                let idx: usize = idx_str
                    .parse()
                    .map_err(|_| miette::miette!("argv get: invalid index '{}'", idx_str))?;
                let default = rest.get(1).map(String::as_str).unwrap_or("");
                let val = script_args.get(idx).map(String::as_str).unwrap_or(default);
                (Value::str(val), AtomType::Text)
            }
            "has" => {
                if rest.is_empty() {
                    miette::bail!("argv has: missing flag operand");
                }
                let found = has_flag(script_args, rest);
                (Value::Bool(found), AtomType::Nothing)
            }
            "opt" => {
                let flag = rest
                    .first()
                    .ok_or_else(|| miette::miette!("argv opt: missing flag operand"))?;
                let default = rest.get(1).map(String::as_str).unwrap_or("");
                let val = read_option(script_args, flag).unwrap_or(default);
                (Value::str(val), AtomType::Text)
            }
            "positionals" => {
                let values = extract_positionals(script_args)
                    .into_iter()
                    .map(|s| Value::str(s))
                    .collect();
                (Value::Array(Array { values }), AtomType::Nothing)
            }
            "rest" => {
                let values = extract_rest(script_args)
                    .into_iter()
                    .map(|s| Value::str(s))
                    .collect();
                (Value::Array(Array { values }), AtomType::Nothing)
            }
            "script" => {
                let mut obj = Obj::new();
                if let Some(p) = shell.script_path() {
                    let path_str = p.to_string_lossy().to_string();
                    let dir_str = p
                        .parent()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let name_str = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    obj.set("path", Value::str(&path_str));
                    obj.set("dir", Value::str(&dir_str));
                    obj.set("name", Value::str(&name_str));
                } else {
                    obj.set("path", Value::str(""));
                    obj.set("dir", Value::str(""));
                    obj.set("name", Value::str(""));
                }
                (Value::Obj(Box::new(obj)), AtomType::Record)
            }
            other => miette::bail!(
                "argv: unknown subcommand '{}'. Use: all, count, get, has, opt, positionals, rest, script",
                other
            ),
        };

        Ok(AtomPipeline::from_atom(Atom::new(value, atom_type)))
    }
}

fn has_flag(script_args: &[String], targets: &[String]) -> bool {
    for arg in script_args {
        if arg == "--" {
            break;
        }
        for target in targets {
            if arg == target {
                return true;
            }
            if target.starts_with('-')
                && arg.starts_with(target.as_str())
                && arg.as_bytes().get(target.len()) == Some(&b'=')
            {
                return true;
            }
        }
    }
    false
}

fn read_option<'a>(script_args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut i = 0;
    while i < script_args.len() {
        let arg = &script_args[i];
        if arg == "--" {
            break;
        }
        if arg == flag {
            if let Some(next) = script_args.get(i + 1) {
                if next != "--" {
                    return Some(next.as_str());
                }
            }
            return None;
        }
        if flag.starts_with('-') {
            if let Some(rest) = arg.strip_prefix(flag) {
                if let Some(val) = rest.strip_prefix('=') {
                    return Some(val);
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_positionals(script_args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut after_double_dash = false;
    for arg in script_args {
        if after_double_dash {
            out.push(arg.as_str());
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            continue;
        }
        out.push(arg.as_str());
    }
    out
}

fn extract_rest(script_args: &[String]) -> Vec<&str> {
    if let Some(pos) = script_args.iter().position(|a| a == "--") {
        script_args[pos + 1..].iter().map(String::as_str).collect()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| (*i).to_string()).collect()
    }

    #[test]
    fn has_flag_handles_exact_alias_equals_and_double_dash() {
        let args = s(&["--dry-run", "--mode=fast", "-v", "--", "--ignored"]);
        assert!(has_flag(&args, &s(&["--dry-run"])));
        assert!(has_flag(&args, &s(&["--mode"])));
        assert!(has_flag(&args, &s(&["--verbose", "-v"])));
        assert!(!has_flag(&args, &s(&["--help"])));
        assert!(!has_flag(&args, &s(&["--ignored"])));
    }

    #[test]
    fn read_option_handles_space_equals_and_double_dash() {
        let args = s(&["--bin", "ash.exe", "--iterations=10", "--tail", "--", "--x", "1"]);
        assert_eq!(read_option(&args, "--bin"), Some("ash.exe"));
        assert_eq!(read_option(&args, "--iterations"), Some("10"));
        assert_eq!(read_option(&args, "--tail"), None);
        assert_eq!(read_option(&args, "--x"), None);
        assert_eq!(read_option(&args, "--missing"), None);
        let kv = s(&["foo=bar"]);
        assert_eq!(read_option(&kv, "foo"), None);
    }

    #[test]
    fn extract_positionals_honors_double_dash() {
        let args = s(&["first", "--flag", "-x", "second", "--", "--literal", "-z"]);
        assert_eq!(
            extract_positionals(&args),
            vec!["first", "second", "--literal", "-z"]
        );
    }

    #[test]
    fn extract_rest_returns_args_after_first_double_dash() {
        assert_eq!(extract_rest(&s(&["vue", "--dry-run"])), Vec::<&str>::new());
        assert_eq!(extract_rest(&s(&["iced", "--"])), Vec::<&str>::new());
        assert_eq!(
            extract_rest(&s(&["iced", "--", "--ace-min", "foo", "--hold-ms", "250"])),
            vec!["--ace-min", "foo", "--hold-ms", "250"]
        );
        assert_eq!(
            extract_rest(&s(&["iced", "--", "a", "--", "b"])),
            vec!["a", "--", "b"]
        );
    }

    #[test]
    fn passthrough_parser_allows_secondary_help_flag() {
        let sig = ArgvCommand.signature();
        let parsed = crate::cmd::parser::parse_args(&sig, &s(&["has", "--help"])).unwrap();
        assert!(!parsed.help_requested);
        assert_eq!(parsed.positionals, s(&["has", "--help"]));

        let help = crate::cmd::parser::parse_args(&sig, &s(&["--help"])).unwrap();
        assert!(help.help_requested);
    }
}
