//! A console driver for the interactive tests (PLAN-084 T-03).
//!
//! The test process starts `ash` on a new, hidden console, attaches to that
//! console for the duration of the test (the test process's own console is
//! left first and joined again on close), writes key events the way the
//! keyboard does (`WriteConsoleInputW`) and reads the screen buffer back
//! (`ReadConsoleOutputCharacterW`). A Ctrl+C key is therefore what the key
//! press is: while the console is in cooked mode it becomes the console's
//! Ctrl+C event, delivered to every process on that console.
//!
//! Why not a pseudo console: `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` did not
//! attach the child on the machine these tests were written on (the child
//! landed on a fresh console host and the pipes stayed empty), through both a
//! ctypes and a C# copy of the documented sequence. A real console needs no
//! such attribute.

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, FreeConsole, GetConsoleMode, GetConsoleScreenBufferInfo,
    ReadConsoleOutputCharacterW, WriteConsoleInputW, ATTACH_PARENT_PROCESS,
    CONSOLE_SCREEN_BUFFER_INFO, COORD, ENABLE_PROCESSED_INPUT,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject, CREATE_NEW_CONSOLE,
    CREATE_UNICODE_ENVIRONMENT, INFINITE, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_VSC};

/// A hung `ash` would hang the suite; past this a wait counts as failed.
pub const WAIT: Duration = Duration::from_secs(15);

const KEY_EVENT: u16 = 0x0001;
const LEFT_CTRL_PRESSED: u32 = 0x0004;
const SHIFT_PRESSED: u32 = 0x0010;
const VK_RETURN: u16 = 0x0D;
const VK_F2: u16 = 0x71;
const VK_C: u16 = 0x43;
const SW_HIDE: u16 = 0;
/// The exit code a running process reports.
const STILL_ACTIVE: u32 = 259;

/// `KEY_EVENT_RECORD` as the console API lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct KeyEventRecord {
    key_down: i32,
    repeat_count: u16,
    virtual_key: u16,
    scan_code: u16,
    char: u16,
    control_key_state: u32,
}

/// `INPUT_RECORD`: the event type, then the key event (the largest member of
/// the union).
#[repr(C)]
struct InputRecord {
    event_type: u16,
    _padding: u16,
    key: KeyEventRecord,
}

