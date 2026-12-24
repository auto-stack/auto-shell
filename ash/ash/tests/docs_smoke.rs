//! PLAN-107: Documentation CLI smoke checks.
//!
//! Guards against stale or phantom `ash` CLI flags, subcommands, and command
//! catalog entries across user/agent documentation and skills.

use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ash-docs-smoke-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir for docs_smoke");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repo root from CARGO_MANIFEST_DIR")
}

fn ash_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ash")
}

/// Split a shell command line into tokens respecting simple quotes and stripping
/// trailing `# comment` annotations.
fn tokenize_doc_cmd(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '#' if !in_token => break,
                '|' if !in_token => break,
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                c => {
                    cur.push(c);
                    in_token = true;
                }
            },
        }
    }
    if in_token {
        tokens.push(cur);
    }
    tokens
}

fn extract_ash_invocations(content: &str) -> Vec<(usize, String)> {
    let mut results = Vec::new();
    let mut in_fence = false;

    for (idx, raw) in content.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            continue;
        }
        let stripped = trimmed
            .strip_prefix("$ ")
            .or_else(|| trimmed.strip_prefix("> "))
            .unwrap_or(trimmed);
        if stripped == "ash" || stripped.starts_with("ash ") {
            results.push((idx + 1, stripped.to_string()));
        }
    }
    results
}

fn is_placeholder(tok: &str) -> bool {
    tok.starts_with('<')
        || tok.starts_with('[')
        || tok == "/"
        || tok == "|"
        || tok.ends_with(".ash")
        || tok.ends_with(".at")
}

