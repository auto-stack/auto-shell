//! Phase 1B integration tests: Managed Background Jobs, Binary Output Hygiene,
//! Pure-Rust SHA-256, PEM Block Redaction, Tool Catalog Modes, and Strict CLI Flags.

use ash_core::security::SecurityPolicy;
use auto_shell::agent::describe::describe_tools;
use auto_shell::agent::envelope::AgentStatus;
use auto_shell::agent::jobs::JobState;
use auto_shell::agent::mcp::handle_jsonrpc_message;
use auto_shell::agent::spill::{is_binary_bytes, redact_secrets, sha256_hex};
use auto_shell::agent::{run_cli, AgentConfig, AgentSession};
use auto_shell::shell::Shell;

fn interactive_bg_command() -> &'static str {
    if cfg!(windows) {
        "powershell -NoProfile -Command \"[Console]::Out.WriteLine('READY'); [Console]::Out.Flush(); $l=[Console]::In.ReadLine(); [Console]::Out.WriteLine('GOT:' + $l); [Console]::Out.Flush(); Start-Sleep -Seconds 10\""
    } else {
        "sh -c \"printf 'READY\\n'; read line; printf 'GOT:%s\\n' \\\"$line\\\"; sleep 10\""
    }
}

#[test]
fn managed_job_lifecycle_wait_send_tail_and_kill() {
    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    let started = session
        .job_start(interactive_bg_command())
        .expect("job_start should succeed");
    assert_eq!(started.state, JobState::Running);
    assert!(started.pid > 0);

    let ready = session
        .job_wait(&started.job_id, Some("READY"), 10_000, None)
        .expect("job_wait READY");
    assert!(ready.matched, "expected READY match: {ready:?}");
    assert!(!ready.timed_out);

    session
        .job_send(&started.job_id, "hello-agent\n")
        .expect("job_send");

    let got = session
        .job_wait(&started.job_id, Some("GOT:hello-agent"), 10_000, None)
        .expect("job_wait GOT");
    assert!(got.matched, "expected GOT:hello-agent match: {got:?}");

    let tail1 = session.job_tail(&started.job_id, 0, 1).expect("tail page 1");
    assert_eq!(tail1.lines.len(), 1);
    assert!(tail1.has_more);

    let tail2 = session
        .job_tail(&started.job_id, tail1.next_cursor, 10)
        .expect("tail page 2");
    assert!(tail2.lines.iter().any(|l| l.contains("GOT:hello-agent")));

    let list = session.job_list();
    assert!(list.iter().any(|j| j.job_id == started.job_id));

    let killed = session.job_kill(&started.job_id).expect("job_kill");
    assert_eq!(killed.state, JobState::Killed);
}

#[test]
fn managed_job_policy_denial_secret_redaction_and_drop_cleanup() {
    let mut shell = Shell::new();
    shell.policy = SecurityPolicy {
        no_exec: true,
        ..Default::default()
    };
    let mut blocked_session = AgentSession::new(shell, AgentConfig::default());
    let err = blocked_session
        .job_start(interactive_bg_command())
        .expect_err("no_exec should block job_start");
    assert!(format!("{err}").contains("denied"));

    let secret_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"[Console]::Out.WriteLine('token=sk-1234567890abcdef1234'); [Console]::Out.Flush(); Start-Sleep -Seconds 10\""
    } else {
        "sh -c \"printf 'token=sk-1234567890abcdef1234\\n'; sleep 10\""
    };

    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    let job = session.job_start(secret_cmd).expect("start secret job");
    let wait = session
        .job_wait(&job.job_id, Some("REDACTED:api_key"), 10_000, None)
        .expect("wait redacted");
    assert!(wait.matched, "secret should be redacted before buffering");

    let tail = session.job_tail(&job.job_id, 0, 10).expect("tail");
    assert!(!tail.lines.join("\n").contains("sk-1234567890"));
    assert!(tail.lines.join("\n").contains("[REDACTED:api_key]"));

    // Dropping session must cleanly terminate and reap active background jobs without hanging.
    drop(session);
}

