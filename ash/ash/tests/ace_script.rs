//! PLAN-084 T-02: the explicit script-engine candidate (`--script-engine av`)
//! driven through the real `ash` binary (auto-built by cargo).
//!
//! Scope of this file:
//!   * the switch itself: global and validated, with a platform default;
//!   * V-05 control: plain `ash -c` pipelines are byte-identical with the
//!     flag on and off, and dispatch no script engine at all;
//!   * the `av` path runs a callback-free script from both script entries;
//!   * V-01 / V-02: the shell host callbacks (`system`, `shell_query`,
//!     `shell_run`, `export`, `exit`) reach the same `Shell` the default
//!     engine's callbacks reach — text capture, pipeline records, permission
//!     refusals and the script's own exit code;
//!   * a script the `av` path cannot serve is refused BEFORE anything runs,
//!     with a stderr diagnostic and a non-zero exit — and neither the AutoVM
//!     nor the system shell runs it instead. `ASH_ENGINE_TRACE` is the
//!     oracle for engine attribution; the same script on explicit AutoVM
//!     is the control that shows the oracle can tell the two apart.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A hung `ash` would hang the suite; past this the run counts as failed.
const ASH_TIMEOUT: Duration = Duration::from_secs(10);

/// The callback-free program every positive case prints.
const FREE_SCRIPT: &str = "print(\"a.txt:b.txt\")\nprint(\"marker\")\n";
const FREE_STDOUT: &[u8] = b"a.txt:b.txt\nmarker\n";

/// The PLAN-084 pilot script (V-01's input): `>` capture + `system()` text.
const PILOT_SCRIPT: &str = "var rows = > ls | sort .name\n\
     print(rows[0].name + \":\" + rows[1].name)\n\
     var marker = system(\"echo marker\")\n\
     print(marker)\n";

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// An isolated cwd (with `a.txt`, `b.txt`), a sibling script dir and an
/// engine-trace file. Unique per instance; removed on drop.
struct Sandbox {
    cwd: PathBuf,
    scripts: PathBuf,
    trace: PathBuf,
    _root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!(
            "ash-ace-{}-{nanos}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let cwd = root.join("cwd");
        let scripts = root.join("scripts");
        fs::create_dir_all(&cwd).expect("create cwd");
        fs::create_dir_all(&scripts).expect("create scripts dir");
        fs::write(cwd.join("a.txt"), "aaa\n").expect("a.txt");
        fs::write(cwd.join("b.txt"), "bbbb\n").expect("b.txt");
        Self {
            cwd,
            scripts,
            trace: root.join("engine-trace.log"),
            _root: root,
        }
    }

    /// Write a script OUTSIDE the cwd so `ls` still sees exactly two files.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.scripts.join(name);
        fs::write(&path, body).expect("write script");
        path
    }

    /// The engine-dispatch records written so far, one per line.
    fn trace(&self) -> Vec<String> {
        fs::read_to_string(&self.trace)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn autovm_events(&self) -> Vec<String> {
        fs::read_to_string(self._root.join("autovm.log"))
            .expect("read prepared AutoVM observation file")
            .lines()
            .map(|line| line.split_once(" autovm=").expect("AutoVM event").1.to_owned())
            .collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self._root);
    }
}

struct Run {
    stdout: Vec<u8>,
    stderr: String,
    code: i32,
}

/// One real `ash` process in the sandbox cwd. `ASH_ENGINE_TRACE` always
/// points at the sandbox trace file (set here, so a parent env value never
/// leaks in) and is absent for the default engine's untraced runs.
fn ash(sb: &Sandbox, args: &[&str], stdin: Option<&str>) -> Run {
    ash_with_search_path(sb, args, stdin, None)
}

fn ash_with_search_path(
    sb: &Sandbox,
    args: &[&str],
    stdin: Option<&str>,
    search_path: Option<std::ffi::OsString>,
) -> Run {
    let program = std::env::var_os("ASH_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")));
    let shown = format!("{args:?}");
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let stdin: Option<String> = stdin.map(str::to_owned);
    let trace = sb.trace.clone();
    let cwd = sb.cwd.clone();
    let home = sb._root.join("home");
    fs::create_dir_all(&home).expect("isolated ASH home");
    let autovm_trace = sb._root.join("autovm.log");
    fs::OpenOptions::new().create(true).append(true).open(&autovm_trace)
        .expect("prepare AutoVM observation file");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut command = Command::new(program);
        command
            .args(&argv)
            .current_dir(&cwd)
            .env("ASH_ENGINE_TRACE", &trace)
            .env("ASH_AUTOVM_TRACE", &autovm_trace)
            .env("ASH_HOME", &home)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        if let Some(path) = search_path {
            command.env("PATH", path);
        }
        let spawned = command.spawn().and_then(|mut child| {
            if let Some(input) = stdin {
                use std::io::Write;
                if let Some(mut pipe) = child.stdin.take() {
                    let _ = pipe.write_all(input.as_bytes());
                }
            }
            child.wait_with_output()
        });
        let _ = tx.send(spawned);
    });
    let output: Output = match rx.recv_timeout(ASH_TIMEOUT) {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => panic!("ash {shown} failed to run: {e}"),
        Err(_) => panic!("ash {shown} did not finish within {ASH_TIMEOUT:?}"),
    };
    Run {
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    }
}

#[test]
fn explicit_av_has_no_old_lifecycle_events_with_same_binary_positive_control() {
    timed("explicit_av_has_no_old_lifecycle_events_with_same_binary_positive_control", || {
        let source = "print(system(\"echo result\"))\n";
        let av = Sandbox::new();
        let file = av.script("fixture.ash", source);
        let file = file.to_str().unwrap();
        for (args, input, expected) in [
            (vec!["-s"], Some(source), &b"result\n"[..]),
            (vec![file], None, &b"result\n"[..]),
            (vec!["-c", "source ../scripts/fixture.ash"], None, &b"result\n"[..]),
            (vec!["-c", "../scripts/fixture.ash"], None, &b"result\n\n"[..]),
        ] {
            let run = ash(&av, &[&["--script-engine", "av"][..], &args].concat(), input);
            assert_eq!((run.code, run.stdout.as_slice(), run.stderr.as_str()), (0, expected, ""), "{args:?}");
        }
        let error = ash(&av, &["--script-engine", "av", "-s"], Some("missing_085_function()\n"));
        assert_eq!(error.code, 1);
        assert!(error.stderr.contains("script engine 'av'"));
        let plain = ash(&av, &["--script-engine", "av", "-c", "echo rust"], None);
        assert_eq!((plain.code, plain.stdout.as_slice()), (0, &b"rust\n"[..]));
        assert_eq!(av.trace().len(), 5, "plain Rust command does not dispatch");
        assert!(av.trace().iter().all(|line| line.starts_with("engine=av ")));
        assert!(av.autovm_events().is_empty());

        let old = Sandbox::new();
        let result = ash(&old, &["--script-engine", "autovm", "-s"], Some(source));
        assert_ne!(result.code, 0, "explicit autovm must be retired");
        assert!(result.stderr.contains("ash.engine/autovm-retired"));
        assert!(old.autovm_events().is_empty());
    });
}

#[test]
fn av_returns_the_last_expression_after_an_inline_separator() {
    timed("av_returns_the_last_expression_after_an_inline_separator", || {
        let av = Sandbox::new();
        let old = Sandbox::new();
        let code = "1 + 2; 3 + 4";
        let run = ash(&av, &["--script-engine", "av", "-c", code], None);
        assert_eq!((run.code, run.stdout.as_slice(), run.stderr.as_str()), (0, &b"7\n"[..], ""));
        let retired = ash(&old, &["--script-engine", "autovm", "-c", code], None);
        assert_ne!(retired.code, 0);
        assert!(retired.stderr.contains("ash.engine/autovm-retired"));
        let code = "let label = \"分;隔\"; print(label); 3 + 4; // end";
        let run = ash(&av, &["--script-engine", "av", "-c", code], None);
        assert_eq!((run.code, run.stdout.as_slice(), run.stderr.as_str()), (0, "分;隔\n7\n".as_bytes(), ""));
        let run = ash(&av, &["--script-engine", "av", "-c", "echo 分隔"], None);
        assert_eq!((run.code, run.stdout.as_slice()), (0, "分隔\n".as_bytes()));
        assert!(av.autovm_events().is_empty());
        assert!(old.autovm_events().is_empty());
    });
}

