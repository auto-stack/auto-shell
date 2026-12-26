use miette::{miette, IntoDiagnostic, Result};
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use crate::cmd::encoding::{decode_external_bytes, DecodedLines};
use crate::pipeline::ExternalStream;

/// Quote a single argument for PowerShell `-Command` using single quotes,
/// doubling any embedded `'` so `$var`, `$(...)`, backticks, `;`, `|`, `&`
/// are never interpreted.
pub fn quote_powershell_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for c in arg.chars() {
        // PowerShell treats ASCII ' and Unicode curly single quotes U+2018..U+201B
        // identically as single-quoted string terminators.
        match c {
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                out.push(c);
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Build a safe PowerShell `-Command` string from `cmd_name` and `args`.
pub fn build_powershell_command(cmd_name: &str, args: &[String]) -> String {
    let safe_head = cmd_name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && cmd_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    let mut cmd = if safe_head {
        cmd_name.to_string()
    } else {
        format!("& {}", quote_powershell_arg(cmd_name))
    };
    for arg in args {
        cmd.push(' ');
        cmd.push_str(&quote_powershell_arg(arg));
    }
    cmd
}

/// Quote a single argument for POSIX `/bin/sh -c` using single quotes.
pub fn quote_posix_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for c in arg.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Build a safe POSIX `sh -c` command string from `cmd_name` and `args`.
pub fn build_posix_command(cmd_name: &str, args: &[String]) -> String {
    let safe_head = !cmd_name.is_empty()
        && cmd_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'));
    let mut cmd = if safe_head {
        cmd_name.to_string()
    } else {
        quote_posix_arg(cmd_name)
    };
    for arg in args {
        cmd.push(' ');
        cmd.push_str(&quote_posix_arg(arg));
    }
    cmd
}

/// Ordered per-invocation environment mutation (`--env KEY=VAL` / `--unset KEY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvOp {
    Set(String, String),
    Unset(String),
}

/// Session-scoped environment deltas injected into child processes (PLAN-092 T-01).
#[derive(Debug, Clone, Default)]
pub struct ProcessEnv {
    pub set: Vec<(String, String)>,
    pub remove: Vec<String>,
}

impl ProcessEnv {
    #[inline]
    fn key_matches(a: &str, b: &str) -> bool {
        #[cfg(windows)]
        {
            a.eq_ignore_ascii_case(b)
        }
        #[cfg(not(windows))]
        {
            a == b
        }
    }

    /// Set a variable in this delta, clearing any prior removal or setting of the same key.
    pub fn set_var(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        self.remove.retain(|k| !Self::key_matches(k, &key));
        self.set.retain(|(k, _)| !Self::key_matches(k, &key));
        self.set.push((key, value));
    }

    /// Unset a variable in this delta, clearing any prior setting so `apply_to` cannot resurrect it.
    pub fn unset_var(&mut self, key: impl Into<String>) {
        let key = key.into();
        self.set.retain(|(k, _)| !Self::key_matches(k, &key));
        if !self.remove.iter().any(|k| Self::key_matches(k, &key)) {
            self.remove.push(key);
        }
    }

    /// Apply an ordered slice of [`EnvOp`]s using last-write-wins semantics.
    pub fn apply_ops(&mut self, ops: &[EnvOp]) {
        for op in ops {
            match op {
                EnvOp::Set(k, v) => self.set_var(k.clone(), v.clone()),
                EnvOp::Unset(k) => self.unset_var(k.clone()),
            }
        }
    }

    pub fn apply_to(&self, cmd: &mut Command) {
        for key in &self.remove {
            cmd.env_remove(key);
        }
        for (k, v) in &self.set {
            cmd.env(k, v);
        }
    }
}

/// Outcome of resolving a Windows executable against session `PATH` + `PATHEXT`.
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedWinCmd {
    /// Executable runnable directly via `Command::new(path)` (`.exe`, `.com`, `.cmd`, `.bat`, ...).
    Direct(std::path::PathBuf),
    /// PowerShell script (`.ps1`) runnable via `pwsh`/`powershell -NoProfile -File`.
    PowerShellScript(std::path::PathBuf),
}

/// Read an environment variable with `ProcessEnv` overrides applied over the
/// current process environment. On Windows, variable names match case-insensitively.
#[cfg(windows)]
fn effective_env_os(env: &ProcessEnv, key: &str) -> Option<std::ffi::OsString> {
    let mut removed = false;
    let mut set_val: Option<&str> = None;
    for r in &env.remove {
        if r.eq_ignore_ascii_case(key) {
            removed = true;
            set_val = None;
        }
    }
    for (k, v) in &env.set {
        if k.eq_ignore_ascii_case(key) {
            removed = false;
            set_val = Some(v.as_str());
        }
    }
    if let Some(v) = set_val {
        return Some(std::ffi::OsString::from(v));
    }
    if removed {
        return None;
    }
    std::env::var_os(key)
}

#[cfg(windows)]
fn classify_windows_cmd(path: std::path::PathBuf) -> ResolvedWinCmd {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ps1"))
    {
        ResolvedWinCmd::PowerShellScript(path)
    } else {
        ResolvedWinCmd::Direct(path)
    }
}

#[cfg(windows)]
fn windows_pathext(env: &ProcessEnv) -> Vec<String> {
    const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC;.PS1";
    let raw = effective_env_os(env, "PATHEXT")
        .and_then(|s| s.into_string().ok())
        .unwrap_or_else(|| DEFAULT_PATHEXT.to_string());
    let mut exts: Vec<String> = raw
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with('.') {
                s.to_string()
            } else {
                format!(".{s}")
            }
        })
        .collect();
    if exts.is_empty() {
        exts = DEFAULT_PATHEXT.split(';').map(str::to_string).collect();
    }
    if !exts.iter().any(|e| e.eq_ignore_ascii_case(".PS1")) {
        exts.push(".PS1".to_string());
    }
    exts
}

#[cfg(windows)]
fn append_ext_to_path(base: &Path, ext: &str) -> std::path::PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(ext);
    std::path::PathBuf::from(os)
}

/// Resolve a command name on Windows against `current_dir`, effective session `PATH`,
/// and `PATHEXT` (avoiding the slow PowerShell 5.1 fallback for `.cmd`/`.bat`/`.ps1`
/// and ensuring session `PATH` additions are honored by `CreateProcessW`).
#[cfg(windows)]
pub fn resolve_windows_executable(
    cmd_name: &str,
    current_dir: &Path,
    env: &ProcessEnv,
) -> Option<ResolvedWinCmd> {
    if cmd_name.is_empty() {
        return None;
    }
    let pathext = windows_pathext(env);
    let has_drive_prefix = cmd_name.len() >= 2
        && cmd_name.as_bytes()[0].is_ascii_alphabetic()
        && cmd_name.as_bytes()[1] == b':';
    let has_sep = cmd_name.contains('/') || cmd_name.contains('\\') || has_drive_prefix;

    if has_sep {
        let base = if Path::new(cmd_name).is_absolute() {
            std::path::PathBuf::from(cmd_name)
        } else {
            current_dir.join(cmd_name)
        };
        if base.is_file() {
            return Some(classify_windows_cmd(base));
        }
        for ext in &pathext {
            let candidate = append_ext_to_path(&base, ext);
            if candidate.is_file() {
                return Some(classify_windows_cmd(candidate));
            }
        }
        return None;
    }

    let effective_path = effective_env_os(env, "PATH")?;
    let has_ext = Path::new(cmd_name).extension().is_some();
    for dir in std::env::split_paths(&effective_path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if has_ext {
            let candidate = dir.join(cmd_name);
            if candidate.is_file() {
                return Some(classify_windows_cmd(candidate));
            }
        }
        let base = dir.join(cmd_name);
        for ext in &pathext {
            let candidate = append_ext_to_path(&base, ext);
            if candidate.is_file() {
                return Some(classify_windows_cmd(candidate));
            }
        }
    }
    None
}

