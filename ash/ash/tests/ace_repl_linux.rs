#![cfg(target_os = "linux")]
//! PLAN-086 T-02: Linux PTY verification for explicit `--script-engine av`.
//!
//! Exercises the real installed `ash` binary (`ASH_TEST_BIN`, falling back to
//! `CARGO_BIN_EXE_ash`) from outside the source tree over a real Linux PTY:
//! - V-01: file & stdin scripts output `42`; interactive `source`, prompt, F2,
//!   and Ctrl+O share one AV session; `ASH_AUTOVM_TRACE` has zero events.
//! - V-02: Ctrl+C cancels a running child process, reaps its PID, prevents
//!   post-cancel side effects, preserves prior bindings, and `--read-only`
//!   refuses writes with zero side effects and zero AutoVM dispatches.
//! - V-03: same installed binary with `--script-engine autovm` refuses by
//!   name (`ash.engine/autovm-retired`) with zero `ASH_AUTOVM_TRACE` events.

use std::ffi::{CStr, CString};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const O_RDWR: i32 = 2;
const O_NOCTTY: i32 = 0o400;
const TIOCSCTTY: u64 = 0x540E;
const TIOCSWINSZ: u64 = 0x5414;
const ESRCH: i32 = 3;

#[repr(C)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

extern "C" {
    fn posix_openpt(flags: i32) -> i32;
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname_r(fd: i32, buf: *mut u8, buflen: usize) -> i32;
    fn open(path: *const i8, oflag: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn setsid() -> i32;
    fn dup2(oldfd: i32, newfd: i32) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

fn ash_bin() -> PathBuf {
    std::env::var_os("ASH_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ash")))
}