#[cfg(windows)]
#[test]
fn av_failed_autoload_does_not_execute_a_matching_program() {
    timed("av_failed_autoload_does_not_execute_a_matching_program", || {
        let sb = Sandbox::new();
        sb.script("ashplanfixture085.cmd", "@echo external-fallback\r\n");
        let path = std::env::join_paths(
            std::iter::once(sb.scripts.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .expect("child search path");
        let args = ["--script-engine", "av", "-c", "ashplanfixture085"];
        let control = ash_with_search_path(&sb, &args, None, Some(path.clone()));
        assert_eq!((control.code, control.stdout.as_slice()), (0, &b"external-fallback\r\n"[..]));
        let functions = sb._root.join("home").join(".config").join("ash").join("functions");
        fs::create_dir_all(&functions).unwrap();
        fs::write(functions.join("ashplanfixture085.at"), "undeclared_name_in_fixture()\n").unwrap();
        let failed = ash_with_search_path(&sb, &args, None, Some(path));
        assert_eq!((failed.code, failed.stdout.as_slice()), (1, &b""[..]));
        assert!(failed.stderr.contains("`source.undefined`"), "{}", failed.stderr);
        assert_eq!(sb.trace(), ["engine=av entry=repl outcome=bind/source.undefined"]);
        assert!(sb.autovm_events().is_empty());
    });
}

#[test]
fn av_nested_source_keeps_the_host_status_and_diagnostic() {
    timed("av_nested_source_keeps_the_host_status_and_diagnostic", || {
        let sb = Sandbox::new();
        sb.script("nested.ash", "print(\"should not run\")\n");
        let code = "print(system(\"source ../scripts/nested.ash\"))\nprint(system_status())\n";
        let run = ash(&sb, &["--script-engine", "av", "-s"], Some(code));
        assert_eq!((run.code, run.stdout.as_slice()), (1, &b"\n1\n"[..]));
        assert_eq!(run.stderr.matches("denied `host.reentry`").count(), 1);
        assert_eq!(sb.trace(), [
            "engine=av entry=repl outcome=denied/host.reentry",
            "engine=av entry=stdin outcome=ok",
        ]);
        assert!(sb.autovm_events().is_empty());
    });
}

#[test]
fn embedded_av_shares_state_with_smart_command_and_preserves_shell_boundaries() {
    use auto_shell::script_engine::ScriptEngine;
    use auto_shell::smart_command::{config::SmartCommandSpec, executor};
    use auto_shell::Shell;

    timed("embedded_av_shares_state_with_smart_command_and_preserves_shell_boundaries", || {
        let scratch = Sandbox::new();
        let body = scratch.script("body.ash", "var marker = system(\"echo $1\")\n");
        let library = scratch.script("library.ash", "fn base() int { return 39 }\n");
        let mut spec = SmartCommandSpec::new("fixture", "fixture");
        spec.body = "body.ash".into();
        spec.source_path = Some(body.with_file_name("command.at"));
        let mut shell = Shell::with_script_engine(ScriptEngine::Av);
        shell.source_file(&library).unwrap();
        assert!(shell.has_auto_function("base"));
        assert_eq!(shell.eval_auto("base() + 3").unwrap().as_deref(), Some("42"));
        executor::execute(&spec, &["argument".to_owned()], &mut shell).unwrap();
        assert_eq!(shell.eval_auto("marker").unwrap().as_deref(), Some("argument"));
        shell.execute("def wrapper [] { echo wrapped }").unwrap();
        assert!(shell.has_auto_function("wrapper"));
        assert_eq!(shell.eval_auto("wrapper()").unwrap(), None);
        assert!(!shell.script_had_error());

        let mut another = Shell::with_script_engine(ScriptEngine::Av);
        assert!(!another.has_auto_function("base"));
        assert!(another.eval_auto("marker").is_err());
    });
}

/// Run a test body and report its wall time (setup and cleanup included:
/// the sandbox is created inside the body). Visible with `--nocapture`.
fn timed<T>(name: &str, body: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = body();
    eprintln!("timing {name}: {} ms", start.elapsed().as_millis());
    value
}

// ---------------------------------------------------------------------------
// The switch
// ---------------------------------------------------------------------------

/// The engine is never chosen implicitly: an unknown name or a missing value
/// is a usage error and the script does not run.
#[test]
fn switch_rejects_unknown_names_and_missing_values() {
    timed("switch_rejects_unknown_names_and_missing_values", || {
        let sb = Sandbox::new();
        let script = sb.script("free.ash", FREE_SCRIPT);

        let unknown = ash(
            &sb,
            &["--script-engine", "bogus", script.to_str().unwrap()],
            None,
        );
        assert_eq!(unknown.code, 2, "usage error");
        assert!(
            unknown.stdout.is_empty(),
            "nothing runs: {:?}",
            unknown.stdout
        );
        assert!(
            unknown.stderr.contains("unknown engine `bogus`"),
            "stderr: {}",
            unknown.stderr
        );

        let missing = ash(&sb, &["--script-engine"], None);
        assert_eq!(missing.code, 2, "usage error");
        assert!(missing.stdout.is_empty(), "no script, no REPL banner");
        assert!(
            missing.stderr.contains("option requires an argument"),
            "stderr: {}",
            missing.stderr
        );

        // The value must be a known engine name — a following option is not
        // silently taken as the script entry either.
        let option_as_value = ash(&sb, &["--script-engine", "-s"], Some(FREE_SCRIPT));
        assert_eq!(option_as_value.code, 2, "usage error");
        assert!(option_as_value.stdout.is_empty(), "nothing runs");
        assert!(
            option_as_value.stderr.contains("unknown engine `-s`"),
            "stderr: {}",
            option_as_value.stderr
        );

        assert!(
            sb.trace().is_empty(),
            "no engine dispatched: {:?}",
            sb.trace()
        );
    });
}

// PLAN-084 T-03: the interactive session on the candidate is no longer
// refused by name — it is driven on a real console in `ace_repl.rs` (V-03,
// V-04 and a default-engine control). A piped `ash` cannot stand in for it:
// the session reads the console, not stdin.

// ---------------------------------------------------------------------------
// V-05 control — the Rust command path
// ---------------------------------------------------------------------------

/// V-05: with the candidate option on or off, plain `ash -c` pipelines give
/// byte-identical stdout, stderr and exit status, and no script engine is
/// dispatched (the flag has no effect on the command path).
#[test]
fn v05_rust_command_path_is_identical_with_the_flag_on_and_off() {
    timed(
        "v05_rust_command_path_is_identical_with_the_flag_on_and_off",
        || {
            let sb = Sandbox::new();
            // (command, expected exit): a structured pipeline, a builtin echo and
            // a failing external command (the system-shell fallback path).
            for (command, code) in [
                ("ls | sort .name", 0),
                ("echo hello", 0),
                ("nosuchcmd_zz", 1),
            ] {
                let off = ash(&sb, &["-c", command], None);
                let on = ash(&sb, &["--script-engine", "av", "-c", command], None);
                assert_eq!(on.stdout, off.stdout, "stdout differs for `{command}`");
                assert_eq!(on.stderr, off.stderr, "stderr differs for `{command}`");
                assert_eq!(on.code, off.code, "exit differs for `{command}`");
                assert_eq!(off.code, code, "existing exit contract for `{command}`");
            }
            assert!(
                sb.trace().is_empty(),
                "no script engine on the command path"
            );
        },
    );
}

/// The same pilot on the platform default and on an explicit AutoVM control.
#[test]
fn v05_default_engine_still_runs_the_pilot_script() {
    timed("v05_default_engine_still_runs_the_pilot_script", || {
        let sb = Sandbox::new();
        let stdin = ash(&sb, &["-s"], Some(PILOT_SCRIPT));
        assert_eq!(stdin.stdout, b"a.txt:b.txt\nmarker\n");
        assert!(stdin.stderr.is_empty(), "stderr: {}", stdin.stderr);
        assert_eq!(stdin.code, 0);

        let script = sb.script("pilot.ash", PILOT_SCRIPT);
        let file = ash(&sb, &[script.to_str().unwrap()], None);
        assert_eq!(file.stdout, b"a.txt:b.txt\nmarker\n");
        assert!(file.stderr.is_empty(), "stderr: {}", file.stderr);
        assert_eq!(file.code, 0);

        let indirect = ash(&sb, &["-c", "source ../scripts/pilot.ash"], None);
        assert_eq!(indirect.stdout, b"a.txt:b.txt\nmarker\n");
        assert!(indirect.stderr.is_empty(), "stderr: {}", indirect.stderr);
        assert_eq!(indirect.code, 0);

        let engine = if cfg!(windows) { "av" } else { "autovm" };
        assert_eq!(
            sb.trace(),
            ["stdin", "file", "repl"].map(|entry| format!("engine={engine} entry={entry} outcome=ok")),
            "default engine dispatched the script from each entry",
        );
        if cfg!(windows) {
            assert!(sb.autovm_events().is_empty());
            eprintln!("default script entries: stdin/file/source each dispatched AV; AutoVM init/register/dispatch=0/0/0");
        }

        let old = Sandbox::new();
        let explicit = ash(
            &old,
            &["--script-engine", "autovm", "-s"],
            Some(PILOT_SCRIPT),
        );
        assert_ne!(explicit.code, 0, "explicit autovm must be retired");
        assert!(explicit.stderr.contains("ash.engine/autovm-retired"));
        assert!(old.trace().is_empty());
        assert!(old.autovm_events().is_empty());
    });
}

// ---------------------------------------------------------------------------
// The `av` path — what it serves today
// ---------------------------------------------------------------------------

/// A callback-free script runs on AV from both script entries: console bytes
/// on stdout, nothing on stderr, exit 0, one `engine=av` dispatch each.
#[test]
fn av_runs_a_callback_free_script_from_stdin_and_file() {
    timed("av_runs_a_callback_free_script_from_stdin_and_file", || {
        let sb = Sandbox::new();
        let stdin = ash(&sb, &["--script-engine", "av", "-s"], Some(FREE_SCRIPT));
        assert_eq!(stdin.stdout, FREE_STDOUT);
        assert!(stdin.stderr.is_empty(), "stderr: {}", stdin.stderr);
        assert_eq!(stdin.code, 0);

        let script = sb.script("free.ash", FREE_SCRIPT);
        let file = ash(
            &sb,
            &["--script-engine", "av", script.to_str().unwrap()],
            None,
        );
        assert_eq!(file.stdout, FREE_STDOUT);
        assert!(file.stderr.is_empty(), "stderr: {}", file.stderr);
        assert_eq!(file.code, 0);

        // The flag may follow the script name (it is never a script argument).
        let after = ash(
            &sb,
            &[script.to_str().unwrap(), "--script-engine", "av"],
            None,
        );
        assert_eq!(after.stdout, FREE_STDOUT);
        assert_eq!(after.code, 0);

        assert_eq!(
            sb.trace(),
            vec![
                "engine=av entry=stdin outcome=ok",
                "engine=av entry=file outcome=ok",
                "engine=av entry=file outcome=ok",
            ]
        );
    });
}

/// `eprint` lands on stderr, and a construct outside the lane's source profile
/// is a named diagnostic that names its line.
#[test]
fn av_diagnostics_name_the_unsupported_construct_and_its_line() {
    timed(
        "av_diagnostics_name_the_unsupported_construct_and_its_line",
        || {
            let sb = Sandbox::new();
            // stderr stream.
            let eprint = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("eprint(\"warn\")\n"),
            );
            assert!(eprint.stdout.is_empty());
            assert_eq!(eprint.stderr, "warn\n");
            assert_eq!(eprint.code, 0);

            // A construct outside the profile: compile-time diagnostic naming the
            // construct's own line (line 1 is a leading comment the pass keeps as
            // a blank line, so it agrees with the original). An untyped closure
            // is the excluded construct since plain `while` joined the profile
            // (auto-lang PLAN-984 B-SHELL).
            let unsupported = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("// leading comment\nvar i = 0\nvar f = fn(x) { return x * 2 }\nprint(i)\n"),
            );
            assert!(unsupported.stdout.is_empty(), "nothing runs");
            assert_eq!(unsupported.code, 1);
            assert!(
                unsupported.stderr.contains(
                    "Error: script engine 'av': text diagnostic `source.syntax` \
                 (line 3 of the rewritten program)"
                ),
                "stderr: {}",
                unsupported.stderr
            );

            // A runtime trap stops the program before the next statement.
            let trap = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("print(1 / 0)\nprint(\"unreachable\")\n"),
            );
            assert!(trap.stdout.is_empty(), "unreachable must not print");
            assert_eq!(trap.code, 1);
            assert!(
                trap.stderr.contains("av.trap/DivByZero"),
                "stderr: {}",
                trap.stderr
            );

            assert_eq!(
                sb.trace(),
                vec![
                    "engine=av entry=stdin outcome=ok",
                    "engine=av entry=stdin outcome=text/source.syntax",
                    "engine=av entry=stdin outcome=run/av.trap/DivByZero",
                ]
            );
        },
    );
}

/// Empty and comment-only scripts are successful no-ops.
#[test]
fn av_empty_and_comment_only_scripts_are_no_ops() {
    timed("av_empty_and_comment_only_scripts_are_no_ops", || {
        let sb = Sandbox::new();
        for body in ["", "// only a comment\n\n"] {
            let run = ash(&sb, &["--script-engine", "av", "-s"], Some(body));
            assert!(run.stdout.is_empty(), "{body:?}");
            assert!(run.stderr.is_empty(), "{body:?}: {}", run.stderr);
            assert_eq!(run.code, 0, "{body:?}");
        }
        assert_eq!(
            sb.trace(),
            vec![
                "engine=av entry=stdin outcome=empty",
                "engine=av entry=stdin outcome=empty"
            ]
        );
    });
}

/// A preprocess-time heredoc command cannot keep its output order when the
/// whole script is one program: it is refused by name, nothing executes.
#[test]
fn av_refuses_heredoc_command_lines_by_name() {
    timed("av_refuses_heredoc_command_lines_by_name", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some("cat <<EOF\nbody\nEOF\nprint(\"x\")\n"),
        );
        assert!(
            run.stdout.is_empty(),
            "neither the heredoc nor the print runs"
        );
        assert_eq!(run.code, 1);
        assert!(
            run.stderr.contains(
                "Error: script engine 'av': heredoc command line `cat` has no ordering-preserving form"
            ),
            "stderr: {}",
            run.stderr
        );
        assert_eq!(
            sb.trace(),
            vec!["engine=av entry=stdin outcome=unsupported/heredoc"]
        );
    });
}

/// Two console streams are buffered separately: all of stdout, then all of
/// stderr. `print`/`eprint` interleaving is not preserved (spec §4).
#[test]
fn av_streams_are_flushed_stdout_first_then_stderr() {
    timed("av_streams_are_flushed_stdout_first_then_stderr", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some("print(\"out1\")\neprint(\"err1\")\nprint(\"out2\")\n"),
        );
        assert_eq!(run.stdout, b"out1\nout2\n");
        assert_eq!(run.stderr, "err1\n");
        assert_eq!(run.code, 0);
    });
}

/// The instruction budget is fixed by the AV executor (not by the request):
/// exceeding it is a named resource failure before the next statement runs.
#[test]
fn av_instruction_budget_is_a_named_failure() {
    timed("av_instruction_budget_is_a_named_failure", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some("var i = 0\nfor i < 100000000 {\n    i = i + 1\n}\nprint(\"done\")\n"),
        );
        assert!(run.stdout.is_empty(), "`done` must not print");
        assert_eq!(run.code, 1);
        assert!(
            run.stderr.contains(
                "resource denied (InstrSteps): scheduler multiplex exceeded the fuel budget"
            ),
            "stderr: {}",
            run.stderr
        );
        assert_eq!(
            sb.trace(),
            vec!["engine=av entry=stdin outcome=resource/InstrSteps"]
        );
    });
}

