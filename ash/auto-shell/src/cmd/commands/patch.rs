//! `patch` command — deterministic single-occurrence (or `--all`) file
//! search-and-replace guarded by `SecurityPolicy` (PLAN-100).

use std::fs;
use std::path::Path;

use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Obj, Value};
use miette::{IntoDiagnostic, Result};
use serde::{Deserialize, Serialize};

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchResult {
    pub file: String,
    pub replacements: usize,
    pub dry_run: bool,
    pub bytes_before: usize,
    pub bytes_after: usize,
}

/// Apply deterministic search-and-replace to `resolved_path`.
pub fn apply_patch(
    resolved_path: &Path,
    old: &str,
    new: &str,
    replace_all: bool,
    dry_run: bool,
) -> Result<PatchResult> {
    if old.is_empty() {
        miette::bail!("patch: --old cannot be empty");
    }
    if !resolved_path.exists() {
        miette::bail!(
            "patch: {}: No such file or directory",
            resolved_path.display()
        );
    }
    let content = fs::read_to_string(resolved_path).into_diagnostic()?;
    let bytes_before = content.len();
    let count = content.matches(old).count();
    if count == 0 {
        miette::bail!(
            "patch: old pattern not found in '{}'",
            resolved_path.display()
        );
    }
    if count > 1 && !replace_all {
        miette::bail!(
            "patch: old pattern matched {count} times in '{}'; pass --all or provide more context",
            resolved_path.display()
        );
    }

    let updated = if replace_all {
        content.replace(old, new)
    } else {
        content.replacen(old, new, 1)
    };
    let bytes_after = updated.len();
    if !dry_run {
        fs::write(resolved_path, updated.as_bytes()).into_diagnostic()?;
    }

    Ok(PatchResult {
        file: resolved_path.display().to_string(),
        replacements: if replace_all { count } else { 1 },
        dry_run,
        bytes_before,
        bytes_after,
    })
}

pub struct PatchCommand;

impl Command for PatchCommand {
    fn name(&self) -> &str {
        "patch"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "patch",
            "Deterministic file edit with uniqueness check and SecurityPolicy enforcement",
        )
        .required("file", "Target file path")
        .option("old", "Exact text to replace (must match uniquely unless --all)")
        .option("new", "Replacement text")
        .flag("all", "Replace all occurrences instead of requiring unique match")
        .flag("dry-run", "Validate and compute diff size without modifying the file")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        _input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let Some(file_arg) = args.positionals.first() else {
            miette::bail!("patch: missing required <file>");
        };
        let Some(old) = args.get_option("old") else {
            miette::bail!("patch: missing required --old <text>");
        };
        let Some(new) = args.get_option("new") else {
            miette::bail!("patch: missing required --new <text>");
        };

        let resolved = shell.resolve_path(file_arg, true)?;
        let res = apply_patch(
            &resolved,
            old,
            new,
            args.has_flag("all"),
            args.has_flag("dry-run"),
        )?;

        let mut obj = Obj::new();
        obj.set("file", Value::str(res.file));
        obj.set("replacements", Value::Int(res.replacements as i32));
        obj.set("dry_run", Value::Bool(res.dry_run));
        obj.set("bytes_before", Value::Int(res.bytes_before as i32));
        obj.set("bytes_after", Value::Int(res.bytes_after as i32));
        Ok(PipelineData::from_value(Value::Obj(Box::new(obj))))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let data = self.run(
            args,
            crate::cmd::pipeline_convert::atom_to_pipeline_data(input),
            shell,
        )?;
        match data {
            PipelineData::Value(val) => {
                Ok(AtomPipeline::from_atom(Atom::new(val, AtomType::Record)))
            }
            _ => Ok(AtomPipeline::empty()),
        }
    }
}