/// Prefer `pwsh` (PowerShell 7+) over Windows PowerShell 5.1 when running `.ps1` scripts.
#[cfg(windows)]
fn find_powershell_host(env: &ProcessEnv) -> std::ffi::OsString {
    if let Some(effective_path) = effective_env_os(env, "PATH") {
        for dir in std::env::split_paths(&effective_path) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join("pwsh.exe");
            if candidate.is_file() {
                return candidate.into_os_string();
            }
        }
    }
    std::ffi::OsString::from("powershell")
}

/// Build a `std::process::Command` with session `PATH`/`PATHEXT` resolution on Windows,
/// working directory, and `ProcessEnv` applied.
pub fn build_direct_command(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    env: &ProcessEnv,
) -> Command {
    #[cfg(windows)]
    let mut cmd = match resolve_windows_executable(cmd_name, current_dir, env) {
        Some(ResolvedWinCmd::Direct(path)) => {
            let mut c = Command::new(path);
            c.args(args);
            c
        }
        Some(ResolvedWinCmd::PowerShellScript(path)) => {
            let mut c = Command::new(find_powershell_host(env));
            c.args(["-NoProfile", "-File"]).arg(path).args(args);
            c
        }
        None => {
            let mut c = Command::new(cmd_name);
            c.args(args);
            c
        }
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new(cmd_name);
        c.args(args);
        c
    };
    cmd.current_dir(current_dir);
    env.apply_to(&mut cmd);
    cmd
}

#[cfg(unix)]
fn set_new_process_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    extern "C" {
        fn setpgid(pid: i32, pgid: i32) -> i32;
    }
    unsafe {
        cmd.pre_exec(|| {
            setpgid(0, 0);
            Ok(())
        });
    }
}

/// A process that could not be started: the program, or the path to it, does
/// not exist. The io error's text is kept as it was, so nothing visible
/// changes; the type is what lets a caller tell this from a program that ran
/// and failed (PLAN-084: on the `av` candidate only the former is a host
/// failure).
#[derive(Debug)]
pub struct ProgramNotFound(pub std::io::Error);

impl std::fmt::Display for ProgramNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for ProgramNotFound {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl miette::Diagnostic for ProgramNotFound {}

/// The diagnostic for a process that could not be started.
pub fn not_started(error: std::io::Error) -> miette::Report {
    if error.kind() == std::io::ErrorKind::NotFound {
        miette::Report::new(ProgramNotFound(error))
    } else {
        miette::IntoDiagnostic::into_diagnostic(Err::<(), _>(error)).expect_err("an error")
    }
}

/// Plan 074 E2: execute a single external command with stdout AND stderr
/// piped, streaming each output line to `tx` as it arrives (arrival-order
/// interleaving of both streams, like terminal inheritance looks). The
/// frontend renders a live tail preview from this channel and prints the
/// frozen output after completion.
///
/// Semantics mirror [`execute_external`]'s inherit path + the capture path's
/// return contract: success → `Some(trimmed combined output)` (`None` when
/// empty), failure → `Err("Command failed: {stderr}")` so the caller's
/// exit-code extraction chain stays unchanged. Direct spawn failure falls
/// back to the platform shell chain (un-tailed — same behavior as the normal
/// path, rare for real executables).
pub fn execute_external_tailed(
    input: &str,
    current_dir: &Path,
    tx: &std::sync::mpsc::Sender<String>,
) -> Result<Option<String>> {
    execute_external_tailed_with_env(input, current_dir, tx, &ProcessEnv::default())
}

pub fn execute_external_tailed_with_env(
    input: &str,
    current_dir: &Path,
    tx: &std::sync::mpsc::Sender<String>,
    env: &ProcessEnv,
) -> Result<Option<String>> {
    let parts = parse_command(input);
    if parts.is_empty() {
        return Ok(None);
    }
    let cmd_name = &parts[0];
    let args = &parts[1..];

    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    restore_sigint_in_child(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => {
            // Direct spawn failed (shell builtin, not on PATH, …) — run the
            // platform fallback chain un-tailed, exactly like the normal path.
            #[cfg(windows)]
            {
                if let Ok(ps_result) =
                    try_execute_powershell(cmd_name, args, current_dir, false, env)
                {
                    return Ok(ps_result);
                }
            }
            #[cfg(unix)]
            {
                for shell in &["sh", "bash", "zsh"] {
                    if let Ok(shell_result) =
                        try_execute_with_shell(cmd_name, args, current_dir, shell, false, env)
                    {
                        return Ok(shell_result);
                    }
                }
            }
            return Err(miette!("command not found: {}", cmd_name));
        }
    };

    // Two reader threads → one channel: lines interleave in arrival order.
    let read_pipe = |rd: Option<Box<dyn Read + Send>>, tx: std::sync::mpsc::Sender<String>| {
        std::thread::spawn(move || {
            let mut collected = String::new();
            if let Some(rd) = rd {
                for line in DecodedLines::new(BufReader::new(rd)).map_while(Result::ok) {
                    let _ = tx.send(line.clone());
                    collected.push_str(&line);
                    collected.push('\n');
                }
            }
            collected
        })
    };
    let stdout_handle = read_pipe(
        child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        tx.clone(),
    );
    let stderr_handle = read_pipe(
        child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        tx.clone(),
    );

    let status = child.wait().into_diagnostic()?;
    let stdout_text = stdout_handle.join().unwrap_or_default();
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if status.success() {
        let combined = format!("{stdout_text}{stderr_text}");
        let trimmed = combined.trim();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            Ok(Some(trimmed.to_string()))
        }
    } else {
        Err(miette!("Command failed: {}", stderr_text.trim()))
    }
}

/// Execute an external command with platform-specific fallbacks.
///
/// When `capture_output` is false (default), the child process inherits
/// the terminal's stdin/stdout/stderr for real-time output — suitable for
/// standalone commands like `cargo build`.
///
/// When `capture_output` is true, stdout is captured and returned as a
/// string — suitable for pipeline usage where output feeds into the next
/// command.
///
/// On Windows: Tries command directly → PowerShell → CMD
/// On Unix: Tries command directly → sh (or bash/zsh if available)
pub fn execute_external(input: &str, current_dir: &Path, capture_output: bool) -> Result<Option<String>> {
    execute_external_if_with_env(input, current_dir, capture_output, &ProcessEnv::default(), &|_| true)
}

pub fn execute_external_with_env(
    input: &str,
    current_dir: &Path,
    capture_output: bool,
    env: &ProcessEnv,
) -> Result<Option<String>> {
    execute_external_if_with_env(input, current_dir, capture_output, env, &|_| true)
}

pub fn execute_external_if(
    input: &str,
    current_dir: &Path,
    capture_output: bool,
    retry: &dyn Fn(&miette::Report) -> bool,
) -> Result<Option<String>> {
    execute_external_if_with_env(input, current_dir, capture_output, &ProcessEnv::default(), retry)
}