/// The dialect the spec documents (§6) on the candidate's lane, the ordinary
/// Auto source lane behind `run_shell_script`: the supported forms run, and
/// every documented exclusion is a named diagnostic. Pinned by diagnostic
/// code — a change on the AV side moves the support range and this spec
/// together. (The first cut of this case pinned the narrower console lane;
/// it moved when the host-callback lane landed, auto-lang PLAN-1150.)
#[test]
fn av_dialect_subset_and_its_named_exclusions() {
    timed("av_dialect_subset_and_its_named_exclusions", || {
        let sb = Sandbox::new();
        let supported = "fn add(n, m) {\n    n + m\n}\nfn label(n int) Str {\n    if n >= 2 && n < 10 { return \"mid\" }\n    \
                         return \"edge\"\n}\nvar f = fn(x int) int { return x + 1 }\nvar name = \"ash\"\nvar xs = [1, 2]\n\
                         var total = 0\nfor x in 0..2 {\n    total = total + xs[x]\n}\nprint(add(total, total))\n\
                         print(f(41))\nprint(label(total))\nprint(f\"hi ${name}\")\nprint(7.5)\nprint(\"a b\".split(\" \")[1])\n\
                         print(\"中文😀\")\n";
        let run = ash(&sb, &["--script-engine", "av", "-s"], Some(supported));
        assert_eq!(
            run.stdout,
            "6\n42\nmid\nhi ash\n7.5\nb\n中文😀\n".as_bytes()
        );
        assert!(run.stderr.is_empty(), "stderr: {}", run.stderr);
        assert_eq!(run.code, 0);

        // Plain `while` and a valueless `return` run (they used to be in the
        // exclusion table): the loop counts two rounds, the bare `return`
        // leaves `flag_ok` before its print. (`say` is a console builtin here,
        // so the helper carries another name.) So do text-and-number `+` and
        // `Str.replace`, which the script dialect added (auto-lang
        // PLAN-1182).
        let loops = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(concat!(
                "fn flag_ok(ok bool) {\n    if !ok { return }\n    print(\"yes\")\n}\n",
                "var w = 0\nwhile w < 2 {\n    w = w + 1\n}\n",
                "print(w)\nflag_ok(true)\nflag_ok(false)\n",
                "print(\"rounds=\" + w + \" \" + w + 1)\n",
                "print(\"a-b\".replace(\"-\", \"+\"))\n",
                "for l in \"x y\".split(\" \") {\n    print(\"item \" + l)\n}\n",
                "for x in [1, 2] {\n    print(\"lit \" + x)\n}\n",
            )),
        );
        assert_eq!(
            loops.stdout,
            "2\nyes\nrounds=2 21\na+b\nitem x\nitem y\nlit 1\nlit 2\n".as_bytes()
        );
        assert!(loops.stderr.is_empty(), "stderr: {}", loops.stderr);
        assert_eq!(loops.code, 0);

        // (script, diagnostic code, a fragment of the message). Plain `while`,
        // a valueless `return`, text-and-number `+` and `for … in <list>`
        // (a literal or a computed list) left this table when they joined the
        // script (auto-lang PLAN-984 B-SHELL, PLAN-1182); they run in the
        // snippet above.
        for (script, code, fragment) in [
            (
                "var f = fn(x) { return x * 2 }\nprint(f(21))\n",
                "text/source.syntax",
                "found `fn`",
            ),
            (
                "print(\"12\".to_uint())\n",
                "bind/source.legacy-to-uint",
                "use `.parse_u64()`",
            ),
            (
                "let a = 1\na = 2\nprint(a)\n",
                "verify/verify.immutable-write",
                "is immutable and cannot be assigned",
            ),
            (
                "var s = \"abc\"\nprint(s[1])\n",
                "bind/source.index-base",
                "indexing requires a List receiver",
            ),
            // A record list is a dynamic value: it reaches `print` through a
            // text join. Its `.len()` is supported now (PLAN-984 B-SHELL): an
            // erased list answers a shape-agnostic length.
            (
                "var rows = > ls\nprint(rows)\n",
                "bind/source.console-argument",
                "console argument must be int, bool, str, Str or char",
            ),
            // PLAN-984/SHELL's acceptance list names try/catch: it compiles
            // and runs, but a language trap is not caught.
            (
                "try {\n    print(1 / 0)\n} catch (e) {\n    print(\"caught\")\n}\n",
                "run/av.trap/DivByZero",
                "language trap: DivByZero",
            ),
        ] {
            let refused = ash(&sb, &["--script-engine", "av", "-s"], Some(script));
            assert!(refused.stdout.is_empty(), "{script:?}");
            assert_eq!(refused.code, 1, "{script:?}");
            // stderr names the diagnostic; the trace carries `<stage>/<code>`
            // (the code itself may contain a slash, as a trap's does).
            let (_stage, code_name) = code.split_once('/').unwrap();
            assert!(
                refused
                    .stderr
                    .contains(&format!("diagnostic `{code_name}`")),
                "{script:?}: stderr: {}",
                refused.stderr
            );
            assert!(
                refused.stderr.contains(fragment),
                "{script:?}: stderr: {}",
                refused.stderr
            );
            assert_eq!(
                sb.trace().last().map(String::as_str),
                Some(format!("engine=av entry=stdin outcome={code}").as_str()),
                "{script:?}"
            );
        }
    });
}

// ---------------------------------------------------------------------------
// Shell host callbacks on the `av` path — V-01 / V-02
// ---------------------------------------------------------------------------

/// V-01: the pilot script runs on the `av` path from both real entries. Its
/// `>` capture reads two record fields and its `system()` captures text, the
/// same source the default engine runs (the control lives in
/// `v05_default_engine_still_runs_the_pilot_script`).
#[test]
fn v01_pilot_script_runs_on_av_from_stdin_and_file() {
    timed("v01_pilot_script_runs_on_av_from_stdin_and_file", || {
        let sb = Sandbox::new();
        let stdin = ash(&sb, &["--script-engine", "av", "-s"], Some(PILOT_SCRIPT));
        assert_eq!(
            stdin.stdout, b"a.txt:b.txt\nmarker\n",
            "stderr: {}",
            stdin.stderr
        );
        assert!(stdin.stderr.is_empty(), "{}", stdin.stderr);
        assert_eq!(stdin.code, 0);

        let script = sb.script("pilot.ash", PILOT_SCRIPT);
        let file = ash(
            &sb,
            &["--script-engine", "av", script.to_str().unwrap()],
            None,
        );
        assert_eq!(
            file.stdout, b"a.txt:b.txt\nmarker\n",
            "stderr: {}",
            file.stderr
        );
        assert!(file.stderr.is_empty(), "{}", file.stderr);
        assert_eq!(file.code, 0);

        assert_eq!(
            sb.trace(),
            vec![
                "engine=av entry=stdin outcome=ok",
                "engine=av entry=file outcome=ok",
            ]
        );
    });
}

/// A `> cmd` line becomes `shell_run`: the command's output reaches the
/// console in program order, and the run reports success.
#[test]
fn av_gt_line_output_reaches_the_console_in_program_order() {
    timed(
        "av_gt_line_output_reaches_the_console_in_program_order",
        || {
            let sb = Sandbox::new();
            let run = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("print(\"before\")\n> echo hi\nprint(\"after\")\n"),
            );
            assert_eq!(run.stdout, b"before\nhi\nafter\n", "stderr: {}", run.stderr);
            assert!(run.stderr.is_empty(), "{}", run.stderr);
            assert_eq!(run.code, 0);
            assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=ok"]);
        },
    );
}

/// `exit(code)` ends the script on the `av` path with that exit code, the
/// same request the default engine's `exit()` makes.
#[test]
fn av_exit_code_is_the_scripts_own_request() {
    timed("av_exit_code_is_the_scripts_own_request", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some("print(\"before\")\nexit(3)\nprint(\"after\")\n"),
        );
        assert_eq!(run.stdout, b"before\n", "stderr: {}", run.stderr);
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        assert_eq!(run.code, 3);
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=exit/3"]);
    });
}

/// V-02: a permission refusal, an empty query and an execution error are
/// told apart on the `av` path — and none of them makes another engine run
/// the script.
#[test]
fn v02_permission_empty_query_and_errors_are_told_apart_without_fallback() {
    timed(
        "v02_permission_empty_query_and_errors_are_told_apart_without_fallback",
        || {
            let sb = Sandbox::new();

            // Permission: under --read-only the shell's policy refuses the write
            // before anything is created, and the refusal is the script's own
            // diagnostic with a non-zero exit; nothing after it runs.
            let denied = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some("var out = system(\"touch marker.txt\")\nprint(\"unreachable\")\n"),
            );
            assert!(
                !sb.cwd.join("marker.txt").exists(),
                "the marker file must not exist"
            );
            assert!(
                denied.stdout.is_empty(),
                "nothing after the refused call runs"
            );
            assert_eq!(denied.code, 1);
            assert!(
                denied.stderr.starts_with(
                    "Error: script engine 'av': run diagnostic `av.error` \
                 (line 1 of the rewritten program): shell.denied: \
                 security: write command 'touch' blocked by --read-only"
                ),
                "stderr: {}",
                denied.stderr
            );

            // Control: AutoVM prints the same refusal and carries on
            // with empty output (its existing behaviour, unchanged here). The
            // two engines are told apart by the exit code and what runs.
            let control = ash(
                &sb,
                &["--script-engine", "autovm", "--read-only", "-s"],
                Some("var out = system(\"touch marker.txt\")\nprint(\"unreachable\")\n"),
            );
            assert!(!sb.cwd.join("marker.txt").exists());
            assert!(control.stderr.contains("ash.engine/autovm-retired"));
            assert_ne!(control.code, 0);

            // Host failure: a command the shell cannot run ends the script the
            // same way, with the host's own text.
            let failed = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("var out = system(\"nosuchcmd_zz\")\nprint(\"unreachable\")\n"),
            );
            assert!(
                failed.stdout.is_empty(),
                "nothing after the failed call runs"
            );
            assert_eq!(failed.code, 1);
            assert!(
                failed.stderr.contains("shell.failed"),
                "stderr: {}",
                failed.stderr
            );

            // A legitimate empty query is a success and the script goes on.
            let empty = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("var rows = > ls | grep zzz_no_match\nprint(\"ok\")\n"),
            );
            assert_eq!(empty.stdout, b"ok\n", "stderr: {}", empty.stderr);
            assert!(empty.stderr.is_empty(), "{}", empty.stderr);
            assert_eq!(empty.code, 0);

            // A source error is a diagnostic with a non-zero exit; nothing runs.
            let error = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("print(nosuchfn(1))\n"),
            );
            assert!(error.stdout.is_empty());
            assert_eq!(error.code, 1);
            assert!(
                error.stderr.contains("nosuchfn"),
                "stderr: {}",
                error.stderr
            );

            // Four dispatch records: all candidate scripts went to `av` and to nothing else
            // (retired `autovm` refused before dispatch).
            let trace = sb.trace();
            assert_eq!(
                trace,
                vec![
                    "engine=av entry=stdin outcome=run/av.error",
                    "engine=av entry=stdin outcome=run/av.error",
                    "engine=av entry=stdin outcome=ok",
                    "engine=av entry=stdin outcome=bind/source.undefined",
                ]
            );
        },
    );
}

// ---------------------------------------------------------------------------
// T-05 round 1 (R-01, R-02, R-04, R-05): what the review's probes found the
// spec stating stronger than the code
// ---------------------------------------------------------------------------

/// R-01: a command that ran and exited non-zero is a result on `av`, as on
/// the default engine — the script goes on and `system_status()` reads the
/// code — and its effects happen once: no second run through the platform
/// fallback. Only a command that cannot run at all is a host failure.
#[test]
fn av_nonzero_exit_is_a_result_and_the_command_runs_once() {
    timed(
        "av_nonzero_exit_is_a_result_and_the_command_runs_once",
        || {
            let sb = Sandbox::new();
            #[cfg(windows)]
            let script = "system(\"cmd /c \\\"echo once>>count.txt & exit /b 3\\\"\")\n\
                 print(\"status-\" + system_status().to_str())\n\
                 print(\"after-\" + \"call\")\n";
            #[cfg(unix)]
            let script = "system(\"sh -c \\\"echo once>>count.txt && exit 3\\\"\")\n\
                 print(\"status-\" + system_status().to_str())\n\
                 print(\"after-\" + \"call\")\n";
            let run = ash(&sb, &["--script-engine", "av", "-s"], Some(script));
            assert_eq!(
                run.stdout, b"status-3\nafter-call\n",
                "stderr: {}",
                run.stderr
            );
            assert!(run.stderr.is_empty(), "{}", run.stderr);
            assert_eq!(run.code, 0);
            let count = fs::read_to_string(sb.cwd.join("count.txt")).expect("count.txt");
            assert_eq!(
                count.trim(),
                "once",
                "the command ran exactly once: {count:?}"
            );
            assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=ok"]);
        },
    );
}

/// R-18: an ash builtin that fails (a file it cannot find) is a result too,
/// as on the default engine — the script goes on, `system_status()` reads 1.
#[test]
fn av_failing_builtin_is_a_result() {
    timed("av_failing_builtin_is_a_result", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(
                "system(\"cat nosuch_file_zz.txt\")\n\
                 print(\"st-\" + system_status().to_str())\n\
                 print(\"after-\" + \"builtin\")\n",
            ),
        );
        assert!(
            run.stdout.starts_with(b"st-1\nafter-builtin\n"),
            "stdout: {:?}",
            run.stdout
        );
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        assert_eq!(run.code, 0);
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=ok"]);
    });
}

