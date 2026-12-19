//! OS-Level Kernel Sandbox Hardening (R5, PLAN-100 Phase 4B).
//!
//! Provides:
//! - Cross-platform `SandboxLimits` & `OsSandboxReport` (`probe_os_sandbox`)
//! - macOS Seatbelt SBPL profile generator (`build_seatbelt_profile`)
//! - Linux Landlock ABI v1 + `setrlimit` pre_exec confinement
//! - Non-Linux Unix `setrlimit` pre_exec resource limits
//! (Windows Job Object memory & active-process limits live in `exec.rs::ProcessTreeGuard`.)

use std::fs;
use std::path::PathBuf;

use ash_core::security::SecurityPolicy;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxLimits {
    pub max_memory_bytes: Option<u64>,
    pub max_processes: Option<u32>,
    pub max_file_size_bytes: Option<u64>,
    pub enforce_os_sandbox: bool,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: None,
            max_processes: None,
            max_file_size_bytes: None,
            enforce_os_sandbox: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsSandboxReport {
    pub platform: String,
    pub mechanisms: Vec<String>,
    pub fs_enforced: bool,
    pub network_enforced: bool,
    pub resource_limits_enforced: bool,
    pub notes: Vec<String>,
}

fn escape_sbpl_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Collect canonicalized writable roots from `SecurityPolicy` when writes are constrained.
pub(crate) fn effective_writable_roots(policy: &SecurityPolicy) -> Vec<PathBuf> {
    if policy.read_only {
        return Vec::new();
    }
    let mut roots = Vec::new();
    if !policy.writable_roots.is_empty() {
        for r in &policy.writable_roots {
            let canon = fs::canonicalize(r).unwrap_or_else(|_| r.clone());
            if let Some(ref sb) = policy.sandbox_dir {
                let canon_sb = fs::canonicalize(sb).unwrap_or_else(|_| sb.clone());
                if !canon.starts_with(&canon_sb) {
                    continue;
                }
            }
            roots.push(canon);
        }
    } else if let Some(ref sb) = policy.sandbox_dir {
        roots.push(fs::canonicalize(sb).unwrap_or_else(|_| sb.clone()));
    }
    roots
}

/// Generate a macOS Seatbelt (SBPL) sandbox profile reflecting `SecurityPolicy`.
pub fn build_seatbelt_profile(policy: &SecurityPolicy) -> String {
    let mut sbpl = String::from("(version 1)\n(allow default)\n");
    if policy.read_only {
        sbpl.push_str("(deny file-write*)\n");
    } else if !policy.writable_roots.is_empty() || policy.sandbox_dir.is_some() {
        sbpl.push_str("(deny file-write*)\n");
        for root in effective_writable_roots(policy) {
            let escaped = escape_sbpl_string(&root.to_string_lossy());
            sbpl.push_str(&format!("(allow file-write* (subpath \"{escaped}\"))\n"));
        }
    }
    if policy.no_network {
        sbpl.push_str("(deny network*)\n");
    }
    sbpl
}

/// Probe active OS-level sandbox mechanisms & resource-limit support for the current platform.
pub fn probe_os_sandbox(policy: &SecurityPolicy, limits: &SandboxLimits) -> OsSandboxReport {
    #[cfg(windows)]
    {
        let mut mechanisms = vec!["windows_job_object_kill_on_close".to_string()];
        if limits.max_memory_bytes.is_some() {
            mechanisms.push("windows_job_memory_limit".to_string());
        }
        if limits.max_processes.is_some() {
            mechanisms.push("windows_job_active_process_limit".to_string());
        }
        let mut notes = vec![
            "Process-tree containment and optional memory/process limits enforced via Win32 Job Objects.".to_string(),
        ];
        if policy.read_only || policy.sandbox_dir.is_some() || !policy.writable_roots.is_empty() {
            notes.push(
                "Built-in commands and AST pre-check enforce path write boundaries; external binaries remain subject to Job Object limits.".to_string(),
            );
        }
        OsSandboxReport {
            platform: "windows".to_string(),
            mechanisms,
            fs_enforced: false,
            network_enforced: false,
            resource_limits_enforced: true,
            notes,
        }
    }

    #[cfg(target_os = "linux")]
    {
        let mut mechanisms = vec!["unix_setpgid".to_string(), "unix_rlimit".to_string()];
        let mut fs_enforced = false;
        let mut notes = Vec::new();
        let abi = probe_linux_landlock_abi();
        if abi > 0 {
            mechanisms.push(format!("linux_landlock_abi_v{abi}"));
            if limits.enforce_os_sandbox
                && (policy.read_only
                    || policy.sandbox_dir.is_some()
                    || !policy.writable_roots.is_empty())
            {
                fs_enforced = true;
            }
        } else {
            notes.push("Landlock ABI not available on this kernel; falling back to rlimit + AST policy.".to_string());
        }
        OsSandboxReport {
            platform: "linux".to_string(),
            mechanisms,
            fs_enforced,
            network_enforced: false,
            resource_limits_enforced: true,
            notes,
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut mechanisms = vec!["unix_setpgid".to_string(), "unix_rlimit".to_string()];
        let has_seatbelt = std::path::Path::new("/usr/bin/sandbox-exec").exists();
        let mut fs_enforced = false;
        let mut network_enforced = false;
        if has_seatbelt && limits.enforce_os_sandbox {
            mechanisms.push("macos_seatbelt_profile".to_string());
            if policy.read_only
                || policy.sandbox_dir.is_some()
                || !policy.writable_roots.is_empty()
            {
                fs_enforced = true;
            }
            if policy.no_network {
                network_enforced = true;
            }
        }
        OsSandboxReport {
            platform: "macos".to_string(),
            mechanisms,
            fs_enforced,
            network_enforced,
            resource_limits_enforced: true,
            notes: Vec::new(),
        }
    }

    #[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
    {
        let _ = (policy, limits);
        OsSandboxReport {
            platform: std::env::consts::OS.to_string(),
            mechanisms: vec!["unix_setpgid".to_string(), "unix_rlimit".to_string()],
            fs_enforced: false,
            network_enforced: false,
            resource_limits_enforced: true,
            notes: Vec::new(),
        }
    }
}

#[cfg(unix)]
fn apply_rlimits(limits: &SandboxLimits) {
    #[repr(C)]
    struct Rlimit {
        rlim_cur: u64,
        rlim_max: u64,
    }
    extern "C" {
        fn setrlimit(resource: i32, rlim: *const Rlimit) -> i32;
    }

    #[cfg(target_os = "linux")]
    const RLIMIT_FSIZE: i32 = 1;
    #[cfg(target_os = "linux")]
    const RLIMIT_NPROC: i32 = 6;
    #[cfg(target_os = "linux")]
    const RLIMIT_AS: i32 = 9;

    #[cfg(target_os = "macos")]
    const RLIMIT_FSIZE: i32 = 1;
    #[cfg(target_os = "macos")]
    const RLIMIT_AS: i32 = 5;
    #[cfg(target_os = "macos")]
    const RLIMIT_NPROC: i32 = 7;

    #[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
    const RLIMIT_FSIZE: i32 = 1;
    #[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
    const RLIMIT_NPROC: i32 = 7;
    #[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
    const RLIMIT_AS: i32 = 10;

    if let Some(mem) = limits.max_memory_bytes {
        let rl = Rlimit {
            rlim_cur: mem,
            rlim_max: mem,
        };
        unsafe {
            let _ = setrlimit(RLIMIT_AS, &rl);
        }
    }
    if let Some(fsize) = limits.max_file_size_bytes {
        let rl = Rlimit {
            rlim_cur: fsize,
            rlim_max: fsize,
        };
        unsafe {
            let _ = setrlimit(RLIMIT_FSIZE, &rl);
        }
    }
    if let Some(nproc) = limits.max_processes {
        let rl = Rlimit {
            rlim_cur: nproc as u64,
            rlim_max: nproc as u64,
        };
        unsafe {
            let _ = setrlimit(RLIMIT_NPROC, &rl);
        }
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_landlock_abi() -> i64 {
    const SYS_LANDLOCK_CREATE_RULESET: i64 = 444;
    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
    extern "C" {
        fn syscall(number: i64, ...) -> i64;
    }
    let ver = unsafe {
        syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            std::ptr::null::<u8>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if ver > 0 {
        ver
    } else {
        0
    }
}

#[cfg(unix)]
pub(crate) struct PreparedUnixSandbox {
    limits: SandboxLimits,
    enable_landlock: bool,
    rw_paths: Vec<std::ffi::CString>,
}

#[cfg(unix)]
pub(crate) fn prepare_unix_sandbox(
    policy: Option<&SecurityPolicy>,
    limits: &SandboxLimits,
) -> PreparedUnixSandbox {
    let mut enable_landlock = false;
    let mut rw_paths = Vec::new();
    if limits.enforce_os_sandbox {
        if let Some(pol) = policy {
            if pol.read_only || pol.sandbox_dir.is_some() || !pol.writable_roots.is_empty() {
                enable_landlock = true;
                for wr in effective_writable_roots(pol) {
                    if let Ok(cstr) = std::ffi::CString::new(wr.as_os_str().as_encoded_bytes()) {
                        rw_paths.push(cstr);
                    }
                }
            }
        }
    }
    PreparedUnixSandbox {
        limits: limits.clone(),
        enable_landlock,
        rw_paths,
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn apply_unix_pre_exec_sandbox(prepared: &PreparedUnixSandbox) {
    apply_rlimits(&prepared.limits);
    if !prepared.enable_landlock {
        return;
    }

    const PR_SET_NO_NEW_PRIVS: i32 = 38;
    const SYS_LANDLOCK_CREATE_RULESET: i64 = 444;
    const SYS_LANDLOCK_ADD_RULE: i64 = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: i64 = 446;
    const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

    const ACCESS_FS_READ: u64 = (1 << 2) | (1 << 3) | (1 << 4); // EXECUTE | READ_FILE | READ_DIR
    const ACCESS_FS_WRITE: u64 = (1 << 1)
        | (1 << 5)
        | (1 << 6)
        | (1 << 7)
        | (1 << 8)
        | (1 << 9)
        | (1 << 10)
        | (1 << 11)
        | (1 << 12);
    const ACCESS_FS_ALL: u64 = ACCESS_FS_READ | ACCESS_FS_WRITE;

    #[repr(C)]
    struct LandlockRulesetAttr {
        handled_access_fs: u64,
    }
    #[repr(C)]
    struct LandlockPathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    extern "C" {
        fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
        fn syscall(number: i64, ...) -> i64;
        fn open(pathname: *const std::ffi::c_char, flags: i32, ...) -> i32;
        fn close(fd: i32) -> i32;
    }
    const O_PATH: i32 = 0o10000000;
    const O_CLOEXEC: i32 = 0o2000000;
    const ROOT_PATH: &[u8] = b"/\0";

    unsafe {
        if prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            return;
        }
        let attr = LandlockRulesetAttr {
            handled_access_fs: ACCESS_FS_ALL,
        };
        let ruleset_fd = syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            &attr as *const LandlockRulesetAttr,
            std::mem::size_of::<LandlockRulesetAttr>(),
            0u32,
        ) as i32;
        if ruleset_fd < 0 {
            return;
        }

        let add_raw_rule = |path_ptr: *const std::ffi::c_char, access: u64| {
            let fd = open(path_ptr, O_PATH | O_CLOEXEC);
            if fd >= 0 {
                let rule = LandlockPathBeneathAttr {
                    allowed_access: access,
                    parent_fd: fd,
                };
                let _ = syscall(
                    SYS_LANDLOCK_ADD_RULE,
                    ruleset_fd,
                    LANDLOCK_RULE_PATH_BENEATH,
                    &rule as *const LandlockPathBeneathAttr,
                    0u32,
                );
                close(fd);
            }
        };

        add_raw_rule(ROOT_PATH.as_ptr().cast(), ACCESS_FS_READ);
        for wr in &prepared.rw_paths {
            add_raw_rule(wr.as_ptr(), ACCESS_FS_ALL);
        }

        let _ = syscall(SYS_LANDLOCK_RESTRICT_SELF, ruleset_fd, 0u32);
        close(ruleset_fd);
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn apply_unix_pre_exec_sandbox(prepared: &PreparedUnixSandbox) {
    apply_rlimits(&prepared.limits);
}