pub fn execute_external_if_with_env(
    input: &str,
    current_dir: &Path,
    capture_output: bool,
    env: &ProcessEnv,
    retry: &dyn Fn(&miette::Report) -> bool,
) -> Result<Option<String>> {
    // Parse command and arguments
    let parts = parse_command(input);

    if parts.is_empty() {
        return Ok(None);
    }

    let cmd_name = &parts[0];
    let args = &parts[1..];

    // Try to execute the command directly first
    let direct_result = try_execute_command(cmd_name, args, current_dir, capture_output, env);

    // If direct execution failed, try platform-specific fallbacks
    if direct_result.as_ref().is_err_and(retry) {
        #[cfg(windows)]
        {
            // Windows: Try PowerShell, then CMD
            if let Ok(ps_result) =
                try_execute_powershell(cmd_name, args, current_dir, capture_output, env)
            {
                return Ok(ps_result);
            }
            // Note: We could try CMD here, but most things that work in CMD also work in PowerShell
        }

        #[cfg(unix)]
        {
            // Unix: Try sh, then bash, then zsh
            for shell in &["sh", "bash", "zsh"] {
                if let Ok(shell_result) =
                    try_execute_with_shell(cmd_name, args, current_dir, shell, capture_output, env)
                {
                    return Ok(shell_result);
                }
            }
        }
    }

    direct_result
}

/// Spawn an external command and return a streaming ExternalStream.
///
/// Unlike `execute_external`, this spawns the process with piped stdout
/// and returns an `ExternalStream` that can be read incrementally.
/// This is the streaming equivalent of `capture_output = true`.
///
/// Stderr is inherited (goes to terminal) so the user can see error
/// messages in real time.
pub fn spawn_external_stream(input: &str, current_dir: &Path) -> Result<ExternalStream> {
    spawn_external_stream_impl(input, current_dir, None, &ProcessEnv::default())
}

/// Spawn an external command with stdin data, returning a streaming ExternalStream.
///
/// Like `spawn_external_stream`, but pipes the given `stdin_data` to the
/// child process's stdin before returning. The write happens in a background
/// thread so the main thread can immediately start reading stdout.
pub fn spawn_external_stream_with_input(
    input: &str,
    current_dir: &Path,
    stdin_data: &str,
) -> Result<ExternalStream> {
    spawn_external_stream_impl(input, current_dir, Some(stdin_data), &ProcessEnv::default())
}

/// Spawn an external command with its stdin connected directly to a previous
/// command's stdout pipe (true OS-level pipe chaining).
///
/// This avoids buffering intermediate data in memory: the kernel handles
/// the data flow between processes. Used for `external A | external B` chains.
///
/// Returns a streaming `ExternalStream` for the new process's stdout.
pub fn spawn_external_chained(
    input: &str,
    current_dir: &Path,
    stdin_source: ChildStdout,
) -> Result<ExternalStream> {
    spawn_external_chained_with_env(input, current_dir, stdin_source, &ProcessEnv::default())
}

pub fn spawn_external_chained_with_env(
    input: &str,
    current_dir: &Path,
    stdin_source: ChildStdout,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let parts = parse_command(input);

    if parts.is_empty() {
        return Err(miette!("empty command"));
    }

    let cmd_name = &parts[0];
    let args = &parts[1..];

    // Direct spawn — chain only works with direct executables on PATH.
    // If the command isn't found, the error propagates (no string fallback).
    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdin(Stdio::from(stdin_source)) // OS pipe: prev stdout → this stdin
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());

    restore_sigint_in_child(&mut cmd);
    let child = cmd.spawn().map_err(not_started)?;
    Ok(ExternalStream::new(child))
}

/// Spawn an external command in the background (for `cmd &` syntax).
pub fn spawn_external_background(input: &str, current_dir: &Path) -> Result<Child> {
    spawn_external_background_with_env(input, current_dir, &ProcessEnv::default())
}

pub fn spawn_external_background_with_env(
    input: &str,
    current_dir: &Path,
    env: &ProcessEnv,
) -> Result<Child> {
    let parts = parse_command(input);

    if parts.is_empty() {
        return Err(miette!("empty command"));
    }

    let cmd_name = &parts[0];
    let args = &parts[1..];

    // Try direct spawn first
    let direct = try_spawn_background(cmd_name, args, current_dir, env);
    if direct.is_ok() {
        return direct;
    }

    // Platform fallbacks
    #[cfg(windows)]
    {
        let ps_cmd = build_powershell_command(cmd_name, args);
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", &ps_cmd])
            .current_dir(current_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        env.apply_to(&mut cmd);
        restore_sigint_in_child(&mut cmd);
        if let Ok(child) = cmd.spawn().map_err(not_started) {
            return Ok(child);
        }
    }

    #[cfg(unix)]
    {
        for shell in &["sh", "bash", "zsh"] {
            let shell_cmd = build_posix_command(cmd_name, args);
            let mut cmd = Command::new(shell);
            cmd.arg("-c")
                .arg(&shell_cmd)
                .current_dir(current_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            env.apply_to(&mut cmd);
            set_new_process_group(&mut cmd);
            restore_sigint_in_child(&mut cmd);
            if let Ok(child) = cmd.spawn().map_err(not_started) {
                return Ok(child);
            }
        }
    }

    direct
}

/// Try to spawn a background command directly.
fn try_spawn_background(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    env: &ProcessEnv,
) -> Result<Child> {
    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    #[cfg(unix)]
    set_new_process_group(&mut cmd);
    restore_sigint_in_child(&mut cmd);
    cmd.spawn().map_err(not_started)
}

/// Which output stream(s) to capture when spawning an external pipeline stage (PLAN-091 T-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamCapture {
    Stdout,
    Stderr,
    Both,
}

/// Spawn an external command capturing `mode` (`Stdout`, `Stderr`, or `Both`).
pub fn spawn_external_stream_with_mode(
    input: &str,
    current_dir: &Path,
    stdin_data: Option<&str>,
    mode: StreamCapture,
) -> Result<ExternalStream> {
    spawn_external_stream_with_mode_env(input, current_dir, stdin_data, mode, &ProcessEnv::default())
}

pub fn spawn_external_stream_with_mode_env(
    input: &str,
    current_dir: &Path,
    stdin_data: Option<&str>,
    mode: StreamCapture,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    if mode == StreamCapture::Stdout {
        return spawn_external_stream_impl(input, current_dir, stdin_data, env);
    }

    let parts = parse_command(input);
    if parts.is_empty() {
        return Err(miette!("empty command"));
    }
    let cmd_name = &parts[0];
    let args = &parts[1..];

    let direct = spawn_with_mode_direct(cmd_name, args, current_dir, stdin_data, mode, env);
    if direct.is_ok() {
        return direct;
    }

    #[cfg(windows)]
    {
        let ps_cmd = build_powershell_command(cmd_name, args);
        if let Ok(es) = spawn_with_mode_direct(
            "powershell",
            &["-NoProfile".into(), "-Command".into(), ps_cmd],
            current_dir,
            stdin_data,
            mode,
            env,
        ) {
            return Ok(es);
        }
    }

    #[cfg(unix)]
    {
        let shell_cmd = build_posix_command(cmd_name, args);
        for shell in &["sh", "bash", "zsh"] {
            if let Ok(es) = spawn_with_mode_direct(
                shell,
                &["-c".into(), shell_cmd.clone()],
                current_dir,
                stdin_data,
                mode,
                env,
            ) {
                return Ok(es);
            }
        }
    }

    direct
}

/// Spawn an external command with optional stderr redirected to `stderr_file`
/// while capturing stdout (for pipeline stages like `cmd 2>/dev/null | grep foo`).
pub fn spawn_external_stream_with_stderr_file(
    input: &str,
    current_dir: &Path,
    stdin_data: Option<&str>,
    stderr_file: std::fs::File,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let parts = parse_command(input);
    if parts.is_empty() {
        return Err(miette!("empty command"));
    }
    let cmd_name = &parts[0];
    let args = &parts[1..];

    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_file));
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }
    restore_sigint_in_child(&mut cmd);
    let child = cmd.spawn().map_err(not_started)?;
    Ok(match stdin_data {
        Some(data) => ExternalStream::new_with_stdin(child, data.to_string()),
        None => ExternalStream::new(child),
    })
}

