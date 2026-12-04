//! Phase 3D integration tests: foreground Ctrl+Z suspension, job ID
//! preservation across `fg`/`bg`, `suspend <id>`, and job notifications.

use auto_shell::shell::Shell;
use std::time::Duration;

fn sleep_cmd(secs: u32) -> String {
    if cfg!(windows) {
        format!("powershell -NoProfile -Command \"Start-Sleep -Seconds {secs}\"")
    } else {
        format!("sleep {secs}")
    }
}

#[test]
fn foreground_ctrl_z_suspend_bg_fg_preserves_job_id_and_cleanup() {
    auto_shell::signal::clear_suspend_request();
    let mut shell = Shell::new();
    shell.set_interactive_job_control(true);

    let cmd = sleep_cmd(10);

    // Trigger simulated Ctrl+Z shortly after the foreground command starts.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(250));
        auto_shell::signal::request_suspend();
    });

    shell
        .execute(&cmd)
        .expect("foreground suspend should return Ok(None)");
    assert_eq!(shell.last_exit_code(), 148);
    assert_eq!(shell.job_counts(), (0, 1));

    let jobs_out = shell.execute("jobs").unwrap().unwrap_or_default();
    assert!(
        jobs_out.contains("[1]") && jobs_out.contains("Stopped"),
        "expected [1] Stopped in jobs output, got: {jobs_out}"
    );

    // `bg` resumes job [1] to Running.
    shell.execute("bg 1").expect("bg 1 should succeed");
    assert_eq!(shell.job_counts(), (1, 0));
    let jobs_out2 = shell.execute("jobs").unwrap().unwrap_or_default();
    assert!(
        jobs_out2.contains("[1]") && jobs_out2.contains("Running"),
        "expected [1] Running in jobs output, got: {jobs_out2}"
    );

    // Bring job [1] to foreground and suspend it a second time -> must keep ID [1].
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(250));
        auto_shell::signal::request_suspend();
    });
    shell.execute("fg 1").expect("fg 1 suspend should succeed");
    assert_eq!(shell.last_exit_code(), 148);
    assert_eq!(shell.job_counts(), (0, 1));

    let jobs_out3 = shell.execute("jobs").unwrap().unwrap_or_default();
    assert!(
        jobs_out3.contains("[1]") && jobs_out3.contains("Stopped"),
        "expected original ID [1] Stopped after second suspend, got: {jobs_out3}"
    );

    // Clean up without leaving an orphan process.
    shell.jobs_mut().kill_job(1).expect("kill_job(1) should succeed");
    assert_eq!(shell.job_counts(), (0, 0));

    // Verify that a suspended short-lived process actually resumes and finishes after `bg`.
    let short_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"Start-Sleep -Milliseconds 600\"".to_string()
    } else {
        "sleep 0.6".to_string()
    };
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(200));
        auto_shell::signal::request_suspend();
    });
    shell.execute(&short_cmd).expect("short suspend");
    assert_eq!(shell.job_counts(), (0, 1));
    let jid = shell.jobs_mut().last_job_id().unwrap();
    shell.execute(&format!("bg {jid}")).expect("bg resume");
    let mut done_notes = Vec::new();
    for _ in 0..60 {
        done_notes = shell.reap_job_notifications();
        if !done_notes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        done_notes.iter().any(|n| n.contains("Done")),
        "resumed process should finish and emit Done notification (not stay frozen): {done_notes:?}"
    );
    auto_shell::signal::clear_suspend_request();
}

#[test]
fn suspend_builtin_and_reap_job_notifications() {
    let mut shell = Shell::new();

    // 1. Background a long-lived job, suspend it via `suspend 1`, resume via `bg 1`, then kill.
    let long_cmd = format!("{} &", sleep_cmd(10));
    shell.execute(&long_cmd).expect("background start");
    std::thread::sleep(Duration::from_millis(150));

    let susp_out = shell.execute("suspend 1").unwrap().unwrap_or_default();
    assert!(
        susp_out.contains("[1]") && susp_out.contains("Stopped"),
        "unexpected suspend output: {susp_out}"
    );
    assert_eq!(shell.job_counts(), (0, 1));

    shell.execute("bg 1").expect("bg 1");
    assert_eq!(shell.job_counts(), (1, 0));
    shell.jobs_mut().kill_job(1).expect("kill_job(1)");

    // 2. Background a fast-exiting job and verify reap_job_notifications drains once.
    let fast_cmd = if cfg!(windows) {
        "cmd /c exit 0 &".to_string()
    } else {
        "true &".to_string()
    };
    shell.execute(&fast_cmd).expect("fast background job");

    let mut notes = Vec::new();
    for _ in 0..40 {
        notes = shell.reap_job_notifications();
        if !notes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        notes.iter().any(|n| n.contains("Done")),
        "expected Done notification, got: {notes:?}"
    );
    assert!(
        shell.reap_job_notifications().is_empty(),
        "notifications should be drained once"
    );
}