fn record(down: bool, key: u16, scan: u16, ch: u16, state: u32) -> InputRecord {
    InputRecord {
        event_type: KEY_EVENT,
        _padding: 0,
        key: KeyEventRecord {
            key_down: i32::from(down),
            repeat_count: 1,
            virtual_key: key,
            scan_code: scan,
            char: ch,
            control_key_state: state,
        },
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The environment block `CreateProcessW` takes: upper-cased, sorted,
/// NUL-separated, double-NUL terminated, UTF-16 (the encoding follows
/// `CREATE_UNICODE_ENVIRONMENT`, not the wide entry point).
fn environment(overrides: &[(String, String)]) -> Vec<u16> {
    let mut variables: Vec<(String, String)> = std::env::vars_os()
        .map(|(name, value)| {
            (
                name.to_string_lossy().to_uppercase(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    for (name, value) in overrides {
        let name = name.to_uppercase();
        variables.retain(|(existing, _)| existing != &name);
        variables.push((name, value.clone()));
    }
    variables.sort();
    let mut block: Vec<u16> = Vec::new();
    for (name, value) in &variables {
        block.extend(format!("{name}={value}").encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn wide_pointer(text: &[u16]) -> *mut u16 {
    text.as_ptr() as *mut u16
}

/// One `ash` on its own console; the calling process is attached to that
/// console until [`Self::close`].
pub struct ConsoleChild {
    process: HANDLE,
    conin: HANDLE,
    conout: HANDLE,
    closed: std::cell::Cell<bool>,
}

impl ConsoleChild {
    /// Start `program` with `args` on a new hidden console.
    ///
    /// # Panics
    /// When the process cannot be started or its console cannot be joined.
    pub fn spawn(program: &Path, args: &[&str], cwd: &Path, env: &[(String, String)]) -> Self {
        let shown = format!("{} {args:?}", program.display());
        let mut command: Vec<u16> = vec!['"' as u16];
        command.extend(program.to_string_lossy().encode_utf16());
        command.push('"' as u16);
        for arg in args {
            command.push(' ' as u16);
            command.extend((*arg).encode_utf16());
        }
        command.push(0);
        let env = environment(env);
        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        startup.dwFlags = STARTF_USESHOWWINDOW;
        startup.wShowWindow = SW_HIDE; // 0: no window on the desktop
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let created = unsafe {
            CreateProcessW(
                null(),
                wide_pointer(&command),
                null_mut(),
                null_mut(),
                0,
                CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr() as *const _,
                wide(&cwd.to_string_lossy()).as_ptr(),
                &startup,
                &mut info,
            )
        };
        assert_ne!(
            created,
            0,
            "CreateProcessW({shown}) failed: {}",
            std::io::Error::last_os_error()
        );
        unsafe { CloseHandle(info.hThread) };

        // The new console may not exist yet when CreateProcessW returns;
        // join it as soon as it does.
        let deadline = Instant::now() + WAIT;
        let mut joined = false;
        while Instant::now() < deadline {
            unsafe { FreeConsole() };
            if unsafe { AttachConsole(info.dwProcessId) } != 0 {
                joined = true;
                break;
            }
            if ConsoleChild::code_of(info.hProcess).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !joined {
            unsafe {
                TerminateProcess(info.hProcess, 1);
                CloseHandle(info.hProcess);
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
            panic!(
                "the console of {shown} could not be joined: {}",
                std::io::Error::last_os_error()
            );
        }
        let conin = open("CONIN$", GENERIC_READ | GENERIC_WRITE);
        let conout = open("CONOUT$", GENERIC_READ);
        Self {
            process: info.hProcess,
            conin,
            conout,
            closed: std::cell::Cell::new(false),
        }
    }

    fn code_of(process: HANDLE) -> Option<u32> {
        let mut code: u32 = 0;
        unsafe { GetExitCodeProcess(process, &mut code) };
        (code != STILL_ACTIVE).then_some(code)
    }

    /// The process's exit code once it has ended.
    pub fn exit_code(&self) -> Option<u32> {
        Self::code_of(self.process)
    }

    /// Whether the console is in cooked mode: Ctrl+C becomes the console's
    /// Ctrl+C event. Raw mode (the prompt, the editor) turns it into a key.
    pub fn processed_input(&self) -> bool {
        let mut mode: u32 = 0;
        unsafe { GetConsoleMode(self.conin, &mut mode) };
        mode & ENABLE_PROCESSED_INPUT != 0
    }

    /// The screen buffer as text, one line per row, trailing blanks dropped.
    pub fn screen(&self) -> String {
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
        unsafe { GetConsoleScreenBufferInfo(self.conout, &mut info) };
        let (width, height) = (info.dwSize.X as usize, info.dwSize.Y as usize);
        let mut buffer = vec![0u16; width * height];
        let mut read: u32 = 0;
        unsafe {
            ReadConsoleOutputCharacterW(
                self.conout,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                COORD { X: 0, Y: 0 },
                &mut read,
            )
        };
        let text = String::from_utf16_lossy(&buffer[..read as usize]);
        let cells: Vec<char> = text.chars().collect();
        let mut lines: Vec<String> = cells
            .chunks(width.max(1))
            .map(|row| row.iter().collect::<String>().trim_end().to_owned())
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines.join("\n")
    }

    /// Wait until `text` is on the screen. The screen is read fresh each
    /// time, so a redraw that drops the text again is not masked.
    pub fn wait_for(&self, text: &str) -> bool {
        self.wait_until(|screen| screen.contains(text))
    }

    /// Wait until `predicate` holds for the screen.
    pub fn wait_until(&self, predicate: impl Fn(&str) -> bool) -> bool {
        let deadline = Instant::now() + WAIT;
        loop {
            if predicate(&self.screen()) {
                return true;
            }
            if Instant::now() >= deadline || self.exit_code().is_some() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn send(&self, records: &[InputRecord]) {
        let mut written: u32 = 0;
        unsafe {
            WriteConsoleInputW(
                self.conin,
                records.as_ptr() as *const _,
                records.len() as u32,
                &mut written,
            )
        };
        assert_eq!(
            written as usize,
            records.len(),
            "the key events were not all taken"
        );
    }

    fn press(&self, key: u16, scan: u16, ch: u16, state: u32) {
        self.send(&[
            record(true, key, scan, ch, state),
            record(false, key, scan, ch, state),
        ]);
    }

    /// Type `text` as keystrokes. Letters, digits and the space carry their
    /// virtual key; every other character travels as its Unicode character
    /// alone — a punctuation character's code is NOT a virtual-key code
    /// (`-` is 0x2D, the Insert key) and the editor would drop it.
    pub fn type_text(&self, text: &str) {
        for ch in text.chars() {
            let (key, state) = match ch {
                'a'..='z' => ((ch as u8 - b'a' + b'A') as u16, 0),
                'A'..='Z' => (ch as u16, SHIFT_PRESSED),
                '0'..='9' | ' ' => (ch as u16, 0),
                _ => (0, 0),
            };
            let scan = if key == 0 {
                0
            } else {
                u16::try_from(unsafe { MapVirtualKeyW(key as u32, MAPVK_VK_TO_VSC) }).unwrap_or(0)
            };
            self.send(&[
                record(true, key, scan, ch as u16, state),
                record(false, key, scan, ch as u16, state),
            ]);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// F2: the AutoScript editor.
    pub fn f2(&self) {
        self.press(VK_F2, 0x3C, 0, 0);
    }

    /// Ctrl+Enter: run the editor's buffer.
    pub fn ctrl_enter(&self) {
        self.press(VK_RETURN, 0x1C, b'\r' as u16, LEFT_CTRL_PRESSED);
    }

    /// Enter.
    pub fn enter(&self) {
        self.press(VK_RETURN, 0x1C, b'\r' as u16, 0);
    }

    /// Ctrl+C, the key press.
    pub fn ctrl_c(&self) {
        self.press(VK_C, 0x2E, 0x03, LEFT_CTRL_PRESSED);
    }

    /// Submit `script` through the editor: F2, the text, Ctrl+Enter. The
    /// editor is up once its hint line is on screen (`Esc 取消退出` is the
    /// live editor's bottom border; the echo box after a run has no hints).
    pub fn submit(&self, script: &str) {
        self.f2();
        assert!(
            self.wait_until(|screen| screen.contains("Esc ")),
            "the editor did not open:\n{}",
            self.screen()
        );
        self.type_text(script);
        std::thread::sleep(Duration::from_millis(80));
        self.ctrl_enter();
    }

    /// End the process without a graceful exit (no history is written) and
    /// join the caller's own console again.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        unsafe {
            if self.exit_code().is_none() {
                TerminateProcess(self.process, 1);
                WaitForSingleObject(self.process, INFINITE);
            }
            CloseHandle(self.conin);
            CloseHandle(self.conout);
            CloseHandle(self.process);
            FreeConsole();
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// A test that panics still ends its  and gets its console back.
impl Drop for ConsoleChild {
    fn drop(&mut self) {
        self.close();
    }
}

fn open(name: &str, access: u32) -> HANDLE {
    let handle = unsafe {
        CreateFileW(
            wide(name).as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            0 as HANDLE,
        )
    };
    assert_ne!(
        handle,
        INVALID_HANDLE_VALUE,
        "open {name}: {}",
        std::io::Error::last_os_error()
    );
    handle
}

/// A throwaway directory tree for one test.
pub struct Scratch {
    pub root: PathBuf,
    pub cwd: PathBuf,
    pub trace: PathBuf,
}

impl Scratch {
    pub fn new(tag: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!(
            "ash-repl-{tag}-{}-{nanos}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&cwd).expect("create cwd");
        let trace = root.join("engine-trace.log");
        Self { root, cwd, trace }
    }

    /// The environment the child runs with: the engine trace always points
    /// at the scratch tree (set here, so a parent value never leaks in).
    pub fn env(&self) -> Vec<(String, String)> {
        vec![(
            "ASH_ENGINE_TRACE".to_string(),
            self.trace.to_string_lossy().into_owned(),
        )]
    }

    /// The engine-dispatch records written so far, one per line.
    pub fn trace(&self) -> Vec<String> {
        std::fs::read_to_string(&self.trace)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The `ash` binary cargo built for these tests.
pub fn ash_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ash"))
}
