//! Platform-specific Ctrl+C protection during external command execution.
//!
//! When ASH runs an external command, Ctrl+C should:
//! - Reach the child process (so the user can interrupt it)
//! - NOT kill ASH itself (so the shell continues after the child exits)
//!
//! This module provides a RAII guard (`CtrlCGuard`) that temporarily
//! protects ASH from Ctrl+C while allowing the child to receive it.
//!
//! PLAN-084 T-03: an interactive `av` run is protected the same way
//! (`AvRunGuard`), and the Ctrl+C handler raises the run's cancel flag. The
//! run's host callback is not interrupted by itself — the child process gets
//! the console event on its own and exits; the executor sees the flag once
//! the callback returns (auto-lang PLAN-1157 §5.3).

use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

/// Global flag: when true, ASH ignores Ctrl+C.
static IGNORE_CTRL_C: AtomicBool = AtomicBool::new(false);

/// True while an interactive `av` run is in flight: ASH ignores Ctrl+C.
static AV_RUNNING: AtomicBool = AtomicBool::new(false);

/// The cancel flag of the `av` run in flight, if any (`null` when none).
/// Registered only by [`AvRunGuard`], which clears it before its borrow of
/// the flag ends.
static CANCEL: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());

fn set_cancel_flag(flag: Option<&AtomicBool>) {
    let pointer = flag.map_or(std::ptr::null_mut(), |flag| {
        flag as *const AtomicBool as *mut AtomicBool
    });
    CANCEL.store(pointer, Ordering::SeqCst);
}

fn raise_cancel_flag() {
    let flag = CANCEL.load(Ordering::SeqCst);
    if !flag.is_null() {
        // SAFETY: registered by `AvRunGuard::new`, which keeps the flag
        // borrowed until its `drop` has cleared the registration.
        unsafe { (*flag).store(true, Ordering::SeqCst) };
    }
}

/// Whether the interactive `av` run in flight has its cancel flag raised —
/// a Ctrl+C reached the shell while it was executing. False when no such
/// run is in flight, so the command paths of the prompt and the CLI keep
/// their platform fallbacks. Called on the run's thread (from a host
/// callback's command path), where the run's guard is still alive.
pub fn run_cancelled() -> bool {
    if !AV_RUNNING.load(Ordering::SeqCst) {
        return false;
    }
    let flag = CANCEL.load(Ordering::SeqCst);
    // SAFETY: registered by `AvRunGuard::new` on this thread and cleared by
    // its `drop` on this thread, which cannot have run yet; the Ctrl+C
    // handler's thread only stores into the flag.
    !flag.is_null() && unsafe { (*flag).load(Ordering::SeqCst) }
}

/// While alive: an interactive `av` run is in flight — ASH survives Ctrl+C,
/// and the flag is raised by it. Unlike [`CtrlCGuard`], this holds across
/// the guard the single-command path takes around each host callback.
pub struct AvRunGuard<'a> {
    flag: &'a AtomicBool,
}

impl<'a> AvRunGuard<'a> {
    pub fn new(flag: &'a AtomicBool) -> Self {
        set_cancel_flag(Some(flag));
        AV_RUNNING.store(true, Ordering::SeqCst);
        AvRunGuard { flag }
    }

    /// The flag the run polls.
    pub fn flag(&self) -> &AtomicBool {
        self.flag
    }
}

impl Drop for AvRunGuard<'_> {
    fn drop(&mut self) {
        set_cancel_flag(None);
        AV_RUNNING.store(false, Ordering::SeqCst);
    }
}

// ── Platform-specific implementation ────────────────────────────

#[cfg(windows)]
mod platform {
    use super::{raise_cancel_flag, AV_RUNNING, IGNORE_CTRL_C};
    use std::sync::atomic::Ordering;

    // Raw Windows API types
    type BOOL = i32;
    type DWORD = u32;

    // Handler routine callback signature
    #[allow(non_camel_case_types)]
    type PHANDLER_ROUTINE = Option<unsafe extern "system" fn(DWORD) -> BOOL>;

    extern "system" {
        fn SetConsoleCtrlHandler(HandlerRoutine: PHANDLER_ROUTINE, Add: BOOL) -> BOOL;
    }

    const CTRL_C_EVENT: DWORD = 0;
    const CTRL_BREAK_EVENT: DWORD = 1;

