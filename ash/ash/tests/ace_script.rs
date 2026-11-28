//! PLAN-084 T-02: the explicit script-engine candidate (`--script-engine av`)
//! driven through the real `ash` binary (auto-built by cargo).
//!
//! Scope of this file — the part of T-02 that does not depend on the
//! host-callback lane (the Plan's §8.4 names the gaps):
//!   * the switch itself: global, validated, never implicit;
//!   * V-05 control: plain `ash -c` pipelines are byte-identical with the
//!     flag on and off, and dispatch no script engine at all;
//!   * the `av` path runs a callback-free script from both script entries;
//!   * a script the `av` path cannot serve is refused BEFORE anything runs,
//!     with a stderr diagnostic and a non-zero exit — and neither the AutoVM
//!     nor the system shell runs it instead. `ASH_ENGINE_TRACE` is the
//!     oracle for engine attribution; the same script on the default engine
//!     is the control that shows the oracle can tell the two apart.
//!
//! NOT claimed here: V-01 / V-02 (text capture, pipeline records) need the
//! host-callback lane.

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
    let program = std::env::var_os("ASH_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")));
    let shown = format!("{args:?}");
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let stdin: Option<String> = stdin.map(str::to_owned);
    let trace = sb.trace.clone();
    let cwd = sb.cwd.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut command = Command::new(program);
        command
            .args(&argv)
            .current_dir(&cwd)
            .env("ASH_ENGINE_TRACE", &trace)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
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

        let unknown = ash(&sb, &["--script-engine", "bogus", script.to_str().unwrap()], None);
        assert_eq!(unknown.code, 2, "usage error");
        assert!(unknown.stdout.is_empty(), "nothing runs: {:?}", unknown.stdout);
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

        assert!(sb.trace().is_empty(), "no engine dispatched: {:?}", sb.trace());
    });
}

/// The flag applies to the script entries only: an interactive session on the
/// `av` candidate is refused by name instead of mixing engines in one REPL.
#[test]
fn interactive_session_is_refused_by_name_on_the_candidate() {
    timed("interactive_session_is_refused_by_name_on_the_candidate", || {
        let sb = Sandbox::new();
        let run = ash(&sb, &["--script-engine", "av"], None);
        assert_eq!(run.code, 2, "usage error");
        assert!(run.stdout.is_empty(), "no REPL banner");
        assert!(
            run.stderr.contains("interactive AutoScript sessions are not available yet"),
            "stderr: {}",
            run.stderr
        );
    });
}

// ---------------------------------------------------------------------------
// V-05 control — the Rust command path
// ---------------------------------------------------------------------------

/// V-05: with the candidate option on or off, plain `ash -c` pipelines give
/// byte-identical stdout, stderr and exit status, and no script engine is
/// dispatched (the flag has no effect on the command path).
#[test]
fn v05_rust_command_path_is_identical_with_the_flag_on_and_off() {
    timed("v05_rust_command_path_is_identical_with_the_flag_on_and_off", || {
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
        assert!(sb.trace().is_empty(), "no script engine on the command path");
    });
}

/// V-05's second leg: the pilot script on the DEFAULT engine is unchanged —
/// the V-01 expectation still holds and every dispatch is the AutoVM's.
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

        // The explicit default name selects the same path.
        let explicit = ash(&sb, &["--script-engine", "autovm", "-s"], Some(PILOT_SCRIPT));
        assert_eq!(explicit.stdout, b"a.txt:b.txt\nmarker\n");
        assert_eq!(explicit.code, 0);

        let trace = sb.trace();
        assert!(trace.iter().all(|line| line.starts_with("engine=autovm ")), "{trace:?}");
        assert_eq!(
            trace,
            vec![
                "engine=autovm entry=stdin outcome=ok",
                "engine=autovm entry=file outcome=ok",
                "engine=autovm entry=stdin outcome=ok",
            ],
            "one AutoVM dispatch per script, attributed to its entry"
        );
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
        let file = ash(&sb, &["--script-engine", "av", script.to_str().unwrap()], None);
        assert_eq!(file.stdout, FREE_STDOUT);
        assert!(file.stderr.is_empty(), "stderr: {}", file.stderr);
        assert_eq!(file.code, 0);

        // The flag may follow the script name (it is never a script argument).
        let after = ash(&sb, &[script.to_str().unwrap(), "--script-engine", "av"], None);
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

