#![cfg(windows)]
//! PLAN-084 T-03: the interactive AutoScript session on a real console.
//!
//! `ash` runs on its own hidden console; the test joins that console, types
//! into the F2 editor and reads the screen back (see `support/console_driver`).
//! The oracle is the screen (text the script printed, never text the script
//! contains — the editor echoes the script back), the `ASH_ENGINE_TRACE`
//! records, files on disk and the child processes' liveness.
//!
//! Each process uses a scratch ASH home for startup files and history.

#[path = "support/console_driver.rs"]
mod console_driver;

use console_driver::{ash_bin, ConsoleChild, Scratch};
use std::time::{Duration, Instant};

/// The console is the test process's own: the driver detaches from it and
/// attaches to each shell's console, so the tests of this file take turns
/// whatever `--test-threads` says (run in parallel, two of them lost the
/// console: "open CONIN$: invalid handle").
static CONSOLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Run a test body and report its wall time (setup and cleanup included).
fn timed<T>(name: &str, body: impl FnOnce() -> T) -> T {
    let _turn = CONSOLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let start = Instant::now();
    let value = body();
    eprintln!("timing {name}: {} ms", start.elapsed().as_millis());
    value
}

/// `ash` on the candidate engine, up to its first prompt. The banner alone
/// is not enough: the startup file's dispatch is traced after it, and a
/// trace count taken in between is short by one.
fn candidate(scratch: &Scratch) -> ConsoleChild {
    let child = ConsoleChild::spawn(
        &ash_bin(),
        &["--script-engine", "av"],
        &scratch.cwd,
        &scratch.env(),
    );
    at_prompt(&child);
    child
}

fn at_prompt(child: &ConsoleChild) {
    assert!(
        child.wait_for("AutoShell v0.1.0"),
        "no banner:\n{}",
        child.screen()
    );
    assert!(child.wait_for_prompt(), "no prompt:\n{}", child.screen());
}

const DIAGNOSTIC: &str = "Error: script engine 'av'";

/// How many `av` diagnostics are on the screen.
fn diagnostic_count(screen: &str) -> usize {
    screen.matches(DIAGNOSTIC).count()
}

/// The screen from its last `av` diagnostic on — what the submission that
/// just failed wrote.
fn last_diagnostic(screen: &str) -> &str {
    screen
        .rmatch_indices(DIAGNOSTIC)
        .next()
        .map_or("", |(at, _)| &screen[at..])
}

