//! `lock` command — script-scoped cross-platform advisory file locking (Design 044 / PLAN-114).

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;

pub struct LockCommand;

impl Command for LockCommand {
    fn name(&self) -> &str {
        "lock"
    }

    fn signature(&self) -> Signature {
        Signature::new("lock", "Acquire or release script-scoped advisory file locks")
            .passthrough_flags()
            .extra_help(
                "SUBCOMMANDS:\n\
                 \x20 acquire <path> [--timeout <ms>]  Acquire an exclusive lock (default timeout: 5000ms)\n\
                 \x20 release <id_or_path>             Release a held lock by id or path\n\
                 \x20 list                             List locks held by this session",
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
            "acquire" => {
                let mut path: Option<&str> = None;
                let mut timeout_ms: u64 = 5000;
                let mut i = 0;
                while i < rest.len() {
                    let tok = rest[i].as_str();
                    if tok == "--timeout" {
                        let raw = rest
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("lock acquire: --timeout requires milliseconds"))?;
                        timeout_ms = raw
                            .parse::<u64>()
                            .map_err(|_| miette::miette!("lock acquire: invalid --timeout '{raw}'"))?;
                        i += 2;
                        continue;
                    }
                    if let Some(raw) = tok.strip_prefix("--timeout=") {
                        timeout_ms = raw
                            .parse::<u64>()
                            .map_err(|_| miette::miette!("lock acquire: invalid --timeout '{raw}'"))?;
                        i += 1;
                        continue;
                    }
                    if path.is_none() {
                        path = Some(tok);
                        i += 1;
                        continue;
                    }
                    miette::bail!("lock acquire: unexpected argument '{tok}'");
                }
                let path = path.ok_or_else(|| miette::miette!("lock acquire: missing path operand"))?;
                let info = shell.lock_acquire(path, timeout_ms)?;
                let mut obj = Obj::new();
                obj.set("id", Value::I64(info.id as i64));
                obj.set("path", Value::str(&info.path));
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Obj(Box::new(obj)),
                    AtomType::Record,
                )))
            }
            "release" => {
                let target = rest
                    .first()
                    .ok_or_else(|| miette::miette!("lock release: missing id or path operand"))?;
                let released = shell.lock_release(target);
                let mut obj = Obj::new();
                obj.set("released", Value::Bool(released));
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Obj(Box::new(obj)),
                    AtomType::Record,
                )))
            }
            "list" => {
                let rows = shell
                    .lock_list()
                    .into_iter()
                    .map(|info| {
                        let mut obj = Obj::new();
                        obj.set("id", Value::I64(info.id as i64));
                        obj.set("path", Value::str(&info.path));
                        Value::Obj(Box::new(obj))
                    })
                    .collect();
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(Array::from_vec(rows)),
                    AtomType::Table,
                )))
            }
            other => miette::bail!("lock: unknown subcommand '{other}'. Use: acquire, release, list"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run(shell: &mut Shell, raw: &[&str]) -> Result<AtomPipeline> {
        let sig = LockCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned)?;
        LockCommand.run_atom(&parsed, AtomPipeline::Empty, shell)
    }

    #[test]
    fn lock_command_acquire_list_release_and_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let lock_file = dir.path().join("policy.lock");
        let lock_s = lock_file.to_string_lossy().replace('\\', "/");

        let mut shell = Shell::new();
        let res = run(&mut shell, &["acquire", &lock_s, "--timeout", "500"]).unwrap();
        let id = match res {
            AtomPipeline::Atom(a) => match a.value {
                Value::Obj(o) => o.get("id").unwrap().to_string(),
                _ => panic!("expected record"),
            },
            _ => panic!("expected atom"),
        };

        let listed = run(&mut shell, &["list"]).unwrap();
        match listed {
            AtomPipeline::Atom(a) => match a.value {
                Value::Array(arr) => assert_eq!(arr.len(), 1),
                _ => panic!("expected table"),
            },
            _ => panic!("expected atom"),
        }

        let rel = run(&mut shell, &["release", &id]).unwrap();
        match rel {
            AtomPipeline::Atom(a) => match a.value {
                Value::Obj(o) => assert_eq!(o.get("released"), Some(Value::Bool(true))),
                _ => panic!("expected record"),
            },
            _ => panic!("expected atom"),
        }

        let mut ro = ash_core::security::SecurityPolicy::default();
        ro.read_only = true;
        shell.set_policy(ro);
        assert!(run(&mut shell, &["acquire", &lock_s]).is_err());
    }
}
