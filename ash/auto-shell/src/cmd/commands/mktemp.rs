//! `mktemp` command — create temporary files or directories safely (Design 044 / PLAN-113).

use std::path::PathBuf;

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::{IntoDiagnostic, Result};

pub struct MktempCommand;

fn normalize_path(path: PathBuf) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let raw = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let raw = raw.into_owned();
    raw.replace('\\', "/")
}

fn validate_prefix(prefix: &str) -> Result<()> {
    if prefix.contains('/') || prefix.contains('\\') || prefix.contains("..") || prefix.contains('\0')
    {
        miette::bail!(
            "mktemp: invalid --prefix '{prefix}' (must not contain path separators, '..', or NUL)"
        );
    }
    Ok(())
}

impl Command for MktempCommand {
    fn name(&self) -> &str {
        "mktemp"
    }

    fn signature(&self) -> Signature {
        Signature::new("mktemp", "Create a temporary file or directory")
            .flag_with_short("dir", 'd', "Create a temporary directory instead of a file")
            .option("prefix", "Filename prefix (default: ash-tmp-)")
            .option("parent", "Parent directory (default: OS temp dir)")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let prefix = args
            .get_option("prefix")
            .map(String::as_str)
            .unwrap_or("ash-tmp-");
        validate_prefix(prefix)?;

        let default_parent = std::env::temp_dir().to_string_lossy().into_owned();
        let parent_arg = args
            .get_option("parent")
            .map(String::as_str)
            .unwrap_or(&default_parent);
        let parent = shell.resolve_path(parent_arg, true)?;
        if !parent.is_dir() {
            miette::bail!(
                "mktemp: parent directory does not exist: '{}'",
                parent.display()
            );
        }

        let created = if args.has_flag("dir") {
            tempfile::Builder::new()
                .prefix(prefix)
                .tempdir_in(&parent)
                .into_diagnostic()
                .map_err(|e| miette::miette!("mktemp: failed to create temp dir: {e}"))?
                .keep()
        } else {
            let (_file, path) = tempfile::Builder::new()
                .prefix(prefix)
                .tempfile_in(&parent)
                .into_diagnostic()
                .map_err(|e| miette::miette!("mktemp: failed to create temp file: {e}"))?
                .keep()
                .map_err(|e| miette::miette!("mktemp: failed to persist temp file: {}", e.error))?;
            path
        };

        let normalized = normalize_path(created);
        Ok(AtomPipeline::from_atom(Atom::new(
            Value::str(&normalized),
            AtomType::Text,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run(shell: &mut Shell, raw: &[&str]) -> Result<String> {
        let sig = MktempCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned)?;
        let out = MktempCommand.run_atom(&parsed, AtomPipeline::Empty, shell)?;
        Ok(match out {
            AtomPipeline::Atom(a) => a.value.to_astr().to_string(),
            _ => panic!("unexpected non-atom output"),
        })
    }

    #[test]
    fn mktemp_file_dir_prefix_and_guards() {
        let parent = tempfile::tempdir().unwrap();
        let parent_s = parent.path().to_string_lossy().replace('\\', "/");
        let mut shell = Shell::new();

        let file_s = run(&mut shell, &["--parent", &parent_s, "--prefix", "f-"]).unwrap();
        assert!(!file_s.starts_with(r"\\?\"));
        assert!(!file_s.contains('\\'));
        let file = std::path::Path::new(&file_s);
        assert!(file.is_file());
        assert!(file.file_name().unwrap().to_string_lossy().starts_with("f-"));

        let dir_s = run(&mut shell, &["-d", "--parent", &parent_s, "--prefix", "d-"]).unwrap();
        let dir = std::path::Path::new(&dir_s);
        assert!(dir.is_dir());
        assert!(dir.file_name().unwrap().to_string_lossy().starts_with("d-"));

        assert!(run(&mut shell, &["--prefix", "../escape"]).is_err());
        assert!(run(&mut shell, &["--prefix", "a/b"]).is_err());
        assert!(run(&mut shell, &["--prefix", r"a\b"]).is_err());

        let mut ro = ash_core::security::SecurityPolicy::default();
        ro.read_only = true;
        shell.set_policy(ro);
        assert!(run(&mut shell, &["--parent", &parent_s]).is_err());
    }
}