/// A screen line with the console's width wraps flattened to single spaces,
/// so a message can be matched however the screen happened to fold it.
fn flattened(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Control: AutoVM runs an editor submission and returns to the
/// prompt. The printed text is built at run time so the editor's echo of the
/// script cannot satisfy the wait.
#[test]
fn explicit_autovm_runs_an_editor_submission() {
    timed("explicit_autovm_runs_an_editor_submission", || {
        let scratch = Scratch::new("control");
        let child = ConsoleChild::spawn(
            &ash_bin(), &["--script-engine", "autovm"], &scratch.cwd, &scratch.env(),
        );
        at_prompt(&child);
        let before = scratch.trace().len();

        child.submit(r#"print("repl-" + "smoke")"#);
        assert!(
            child.wait_for("repl-smoke"),
            "no output:\n{}",
            child.screen()
        );
        assert!(
            child.wait_for_prompt(),
            "no prompt after the run:\n{}",
            child.screen()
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
    });
}

/// V-03: a session on the candidate carries text, host records, the other
/// scalars, functions and type declarations from one submission to the next;
/// a later submission may declare types of its own (`fn` before them and
/// `pub` included). A failed submission, a binding the session cannot carry
/// and an `exit` leave the session as it was; a construct left open is
/// diagnosed on the submission's own last line; and a new session (a second
/// `ash`) reads none of it.
#[test]
fn v03_the_candidate_session_carries_bindings_across_submissions() {
    timed(
        "v03_the_candidate_session_carries_bindings_across_submissions",
        || {
            let scratch = Scratch::new("v03");
            std::fs::write(scratch.cwd.join("a.txt"), "aaa\n").expect("a.txt");
            std::fs::write(scratch.cwd.join("b.txt"), "bbbb\n").expect("b.txt");
            let child = candidate(&scratch);
            let before = scratch.trace().len();

            // Declared now, read next time: the records come from the host's
            // own pipe, the type and the functions are replayed as source.
            // (Declarations precede statements in a submission.)
            child.submit(concat!(
                "type Note { id int }\n",
                "fn twice(x int) int {\n    return x * 2\n}\n",
                "fn id_of(x Note) int {\n    return x.id\n}\n",
                "var rows = > ls | sort .name\n",
                "var greeting = \"你好\"\n",
                "var count = 3\n",
                "var on = true\n",
                "var ratio = 1.5\n",
                "print(greeting + \":\" + rows[0].name)",
            ));
            assert!(
                child.wait_for("你好:a.txt"),
                "first submission:\n{}",
                child.screen()
            );
            child.submit(concat!(
                "print(greeting + \"/\" + rows[1].name)\n",
                "print(\"twice-\" + twice(count).to_str())\n",
                "if on {\n    print(\"on-true\")\n} else {\n    print(\"on-false\")\n}\n",
                "print(\"ratio-\" + ratio.to_str())\n",
                "print(\"note-\" + id_of(Note { id: 7 }).to_str())",
            ));
            assert!(
                child.wait_for("你好/b.txt"),
                "second submission:\n{}",
                child.screen()
            );
            for printed in ["twice-6", "on-true", "ratio-1.5", "note-7"] {
                assert!(
                    child.wait_for(printed),
                    "{printed} is missing:\n{}",
                    child.screen()
                );
            }

            // A later submission may declare a type of its own while the
            // session carries bindings, and redeclare one nothing carried
            // uses: its leading declarations stand ahead of the read-backs.
            child.submit(
                "type Point { x int }\nvar q = Point { x: 1 }\nprint(\"q-\" + q.x.to_str())",
            );
            assert!(
                child.wait_for("q-1"),
                "a type declared in a later submission:\n{}",
                child.screen()
            );
            child.submit(concat!(
                "type Point { x int; y int }\n",
                "var r = Point { x: 1, y: 2 }\n",
                "print(\"r-\" + r.y.to_str())",
            ));
            assert!(
                child.wait_for("r-2"),
                "a carried type redeclared:\n{}",
                child.screen()
            );
            child.submit(concat!(
                "fn mk() int {\n    return 3\n}\n",
                "type Tag { id int }\n",
                "var t = Tag { id: mk() }\n",
                "print(\"t-\" + t.id.to_str())",
            ));
            assert!(
                child.wait_for("t-3"),
                "a `fn` and then a `type` lead the submission:\n{}",
                child.screen()
            );
            child.submit(concat!(
                "pub type Pub { id int }\n",
                "var p = Pub { id: 4 }\n",
                "print(\"p-\" + p.id.to_str())",
            ));
            assert!(
                child.wait_for("p-4"),
                "a `pub type` leads the submission:\n{}",
                child.screen()
            );

            // A construct left open swallows the session's save trailer; the
            // diagnostic still names the submission's last line.
            for (submission, code) in [
                ("var x = (1", "source.syntax"),
                ("var t = \"abc", "source.lex"),
            ] {
                let errors = diagnostic_count(&child.screen());
                child.submit(submission);
                assert!(
                    child.wait_until(|screen| diagnostic_count(screen) > errors),
                    "the diagnostic of {submission:?}:\n{}",
                    child.screen()
                );
                let screen = child.screen();
                let diagnostic = last_diagnostic(&screen);
                assert!(
                    diagnostic.contains(&format!(
                        "text diagnostic `{code}` (line 1 of the rewritten program)"
                    )),
                    "an open construct names the text's last line: {diagnostic}"
                );
            }

            // A failed submission: nothing of it is carried — neither its
            // binding nor its function — and what was carried before still
            // reads. The diagnostic is counted from the ones already on
            // screen (a startup file's error would be one).
            let errors = diagnostic_count(&child.screen());
            child.submit(concat!(
                "fn later_fn() int {\n    return 1\n}\n",
                "var later = 1\n",
                "var n = missing + 1\n",
                "print(\"unreachable-\" + \"text\")",
            ));
            assert!(
                child.wait_until(|screen| diagnostic_count(screen) > errors),
                "the failed submission's diagnostic:\n{}",
                child.screen()
            );
            let screen = child.screen();
            let diagnostic = last_diagnostic(&screen).split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                diagnostic.contains("bind diagnostic `source.undefined`"),
                "an undefined name is a bind diagnostic: {diagnostic}"
            );
            // Its line is the submission's own: the carried declarations
            // and bindings ahead of it in the program do not count.
            assert!(
                diagnostic.contains("(line 5 of the rewritten program)"),
                "the diagnostic counts lines from the submission: {diagnostic}"
            );
            assert!(
                !screen.contains("unreachable-text"),
                "nothing after the failure ran"
            );
            child.submit("print(state_load_text(\"later\"))");
            assert!(
                child.wait_for("nothing saved under `later`"),
                "the failed submission's binding was not carried:\n{}",
                child.screen()
            );
            let errors = diagnostic_count(&child.screen());
            child.submit("print(later_fn().to_str())");
            assert!(
                child.wait_until(|screen| {
                    last_diagnostic(screen).contains("no function named `later_fn`")
                        && diagnostic_count(screen) > errors
                }),
                "the failed submission's function was not carried:\n{}",
                child.screen()
            );

            // `exit(code)` ends the submission with that status; what it
            // declared on the way is not carried either.
            child.submit("var gone = 2\nexit(3)");
            assert!(
                child.wait_for_prompt(),
                "no prompt after the exit:\n{}",
                child.screen()
            );
            child.submit("print(state_load_text(\"gone\"))");
            assert!(
                child.wait_for("nothing saved under `gone`"),
                "the exit submission's binding was not carried:\n{}",
                child.screen()
            );

            // A binding the session cannot carry fails the whole submission
            // at the session's own save of it — not at a line of the
            // submission — and still nothing is carried.
            let errors = diagnostic_count(&child.screen());
            child.submit("var narrow = [1u8]\nprint(\"unreachable-\" + \"list\")");
            assert!(
                child.wait_until(|screen| diagnostic_count(screen) > errors),
                "the non-carryable binding's diagnostic:\n{}",
                child.screen()
            );
            let screen = child.screen();
            let raw = last_diagnostic(&screen);
            // The console wraps a long diagnostic at the screen width, and
            // where it wraps moves whenever the prefix before it changes
            // length (PLAN-984 B-SHELL: the diagnostic gained its "in the
            // session's …" segment after the pilot was archived).
            let diagnostic = flattened(raw);
            assert!(
                diagnostic.contains("bind diagnostic `source.shell-host-argument`")
                    && diagnostic.contains("(`u8`): only `int` has a typed read")
                    && diagnostic.contains("(in the session's declarations or saves around it)"),
                "the save of a `u8` list is refused by name at no line of the submission: {raw}"

            );
            assert!(
                !screen.contains("unreachable-list"),
                "nothing in that submission ran"
            );
            child.submit("print(greeting + \"?\" + rows[1].name)");
            assert!(
                child.wait_for("你好?b.txt"),
                "after the non-carryable binding:\n{}",
                child.screen()
            );
            assert!(
                child.wait_for_prompt(),
                "no prompt after the last run:\n{}",
                child.screen()
            );

            let trace = scratch.trace();
            assert!(
                trace.len() == before + 15,
                "fifteen dispatches, one per submission: {trace:?}"
            );
            let outcomes: Vec<String> = trace[before..]
                .iter()
                .map(|line| {
                    line.strip_prefix("engine=av entry=repl ")
                        .expect("every dispatch is the candidate's")
                        .to_owned()
                })
                .collect();
            assert_eq!(
                outcomes,
                [
                    "outcome=ok",
                    "outcome=ok",
                    "outcome=ok",
                    "outcome=ok",
                    "outcome=ok",
                    "outcome=ok",
                    "outcome=text/source.syntax",
                    "outcome=text/source.lex",
                    "outcome=bind/source.undefined",
                    "outcome=run/av.error",
                    "outcome=bind/source.undefined",
                    "outcome=exit/3",
                    "outcome=run/av.error",
                    "outcome=bind/source.shell-host-argument",
                    "outcome=ok",
                ]
            );
            child.close();

            // A new session is a new process: it reads none of the bindings.
            let other = candidate(&scratch);
            other.submit("print(state_load_text(\"greeting\"))");
            assert!(
                other.wait_for("nothing saved under `greeting`"),
                "the new session has no carried text:\n{}",
                other.screen()
            );
            assert!(
                !other.screen().contains("你好"),
                "nothing of the old session"
            );
            other.close();
        },
    );
}

#[test]
fn explicit_av_uses_one_session_for_startup_imports_prompt_and_editors() {
    assert_av_session_for_shell_entries(
        "explicit_av_uses_one_session_for_startup_imports_prompt_and_editors",
        &["--script-engine", "av"],
    );
}

#[cfg(windows)]
#[test]
fn windows_default_av_uses_one_session_for_startup_imports_prompt_and_editors() {
    assert_av_session_for_shell_entries(
        "windows_default_av_uses_one_session_for_startup_imports_prompt_and_editors",
        &[],
    );
}

fn assert_av_session_for_shell_entries(name: &str, args: &[&str]) {
    timed(name, || {
        use std::fs;

        let scratch = Scratch::new("all-entrypoints");
        let env = scratch.env();
        let home = scratch.root.join("home");
        let config = home.join(".config/ash");
        let plugin = config.join("plugins/fixture");
        let functions = config.join("functions");
        fs::create_dir_all(&plugin).unwrap();
        fs::create_dir_all(&functions).unwrap();
        fs::write(home.join(".ashrc"), "fn rc_value() int { return 17 }\n").unwrap();
        fs::write(plugin.join("plugin.at"), "plugin { name: \"fixture\"\n version: \"1.0.0\"\n contributions: { functions: true }\n}\n").unwrap();
        fs::write(plugin.join("functions.ash"), "fn plugin_value() int { return 23 }\n").unwrap();
        fs::write(scratch.cwd.join("library.ash"), "fn imported_value() int { return 42 }\n").unwrap();
        fs::write(functions.join("autoloaded.at"), "fn autoloaded() int { return 7314 }\n").unwrap();
        let autovm_trace = scratch.root.join("autovm.log");
        fs::write(&autovm_trace, "").unwrap();

        let child = ConsoleChild::spawn(&ash_bin(), args, &scratch.cwd, &env);
        at_prompt(&child);
        let line = |input: &str| {
            child.type_text(input);
            child.enter();
        };
        line("source library.ash");
        assert!(child.wait_until(|_| scratch.trace().len() >= 3), "missing startup/source records: {:?}\n{}", scratch.trace(), child.screen());
        line("autoloaded");
        assert!(child.wait_for("7314") && child.wait_for_prompt(), "autoloaded function: {}", child.screen());
        line(r#"print("prompt-" + rc_value().to_str())"#);
        assert!(child.wait_for("prompt-17"), "prompt: {}", child.screen());
        assert!(child.wait_for_prompt(), "prompt after direct input: {}", child.screen());
        child.submit(r#"var carried = imported_value() + plugin_value()
print("editor-" + carried.to_str())"#);
        assert!(child.wait_for("editor-65"), "F2: {}", child.screen());
        let inline_prompt = |screen: &str| matches!(screen.lines().last(), Some(">" | "#"));
        assert!(child.wait_until(inline_prompt), "prompt after F2: {}", child.screen());
        child.ctrl_o();
        assert!(child.wait_until(|screen| screen.contains("Esc ")), "Ctrl+O editor: {}", child.screen());
        child.type_text(r#"print("once-" + carried.to_str())"#);
        child.ctrl_enter();
        assert!(child.wait_for("once-65"), "Ctrl+O result: {}", child.screen());
        assert!(child.wait_until(inline_prompt), "prompt after Ctrl+O: {}", child.screen());
        line("exit");
        assert!(child.wait_until(|_| child.exit_code() == Some(0)), "graceful exit: {}", child.screen());
        child.close();

        let trace = scratch.trace();
        assert_eq!(trace.len(), 8, "{trace:?}");
        assert!(trace.iter().all(|event| event == "engine=av entry=repl outcome=ok"), "{trace:?}");
        assert!(fs::read_to_string(autovm_trace).unwrap().is_empty());
        eprintln!("{name}: exit=0 AV dispatches={} AutoVM init/register/dispatch=0/0/0", trace.len());
    });
}

/// R-32: the lane accepts a declaration whose body opens on a later line —
/// a brace on the next line, a comment in between — and the carried source
/// is the whole declaration, so a later submission still has the function.
/// The session carries a binding while it happens: that is the shape that
/// failed before the repair (a carried binding made the submission fail at
/// once; an empty session ran it and then failed every later one).
#[test]
fn a_declaration_body_on_the_next_line_runs_and_is_carried() {
    timed(
        "a_declaration_body_on_the_next_line_runs_and_is_carried",
        || {
            let scratch = Scratch::new("nl32");
            let child = candidate(&scratch);
            let before = scratch.trace().len();

            // A binding the session carries into the next submission. It
            // prints nothing, so the dispatch record is the oracle.
            child.submit("var keep = 7");
            assert!(
                child.wait_until(|_| scratch.trace().len() == before + 1),
                "the binding submission dispatched:\n{}",
                child.screen()
            );

            child.submit(concat!(
                "fn nl() int\n",
                "{\n",
                "    return 5\n",
                "}\n",
                "print(\"nl-\" + nl().to_str())",
            ));
            assert!(
                child.wait_for("nl-5"),
                "a body on the next line runs:\n{}",
                child.screen()
            );

            // The carried source is the whole declaration: the function is
            // still there next time, and so is the binding.
            child.submit("print(\"both-\" + (nl() + keep).to_str())");
            assert!(
                child.wait_for("both-12"),
                "the declaration was carried intact:\n{}",
                child.screen()
            );

            // A record type whose body opens on the next line.
            child.submit(concat!(
                "type Note\n",
                "{ id int }\n",
                "var n = Note { id: 3 }\n",
                "print(\"nt-\" + n.id.to_str())",
            ));
            assert!(
                child.wait_for("nt-3"),
                "a type with its body on the next line:\n{}",
                child.screen()
            );

            // A comment between the header and the brace.
            child.submit(concat!(
                "fn cm() int\n",
                "// body follows\n",
                "{\n",
                "    return 8\n",
                "}\n",
                "print(\"cm-\" + cm().to_str())",
            ));
            assert!(
                child.wait_for("cm-8"),
                "a comment before the brace:\n{}",
                child.screen()
            );
            assert!(
                child.wait_for_prompt(),
                "no prompt after the last run:\n{}",
                child.screen()
            );

            let trace = scratch.trace();
            assert_eq!(trace.len(), before + 5, "{trace:?}");
            for line in &trace[before..] {
                assert_eq!(line, "engine=av entry=repl outcome=ok", "{trace:?}");
            }
            child.close();
        },
    );
}

/// R-39: the path policy holds in a session too — an external command's
/// redirect target is refused like a builtin's, the submission ends with the
/// shell's reason, nothing is written, and the session is still usable.
#[test]
fn a_path_level_refusal_ends_a_session_submission() {
    timed("a_path_level_refusal_ends_a_session_submission", || {
        let scratch = Scratch::new("r30ses");
        let child = ConsoleChild::spawn(
            &ash_bin(),
            &["--read-only", "--script-engine", "av"],
            &scratch.cwd,
            &scratch.env(),
        );
        at_prompt(&child);
        let before = scratch.trace().len();

        let errors = diagnostic_count(&child.screen());
        child.submit(concat!(
            "var out = system(\"cmd /c echo x > s_ext.txt\")\n",
            "print(\"after-\" + \"ext\")",
        ));
        assert!(
            child.wait_until(|screen| diagnostic_count(screen) > errors),
            "the refusal's diagnostic:\n{}",
            child.screen()
        );
        let screen = child.screen();
        let diagnostic = last_diagnostic(&screen);
        assert!(diagnostic.contains("shell.denied"), "{diagnostic}");
        assert!(diagnostic.contains("--read-only"), "{diagnostic}");
        assert!(
            !screen.contains("after-ext"),
            "nothing after the refused call ran:\n{screen}"
        );
        assert!(
            !scratch.cwd.join("s_ext.txt").exists(),
            "the refused write must not happen"
        );

        // The session survived: the next submission runs.
        child.submit("print(\"alive-\" + 1.to_str())");
        assert!(
            child.wait_for("alive-1"),
            "the session continues:\n{}",
            child.screen()
        );
        assert!(
            child.wait_for_prompt(),
            "no prompt after the run:\n{}",
            child.screen()
        );

        // R-44: a query's redirect is opened by the platform shell too; the
        // policy applies to its target and the submission ends the same way.
        let errors = diagnostic_count(&child.screen());
        child.submit("var v = shell_query(\"cmd /c echo hi > s_q.txt\")");
        assert!(
            child.wait_until(|screen| diagnostic_count(screen) > errors),
            "the query refusal's diagnostic:\n{}",
            child.screen()
        );
        assert!(
            last_diagnostic(&child.screen()).contains("shell.denied"),
            "{}",
            child.screen()
        );
        assert!(
            !scratch.cwd.join("s_q.txt").exists(),
            "the refused query write must not happen"
        );

        // R-44: a pipeline stage's redirect, through shell_run in a session.
        let errors = diagnostic_count(&child.screen());
        child.submit("shell_run(\"cmd /c echo hi > s_p.txt | findstr x\")");
        assert!(
            child.wait_until(|screen| diagnostic_count(screen) > errors),
            "the pipeline refusal's diagnostic:\n{}",
            child.screen()
        );
        assert!(
            last_diagnostic(&child.screen()).contains("shell.denied"),
            "{}",
            child.screen()
        );
        assert!(
            !scratch.cwd.join("s_p.txt").exists(),
            "the refused pipeline write must not happen"
        );

        // R-48: a background job's redirect, in a session.
        let errors = diagnostic_count(&child.screen());
        child.submit("system(\"cmd /c echo hi > s_b.txt &\")");
        assert!(
            child.wait_until(|screen| diagnostic_count(screen) > errors),
            "the background refusal's diagnostic:\n{}",
            child.screen()
        );
        assert!(
            last_diagnostic(&child.screen()).contains("shell.denied"),
            "{}",
            child.screen()
        );
        assert!(
            !scratch.cwd.join("s_b.txt").exists(),
            "the refused background write must not happen"
        );
        assert_eq!(scratch.trace().len(), before + 5, "{:?}", scratch.trace());
        child.close();
    });
}

/// V-04: Ctrl+C during a run that started a foreground child process. The
/// child exits and is reaped, nothing after the cancelled call runs (in the
/// script or after the shell closed), the prompt returns and the next
/// submission succeeds.
///
/// The child is `ping`: it ends at once on the console's Ctrl+C event
/// (`ping`, unlike a PowerShell sleep, does not swallow it). It is up once
/// the process list shows `PING.EXE` under the shell. The Ctrl+C comes
/// later than the lane's default wall clock (2 s): a run is ended by the
/// flag, not by the clock.
#[test]
fn v04_ctrl_c_cancels_the_run_and_reaps_the_child() {
    timed("v04_ctrl_c_cancels_the_run_and_reaps_the_child", || {
        let scratch = Scratch::new("v04");
        let child = candidate(&scratch);
        let before = scratch.trace().len();

        // A function and a binding the cancelled submission declares, then
        // two host calls: the long one, then one with a side effect.
        child.submit(concat!(
            "fn late_fn() int {\n    return 1\n}\n",
            "var late_binding = 1\n",
            "system(\"ping -n 60 127.0.0.1\")\n",
            "system(\"cmd /c echo late> late.txt\")",
        ));
        let ping = child
            .child_named("PING.EXE")
            .unwrap_or_else(|| panic!("the child process did not start:\n{}", child.screen()));
        assert!(
            child.processed_input(),
            "the console is in cooked mode during the run, so Ctrl+C is the console event"
        );
        std::thread::sleep(Duration::from_millis(2_500));
        assert!(
            console_driver::alive(ping),
            "the long call is still running: the clock did not end it"
        );

        child.ctrl_c();
        assert!(
            child.wait_for("已取消"),
            "the cancelled run is reported:\n{}",
            child.screen()
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while console_driver::alive(ping) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!console_driver::alive(ping), "the child exited");
        assert!(
            !scratch.cwd.join("late.txt").exists(),
            "the call after the cancelled one did not run"
        );

        // The prompt is back; the cancelled submission carried nothing; the
        // session still works.
        child.submit("print(state_load_text(\"late_binding\"))");
        assert!(
            child.wait_for("nothing saved under `late_binding`"),
            "the cancelled submission's binding was not carried:\n{}",
            child.screen()
        );
        let errors = diagnostic_count(&child.screen());
        child.submit("print(late_fn().to_str())");
        assert!(
            child.wait_until(|screen| {
                last_diagnostic(screen).contains("no function named `late_fn`")
                    && diagnostic_count(screen) > errors
            }),
            "the cancelled submission's function was not carried:\n{}",
            child.screen()
        );
        child.submit("print(\"after-\" + \"cancel\")");
        assert!(
            child.wait_for("after-cancel"),
            "the session continues:\n{}",
            child.screen()
        );
        assert!(
            child.wait_for_prompt(),
            "no prompt after the run:\n{}",
            child.screen()
        );
        let trace = scratch.trace();
        assert_eq!(trace.len(), before + 4, "{trace:?}");
        assert!(
            trace[before].ends_with("outcome=cancelled"),
            "the run is recorded as cancelled: {trace:?}"
        );
        assert!(
            trace[before + 1].ends_with("outcome=run/av.error"),
            "the missing binding is the host's refusal: {trace:?}"
        );
        assert!(
            trace[before + 2].contains("bind/source.undefined"),
            "the missing function is a bind diagnostic: {trace:?}"
        );
        assert!(trace[before + 3].ends_with("outcome=ok"), "{trace:?}");
        assert!(child.exit_code().is_none(), "the shell survived the Ctrl+C");
        child.close();

        // Closed: no late callback can act. A bounded look — the guarantee
        // is that nothing of the run outlives `close` (the run ended at the
        // cancel, before the shell was ended).
        std::thread::sleep(Duration::from_millis(300));
        assert!(!scratch.cwd.join("late.txt").exists());
    });
}