/// A command that cannot run at all stays a host failure: the script ends
/// with the shell's reason and nothing after it runs. R-31: the same program
/// spelled with a path, and the same program behind a redirect, are the same
/// failure — the runner's typed report, not the bare-name text.
#[test]
fn av_command_that_cannot_run_is_still_a_host_failure() {
    timed("av_command_that_cannot_run_is_still_a_host_failure", || {
        let sb = Sandbox::new();
        // R-43: the redirect target is opened (and truncated) before the
        // program is started, as a shell redirect does — a host failure
        // leaves the target an empty file.
        fs::write(sb.cwd.join("out_zz.txt"), "important\n").expect("pre-fill the target");
        for command in [
            "nosuchcmd_zz",
            ".\\\\nosuch_zz.exe",
            "nosuchcmd_zz > out_zz.txt",
        ] {
            let before = sb.trace().len();
            let run = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some(&format!(
                    "system(\"{command}\")\nprint(\"after-\" + \"call\")\n"
                )),
            );
            assert!(run.stdout.is_empty(), "{command}: stdout: {:?}", run.stdout);
            assert!(
                run.stderr.contains("shell.failed"),
                "{command}: stderr: {}",
                run.stderr
            );
            assert_eq!(run.code, 1, "{command}: stderr: {}", run.stderr);
            let trace = sb.trace();
            assert_eq!(trace.len(), before + 1, "{command}: {trace:?}");
            assert_eq!(
                trace.last().map(String::as_str),
                Some("engine=av entry=stdin outcome=run/av.error"),
                "{command}"
            );
        }
        let target = fs::read(sb.cwd.join("out_zz.txt")).expect("the target exists");
        assert!(target.is_empty(), "the target was truncated: {target:?}");
    });
}

/// R-30 / R-39: a refusal the policy raises on a path — a redirect target
/// under `--read-only`, a write or a read outside `--sandbox` — is a denial
/// like a refused command name: the script ends with the shell's reason,
/// nothing after it runs, nothing is written. R-39: an *external* command's
/// redirect is the shell's own open too, so it is refused the same way.
#[test]
fn av_path_level_refusal_is_a_denial_and_ends_the_script() {
    timed(
        "av_path_level_refusal_is_a_denial_and_ends_the_script",
        || {
            let sb = Sandbox::new();
            // A builtin's redirect target.
            let run = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some(
                    "var out = system(\"echo x > denied_out.txt\")\nprint(\"after-\" + \"refusal\")\n",
                ),
            );
            assert!(
                !sb.cwd.join("denied_out.txt").exists(),
                "the refused write must not happen"
            );
            assert!(
                run.stdout.is_empty(),
                "nothing after the refused call runs: {:?}",
                run.stdout
            );
            assert_eq!(run.code, 1);
            assert!(
                run.stderr.contains("shell.denied"),
                "stderr: {}",
                run.stderr
            );
            assert!(run.stderr.contains("--read-only"), "stderr: {}", run.stderr);
            assert_eq!(
                sb.trace(),
                vec!["engine=av entry=stdin outcome=run/av.error"]
            );

            // R-39 / R-44 / R-48 / R-49 / R-45 / R-53 / R-54: Windows cmd.exe and
            // Windows DOS device-name policy checks.
            #[cfg(windows)]
            {
                let outside = sb._root.join("outside_zz.txt");
                fs::write(&outside, "outside\n").expect("the outside file");
                let cases: [(Vec<&str>, &str); 3] = [
                    (vec!["--read-only"], "cmd /c echo x > ext_out.txt"),
                    (vec!["--sandbox"], "cmd /c echo z > ..\\\\outside_zz2.txt"),
                    (vec!["--sandbox"], "cmd /c findstr x < ..\\\\outside_zz.txt"),
                ];
            for (flags, command) in cases {
                let sandboxed = flags.contains(&"--sandbox");
                let mut args = flags.clone();
                if sandboxed {
                    args.push(sb.cwd.to_str().expect("utf-8 cwd"));
                }
                args.extend(["--script-engine", "av", "-s"]);
                let before = sb.trace().len();
                let run = ash(
                    &sb,
                    &args,
                    Some(&format!(
                        "var out = system(\"{command}\")\nprint(\"after-\" + \"ext\")\n"
                    )),
                );
                assert!(
                    run.stdout.is_empty(),
                    "{command}: nothing after the call runs: {:?}",
                    run.stdout
                );
                assert_eq!(run.code, 1, "{command}: stderr: {}", run.stderr);
                assert!(
                    run.stderr.contains("shell.denied"),
                    "{command}: stderr: {}",
                    run.stderr
                );
                let trace = sb.trace();
                assert_eq!(trace.len(), before + 1, "{command}: {trace:?}");
                assert_eq!(
                    trace.last().map(String::as_str),
                    Some("engine=av entry=stdin outcome=run/av.error"),
                    "{command}"
                );
            }
            assert!(
                !sb.cwd.join("ext_out.txt").exists(),
                "the external write target must not be created"
            );
            assert!(
                !sb._root.join("outside_zz2.txt").exists(),
                "the write outside the sandbox must not happen"
            );
            assert_eq!(
                fs::read_to_string(&outside).expect("the outside file is still readable"),
                "outside\n",
                "the refused read does not change the file"
            );

            // R-44: a query and a pipeline stage keep their redirect text, so
            // the platform shell would open the file — the policy applies to
            // those targets too.
            for script in [
                "var v = shell_query(\"cmd /c echo hi > q_out.txt\")\nprint(\"after-\" + \"q\")\n",
                "system(\"cmd /c echo hi > p_out.txt | findstr x\")\nprint(\"after-\" + \"p\")\n",
            ] {
                let before = sb.trace().len();
                let run = ash(
                    &sb,
                    &["--read-only", "--script-engine", "av", "-s"],
                    Some(script),
                );
                assert!(
                    run.stdout.is_empty(),
                    "nothing after the refused call runs: {:?}",
                    run.stdout
                );
                assert_eq!(run.code, 1, "stderr: {}", run.stderr);
                assert!(
                    run.stderr.contains("shell.denied"),
                    "stderr: {}",
                    run.stderr
                );
                assert_eq!(sb.trace().len(), before + 1, "{:?}", sb.trace());
            }
            assert!(
                !sb.cwd.join("q_out.txt").exists(),
                "the query did not write"
            );
            assert!(
                !sb.cwd.join("p_out.txt").exists(),
                "the pipeline stage did not write"
            );

            // R-48: the trailing `&` hands the whole line to the platform
            // shell, which opens its redirect; the target is checked too.
            let background = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some("system(\"cmd /c echo hi > b_out.txt &\")\nprint(\"after-\" + \"b\")\n"),
            );
            assert!(
                background.stdout.is_empty(),
                "nothing after the refused call runs: {:?}",
                background.stdout
            );
            assert_eq!(background.code, 1, "stderr: {}", background.stderr);
            assert!(
                background.stderr.contains("shell.denied"),
                "stderr: {}",
                background.stderr
            );
            assert!(
                !sb.cwd.join("b_out.txt").exists(),
                "the background job did not write"
            );

            // R-49: an extension makes it an ordinary file on this build —
            // `NUL.txt` is refused under --read-only, unlike `NUL` itself.
            let nul_txt = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some("system(\"cmd /c echo hi > NUL.txt\")\nprint(\"after-\" + \"n\")\n"),
            );
            assert_eq!(nul_txt.code, 1, "stderr: {}", nul_txt.stderr);
            assert!(
                nul_txt.stderr.contains("shell.denied"),
                "stderr: {}",
                nul_txt.stderr
            );
            assert!(
                !sb.cwd.join("NUL.txt").exists(),
                "NUL.txt is a file and was not written"
            );

            // R-45: a device name is not a path — `> NUL` is allowed under
            // --read-only and creates no file (a literal `NUL` would be the
            // canonicalised `\\?\…\NUL`).
            for command in ["echo x > NUL", "cmd /c echo x > NUL"] {
                let run = ash(
                    &sb,
                    &["--read-only", "--script-engine", "av", "-s"],
                    Some(&format!(
                        "system(\"{command}\")\nprint(\"nul-\" + \"done\")\n"
                    )),
                );
                assert_eq!(run.code, 0, "{command}: stderr: {}", run.stderr);
                assert!(
                    run.stdout.ends_with(b"nul-done\n"),
                    "{command}: stdout: {:?}",
                    run.stdout
                );
            }
            // R-56: a trailing dot is trimmed as Windows does — `NUL.` is the
            // device too.
            for command in ["echo x > NUL.", "cmd /c echo x > NUL."] {
                let run = ash(
                    &sb,
                    &["--read-only", "--script-engine", "av", "-s"],
                    Some(&format!(
                        "system(\"{command}\")\nprint(\"nuldot-\" + \"done\")\n"
                    )),
                );
                assert_eq!(run.code, 0, "{command}: stderr: {}", run.stderr);
                assert!(
                    run.stdout.ends_with(b"nuldot-done\n"),
                    "{command}: stdout: {:?}",
                    run.stdout
                );
            }
            let names: Vec<String> = fs::read_dir(&sb.cwd)
                .expect("the sandbox cwd")
                .map(|entry| {
                    entry
                        .expect("an entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            assert!(
                !names.iter().any(|name| name.eq_ignore_ascii_case("NUL")),
                "no literal NUL file: {names:?}"
            );

            // R-53: CLOCK$ is an ordinary file on this build; the query path
            // keeps the `$` (unlike system, whose variable pass eats it), so
            // it is the path that used to write it under --read-only.
            let clock = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some(
                    "var v = shell_query(\"cmd /c echo hi > CLOCK$\")\nprint(\"after-\" + \"c\")\n",
                ),
            );
            assert_eq!(clock.code, 1, "stderr: {}", clock.stderr);
            assert!(
                clock.stderr.contains("shell.denied"),
                "stderr: {}",
                clock.stderr
            );
            assert!(
                !sb.cwd.join("CLOCK$").exists(),
                "CLOCK$ is a file and was not written"
            );

            // R-54: the platform expands %VAR%/%CD% in a target before it
            // opens it; ash refuses such a target while a path restriction is
            // in force (fail closed), so `%CD%/..` cannot leave the sandbox.
            let escaped = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "var v = shell_query(\"cmd /c echo hi > %CD%/../p084_escape.txt\")\n\
                     print(\"after-\" + \"e\")\n",
                ),
            );
            assert_eq!(escaped.code, 1, "stderr: {}", escaped.stderr);
            assert!(
                escaped.stderr.contains("shell.denied"),
                "stderr: {}",
                escaped.stderr
            );
            assert!(
                !sb._root.join("p084_escape.txt").exists(),
                "the expansion target did not escape the sandbox"
            );

            // R-59/R-60: a compound line holds more than one command — a
            // second redirect, or a `cd` before a redirect, changes where the
            // platform opens the file — so under a path restriction the line
            // is refused whole.
            for script in [
                "system(\"cmd /c echo hi > ../p084_compound.txt && echo b > in.txt &\")\n\
                 print(\"after-\" + \"x\")\n",
                "system(\"cmd /c cd .. & echo hi > p084_cd.txt | findstr x\")\n\
                 print(\"after-\" + \"y\")\n",
            ] {
                let run = ash(
                    &sb,
                    &[
                        "--sandbox",
                        sb.cwd.to_str().expect("utf-8 cwd"),
                        "--script-engine",
                        "av",
                        "-s",
                    ],
                    Some(script),
                );
                assert_eq!(run.code, 1, "stderr: {}", run.stderr);
                assert!(
                    run.stderr.contains("shell.denied"),
                    "stderr: {}",
                    run.stderr
                );
            }
            assert!(
                !sb._root.join("p084_compound.txt").exists(),
                "the compound line did not write outside the sandbox"
            );
            assert!(
                !sb.cwd.join("p084_cd.txt").exists() && !sb._root.join("p084_cd.txt").exists(),
                "the cd line did not write"
            );

            // `2>&1` is fd duplication, not a redirect: it is allowed both on a
            // platform-opened line (nothing to open) and as the remainder of a
            // single command whose redirect this shell opens itself.
            let dup = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some(
                    "var v = shell_query(\"cmd /c echo hi 2>&1\")\n\
                     system(\"cmd /c echo hi > NUL 2>&1\")\n\
                     print(\"dup-\" + \"ok\")\n",
                ),
            );
            assert_eq!(dup.code, 0, "stderr: {}", dup.stderr);
            assert!(
                dup.stdout.ends_with(b"dup-ok\n"),
                "stdout: {:?}",
                dup.stdout
            );

            // R-65: a line can carry more targets than `parse_redirect` keeps (the
            // numbered fd's target is the one it drops here); every one is
            // checked, so the outside write is refused.
            let fd = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "var v = shell_query(\"cmd /c echo hi > ../p084_fd.txt 3> inside_zz.txt\")\n\
                     print(\"after-\" + \"f\")\n",
                ),
            );
            assert_eq!(fd.code, 1, "stderr: {}", fd.stderr);
            assert!(fd.stderr.contains("shell.denied"), "stderr: {}", fd.stderr);
            assert!(
                !sb._root.join("p084_fd.txt").exists(),
                "the dropped redirect did not write"
            );

            // R-69: cmd has no backslash escape — the quote closes and the
            // redirect is real, though it reads as quoted to a bash-style
            // scanner.
            let backslash = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "system(\"cmd /c echo \\\"a\\\\\\\" > ../p084_q.txt\")\n\
                     print(\"after-\" + \"q\")\n",
                ),
            );
            assert_eq!(backslash.code, 1, "stderr: {}", backslash.stderr);
            assert!(
                backslash.stderr.contains("shell.denied"),
                "stderr: {}",
                backslash.stderr
            );
            assert!(
                !sb._root.join("p084_q.txt").exists(),
                "the quoted redirect did not write"
            );

            // R-70: cmd's parameter substitution (%VAR:~n,m%) is not modelled;
            // such a line is refused under a restriction instead of checked.
            let param = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "export(\"P084\", \"> ../p084_param.txt\")\n\
                     system(\"cmd /c echo hi %P084:~0%\")\n\
                     print(\"after-\" + \"m\")\n",
                ),
            );
            assert_eq!(param.code, 1, "stderr: {}", param.stderr);
            assert!(
                param.stderr.contains("shell.denied"),
                "stderr: {}",
                param.stderr
            );
            assert!(
                !sb._root.join("p084_param.txt").exists(),
                "the parameter substitution did not write"
            );

            // R-71: with no policy flag a compound line still runs (the
            // compound rule is a refusal under a restriction, not a new
            // ordinary behaviour).
            let plain = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("system(\"cmd /c echo a & echo b > nb.txt\")\nprint(\"plain-\" + \"ok\")\n"),
            );
            assert_eq!(plain.code, 0, "stderr: {}", plain.stderr);
            assert!(
                plain.stdout.ends_with(b"plain-ok\n"),
                "stdout: {:?}",
                plain.stdout
            );
            assert!(
                sb.cwd.join("nb.txt").exists(),
                "the compound line wrote its file with no policy"
            );

            // R-66: cmd substitutes %VAR% before it runs; the substitution can
            // introduce a redirect. The check expands first, so the target is
            // seen (export reaches the child environment).
            let pct = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "export(\"P084\", \"> ../p084_pct.txt\")\n\
                     system(\"cmd /c echo hi %P084%\")\n\
                     print(\"after-\" + \"p\")\n",
                ),
            );
            assert_eq!(pct.code, 1, "stderr: {}", pct.stderr);
            assert!(
                pct.stderr.contains("shell.denied"),
                "stderr: {}",
                pct.stderr
            );
            assert!(
                !sb._root.join("p084_pct.txt").exists(),
                "the expanded redirect did not write"
            );

            // R-66 again: the expansion adds a *second* redirect to a command
            // whose first one this shell would open itself; every target the
            // platform can open is scanned for.
            let second = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "export(\"P084\", \"> ../p084_second.txt\")\n\
                     system(\"cmd /c echo hi > inside_zz.txt %P084%\")\n\
                     print(\"after-\" + \"s\")\n",
                ),
            );
            assert_eq!(second.code, 1, "stderr: {}", second.stderr);
            assert!(
                second.stderr.contains("shell.denied"),
                "stderr: {}",
                second.stderr
            );
            assert!(
                !sb._root.join("p084_second.txt").exists(),
                "the second redirect did not write"
            );

            // R-78/R-83: an empty quoted target is dropped from the text ash
            // parses while the platform concatenates what is left — on a
            // platform-opened line too (the structural rule refuses the `>`).
            let empty = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "var v = shell_query(\"cmd /c echo hi > \\\"\\\"..\\\\r83_q.txt\")\n\
                     print(\"after-\" + \"q\")\n",
                ),
            );
            assert_eq!(empty.code, 1, "stderr: {}", empty.stderr);
            assert!(
                empty.stderr.contains("shell.denied"),
                "stderr: {}",
                empty.stderr
            );
            assert!(
                !sb._root.join("r83_q.txt").exists(),
                "the empty quoted target did not write outside"
            );

            // R-76: cmd strips `^` from a redirect target, so `^..\f` is `..\f` for
            // it while a lexical resolve reads a directory named `^..` — the
            // caret is taken off here too, and the real target is outside.
            let caret = ash(
                &sb,
                &[
                    "--sandbox",
                    sb.cwd.to_str().expect("utf-8 cwd"),
                    "--script-engine",
                    "av",
                    "-s",
                ],
                Some(
                    "var v = shell_query(\"cmd /c echo hi > ^..\\\\p084_caret.txt\")\n\
                     print(\"after-\" + \"c\")\n",
                ),
            );
            assert_eq!(caret.code, 1, "stderr: {}", caret.stderr);
            assert!(
                caret.stderr.contains("shell.denied"),
                "stderr: {}",
                caret.stderr
            );
            assert!(
                !sb._root.join("p084_caret.txt").exists(),
                "the caret-hidden redirect did not write"
            );

            // R-67: under --read-only a compound line whose only redirect is a
            // read is left alone (the policy covers no read). The `&` is in
            // the middle of a pipeline stage so the compound check is reached
            // (a trailing `&` is taken as the background suffix).
            let read = ash(
                &sb,
                &["--read-only", "--script-engine", "av", "-s"],
                Some(
                    "system(\"cmd /c findstr a < NUL & echo b | findstr c\")\n\
                     print(\"read-\" + \"ok\")\n",
                ),
            );
            assert_eq!(read.code, 0, "stderr: {}", read.stderr);
            assert!(
                read.stdout.ends_with(b"read-ok\n"),
                "stdout: {:?}",
                read.stdout
            );
            }
            #[cfg(unix)]
            {
                let outside = sb._root.join("outside_zz.txt");
                fs::write(&outside, "outside\n").expect("the outside file");
                let cases: [(Vec<&str>, &str); 3] = [
                    (vec!["--read-only"], "sh -c 'echo x' > ext_out.txt"),
                    (vec!["--sandbox"], "sh -c 'echo z' > ../outside_zz2.txt"),
                    (vec!["--sandbox"], "sh -c 'cat' < ../outside_zz.txt"),
                ];
                for (flags, command) in cases {
                    let sandboxed = flags.contains(&"--sandbox");
                    let mut args = flags.clone();
                    if sandboxed {
                        args.push(sb.cwd.to_str().expect("utf-8 cwd"));
                    }
                    args.extend(["--script-engine", "av", "-s"]);
                    let before = sb.trace().len();
                    let run = ash(
                        &sb,
                        &args,
                        Some(&format!(
                            "var out = system(\"{command}\")\nprint(\"after-\" + \"ext\")\n"
                        )),
                    );
                    assert!(
                        run.stdout.is_empty(),
                        "{command}: nothing after the call runs: {:?}",
                        run.stdout
                    );
                    assert_eq!(run.code, 1, "{command}: stderr: {}", run.stderr);
                    assert!(
                        run.stderr.contains("shell.denied"),
                        "{command}: stderr: {}",
                        run.stderr
                    );
                    assert_eq!(sb.trace().len(), before + 1, "{command}: {:?}", sb.trace());
                }
                assert!(!sb.cwd.join("ext_out.txt").exists());
                assert!(!sb._root.join("outside_zz2.txt").exists());
            }
        },
    );
}

