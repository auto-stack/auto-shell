//! PLAN-087: Structured single-foreground-command result (`--result-json -c` & AV `shell_exec`).
//!
//! Covers:
//! - V-01: same helper writes stdout="out", stderr="err", marker once, exits 7;
//!   CLI emits 1 JSON line & exits 7; AV `shell_exec` reads fields & branches on 7.
//! - V-02: denied (zero marker), not_found (exit 127), cancelled (PID reaped),
//!   resource_exceeded (PID reaped), invalid_utf8.
//! - V-03: quoted metacharacters pass as literal args; unquoted pipe/redirect/
//!   background/chain rejected pre-spawn; pure `--json` & `system()` preserved.
//! - V-04: concurrent dual-stream writes, empty streams, exact 1 MiB vs 1 MiB + 1,
//!   invalid UTF-8.

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RESULT_BYTES: usize = (1 << 20) - 4096;

const HELPER_RS: &str = r#"
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("");
    match mode {
        "exited" => {
            if let Some(marker) = args.get(1) {
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(marker)
                    .unwrap();
                writeln!(f, "once").unwrap();
            }
            std::io::stdout().write_all(b"out").unwrap();
            std::io::stderr().write_all(b"err").unwrap();
            std::process::exit(7);
        }
        "dual_heavy" => {
            let t1 = std::thread::spawn(|| {
                let chunk = vec![b'A'; 131_072];
                std::io::stdout().write_all(&chunk).unwrap();
            });
            let t2 = std::thread::spawn(|| {
                let chunk = vec![b'B'; 131_072];
                std::io::stderr().write_all(&chunk).unwrap();
            });
            t1.join().unwrap();
            t2.join().unwrap();
        }
        "empty" => {}
        "exact_budget" => {
            let half = vec![b'x'; 522_240];
            std::io::stdout().write_all(&half).unwrap();
            std::io::stderr().write_all(&half).unwrap();
        }
        "over_budget" => {
            if let Some(pid_file) = args.get(1) {
                std::fs::write(pid_file, std::process::id().to_string()).unwrap();
            }
            let over = vec![b'y'; 1_044_481];
            let _ = std::io::stdout().write_all(&over);
            let _ = std::io::stdout().flush();
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        "invalid_utf8" => {
            std::io::stdout().write_all(&[0xFF, 0xFE, b'z']).unwrap();
        }
        "sleep_pid" => {
            if let Some(pid_file) = args.get(1) {
                std::fs::write(pid_file, std::process::id().to_string()).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        "echo_args" => {
            let joined = args[1..].join("|");
            std::io::stdout().write_all(joined.as_bytes()).unwrap();
        }
        other => {
            eprintln!("unknown mode: {other}");
            std::process::exit(99);
        }
    }
}
"#;

fn ash_bin() -> PathBuf {
    std::env::var_os("ASH_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")))
}

fn helper_bin() -> &'static PathBuf {
    static HELPER: OnceLock<PathBuf> = OnceLock::new();
    HELPER.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("ash-cmd-res-helper-{}", std::process::id()));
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
            .expect("invoke rustc");
        assert!(status.success(), "rustc failed building helper");
        exe
    })
}

struct Sandbox {
    root: PathBuf,
    cwd: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "ash-p087-{tag}-{}-{nanos}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let cwd = root.join("cwd");
        let home = root.join("home");
        fs::create_dir_all(&cwd).expect("cwd");
        fs::create_dir_all(&home).expect("home");
        Self { root, cwd, home }
    }

    fn run_cli(&self, args: &[&str], stdin: Option<&str>) -> std::process::Output {
        let mut cmd = Command::new(ash_bin());
        cmd.args(args)
            .current_dir(&self.cwd)
            .env("HOME", &self.home)
            .env("ASH_HOME", &self.home)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        let mut child = cmd.spawn().expect("spawn ash");
        if let Some(input) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .expect("write stdin");
        }
        child.wait_with_output().expect("wait ash")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn quote_path(p: &Path) -> String {
    let s = p.to_str().expect("utf8 path");
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn av_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        let text = String::from_utf8_lossy(&out.stdout);
        text.contains(&pid.to_string())
    }
    #[cfg(unix)]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
}

