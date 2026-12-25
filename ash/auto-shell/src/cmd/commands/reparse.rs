//! `reparse` command — non-following symlink/junction detection & scanning (Design 044 / PLAN-111).

use std::path::{Path, PathBuf};

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use miette::{IntoDiagnostic, Result};

pub struct ReparseCommand;

impl Command for ReparseCommand {
    fn name(&self) -> &str {
        "reparse"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "reparse",
            "Inspect or scan symlinks and Windows junctions without following them",
        )
        .required("subcommand", "check | scan")
        .required("path", "Path to inspect or directory tree to scan")
        .option("limit", "Maximum number of entries to return from scan")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let sub = args
            .first()
            .ok_or_else(|| miette::miette!("reparse: missing subcommand (check | scan)"))?;
        let path_arg = args
            .second()
            .ok_or_else(|| miette::miette!("reparse {sub}: missing path operand"))?;
        let target = shell.resolve_path_no_follow(path_arg)?;

        match sub {
            "check" => Ok(AtomPipeline::from_atom(Atom::new(
                check_path(&target)?,
                AtomType::Record,
            ))),
            "scan" => {
                let limit = match args.get_option("limit") {
                    Some(s) => Some(
                        s.parse::<usize>()
                            .map_err(|_| miette::miette!("reparse scan: invalid --limit '{s}'"))?,
                    ),
                    None => None,
                };
                let hits = scan_reparse_points(&target, limit)?;
                let values = hits
                    .into_iter()
                    .map(|(p, kind)| {
                        let mut obj = Obj::new();
                        obj.set("path", Value::str(&display_path(&p)));
                        obj.set("kind", Value::str(kind));
                        Value::Obj(Box::new(obj))
                    })
                    .collect();
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(Array { values }),
                    AtomType::Table,
                )))
            }
            other => miette::bail!("reparse: unknown subcommand '{other}'. Use: check, scan"),
        }
    }
}

pub(crate) fn inspect_reparse(meta: &std::fs::Metadata) -> (bool, bool, &'static str) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        let attrs = meta.file_attributes();
        let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        let is_symlink = meta.file_type().is_symlink();
        let kind = if is_symlink {
            "symlink"
        } else if is_reparse && meta.is_dir() {
            "junction"
        } else if is_reparse {
            "reparse"
        } else {
            "regular"
        };
        (is_reparse, is_symlink, kind)
    }
    #[cfg(not(windows))]
    {
        let is_symlink = meta.file_type().is_symlink();
        let kind = if is_symlink { "symlink" } else { "regular" };
        (is_symlink, is_symlink, kind)
    }
}

fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    {
        let stripped = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{}", rest)
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            s.into_owned()
        };
        stripped.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

fn check_path(path: &Path) -> Result<Value> {
    let mut obj = Obj::new();
    obj.set("path", Value::str(&display_path(path)));
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            let (is_reparse, is_symlink, kind) = inspect_reparse(&meta);
            obj.set("exists", Value::Bool(true));
            obj.set("is_reparse", Value::Bool(is_reparse));
            obj.set("is_symlink", Value::Bool(is_symlink));
            obj.set("is_dir", Value::Bool(meta.is_dir()));
            obj.set("kind", Value::str(kind));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            obj.set("exists", Value::Bool(false));
            obj.set("is_reparse", Value::Bool(false));
            obj.set("is_symlink", Value::Bool(false));
            obj.set("is_dir", Value::Bool(false));
            obj.set("kind", Value::str("missing"));
        }
        Err(e) => {
            return Err(e)
                .into_diagnostic()
                .map_err(|err| miette::miette!("reparse check: '{}': {err}", path.display()));
        }
    }
    Ok(Value::Obj(Box::new(obj)))
}

fn scan_reparse_points(root: &Path, limit: Option<usize>) -> Result<Vec<(PathBuf, &'static str)>> {
    let root_meta = std::fs::symlink_metadata(root)
        .into_diagnostic()
        .map_err(|e| miette::miette!("reparse scan: path not found '{}': {e}", root.display()))?;

    let mut found = Vec::new();
    if limit == Some(0) {
        return Ok(found);
    }
    let (root_reparse, _, root_kind) = inspect_reparse(&root_meta);
    if root_reparse {
        found.push((root.to_path_buf(), root_kind));
        return Ok(found);
    }
    if !root_meta.is_dir() {
        return Ok(found);
    }

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let entry_path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
                continue;
            };
            let (is_reparse, _, kind) = inspect_reparse(&meta);
            if is_reparse {
                found.push((entry_path, kind));
                if let Some(max) = limit {
                    if found.len() >= max {
                        return Ok(found);
                    }
                }
            } else if meta.is_dir() {
                stack.push(entry_path);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_and_scan_clean_and_missing_paths() {
        let dir = std::env::temp_dir().join(format!("ash-plan111-rp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file.txt"), "ok").unwrap();

        let missing = dir.join("nope");
        let Value::Obj(obj) = check_path(&missing).unwrap() else {
            panic!("expected Obj");
        };
        assert_eq!(obj.get("exists"), Some(Value::Bool(false)));
        assert_eq!(obj.get("kind"), Some(Value::str("missing")));

        let hits = scan_reparse_points(&dir, None).unwrap();
        assert!(hits.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