fn spawn_with_mode_direct(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    stdin_data: Option<&str>,
    mode: StreamCapture,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    match mode {
        StreamCapture::Stdout => {
            cmd.stdout(Stdio::piped()).stderr(Stdio::inherit());
        }
        StreamCapture::Stderr => {
            cmd.stdout(Stdio::inherit()).stderr(Stdio::piped());
        }
        StreamCapture::Both => {
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
    }
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }
    restore_sigint_in_child(&mut cmd);
    let child = cmd.spawn().map_err(not_started)?;
    let stdin_owned = stdin_data.map(str::to_string);
    Ok(match mode {
        StreamCapture::Stdout => match stdin_owned {
            Some(d) => ExternalStream::new_with_stdin(child, d),
            None => ExternalStream::new(child),
        },
        StreamCapture::Stderr => ExternalStream::from_stderr(child, stdin_owned),
        StreamCapture::Both => ExternalStream::from_stdout_and_stderr(child, stdin_owned),
    })
}

/// Execute an external command and return `(stdout, stderr, exit_code)` (for `complete` & `par-each --exec`).
pub fn execute_external_complete(input: &str, current_dir: &Path) -> Result<(String, String, i32)> {
    execute_external_complete_with_env(input, current_dir, &ProcessEnv::default())
}

pub fn execute_external_complete_with_env(
    input: &str,
    current_dir: &Path,
    env: &ProcessEnv,
) -> Result<(String, String, i32)> {
    let parts = parse_command(input);
    if parts.is_empty() {
        return Err(miette!("empty command"));
    }
    let cmd_name = &parts[0];
    let args = &parts[1..];

    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    restore_sigint_in_child(&mut cmd);

    let output = match cmd.output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(windows)]
            {
                let ps_cmd = build_powershell_command(cmd_name, args);
                let mut fb = Command::new("powershell");
                fb.args(["-NoProfile", "-Command", &ps_cmd])
                    .current_dir(current_dir)
                    .stdin(Stdio::null());
                env.apply_to(&mut fb);
                restore_sigint_in_child(&mut fb);
                fb.output().map_err(not_started)?
            }
            #[cfg(unix)]
            {
                let shell_cmd = build_posix_command(cmd_name, args);
                let mut fb = Command::new("sh");
                fb.args(["-c", &shell_cmd])
                    .current_dir(current_dir)
                    .stdin(Stdio::null());
                env.apply_to(&mut fb);
                restore_sigint_in_child(&mut fb);
                fb.output().map_err(not_started)?
            }
        }
        Err(e) => return Err(not_started(e)),
    };

    Ok((
        decode_external_bytes(&output.stdout),
        decode_external_bytes(&output.stderr),
        output.status.code().unwrap_or(1),
    ))
}

/// Internal: shared implementation for both spawn variants.
fn spawn_external_stream_impl(
    input: &str,
    current_dir: &Path,
    stdin_data: Option<&str>,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let parts = parse_command(input);

    if parts.is_empty() {
        return Err(miette!("empty command"));
    }

    let cmd_name = &parts[0];
    let args = &parts[1..];

    // Try direct spawn first
    let direct_result = try_spawn_command_impl(cmd_name, args, current_dir, stdin_data, env);

    if direct_result.is_err() {
        #[cfg(windows)]
        {
            if let Ok(ps_result) =
                try_spawn_powershell_impl(cmd_name, args, current_dir, stdin_data, env)
            {
                return Ok(ps_result);
            }
        }

        #[cfg(unix)]
        {
            for shell in &["sh", "bash", "zsh"] {
                if let Ok(shell_result) =
                    try_spawn_with_shell_impl(cmd_name, args, current_dir, shell, stdin_data, env)
                {
                    return Ok(shell_result);
                }
            }
        }
    }

    direct_result
}

/// Try to spawn a command directly with piped stdout (and optional stdin).
fn try_spawn_command_impl(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    stdin_data: Option<&str>,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdout(Stdio::piped()).stderr(Stdio::inherit());

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }

    restore_sigint_in_child(&mut cmd);
    let child = cmd.spawn().map_err(not_started)?;

    match stdin_data {
        Some(data) => Ok(ExternalStream::new_with_stdin(child, data.to_string())),
        None => Ok(ExternalStream::new(child)),
    }
}

/// Try to spawn a command via PowerShell on Windows (with optional stdin).
#[cfg(windows)]
fn try_spawn_powershell_impl(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    stdin_data: Option<&str>,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let ps_cmd = build_powershell_command(cmd_name, args);

    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-Command", &ps_cmd])
        .current_dir(current_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    env.apply_to(&mut cmd);

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }

    restore_sigint_in_child(&mut cmd);
    let child = cmd.spawn().map_err(not_started)?;

    match stdin_data {
        Some(data) => Ok(ExternalStream::new_with_stdin(child, data.to_string())),
        None => Ok(ExternalStream::new(child)),
    }
}

/// Try to spawn a command via a Unix shell (with optional stdin).
#[cfg(unix)]
fn try_spawn_with_shell_impl(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    shell: &str,
    stdin_data: Option<&str>,
    env: &ProcessEnv,
) -> Result<ExternalStream> {
    let shell_cmd = build_posix_command(cmd_name, args);

    let mut cmd = Command::new(shell);
    cmd.arg("-c")
        .arg(&shell_cmd)
        .current_dir(current_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    env.apply_to(&mut cmd);

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }

    restore_sigint_in_child(&mut cmd);
    let child = cmd.spawn().map_err(not_started)?;

    match stdin_data {
        Some(data) => Ok(ExternalStream::new_with_stdin(child, data.to_string())),
        None => Ok(ExternalStream::new(child)),
    }
}

/// Try to execute a command directly using std::process::Command
///
/// When `capture_output` is false, uses `.status()` with inherited stdio
/// for real-time terminal output (e.g. `cargo build`).
///
/// When `capture_output` is true, uses `.output()` to capture stdout
/// for pipeline consumption.
fn try_execute_command(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    capture_output: bool,
    env: &ProcessEnv,
) -> Result<Option<String>> {
    if capture_output {
        let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        restore_sigint_in_child(&mut cmd);
        let output = cmd.output().map_err(not_started)?;

        if output.status.success() {
            let stdout = decode_external_bytes(&output.stdout);
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        } else {
            let stderr = decode_external_bytes(&output.stderr);
            Err(miette!("Command failed: {}", stderr.trim()))
        }
    } else {
        let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
        restore_sigint_in_child(&mut cmd);
        let status = cmd.status().map_err(not_started)?;

        if status.success() {
            Ok(None) // Output already went to terminal
        } else {
            Err(miette!(
                "Command failed with exit code: {}",
                status.code().unwrap_or(-1)
            ))
        }
    }
}

