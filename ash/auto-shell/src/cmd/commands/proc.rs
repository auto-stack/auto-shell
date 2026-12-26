//! `proc` command — managed script-mode background processes (Design 044 / PLAN-111).

use crate::cmd::commands::complete::{parse_env_assignment, parse_unset_key};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use crate::script_proc::{ProcInfo, ProcWaitInfo};
use ash_core::cmd::external::EnvOp;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;

pub struct ProcCommand;

impl Command for ProcCommand {
    fn name(&self) -> &str {
        "proc"
    }

    fn signature(&self) -> Signature {
        Signature::new("proc", "Manage background child processes in scripts")
            .passthrough_flags()
            .extra_help(
                "SUBCOMMANDS:\n\
                 \x20 spawn [--log <file>] [--cwd <dir>] [--env <K=V>]... [--unset <K>]... [--] <prog> [args...]  Start a background process\n\
                 \x20 status <id>                                                                                   Inspect process status\n\
                 \x20 alive <id>                                                                                    Return true if running\n\
                 \x20 wait <id> [--timeout <ms>] [--match <regex>]                                                  Wait for exit or output match\n\
                 \x20 tail <id> [--lines <N>]                                                                       Read recent output lines\n\
                 \x20 kill <id>                                                                                     Terminate process tree & reap\n\
                 \x20 list                                                                                          List managed processes",
            )
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sub = args.positionals.first().map(String::as_str).unwrap_or("list");
        let rest = if args.positionals.is_empty() {
            &[]
        } else {
            &args.positionals[1..]
        };

        match sub {
            "spawn" => {
                let mut log_file: Option<&str> = None;
                let mut cwd: Option<&str> = None;
                let mut env_ops: Vec<EnvOp> = Vec::new();
                let mut cmd_tokens: Vec<String> = Vec::new();
                let mut i = 0;
                let mut after_dd = false;
                while i < rest.len() {
                    let tok = rest[i].as_str();
                    if after_dd {
                        cmd_tokens.push(rest[i].clone());
                        i += 1;
                        continue;
                    }
                    if tok == "--" {
                        after_dd = true;
                        i += 1;
                        continue;
                    }
                    if tok == "--log" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc spawn: --log requires a path"))?;
                        log_file = Some(val.as_str());
                        i += 2;
                        continue;
                    }
                    if let Some(val) = tok.strip_prefix("--log=") {
                        log_file = Some(val);
                        i += 1;
                        continue;
                    }
                    if tok == "--cwd" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc spawn: --cwd requires a path"))?;
                        cwd = Some(val.as_str());
                        i += 2;
                        continue;
                    }
                    if let Some(val) = tok.strip_prefix("--cwd=") {
                        cwd = Some(val);
                        i += 1;
                        continue;
                    }
                    if tok == "--env" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc spawn: --env requires KEY=VAL"))?;
                        env_ops.push(parse_env_assignment("proc spawn", val)?);
                        i += 2;
                        continue;
                    }
                    if let Some(val) = tok.strip_prefix("--env=") {
                        env_ops.push(parse_env_assignment("proc spawn", val)?);
                        i += 1;
                        continue;
                    }
                    if tok == "--unset" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc spawn: --unset requires a variable name"))?;
                        env_ops.push(parse_unset_key("proc spawn", val)?);
                        i += 2;
                        continue;
                    }
                    if let Some(val) = tok.strip_prefix("--unset=") {
                        env_ops.push(parse_unset_key("proc spawn", val)?);
                        i += 1;
                        continue;
                    }
                    // Remaining tokens belong to the child command itself.
                    cmd_tokens.extend(rest[i..].iter().cloned());
                    break;
                }
                let program = cmd_tokens
                    .first()
                    .ok_or_else(|| miette::miette!("proc spawn: missing program operand"))?;
                let child_args = &cmd_tokens[1..];
                let info = shell.script_proc_spawn(program, child_args, cwd, log_file, &env_ops)?;
                Ok(AtomPipeline::atom(proc_info_to_value(&info), AtomType::Record))
            }
            "status" => {
                let id = rest
                    .first()
                    .ok_or_else(|| miette::miette!("proc status: missing handle id"))?;
                let info = shell.script_proc_status(id)?;
                Ok(AtomPipeline::atom(proc_info_to_value(&info), AtomType::Record))
            }
            "alive" => {
                let id = rest
                    .first()
                    .ok_or_else(|| miette::miette!("proc alive: missing handle id"))?;
                let info = shell.script_proc_status(id)?;
                Ok(AtomPipeline::atom(
                    Value::Bool(info.state == "running"),
                    AtomType::Nothing,
                ))
            }
            "wait" => {
                let id = rest
                    .first()
                    .ok_or_else(|| miette::miette!("proc wait: missing handle id"))?;
                let mut timeout_ms: Option<u64> = None;
                let mut pattern: Option<&str> = None;
                let mut i = 1;
                while i < rest.len() {
                    let tok = rest[i].as_str();
                    if tok == "--timeout" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc wait: --timeout requires ms"))?;
                        timeout_ms = Some(
                            val.parse()
                                .map_err(|_| miette::miette!("proc wait: invalid timeout '{val}'"))?,
                        );
                        i += 2;
                    } else if let Some(val) = tok.strip_prefix("--timeout=") {
                        timeout_ms = Some(
                            val.parse()
                                .map_err(|_| miette::miette!("proc wait: invalid timeout '{val}'"))?,
                        );
                        i += 1;
                    } else if tok == "--match" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc wait: --match requires regex"))?;
                        pattern = Some(val.as_str());
                        i += 2;
                    } else if let Some(val) = tok.strip_prefix("--match=") {
                        pattern = Some(val);
                        i += 1;
                    } else {
                        miette::bail!("proc wait: unexpected argument '{tok}'");
                    }
                }
                let info = shell.script_proc_wait(id, timeout_ms, pattern)?;
                Ok(AtomPipeline::atom(wait_info_to_value(&info), AtomType::Record))
            }
            "tail" => {
                let id = rest
                    .first()
                    .ok_or_else(|| miette::miette!("proc tail: missing handle id"))?;
                let mut max_lines = 50usize;
                let mut i = 1;
                while i < rest.len() {
                    let tok = rest[i].as_str();
                    if tok == "--lines" || tok == "-n" {
                        let val = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("proc tail: {tok} requires a count"))?;
                        max_lines = val
                            .parse()
                            .map_err(|_| miette::miette!("proc tail: invalid line count '{val}'"))?;
                        i += 2;
                    } else if let Some(val) = tok.strip_prefix("--lines=") {
                        max_lines = val
                            .parse()
                            .map_err(|_| miette::miette!("proc tail: invalid line count '{val}'"))?;
                        i += 1;
                    } else {
                        miette::bail!("proc tail: unexpected argument '{tok}'");
                    }
                }
                let lines = shell.script_proc_tail(id, max_lines)?;
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(Array {
                        values: lines.into_iter().map(|s| Value::str(&s)).collect(),
                    }),
                    AtomType::Nothing,
                )))
            }
            "kill" => {
                let id = rest
                    .first()
                    .ok_or_else(|| miette::miette!("proc kill: missing handle id"))?;
                let info = shell.script_proc_kill(id)?;
                Ok(AtomPipeline::atom(proc_info_to_value(&info), AtomType::Record))
            }
            "list" => {
                let items = shell.script_proc_list();
                Ok(AtomPipeline::atom(
                    Value::Array(Array {
                        values: items.iter().map(proc_info_to_value).collect(),
                    }),
                    AtomType::Table,
                ))
            }
            other => miette::bail!(
                "proc: unknown subcommand '{other}'. Use: spawn, status, alive, wait, tail, kill, list"
            ),
        }
    }
}

