//! Phase 0B integration tests:
//! 1. `Command` trait `run_atom`-only implementation compatibility (default `run` shim).
//! 2. `cut`, `diff`, `fmt`, `paste`, `sort`, `split` relative path resolution via `Shell::cd()`.
//! 3. Sandbox enforcement (`SecurityPolicy::sandbox`) blocking reads outside allowed root.
//! 4. Streaming `paste` lockstep behavior and normal functional checks.

use ash_core::pipeline::AtomPipeline;
use ash_core::security::SecurityPolicy;
use auto_shell::cmd::parser::ParsedArgs;
use auto_shell::cmd::{Command, ShellContext, Signature};
use auto_shell::shell::Shell;
use miette::Result;

struct AtomOnlyEchoCommand;

impl Command for AtomOnlyEchoCommand {
    fn name(&self) -> &str {
        "atom_only_echo"
    }

    fn signature(&self) -> Signature {
        Signature::new("atom_only_echo", "Test command implementing only run_atom")
            .optional("msg", "Message to echo")
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        _input: AtomPipeline,
        _shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let msg = args.first().unwrap_or("default-atom");
        Ok(AtomPipeline::text(format!("atom:{msg}")))
    }
}

#[test]
fn command_implementing_only_run_atom_works_end_to_end() {
    let mut shell = Shell::new();
    shell.register_commands(vec![Box::new(AtomOnlyEchoCommand)]);
    let out = shell
        .execute("atom_only_echo hello")
        .expect("execute")
        .unwrap_or_default();
    assert_eq!(out.trim(), "atom:hello");
}

#[test]
fn file_commands_respect_shell_cd_and_streaming() {
    let base = std::env::temp_dir().join(format!("ash-096-cd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    std::fs::write(base.join("a.txt"), "1,alpha\n2,beta\n3,gamma\n").unwrap();
    std::fs::write(base.join("b.txt"), "1,alpha\n2,BETA\n3,gamma\n").unwrap();
    std::fs::write(base.join("nums.txt"), "10\n2\n30\n1\n").unwrap();
    std::fs::write(base.join("para.txt"), "hello world from ash streaming fmt\n").unwrap();

    let mut shell = Shell::new();
    shell.cd(&base.to_string_lossy()).expect("cd into temp dir");

    // cut -d , -f 2 a.txt
    let cut_out = shell.execute("cut a.txt -d , -f 2").unwrap().unwrap_or_default();
    assert_eq!(cut_out.lines().collect::<Vec<_>>(), vec!["alpha", "beta", "gamma"]);

    // diff -q a.txt b.txt
    let diff_out = shell.execute("diff -q a.txt b.txt").unwrap().unwrap_or_default();
    assert!(diff_out.contains("differ"), "expected differ: {diff_out}");

    // fmt -w 12 para.txt
    let fmt_out = shell.execute("fmt -w 12 para.txt").unwrap().unwrap_or_default();
    assert!(fmt_out.lines().count() >= 2, "expected wrapped lines: {fmt_out}");

    // paste -d : a.txt nums.txt (lockstep streaming)
    let paste_out = shell.execute("paste -d : a.txt nums.txt").unwrap().unwrap_or_default();
    let paste_lines: Vec<&str> = paste_out.lines().collect();
    assert_eq!(paste_lines[0], "1,alpha:10");
    assert_eq!(paste_lines[1], "2,beta:2");
    assert_eq!(paste_lines[3], ":1");

    // sort -n nums.txt
    let sort_out = shell.execute("sort -n nums.txt").unwrap().unwrap_or_default();
    assert_eq!(sort_out.lines().collect::<Vec<_>>(), vec!["1", "2", "10", "30"]);

    // split -l 2 nums.txt
    let split_out = shell.execute("split -l 2 nums.txt").unwrap().unwrap_or_default();
    assert!(split_out.contains("10") && split_out.contains("30"), "split: {split_out}");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn file_commands_enforce_sandbox_policy() {
    let base = std::env::temp_dir().join(format!("ash-096-sb-{}", std::process::id()));
    let allowed = base.join("allowed");
    let secret = base.join("secret.txt");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::write(&secret, "top-secret\n").unwrap();
    std::fs::write(allowed.join("ok.txt"), "ok\n").unwrap();

    let mut policy = SecurityPolicy::default();
    policy.sandbox_dir = Some(allowed.clone());

    let mut shell = Shell::new();
    shell.cd(&allowed.to_string_lossy()).unwrap();
    shell.set_policy(policy);

    let secret_str = secret.to_string_lossy().replace('\\', "/");
    for cmd in [
        format!("cut \"{secret_str}\" -f 1"),
        format!("diff ok.txt \"{secret_str}\""),
        format!("fmt \"{secret_str}\""),
        format!("paste ok.txt \"{secret_str}\""),
        format!("sort \"{secret_str}\""),
        format!("split -l 1 \"{secret_str}\""),
    ] {
        let res = shell.execute(&cmd);
        assert!(
            res.is_err(),
            "sandbox should deny outside read for `{cmd}`, got: {res:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&base);
}