/// The support range the T-01 probe measured: `eprint` lands on stderr, and
/// the dialect outside the console profile is a named diagnostic.
#[test]
fn av_diagnostics_name_the_unsupported_construct_and_its_line() {
    timed("av_diagnostics_name_the_unsupported_construct_and_its_line", || {
        let sb = Sandbox::new();
        // stderr stream.
        let eprint = ash(&sb, &["--script-engine", "av", "-s"], Some("eprint(\"warn\")\n"));
        assert!(eprint.stdout.is_empty());
        assert_eq!(eprint.stderr, "warn\n");
        assert_eq!(eprint.code, 0);

        // A construct outside the profile: compile-time diagnostic, line 2
        // (line 1 is a leading comment the pass keeps as a blank line).
        let float = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some("// leading comment\nvar x = 7.5\nprint(x)\n"),
        );
        assert!(float.stdout.is_empty(), "nothing runs");
        assert_eq!(float.code, 1);
        assert!(
            float.stderr.contains(
                "Error: script engine 'av': text diagnostic `source.unsupported` \
                 (line 2 of the rewritten program): suffixed/radix/float numeric literal `7.5`"
            ),
            "stderr: {}",
            float.stderr
        );

        // A runtime trap stops the program before the next statement.
        let trap = ash(
            &sb,
            &["--script-engine", "av", "-s"],
            Some("print(1 / 0)\nprint(\"unreachable\")\n"),
        );
        assert!(trap.stdout.is_empty(), "unreachable must not print");
        assert_eq!(trap.code, 1);
        assert!(trap.stderr.contains("av.trap/DivByZero"), "stderr: {}", trap.stderr);

        assert_eq!(
            sb.trace(),
            vec![
                "engine=av entry=stdin outcome=ok",
                "engine=av entry=stdin outcome=text/source.unsupported",
                "engine=av entry=stdin outcome=run/av.trap/DivByZero",
            ]
        );
    });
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
            vec!["engine=av entry=stdin outcome=empty", "engine=av entry=stdin outcome=empty"]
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
        assert!(run.stdout.is_empty(), "neither the heredoc nor the print runs");
        assert_eq!(run.code, 1);
        assert!(
            run.stderr.contains(
                "Error: script engine 'av': heredoc command line `cat` has no ordering-preserving form"
            ),
            "stderr: {}",
            run.stderr
        );
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=unsupported/heredoc"]);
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
                "resource denied (InstrSteps): execution exceeded 1000000 instruction steps"
            ),
            "stderr: {}",
            run.stderr
        );
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=resource/InstrSteps"]);
    });
}

/// The dialect subset the spec documents (§6): the supported forms run, and
/// every documented exclusion (closures and try/catch included — PLAN-984's
/// acceptance list names them) is a named diagnostic. Pinned by diagnostic
/// code — a change on the AV side moves the support range and this spec
/// together.
#[test]
fn av_dialect_subset_and_its_named_exclusions() {
    timed("av_dialect_subset_and_its_named_exclusions", || {
        let sb = Sandbox::new();
        let supported = "fn label(n int) Str {\n    if n >= 2 && n < 10 { return \"mid\" }\n    \
                         return \"edge\"\n}\nvar total = 0\nvar i = 0\nfor i < 4 {\n    \
                         total = total + i\n    i = i + 1\n}\nvar name = label(total)\n\
                         print(name)\nprint(name.len())\n";
        let run = ash(&sb, &["--script-engine", "av", "-s"], Some(supported));
        assert_eq!(run.stdout, b"mid\n3\n");
        assert!(run.stderr.is_empty(), "stderr: {}", run.stderr);
        assert_eq!(run.code, 0);

        // (script, diagnostic code, a fragment of the message)
        for (script, code, fragment) in [
            (
                "fn add(n, m) {\n    n + m\n}\nprint(add(1, 2))\n",
                "text/source.unsupported",
                "function return type annotation",
            ),
            (
                "print(\"first\")\nfn hi() int { return 1 }\nprint(hi())\n",
                "text/source.entry-order",
                "declarations must precede the script statement sequence",
            ),
            (
                "fn echo(name Str) Str { return name }\nprint(echo(\"x\"))\n",
                "verify/verify.ownership-required",
                "borrowed parameter",
            ),
            (
                "var i = 0\nwhile i < 3 {\n    i = i + 1\n}\nprint(i)\n",
                "text/source.unsupported",
                "`while` is not part of this source profile",
            ),
            (
                "for x in 0..2 {\n    print(x)\n}\n",
                "text/source.syntax",
                "found `in`",
            ),
            (
                "var xs = [1, 2]\nprint(xs.len())\n",
                "text/source.syntax",
                "found `[`",
            ),
            (
                "print(7.5)\n",
                "text/source.unsupported",
                "float numeric literal",
            ),
            (
                "var p = \"a b\".split(\" \")\n",
                "bind/source.undefined",
                "no builtin method `split`",
            ),
            // PLAN-984/SHELL's acceptance list names closures and
            // try/catch: neither is in the profile.
            (
                "var f = fn(x int) int { return x * 2 }\nprint(f(21))\n",
                "text/source.syntax",
                "found `fn`",
            ),
            (
                "try {\n    print(1 / 0)\n} catch (e) {\n    print(\"caught\")\n}\n",
                "text/source.syntax",
                "found `try`",
            ),
        ] {
            let refused = ash(&sb, &["--script-engine", "av", "-s"], Some(script));
            assert!(refused.stdout.is_empty(), "{script:?}");
            assert_eq!(refused.code, 1, "{script:?}");
            // stderr names the diagnostic; the trace carries `<stage>/<code>`.
            let name = code.rsplit('/').next().unwrap();
            assert!(
                refused.stderr.contains(&format!("diagnostic `{name}`")),
                "{script:?}: stderr: {}",
                refused.stderr
            );
            assert!(refused.stderr.contains(fragment), "{script:?}: stderr: {}", refused.stderr);
            assert_eq!(
                sb.trace().last().map(String::as_str),
                Some(format!("engine=av entry=stdin outcome={code}").as_str()),
                "{script:?}"
            );
        }
    });
}

