//! Integration & unit tests for PLAN-092 (Phase 3B):
//! - Thread-safe `ShellVars` (zero global `std::env::set_var` mutation) + `ENV_CONVERSIONS`
//! - Reversible `overlay use / hide / list`
//! - Fish-style cross-session Universal Variables (`set -U`, `set -Ux`, `unset -U`)
//! - Job control (`&`, `wait`, `disown`, `$PIPESTATUS`, `${PIPESTATUS[i]}`)

use auto_shell::shell::Shell;
use auto_val::{Array, Value};

#[test]
fn t01_thread_safe_shell_vars_and_env_conversions() {
    let mut shell_a = Shell::new();
    let mut shell_b = Shell::new();
    shell_a.set_bash_compat(true);
    shell_b.set_bash_compat(true);

    shell_a.execute("export ASH_PHASE3B_ISOLATED=hello_a").unwrap();

    // Shell A sees it; parent process std::env is untouched; Shell B does NOT see it.
    assert!(std::env::var("ASH_PHASE3B_ISOLATED").is_err());
    let out_a = shell_a.execute("echo $ASH_PHASE3B_ISOLATED").unwrap().unwrap();
    assert_eq!(out_a.trim(), "hello_a");

    let out_b = shell_b.execute("echo $ASH_PHASE3B_ISOLATED").unwrap().unwrap_or_default();
    assert!(out_b.trim().is_empty(), "shell_b leaked env: {out_b}");

    // External child process spawned by Shell A receives it via ProcessEnv
    let child_cmd = if cfg!(windows) {
        "cmd /c echo %ASH_PHASE3B_ISOLATED% | cat"
    } else {
        "sh -c \"echo $ASH_PHASE3B_ISOLATED\" | cat"
    };
    let child_out = shell_a.execute(child_cmd).unwrap().unwrap();
    assert!(child_out.contains("hello_a"), "child_out={child_out}");

    // `env` table reflects session-local variable
    let env_table = shell_a.execute("env").unwrap().unwrap();
    assert!(env_table.contains("ASH_PHASE3B_ISOLATED"));

    // `unset` removes it from Shell A without touching std::env
    shell_a.execute("unset ASH_PHASE3B_ISOLATED").unwrap();
    let after_unset = shell_a.execute("echo $ASH_PHASE3B_ISOLATED").unwrap().unwrap_or_default();
    assert!(after_unset.trim().is_empty());

    // ENV_CONVERSIONS: list <-> delimited string
    shell_a.execute("env-conv add MY_TAGS ,").unwrap();
    shell_a.execute("export MY_TAGS=alpha,beta,gamma").unwrap();
    let structured = shell_a.vars().get_env_structured("MY_TAGS");
    if let Value::Array(arr) = structured {
        let strs: Vec<String> = arr.iter().map(|v| v.as_str().to_string()).collect();
        assert_eq!(strs, vec!["alpha", "beta", "gamma"]);
    } else {
        panic!("expected Value::Array from get_env_structured");
    }
    shell_a.vars_mut().set_env_structured(
        "MY_TAGS",
        &Value::Array(Array::from_vec(vec![Value::str("x"), Value::str("y")])),
    );
    assert_eq!(shell_a.vars().get_env("MY_TAGS").as_deref(), Some("x,y"));
}

