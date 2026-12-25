//! `hash` command — streaming SHA-256 hashing for files, text, and pipelines (Design 044 / PLAN-113).

use std::io::Read;

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, ShellContext, Signature};
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::Value;
use miette::{IntoDiagnostic, Result};
use sha2::{Digest, Sha256};

pub struct HashCommand;

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sha256_file(path: &std::path::Path) -> Result<String> {
    let mut file = std::fs::File::open(path)
        .into_diagnostic()
        .map_err(|e| miette::miette!("hash: cannot open '{}': {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .into_diagnostic()
            .map_err(|e| miette::miette!("hash: read failed '{}': {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    to_hex(&hasher.finalize())
}

fn pipeline_to_bytes(input: AtomPipeline) -> Result<Vec<u8>> {
    match input {
        AtomPipeline::Empty => miette::bail!(
            "hash: missing input (provide <path>, --text <STR>, or pipe input)"
        ),
        AtomPipeline::Text(t) => Ok(t.into_bytes()),
        AtomPipeline::Atom(a) => Ok(match a.value {
            Value::Str(s) => s.as_bytes().to_vec(),
            other => other.to_string().into_bytes(),
        }),
        AtomPipeline::ExternalStream(es) => Ok(es.read_all().unwrap_or_default().into_bytes()),
        AtomPipeline::Stream(mut s) => Ok(s
            .collect_remaining()
            .into_iter()
            .map(|a| a.value.to_astr().to_string())
            .collect::<Vec<_>>()
            .join("\n")
            .into_bytes()),
        _ => miette::bail!("hash: unsupported pipeline input"),
    }
}

impl Command for HashCommand {
    fn name(&self) -> &str {
        "hash"
    }

    fn signature(&self) -> Signature {
        Signature::new("hash", "Compute cryptographic hash digest (sha256)")
            .required("algo", "Hash algorithm: sha256")
            .optional("path", "File path to hash (omit to hash --text or pipeline input)")
            .option("text", "Literal UTF-8 string to hash")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let algo = args
            .first()
            .ok_or_else(|| miette::miette!("hash: missing algorithm (supported: sha256)"))?;
        if !matches!(algo.to_ascii_lowercase().as_str(), "sha256" | "sha-256") {
            miette::bail!("hash: unsupported algorithm '{algo}' (supported: sha256)");
        }

        let text_opt = args.get_option("text");
        let path_opt = args.get_positional(1);
        if text_opt.is_some() && path_opt.is_some() {
            miette::bail!("hash: --text cannot be combined with a file path operand");
        }

        let hex = if let Some(text) = text_opt {
            sha256_bytes(text.as_bytes())
        } else if let Some(path_arg) = path_opt {
            let target = shell.resolve_path(path_arg, false)?;
            sha256_file(&target)?
        } else {
            let bytes = pipeline_to_bytes(input)?;
            sha256_bytes(&bytes)
        };

        Ok(AtomPipeline::from_atom(Atom::new(
            Value::str(&hex),
            AtomType::Text,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn run(shell: &mut Shell, raw: &[&str], input: AtomPipeline) -> Result<String> {
        let sig = HashCommand.signature();
        let owned: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        let parsed = crate::cmd::parser::parse_args(&sig, &owned)?;
        let out = HashCommand.run_atom(&parsed, input, shell)?;
        Ok(match out {
            AtomPipeline::Atom(a) => a.value.to_astr().to_string(),
            _ => panic!("unexpected non-atom output"),
        })
    }

    #[test]
    fn hash_sha256_text_file_and_pipeline() {
        let mut shell = Shell::new();
        assert_eq!(
            run(&mut shell, &["sha256", "--text", ""], AtomPipeline::Empty).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            run(&mut shell, &["SHA-256", "--text", "hello"], AtomPipeline::Empty).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(
            run(&mut shell, &["sha256"], AtomPipeline::Text("hello".into())).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, b"hello").unwrap();
        let file_s = file.to_string_lossy().replace('\\', "/");
        assert_eq!(
            run(&mut shell, &["sha256", &file_s], AtomPipeline::Empty).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn hash_rejects_bad_algo_missing_file_and_empty_input() {
        let mut shell = Shell::new();
        assert!(run(&mut shell, &["md5", "--text", "hi"], AtomPipeline::Empty).is_err());
        assert!(run(&mut shell, &["sha256"], AtomPipeline::Empty).is_err());
        assert!(run(&mut shell, &["sha256", "--text", "hi", "somefile.txt"], AtomPipeline::Empty).is_err());
        assert!(run(
            &mut shell,
            &["sha256", "nonexistent-file-plan113.bin"],
            AtomPipeline::Empty
        )
        .is_err());
    }
}