#[test]
fn binary_output_detection_sha256_and_pem_redaction() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    assert!(is_binary_bytes(&[0x89, 0x50, 0x4E, 0x47, 0x00, 0x01]));
    assert!(!is_binary_bytes("你好 AutoShell\n".as_bytes()));
    assert!(!is_binary_bytes(b"\x1b[31mred\x1b[0m\n"));

    let pem = "prefix\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAsecretline\nABCDEF==\n-----END RSA PRIVATE KEY-----\nsuffix";
    let redacted = redact_secrets(pem);
    assert!(!redacted.contains("MIIEpAIBAAKCAQEAsecretline"));
    assert!(!redacted.contains("ABCDEF=="));
    assert!(redacted.contains("[REDACTED:private_key]"));
    assert!(redacted.contains("prefix"));
    assert!(redacted.contains("suffix"));

    let bin_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"[Console]::OpenStandardOutput().Write([byte[]]@(0x89,0x50,0x4E,0x47,0x00,0x01,0x02,0x03),0,8)\""
    } else {
        "sh -c \"printf '\\211PNG\\000\\001\\002\\003'\""
    };
    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());
    let res = session.run(bin_cmd, None);
    assert_eq!(res.status, AgentStatus::Success);
    let bin = res.binary_output.expect("binary_output summary expected");
    assert!(bin.binary);
    assert_eq!(bin.bytes, 8);
    assert_eq!(
        bin.sha256,
        sha256_hex(&[0x89, 0x50, 0x4E, 0x47, 0x00, 0x01, 0x02, 0x03])
    );
    assert!(res.stdout.contains("[binary output: 8 bytes, sha256="));
}

#[test]
fn describe_tools_compact_vs_mcp_and_strict_cli_flags() {
    let shell = Shell::new();
    let compact = describe_tools(&shell, "compact");
    let mcp = describe_tools(&shell, "mcp");

    let compact_first = &compact["tools"].as_array().unwrap()[0];
    let mcp_first = &mcp["tools"].as_array().unwrap()[0];
    assert!(compact_first.get("args").is_some());
    assert!(compact_first.get("inputSchema").is_none());
    assert!(mcp_first.get("inputSchema").is_some());
    assert!(mcp_first.get("args").is_none());

    let bad_run = run_cli(
        &[
            "run".to_string(),
            "--timeout-ms".to_string(),
            "not_a_number".to_string(),
            "pwd".to_string(),
        ],
        Shell::new(),
    )
    .unwrap();
    assert_eq!(bad_run, 2);

    let missing_val = run_cli(
        &["read-output".to_string(), "--offset".to_string()],
        Shell::new(),
    )
    .unwrap();
    assert_eq!(missing_val, 2);
}

#[test]
fn mcp_job_tools_jsonrpc_unit() {
    let mut session = AgentSession::new(Shell::new(), AgentConfig::default());

    let list = handle_jsonrpc_message(
        &mut session,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    for expected in [
        "ash_job_start",
        "ash_job_list",
        "ash_job_status",
        "ash_job_tail",
        "ash_job_wait",
        "ash_job_send",
        "ash_job_kill",
    ] {
        assert!(
            tools.iter().any(|t| t["name"] == expected),
            "missing tool {expected}"
        );
    }

    let start_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "ash_job_start",
            "arguments": { "command": interactive_bg_command() }
        }
    })
    .to_string();
    let start_resp = handle_jsonrpc_message(&mut session, &start_req).unwrap();
    assert_eq!(start_resp["result"]["isError"], false);
    let job_id = start_resp["result"]["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();

    let wait_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "ash_job_wait",
            "arguments": {
                "job_id": job_id,
                "until_pattern": "READY",
                "timeout_ms": 10000
            }
        }
    })
    .to_string();
    let wait_resp = handle_jsonrpc_message(&mut session, &wait_req).unwrap();
    assert_eq!(wait_resp["result"]["structuredContent"]["matched"], true);

    let tail_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "ash/job_tail",
        "params": { "job_id": job_id, "cursor": 0, "limit": 10 }
    })
    .to_string();
    let tail_resp = handle_jsonrpc_message(&mut session, &tail_req).unwrap();
    assert!(tail_resp["result"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l.as_str().unwrap_or("").contains("READY")));

    let kill_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "ash_job_kill",
            "arguments": { "job_id": job_id }
        }
    })
    .to_string();
    let kill_resp = handle_jsonrpc_message(&mut session, &kill_req).unwrap();
    assert_eq!(
        kill_resp["result"]["structuredContent"]["state"],
        "killed"
    );
}
