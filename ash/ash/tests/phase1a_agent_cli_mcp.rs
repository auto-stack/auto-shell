//! Phase 1A end-to-end CLI & Stdio MCP server tests against the real `ash` binary.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn ash_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ash")
}

#[test]
fn cli_agent_subcommands_emit_valid_json() {
    // 1. describe-tools
    let out = Command::new(ash_bin())
        .args(["agent", "describe-tools", "--format", "compact"])
        .output()
        .expect("run ash agent describe-tools");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let tools: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(tools["schema_version"], "2");
    assert!(tools["tool_count"].as_u64().unwrap() >= 50);

    // 2. describe-policy with --sandbox before `agent`
    let tmp = std::env::temp_dir();
    let pol_out = Command::new(ash_bin())
        .args([
            "--sandbox",
            &tmp.to_string_lossy(),
            "agent",
            "describe-policy",
        ])
        .output()
        .expect("run ash agent describe-policy");
    assert!(pol_out.status.success());
    let pol: serde_json::Value = serde_json::from_slice(&pol_out.stdout).expect("valid JSON");
    assert_eq!(pol["policy"]["sandboxed"], true);

    // 3. check with --read-only
    let chk_out = Command::new(ash_bin())
        .args(["--read-only", "agent", "check", "rm -rf /tmp/x"])
        .output()
        .expect("run ash agent check");
    assert!(!chk_out.status.success());
    let chk: serde_json::Value = serde_json::from_slice(&chk_out.stdout).expect("valid JSON");
    assert_eq!(chk["allowed"], false);

    // 4. run echo hello
    let run_out = Command::new(ash_bin())
        .args(["agent", "run", "echo hello"])
        .output()
        .expect("run ash agent run");
    assert!(run_out.status.success());
    let env_v2: serde_json::Value = serde_json::from_slice(&run_out.stdout).expect("valid JSON");
    assert_eq!(env_v2["schema_version"], "2");
    assert_eq!(env_v2["status"], "success");
    assert!(env_v2["stdout"].as_str().unwrap().contains("hello"));
}

#[test]
fn cli_agent_serve_stdio_mcp_persists_cwd() {
    let base = std::env::temp_dir().join(format!("ash-097-cli-mcp-{}", std::process::id()));
    let sub = base.join("workspace_sub");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&sub).unwrap();

    let mut child = Command::new(ash_bin())
        .args(["agent", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ash agent serve");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);

    fn send_and_read(
        stdin: &mut std::process::ChildStdin,
        reader: &mut BufReader<std::process::ChildStdout>,
        msg: &str,
    ) -> serde_json::Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("valid JSON-RPC response")
    }

    let init = send_and_read(
        &mut stdin,
        &mut reader,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "ash-agent");

    // Notification: send without expecting a response
    writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
    stdin.flush().unwrap();

    let sub_str = sub.to_string_lossy().replace('\\', "/");
    let cd_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "ash_run",
            "arguments": { "command": format!("cd \"{sub_str}\"") }
        }
    })
    .to_string();
    let cd_resp = send_and_read(&mut stdin, &mut reader, &cd_req);
    assert_eq!(cd_resp["id"], 2);
    assert_eq!(cd_resp["result"]["isError"], false);

    let pwd_resp = send_and_read(
        &mut stdin,
        &mut reader,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ash_run","arguments":{"command":"pwd"}}}"#,
    );
    assert_eq!(pwd_resp["id"], 3);
    let cwd_text = pwd_resp["result"]["structuredContent"]["stdout"]
        .as_str()
        .unwrap_or("");
    assert!(
        cwd_text.contains("workspace_sub"),
        "expected persisted cwd in MCP session, got: {cwd_text}"
    );

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "ash agent serve should exit 0 on EOF");

    let _ = std::fs::remove_dir_all(&base);
}


#[test]
fn cli_agent_serve_mcp_background_job_wait_and_kill() {
    let bin = env!("CARGO_BIN_EXE_ash");
    let mut child = Command::new(bin)
        .args(["agent", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ash agent serve");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);

    fn send_and_read(
        stdin: &mut std::process::ChildStdin,
        reader: &mut BufReader<std::process::ChildStdout>,
        msg: &str,
    ) -> serde_json::Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("valid JSON-RPC response")
    }

    let bg_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"[Console]::Out.WriteLine('SVC_READY'); [Console]::Out.Flush(); Start-Sleep -Seconds 10\""
    } else {
        "sh -c \"printf 'SVC_READY\\n'; sleep 10\""
    };

    let start_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "ash_job_start",
            "arguments": { "command": bg_cmd }
        }
    })
    .to_string();
    let start_resp = send_and_read(&mut stdin, &mut reader, &start_req);
    assert_eq!(start_resp["result"]["isError"], false);
    let job_id = start_resp["result"]["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();

    let wait_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "ash_job_wait",
            "arguments": {
                "job_id": job_id,
                "until_pattern": "SVC_READY",
                "timeout_ms": 10000
            }
        }
    })
    .to_string();
    let wait_resp = send_and_read(&mut stdin, &mut reader, &wait_req);
    assert_eq!(wait_resp["result"]["structuredContent"]["matched"], true);

    let kill_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "ash_job_kill",
            "arguments": { "job_id": job_id }
        }
    })
    .to_string();
    let kill_resp = send_and_read(&mut stdin, &mut reader, &kill_req);
    assert_eq!(
        kill_resp["result"]["structuredContent"]["state"],
        "killed"
    );

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "ash agent serve should exit 0 on EOF");
}
