//! `complete` command — run a command and return `{stdout, stderr, exit_code, ok}` record (PLAN-091 T-02 / PLAN-114 / PLAN-115).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::cmd::external::{execute_external_complete_with_env, EnvOp};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use ash_core::security::Decision;
use auto_val::{Obj, Value};
use miette::Result;

pub struct CompleteCommand;

pub(crate) fn parse_env_assignment(cmd_name: &str, raw: &str) -> Result<EnvOp> {
    let (key, val) = raw
        .split_once('=')
        .ok_or_else(|| miette::miette!("{cmd_name}: --env expects KEY=VAL, got '{raw}'"))?;
    if key.is_empty() {
        miette::bail!("{cmd_name}: --env key must not be empty");
    }
    Ok(EnvOp::Set(key.to_string(), val.to_string()))
}

pub(crate) fn parse_unset_key(cmd_name: &str, raw: &str) -> Result<EnvOp> {
    if raw.is_empty() {
        miette::bail!("{cmd_name}: --unset key must not be empty");
    }
    Ok(EnvOp::Unset(raw.to_string()))
}

fn is_external_available(
    prog: &str,
    cwd: &std::path::Path,
    env: &ash_core::cmd::external::ProcessEnv,
) -> bool {
    #[cfg(windows)]
    {
        ash_core::cmd::external::resolve_windows_executable(prog, cwd, env).is_some()
    }
    #[cfg(not(windows))]
    {
        let _ = cwd;
        let is_exec = |p: &std::path::Path| -> bool {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.metadata()
                    .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                p.is_file()
            }
        };
        let p = std::path::Path::new(prog);
        if prog.contains('/') {
            return is_exec(p);
        }
        let path_val = env
            .set
            .iter()
            .rev()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| {
                if env.remove.iter().any(|k| k == "PATH") {
                    None
                } else {
                    std::env::var("PATH").ok()
                }
            });
        let Some(path_str) = path_val else {
            return false;
        };
        std::env::split_paths(&path_str).any(|dir| is_exec(&dir.join(prog)))
    }
}

impl Command for CompleteCommand {
    fn name(&self) -> &str {
        "complete"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "complete",
            "Execute a command and return a {stdout, stderr, exit_code, ok} record",
        )
        .optional(
            "command",
            "Optional [--cwd <dir>] [--env KEY=VAL]... [--unset KEY]... [--] followed by command and arguments",
        )
        .passthrough_flags()
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let mut cwd_opt: Option<&str> = None;
        let mut env_ops: Vec<EnvOp> = Vec::new();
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
            if tok == "--env" {
                let spec = args
                    .positionals
                    .get(i + 1)
                    .ok_or_else(|| miette::miette!("complete: --env requires KEY=VAL"))?;
                env_ops.push(parse_env_assignment("complete", spec)?);
                i += 2;
                continue;
            }
            if let Some(spec) = tok.strip_prefix("--env=") {
                env_ops.push(parse_env_assignment("complete", spec)?);
                i += 1;
                continue;
            }
            if tok == "--unset" {
                let key = args
                    .positionals
                    .get(i + 1)
                    .ok_or_else(|| miette::miette!("complete: --unset requires a variable name"))?;
                env_ops.push(parse_unset_key("complete", key)?);
                i += 2;
                continue;
            }
            if let Some(key) = tok.strip_prefix("--unset=") {
                env_ops.push(parse_unset_key("complete", key)?);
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
            let mut child_env = shell.process_env();
            child_env.apply_ops(&env_ops);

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

            let cwd_override = cwd_opt.map(|_| effective_cwd.as_path());
            let run_external = shell.registry().get(prog).is_none()
                || is_external_available(prog, &effective_cwd, &child_env);
            if !run_external {
                match shell.execute_with_overrides(&cmd_line, cwd_override, &env_ops) {
                    Ok(out) => (out.unwrap_or_default(), String::new(), 0),
                    Err(se) => (String::new(), se.to_string(), 1),
                }
            } else {
                match execute_external_complete_with_env(&cmd_line, &effective_cwd, &child_env) {
                    Ok(res) => res,
                    Err(e) => {
                        // Fall back to shell execution for builtins/auto commands
                        match shell.execute_with_overrides(&cmd_line, cwd_override, &env_ops) {
                            Ok(out) => (out.unwrap_or_default(), String::new(), 0),
                            Err(se) => (String::new(), format!("{e}; {se}"), 1),
                        }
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

    #[test]
    fn complete_scopes_env_and_unset_without_mutating_parent() {
        let mut shell = Shell::new();
        shell.execute("export ASH_PARENT_115=orig").unwrap();

        #[cfg(windows)]
        let rec = run_complete(
            &mut shell,
            &[
                "--env",
                "ASH_CHILD_115=hello",
                "--unset",
                "ASH_PARENT_115",
                "--env",
                "ASH_ORDER_115=1",
                "--unset",
                "ASH_ORDER_115",
                "--unset",
                "ASH_REV_115",
                "--env=ASH_REV_115=2",
                "cmd",
                "/c",
                "echo %ASH_CHILD_115%:%ASH_PARENT_115%:%ASH_ORDER_115%:%ASH_REV_115%",
            ],
        )
        .unwrap();
        #[cfg(unix)]
        let rec = run_complete(
            &mut shell,
            &[
                "--env",
                "ASH_CHILD_115=hello",
                "--unset",
                "ASH_PARENT_115",
                "--env",
                "ASH_ORDER_115=1",
                "--unset",
                "ASH_ORDER_115",
                "--unset",
                "ASH_REV_115",
                "--env=ASH_REV_115=2",
                "sh",
                "-c",
                "printf '%s:%s:%s:%s' \"$ASH_CHILD_115\" \"$ASH_PARENT_115\" \"$ASH_ORDER_115\" \"$ASH_REV_115\"",
            ],
        )
        .unwrap();
        assert_eq!(rec.get("ok"), Some(Value::Bool(true)));
        let out = rec.get("stdout").unwrap().to_astr().trim().to_string();
        if cfg!(windows) {
            assert_eq!(out, "hello:%ASH_PARENT_115%:%ASH_ORDER_115%:2");
        } else {
            assert_eq!(out, "hello:::2");
        }

        // Parent shell environment must be completely untouched.
        assert_eq!(shell.get_env_var("ASH_PARENT_115").as_deref(), Some("orig"));
        assert_eq!(shell.get_env_var("ASH_CHILD_115"), None);
        assert_eq!(shell.get_env_var("ASH_REV_115"), None);

        // Builtin fallback (`env-get`) also respects scoped overrides and restores parent.
        let b_rec = run_complete(
            &mut shell,
            &[
                "--env",
                "ASH_BUILTIN_115=scoped",
                "--unset",
                "ASH_PARENT_115",
                "env-get",
                "ASH_BUILTIN_115",
            ],
        )
        .unwrap();
        assert_eq!(b_rec.get("ok"), Some(Value::Bool(true)));
        assert_eq!(b_rec.get("stdout").unwrap().to_astr().trim(), "scoped");
        assert_eq!(shell.get_env_var("ASH_PARENT_115").as_deref(), Some("orig"));
        assert_eq!(shell.get_env_var("ASH_BUILTIN_115"), None);

        // Validation errors on malformed --env / --unset.
        assert!(run_complete(&mut shell, &["--env", "NOEQUALS", "echo", "x"]).is_err());
        assert!(run_complete(&mut shell, &["--env", "=val", "echo", "x"]).is_err());
        assert!(run_complete(&mut shell, &["--unset", "", "echo", "x"]).is_err());
    }
}