// ---------------------------------------------------------------------------
// Zero fallback — the selected engine reports, nothing else runs
// ---------------------------------------------------------------------------

/// A shell host callback has no lane on the `av` path today: the script is
/// refused before ANY statement runs. The same script on the default engine
/// prints — the control that proves the refusal is not "nothing to run".
#[test]
fn av_bridge_native_is_refused_before_running_and_never_falls_back() {
    timed("av_bridge_native_is_refused_before_running_and_never_falls_back", || {
        let sb = Sandbox::new();
        let script = "print(\"before\")\nvar marker = system(\"echo marker\")\nprint(marker)\n";

        let refused = ash(&sb, &["--script-engine", "av", "-s"], Some(script));
        assert!(refused.stdout.is_empty(), "not even `before` prints");
        assert_eq!(refused.code, 1);
        assert!(
            refused.stderr.contains(
                "bind diagnostic `source.undefined` (line 2 of the rewritten program): \
                 no function named `system` in this module — `system` is a shell host callback"
            ),
            "stderr: {}",
            refused.stderr
        );
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=bind/source.undefined"]);

        // Control: the default engine runs the whole script.
        let control = ash(&sb, &["-s"], Some(script));
        assert_eq!(control.stdout, b"before\nmarker\n");
        assert_eq!(control.code, 0);
        assert_eq!(sb.trace()[1..], vec!["engine=autovm entry=stdin outcome=ok"]);
    });
}

/// The `>` forms are rewritten into host callbacks by the shared
/// preprocessing pass: on the `av` path they are refused the same way, so a
/// `> cmd` line never reaches the shell command path behind the engine's back.
#[test]
fn av_gt_forms_never_reach_the_shell_command_path() {
    timed("av_gt_forms_never_reach_the_shell_command_path", || {
        let sb = Sandbox::new();
        let run = ash(&sb, &["--script-engine", "av", "-s"], Some("> echo hi\nprint(\"after\")\n"));
        assert!(run.stdout.is_empty(), "no `hi`, no `after`");
        assert_eq!(run.code, 1);
        assert!(
            run.stderr.contains("no function named `shell_run` in this module"),
            "stderr: {}",
            run.stderr
        );
        assert_eq!(sb.trace(), vec!["engine=av entry=stdin outcome=bind/source.undefined"]);
    });
}

/// The pilot script itself on the `av` path: fail closed. No `ls` table, no
/// `marker`, a non-zero exit and exactly one `engine=av` dispatch — V-01's
/// callbacks are not available yet (ACE-CB-1, ACE-REC-1), and nothing else
/// runs the script in their place. Replaced by V-01 proper once they are.
#[test]
fn av_pilot_script_fails_closed_with_a_single_dispatch() {
    timed("av_pilot_script_fails_closed_with_a_single_dispatch", || {
        let sb = Sandbox::new();
        let stdin = ash(&sb, &["--script-engine", "av", "-s"], Some(PILOT_SCRIPT));
        assert!(stdin.stdout.is_empty(), "stdout: {:?}", stdin.stdout);
        assert_eq!(stdin.code, 1);
        assert!(stdin.stderr.starts_with("Error: script engine 'av': "), "{}", stdin.stderr);

        let script = sb.script("pilot.ash", PILOT_SCRIPT);
        let file = ash(&sb, &["--script-engine", "av", script.to_str().unwrap()], None);
        assert!(file.stdout.is_empty(), "stdout: {:?}", file.stdout);
        assert_eq!(file.code, 1);

        assert_eq!(
            sb.trace(),
            vec![
                "engine=av entry=stdin outcome=text/source.syntax",
                "engine=av entry=file outcome=text/source.syntax",
            ]
        );
    });
}