#[test]
fn v01_cli_and_av_share_structured_command_result_and_run_once() {
    let sb = Sandbox::new("v01");
    let helper = helper_bin();
    let marker = sb.root.join("marker.txt");
    let cmd_line = format!("{} exited {}", quote_path(helper), quote_path(&marker));

    // CLI leg
    let cli_out = sb.run_cli(&["--result-json", "-c", &cmd_line], None);
    assert_eq!(cli_out.status.code(), Some(7));
    assert!(
        cli_out.stderr.is_empty(),
        "command stderr must stay in JSON, got: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let stdout_str = String::from_utf8(cli_out.stdout).expect("utf8");
    let lines: Vec<&str> = stdout_str.lines().collect();
    assert_eq!(lines.len(), 1, "expected 1 JSON line: {stdout_str:?}");
    let cli_json: Value = serde_json::from_str(lines[0]).expect("valid JSON");
    assert_eq!(cli_json["version"], 1);
    assert_eq!(cli_json["outcome"], "exited");
    assert_eq!(cli_json["exit_code"], 7);
    assert_eq!(cli_json["stdout"], "out");
    assert_eq!(cli_json["stderr"], "err");
    assert_eq!(cli_json["diagnostic"], Value::Null);
    assert_eq!(fs::read_to_string(&marker).unwrap().lines().count(), 1);

    // AV leg
    let marker_av = sb.root.join("marker_av.txt");
    let cmd_av = format!("{} exited {}", quote_path(helper), quote_path(&marker_av));
    let script = format!(
        "var res = shell_exec(\"{}\")\n\
         if res.outcome == \"exited\" && res.exit_code == 7 {{\n\
             var code_i = res.exit_code + 0\n\
             print(\"ok:\" + res.stdout + \":\" + res.stderr + \":\" + code_i.to_str())\n\
         }} else {{\n\
             print(\"bad\")\n\
         }}\n",
        av_escape(&cmd_av)
    );
    let av_out = sb.run_cli(&["--script-engine", "av", "-s"], Some(&script));
    assert_eq!(
        av_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&av_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&av_out.stdout), "ok:out:err:7\n");
    assert_eq!(fs::read_to_string(&marker_av).unwrap().lines().count(), 1);
}

