//! PLAN-084 T-03: the interactive AutoScript session on a real console.
//!
//! `ash` runs on its own hidden console; the test joins that console, types
//! into the F2 editor and reads the screen back (see `support/console_driver`).
//! The oracle is the screen (text the script printed, never text the script
//! contains — the editor echoes the script back), the `ASH_ENGINE_TRACE`
//! records and files on disk.
//!
//! An interactive `ash` reads the user's home as any interactive start does
//! (`~/.ashrc`, config, plugins); the process is ended rather than exited, so
//! no history is written there.

#[path = "support/console_driver.rs"]
mod console_driver;

use console_driver::{ash_bin, ConsoleChild, Scratch};

/// Control: the default engine runs an editor submission and returns to the
/// prompt. The printed text is built at run time so the editor's echo of the
/// script cannot satisfy the wait.
#[test]
fn the_default_engine_runs_an_editor_submission() {
    let start = std::time::Instant::now();
    let scratch = Scratch::new("control");
    let child = ConsoleChild::spawn(&ash_bin(), &[], &scratch.cwd, &scratch.env());
    let up = start.elapsed();
    assert!(
        child.wait_for("AutoShell v0.1.0"),
        "no banner:\n{}",
        child.screen()
    );
    let banner = start.elapsed();
    let before = scratch.trace().len();

    child.submit(r#"print("repl-" + "smoke")"#);
    let submitted = start.elapsed();
    assert!(
        child.wait_for("repl-smoke"),
        "no output:\n{}",
        child.screen()
    );
    eprintln!(
        "timing the_default_engine_runs_an_editor_submission: spawn {up:?}, banner {:?}, submit {:?}, output {:?}, total {:?}",
        banner - up,
        submitted - banner,
        start.elapsed() - submitted,
        start.elapsed()
    );

    let trace = scratch.trace();
    assert_eq!(
        trace.len(),
        before + 1,
        "one dispatch for one submission: {trace:?}"
    );
    assert_eq!(
        trace.last().map(String::as_str),
        Some("engine=autovm entry=repl outcome=ok")
    );
    assert!(child.exit_code().is_none(), "the shell keeps running");
    child.close();
}