#[test]
fn docs_cli_invocations_match_real_cli() {
    let root = repo_root();
    let docs = [
        "README.md",
        "docs/for-agents.md",
        "docs/for-developers.md",
        "docs/installation.md",
        "docs/quickstart.md",
        "docs/bash-to-ash.md",
        "docs/plugin-development.md",
        "skills/ash-shell/SKILL.md",
        "skills/ash-scripting/SKILL.md",
    ];

    // Authoritative flags from ash/ash/src/main.rs
    let top_value_flags: HashSet<&str> = [
        "-c",
        "--allow",
        "--deny",
        "--audit",
        "--sandbox",
        "--writable",
        "--policy-file",
        "--script-engine",
    ]
    .into_iter()
    .collect();
    let top_bool_flags: HashSet<&str> = [
        "-s",
        "-l",
        "--login",
        "-h",
        "--help",
        "-v",
        "--version",
        "--json",
        "--result-json",
        "--bash-compat",
        "--private",
        "--no-exec",
        "--no-network",
        "--dry-run",
        "--read-only",
    ]
    .into_iter()
    .collect();
    let top_subcommands: HashSet<&str> = ["plugin", "ask", "agent"].into_iter().collect();

    // Authoritative subcommands/flags from ash/auto-shell/src/agent/mod.rs
    let agent_subcommands: HashSet<&str> = [
        "run",
        "check",
        "read-output",
        "checkpoint",
        "describe-tools",
        "describe-policy",
        "serve",
        "-h",
        "--help",
    ]
    .into_iter()
    .collect();
    let agent_flags: HashSet<&str> = [
        "--format",
        "--track-side-effects",
        "--max-output-bytes",
        "--max-lines",
        "--timeout-ms",
        "--idle-timeout-ms",
        "--pass-env",
        "--spill-dir",
        "--max-memory-mb",
        "--max-processes",
        "--no-redact",
        "--no-env-isolation",
        "--offset",
        "--limit",
        "--grep",
        "--label",
        "--root",
        "--checkpoint-dir",
    ]
    .into_iter()
    .collect();
    // Global flags stripped by `strip_global_agent_flags` in `ash/ash/src/main.rs`.
    let global_agent_value_flags: HashSet<&str> = [
        "--allow",
        "--deny",
        "--audit",
        "--sandbox",
        "--writable",
        "--policy-file",
        "--script-engine",
    ]
    .into_iter()
    .collect();
    let global_agent_bool_flags: HashSet<&str> = [
        "--no-exec",
        "--no-network",
        "--dry-run",
        "--read-only",
        "--json",
        "--result-json",
        "--bash-compat",
        "--private",
    ]
    .into_iter()
    .collect();
    let checkpoint_actions: HashSet<&str> = ["create", "list", "diff", "restore", "drop"]
        .into_iter()
        .collect();

    // Authoritative subcommands/flags from ash/auto-shell/src/plugin/cli.rs
    let plugin_subcommands: HashSet<&str> = [
        "install",
        "list",
        "show",
        "enable",
        "disable",
        "remove",
        "update",
        "help",
        "-h",
        "--help",
    ]
    .into_iter()
    .collect();
    let plugin_flags: HashSet<&str> = ["--local", "--name", "--enabled", "--all"]
        .into_iter()
        .collect();

    let mut errors = Vec::new();

    for rel in docs {
        let path = root.join(rel);
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        for (line_no, cmd_line) in extract_ash_invocations(&content) {
            let tokens = tokenize_doc_cmd(&cmd_line);
            if tokens.is_empty() || tokens[0] != "ash" {
                continue;
            }
            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i].as_str();
                if tok == "agent" {
                    let Some(sub) = tokens.get(i + 1).map(String::as_str) else {
                        errors.push(format!("{rel}:{line_no}: missing agent subcommand in `{cmd_line}`"));
                        break;
                    };
                    if !is_placeholder(sub) && !agent_subcommands.contains(sub) {
                        errors.push(format!(
                            "{rel}:{line_no}: unknown `ash agent` subcommand `{sub}` in `{cmd_line}`"
                        ));
                    }
                    if sub == "checkpoint" {
                        if let Some(action) = tokens.get(i + 2).map(String::as_str) {
                            if !is_placeholder(action) && !checkpoint_actions.contains(action) {
                                errors.push(format!(
                                    "{rel}:{line_no}: unknown `ash agent checkpoint` action `{action}` in `{cmd_line}`"
                                ));
                            }
                        }
                    }
                    let mut j = i + 2;
                    while j < tokens.len() {
                        let extra = tokens[j].as_str();
                        if global_agent_value_flags.contains(extra) {
                            j += 2;
                            continue;
                        }
                        if global_agent_bool_flags.contains(extra) {
                            j += 1;
                            continue;
                        }
                        if extra.starts_with('-')
                            && !is_placeholder(extra)
                            && !agent_flags.contains(extra)
                        {
                            errors.push(format!(
                                "{rel}:{line_no}: unknown `ash agent {sub}` flag `{extra}` in `{cmd_line}`"
                            ));
                        }
                        j += 1;
                    }
                    break;
                } else if tok == "plugin" {
                    let Some(sub) = tokens.get(i + 1).map(String::as_str) else {
                        errors.push(format!("{rel}:{line_no}: missing plugin subcommand in `{cmd_line}`"));
                        break;
                    };
                    if !is_placeholder(sub) && !plugin_subcommands.contains(sub) {
                        errors.push(format!(
                            "{rel}:{line_no}: unknown `ash plugin` subcommand `{sub}` in `{cmd_line}`"
                        ));
                    }
                    for extra in &tokens[i + 2..] {
                        if extra.starts_with('-')
                            && !is_placeholder(extra)
                            && !plugin_flags.contains(extra.as_str())
                        {
                            errors.push(format!(
                                "{rel}:{line_no}: unknown `ash plugin {sub}` flag `{extra}` in `{cmd_line}`"
                            ));
                        }
                    }
                    break;
                } else if tok == "ask" {
                    break;
                } else if top_value_flags.contains(tok) {
                    i += 2;
                } else if top_bool_flags.contains(tok) {
                    i += 1;
                } else if tok.starts_with('-') {
                    errors.push(format!(
                        "{rel}:{line_no}: unknown top-level flag `{tok}` in `{cmd_line}`"
                    ));
                    i += 1;
                } else if is_placeholder(tok) {
                    break;
                } else if !top_subcommands.contains(tok) {
                    errors.push(format!(
                        "{rel}:{line_no}: unknown top-level subcommand `{tok}` in `{cmd_line}`"
                    ));
                    break;
                } else {
                    i += 1;
                }
            }
        }
    }

    assert!(
        errors.is_empty(),
        "stale or invalid `ash` CLI invocations found in docs:\n{}",
        errors.join("\n")
    );
}