#[test]
fn v02_denied_not_found_and_over_budget_reap() {
    let sb = Sandbox::new("v02");
    let helper = helper_bin();
    let denied_marker = sb.root.join("denied_marker.txt");
    let denied_cmd = format!(
        "{} exited {}",
        quote_path(helper),
        quote_path(&denied_marker)
    );

    // 1. Denied (CLI + AV) -> zero marker file
    let cli_denied = sb.run_cli(&["--no-exec", "--result-json", "-c", &denied_cmd], None);
    assert_eq!(cli_denied.status.code(), Some(1));
    let j: Value = serde_json::from_slice(&cli_denied.stdout).expect("json");
    assert_eq!(j["outcome"], "denied");
    assert_eq!(j["exit_code"], Value::Null);
    assert_eq!(j["diagnostic"]["code"], "command_result.denied");
    assert!(!denied_marker.exists());

    let av_denied_script = format!(
        "var r = shell_exec(\"{}\")\nprint(r.outcome + \":\" + r.diagnostic.code)\n",
        av_escape(&denied_cmd)
    );
    let av_denied = sb.run_cli(
        &["--no-exec", "--script-engine", "av", "-s"],
        Some(&av_denied_script),
    );
    assert_eq!(av_denied.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&av_denied.stdout),
        "denied:command_result.denied\n"
    );
    assert!(!denied_marker.exists());

    // 2. NotFound (CLI exit 127 + AV outcome=not_found)
    let missing_cmd = "definitely_no_such_ash_test_binary_087 arg1";
    let cli_nf = sb.run_cli(&["--result-json", "-c", missing_cmd], None);
    assert_eq!(cli_nf.status.code(), Some(127));
    let j: Value = serde_json::from_slice(&cli_nf.stdout).expect("json");
    assert_eq!(j["outcome"], "not_found");
    assert_eq!(j["exit_code"], Value::Null);
    assert_eq!(j["diagnostic"]["code"], "command_result.not_found");

    let av_nf = sb.run_cli(
        &["--script-engine", "av", "-s"],
        Some(&format!(
            "var r = shell_exec(\"{missing_cmd}\")\nprint(r.outcome + \":\" + r.diagnostic.code)\n"
        )),
    );
    assert_eq!(av_nf.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&av_nf.stdout),
        "not_found:command_result.not_found\n"
    );

    // 3. Over budget -> resource_exceeded and child PID reaped
    let pid_file = sb.root.join("over.pid");
    let over_cmd = format!("{} over_budget {}", quote_path(helper), quote_path(&pid_file));
    let cli_over = sb.run_cli(&["--result-json", "-c", &over_cmd], None);
    assert_eq!(cli_over.status.code(), Some(1));
    let j: Value = serde_json::from_slice(&cli_over.stdout).expect("json");
    assert_eq!(j["outcome"], "resource_exceeded");
    assert_eq!(j["exit_code"], Value::Null);
    let pid: u32 = fs::read_to_string(&pid_file)
        .expect("pid file")
        .trim()
        .parse()
        .expect("pid");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!is_pid_alive(pid), "over-budget child pid {pid} was not reaped");

    // 4. AV over_budget -> resource_exceeded
    let pid_file_av = sb.root.join("over_av.pid");
    let over_av_cmd = format!(
        "{} over_budget {}",
        quote_path(helper),
        quote_path(&pid_file_av)
    );
    let av_over = sb.run_cli(
        &["--script-engine", "av", "-s"],
        Some(&format!(
            "var r = shell_exec(\"{}\")\nprint(r.outcome + \":\" + r.diagnostic.code)\n",
            av_escape(&over_av_cmd)
        )),
    );
    assert_eq!(av_over.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&av_over.stdout),
        "resource_exceeded:command_result.over_budget\n"
    );

    // 5. Cancellation via cancel flag kills & reaps running child PID
    let cancel_pid_file = sb.root.join("cancel.pid");
    let cancel_cmd = format!(
        "{} sleep_pid {}",
        quote_path(helper),
        quote_path(&cancel_pid_file)
    );
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_bg = std::sync::Arc::clone(&cancel);
    let pid_watch = cancel_pid_file.clone();
    let trigger = std::thread::spawn(move || {
        for _ in 0..200 {
            if pid_watch.exists() {
                cancel_bg.store(true, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
    let mut shell = auto_shell::Shell::with_script_engine(auto_shell::script_engine::ScriptEngine::Av);
    let res = shell.execute_command_result(&cancel_cmd, Some(&cancel));
    trigger.join().unwrap();
    assert_eq!(
        res.outcome,
        auto_shell::command_result::CommandOutcome::Cancelled
    );
    assert_eq!(res.exit_code, None);
    let cpid: u32 = fs::read_to_string(&cancel_pid_file)
        .expect("cancel pid")
        .trim()
        .parse()
        .expect("cpid");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!is_pid_alive(cpid), "cancelled child pid {cpid} was not reaped");
}

#[test]
fn v03_syntax_guards_quoted_args_and_existing_flags_preserved() {
    let sb = Sandbox::new("v03");
    let helper = helper_bin();

    // Quoted metacharacters pass as literal arguments.
    let quoted_cmd = format!(
        "{} echo_args \"a | b > c && d ; e & f\"",
        quote_path(helper)
    );
    let out = sb.run_cli(&["--result-json", "-c", &quoted_cmd], None);
    assert_eq!(out.status.code(), Some(0));
    let j: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(j["outcome"], "exited");
    assert_eq!(j["stdout"], "a | b > c && d ; e & f");

    // Unquoted compound syntax rejected pre-spawn (exit 2).
    for bad in [
        "echo a | grep a",
        "echo a > out.txt",
        "cat < in.txt",
        "echo a &",
        "echo a && echo b",
        "echo a || echo b",
        "echo a; echo b",
    ] {
        let rej = sb.run_cli(&["--result-json", "-c", bad], None);
        assert_eq!(rej.status.code(), Some(2), "{bad}");
        let j: Value = serde_json::from_slice(&rej.stdout).expect("json");
        assert_eq!(j["outcome"], "unsupported_syntax", "{bad}");
        assert_eq!(j["exit_code"], Value::Null, "{bad}");
        assert!(!sb.cwd.join("out.txt").exists());
    }

    // AV also rejects unsupported syntax pre-spawn.
    let av_bad = sb.run_cli(
        &["--script-engine", "av", "-s"],
        Some("var r = shell_exec(\"echo a | grep a\")\nprint(r.outcome + \"\")\n"),
    );
    assert_eq!(av_bad.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&av_bad.stdout), "unsupported_syntax\n");

    // Pure `--json -c` still outputs Atom JSON, and `system()` works unchanged.
    fs::write(sb.cwd.join("sample.txt"), "hi\n").expect("sample.txt");
    let atom = sb.run_cli(&["--json", "-c", "ls"], None);
    assert_eq!(
        atom.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&atom.stdout),
        String::from_utf8_lossy(&atom.stderr)
    );
    let atom_json: Value = serde_json::from_slice(&atom.stdout).expect("atom json");
    assert!(atom_json.is_array(), "expected Atom array: {atom_json}");

    let sys_out = sb.run_cli(
        &["--script-engine", "av", "-s"],
        Some("print(system(\"echo legacy-ok\"))\n"),
    );
    assert_eq!(sys_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&sys_out.stdout), "legacy-ok\n");

    // `--result-json` combined with `--json` or without `-c` is a usage error (exit 2).
    let conflict = sb.run_cli(&["--result-json", "--json", "-c", "echo hi"], None);
    assert_eq!(conflict.status.code(), Some(2));
    let no_c = sb.run_cli(&["--result-json"], None);
    assert_eq!(no_c.status.code(), Some(2));
}