/// R-82: on the single-command path the shell takes over a redirect only when
/// `parse_redirect` returns one. A target that is an empty quoted string
/// (`> ""..\x`) is dropped from the cleaned text and returned as "no
/// redirect", so the platform receives the line with the `>` still live — the
/// branch that runs the *original* text is the one the structural rule has to
/// check. Each shape is refused under all three restrictions, and two controls
/// show the legs bite: with no flag the same line writes outside, and a
/// redirect the shell opens itself inside the root still works.
#[cfg(windows)]
#[test]
fn av_empty_quoted_target_on_a_single_command_is_refused() {
    timed(
        "av_empty_quoted_target_on_a_single_command_is_refused",
        || {
            let sb = Sandbox::new();
            let root = sb.cwd.to_str().expect("utf-8 cwd");
            // (file name the platform would open, script line)
            let writes: [(&str, &str); 7] = [
                (
                    "r82_out.txt",
                    "system(\"cmd /c echo hi > \\\"\\\"..\\\\r82_out.txt\")\n",
                ),
                (
                    "r82_app.txt",
                    "system(\"cmd /c echo hi >> \\\"\\\"..\\\\r82_app.txt\")\n",
                ),
                (
                    "r82_err.txt",
                    "system(\"cmd /c echo hi 2>\\\"\\\"..\\\\r82_err.txt\")\n",
                ),
                (
                    "r82_eapp.txt",
                    "system(\"cmd /c echo hi 2>>\\\"\\\"..\\\\r82_eapp.txt\")\n",
                ),
                (
                    "r82_space.txt",
                    "system(\"cmd /c echo hi > \\\"\\\" ..\\\\r82_space.txt\")\n",
                ),
                (
                    "r82_single.txt",
                    "system(\"cmd /c echo hi > ''..\\\\r82_single.txt\")\n",
                ),
                (
                    "r82_chain.txt",
                    "system(\"cmd /c echo hi > \\\"\\\"..\\\\r82_chain.txt && echo x\")\n",
                ),
            ];
            let restrictions: [(Vec<&str>, &str); 3] = [
                (vec!["--read-only"], "--read-only"),
                (vec!["--sandbox", root], "--sandbox"),
                (vec!["--writable", root], "--writable"),
            ];
            for (name, line) in writes {
                for (flags, label) in &restrictions {
                    let mut args = flags.clone();
                    args.extend(["--script-engine", "av", "-s"]);
                    let run = ash(
                        &sb,
                        &args,
                        Some(&format!("{line}print(\"after-\" + \"r82\")\n")),
                    );
                    assert!(
                        run.stdout.is_empty(),
                        "{label} {line}: nothing after the call runs: {:?}",
                        run.stdout
                    );
                    assert_eq!(run.code, 1, "{label} {line}: stderr: {}", run.stderr);
                    assert!(
                        run.stderr.contains("shell.denied"),
                        "{label} {line}: stderr: {}",
                        run.stderr
                    );
                    assert!(
                        !sb._root.join(name).exists(),
                        "{label} {line}: the platform opened the file outside"
                    );
                }
            }

            // A read through the same shape leaves the root too.
            fs::write(sb._root.join("r82_in.txt"), "secret\n").expect("the outside file");
            for (flags, label) in &restrictions[1..] {
                let mut args = flags.clone();
                args.extend(["--script-engine", "av", "-s"]);
                let run = ash(
                    &sb,
                    &args,
                    Some(
                        "var v = system(\"cmd /c findstr secret < \\\"\\\"..\\\\r82_in.txt\")\n\
                     print(\"after-\" + \"read\")\n",
                    ),
                );
                assert_eq!(run.code, 1, "{label}: stderr: {}", run.stderr);
                assert!(
                    run.stderr.contains("shell.denied"),
                    "{label}: stderr: {}",
                    run.stderr
                );
                assert!(
                    run.stdout.is_empty(),
                    "{label}: the outside file was not read: {:?}",
                    run.stdout
                );
            }

            // Control 1: the shape is live — with no restriction the platform
            // writes the file outside (cmd's `echo hi >` keeps the space).
            let live = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("system(\"cmd /c echo hi > \\\"\\\"..\\\\r82_live.txt\")\n"),
            );
            assert_eq!(live.code, 0, "stderr: {}", live.stderr);
            assert_eq!(
                fs::read_to_string(sb._root.join("r82_live.txt"))
                    .expect("written without a policy")
                    .trim(),
                "hi"
            );

            // Control 2: a redirect the shell opens itself inside the root is the
            // documented way to write under a restriction.
            let inside = ash(
                &sb,
                &["--sandbox", root, "--script-engine", "av", "-s"],
                Some("system(\"cmd /c echo hi > r82_inside.txt\")\nprint(\"inside-\" + \"ok\")\n"),
            );
            assert_eq!(inside.code, 0, "stderr: {}", inside.stderr);
            assert!(
                inside.stdout.ends_with(b"inside-ok\n"),
                "stdout: {:?}",
                inside.stdout
            );
            assert!(
                sb.cwd.join("r82_inside.txt").exists(),
                "the in-root redirect the shell opens still works"
            );

            // R-83: the structural rule itself. A redirect the platform opens is
            // refused whole even when its target is inside the root — the modelled
            // check this rule replaced resolved `in.txt` to the cwd and allowed it
            // — and the refusal names the rule.
            let structural = ash(
            &sb,
            &["--sandbox", root, "--script-engine", "av", "-s"],
            Some("var v = shell_query(\"cmd /c echo hi > in_r83.txt\")\nprint(\"after-\" + \"s\")\n"),
        );
            assert_eq!(structural.code, 1, "stderr: {}", structural.stderr);
            assert!(
                structural.stderr.contains("shell.denied")
                    && structural.stderr.contains("platform-line"),
                "stderr: {}",
                structural.stderr
            );
            assert!(
                structural.stdout.is_empty() && !sb.cwd.join("in_r83.txt").exists(),
                "nothing after the refused call ran: {:?}",
                structural.stdout
            );
        },
    );
}