#[test]
fn t02_reversible_overlay_use_hide_list() {
    let mut shell = Shell::new();
    shell.set_bash_compat(true);

    let tmp = std::env::temp_dir().join(format!("ash_phase3b_ov_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let ov_file = tmp.join("dev.env");
    std::fs::write(
        &ov_file,
        "export OV_ONLY=from_ov\nexport OV_EXIST=overridden\nalias ov_say=echo hello_ov\n",
    )
    .unwrap();

    shell.execute("export OV_EXIST=original").unwrap();
    let cmd_use = format!("overlay use {} --as dev", ov_file.display());
    shell.execute(&cmd_use).unwrap();

    assert_eq!(shell.vars().get_env("OV_ONLY").as_deref(), Some("from_ov"));
    assert_eq!(shell.vars().get_env("OV_EXIST").as_deref(), Some("overridden"));
    let list_out = shell.execute("overlay list").unwrap().unwrap();
    assert!(list_out.contains("dev"), "list_out={list_out}");
    let alias_out = shell.execute("ov_say").unwrap().unwrap();
    assert_eq!(alias_out.trim(), "hello_ov");

    // Hide overlay -> exact rollback
    shell.execute("overlay hide dev").unwrap();
    assert_eq!(shell.vars().get_env("OV_EXIST").as_deref(), Some("original"));
    assert_eq!(shell.vars().get_env("OV_ONLY"), None);
    let list_after = shell.execute("overlay list").unwrap().unwrap();
    assert!(list_after.contains("No active overlays"), "list_after={list_after}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn t03_cross_session_universal_variables() {
    let tmp = std::env::temp_dir().join(format!("ash_phase3b_univ_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let store_path = tmp.join("universal.json");

    let mut shell_a = Shell::new();
    let mut shell_b = Shell::new();
    shell_a.set_bash_compat(true);
    shell_b.set_bash_compat(true);
    shell_a.set_universal_vars_path(store_path.clone());
    shell_b.set_universal_vars_path(store_path);

    shell_a.execute("set -U SHARED_THEME cyan").unwrap();
    let out_b = shell_b.execute("echo $SHARED_THEME").unwrap().unwrap();
    assert_eq!(out_b.trim(), "cyan");

    shell_a.execute("set -Ux SHARED_EXP 42").unwrap();
    let child_cmd = if cfg!(windows) {
        "cmd /c echo %SHARED_EXP% | cat"
    } else {
        "sh -c \"echo $SHARED_EXP\" | cat"
    };
    let child_out = shell_b.execute(child_cmd).unwrap().unwrap();
    assert!(child_out.contains("42"), "child_out={child_out}");

    shell_b.execute("unset -U SHARED_THEME").unwrap();
    let out_a = shell_a.execute("echo $SHARED_THEME").unwrap().unwrap_or_default();
    assert!(out_a.trim().is_empty(), "out_a={out_a}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn t04_job_control_wait_disown_and_pipestatus() {
    let mut shell = Shell::new();
    shell.set_bash_compat(true);

    // Background job + wait
    let bg_cmd = if cfg!(windows) {
        "cmd /c echo bg_done &"
    } else {
        "sh -c \"sleep 0.05\" &"
    };
    shell.execute(bg_cmd).unwrap();
    shell.execute("wait").unwrap();
    assert_eq!(shell.last_exit_code(), 0);
    let jobs_out = shell.execute("jobs").unwrap().unwrap();
    assert!(jobs_out.contains("No active jobs"), "jobs_out={jobs_out}");

    // Background job + disown
    let bg_disown = if cfg!(windows) {
        "cmd /c ping -n 2 127.0.0.1 >nul &"
    } else {
        "sh -c \"sleep 0.2\" &"
    };
    shell.execute(bg_disown).unwrap();
    let disown_out = shell.execute("disown %2").unwrap().unwrap();
    assert!(disown_out.contains("Disowned"), "disown_out={disown_out}");
    let jobs_after_disown = shell.execute("jobs").unwrap().unwrap();
    assert!(jobs_after_disown.contains("No active jobs"));

    // $PIPESTATUS across a multi-stage pipeline
    let pipe_cmd = if cfg!(windows) {
        "cmd /c \"echo one && exit /b 7\" | wc -l"
    } else {
        "sh -c \"echo one; exit 7\" | wc -l"
    };
    let _ = shell.execute(pipe_cmd).unwrap();
    let ps = shell.execute("echo $PIPESTATUS").unwrap().unwrap();
    let ps0 = shell.execute("echo ${PIPESTATUS[0]}").unwrap().unwrap();
    let ps1 = shell.execute("echo ${PIPESTATUS[1]}").unwrap().unwrap();
    assert_eq!(ps.trim(), "7 0", "ps={ps}");
    assert_eq!(ps0.trim(), "7", "ps0={ps0}");
    assert_eq!(ps1.trim(), "0", "ps1={ps1}");
}
