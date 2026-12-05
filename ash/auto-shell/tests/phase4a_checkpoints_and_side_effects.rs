//! Phase 4A integration tests: Transactional Checkpoints (GitTree & DirCopy),
//! SecurityPolicy restore enforcement, path traversal defense, Envelope v2
//! `side_effects` tracking, MCP checkpoint tools, and strict CLI flags.

use std::path::Path;
use std::process::Command;

use ash_core::security::SecurityPolicy;
use auto_shell::agent::checkpoint::CheckpointBackend;
use auto_shell::agent::envelope::AgentStatus;
use auto_shell::agent::mcp::handle_jsonrpc_message;
use auto_shell::agent::{run_cli, AgentConfig, AgentSession, RunOverrides};
use auto_shell::shell::Shell;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git should run");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn git_checkpoint_create_diff_restore_preserves_real_git_index() {
    let base = std::env::temp_dir().join(format!("ash-099-git-{}", std::process::id()));
    let repo = base.join("repo");
    let cp_dir = base.join("cp_store");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(repo.join("sub")).unwrap();

    run_git(&repo, &["init"]);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    run_git(&repo, &["config", "user.name", "Test"]);

    std::fs::write(repo.join("tracked.txt"), "v1\n").unwrap();
    std::fs::write(repo.join("sub/nested.txt"), "keep\n").unwrap();
    run_git(&repo, &["add", "tracked.txt", "sub/nested.txt"]);
    run_git(&repo, &["commit", "-m", "init"]);

    // Stage a real change in .git/index AND create an untracked file before checkpointing
    std::fs::write(repo.join("staged.txt"), "staged-content\n").unwrap();
    run_git(&repo, &["add", "staged.txt"]);
    std::fs::write(repo.join("untracked.txt"), "untracked-v1\n").unwrap();
    let cached_before = run_git(&repo, &["diff", "--cached", "--name-only"]);

    let mut cfg = AgentConfig::default();
    cfg.checkpoint_dir = Some(cp_dir);
    let session = AgentSession::new(Shell::new(), cfg);

    let cp = session
        .checkpoint_create(Some("before-edit"), Some(&repo))
        .expect("git checkpoint create");
    assert_eq!(cp.backend, CheckpointBackend::GitTree);
    assert!(cp.tree_hash.is_some());

    // Verify real .git/index was NOT polluted
    let cached_after_create = run_git(&repo, &["diff", "--cached", "--name-only"]);
    assert_eq!(cached_before, cached_after_create);

    // Mutate workspace: create, modify, delete
    std::fs::write(repo.join("new_dir/created.txt"), "brand-new\n").unwrap_or_else(|_| {
        std::fs::create_dir_all(repo.join("new_dir")).unwrap();
        std::fs::write(repo.join("new_dir/created.txt"), "brand-new\n").unwrap();
    });
    std::fs::write(repo.join("tracked.txt"), "v2-mutated\n").unwrap();
    std::fs::remove_file(repo.join("sub/nested.txt")).unwrap();

    let diff = session.checkpoint_diff(&cp.checkpoint_id).expect("diff");
    assert!(diff.changed);
    assert_eq!(diff.side_effects.created, vec!["new_dir/created.txt"]);
    assert_eq!(diff.side_effects.modified, vec!["tracked.txt"]);
    assert_eq!(diff.side_effects.deleted, vec!["sub/nested.txt"]);

    let restored = session
        .checkpoint_restore(&cp.checkpoint_id)
        .expect("restore");
    assert_eq!(restored.restored.created, vec!["new_dir/created.txt"]);
    assert!(!repo.join("new_dir/created.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).unwrap(),
        "v1\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("sub/nested.txt")).unwrap(),
        "keep\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("untracked.txt")).unwrap(),
        "untracked-v1\n"
    );

    // Real .git/index must still match exactly
    let cached_after_restore = run_git(&repo, &["diff", "--cached", "--name-only"]);
    assert_eq!(cached_before, cached_after_restore);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn non_git_dir_checkpoint_create_diff_restore_and_drop() {
    let base = std::env::temp_dir().join(format!("ash-099-dir-{}", std::process::id()));
    let work = base.join("work");
    let cp_dir = base.join("cp_store");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&work).unwrap();

    std::fs::write(work.join("a.txt"), "alpha").unwrap();
    std::fs::write(work.join("b.txt"), "beta").unwrap();

    let mut cfg = AgentConfig::default();
    cfg.checkpoint_dir = Some(cp_dir);
    let session = AgentSession::new(Shell::new(), cfg);

    let cp = session
        .checkpoint_create(Some("plain-dir"), Some(&work))
        .expect("dir checkpoint create");
    assert_eq!(cp.backend, CheckpointBackend::DirCopy);
    assert_eq!(cp.file_count, 2);

    let list = session.checkpoint_list().expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].checkpoint_id, cp.checkpoint_id);

    std::fs::write(work.join("a.txt"), "alpha-changed").unwrap();
    std::fs::remove_file(work.join("b.txt")).unwrap();
    std::fs::write(work.join("c.txt"), "charlie").unwrap();

    let diff = session.checkpoint_diff(&cp.checkpoint_id).expect("diff");
    assert!(diff.changed);
    assert_eq!(diff.side_effects.created, vec!["c.txt"]);
    assert_eq!(diff.side_effects.modified, vec!["a.txt"]);
    assert_eq!(diff.side_effects.deleted, vec!["b.txt"]);

    session
        .checkpoint_restore(&cp.checkpoint_id)
        .expect("restore");
    assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "alpha");
    assert_eq!(std::fs::read_to_string(work.join("b.txt")).unwrap(), "beta");
    assert!(!work.join("c.txt").exists());

    session
        .checkpoint_drop(&cp.checkpoint_id)
        .expect("drop checkpoint");
    assert!(session.checkpoint_list().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn checkpoint_security_policy_and_traversal_defense() {
    let base = std::env::temp_dir().join(format!("ash-099-sec-{}", std::process::id()));
    let work = base.join("work");
    let cp_dir = base.join("cp_store");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("file.txt"), "v1").unwrap();

    let mut cfg = AgentConfig::default();
    cfg.checkpoint_dir = Some(cp_dir.clone());
    let mut shell = Shell::new();
    shell.policy = SecurityPolicy {
        read_only: true,
        ..Default::default()
    };
    let session = AgentSession::new(shell, cfg);

    let cp = session
        .checkpoint_create(None, Some(&work))
        .expect("create should succeed even under read_only");
    std::fs::write(work.join("file.txt"), "v2").unwrap();

    let err = session
        .checkpoint_restore(&cp.checkpoint_id)
        .expect_err("restore must be denied when read_only is active");
    assert!(format!("{err}").contains("denied"));
    assert_eq!(std::fs::read_to_string(work.join("file.txt")).unwrap(), "v2");

    // Path traversal rejection on diff / restore / drop
    assert!(session.checkpoint_diff("../evil").is_err());
    assert!(session.checkpoint_restore("a/b").is_err());
    assert!(session.checkpoint_drop("..").is_err());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn envelope_v2_side_effects_tracking() {
    let base = std::env::temp_dir().join(format!("ash-099-se-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let mut shell = Shell::new();
    let dir_str = base.to_string_lossy().replace('\\', "/");
    shell.execute(&format!("cd \"{dir_str}\"")).unwrap();
    let mut session = AgentSession::new(shell, AgentConfig::default());

    let cmd = if cfg!(windows) {
        "cmd /c \"echo hello > created_by_agent.txt\""
    } else {
        "sh -c \"echo hello > created_by_agent.txt\""
    };

    let res = session.run(
        cmd,
        Some(RunOverrides {
            track_side_effects: Some(true),
            ..Default::default()
        }),
    );
    assert_eq!(res.status, AgentStatus::Success);
    let se = res.side_effects.expect("side_effects should be present");
    assert!(
        se.created.iter().any(|p| p == "created_by_agent.txt"),
        "expected created_by_agent.txt in {:?}",
        se.created
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn mcp_checkpoint_tools_and_cli_strict_flags() {
    let base = std::env::temp_dir().join(format!("ash-099-mcp-{}", std::process::id()));
    let work = base.join("work");
    let cp_dir = base.join("cp_store");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("data.txt"), "before").unwrap();

    let mut cfg = AgentConfig::default();
    cfg.checkpoint_dir = Some(cp_dir);
    let mut session = AgentSession::new(Shell::new(), cfg);

    let list_tools = handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .unwrap();
    let tools = list_tools["result"]["tools"].as_array().unwrap();
    for expected in [
        "ash_checkpoint_create",
        "ash_checkpoint_list",
        "ash_checkpoint_diff",
        "ash_checkpoint_restore",
        "ash_checkpoint_drop",
    ] {
        assert!(
            tools.iter().any(|t| t["name"] == expected),
            "missing tool {expected}"
        );
    }

    let work_str = work.to_string_lossy().replace('\\', "/");
    let create_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "ash_checkpoint_create",
            "arguments": { "label": "mcp-snap", "root": work_str }
        }
    })
    .to_string();
    let create_resp = handle_jsonrpc_message(&mut session, &create_req).unwrap();
    let cp_id = create_resp["result"]["structuredContent"]["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_string();

    std::fs::write(work.join("data.txt"), "after").unwrap();

    let restore_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "ash/checkpoint_restore",
        "params": { "checkpoint_id": cp_id }
    })
    .to_string();
    let restore_resp = handle_jsonrpc_message(&mut session, &restore_req).unwrap();
    assert_eq!(restore_resp["result"]["restored"]["modified"][0], "data.txt");
    assert_eq!(
        std::fs::read_to_string(work.join("data.txt")).unwrap(),
        "before"
    );

    // Strict string flag validation returns exit code 2
    assert_eq!(
        run_cli(
            &["describe-tools".to_string(), "--format".to_string()],
            Shell::new()
        )
        .unwrap(),
        2
    );
    assert_eq!(
        run_cli(
            &["checkpoint".to_string(), "diff".to_string()],
            Shell::new()
        )
        .unwrap(),
        2
    );

    let _ = std::fs::remove_dir_all(&base);
}