#[test]
fn docs_documented_cli_commands_execute_cleanly() {
    let tmp = TempDirGuard::new("exec");
    let sandbox = tmp.path().to_str().expect("utf-8 temp dir");

    let run = |args: &[&str]| -> std::process::Output {
        Command::new(ash_bin())
            .current_dir(tmp.path())
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("failed to run ash {:?}: {e}", args))
    };

    // --version
    let out = run(&["--version"]);
    assert!(out.status.success(), "--version failed: {:?}", out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ash"), "unexpected --version output: {stdout}");
    assert!(
        stdout.contains(env!("CARGO_PKG_VERSION")),
        "expected version {} in --version output: {stdout}",
        env!("CARGO_PKG_VERSION")
    );

    // --help
    let out = run(&["--help"]);
    assert!(out.status.success(), "--help failed: {:?}", out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ash agent"), "--help missing `ash agent`");
    assert!(stdout.contains("--sandbox"), "--help missing `--sandbox`");
    assert!(stdout.contains("--json"), "--help missing `--json`");

    // -c echo
    let out = run(&["-c", "echo hello"]);
    assert!(out.status.success(), "-c echo failed: {:?}", out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("hello"));

    // -c ls --json
    let out = run(&["-c", "ls", "--json"]);
    assert!(out.status.success(), "-c ls --json failed: {:?}", out);
    let parsed: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("invalid JSON from `-c ls --json`: {e}"));
    assert!(parsed.is_array() || parsed.is_object());

    // --result-json -c echo ok
    let out = run(&["--result-json", "-c", "echo ok"]);
    assert!(out.status.success(), "--result-json failed: {:?}", out);
    let parsed: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("invalid JSON from `--result-json`: {e}"));
    assert_eq!(parsed["exit_code"].as_i64(), Some(0));

    // --sandbox --read-only allows ls
    let out = run(&["--sandbox", sandbox, "--read-only", "-c", "ls"]);
    assert!(out.status.success(), "sandbox read-only ls failed: {:?}", out);

    // --sandbox --read-only blocks touch
    let out = run(&["--sandbox", sandbox, "--read-only", "-c", "touch blocked.txt"]);
    assert!(!out.status.success(), "sandbox read-only touch unexpectedly succeeded");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("security:") || stderr.contains("sandbox:"),
        "expected security/sandbox denial on stderr, got: {stderr}"
    );

    // ash agent describe-tools --format compact
    let out = run(&["agent", "describe-tools", "--format", "compact"]);
    assert!(out.status.success(), "describe-tools failed: {:?}", out);
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("describe-tools JSON");
    assert!(
        parsed["tools"].as_array().map_or(false, |a| !a.is_empty()),
        "describe-tools returned empty tools array"
    );

    // ash agent describe-policy
    let out = run(&["agent", "describe-policy"]);
    assert!(out.status.success(), "describe-policy failed: {:?}", out);
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("describe-policy JSON");
    assert!(parsed["policy"].is_object(), "describe-policy missing policy object");

    // ash agent check
    let out = run(&["agent", "check", "rm -rf /tmp/old_data"]);
    let parsed: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("agent check invalid JSON: {e}"));
    assert!(parsed["decision"].is_string(), "agent check missing decision");

    // ash agent run
    let out = run(&["agent", "run", "echo hello"]);
    assert!(out.status.success(), "agent run failed: {:?}", out);
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("agent run JSON");
    assert_eq!(parsed["status"].as_str(), Some("success"));

    // ash plugin list
    let out = run(&["plugin", "list"]);
    assert!(out.status.success(), "plugin list failed: {:?}", out);
}

#[test]
fn docs_skill_command_reference_exists_in_ash() {
    let root = repo_root();
    let skill_path = root.join("skills/ash-shell/SKILL.md");
    let content = fs::read_to_string(&skill_path).expect("read skills/ash-shell/SKILL.md");

    let out = Command::new(ash_bin())
        .args(["agent", "describe-tools", "--format", "compact"])
        .output()
        .expect("run ash agent describe-tools");
    assert!(out.status.success(), "describe-tools failed: {:?}", out);
    let catalog: Value = serde_json::from_slice(&out.stdout).expect("parse catalog JSON");
    let mut known: HashSet<String> = catalog["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect();

    // Shell builtins and interactive front-end commands not always listed as registry tools.
    for builtin in ["cd", "less", "more", "exit", "export", "alias", "unalias", "source"] {
        known.insert(builtin.to_string());
    }

    let mut in_section = false;
    let mut documented = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "## Full command reference" {
            in_section = true;
            continue;
        }
        if in_section && trimmed.starts_with("## ") {
            break;
        }
        if !in_section {
            continue;
        }
        let mut parts = trimmed.split('`');
        let _ = parts.next(); // text before first backtick
        while let Some(cmd) = parts.next() {
            let cmd = cmd.trim();
            if !cmd.is_empty() {
                documented.push(cmd.to_string());
            }
            let _ = parts.next(); // text between pairs
        }
    }

    assert!(
        !documented.is_empty(),
        "failed to extract any commands from `## Full command reference` in SKILL.md"
    );

    let mut missing = Vec::new();
    for cmd in documented {
        let normalized_underscore = cmd.replace(' ', "_");
        let normalized_dash = cmd.replace(' ', "-");
        if !known.contains(&cmd)
            && !known.contains(&normalized_underscore)
            && !known.contains(&normalized_dash)
        {
            missing.push(cmd);
        }
    }

    assert!(
        missing.is_empty(),
        "skills/ash-shell/SKILL.md lists commands not found in ash: {:?}",
        missing
    );
}