fn proc_info_to_value(info: &ProcInfo) -> Value {
    let mut obj = Obj::new();
    obj.set("id", Value::str(&info.id));
    obj.set("pid", Value::I64(info.pid as i64));
    obj.set("command", Value::str(&info.command));
    obj.set("state", Value::str(&info.state));
    match info.exit_code {
        Some(c) => obj.set("exit_code", Value::I64(c as i64)),
        None => obj.set("exit_code", Value::Null),
    }
    obj.set("total_lines", Value::I64(info.total_lines as i64));
    obj.set("elapsed_ms", Value::I64(info.elapsed_ms as i64));
    Value::Obj(Box::new(obj))
}

fn wait_info_to_value(info: &ProcWaitInfo) -> Value {
    let mut obj = Obj::new();
    obj.set("id", Value::str(&info.id));
    obj.set("state", Value::str(&info.state));
    match info.exit_code {
        Some(c) => obj.set("exit_code", Value::I64(c as i64)),
        None => obj.set("exit_code", Value::Null),
    }
    obj.set("matched", Value::Bool(info.matched));
    obj.set(
        "matched_line",
        match &info.matched_line {
            Some(line) => Value::str(line),
            None => Value::str(""),
        },
    );
    obj.set("timed_out", Value::Bool(info.timed_out));
    obj.set("elapsed_ms", Value::I64(info.elapsed_ms as i64));
    Value::Obj(Box::new(obj))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run_proc(shell: &mut Shell, raw: &[&str]) -> Result<Value> {
        let sig = ProcCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned)?;
        match ProcCommand.run_atom(&parsed, AtomPipeline::Empty, shell)? {
            AtomPipeline::Atom(a) => Ok(a.value),
            _ => panic!("expected atom"),
        }
    }

    #[test]
    fn proc_spawn_scopes_env_without_mutating_parent() {
        let mut shell = Shell::new();
        shell.execute("export ASH_PROC_PARENT_115=keep").unwrap();

        #[cfg(windows)]
        let spawn_args = [
            "spawn",
            "--env",
            "ASH_PROC_CHILD_115=bar",
            "--unset",
            "ASH_PROC_PARENT_115",
            "--",
            "cmd",
            "/c",
            "echo %ASH_PROC_CHILD_115%:%ASH_PROC_PARENT_115%",
        ];
        #[cfg(unix)]
        let spawn_args = [
            "spawn",
            "--env",
            "ASH_PROC_CHILD_115=bar",
            "--unset",
            "ASH_PROC_PARENT_115",
            "--",
            "sh",
            "-c",
            "printf '%s:%s\\n' \"$ASH_PROC_CHILD_115\" \"$ASH_PROC_PARENT_115\"",
        ];

        let info = match run_proc(&mut shell, &spawn_args).unwrap() {
            Value::Obj(o) => *o,
            other => panic!("expected obj, got {other:?}"),
        };
        let id = info.get("id").unwrap().to_astr().to_string();
        let _wait = run_proc(&mut shell, &["wait", &id, "--timeout", "5000"]).unwrap();
        let tail = match run_proc(&mut shell, &["tail", &id, "--lines", "10"]).unwrap() {
            Value::Array(arr) => arr
                .values
                .into_iter()
                .map(|v| v.to_astr().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            other => panic!("expected array, got {other:?}"),
        };
        if cfg!(windows) {
            assert!(tail.contains("bar:%ASH_PROC_PARENT_115%"), "tail: {tail}");
        } else {
            assert!(tail.contains("bar:"), "tail: {tail}");
        }
        assert_eq!(shell.get_env_var("ASH_PROC_PARENT_115").as_deref(), Some("keep"));
        assert_eq!(shell.get_env_var("ASH_PROC_CHILD_115"), None);
    }
}
