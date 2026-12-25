//! stat command - Display file status
//!
//! Shows metadata about a file: size, type, timestamps, permissions.

use crate::cmd::{Command, Signature};
use crate::cmd::parser::ParsedArgs;
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Value, Obj};
use miette::{IntoDiagnostic, Result};

pub struct StatCommand;

impl Command for StatCommand {
    fn name(&self) -> &str {
        "stat"
    }

    fn signature(&self) -> Signature {
        Signature::new("stat", "Display file status")
            .required("file", "File to inspect")
            .flag_with_short("format", 'f', "Custom format string (stub)")
            .flag_with_short(
                "no-follow",
                'L',
                "Inspect symlink or Windows reparse point itself without following",
            )
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let path_arg = args.first()
            .ok_or_else(|| miette::miette!("stat: missing file argument"))?;

        let no_follow = args.has_flag("no-follow");
        let path = if no_follow {
            shell.resolve_path_no_follow(path_arg)?
        } else {
            shell.resolve_path(path_arg, false)?
        };
        let metadata = if no_follow {
            std::fs::symlink_metadata(&path)
        } else {
            std::fs::metadata(&path)
        }
        .into_diagnostic()
        .map_err(|e| miette::miette!("stat: cannot stat '{}': {}", path_arg, e))?;

        let (is_reparse, is_symlink, reparse_kind) = super::reparse::inspect_reparse(&metadata);
        let file_type = if no_follow && is_reparse {
            reparse_kind
        } else if metadata.is_dir() {
            "directory"
        } else if is_symlink {
            "symlink"
        } else {
            "file"
        };

        let size = metadata.len();

        let modified_epoch = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let modified = modified_epoch
            .map(|secs| {
                chrono::DateTime::from_timestamp(secs, 0)
                    .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_else(|| secs.to_string())
            })
            .unwrap_or_else(|| "unknown".to_string());

        let created_epoch = metadata
            .created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        let created = created_epoch
            .map(|secs| {
                chrono::DateTime::from_timestamp(secs, 0)
                    .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_else(|| secs.to_string())
            })
            .unwrap_or_else(|| "unknown".to_string());

        #[cfg(unix)]
        let (permissions, readonly) = {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode();
            (format!("{:o}", mode & 0o777), mode & 0o200 == 0)
        };

        #[cfg(windows)]
        let (permissions, readonly) = {
            let ro = metadata.permissions().readonly();
            (if ro { "read-only".to_string() } else { "read-write".to_string() }, ro)
        };

        let mut obj = Obj::new();
        obj.set("name", Value::str(path_arg));
        obj.set("size", Value::I64(size as i64));
        obj.set("type", Value::str(file_type));
        obj.set("modified", Value::str(&modified));
        obj.set(
            "modified_epoch",
            modified_epoch.map(Value::I64).unwrap_or(Value::Nil),
        );
        obj.set("created", Value::str(&created));
        obj.set(
            "created_epoch",
            created_epoch.map(Value::I64).unwrap_or(Value::Nil),
        );
        obj.set("permissions", Value::str(&permissions));
        obj.set("readonly", Value::Bool(readonly));
        obj.set("is_reparse", Value::Bool(is_reparse));

        Ok(AtomPipeline::from_atom(Atom::new(Value::Obj(Box::new(obj)), AtomType::Record)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stat_command_name() {
        let cmd = StatCommand;
        assert_eq!(cmd.name(), "stat");
    }

    #[test]
    fn test_stat_signature() {
        let cmd = StatCommand;
        let sig = cmd.signature();
        assert_eq!(sig.name, "stat");
        assert!(sig.arguments.iter().any(|a| a.name == "file" && a.required));
    }

    #[test]
    fn stat_includes_epoch_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.txt");
        std::fs::write(&file, "abc").unwrap();
        let file_s = file.to_string_lossy().replace('\\', "/");

        let mut shell = crate::shell::Shell::new();
        let sig = StatCommand.signature();
        let parsed = crate::cmd::parser::parse_args(&sig, &[file_s]).unwrap();
        let obj = match StatCommand.run_atom(&parsed, AtomPipeline::Empty, &mut shell).unwrap() {
            AtomPipeline::Atom(a) => match a.value {
                Value::Obj(o) => *o,
                _ => panic!("expected record"),
            },
            _ => panic!("expected atom"),
        };
        let modified_epoch = match obj.get("modified_epoch") {
            Some(Value::I64(n)) => n,
            other => panic!("expected I64 modified_epoch, got {other:?}"),
        };
        assert!(modified_epoch > 1_000_000_000);
        let expected_fmt = chrono::DateTime::from_timestamp(modified_epoch, 0)
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        assert_eq!(obj.get("modified").unwrap().to_astr().as_str(), expected_fmt);
    }
}