/// R-02: a host call longer than the lane's default wall (2 s) — `ping -n 4`
/// takes about 3 s — is not cut off: ash gives a run a day, since a shell
/// script has no time limit on the default engine.
#[test]
fn av_long_host_calls_are_not_capped_at_two_seconds() {
    timed("av_long_host_calls_are_not_capped_at_two_seconds", || {
        let sb = Sandbox::new();
        #[cfg(windows)]
        let script = "system(\"ping -n 4 127.0.0.1\")\nprint(\"after-\" + \"long\")\n";
        #[cfg(unix)]
        let script = "system(\"sleep 3\")\nprint(\"after-\" + \"long\")\n";
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(script),
        );
        assert!(
            run.stdout.ends_with(b"after-long\n"),
            "stdout: {:?}",
            String::from_utf8_lossy(&run.stdout)
        );
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        assert_eq!(run.code, 0);
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=ok"]);
    });
}

/// R-04: a diagnostic at the end of the text (a bracket left open) names
/// the text's last line — there is no session around a CLI entry's text.
#[test]
fn av_diagnostic_at_the_end_of_the_text_names_its_last_line() {
    timed(
        "av_diagnostic_at_the_end_of_the_text_names_its_last_line",
        || {
            let sb = Sandbox::new();
            let run = ash(
                &sb,
                &["--script-engine", "av", "-s"],
                Some("print(\"a\")\nvar x = (1\n"),
            );
            assert!(run.stdout.is_empty(), "stdout: {:?}", run.stdout);
            assert!(
                run.stderr
                    .contains("text diagnostic `source.syntax` (line 2 of the rewritten program)"),
                "stderr: {}",
                run.stderr
            );
            assert!(!run.stderr.contains("session's"), "{}", run.stderr);
            assert_eq!(run.code, 1);
            assert_eq!(
                sb.trace(),
                vec!["engine=av entry=stdin outcome=text/source.syntax"]
            );
        },
    );
}

/// R-05: `export(k, v)` reaches the shell's environment — the next
/// `system()` sees it through `$k`.
#[test]
fn av_export_reaches_the_shell_environment() {
    timed("av_export_reaches_the_shell_environment", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(
                "export(\"ASH_PROBE_084\", \"V\")\n\
                 var got = system(\"echo $ASH_PROBE_084\")\n\
                 print(\"got-\" + got)\n",
            ),
        );
        assert_eq!(run.stdout, b"got-V\n", "stderr: {}", run.stderr);
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        assert_eq!(run.code, 0);
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=ok"]);
    });
}

/// PLAN-110: `$0`, `$ASH_SCRIPT_PATH`, `$ASH_SCRIPT_DIR`, and `argv` expose
/// normalized script identity and structured flag/option parsing.
#[test]
fn plan110_script_identity_and_argv_command() {
    timed("plan110_script_identity_and_argv_command", || {
        let sb = Sandbox::new();
        let script = sb.script(
            "id_args.ash",
            "var me = > argv script\n\
             print(\"name=\" + me.name)\n\
             print(\"dir=\" + me.dir)\n\
             print(\"path=\" + me.path)\n\
             print(\"z0=\" + system(\"echo $0\").trim())\n\
             print(\"env_dir=\" + system(\"echo $ASH_SCRIPT_DIR\").trim())\n\
             print(\"count=\" + system(\"argv count\").trim())\n\
             print(\"get0=\" + system(\"argv get 0\").trim())\n\
             print(\"get99=\" + system(\"argv get 99 fallback\").trim())\n\
             print(\"has_dry=\" + system(\"argv has --dry-run\").trim())\n\
             print(\"has_help=\" + system(\"argv has --help\").trim())\n\
             print(\"has_missing=\" + system(\"argv has --nope\").trim())\n\
             print(\"opt_bin=\" + system(\"argv opt --bin\").trim())\n\
             print(\"opt_iters=\" + system(\"argv opt --iters 5\").trim())\n\
             print(\"opt_miss=\" + system(\"argv opt --miss def\").trim())\n\
             print(\"pos=\" + system(\"argv positionals | to_json\").trim())\n",
        );
        let script_str = script.to_string_lossy();
        let run = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                &script_str,
                "first",
                "--dry-run",
                "--bin",
                "ash.exe",
                "--iters=12",
                "--",
                "--literal",
            ],
            None,
        );
        let out = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("name=id_args.ash\n"), "stdout: {out}");
        assert!(!out.contains(r"\\?\"), "verbatim prefix leaked: {out}");
        assert!(out.contains("count=7\n"), "stdout: {out}");
        assert!(out.contains("get0=first\n"), "stdout: {out}");
        assert!(out.contains("get99=fallback\n"), "stdout: {out}");
        assert!(out.contains("has_dry=true\n"), "stdout: {out}");
        assert!(out.contains("has_help=false\n"), "stdout: {out}");
        assert!(out.contains("has_missing=false\n"), "stdout: {out}");
        assert!(out.contains("opt_bin=ash.exe\n"), "stdout: {out}");
        assert!(out.contains("opt_iters=12\n"), "stdout: {out}");
        assert!(out.contains("opt_miss=def\n"), "stdout: {out}");
        assert!(
            out.contains("pos=[\"first\",\"ash.exe\",\"--literal\"]\n"),
            "stdout: {out}"
        );
        let dir_line = out.lines().find(|l| l.starts_with("dir=")).unwrap();
        let env_dir_line = out.lines().find(|l| l.starts_with("env_dir=")).unwrap();
        assert_eq!(
            &dir_line["dir=".len()..],
            &env_dir_line["env_dir=".len()..],
            "stdout: {out}"
        );
        let path_line = out.lines().find(|l| l.starts_with("path=")).unwrap();
        let z0_line = out.lines().find(|l| l.starts_with("z0=")).unwrap();
        assert_eq!(
            &path_line["path=".len()..],
            &z0_line["z0=".len()..],
            "stdout: {out}"
        );
    });
}

/// PLAN-110: `sys os` and `date epoch-ms/monotonic-*/elapsed-*` work from AV scripts.
#[test]
fn plan110_sys_os_and_date_monotonic() {
    timed("plan110_sys_os_and_date_monotonic", || {
        let sb = Sandbox::new();
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(
                "var p = > sys os\n\
                 print(\"os=\" + p.os)\n\
                 print(\"family=\" + p.family)\n\
                 print(\"ext=\" + p.exe_ext)\n\
                 print(\"dylib=\" + p.dylib_ext)\n\
                 var ep = system(\"date epoch-ms\").trim()\n\
                 var t0 = system(\"date monotonic-us\").trim()\n\
                 var t0m = system(\"date monotonic-ms\").trim()\n\
                 var e = system(\"date elapsed-us \" + t0).trim()\n\
                 var em = system(\"date elapsed-ms \" + t0m).trim()\n\
                 print(\"ep_len=\" + ep.len())\n\
                 print(\"e=\" + e)\n\
                 print(\"em=\" + em)\n",
            ),
        );
        let out = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains(&format!("os={}\n", std::env::consts::OS)), "stdout: {out}");
        assert!(out.contains(&format!("family={}\n", std::env::consts::FAMILY)), "stdout: {out}");
        assert!(out.contains("ep_len=13\n"), "stdout: {out}");
        let e_val: i64 = out
            .lines()
            .find_map(|l| l.strip_prefix("e="))
            .unwrap()
            .parse()
            .expect("elapsed-us should be integer");
        let em_val: i64 = out
            .lines()
            .find_map(|l| l.strip_prefix("em="))
            .unwrap()
            .parse()
            .expect("elapsed-ms should be integer");
        assert!(e_val >= 0 && em_val >= 0, "stdout: {out}");
    });
}

/// PLAN-110: both pilot `.ash` scripts run cleanly end-to-end.
#[test]
fn plan110_pilot_scripts_run_end_to_end() {
    timed("plan110_pilot_scripts_run_end_to_end", || {
        let sb = Sandbox::new();
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let run_vm = repo_root.join("ash-gui/ash-gui-auto/run_vm.ash");
        let run_vm_s = run_vm.to_string_lossy();
        let r1 = ash(&sb, &["--script-engine", "av", &run_vm_s, "--dry-run"], None);
        let out1 = String::from_utf8_lossy(&r1.stdout);
        assert_eq!(r1.code, 0, "run_vm stderr: {}\nstdout: {}", r1.stderr, out1);
        assert!(out1.contains("run_vm: dry-run"), "stdout: {out1}");
        assert!(
            out1.contains("ash-gui/ash-server/target/debug/"),
            "stdout: {out1}"
        );
        assert!(!out1.contains('\\'), "backslash leaked in run_vm output: {out1}");
        assert!(out1.contains("ash_server"), "stdout: {out1}");

        let bench = repo_root.join("scripts/bench-startup.ash");
        let bench_s = bench.to_string_lossy();
        let bin_path = std::env::var_os("ASH_TEST_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")));
        let bin_s = bin_path.to_string_lossy();
        let r2 = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                &bench_s,
                "--bin",
                &bin_s,
                "--iterations",
                "2",
                "--warmup",
                "1",
            ],
            None,
        );
        let out2 = String::from_utf8_lossy(&r2.stdout);
        assert_eq!(r2.code, 0, "bench stderr: {}\nstdout: {}", r2.stderr, out2);
        assert!(
            out2.contains("Cold-start benchmark (2 iterations, 1 warmup)"),
            "stdout: {out2}"
        );
        let ver_line = out2
            .lines()
            .find(|l| l.starts_with("ash --version"))
            .unwrap_or_else(|| panic!("missing ash --version line: {out2}"));
        let true_line = out2
            .lines()
            .find(|l| l.starts_with("ash -c true"))
            .unwrap_or_else(|| panic!("missing ash -c true line: {out2}"));
        for line in [ver_line, true_line] {
            assert!(
                line.contains("min=") && line.contains("avg=") && line.contains("max=") && line.contains("(n=2)"),
                "unexpected bench line: {line}"
            );
        }

        // Regression check: omitted --bin with flags must NOT treat "--iterations" as binary path.
        let r3 = ash(
            &sb,
            &["--script-engine", "av", &bench_s, "--iterations", "2", "--warmup", "1"],
            None,
        );
        assert_eq!(r3.code, 1, "expected missing default binary exit 1");
        assert!(
            !r3.stderr.contains("at --iterations"),
            "flag mistakenly treated as --bin: {}",
            r3.stderr
        );
        assert!(
            r3.stderr.contains("binary not found at target/release/ash"),
            "unexpected stderr: {}",
            r3.stderr
        );

        // Regression check: relative --script and --auto-bin resolve against caller cwd.
        let r4 = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                &run_vm_s,
                "--dry-run",
                "--auto-bin",
                "./bin/auto",
                "--script",
                "boot.ash",
            ],
            None,
        );
        let out4 = String::from_utf8_lossy(&r4.stdout);
        assert_eq!(r4.code, 0, "run_vm rel stderr: {}\nstdout: {}", r4.stderr, out4);
        let cwd_fwd = sb.cwd.to_string_lossy().replace('\\', "/");
        assert!(out4.contains(&format!("{cwd_fwd}/./bin/auto")) || out4.contains(&format!("{cwd_fwd}/bin/auto")), "stdout: {out4}");
        assert!(out4.contains(&format!("boot_script: {cwd_fwd}/boot.ash")), "stdout: {out4}");
    });
}

