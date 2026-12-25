//! `write-file` command — safe, sandbox-checked file writing for scripts (Design 044 / PLAN-111).

use std::io::Write;

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Obj, Value};
use miette::{IntoDiagnostic, Result};

pub struct WriteFileCommand;

impl Command for WriteFileCommand {
    fn name(&self) -> &str {
        "write-file"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "write-file",
            "Write text or an environment variable to a file (enforces path policy)",
        )
        .required("path", "Target file path")
        .option("from-env", "Read file content from the named environment/shell variable")
        .option("text", "Literal text to write")
        .flag("append", "Append instead of truncating")
        .flag("mkdir", "Create missing parent directories")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let path_arg = args
            .first()
            .ok_or_else(|| miette::miette!("write-file: missing path operand"))?;
        let target = shell.resolve_path(path_arg, true)?;

        let content = if let Some(var_name) = args.get_option("from-env") {
            shell
                .get_env_var(var_name)
                .ok_or_else(|| miette::miette!("write-file: environment variable '{var_name}' is not set"))?
        } else if let Some(text) = args.get_option("text") {
            text.clone()
        } else {
            pipeline_to_text(input)?
        };

        if args.has_flag("mkdir") {
            if let Some(parent) = target.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .into_diagnostic()
                        .map_err(|e| miette::miette!("write-file: cannot create parent '{}': {e}", parent.display()))?;
                }
            }
        }

        let bytes = content.as_bytes();
        if args.has_flag("append") {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&target)
                .into_diagnostic()
                .map_err(|e| miette::miette!("write-file: cannot open '{}': {e}", target.display()))?;
            file.write_all(bytes)
                .into_diagnostic()
                .map_err(|e| miette::miette!("write-file: write failed '{}': {e}", target.display()))?;
        } else {
            std::fs::write(&target, bytes)
                .into_diagnostic()
                .map_err(|e| miette::miette!("write-file: write failed '{}': {e}", target.display()))?;
        }

        let display_path = target.to_string_lossy().replace('\\', "/");
        let mut obj = Obj::new();
        obj.set("path", Value::str(&display_path));
        obj.set("bytes", Value::I64(bytes.len() as i64));
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Obj(Box::new(obj)),
            AtomType::Record,
        )))
    }
}

fn pipeline_to_text(input: AtomPipeline) -> Result<String> {
    match input {
        AtomPipeline::Empty => Ok(String::new()),
        AtomPipeline::Text(t) => Ok(t),
        AtomPipeline::Atom(a) => Ok(match a.value {
            Value::Str(s) => s.to_string(),
            other => other.to_string(),
        }),
        AtomPipeline::ExternalStream(es) => Ok(es.read_all().unwrap_or_default()),
        AtomPipeline::Stream(mut s) => Ok(s
            .collect_remaining()
            .into_iter()
            .map(|a| a.value.to_string())
            .collect::<Vec<_>>()
            .join("\n")),
        _ => miette::bail!("write-file: unsupported pipeline input"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    #[test]
    fn write_file_from_env_mkdir_append_and_readonly() {
        let dir = std::env::temp_dir().join(format!("ash-plan111-wf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("nested/out.txt");
        let file_s = file.to_string_lossy().replace('\\', "/");

        let mut shell = Shell::new();
        shell.set_env_var("WF_BODY", "line1\nline2\n");
        let sig = WriteFileCommand.signature();
        let p = crate::cmd::parser::parse_args(
            &sig,
            &[file_s.clone(), "--from-env".into(), "WF_BODY".into(), "--mkdir".into()],
        )
        .unwrap();
        WriteFileCommand.run_atom(&p, AtomPipeline::Empty, &mut shell).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "line1\nline2\n");

        let p2 = crate::cmd::parser::parse_args(
            &sig,
            &[file_s.clone(), "--text".into(), "line3\n".into(), "--append".into()],
        )
        .unwrap();
        WriteFileCommand.run_atom(&p2, AtomPipeline::Empty, &mut shell).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "line1\nline2\nline3\n");

        let mut ro = ash_core::security::SecurityPolicy::default();
        ro.read_only = true;
        shell.set_policy(ro);
        assert!(WriteFileCommand.run_atom(&p2, AtomPipeline::Empty, &mut shell).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
