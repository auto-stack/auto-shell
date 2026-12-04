//! Phase 1A integration tests: Agent runtime, Envelope v2, Spill-to-File,
//! AST check, anti-hang dual timeouts, secret redaction, and Stdio MCP dispatch.

use ash_core::security::SecurityPolicy;
use auto_shell::agent::check::check_command;
use auto_shell::agent::describe::{describe_policy, describe_tools};
use auto_shell::agent::envelope::{AgentOutcome, AgentStatus, CheckDecision, RiskLevel};
use auto_shell::agent::mcp::handle_jsonrpc_message;
use auto_shell::agent::spill::{clean_output, redact_secrets, OutputSpillStore};
use auto_shell::agent::{AgentConfig, AgentSession, RunOverrides};
use auto_shell::shell::Shell;

#[test]
fn describe_tools_and_policy_are_live_and_redacted() {
    let mut policy = SecurityPolicy::default();
    policy.sandbox_dir = Some(std::env::temp_dir());
    policy.no_network = true;
    policy.writable_roots = vec![std::env::temp_dir().join("secret_project_root")];

    let mut shell = Shell::new();
    shell.set_policy(policy);

    let tools_json = describe_tools(&shell, "mcp");
    let count = tools_json["tool_count"].as_u64().unwrap() as usize;
    let tools = tools_json["tools"].as_array().unwrap();
    assert_eq!(count, tools.len());
    assert!(count >= 50, "expected full registry export, got {count}");
    assert!(tools.iter().any(|t| t["name"] == "ls" && t["inputSchema"].is_object()));

    let pol = describe_policy(&shell);
    let pol_str = serde_json::to_string(&pol).unwrap();
    assert!(!pol_str.contains("secret_project_root"), "policy leaked path: {pol_str}");
    assert_eq!(pol["policy"]["sandboxed"], true);
    assert_eq!(pol["policy"]["no_network"], true);
    assert_eq!(pol["policy"]["writable_roots_count"], 1);
}