/// Try to execute a command via a Unix shell (sh/bash/zsh)
#[cfg(unix)]
fn try_execute_with_shell(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    shell: &str,
    capture_output: bool,
    env: &ProcessEnv,
) -> Result<Option<String>> {
    // Build shell command: sh -c "cmd arg1 arg2..."
    let shell_cmd = build_posix_command(cmd_name, args);

    if capture_output {
        let mut cmd = Command::new(shell);
        cmd.arg("-c")
            .arg(&shell_cmd)
            .current_dir(current_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        env.apply_to(&mut cmd);
        restore_sigint_in_child(&mut cmd);
        let output = cmd.output().map_err(not_started)?;

        if output.status.success() {
            let stdout = decode_external_bytes(&output.stdout);
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        } else {
            let stderr = decode_external_bytes(&output.stderr);
            Err(miette!("{} command failed: {}", shell, stderr.trim()))
        }
    } else {
        let mut cmd = Command::new(shell);
        cmd.arg("-c")
            .arg(&shell_cmd)
            .current_dir(current_dir);
        env.apply_to(&mut cmd);
        restore_sigint_in_child(&mut cmd);
        let status = cmd.status().map_err(not_started)?;

        if status.success() {
            Ok(None)
        } else {
            Err(miette!(
                "{} command failed with exit code: {}",
                shell,
                status.code().unwrap_or(-1)
            ))
        }
    }
}

/// Try to execute a command via PowerShell on Windows
#[cfg(windows)]
fn try_execute_powershell(
    cmd_name: &str,
    args: &[String],
    current_dir: &Path,
    capture_output: bool,
    env: &ProcessEnv,
) -> Result<Option<String>> {
    let ps_cmd = build_powershell_command(cmd_name, args);

    if capture_output {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", &ps_cmd])
            .current_dir(current_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        env.apply_to(&mut cmd);
        restore_sigint_in_child(&mut cmd);
        let output = cmd.output().map_err(not_started)?;

        if output.status.success() {
            let stdout = decode_external_bytes(&output.stdout);
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        } else {
            let stderr = decode_external_bytes(&output.stderr);
            Err(miette!("PowerShell command failed: {}", stderr.trim()))
        }
    } else {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", &ps_cmd])
            .current_dir(current_dir);
        env.apply_to(&mut cmd);
        restore_sigint_in_child(&mut cmd);
        let status = cmd.status().map_err(not_started)?;

        if status.success() {
            Ok(None)
        } else {
            Err(miette!(
                "PowerShell command failed with exit code: {}",
                status.code().unwrap_or(-1)
            ))
        }
    }
}

/// Parse command into parts (respecting quotes)
pub fn parse_command(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double_quote => {
                in_single_quote = !in_single_quote;
            }
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
            }
            ' ' | '\t' if !in_single_quote && !in_double_quote => {
                if !current.is_empty() {
                    parts.push(current.clone());
                    current.clear();
                }
            }
            _ => {
                current.push(c);
            }
        }
    }

    if !current.is_empty() {
        parts.push(current);
    }

    parts
}

/// Unix: restore SIGINT to default in the child process.
///
/// The parent shell sets SIGINT to a handler that catches Ctrl+C
/// (so ASH survives). Without this fix, the child would inherit
/// the catch handler and also ignore Ctrl+C. We restore SIG_DFL
/// in the child so it terminates normally on Ctrl+C.
#[cfg(unix)]
fn libc_restore_sigint() {
    const SIGINT: i32 = 2;
    const SIG_DFL: usize = 0;
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    unsafe {
        signal(SIGINT, SIG_DFL);
    }
}

/// Outcome of waiting on a foreground external process (PLAN-095).
#[derive(Debug)]
pub enum ForegroundOutcome {
    /// Process exited normally or via signal with the given exit code.
    Exited(i32),
    /// Process was suspended (Ctrl+Z / SIGTSTP) and is still alive.
    Suspended(Child),
}

/// Outcome of a suspendable tailed external execution (PLAN-095).
#[derive(Debug)]
pub enum TailedOutcome {
    /// Process finished (or was interrupted) with a normal command result.
    Completed(Result<Option<String>>),
    /// Process was suspended via Ctrl+Z while streaming output.
    Suspended(Child),
}

/// Apply foreground child setup: restore SIGINT/SIGTSTP/SIGTTIN/SIGTTOU to SIG_DFL
/// and place the child into its own process group (`setpgid(0, 0)`).
#[cfg(unix)]
fn prepare_foreground_child(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn setpgid(pid: i32, pgid: i32) -> i32;
    }
    const SIG_DFL: usize = 0;
    const SIGINT: i32 = 2;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    const SIGTSTP: i32 = 18;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    const SIGTSTP: i32 = 20;
    const SIGTTIN: i32 = 21;
    const SIGTTOU: i32 = 22;
    unsafe {
        cmd.pre_exec(move || {
            setpgid(0, 0);
            signal(SIGINT, SIG_DFL);
            signal(SIGTSTP, SIG_DFL);
            signal(SIGTTIN, SIG_DFL);
            signal(SIGTTOU, SIG_DFL);
            Ok(())
        });
    }
}

#[cfg(windows)]
fn prepare_foreground_child(_cmd: &mut std::process::Command) {}

#[cfg(unix)]
fn suspend_child_process(child: &Child) -> Result<()> {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    const SIGSTOP: i32 = 17;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    const SIGSTOP: i32 = 19;

    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let pid = child.id() as i32;
    let ret = unsafe { kill(-pid, SIGSTOP) };
    let ret = if ret != 0 {
        unsafe { kill(pid, SIGSTOP) }
    } else {
        ret
    };
    if ret != 0 {
        miette::bail!("failed to suspend process {}", child.id());
    }
    Ok(())
}

