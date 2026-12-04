//! PLAN-088: Same-session AV compilation reuse verification (V-01, V-02, V-03).

use auto_shell::script_engine::ScriptEngine;
use auto_shell::script_session::RunOutcome;
use auto_shell::Shell;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn ash_bin() -> PathBuf {
    std::env::var_os("ASH_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")))
}

const HELPER_RS: &str = r#"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(marker) = args.first() {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(marker)
            .unwrap();
        writeln!(f, "tick").unwrap();
    }
    print!("ok");
}
"#;

fn helper_bin() -> &'static PathBuf {
    static HELPER: OnceLock<PathBuf> = OnceLock::new();
    HELPER.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("ash-p088-helper-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("helper dir");
        let src = dir.join("helper.rs");
        let exe = dir.join(if cfg!(windows) { "helper.exe" } else { "helper" });
        fs::write(&src, HELPER_RS).expect("write helper.rs");
        let status = Command::new("rustc")
            .arg("-O")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .status()
            .expect("rustc");
        assert!(status.success(), "rustc failed");
        exe
    })
}

struct Scratch {
    root: PathBuf,
    reuse_trace: PathBuf,
    autovm_trace: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "ash-p088-{tag}-{}-{nanos}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("root");
        Self {
            reuse_trace: root.join("reuse-trace.log"),
            autovm_trace: root.join("autovm-trace.log"),
            root,
        }
    }

    fn reuse_lines(&self) -> Vec<String> {
        fs::read_to_string(&self.reuse_trace)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn autovm_lines(&self) -> Vec<String> {
        fs::read_to_string(&self.autovm_trace)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn av_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[test]
fn v01_repeated_submissions_skip_compile_and_track_live_values_with_ab_control() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let scratch = Scratch::new("v01");
    let _ = ash_bin();
    let helper = helper_bin();
    let marker = scratch.root.join("marker.txt");
    let cmd = format!("\"{}\"", av_escape(helper.to_str().unwrap()));
    let marker_arg = format!("\"{}\"", av_escape(marker.to_str().unwrap()));
    let exec_expr = format!(
        "count = count + 1\n\
         var res = shell_exec(\"{} {}\")\n\
         print(\"n=\" + count.to_str() + \":\" + res.outcome + \"\")\n",
        av_escape(&cmd),
        av_escape(&marker_arg)
    );

    // 1. Warm reuse run
    std::env::set_var("ASH_AV_REUSE_TRACE", &scratch.reuse_trace);
    std::env::set_var("ASH_AUTOVM_TRACE", &scratch.autovm_trace);
    std::env::remove_var("ASH_AV_REUSE");

    let mut shell = Shell::with_script_engine(ScriptEngine::Av);
    let mut vals = Vec::new();
    let mut warm_wall_us = Vec::new();

    assert_eq!(shell.execute_av_editor("var count = 0"), RunOutcome::Success);
    for round in 0..5 {
        let t0 = Instant::now();
        let outcome = shell.execute_av_editor(&exec_expr);
        let elapsed = t0.elapsed().as_micros();
        assert_eq!(outcome, RunOutcome::Success, "round {round}");
        let out = shell
            .eval_auto("count")
            .expect("read count")
            .unwrap_or_default();
        vals.push(out);
        if round > 0 {
            warm_wall_us.push(elapsed);
        }
    }

    let lines = scratch.reuse_lines();
    let compile_count = lines
        .iter()
        .filter(|l| l.contains("event=compile "))
        .count();
    let hit_count = lines.iter().filter(|l| l.contains("event=hit ")).count();
    assert!(hit_count >= 3, "expected >=3 warm hits, got: {lines:?}");
    assert!(
        lines
            .iter()
            .filter(|l| l.contains("event=hit "))
            .all(|l| l.contains("compile_us=0 ")),
        "warm hit must skip compile: {lines:?}"
    );
    assert_eq!(vals, vec!["1", "2", "3", "4", "5"]);
    assert_eq!(
        fs::read_to_string(&marker).unwrap().lines().count(),
        5,
        "host marker written once per submission"
    );
    assert!(
        scratch.autovm_lines().is_empty(),
        "AutoVM trace must be empty: {:?}",
        scratch.autovm_lines()
    );

    // 2. A/B fresh-compile control (`ASH_AV_REUSE=0`)
    std::env::set_var("ASH_AV_REUSE", "0");
    let mut control = Shell::with_script_engine(ScriptEngine::Av);
    assert_eq!(control.execute_av_editor("var count = 0"), RunOutcome::Success);
    let mut control_vals = Vec::new();
    let mut cold_wall_us = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        assert_eq!(control.execute_av_editor(&exec_expr), RunOutcome::Success);
        cold_wall_us.push(t0.elapsed().as_micros());
        control_vals.push(
            control
                .eval_auto("count")
                .expect("read count")
                .unwrap_or_default(),
        );
    }
    assert_eq!(vals, control_vals);
    eprintln!(
        "PLAN-088 V-01 timing: compile_events={compile_count} hit_events={hit_count} warm_wall_us={warm_wall_us:?} cold_control_wall_us={cold_wall_us:?}"
    );

    std::env::remove_var("ASH_AV_REUSE");
    std::env::remove_var("ASH_AV_REUSE_TRACE");
    std::env::remove_var("ASH_AUTOVM_TRACE");
}