/// PLAN-111: `proc spawn/wait/tail/alive` works end-to-end, `trap-exit` runs
/// LIFO on `exit(7)`, background child is auto-reaped, and exit code `7` is preserved.
#[test]
fn plan111_proc_spawn_wait_tail_kill_and_auto_reap() {
    timed("plan111_proc_spawn_wait_tail_kill_and_auto_reap", || {
        let sb = Sandbox::new();
        let ash_exe = std::env::var_os("ASH_TEST_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")));
        let ash_s = ash_exe.to_string_lossy().replace('\\', "/");
        let order_log = sb._root.join("trap-order.txt");
        let order_s = order_log.to_string_lossy().replace('\\', "/");
        let proc_log = sb._root.join("child.log");
        let proc_log_s = proc_log.to_string_lossy().replace('\\', "/");

        #[cfg(windows)]
        let spawn_args = format!(
            "var srv = > proc spawn --log \"{proc_log_s}\" cmd /c \"echo ready && ping -n 10 127.0.0.1 >nul\"\n"
        );
        #[cfg(unix)]
        let spawn_args = format!(
            "var srv = > proc spawn --log \"{proc_log_s}\" sh -c \"echo ready; sleep 10\"\n"
        );

        let script = sb.script(
            "proc_trap.ash",
            &format!(
                "var _a = system(\"trap-exit write-file \\\"{order_s}\\\" --text first --append\")\n\
                 var _b = system(\"trap-exit write-file \\\"{order_s}\\\" --text second --append\")\n\
                 {spawn_args}\
                 var id = srv.id\n\
                 var pid = system(\"proc status \" + id + \" | get pid\").trim()\n\
                 var w = > proc wait $id --match ready --timeout 5000\n\
                 if w.matched {{ print(\"matched=true\") }} else {{ print(\"matched=false\") }}\n\
                 print(\"alive=\" + system(\"proc alive \" + id).trim())\n\
                 print(\"pid=\" + pid)\n\
                 print(\"ash=\" + \"{ash_s}\")\n\
                 exit(7)\n"
            ),
        );
        let script_s = script.to_string_lossy();
        let run = ash(&sb, &["--script-engine", "av", &script_s], None);
        let out = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.code, 7, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("matched=true\n"), "stdout: {out}");
        assert!(out.contains("alive=true\n"), "stdout: {out}");

        let order = fs::read_to_string(&order_log).expect("trap-exit log missing");
        assert_eq!(order, "secondfirst", "hooks did not run LIFO: {order:?}");

        let log_body = fs::read_to_string(&proc_log).unwrap_or_default();
        assert!(log_body.contains("ready"), "child.log: {log_body:?}");

        // Verify the spawned child PID is no longer alive (auto-reaped on scope exit).
        let pid: u32 = out
            .lines()
            .find_map(|l| l.strip_prefix("pid="))
            .unwrap()
            .parse()
            .unwrap();
        #[cfg(windows)]
        let still_alive = {
            let check = Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .expect("tasklist failed");
            let text = String::from_utf8_lossy(&check.stdout);
            text.contains(&pid.to_string())
        };
        #[cfg(unix)]
        let still_alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!still_alive, "spawned child pid {pid} survived script exit");
    });
}

/// PLAN-111: multi-line `"""` raw blocks preserve content and 1:1 line numbers,
/// `write-file --from-env --mkdir` writes exact bytes, and `--read-only` refuses it.
#[test]
fn plan111_multiline_triple_quote_and_write_file() {
    timed("plan111_multiline_triple_quote_and_write_file", || {
        let sb = Sandbox::new();
        let out_file = sb.cwd.join("nested/doc.txt");
        let out_s = out_file.to_string_lossy().replace('\\', "/");

        let body = format!(
            "var tpl = \"\"\"\n\
             line1 \"quoted\"\n\
             \n\
             literal $NOT_EXPANDED\n\
             \"\"\"\n\
             export(\"TPL\", tpl)\n\
             var _w = > write-file \"{out_s}\" --from-env TPL --mkdir\n\
             print(\"ok\")\n"
        );
        let script = sb.script("tpl.ash", &body);
        let script_s = script.to_string_lossy();
        let run = ash(&sb, &["--script-engine", "av", &script_s], None);
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, stdout);
        assert_eq!(
            fs::read_to_string(&out_file).unwrap(),
            "line1 \"quoted\"\n\nliteral $NOT_EXPANDED"
        );

        // Verify diagnostic line number after a `"""` block stays 1:1.
        let err_script = sb.script(
            "tpl_err.ash",
            "var tpl = \"\"\"\na\nb\nc\n\"\"\"\nvar broken = (1\n",
        );
        let err_s = err_script.to_string_lossy();
        let err_run = ash(&sb, &["--script-engine", "av", &err_s], None);
        assert_eq!(err_run.code, 1);
        assert!(
            err_run.stderr.contains("line 6 of the rewritten program"),
            "stderr: {}",
            err_run.stderr
        );

        // Verify `--read-only` refuses `write-file`.
        let ro_run = ash(
            &sb,
            &["--read-only", "--script-engine", "av", &script_s],
            None,
        );
        assert_eq!(ro_run.code, 1, "read-only must refuse write-file");
        assert!(ro_run.stderr.contains("denied"), "stderr: {}", ro_run.stderr);
    });
}

/// PLAN-111: `reparse` + `stat --no-follow` + `scripts/wt-guard.ash` detect
/// junctions/symlinks without descending into targets.
#[test]
fn plan111_reparse_and_wt_guard_pilot() {
    timed("plan111_reparse_and_wt_guard_pilot", || {
        let sb = Sandbox::new();
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let wt_guard = repo_root.join("scripts/wt-guard.ash");
        let wt_guard_s = wt_guard.to_string_lossy();

        // Missing arg -> exit 2.
        let r_missing_arg = ash(&sb, &["--script-engine", "av", &wt_guard_s], None);
        assert_eq!(r_missing_arg.code, 2, "stderr: {}", r_missing_arg.stderr);

        // Missing path -> exit 2.
        let missing = sb._root.join("does-not-exist").to_string_lossy().to_string();
        let r_missing = ash(&sb, &["--script-engine", "av", &wt_guard_s, &missing], None);
        assert_eq!(r_missing.code, 2, "stderr: {}", r_missing.stderr);

        // Clean dir -> exit 0.
        let clean_dir = sb._root.join("clean_wt");
        fs::create_dir_all(clean_dir.join("sub")).unwrap();
        fs::write(clean_dir.join("sub/a.txt"), "ok").unwrap();
        let clean_s = clean_dir.to_string_lossy().to_string();
        let r_clean = ash(&sb, &["--script-engine", "av", &wt_guard_s, &clean_s], None);
        let out_clean = String::from_utf8_lossy(&r_clean.stdout);
        assert_eq!(r_clean.code, 0, "stderr: {}\nstdout: {}", r_clean.stderr, out_clean);
        assert!(out_clean.contains("wt-guard: clean"), "stdout: {out_clean}");

        // Dirty dir with a real junction (Windows) or symlink (Unix) -> exit 1.
        let target_dir = sb._root.join("target_dir");
        fs::create_dir_all(&target_dir).unwrap();
        let nested_link_marker = target_dir.join("should-not-descend");
        fs::write(&nested_link_marker, "sentinel").unwrap();
        let link_path = clean_dir.join("linked_dir");

        #[cfg(windows)]
        let linked_ok = Command::new("cmd")
            .args([
                "/c",
                "mklink",
                "/J",
                &link_path.to_string_lossy(),
                &target_dir.to_string_lossy(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        #[cfg(unix)]
        let linked_ok = std::os::unix::fs::symlink(&target_dir, &link_path).is_ok();

        assert!(linked_ok, "failed to create test junction/symlink");

        // Run wt-guard on parent dir, directly on the link itself, and stat --no-follow;
        // always unlink before Sandbox::drop!
        let r_dirty = ash(&sb, &["--script-engine", "av", &wt_guard_s, &clean_s], None);
        let link_s = link_path.to_string_lossy().replace('\\', "/");
        let r_link_guard = ash(&sb, &["--script-engine", "av", &wt_guard_s, &link_s], None);
        let r_check_link = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(&format!(
                "var c = > reparse check \"{link_s}\"\n\
                 if c.is_reparse {{\n\
                     print(\"check_reparse=true\")\n\
                 }} else {{\n\
                     print(\"check_reparse=false\")\n\
                 }}\n\
                 print(\"check_kind=\" + c.kind)\n"
            )),
        );
        let r_stat = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(&format!(
                "var st = > stat -L \"{link_s}\"\n\
                 if st.is_reparse {{\n\
                     print(\"reparse=true\")\n\
                 }} else {{\n\
                     print(\"reparse=false\")\n\
                 }}\n\
                 print(\"type=\" + system(\"stat -L \\\"{link_s}\\\" | get type\").trim())\n"
            )),
        );

        #[cfg(windows)]
        let _ = fs::remove_dir(&link_path);
        #[cfg(unix)]
        let _ = fs::remove_file(&link_path);

        assert_eq!(r_dirty.code, 1, "expected BLOCKED exit 1, stderr: {}", r_dirty.stderr);
        assert!(r_dirty.stderr.contains("BLOCKED"), "stderr: {}", r_dirty.stderr);
        assert!(r_dirty.stderr.contains("linked_dir"), "stderr: {}", r_dirty.stderr);
        assert!(!r_dirty.stderr.contains("should-not-descend"), "stderr: {}", r_dirty.stderr);

        assert_eq!(
            r_link_guard.code, 1,
            "wt-guard directly on link must exit 1, stderr: {}",
            r_link_guard.stderr
        );
        assert!(r_link_guard.stderr.contains("linked_dir"), "stderr: {}", r_link_guard.stderr);
        assert!(
            !r_link_guard.stderr.contains("should-not-descend"),
            "stderr: {}",
            r_link_guard.stderr
        );

        let check_out = String::from_utf8_lossy(&r_check_link.stdout);
        assert_eq!(r_check_link.code, 0, "check stderr: {}\nstdout: {}", r_check_link.stderr, check_out);
        assert!(check_out.contains("check_reparse=true\n"), "check stdout: {check_out}");

        let stat_out = String::from_utf8_lossy(&r_stat.stdout);
        assert_eq!(r_stat.code, 0, "stat stderr: {}\nstdout: {}", r_stat.stderr, stat_out);
        assert!(stat_out.contains("reparse=true\n"), "stat stdout: {stat_out}");
    });
}

/// PLAN-112: CLI AV runs stream `print` live to stdout so output before an
/// external command appears BEFORE that external command's output (unlike the
/// pre-PLAN-112 buffered path).
#[test]
fn plan112_av_print_interleaves_live_with_external_commands() {
    timed("plan112_av_print_interleaves_live_with_external_commands", || {
        let sb = Sandbox::new();
        #[cfg(windows)]
        let ext = "> cmd /c echo external\n";
        #[cfg(unix)]
        let ext = "> sh -c \"echo external\"\n";
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(&format!("print(\"before\")\n{ext}print(\"after\")\n")),
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(run.stderr.is_empty(), "stderr: {}", run.stderr);
        assert_eq!(out, "before\nexternal\nafter\n");
    });
}

/// PLAN-112: streaming preserves `eprint`, external interleaving, and `exit(5)`
/// with zero double-printing and no trailing diagnostic line.
#[test]
fn plan112_av_streaming_preserves_exit_code_and_stderr() {
    timed("plan112_av_streaming_preserves_exit_code_and_stderr", || {
        let sb = Sandbox::new();
        #[cfg(windows)]
        let ext = "> cmd /c echo ext\n";
        #[cfg(unix)]
        let ext = "> sh -c \"echo ext\"\n";
        let run = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(&format!(
                "print(\"step1\")\neprint(\"warn1\")\n{ext}print(\"step2\")\nexit(5)\nprint(\"never\")\n"
            )),
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 5, "stderr: {}\nstdout: {}", run.stderr, out);
        assert_eq!(out, "step1\next\nstep2\n");
        assert_eq!(run.stderr, "warn1\n");
    });
}

