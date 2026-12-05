//! Phase 4B integration tests: OS-Level Kernel Sandbox R5 (Job Object limits,
//! SBPL generator, OS probe) and Cross-Platform Agent Atomic Toolbox (`show --lines`,
//! `tree`, `.gitignore`-aware `search`, deterministic `patch`, and MCP tools).

use ash_core::security::SecurityPolicy;
use auto_shell::agent::describe::describe_policy;
use auto_shell::agent::envelope::AgentStatus;
use auto_shell::agent::mcp::handle_jsonrpc_message;
use auto_shell::agent::sandbox::{build_seatbelt_profile, probe_os_sandbox, SandboxLimits};
use auto_shell::agent::{AgentConfig, AgentSession};
use auto_shell::shell::Shell;

#[test]
fn os_sandbox_probe_job_limits_and_seatbelt_profile() {
    let mut policy = SecurityPolicy::default();
    policy.read_only = true;
    policy.no_network = true;

    let sbpl_ro = build_seatbelt_profile(&policy);
    assert!(sbpl_ro.contains("(deny file-write*)"));
    assert!(sbpl_ro.contains("(deny network*)"));

    let base = std::env::temp_dir().join(format!("ash-100-sb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let mut wr_policy = SecurityPolicy::default();
    wr_policy.writable_roots = vec![base.clone()];
    let sbpl_wr = build_seatbelt_profile(&wr_policy);
    assert!(sbpl_wr.contains("(deny file-write*)"));
    assert!(sbpl_wr.contains("(allow file-write* (subpath "));

    let limits = SandboxLimits {
        max_memory_bytes: Some(512 * 1024 * 1024),
        max_processes: Some(4),
        max_file_size_bytes: None,
        enforce_os_sandbox: true,
    };
    let report = probe_os_sandbox(&policy, &limits);
    assert!(!report.platform.is_empty());
    assert!(!report.mechanisms.is_empty());
    assert!(report.resource_limits_enforced);

    let mut cfg = AgentConfig::default();
    cfg.sandbox_limits = limits;
    let mut session = AgentSession::new(Shell::new(), cfg);
    let pol_desc = describe_policy(&session.shell);
    assert!(pol_desc.get("os_sandbox").is_some());

    let echo_cmd = if cfg!(windows) {
        "cmd /c echo sandbox_ok"
    } else {
        "sh -c \"echo sandbox_ok\""
    };
    let res = session.run(echo_cmd, None);
    assert_eq!(res.status, AgentStatus::Success);
    assert!(res.stdout.contains("sandbox_ok"));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn show_line_range_and_line_numbers() {
    let base = std::env::temp_dir().join(format!("ash-100-show-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let file = base.join("sample.rs");
    let content = (1..=10)
        .map(|i| format!("line_{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&file, content).unwrap();

    let mut shell = Shell::new();
    let file_str = file.to_string_lossy().replace('\\', "/");
    let out = shell
        .execute(&format!("show \"{file_str}\" --lines 3..5 -n"))
        .unwrap()
        .unwrap();
    assert!(out.contains("   3 | line_3"));
    assert!(out.contains("   4 | line_4"));
    assert!(out.contains("   5 | line_5"));
    assert!(!out.contains("line_2"));
    assert!(!out.contains("line_6"));

    let single = shell
        .execute(&format!("show \"{file_str}\" -L 7"))
        .unwrap()
        .unwrap();
    assert_eq!(single.trim(), "line_7");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn tree_depth_budget_and_gitignore() {
    let base = std::env::temp_dir().join(format!("ash-100-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src/deep/nested")).unwrap();
    std::fs::create_dir_all(base.join("ignored_dir")).unwrap();
    std::fs::write(base.join(".gitignore"), "ignored_dir/\n*.log\n").unwrap();
    std::fs::write(base.join("src/main.rs"), "fn main() {}").unwrap();
    std::fs::write(base.join("src/deep/nested/leaf.rs"), "// leaf").unwrap();
    std::fs::write(base.join("debug.log"), "noise").unwrap();
    std::fs::write(base.join("ignored_dir/secret.txt"), "skip").unwrap();

    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    let base_str = base.to_string_lossy().replace('\\', "/");
    let res = session.run(&format!("tree \"{base_str}\" --depth 2"), None);
    assert_eq!(res.status, AgentStatus::Success);
    assert!(res.stdout.contains("main.rs"));
    assert!(!res.stdout.contains("ignored_dir"));
    assert!(!res.stdout.contains("debug.log"));
    assert!(!res.stdout.contains("leaf.rs"), "depth 2 should stop before depth 4 leaf");

    let table_res = session.run(&format!("tree \"{base_str}\" --table --max-entries 2"), None);
    assert_eq!(table_res.status, AgentStatus::Success);
    let st = table_res.structured.expect("tree --table should emit structured payload");
    assert_eq!(st.total_rows, 2);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn search_gitignore_glob_and_structured_matches() {
    let base = std::env::temp_dir().join(format!("ash-100-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::create_dir_all(base.join("dist")).unwrap();
    std::fs::write(base.join(".gitignore"), "dist/\n").unwrap();
    std::fs::write(base.join("src/lib.rs"), "pub fn target_fn() {\n    // NeedleHere\n}\n").unwrap();
    std::fs::write(base.join("src/readme.md"), "NeedleHere in markdown\n").unwrap();
    std::fs::write(base.join("dist/out.js"), "NeedleHere in ignored dist\n").unwrap();
    std::fs::write(base.join("src/bin.dat"), &[0x89, 0x50, 0x4E, 0x47, 0x00, b'N', b'e', b'e', b'd', b'l', b'e']).unwrap();

    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    let base_str = base.to_string_lossy().replace('\\', "/");
    let res = session.run(
        &format!("search \"needlehere\" \"{base_str}\" -i -g \"*.rs\""),
        None,
    );
    assert_eq!(res.status, AgentStatus::Success);
    let st = res.structured.expect("search should return MatchList");
    assert_eq!(st.atom_type, "MatchList");
    assert_eq!(st.total_rows, 1);
    let arr = st.data.as_array().unwrap();
    assert_eq!(arr[0]["file"], "src/lib.rs");
    assert_eq!(arr[0]["line"], 2);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn patch_deterministic_uniqueness_policy_and_mcp_atomic_tools() {
    let base = std::env::temp_dir().join(format!("ash-100-patch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let file = base.join("code.rs");
    std::fs::write(&file, "let x = 1;\nlet y = 1;\n").unwrap();
    let file_str = file.to_string_lossy().replace('\\', "/");

    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    // Ambiguous match must fail unless --all is passed
    let ambig = session.run(
        &format!("patch \"{file_str}\" --old \"= 1\" --new \"= 2\""),
        None,
    );
    assert_eq!(ambig.status, AgentStatus::Failed);

    // Unique match succeeds
    let ok = session.run(
        &format!("patch \"{file_str}\" --old \"let y = 1;\" --new \"let y = 42;\""),
        None,
    );
    assert_eq!(ok.status, AgentStatus::Success);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "let x = 1;\nlet y = 42;\n"
    );

    // Read-only policy blocks MCP ash_patch
    let mut ro_shell = Shell::new();
    ro_shell.policy = SecurityPolicy {
        read_only: true,
        ..Default::default()
    };
    let mut ro_session = AgentSession::new(ro_shell, AgentConfig::default());
    let denied_patch = handle_jsonrpc_message(
        &mut ro_session,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "ash_patch",
                "arguments": {
                    "file": file_str,
                    "old": "let y = 42;",
                    "new": "let y = 99;"
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(denied_patch["result"]["isError"], true);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "let x = 1;\nlet y = 42;\n"
    );

    // MCP ash_search & ash_tree work cleanly
    let base_str = base.to_string_lossy().replace('\\', "/");
    let mcp_search = handle_jsonrpc_message(
        &mut session,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "ash_search",
                "arguments": { "pattern": "42", "path": base_str }
            }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(mcp_search["result"]["isError"], false);
    assert_eq!(mcp_search["result"]["structuredContent"]["total_matches"], 1);

    let mcp_tree = handle_jsonrpc_message(
        &mut session,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "ash/tree",
            "params": { "path": base_str }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(mcp_tree["result"]["total_entries"], 1);

    let _ = std::fs::remove_dir_all(&base);
}