    /// Console handler that swallows Ctrl+C while a command or an `av` run
    /// is in flight.
    ///
    /// Returns TRUE (handled) during command execution → ASH survives.
    /// Returns FALSE otherwise → default handler (or crossterm's) runs.
    unsafe extern "system" fn ctrl_handler(ctrl_type: DWORD) -> BOOL {
        if ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT {
            raise_cancel_flag();
            if IGNORE_CTRL_C.load(Ordering::SeqCst) || AV_RUNNING.load(Ordering::SeqCst) {
                return 1; // TRUE — handled, don't terminate
            }
        }
        0 // FALSE — let next handler decide
    }

    /// One-time initialization. Call once at startup before any commands.
    pub fn init() {
        unsafe {
            SetConsoleCtrlHandler(Some(ctrl_handler), 1);
        }
    }

    /// RAII guard: while alive, ASH ignores Ctrl+C.
    pub struct CtrlCGuard;

    impl CtrlCGuard {
        pub fn new() -> Self {
            IGNORE_CTRL_C.store(true, Ordering::SeqCst);
            CtrlCGuard
        }
    }

    impl Drop for CtrlCGuard {
        fn drop(&mut self) {
            IGNORE_CTRL_C.store(false, Ordering::SeqCst);
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::IGNORE_CTRL_C;
    use std::sync::atomic::Ordering;

    // POSIX signal constants (all Unix flavors)
    const SIGINT: i32 = 2;

    // Raw libc FFI — avoids adding `libc` as a dependency
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }

    const SIG_DFL: usize = 0;

    /// SIGINT handler: catches Ctrl+C during command execution.
    ///
    /// When IGNORE_CTRL_C is true, the signal is silently caught
    /// (ASH survives, child handles its own SIGINT). When an `av` run is in
    /// flight, its cancel flag is raised. Otherwise, it restores default
    /// behavior and re-raises so the process terminates as usual.
    extern "C" fn sigint_handler(_sig: i32) {
        super::raise_cancel_flag();
        if IGNORE_CTRL_C.load(Ordering::SeqCst) || super::AV_RUNNING.load(Ordering::SeqCst) {
            // Silently catch — ASH survives, child handles its own SIGINT
        } else {
            // Not during command execution — restore default and re-raise
            unsafe {
                signal(SIGINT, SIG_DFL);
                raise(SIGINT);
            }
        }
    }

    extern "C" {
        fn raise(sig: i32) -> i32;
    }

    /// One-time initialization. Call once at startup.
    pub fn init() {
        unsafe {
            signal(SIGINT, sigint_handler as *const () as usize);
        }
    }

    /// RAII guard: while alive, ASH catches and ignores SIGINT.
    pub struct CtrlCGuard;

    impl CtrlCGuard {
        pub fn new() -> Self {
            IGNORE_CTRL_C.store(true, Ordering::SeqCst);
            CtrlCGuard
        }
    }

    impl Drop for CtrlCGuard {
        fn drop(&mut self) {
            IGNORE_CTRL_C.store(false, Ordering::SeqCst);
        }
    }
}

pub use platform::{init, CtrlCGuard};

// ── Foreground Ctrl+Z / Ctrl+C job control requests (PLAN-095) ──────────

static SUSPEND_REQUESTED: AtomicBool = AtomicBool::new(false);
static INTERRUPT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Request suspension (Ctrl+Z) of the currently executing foreground child.
pub fn request_suspend() {
    SUSPEND_REQUESTED.store(true, Ordering::SeqCst);
}

/// Atomically consume a pending suspend request.
pub fn take_suspend_request() -> bool {
    SUSPEND_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Clear any pending suspend request.
pub fn clear_suspend_request() {
    SUSPEND_REQUESTED.store(false, Ordering::SeqCst);
}

/// Request interruption (Ctrl+C) of the currently executing tailed child.
pub fn request_interrupt() {
    INTERRUPT_REQUESTED.store(true, Ordering::SeqCst);
}

/// Atomically consume a pending interrupt request.
pub fn take_interrupt_request() -> bool {
    INTERRUPT_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Clear any pending interrupt request.
pub fn clear_interrupt_request() {
    INTERRUPT_REQUESTED.store(false, Ordering::SeqCst);
}

/// Initialize interactive job control signals (Unix: ignore SIGTSTP/SIGTTIN/SIGTTOU
/// in the shell process so background/foreground tty handoffs never suspend ASH).
pub fn init_job_control() {
    #[cfg(unix)]
    {
        const SIG_IGN: usize = 1;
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
        extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        unsafe {
            signal(SIGTSTP, SIG_IGN);
            signal(SIGTTIN, SIG_IGN);
            signal(SIGTTOU, SIG_IGN);
        }
    }
}