/// PLAN-113: `hash`, `random`, `mktemp`, and `write-file --atomic` work cleanly
/// inside AV `.ash` scripts, including `trap-exit` cleanup of temp dirs.
#[test]
fn plan113_hash_random_mktemp_and_atomic_write_in_av_scripts() {
    timed("plan113_hash_random_mktemp_and_atomic_write_in_av_scripts", || {
        let sb = Sandbox::new();
        let script = concat!(
            "var tmp = system(\"mktemp -d --prefix p113-\").trim()\n",
            "print(\"tmp=\" + tmp)\n",
            "> trap-exit rm -rf \"$tmp\"\n",
            "var target = tmp + \"/data.txt\"\n",
            "> write-file \"$target\" --text \"hello\" --atomic\n",
            "> write-file \"$target\" --text \"hello\" --atomic\n",
            "var fh = system(\"hash sha256 \\\"\" + target + \"\\\"\").trim()\n",
            "var th = system(\"hash sha256 --text hello\").trim()\n",
            "var ph = system(\"cat \\\"\" + target + \"\\\" | hash sha256\").trim()\n",
            "var rhex = system(\"random hex 16\").trim()\n",
            "var ruuid = system(\"random uuid\").trim()\n",
            "print(\"fh=\" + fh)\n",
            "print(\"th=\" + th)\n",
            "print(\"ph=\" + ph)\n",
            "print(\"rhex_len=\" + rhex.len())\n",
            "print(\"ruuid_len=\" + ruuid.len())\n",
        );
        let run = ash(&sb, &["--script-engine", "av", "-s"], Some(script));
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(run.stderr.is_empty(), "stderr: {}", run.stderr);
        let lines: Vec<&str> = out.lines().collect();
        let tmp_path = lines[0].strip_prefix("tmp=").expect("tmp= line");
        assert!(
            !std::path::Path::new(tmp_path).exists(),
            "trap-exit must remove temp dir {tmp_path}"
        );
        let expected = "fh=2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(out.contains(expected), "stdout: {out}");
        assert!(
            out.contains("th=2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"),
            "stdout: {out}"
        );
        assert!(
            out.contains("ph=2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"),
            "stdout: {out}"
        );
        assert!(out.contains("rhex_len=32\n"), "stdout: {out}");
        assert!(out.contains("ruuid_len=36\n"), "stdout: {out}");
    });
}

/// PLAN-113: `scripts/check-app-submodules.ash --self-test` passes end-to-end.
#[test]
fn plan113_check_app_submodules_self_test() {
    timed("plan113_check_app_submodules_self_test", || {
        let sb = Sandbox::new();
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let script = repo_root.join("scripts/check-app-submodules.ash");
        let run = ash(
            &sb,
            &["--script-engine", "av", script.to_str().unwrap(), "--self-test"],
            None,
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("[self-test] clean=0"), "stdout: {out}");
        assert!(out.contains("[self-test] detector OK"), "stdout: {out}");
    });
}

/// PLAN-114: `complete` (`ok`, `--cwd`, `--no-exec` policy), `stat` epoch
/// timestamps, `env-get`, and `lock` (acquire/release/auto-release/contention).
#[test]
fn plan114_complete_stat_env_get_and_lock_in_av_scripts() {
    timed("plan114_complete_stat_env_get_and_lock_in_av_scripts", || {
        let sb = Sandbox::new();
        let sub = sb.cwd.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let sub_s = sub.to_string_lossy().replace('\\', "/");
        let file = sub.join("note.txt");
        fs::write(&file, "hi").unwrap();
        let file_s = file.to_string_lossy().replace('\\', "/");
        let lock_file = sb.cwd.join("held.lock");
        let lock_s = lock_file.to_string_lossy().replace('\\', "/");

        #[cfg(windows)]
        let ok_cmd = format!("> complete --cwd \"{sub_s}\" cmd /c \"dir /b note.txt\"");
        #[cfg(unix)]
        let ok_cmd = format!("> complete --cwd \"{sub_s}\" ls note.txt");

        let script = format!(
            "var r = {ok_cmd}\n\
             if r.ok {{\n    print(\"ok=true\")\n}} else {{\n    print(\"ok=false\")\n}}\n\
             var rout = \"\" + r.stdout\n\
             print(\"out=\" + rout.trim())\n\
             var st = > stat \"{file_s}\"\n\
             if st.modified_epoch > 1000000000 {{\n    print(\"epoch=valid\")\n}} else {{\n    print(\"epoch=bad\")\n}}\n\
             print(\"env_missing=\" + system(\"env-get ASH_NO_SUCH_VAR_114 defval\").trim())\n\
             print(\"env_has=\" + system(\"env-get ASH_NO_SUCH_VAR_114 --has\").trim())\n\
             var lk = > lock acquire \"{lock_s}\" --timeout 500\n\
             print(\"locked=\" + lk.path)\n"
        );
        let run = ash(&sb, &["--script-engine", "av", "-s"], Some(&script));
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("ok=true\n"), "stdout: {out}");
        assert!(out.contains("out=note.txt\n"), "stdout: {out}");
        assert!(out.contains("epoch=valid\n"), "stdout: {out}");
        assert!(out.contains("env_missing=defval\n"), "stdout: {out}");
        assert!(out.contains("env_has=false\n"), "stdout: {out}");

        // After script exit, `with_script_scope` must have auto-released the lock.
        let f = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_file)
            .unwrap();
        assert!(f.try_lock().is_ok(), "lock must be auto-released on script exit");

        // While we hold the OS lock, an AV script must time out cleanly.
        let contend = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some(&format!("var _c = > lock acquire \"{lock_s}\" --timeout 150\n")),
        );
        assert_eq!(
            contend.code, 1,
            "expected lock timeout exit 1, stderr: {}\nstdout: {}",
            contend.stderr,
            String::from_utf8_lossy(&contend.stdout)
        );
        assert!(
            contend.stderr.contains("timed out"),
            "stderr: {}",
            contend.stderr
        );
        drop(f);

        // `--no-exec` must block `complete`.
        let denied = ash(
            &sb,
            &["--no-exec", "--script-engine", "av", "-s"],
            Some("var d = > complete git --version\nprint(\"unreachable\")\n"),
        );
        assert_eq!(denied.code, 1);
        assert!(denied.stdout.is_empty());
        assert!(
            denied.stderr.contains("no-exec") || denied.stderr.contains("--no-exec") || denied.stderr.contains("denied"),
            "stderr: {}",
            denied.stderr
        );
    });
}

/// PLAN-114: `scripts/fp-provision-policy.ash --self-test` passes end-to-end.
#[test]
fn plan114_fp_provision_policy_self_test() {
    timed("plan114_fp_provision_policy_self_test", || {
        let sb = Sandbox::new();
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let script = repo_root.join("scripts/fp-provision-policy.ash");
        let ash_bin = env!("CARGO_BIN_EXE_ash");
        let run = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                script.to_str().unwrap(),
                "--self-test",
                "--ash",
                ash_bin,
            ],
            None,
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("[self-test] policy provisioner OK"), "stdout: {out}");

        // Also verify BOM-prefixed input with an unrelated principal is read cleanly,
        // preserves the unrelated principal, and writes UTF-8 without BOM.
        let policy_path = sb.cwd.join("bom-policy.json");
        let seeded = format!(
            "{{\"entries\":[{{\"cred\":\"{}\",\"principal\":\"other-svc\",\"operations\":[\"read\"],\"book_scopes\":[\"book:keep\"]}}]}}\n",
            "a".repeat(64)
        );
        let mut with_bom = vec![0xEFu8, 0xBB, 0xBF];
        with_bom.extend_from_slice(seeded.as_bytes());
        fs::write(&policy_path, &with_bom).unwrap();
        let policy_s = policy_path.to_string_lossy().replace('\\', "/");

        let run_bom = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                script.to_str().unwrap(),
                "add-book",
                "b9",
                "--policy",
                &policy_s,
            ],
            None,
        );
        let bom_out = String::from_utf8_lossy(&run_bom.stdout).replace("\r\n", "\n");
        assert_eq!(
            run_bom.code, 0,
            "BOM test stderr: {}\nstdout: {}",
            run_bom.stderr, bom_out
        );
        assert!(bom_out.contains("book_scopes=book:b9"), "stdout: {bom_out}");
        let raw_after = fs::read(&policy_path).unwrap();
        assert!(
            !raw_after.starts_with(&[0xEF, 0xBB, 0xBF]),
            "output must not contain UTF-8 BOM"
        );
        let text_after = String::from_utf8(raw_after).unwrap();
        assert!(
            text_after.contains("\"other-svc\""),
            "unrelated principal must be preserved: {text_after}"
        );
        assert!(
            text_after.contains("\"book:keep\""),
            "unrelated principal scopes must be preserved: {text_after}"
        );
        assert!(
            text_after.contains("\"fp-reader\"") && text_after.contains("\"book:b9\""),
            "fp-reader entry must be added: {text_after}"
        );
    });
}

/// PLAN-115: `complete --env/--unset`, `proc spawn --env/--unset`, and `argv rest`.
#[test]
fn plan115_complete_proc_env_scoping_and_argv_rest() {
    timed("plan115_complete_proc_env_scoping_and_argv_rest", || {
        let sb = Sandbox::new();
        #[cfg(windows)]
        let script = r#"
export("ASH_P115_PARENT", "keepme")
var c = > complete --env FOO=bar --unset ASH_P115_PARENT cmd /c "echo %FOO%:%ASH_P115_PARENT%"
var cout = "" + c.stdout
print("complete=" + cout.trim())
var p = > proc spawn --env P_ENV=ok --unset ASH_P115_PARENT -- cmd /c "echo %P_ENV%:%ASH_P115_PARENT%"
var pid = "" + p.id
var _w = > proc wait "$pid" --timeout 5000
var t = > proc tail "$pid" --lines 5
for line in t {
    print("proc=" + line)
}
print("parent=" + system("env-get ASH_P115_PARENT").trim())
print("foo_after=" + system("env-get FOO missing").trim())
print("penv_after=" + system("env-get P_ENV missing").trim())
var rest = > argv rest
for r in rest {
    print("rest=" + r)
}
"#;
        #[cfg(unix)]
        let script = r#"
export("ASH_P115_PARENT", "keepme")
var c = > complete --env FOO=bar --unset ASH_P115_PARENT sh -c "printf '%s:%s' \"$FOO\" \"$ASH_P115_PARENT\""
var cout = "" + c.stdout
print("complete=" + cout.trim())
var p = > proc spawn --env P_ENV=ok --unset ASH_P115_PARENT -- sh -c "printf '%s:%s\n' \"$P_ENV\" \"$ASH_P115_PARENT\""
var pid = "" + p.id
var _w = > proc wait "$pid" --timeout 5000
var t = > proc tail "$pid" --lines 5
for line in t {
    print("proc=" + line)
}
print("parent=" + system("env-get ASH_P115_PARENT").trim())
print("foo_after=" + system("env-get FOO missing").trim())
print("penv_after=" + system("env-get P_ENV missing").trim())
var rest = > argv rest
for r in rest {
    print("rest=" + r)
}
"#;
        let script_path = sb.cwd.join("p115_env_rest.ash");
        fs::write(&script_path, script).unwrap();
        let run = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                script_path.to_str().unwrap(),
                "iced",
                "--",
                "--hold-ms",
                "250",
            ],
            None,
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        if cfg!(windows) {
            assert!(out.contains("complete=bar:%ASH_P115_PARENT%\n"), "stdout: {out}");
            assert!(out.contains("proc=ok:%ASH_P115_PARENT%\n"), "stdout: {out}");
        } else {
            assert!(out.contains("complete=bar:\n"), "stdout: {out}");
            assert!(out.contains("proc=ok:\n"), "stdout: {out}");
        }
        assert!(out.contains("parent=keepme\n"), "stdout: {out}");
        assert!(out.contains("foo_after=missing\n"), "stdout: {out}");
        assert!(out.contains("penv_after=missing\n"), "stdout: {out}");
        assert!(out.contains("rest=--hold-ms\n"), "stdout: {out}");
        assert!(out.contains("rest=250\n"), "stdout: {out}");
    });
}

/// PLAN-115: `scripts/desktop.ash --self-test` passes end-to-end.
#[test]
fn plan115_desktop_ash_self_test() {
    timed("plan115_desktop_ash_self_test", || {
        let sb = Sandbox::new();
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let script = repo_root.join("scripts/desktop.ash");
        let ash_bin = env!("CARGO_BIN_EXE_ash");
        let run = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                script.to_str().unwrap(),
                "--self-test",
                "--ash",
                ash_bin,
            ],
            None,
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("[self-test] desktop launcher OK"), "stdout: {out}");
    });
}

/// PLAN-115: `scripts/build-notes-service.ash --self-test` passes end-to-end.
#[test]
fn plan115_build_notes_service_ash_self_test() {
    timed("plan115_build_notes_service_ash_self_test", || {
        let sb = Sandbox::new();
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let script = repo_root.join("scripts/build-notes-service.ash");
        let ash_bin = env!("CARGO_BIN_EXE_ash");
        let run = ash(
            &sb,
            &[
                "--script-engine",
                "av",
                script.to_str().unwrap(),
                "--self-test",
                "--ash",
                ash_bin,
            ],
            None,
        );
        let out = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(run.code, 0, "stderr: {}\nstdout: {}", run.stderr, out);
        assert!(out.contains("[self-test] build-notes-service OK"), "stdout: {out}");
    });
}
