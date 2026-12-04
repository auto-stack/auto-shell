//! Structured `history` command (PLAN-090 T-01).
//!
//! Queries the active `HistoryStore` (SQLite) and emits an `AtomType::Table`
//! of records with fields: `id`, `command`, `cwd`, `exit_code`, `duration_ms`,
//! `session_id`, `timestamp` — ready for `history | filter .exit_code != 0`.

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::Result;

pub struct HistoryCommand;

impl Command for HistoryCommand {
    fn name(&self) -> &str {
        "history"
    }

    fn signature(&self) -> Signature {
        Signature::new("history", "Query structured command history")
            .option_with_short("n", 'n', "Maximum number of entries to return")
            .flag_with_short("session", 's', "Only show entries from the current session")
            .flag_with_short("failed", 'f', "Only show entries with non-zero exit_code")
            .flag_with_short("cwd", 'c', "Only show entries from the current directory")
            .optional("query", "Substring filter on command text")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        _input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let Some(store) = shell.history_store() else {
            return Ok(PipelineData::from_value(Value::Array(Array::new())));
        };

        let limit = args
            .get_option("n")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .max(1);
        let filter_failed = args.has_flag("failed");
        let filter_cwd = if args.has_flag("cwd") {
            Some(shell.pwd().to_string_lossy().into_owned())
        } else {
            None
        };
        let filter_session = if args.has_flag("session") {
            shell.history_session_id()
        } else {
            None
        };
        let query = args.first();

        let fetch_limit = if filter_failed { limit * 5 } else { limit };
        let entries = store.search(
            None,
            query,
            filter_cwd.as_deref(),
            filter_session,
            fetch_limit,
            false,
        );

        let mut rows = Array::new();
        for entry in entries {
            if filter_failed && matches!(entry.exit_status, None | Some(0)) {
                continue;
            }
            let mut obj = Obj::new();
            obj.set("id", Value::Int(entry.id as i32));
            obj.set("command", Value::str(&entry.command));
            obj.set(
                "cwd",
                entry
                    .cwd
                    .as_deref()
                    .map(Value::str)
                    .unwrap_or(Value::Nil),
            );
            obj.set(
                "exit_code",
                entry
                    .exit_status
                    .map(Value::Int)
                    .unwrap_or(Value::Nil),
            );
            obj.set(
                "duration_ms",
                entry
                    .duration_ms
                    .map(|d| Value::Int(d as i32))
                    .unwrap_or(Value::Nil),
            );
            obj.set(
                "session_id",
                entry
                    .session_id
                    .map(|s| Value::Int(s as i32))
                    .unwrap_or(Value::Nil),
            );
            obj.set("timestamp", Value::str(&format_ts(entry.timestamp_ms)));
            rows.push(Value::Obj(Box::new(obj)));
            if rows.len() >= limit {
                break;
            }
        }

        Ok(PipelineData::from_value(Value::Array(rows)))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let data = self.run(args, PipelineData::from_value(Value::Nil), shell)?;
        let _ = input;
        let val = match data {
            PipelineData::Value(v) => v,
            PipelineData::Text(s) => Value::str(&s),
        };
        Ok(AtomPipeline::from_atom(Atom::new(val, AtomType::Table)))
    }
}

fn format_ts(ts_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts_ms)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| ts_ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history_store::{HistoryEntry, HistoryStore};

    struct TestCtx {
        store: HistoryStore,
        cwd: std::path::PathBuf,
        reg: crate::cmd::CommandRegistry,
    }

    impl ShellContext for TestCtx {
        fn pwd(&self) -> std::path::PathBuf {
            self.cwd.clone()
        }
        fn resolve_path(&self, arg: &str, _for_write: bool) -> Result<std::path::PathBuf> {
            Ok(self.cwd.join(arg))
        }
        fn is_pipeline_last(&self) -> bool {
            true
        }
        fn registry(&self) -> &crate::cmd::CommandRegistry {
            &self.reg
        }
        fn execute(&mut self, _input: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn cd(&mut self, _path: &str) -> Result<()> {
            Ok(())
        }
        fn execute_script_file(&mut self, _path: &std::path::Path) -> Result<()> {
            Ok(())
        }
        fn pager_hook(&self) -> Option<&dyn crate::shell::PagerHook> {
            None
        }
        fn history_store(&self) -> Option<&HistoryStore> {
            Some(&self.store)
        }
        fn history_session_id(&self) -> Option<i64> {
            Some(9)
        }
    }

    #[test]
    fn history_command_returns_structured_table_and_filters_failed() {
        let store = HistoryStore::open_in_memory().unwrap();
        let mut e1 = HistoryEntry::new("ls");
        e1.exit_status = Some(0);
        e1.session_id = Some(9);
        store.save(&e1).unwrap();

        let mut e2 = HistoryEntry::new("cargo bad");
        e2.exit_status = Some(101);
        e2.session_id = Some(9);
        store.save(&e2).unwrap();

        let mut ctx = TestCtx {
            store,
            cwd: std::path::PathBuf::from("."),
            reg: crate::cmd::CommandRegistry::new(),
        };

        let cmd = HistoryCommand;
        let mut args = ParsedArgs::new();
        args.flags.insert("failed".to_string(), true);
        let out = cmd.run_atom(&args, AtomPipeline::Empty, &mut ctx).unwrap();
        let atom = match out {
            AtomPipeline::Atom(a) => a,
            _ => panic!("expected AtomPipeline::Atom"),
        };
        assert_eq!(atom.atom_type, AtomType::Table);
        let arr = match atom.value {
            Value::Array(a) => a,
            other => panic!("expected array, got {other:?}"),
        };
        assert_eq!(arr.len(), 1);
        let obj = match &arr[0] {
            Value::Obj(o) => o,
            other => panic!("expected obj, got {other:?}"),
        };
        assert_eq!(obj.get("command").unwrap().as_str(), "cargo bad");
        assert_eq!(obj.get("exit_code").unwrap(), Value::Int(101));
    }
}
