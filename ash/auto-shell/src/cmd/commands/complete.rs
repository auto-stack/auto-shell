//! `complete` command — run a command and return `{stdout, stderr, exit_code, ok}` record (PLAN-091 T-02 / PLAN-114).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::cmd::external::execute_external_complete_with_env;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use ash_core::security::Decision;
use auto_val::{Obj, Value};
use miette::Result;

pub struct CompleteCommand;

impl Command for CompleteCommand {
    fn name(&self) -> &str {
        "complete"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "complete",
            "Execute a command and return a {stdout, stderr, exit_code, ok} record",
        )
        .optional("command", "Optional --cwd <dir> [--] followed by command and arguments")
        .passthrough_flags()
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let mut cwd_opt: Option<&str> = None;
        let mut i = 0;
        while i < args.positionals.len() {
            let tok = args.positionals[i].as_str();
            if tok == "--" {
                i += 1;
                break;
            }
            if tok == "--cwd" {
                let dir = args
                    .positionals
                    .get(i + 1)
                    .ok_or_else(|| miette::miette!("complete: --cwd requires a directory"))?;
                cwd_opt = Some(dir.as_str());
                i += 2;
                continue;
            }
            if let Some(dir) = tok.strip_prefix("--cwd=") {
                cwd_opt = Some(dir);
                i += 1;
                continue;
            }
            break;
        }
        let cmd_tokens = &args.positionals[i..];

        let (stdout, stderr, exit_code) = if cmd_tokens.is_empty() {
            (input.into_text(), String::new(), 0)
        } else {
            let prog = &cmd_tokens[0];
            let prog_args: Vec<String> = cmd_tokens[1..].to_vec();
            match shell.check_policy(prog, &prog_args, true) {
                Ok(Decision::Allow) => {}
                Ok(Decision::DryRun) => {
                    miette::bail!("dry-run: would execute {} {}", prog, prog_args.join(" "));
                }
                Err(e) => return Err(e),
            }

            let effective_cwd = match cwd_opt {
                Some(dir) => shell.resolve_path(dir, false)?,
                None => shell.pwd(),
            };

            let cmd_line = cmd_tokens
                .iter()
                .map(|a| {
                    if a.is_empty() || a.contains(' ') || a.contains('\t') {
                        format!("\"{}\"", a.replace('"', "\\\""))
                    } else {
                        a.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");

            match execute_external_complete_with_env(&cmd_line, &effective_cwd, &shell.process_env()) {
                Ok(res) => res,
                Err(e) => {
                    // Fall back to shell execution for builtins/auto commands
                    let fallback = if cwd_opt.is_some() {
                        let prev = shell.pwd();
                        match shell.cd(&effective_cwd.to_string_lossy()) {
                            Ok(()) => {
                                let r = shell.execute(&cmd_line);
                                let _ = shell.cd(&prev.to_string_lossy());
                                r
                            }
                            Err(ce) => Err(ce),
                        }
                    } else {
                        shell.execute(&cmd_line)
                    };
                    match fallback {
                        Ok(out) => (out.unwrap_or_default(), String::new(), 0),
                        Err(se) => (String::new(), format!("{e}; {se}"), 1),
                    }
                }
            }
        };

        let mut rec = Obj::new();
        rec.set("stdout", Value::str(&stdout));
        rec.set("stderr", Value::str(&stderr));
        rec.set("exit_code", Value::I64(exit_code as i64));
        rec.set("ok", Value::Bool(exit_code == 0));
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Obj(Box::new(rec)),
            AtomType::Record,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run_complete(shell: &mut Shell, raw: &[&str]) -> Result<Obj> {
        let sig = CompleteCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned)?;
        match CompleteCommand.run_atom(&parsed, AtomPipeline::Empty, shell)? {
            AtomPipeline::Atom(a) => match a.value {
                Value::Obj(o) => Ok(*o),
                _ => panic!("expected record"),
            },
            _ => panic!("expected atom"),
        }
    }

    #[test]
    fn complete_sets_ok_supports_cwd_and_enforces_policy() {
        let dir = tempfile::tempdir().unwrap();
        let dir_s = dir.path().to_string_lossy().replace('\\', "/");
        std::fs::write(dir.path().join("marker.txt"), "hi").unwrap();

        let mut shell = Shell::new();
        #[cfg(windows)]
        let ok_rec = run_complete(&mut shell, &["--cwd", &dir_s, "cmd", "/c", "dir /b marker.txt"]).unwrap();
        #[cfg(unix)]
        let ok_rec = run_complete(&mut shell, &["--cwd", &dir_s, "ls", "marker.txt"]).unwrap();
        assert_eq!(ok_rec.get("ok"), Some(Value::Bool(true)));
        assert_eq!(ok_rec.get("exit_code"), Some(Value::I64(0)));
        assert!(ok_rec.get("stdout").unwrap().to_astr().contains("marker.txt"));

        #[cfg(windows)]
        let bad_rec = run_complete(&mut shell, &["cmd", "/c", "exit /b 7"]).unwrap();
        #[cfg(unix)]
        let bad_rec = run_complete(&mut shell, &["sh", "-c", "exit 7"]).unwrap();
        assert_eq!(bad_rec.get("ok"), Some(Value::Bool(false)));
        assert_eq!(bad_rec.get("exit_code"), Some(Value::I64(7)));

        let mut policy = ash_core::security::SecurityPolicy::default();
        policy.no_exec = true;
        shell.set_policy(policy);
        assert!(run_complete(&mut shell, &["git", "--version"]).is_err());
    }
}