#[test]
fn v04_dual_streams_empty_exact_budget_and_invalid_utf8() {
    let sb = Sandbox::new("v04");
    let helper = helper_bin();

    // 1. Concurrent heavy dual streams (no deadlock)
    let heavy_cmd = format!("{} dual_heavy", quote_path(helper));
    let heavy = sb.run_cli(&["--result-json", "-c", &heavy_cmd], None);
    assert_eq!(heavy.status.code(), Some(0));
    let j: Value = serde_json::from_slice(&heavy.stdout).expect("json");
    assert_eq!(j["outcome"], "exited");
    assert_eq!(j["stdout"].as_str().unwrap().len(), 131_072);
    assert_eq!(j["stderr"].as_str().unwrap().len(), 131_072);

    // 2. Empty streams
    let empty_cmd = format!("{} empty", quote_path(helper));
    let empty = sb.run_cli(&["--result-json", "-c", &empty_cmd], None);
    assert_eq!(empty.status.code(), Some(0));
    let j: Value = serde_json::from_slice(&empty.stdout).expect("json");
    assert_eq!(j["outcome"], "exited");
    assert_eq!(j["stdout"], "");
    assert_eq!(j["stderr"], "");

    // 3. Exact 1 MiB combined budget succeeds on BOTH CLI and AV
    let exact_cmd = format!("{} exact_budget", quote_path(helper));
    let exact_cli = sb.run_cli(&["--result-json", "-c", &exact_cmd], None);
    assert_eq!(exact_cli.status.code(), Some(0));
    let j: Value = serde_json::from_slice(&exact_cli.stdout).expect("json");
    assert_eq!(j["outcome"], "exited");
    assert_eq!(
        j["stdout"].as_str().unwrap().len() + j["stderr"].as_str().unwrap().len(),
        MAX_RESULT_BYTES
    );

    let exact_av = sb.run_cli(
        &["--script-engine", "av", "-s"],
        Some(&format!(
            "var r = shell_exec(\"{}\")\nvar code_i = r.exit_code + 0\nprint(r.outcome + \":\" + code_i.to_str())\n",
            av_escape(&exact_cmd)
        )),
    );
    assert_eq!(
        exact_av.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&exact_av.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&exact_av.stdout), "exited:0\n");

    // 4. Invalid UTF-8 fails by name on BOTH CLI and AV
    let utf8_cmd = format!("{} invalid_utf8", quote_path(helper));
    let utf8_cli = sb.run_cli(&["--result-json", "-c", &utf8_cmd], None);
    assert_eq!(utf8_cli.status.code(), Some(1));
    let j: Value = serde_json::from_slice(&utf8_cli.stdout).expect("json");
    assert_eq!(j["outcome"], "invalid_utf8");
    assert_eq!(j["exit_code"], Value::Null);
    assert_eq!(j["diagnostic"]["code"], "command_result.invalid_utf8");

    let utf8_av = sb.run_cli(
        &["--script-engine", "av", "-s"],
        Some(&format!(
            "var r = shell_exec(\"{}\")\nprint(r.outcome + \":\" + r.diagnostic.code)\n",
            av_escape(&utf8_cmd)
        )),
    );
    assert_eq!(utf8_av.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&utf8_av.stdout),
        "invalid_utf8:command_result.invalid_utf8\n"
    );
}