struct Scratch {
    root: PathBuf,
    cwd: PathBuf,
    home: PathBuf,
    engine_trace: PathBuf,
    autovm_trace: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "ash-linux-pty-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let cwd = root.join("cwd");
        let home = root.join("home");
        fs::create_dir_all(&cwd).expect("cwd");
        fs::create_dir_all(&home).expect("home");
        Self {
            engine_trace: root.join("engine-trace.log"),
            autovm_trace: root.join("autovm-trace.log"),
            root,
            cwd,
            home,
        }
    }

    fn engine_trace_lines(&self) -> Vec<String> {
        fs::read_to_string(&self.engine_trace)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn autovm_trace_lines(&self) -> Vec<String> {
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

struct PtySession {
    master: fs::File,
    child: Child,
    transcript: Arc<Mutex<String>>,
    _reader: thread::JoinHandle<()>,
}

impl PtySession {
    fn spawn(bin: &Path, args: &[&str], scratch: &Scratch) -> Self {
        let master_raw = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
        assert!(master_raw >= 0, "posix_openpt failed");
        let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };
        assert_eq!(unsafe { grantpt(master_fd.as_raw_fd()) }, 0, "grantpt");
        assert_eq!(unsafe { unlockpt(master_fd.as_raw_fd()) }, 0, "unlockpt");
        let ws = Winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe { ioctl(master_fd.as_raw_fd(), TIOCSWINSZ, &ws) };

        let mut name_buf = [0u8; 256];
        assert_eq!(
            unsafe { ptsname_r(master_fd.as_raw_fd(), name_buf.as_mut_ptr(), name_buf.len()) },
            0,
            "ptsname_r"
        );
        let slave_cstr = unsafe { CStr::from_ptr(name_buf.as_ptr() as *const i8) };
        let slave_path = CString::new(slave_cstr.to_bytes()).expect("slave path");

        let mut cmd = Command::new(bin);
        cmd.args(args)
            .current_dir(&scratch.cwd)
            .env("HOME", &scratch.home)
            .env("ASH_HOME", &scratch.home)
            .env("ASH_ENGINE_TRACE", &scratch.engine_trace)
            .env("ASH_AUTOVM_TRACE", &scratch.autovm_trace)
            .env("TERM", "xterm-256color")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        unsafe {
            cmd.pre_exec(move || {
                if setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let slave_fd = open(slave_path.as_ptr(), O_RDWR);
                if slave_fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let _ = ioctl(slave_fd, TIOCSCTTY, 0);
                dup2(slave_fd, 0);
                dup2(slave_fd, 1);
                dup2(slave_fd, 2);
                if slave_fd > 2 {
                    close(slave_fd);
                }
                Ok(())
            });
        }

        let child = cmd.spawn().expect("spawn ash on PTY");
        let mut reader_file = unsafe { fs::File::from_raw_fd(master_fd.as_raw_fd()) };
        let mut dsr_reply = reader_file.try_clone().expect("clone master dsr");
        let writer_file = reader_file.try_clone().expect("clone master");
        std::mem::forget(master_fd);

        let transcript = Arc::new(Mutex::new(String::new()));
        let transcript_bg = Arc::clone(&transcript);
        let reader = thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader_file.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let raw = &buf[..n];
                        // Answer ANSI cursor-position queries (DSR: ESC [ 6 n)
                        // so reedline/crossterm don't time out waiting for CPR.
                        let dsr_count = raw.windows(4).filter(|w| *w == b"\x1b[6n").count();
                        for _ in 0..dsr_count {
                            let _ = dsr_reply.write_all(b"\x1b[1;1R");
                            let _ = dsr_reply.flush();
                        }
                        let chunk = String::from_utf8_lossy(raw);
                        let stripped = strip_ansi(&chunk);
                        if let Ok(mut guard) = transcript_bg.lock() {
                            guard.push_str(&stripped);
                        }
                    }
                }
            }
        });

        Self {
            master: writer_file,
            child,
            transcript,
            _reader: reader,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).expect("write PTY");
        self.master.flush().expect("flush PTY");
    }

    fn send_line(&mut self, line: &str) {
        self.send(line.as_bytes());
        self.send(b"\r");
    }

    fn screen(&self) -> String {
        self.transcript.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn wait_for(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.screen().contains(needle) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        false
    }

    fn wait_for_after(&self, offset: usize, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let s = self.screen();
            if s.len() >= offset && s[offset..].contains(needle) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        false
    }

    fn wait_exit(mut self, timeout: Duration) -> i32 {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status.code().unwrap_or(-1);
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        panic!("ash did not exit within {timeout:?}; screen:\n{}", self.screen());
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    let _ = chars.next();
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

#[test]
fn v01_linux_installed_cli_and_pty_share_one_av_session() {
    let bin = ash_bin();

    // 1. File & stdin both output `42` with zero AutoVM events.
    let cli_scratch = Scratch::new("v01-cli");
    let script = cli_scratch.root.join("answer.at");
    fs::write(&script, "var n = 40\nprint((n + 2).to_str())\n").expect("write script");

    let file_out = Command::new(&bin)
        .args(["--script-engine", "av", script.to_str().unwrap()])
        .current_dir(&cli_scratch.cwd)
        .env("HOME", &cli_scratch.home)
        .env("ASH_HOME", &cli_scratch.home)
        .env("ASH_ENGINE_TRACE", &cli_scratch.engine_trace)
        .env("ASH_AUTOVM_TRACE", &cli_scratch.autovm_trace)
        .output()
        .expect("run file script");
    assert_eq!(file_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&file_out.stdout), "42\n");

    let mut child = Command::new(&bin)
        .args(["--script-engine", "av", "-s"])
        .current_dir(&cli_scratch.cwd)
        .env("HOME", &cli_scratch.home)
        .env("ASH_HOME", &cli_scratch.home)
        .env("ASH_ENGINE_TRACE", &cli_scratch.engine_trace)
        .env("ASH_AUTOVM_TRACE", &cli_scratch.autovm_trace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stdin script");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"var n = 40\nprint((n + 2).to_str())\n")
        .expect("write stdin");
    let stdin_out = child.wait_with_output().expect("wait stdin");
    assert_eq!(stdin_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&stdin_out.stdout), "42\n");
    assert!(
        cli_scratch.autovm_trace_lines().is_empty(),
        "AutoVM trace must be empty: {:?}",
        cli_scratch.autovm_trace_lines()
    );
    assert_eq!(
        cli_scratch.engine_trace_lines(),
        vec![
            "engine=av entry=file outcome=ok",
            "engine=av entry=stdin outcome=ok",
        ]
    );

    // 2. Interactive PTY: `source` -> prompt -> F2 -> Ctrl+O -> exit.
    let pty_scratch = Scratch::new("v01-pty");
    let lib = pty_scratch.cwd.join("lib.at");
    fs::write(
        &lib,
        "var v = 40\nfn add_two(x int) int {\n    return x + 2\n}\n",
    )
    .expect("write lib.at");

    let mut pty = PtySession::spawn(&bin, &["--script-engine", "av"], &pty_scratch);
    assert!(
        pty.wait_for(concat!("AutoShell v", env!("CARGO_PKG_VERSION")), Duration::from_secs(10)),
        "banner missing:\n{}",
        pty.screen()
    );
    thread::sleep(Duration::from_millis(200));

    let off = pty.screen().len();
    pty.send_line("source lib.at");
    thread::sleep(Duration::from_millis(300));

    pty.send_line("print(\"p:\" + add_two(v).to_str())");
    assert!(
        pty.wait_for_after(off, "p:42", Duration::from_secs(10)),
        "prompt did not see p:42:\n{}",
        pty.screen()
    );

    // F2 opens AutoScript modal; type script, submit via CSI u Ctrl+Enter (\x1b[13;5u).
    let off = pty.screen().len();
    pty.send(b"\x1bOQ");
    assert!(
        pty.wait_for_after(off, "AutoScript", Duration::from_secs(5)),
        "F2 editor did not open:\n{}",
        pty.screen()
    );
    pty.send(b"v = 41\rprint(\"f2:\" + v.to_str())");
    thread::sleep(Duration::from_millis(100));
    pty.send(b"\x1b[13;5u");
    assert!(
        pty.wait_for_after(off, "f2:41", Duration::from_secs(10)),
        "F2 editor did not output f2:41:\n{}",
        pty.screen()
    );

    // Ctrl+O (\x0f) opens one-shot editor; submit via CSI u Ctrl+Enter.
    let off = pty.screen().len();
    pty.send(b"\x0f");
    thread::sleep(Duration::from_millis(300));
    pty.send(b"print(\"co:\" + add_two(v).to_str())");
    thread::sleep(Duration::from_millis(100));
    pty.send(b"\x1b[13;5u");
    assert!(
        pty.wait_for_after(off, "co:43", Duration::from_secs(10)),
        "Ctrl+O editor did not output co:43:\n{}",
        pty.screen()
    );

    pty.send_line("exit");
    let code = pty.wait_exit(Duration::from_secs(5));
    assert_eq!(code, 0);
    assert!(
        pty_scratch.autovm_trace_lines().is_empty(),
        "AutoVM trace must be empty: {:?}",
        pty_scratch.autovm_trace_lines()
    );
    let av_count = pty_scratch
        .engine_trace_lines()
        .iter()
        .filter(|l| l.starts_with("engine=av "))
        .count();
    assert!(av_count >= 3, "expected >=3 AV dispatches, got {av_count}");
}

#[test]
fn v02_linux_pty_cancel_reaps_child_and_readonly_denies() {
    let bin = ash_bin();
    let scratch = Scratch::new("v02-pty");
    let mut pty = PtySession::spawn(&bin, &["--script-engine", "av"], &scratch);
    assert!(
        pty.wait_for(concat!("AutoShell v", env!("CARGO_PKG_VERSION")), Duration::from_secs(10)),
        "banner missing:\n{}",
        pty.screen()
    );
    assert!(
        pty.wait_for("> auto", Duration::from_secs(10)),
        "prompt missing:\n{}",
        pty.screen()
    );
    thread::sleep(Duration::from_millis(200));

    let off = pty.screen().len();
    pty.send(b"\x1bOQ");
    assert!(
        pty.wait_for_after(off, "AutoScript", Duration::from_secs(5)),
        "F2 editor did not open for setup:\n{}",
        pty.screen()
    );
    pty.send(b"var keep = \"alive\"\rprint(\"k:\" + keep)");
    thread::sleep(Duration::from_millis(100));
    pty.send(b"\x1b[13;5u");
    assert!(
        pty.wait_for_after(off, "k:alive", Duration::from_secs(10)),
        "keep binding failed:\n{}",
        pty.screen()
    );

    // Launch a controlled child via F2 editor, wait for child.pid, then Ctrl+C.
    let off = pty.screen().len();
    pty.send(b"\x1bOQ");
    assert!(
        pty.wait_for_after(off, "AutoScript", Duration::from_secs(5)),
        "F2 editor did not open:\n{}",
        pty.screen()
    );
    pty.send(b"system(\"python3 -c \\\"import os,time; open('child.pid','w').write(str(os.getpid())); time.sleep(60)\\\"\")\rprint(\"after-cancel\")\rsystem(\"touch post_cancel.txt\")");
    thread::sleep(Duration::from_millis(100));
    pty.send(b"\x1b[13;5u");

    let pid_file = scratch.cwd.join("child.pid");
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid: i32 = loop {
        if let Ok(text) = fs::read_to_string(&pid_file) {
            if let Ok(p) = text.trim().parse::<i32>() {
                break p;
            }
        }
        assert!(
            Instant::now() < deadline,
            "child.pid never appeared; screen:\n{}",
            pty.screen()
        );
        thread::sleep(Duration::from_millis(25));
    };

    // Send Ctrl+C (ETX 0x03) to PTY.
    pty.send(b"\x03");
    assert!(
        pty.wait_for_after(off, "已取消", Duration::from_secs(10)),
        "cancel banner missing:\n{}",
        pty.screen()
    );

    // Wait briefly for kernel reap and verify PID is gone & post_cancel.txt absent.
    let reap_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let rc = unsafe { kill(pid, 0) };
        if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH) {
            break;
        }
        assert!(Instant::now() < reap_deadline, "child pid {pid} still alive after Ctrl+C");
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !scratch.cwd.join("post_cancel.txt").exists(),
        "post-cancel statement must not execute"
    );

    let off = pty.screen().len();
    pty.send_line("print(\"still:\" + keep)");
    assert!(
        pty.wait_for_after(off, "still:alive", Duration::from_secs(10)),
        "prior binding lost after cancel:\n{}",
        pty.screen()
    );

    pty.send_line("exit");
    assert_eq!(pty.wait_exit(Duration::from_secs(5)), 0);

    // Policy refusal: --read-only denies write with zero side effects and zero AutoVM dispatches.
    let ro_scratch = Scratch::new("v02-ro");
    let mut ro = Command::new(&bin)
        .args(["--read-only", "--script-engine", "av", "-s"])
        .current_dir(&ro_scratch.cwd)
        .env("HOME", &ro_scratch.home)
        .env("ASH_HOME", &ro_scratch.home)
        .env("ASH_ENGINE_TRACE", &ro_scratch.engine_trace)
        .env("ASH_AUTOVM_TRACE", &ro_scratch.autovm_trace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn readonly");
    ro.stdin
        .take()
        .unwrap()
        .write_all(b"system(\"echo x > denied.txt\")\n")
        .expect("write ro stdin");
    let ro_out = ro.wait_with_output().expect("wait ro");
    assert_eq!(ro_out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&ro_out.stderr).contains("shell.denied"),
        "stderr: {}",
        String::from_utf8_lossy(&ro_out.stderr)
    );
    assert!(!ro_scratch.cwd.join("denied.txt").exists());
    assert!(ro_scratch.autovm_trace_lines().is_empty());
}

#[test]
fn v03_linux_autovm_positive_control_observes_all_hooks() {
    let bin = ash_bin();
    let scratch = Scratch::new("v03-autovm");
    let mut child = Command::new(&bin)
        .args(["--script-engine", "autovm", "-s"])
        .current_dir(&scratch.cwd)
        .env("HOME", &scratch.home)
        .env("ASH_HOME", &scratch.home)
        .env("ASH_ENGINE_TRACE", &scratch.engine_trace)
        .env("ASH_AUTOVM_TRACE", &scratch.autovm_trace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn autovm");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"print(system(\"echo ok\"))\n")
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait autovm");
    assert_ne!(out.status.code(), Some(0), "explicit autovm must be retired");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ash.engine/autovm-retired"),
        "expected ash.engine/autovm-retired, got: {stderr}"
    );
    assert!(
        scratch.autovm_trace_lines().is_empty(),
        "retired autovm must emit zero trace events: {:?}",
        scratch.autovm_trace_lines()
    );
}