#[test]
fn v02_v03_invalidation_isolation_policy_recovery_and_close() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let scratch = Scratch::new("v02-v03");
    std::env::set_var("ASH_AV_REUSE_TRACE", &scratch.reuse_trace);
    std::env::set_var("ASH_AUTOVM_TRACE", &scratch.autovm_trace);
    std::env::remove_var("ASH_AV_REUSE");

    let mut shell1 = Shell::with_script_engine(ScriptEngine::Av);
    assert_eq!(
        shell1.execute_av_editor("fn f(x int) int {\n    return x + 1\n}\nvar v = 10\nvar out = f(v)"),
        RunOutcome::Success
    );
    assert_eq!(shell1.eval_auto("out").expect("eval out 1").as_deref(), Some("11"));
    assert_eq!(shell1.eval_auto("out").expect("eval out 2").as_deref(), Some("11"));
    let hits_before = scratch
        .reuse_lines()
        .iter()
        .filter(|l| l.contains("event=hit "))
        .count();
    assert!(hits_before >= 1);

    // Reshape declaration -> invalidates schema_epoch and reads new result
    assert_eq!(
        shell1.execute_av_editor("fn f(x int) int {\n    return x + 100\n}\nout = f(v)"),
        RunOutcome::Success
    );
    assert_eq!(shell1.eval_auto("out").expect("eval out 3").as_deref(), Some("110"));

    // Session isolation: second Shell cannot read `v`
    let mut shell2 = Shell::with_script_engine(ScriptEngine::Av);
    let iso = shell2.execute_av_editor("print(v.to_str())");
    assert!(matches!(iso, RunOutcome::Failed(_)), "isolated session: {iso:?}");

    // Policy revocation on an already-cached warm script -> hits cache, refused by current Shell
    let target_file = scratch.root.join("denied.txt");
    let write_script = format!(
        "system(\"echo hi > {}\")",
        av_escape(target_file.to_str().unwrap())
    );
    assert_eq!(shell1.execute_av_editor(&write_script), RunOutcome::Success);
    assert!(target_file.exists());
    fs::remove_file(&target_file).expect("remove target_file");

    let mut ro = ash_core::security::SecurityPolicy::default();
    ro.read_only = true;
    shell1.set_policy(ro);
    let denied = shell1.execute_av_editor(&write_script);
    assert!(matches!(denied, RunOutcome::Failed(ref m) if m.contains("shell.denied")));
    assert!(!target_file.exists());

    // Error submission does not clobber committed bindings
    let err = shell1.execute_av_editor("var broken = 1 / 0");
    assert!(matches!(err, RunOutcome::Failed(_)));
    assert_eq!(shell1.eval_auto("out").expect("eval out 4").as_deref(), Some("110"));

    // Close releases cache and refuses subsequent submissions
    assert!(shell1.av_prepared_cache_len() > 0);
    shell1.close_av_session();
    assert_eq!(shell1.av_prepared_cache_len(), 0);
    let post_close = shell1.execute_av_editor("print(\"after-close\")");
    assert!(
        matches!(post_close, RunOutcome::Failed(ref m) if m.contains("ace.shell/session-closed")),
        "expected session-closed, got: {post_close:?}"
    );
    assert!(scratch.autovm_lines().is_empty());

    std::env::remove_var("ASH_AV_REUSE_TRACE");
    std::env::remove_var("ASH_AUTOVM_TRACE");
}
