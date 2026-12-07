use std::sync::Mutex;

use ash_server::{
    http::create_router_with_guard,
    parse_script_engine_opt, resolve_script_engine_from_env, spawn_with_script_engine,
    types::{BootSnapshot, CommandStatus, ShellEvent},
    SCRIPT_ENGINE_ENV,
};
use auto_shell::script_engine::ScriptEngine;
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use tower::ServiceExt;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempDirGuard(std::path::PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_av_only_script(dir: &std::path::Path) -> std::path::PathBuf {
    // PLAN-1182 `parse_u64` + `is` inside a function runs cleanly on explicit `av`
    // (wrapped in `fn` so the variant local is not top-level `state_save`d).
    let script = dir.join("av_only.ash");
    std::fs::write(
        &script,
        r#"fn check_av() {
    let r = "42".parse_u64()
    is r {
        Some(v) => print("parsed=42")
        None => print("none")
    }
}
check_av()
"#,
    )
    .expect("write av_only.ash");
    script
}

async fn recv_result(
    rx: &mut tokio::sync::broadcast::Receiver<ShellEvent>,
    target_block: usize,
) -> ash_server::CommandResult {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let ev = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for CommandResult")
            .expect("event channel closed");
        if let ShellEvent::CommandResult(res) = ev {
            if res.block_id == target_block {
                return res;
            }
        }
    }
}

#[test]
fn parse_script_engine_opt_accepts_valid_and_rejects_unknown_fail_closed() {
    assert_eq!(parse_script_engine_opt(None), Ok(ScriptEngine::Av));
    assert_eq!(parse_script_engine_opt(Some("")), Ok(ScriptEngine::Av));
    assert_eq!(
        parse_script_engine_opt(Some("   ")),
        Ok(ScriptEngine::Av)
    );
    let retired_err = parse_script_engine_opt(Some("autovm"))
        .expect_err("explicit autovm must be retired");
    assert!(
        retired_err.contains("ash.engine/autovm-retired"),
        "expected ash.engine/autovm-retired, got: {retired_err}"
    );
    assert_eq!(parse_script_engine_opt(Some("av")), Ok(ScriptEngine::Av));

    for bad in ["AV", "Av", "ace-av", "bogus", "autovm "] {
        let err = parse_script_engine_opt(Some(bad)).expect_err("must reject unknown engine");
        assert!(err.contains("invalid"), "unexpected err for {bad:?}: {err}");
    }
}

#[test]
fn resolve_script_engine_from_env_reads_and_validates() {
    let _guard = ENV_LOCK.lock().unwrap();
    let prev = std::env::var(SCRIPT_ENGINE_ENV).ok();

    std::env::set_var(SCRIPT_ENGINE_ENV, "av");
    assert_eq!(resolve_script_engine_from_env(), Ok(ScriptEngine::Av));

    std::env::set_var(SCRIPT_ENGINE_ENV, "bogus");
    assert!(resolve_script_engine_from_env().is_err());

    match prev {
        Some(v) => std::env::set_var(SCRIPT_ENGINE_ENV, v),
        None => std::env::remove_var(SCRIPT_ENGINE_ENV),
    }
}