#[cfg(windows)]
fn suspend_process_threads(pid: u32) -> Result<()> {
    extern "system" {
        fn OpenThread(
            dwDesiredAccess: u32,
            bInheritHandle: i32,
            dwThreadId: u32,
        ) -> *mut std::ffi::c_void;
        fn SuspendThread(hThread: *mut std::ffi::c_void) -> u32;
        fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
        fn CreateToolhelp32Snapshot(dwFlags: u32, th32ProcessID: u32) -> *mut std::ffi::c_void;
    }
    const THREAD_SUSPEND_RESUME: u32 = 0x0002;
    const TH32CS_SNAPTHREAD: u32 = 0x00000004;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ThreadEntry {
        dwSize: u32,
        cntUsage: u32,
        th32ThreadID: u32,
        th32OwnerProcessID: u32,
        tpBasePri: i32,
        tpDeltaPri: i32,
        dwFlags: u32,
    }

    extern "system" {
        fn Thread32First(hSnapshot: *mut std::ffi::c_void, lpte: *mut ThreadEntry) -> i32;
        fn Thread32Next(hSnapshot: *mut std::ffi::c_void, lpte: *mut ThreadEntry) -> i32;
    }

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot.is_null() || snapshot == (-1isize as *mut std::ffi::c_void) {
        miette::bail!("failed to create thread snapshot");
    }

    let mut entry = ThreadEntry {
        dwSize: std::mem::size_of::<ThreadEntry>() as u32,
        cntUsage: 0,
        th32ThreadID: 0,
        th32OwnerProcessID: 0,
        tpBasePri: 0,
        tpDeltaPri: 0,
        dwFlags: 0,
    };

    let mut suspended = 0u32;
    if unsafe { Thread32First(snapshot, &mut entry) } != 0 {
        loop {
            if entry.th32OwnerProcessID == pid && entry.th32ThreadID != 0 {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    unsafe {
                        SuspendThread(thread);
                        CloseHandle(thread);
                    }
                    suspended += 1;
                }
            }
            entry.dwSize = std::mem::size_of::<ThreadEntry>() as u32;
            if unsafe { Thread32Next(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    if suspended == 0 {
        miette::bail!("no threads found for process {}", pid);
    }
    Ok(())
}

#[cfg(windows)]
fn poll_console_ctrl_z() -> bool {
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const KEY_EVENT: u16 = 0x0001;
    const VK_Z: u16 = 0x5A;
    const RIGHT_CTRL_PRESSED: u32 = 0x0004;
    const LEFT_CTRL_PRESSED: u32 = 0x0008;

    #[repr(C)]
    #[derive(Copy, Clone)]
    union KeyChar {
        unicode_char: u16,
        ascii_char: u8,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct KeyEventRecord {
        b_key_down: i32,
        w_repeat_count: u16,
        w_virtual_key_code: u16,
        w_virtual_scan_code: u16,
        u_char: KeyChar,
        dw_control_key_state: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    union EventUnion {
        key_event: KeyEventRecord,
        padding: [u32; 4],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct InputRecord {
        event_type: u16,
        _pad: u16,
        event: EventUnion,
    }

    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> *mut std::ffi::c_void;
        fn GetConsoleMode(hConsoleHandle: *mut std::ffi::c_void, lpMode: *mut u32) -> i32;
        fn PeekConsoleInputW(
            hConsoleInput: *mut std::ffi::c_void,
            lpBuffer: *mut InputRecord,
            nLength: u32,
            lpNumberOfEventsRead: *mut u32,
        ) -> i32;
        fn ReadConsoleInputW(
            hConsoleInput: *mut std::ffi::c_void,
            lpBuffer: *mut InputRecord,
            nLength: u32,
            lpNumberOfEventsRead: *mut u32,
        ) -> i32;
    }

    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if handle.is_null() || handle == (-1isize as *mut std::ffi::c_void) {
        return false;
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
        return false;
    }

    let mut buf: [InputRecord; 16] = unsafe { std::mem::zeroed() };
    let mut read = 0u32;
    if unsafe { PeekConsoleInputW(handle, buf.as_mut_ptr(), 16, &mut read) } == 0 || read == 0 {
        return false;
    }

    for i in 0..(read as usize) {
        let rec = buf[i];
        if rec.event_type == KEY_EVENT {
            let ke = unsafe { rec.event.key_event };
            let ctrl = (ke.dw_control_key_state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)) != 0;
            if ke.b_key_down != 0 && ke.w_virtual_key_code == VK_Z && ctrl {
                // Consume events up to and including this Ctrl+Z key-down
                let mut discard: [InputRecord; 16] = unsafe { std::mem::zeroed() };
                let mut discarded = 0u32;
                let _ = unsafe {
                    ReadConsoleInputW(handle, discard.as_mut_ptr(), (i + 1) as u32, &mut discarded)
                };
                return true;
            }
        }
    }
    false
}

/// Wait on a foreground child process, supporting real Ctrl+Z suspension (PLAN-095).
pub fn wait_foreground_child(
    mut child: Child,
    monitor_ctrl_z: bool,
    poll_external_suspend: &dyn Fn() -> bool,
) -> Result<ForegroundOutcome> {
    #[cfg(unix)]
    {
        let _ = monitor_ctrl_z;
        const WNOHANG: i32 = 1;
        const WUNTRACED: i32 = 2;
        const EINTR: i32 = 4;
        extern "C" {
            fn isatty(fd: i32) -> i32;
            fn getpgrp() -> i32;
            fn tcsetpgrp(fd: i32, pgrp: i32) -> i32;
            fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        }
        struct TerminalFgGuard {
            shell_pgid: i32,
            active: bool,
        }
        impl Drop for TerminalFgGuard {
            fn drop(&mut self) {
                if self.active {
                    unsafe {
                        tcsetpgrp(0, self.shell_pgid);
                    }
                }
            }
        }
        let pid = child.id() as i32;
        let tty = unsafe { isatty(0) != 0 };
        let shell_pgid = if tty { unsafe { getpgrp() } } else { 0 };
        let _tty_guard = if tty {
            let ok = unsafe { tcsetpgrp(0, pid) == 0 };
            TerminalFgGuard {
                shell_pgid,
                active: ok,
            }
        } else {
            TerminalFgGuard {
                shell_pgid: 0,
                active: false,
            }
        };

        loop {
            if poll_external_suspend() {
                let _ = suspend_child_process(&child);
                return Ok(ForegroundOutcome::Suspended(child));
            }
            let mut status: i32 = 0;
            let ret = unsafe { waitpid(pid, &mut status, WUNTRACED | WNOHANG) };
            if ret == 0 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            if ret < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(EINTR) {
                    continue;
                }
                return Err(miette!("waitpid failed: {}", err));
            }
            // WIFSTOPPED(status): (status & 0xff) == 0x7f
            if (status & 0xff) == 0x7f {
                return Ok(ForegroundOutcome::Suspended(child));
            }
            // WIFEXITED(status): (status & 0x7f) == 0
            if (status & 0x7f) == 0 {
                return Ok(ForegroundOutcome::Exited((status >> 8) & 0xff));
            }
            // WIFSIGNALED(status)
            return Ok(ForegroundOutcome::Exited(128 + (status & 0x7f)));
        }
    }

    #[cfg(windows)]
    {
        loop {
            if let Some(status) = child.try_wait().into_diagnostic()? {
                return Ok(ForegroundOutcome::Exited(status.code().unwrap_or(-1)));
            }
            if poll_external_suspend() || (monitor_ctrl_z && poll_console_ctrl_z()) {
                let _ = suspend_process_threads(child.id());
                return Ok(ForegroundOutcome::Suspended(child));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Execute a foreground external command with real Ctrl+Z suspension support (PLAN-095).
pub fn execute_external_foreground_with_env(
    input: &str,
    current_dir: &Path,
    env: &ProcessEnv,
    monitor_ctrl_z: bool,
    poll_external_suspend: &dyn Fn() -> bool,
) -> Result<ForegroundOutcome> {
    let parts = parse_command(input);
    if parts.is_empty() {
        return Ok(ForegroundOutcome::Exited(0));
    }
    let cmd_name = &parts[0];
    let args = &parts[1..];

    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    prepare_foreground_child(&mut cmd);

    match cmd.spawn() {
        Ok(child) => wait_foreground_child(child, monitor_ctrl_z, poll_external_suspend),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(windows)]
            {
                let ps_cmd = build_powershell_command(cmd_name, args);
                let mut fb = Command::new("powershell");
                fb.args(["-NoProfile", "-Command", &ps_cmd])
                    .current_dir(current_dir);
                env.apply_to(&mut fb);
                prepare_foreground_child(&mut fb);
                let child = fb.spawn().map_err(not_started)?;
                return wait_foreground_child(child, monitor_ctrl_z, poll_external_suspend);
            }
            #[cfg(unix)]
            {
                for shell in &["sh", "bash", "zsh"] {
                    let shell_cmd = build_posix_command(cmd_name, args);
                    let mut fb = Command::new(shell);
                    fb.arg("-c").arg(&shell_cmd).current_dir(current_dir);
                    env.apply_to(&mut fb);
                    prepare_foreground_child(&mut fb);
                    if let Ok(child) = fb.spawn() {
                        return wait_foreground_child(child, monitor_ctrl_z, poll_external_suspend);
                    }
                }
                Err(not_started(e))
            }
        }
        Err(e) => Err(not_started(e)),
    }
}

/// Suspendable variant of `execute_external_tailed_with_env` for REPL tail mode (PLAN-095).
pub fn execute_external_tailed_suspendable_with_env(
    input: &str,
    current_dir: &Path,
    tx: &std::sync::mpsc::Sender<String>,
    env: &ProcessEnv,
    poll_suspend: &dyn Fn() -> bool,
    poll_interrupt: &dyn Fn() -> bool,
) -> TailedOutcome {
    let parts = parse_command(input);
    if parts.is_empty() {
        return TailedOutcome::Completed(Ok(None));
    }
    let cmd_name = &parts[0];
    let args = &parts[1..];

    let mut cmd = build_direct_command(cmd_name, args, current_dir, env);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    prepare_foreground_child(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => {
            #[cfg(windows)]
            {
                if let Ok(ps_result) =
                    try_execute_powershell(cmd_name, args, current_dir, false, env)
                {
                    return TailedOutcome::Completed(Ok(ps_result));
                }
            }
            #[cfg(unix)]
            {
                for shell in &["sh", "bash", "zsh"] {
                    if let Ok(shell_result) =
                        try_execute_with_shell(cmd_name, args, current_dir, shell, false, env)
                    {
                        return TailedOutcome::Completed(Ok(shell_result));
                    }
                }
            }
            return TailedOutcome::Completed(Err(miette!("command not found: {}", cmd_name)));
        }
    };

    // Reader threads keep draining until EOF even if `tx` is dropped (e.g. after suspend),
    // preventing `BrokenPipe` when the child is later resumed with `bg`/`fg`.
    let read_pipe = |rd: Option<Box<dyn Read + Send>>, tx: std::sync::mpsc::Sender<String>| {
        std::thread::spawn(move || {
            let mut collected = String::new();
            if let Some(rd) = rd {
                for line in DecodedLines::new(BufReader::new(rd)).map_while(Result::ok) {
                    let _ = tx.send(line.clone());
                    collected.push_str(&line);
                    collected.push('\n');
                }
            }
            collected
        })
    };
    let stdout_handle = read_pipe(
        child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        tx.clone(),
    );
    let stderr_handle = read_pipe(
        child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        tx.clone(),
    );

    loop {
        if poll_interrupt() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return TailedOutcome::Completed(Err(miette!("Command interrupted (Ctrl+C)")));
        }
        if poll_suspend() {
            #[cfg(unix)]
            let _ = suspend_child_process(&child);
            #[cfg(windows)]
            let _ = suspend_process_threads(child.id());
            return TailedOutcome::Suspended(child);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout_text = stdout_handle.join().unwrap_or_default();
                let stderr_text = stderr_handle.join().unwrap_or_default();
                if status.success() {
                    let combined = format!("{stdout_text}{stderr_text}");
                    let trimmed = combined.trim();
                    if trimmed.is_empty() {
                        return TailedOutcome::Completed(Ok(None));
                    } else {
                        return TailedOutcome::Completed(Ok(Some(trimmed.to_string())));
                    }
                } else {
                    return TailedOutcome::Completed(Err(miette!(
                        "Command failed: {}",
                        stderr_text.trim()
                    )));
                }
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => {
                return TailedOutcome::Completed(Err(miette!("wait failed: {}", e)));
            }
        }
    }
}

/// Apply SIGINT restoration pre_exec hook to a Command on Unix.
#[cfg(unix)]
fn restore_sigint_in_child(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            libc_restore_sigint();
            Ok(())
        });
    }
}

/// No-op on Windows (children handle Ctrl+C via console events).
#[cfg(windows)]
fn restore_sigint_in_child(_cmd: &mut std::process::Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple() {
        let parts = parse_command("echo hello world");
        assert_eq!(parts, vec!["echo", "hello", "world"]);
    }

    #[test]
    fn test_parse_with_quotes() {
        let parts = parse_command("echo \"hello world\" 'foo bar'");
        assert_eq!(parts, vec!["echo", "hello world", "foo bar"]);
    }

    #[test]
    fn test_parse_mixed_quotes() {
        let parts = parse_command("echo \"it's\" 'foo\"bar'");
        assert_eq!(parts, vec!["echo", "it's", "foo\"bar"]);
    }

    #[test]
    fn test_parse_empty() {
        let parts = parse_command("");
        assert!(parts.is_empty());
    }

    #[test]
    fn test_parse_single_word() {
        let parts = parse_command("echo");
        assert_eq!(parts, vec!["echo"]);
    }

    /// Plan 309 / Task 1.1 — verify true OS-level pipe chaining.
    ///
    /// Two external `sort` processes are connected with a real kernel pipe:
    /// producer's `ChildStdout` becomes the consumer's stdin via
    /// `spawn_external_chained`, with NO in-memory buffering in between.
    /// `sort` exists on both Unix (GNU coreutils) and Windows (System32).
    #[test]
    fn test_spawn_external_chained_os_pipe() {
        let dir = std::env::temp_dir();

        // Producer: `sort` with piped stdin data → sorted stdout.
        let producer = spawn_external_stream_with_input(
            "sort",
            &dir,
            "cherry\napple\nbanana\n",
        )
        .expect("producer sort should spawn");

        // Hand the producer's raw stdout to the consumer via an OS pipe.
        let prev_stdout = producer.into_raw_stdout();
        let consumer =
            spawn_external_chained("sort", &dir, prev_stdout).expect("consumer should chain");

        let output = consumer
            .read_all()
            .expect("should read consumer output");
        let lines: Vec<&str> = output.trim().lines().collect();
        assert_eq!(lines, vec!["apple", "banana", "cherry"]);
    }

    /// Plan 309 / Task 1.1 — the chained pipe must not deadlock on large
    /// volumes, proving the kernel pipe (not an in-memory buffer) carries
    /// the data. If we buffered, this would either OOM or block forever.
    #[test]
    fn test_spawn_external_chained_large_volume_streaming() {
        let dir = std::env::temp_dir();

        // Generate ~200k lines via the shell, sort once (producer), sort
        // again (consumer) — fully OS-piped.
        //
        // We use `yes`-style volume without `yes`: feed a big string into the
        // producer's stdin instead (still exercises the full OS pipe path).
        let big: String = (0..200_000)
            .map(|i| format!("line-{i}\n"))
            .collect();

        let producer =
            spawn_external_stream_with_input("sort", &dir, &big).expect("producer should spawn");
        let prev_stdout = producer.into_raw_stdout();
        let consumer =
            spawn_external_chained("sort", &dir, prev_stdout).expect("consumer should chain");

        let output = consumer.read_all().expect("should read all without deadlock");
        let lines: Vec<&str> = output.trim().lines().collect();
        assert_eq!(lines.len(), 200_000);
        // Verify it is actually sorted (proves the consumer sort ran on real data).
        let mut sorted = lines.to_vec();
        sorted.sort_unstable();
        assert_eq!(lines, sorted.as_slice());
    }

    // ── Plan 074 E2: tailed execution ─────────────────────────────────

    fn tailed_run(cmd: &str) -> (Vec<String>, Result<Option<String>>) {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        // Separate thread so we can drain while it runs (mirrors the
        // frontend render thread). `cmd` is owned by the closure ('static).
        let cmd = cmd.to_string();
        let t = {
            let tx = tx.clone();
            std::thread::spawn(move || {
                execute_external_tailed(&cmd, std::path::Path::new("."), &tx)
            })
        };
        drop(tx); // only the worker's clones remain — loop ends when they drop
        let mut lines = Vec::new();
        for line in rx {
            lines.push(line);
        }
        (lines, t.join().expect("tailed thread"))
    }

    #[test]
    fn tailed_streams_lines_and_returns_output() {
        #[cfg(windows)]
        let cmd = "cmd /c echo tailed_hello";
        #[cfg(unix)]
        let cmd = "echo tailed_hello";
        let (lines, result) = tailed_run(cmd);
        assert!(
            lines.iter().any(|l| l.contains("tailed_hello")),
            "live channel got the line: {lines:?}"
        );
        assert_eq!(result.unwrap().unwrap().trim(), "tailed_hello");
    }

    #[test]
    fn tailed_nonzero_exit_is_error_with_code() {
        #[cfg(windows)]
        let cmd = "cmd /c exit 3";
        #[cfg(unix)]
        let cmd = "sh -c \"exit 3\"";
        let (_lines, result) = tailed_run(cmd);
        assert!(result.is_err(), "non-zero exit must surface as Err");
    }

    #[test]
    fn tailed_multi_line_output_all_lines_arrive() {
        #[cfg(windows)]
        let cmd = "cmd /c echo one&echo two";
        #[cfg(unix)]
        let cmd = "printf \"one\ntwo\n\"";
        let (lines, result) = tailed_run(cmd);
        assert!(lines.iter().any(|l| l.contains("one")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("two")), "{lines:?}");
        let out = result.unwrap().unwrap();
        assert!(out.contains("one") && out.contains("two"), "{out}");
    }

    #[test]
    fn test_powershell_and_posix_quoting_blocks_injection() {
        let ps = build_powershell_command(
            "Write-Output",
            &[
                "a; echo PWNED".into(),
                "$(whoami)".into(),
                "$env:PATH".into(),
                "it's `ok`".into(),
            ],
        );
        assert_eq!(
            ps,
            "Write-Output 'a; echo PWNED' '$(whoami)' '$env:PATH' 'it''s `ok`'"
        );

        let ps_unsafe_head =
            build_powershell_command("bad; cmd", &["arg with space".into()]);
        assert_eq!(ps_unsafe_head, "& 'bad; cmd' 'arg with space'");

        assert_eq!(build_powershell_command(".", &[]), "& '.'");
        assert_eq!(build_powershell_command("..", &[]), "& '..'");
        assert_eq!(build_powershell_command("-flag", &[]), "& '-flag'");
        assert_eq!(
            build_powershell_command("Write-Output", &["safe\u{2019}; PWNED".into()]),
            "Write-Output 'safe\u{2019}\u{2019}; PWNED'"
        );

        let sh = build_posix_command(
            "echo",
            &["a; rm -rf /".into(), "$(id)".into(), "it's".into()],
        );
        assert_eq!(sh, "echo 'a; rm -rf /' '$(id)' 'it'\\''s'");
    }

    #[cfg(windows)]
    #[test]
    fn plan104_windows_pathext_and_session_path_resolution() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "ash-p104-ext-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let shim = tmp_dir.join("ash_test_shim.cmd");
        std::fs::write(&shim, "@echo hello-from-cmd %1\r\n").unwrap();
        let ps1 = tmp_dir.join("ash_test_script.ps1");
        std::fs::write(&ps1, "Write-Output 'hi'\r\n").unwrap();

        let env = ProcessEnv {
            set: vec![("PATH".to_string(), tmp_dir.to_string_lossy().to_string())],
            remove: Vec::new(),
        };

        let resolved_cmd = resolve_windows_executable("ash_test_shim", &tmp_dir, &env);
        match resolved_cmd {
            Some(ResolvedWinCmd::Direct(p)) => {
                assert!(
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&shim.to_string_lossy()),
                    "expected {:?}, got {:?}",
                    shim,
                    p
                );
            }
            other => panic!("expected Direct, got {:?}", other),
        }

        let resolved_ps1 = resolve_windows_executable("ash_test_script", &tmp_dir, &env);
        match resolved_ps1 {
            Some(ResolvedWinCmd::PowerShellScript(p)) => {
                assert!(
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&ps1.to_string_lossy()),
                    "expected {:?}, got {:?}",
                    ps1,
                    p
                );
            }
            other => panic!("expected PowerShellScript, got {:?}", other),
        }

        let out = execute_external_with_env("ash_test_shim world", &tmp_dir, true, &env)
            .expect("session PATH .cmd should execute cleanly");
        assert_eq!(out.as_deref(), Some("hello-from-cmd world"));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn process_env_apply_ops_is_last_write_wins() {
        let mut env = ProcessEnv::default();
        env.set_var("FOO", "initial");
        env.set_var("BAR", "keep");
        env.apply_ops(&[
            EnvOp::Unset("FOO".to_string()),
            EnvOp::Set("BAZ".to_string(), "one".to_string()),
            EnvOp::Unset("BAZ".to_string()),
            EnvOp::Set("QUX".to_string(), "1".to_string()),
            EnvOp::Unset("QUX".to_string()),
            EnvOp::Set("QUX".to_string(), "2".to_string()),
        ]);

        assert!(env.set.iter().all(|(k, _)| k != "FOO" && k != "BAZ"));
        assert!(env.remove.iter().any(|k| k == "FOO"));
        assert!(env.remove.iter().any(|k| k == "BAZ"));
        assert!(env.remove.iter().all(|k| k != "QUX"));
        assert!(env.set.iter().any(|(k, v)| k == "BAR" && v == "keep"));
        assert!(env.set.iter().any(|(k, v)| k == "QUX" && v == "2"));

        #[cfg(windows)]
        {
            env.unset_var("bar");
            assert!(env.set.iter().all(|(k, _)| !k.eq_ignore_ascii_case("BAR")));
            assert!(env.remove.iter().any(|k| k.eq_ignore_ascii_case("BAR")));
        }

        // Verify std::process::Command receives the expected effective env.
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "echo %BAR%:%QUX%:%FOO%"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "printf '%s:%s:%s' \"$BAR\" \"$QUX\" \"$FOO\""]);
            c
        };
        env.apply_to(&mut cmd);
        let output = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if cfg!(windows) {
            assert_eq!(text, "%BAR%:2:%FOO%");
        } else {
            assert_eq!(text, "keep:2:");
        }
    }
}