#[test]
fn ast_check_classifies_risk_and_denies_with_remediation() {
    let base = std::env::temp_dir().join(format!("ash-097-check-{}", std::process::id()));
    let allowed = base.join("allowed");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&allowed).unwrap();

    let mut policy = SecurityPolicy::default();
    policy.no_network = true;
    policy.writable_roots = vec![allowed.clone()];

    let mut shell = Shell::new();
    shell.cd(&allowed.to_string_lossy()).unwrap();
    shell.set_policy(policy);

    let read_chk = check_command(&shell, "ls");
    assert!(read_chk.allowed);
    assert_eq!(read_chk.risk_level, RiskLevel::Read);

    let write_chk = check_command(&shell, "echo hi > out.txt");
    assert!(write_chk.allowed);
    assert_eq!(write_chk.risk_level, RiskLevel::Write);
    assert!(write_chk.touched_paths.contains(&"out.txt".to_string()));

    let net_chk = check_command(&shell, "curl https://example.com");
    assert!(!net_chk.allowed);
    assert_eq!(net_chk.decision, CheckDecision::Deny);
    assert_eq!(net_chk.risk_level, RiskLevel::Network);
    assert!(!net_chk.denied_reasons[0].remediation.is_empty());

    let outside = base.join("outside.txt").to_string_lossy().replace('\\', "/");
    let outside_chk = check_command(&shell, &format!("echo x > \"{outside}\""));
    assert!(!outside_chk.allowed);
    assert_eq!(outside_chk.decision, CheckDecision::Deny);
    assert!(!outside_chk.denied_reasons[0].remediation.is_empty());

    let destr = check_command(&shell, "rm -rf /");
    assert!(!destr.allowed);
    assert_eq!(destr.risk_level, RiskLevel::Destructive);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn envelope_v2_structured_output_redaction_and_ansi_clean() {
    let cleaned = clean_output("\x1b[32mhello\x1b[0m\n10%\r50%\r100%\n", true);
    assert_eq!(cleaned, "hello\n100%\n");

    let redacted = redact_secrets(
        "key=sk-1234567890abcdef1234 gh=ghp_abcdefghijklmnopqrstuvwxyz1234 aws=AKIAIOSFODNN7EXAMPLE Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abc",
    );
    assert!(!redacted.contains("sk-1234567890"));
    assert!(!redacted.contains("ghp_abcdef"));
    assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(redacted.contains("[REDACTED:api_key]"));
    assert!(redacted.contains("[REDACTED:github_token]"));
    assert!(redacted.contains("[REDACTED:aws_key]"));
    assert!(redacted.contains("[REDACTED:bearer_token]"));

    let base = std::env::temp_dir().join(format!("ash-097-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("sample.txt"), "hello").unwrap();
    let dir_str = base.to_string_lossy().replace('\\', "/");

    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    let res = session.run(&format!("ls \"{dir_str}\""), None);
    assert_eq!(res.schema_version, "2");
    assert_eq!(res.status, AgentStatus::Success);
    assert_eq!(res.outcome, AgentOutcome::Exited);
    assert_eq!(res.exit_code, Some(0));
    let st = res.structured.expect("ls should attach structured payload");
    assert_eq!(st.atom_type, "FileList");
    assert!(st.total_rows >= 1);
    assert!(!st.schema.is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn spill_to_file_pagination_grep_and_traversal_defense() {
    let base = std::env::temp_dir().join(format!("ash-097-spill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let big_file = base.join("big.log");
    let mut content = String::new();
    for i in 0..300 {
        if i == 150 || i == 250 {
            content.push_str(&format!("line {i}: ERROR something failed here\n"));
        } else {
            content.push_str(&format!("line {i}: normal log entry\n"));
        }
    }
    std::fs::write(&big_file, &content).unwrap();

    let cfg = AgentConfig {
        max_lines: 20,
        spill_dir: Some(base.join("spills")),
        ..Default::default()
    };
    let mut session = AgentSession::new(Shell::new(), cfg);
    let path_str = big_file.to_string_lossy().replace('\\', "/");
    let res = session.run(&format!("cat \"{path_str}\""), None);
    assert_eq!(res.status, AgentStatus::Success);

    let handle = res.output_handle.expect("should spill over 20 lines");
    assert_eq!(handle.total_lines, 300);
    assert!(handle.error_highlights.iter().any(|h| h.contains("line 150: ERROR")));

    let page = session.read_output(&handle.output_id, 10, 5, None).unwrap();
    assert_eq!(page.returned_lines, 5);
    assert!(page.has_more);
    assert!(page.lines[0].starts_with("line 10:"));

    let grepped = session
        .read_output(&handle.output_id, 0, 50, Some("ERROR"))
        .unwrap();
    assert_eq!(grepped.matched_lines, 2);
    assert_eq!(grepped.returned_lines, 2);
    assert!(!grepped.has_more);

    // Path traversal defense
    assert!(OutputSpillStore::validate_output_id("../evil").is_err());
    assert!(OutputSpillStore::validate_output_id("foo/bar").is_err());
    assert!(OutputSpillStore::validate_output_id("foo\\bar").is_err());
    assert!(session.read_output("../evil", 0, 10, None).is_err());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn anti_hang_dual_timeouts_and_env_isolation() {
    let mut cfg = AgentConfig::default();
    cfg.isolate_env = true;
    let mut session = AgentSession::new(Shell::new(), cfg);

    // 1. Wall-clock timeout on a silent sleeping external process
    let sleep_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"Start-Sleep -Seconds 5\""
    } else {
        "sleep 5"
    };
    let res = session.run(
        sleep_cmd,
        Some(RunOverrides {
            timeout_ms: Some(300),
            ..Default::default()
        }),
    );
    assert_eq!(res.status, AgentStatus::Failed);
    assert_eq!(res.outcome, AgentOutcome::TimedOut);

    // 2. Idle timeout on a silent sleeping external process
    let res_idle = session.run(
        sleep_cmd,
        Some(RunOverrides {
            timeout_ms: Some(5_000),
            idle_timeout_ms: Some(300),
            ..Default::default()
        }),
    );
    assert_eq!(res_idle.status, AgentStatus::Failed);
    assert_eq!(res_idle.outcome, AgentOutcome::IdleTimedOut);

    // 3. Env isolation strips *_API_KEY unless explicitly passed via pass_env
    std::env::set_var("ASH_TEST_SECRET_API_KEY", "sk-super-secret-value-123456");
    let check_env_cmd = if cfg!(windows) {
        "cmd /c echo %ASH_TEST_SECRET_API_KEY%"
    } else {
        "printenv ASH_TEST_SECRET_API_KEY"
    };
    let isolated_res = session.run(check_env_cmd, None);
    assert!(
        !isolated_res.stdout.contains("super-secret"),
        "secret env should be isolated: {}",
        isolated_res.stdout
    );

    let mut pass_cfg = AgentConfig::default();
    pass_cfg.pass_env = vec!["ASH_TEST_SECRET_API_KEY".to_string()];
    pass_cfg.redact_secrets = false;
    let mut pass_session = AgentSession::new(Shell::new(), pass_cfg);
    let passed_res = pass_session.run(check_env_cmd, None);
    assert!(
        passed_res.stdout.contains("super-secret"),
        "pass_env should allow explicit env var: {}",
        passed_res.stdout
    );
    std::env::remove_var("ASH_TEST_SECRET_API_KEY");
}

#[test]
fn mcp_jsonrpc_stateful_session_unit() {
    let base = std::env::temp_dir().join(format!("ash-097-mcp-{}", std::process::id()));
    let sub = base.join("sub");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&sub).unwrap();

    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());

    let init = handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    )
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "ash-agent");

    // Notification must return None
    assert!(handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .is_none());

    let list = handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    )
    .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "ash_run"));

    // Stateful cd across two tools/call invocations
    let sub_str = sub.to_string_lossy().replace('\\', "/");
    let cd_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "ash_run",
            "arguments": { "command": format!("cd \"{sub_str}\"") }
        }
    })
    .to_string();
    let cd_resp = handle_jsonrpc_message(&mut session, &cd_req).unwrap();
    assert_eq!(cd_resp["result"]["isError"], false);

    let pwd_resp = handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ash_run","arguments":{"command":"pwd"}}}"#,
    )
    .unwrap();
    let cwd_out = pwd_resp["result"]["structuredContent"]["stdout"]
        .as_str()
        .unwrap_or("");
    assert!(cwd_out.contains("sub"), "expected persisted cd to sub, got: {cwd_out}");

    let parse_err = handle_jsonrpc_message(&mut session, "{not json").unwrap();
    assert_eq!(parse_err["error"]["code"], -32700);

    let method_err = handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","id":5,"method":"nope/unknown"}"#,
    )
    .unwrap();
    assert_eq!(method_err["error"]["code"], -32601);

    let _ = std::fs::remove_dir_all(&base);
}