#[tokio::test]
async fn boot_snapshot_exposes_selected_script_engine() {
    let handle_default = spawn_with_script_engine(ScriptEngine::AutoVm);
    let app_default = create_router_with_guard(handle_default, Default::default());
    let resp = app_default
        .oneshot(
            Request::builder()
                .uri("/api/command_list")
                .header("host", "localhost:3000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["script_engine"], "autovm");

    let handle_av = spawn_with_script_engine(ScriptEngine::Av);
    let app_av = create_router_with_guard(handle_av, Default::default());
    let resp_av = app_av
        .oneshot(
            Request::builder()
                .uri("/api/command_list")
                .header("host", "localhost:3000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_av.status(), StatusCode::OK);
    let body_av = to_bytes(resp_av.into_body(), usize::MAX).await.unwrap();
    let snap_av: BootSnapshot = {
        let v: serde_json::Value = serde_json::from_slice(&body_av).unwrap();
        assert_eq!(v["script_engine"], "av");
        BootSnapshot {
            cwd: v["cwd"].as_str().unwrap().to_string(),
            home: v["home"].as_str().unwrap().to_string(),
            commands: vec![],
            script_engine: v["script_engine"].as_str().unwrap().to_string(),
        }
    };
    assert_eq!(snap_av.script_engine, "av");
}

#[tokio::test]
async fn explicit_av_engine_executes_migrated_script_and_reports_engine() {
    let tmp = TempDirGuard::new("ash-server-av");
    let script = write_av_only_script(tmp.path());
    let script_fwd = script.to_string_lossy().replace('\\', "/");

    let handle = spawn_with_script_engine(ScriptEngine::Av);
    let mut rx = handle.subscribe();
    let _ = handle.command_list().await.expect("boot ready");
    let app = create_router_with_guard(handle, Default::default());

    let payload = serde_json::json!({
        "block_id": 101,
        "cmd": format!("script \"{script_fwd}\"")
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/run_command")
                .header("host", "localhost:3000")
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let res = recv_result(&mut rx, 101).await;
    assert_eq!(res.script_engine, "av");
    assert!(
        matches!(res.status, CommandStatus::Success),
        "unexpected result: {}",
        serde_json::to_string(&res).unwrap()
    );
    assert_eq!(res.exit_code, 0);
    let out_json = serde_json::to_string(&res.output).unwrap();
    assert!(out_json.contains("parsed=42"), "unexpected output: {out_json}");
}

#[tokio::test]
async fn per_request_override_runs_av_and_restores_default_without_leak() {
    let tmp = TempDirGuard::new("ash-server-override");
    let script = write_av_only_script(tmp.path());
    let script_fwd = script.to_string_lossy().replace('\\', "/");

    let handle = spawn_with_script_engine(ScriptEngine::AutoVm);
    let mut rx = handle.subscribe();
    let _ = handle.command_list().await.expect("boot ready");
    let app = create_router_with_guard(handle, Default::default());

    // 1. Per-request override to `av`
    let req1 = serde_json::json!({
        "block_id": 201,
        "cmd": format!("script \"{script_fwd}\""),
        "script_engine": "av"
    });
    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/run_command")
                .header("host", "localhost:3000")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let res1 = recv_result(&mut rx, 201).await;
    assert_eq!(res1.script_engine, "av");
    assert_eq!(res1.exit_code, 0);
    let out1 = serde_json::to_string(&res1.output).unwrap();
    assert!(out1.contains("parsed=42"), "unexpected out1: {out1}");

    // 2. Subsequent request without override must fall back to default `autovm`
    let req2 = serde_json::json!({
        "block_id": 202,
        "cmd": "echo default-ok"
    });
    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/run_command")
                .header("host", "localhost:3000")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let res2 = recv_result(&mut rx, 202).await;
    assert_eq!(res2.script_engine, "autovm");
}

#[tokio::test]
async fn invalid_request_script_engine_returns_400_without_dispatch() {
    let handle = spawn_with_script_engine(ScriptEngine::AutoVm);
    let mut rx = handle.subscribe();
    let _ = handle.command_list().await.expect("boot ready");
    let app = create_router_with_guard(handle, Default::default());

    let req = serde_json::json!({
        "block_id": 301,
        "cmd": "echo should-not-run",
        "script_engine": "bogus"
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/run_command")
                .header("host", "localhost:3000")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let msg = String::from_utf8_lossy(&body);
    assert!(msg.contains("invalid script_engine"), "unexpected body: {msg}");

    let recv = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await;
    assert!(recv.is_err(), "no CommandResult should be emitted on 400");
}

#[tokio::test]
async fn av_script_error_reports_failed_status_not_success() {
    let tmp = TempDirGuard::new("ash-server-av-err");
    let script = tmp.path().join("bad_av.ash");
    std::fs::write(&script, "let broken = unknown_symbol_xyz\n").expect("write bad_av.ash");
    let script_fwd = script.to_string_lossy().replace('\\', "/");

    let handle = spawn_with_script_engine(ScriptEngine::AutoVm);
    let mut rx = handle.subscribe();
    let _ = handle.command_list().await.expect("boot ready");
    let app = create_router_with_guard(handle, Default::default());

    let req = serde_json::json!({
        "block_id": 401,
        "cmd": format!("script \"{script_fwd}\""),
        "script_engine": "av"
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/run_command")
                .header("host", "localhost:3000")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let res = recv_result(&mut rx, 401).await;
    assert_eq!(res.script_engine, "av");
    assert_ne!(res.exit_code, 0);
    assert!(matches!(res.status, CommandStatus::Failed(_)));
}
