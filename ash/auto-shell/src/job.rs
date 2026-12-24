//! Job control for ASH shell.
//!
//! Provides background execution (`cmd &`), job listing (`jobs`),
//! foreground bring-back (`fg`), and background resume (`bg`).
//! Cross-platform: Windows uses SuspendThread/ResumeThread,
//! Unix uses SIGTSTP/SIGCONT.

use miette::{miette, Result};
use std::collections::HashMap;
use std::process::Child;

/// State of a background or stopped job.
#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    /// Job is running in the background.
    Running,
    /// Job was stopped (suspended) and is waiting to be resumed.
    Stopped,
    /// Job has finished. Will be cleaned up on next `jobs` call.
    Done,
}

/// A shell job — a child process tracked by the job manager.
pub struct Job {
    pub id: u32,
    pub command: String,
    pub child: Child,
    pub state: JobState,
    #[cfg(windows)]
    job_object: Option<platform::WindowsJobObject>,
}

/// A job removed from the manager for foreground execution (PLAN-095).
/// Preserves its original `id` and platform handle so a subsequent Ctrl+Z
/// can re-insert it under the same job ID.
pub struct ForegroundJob {
    pub id: u32,
    pub command: String,
    pub child: Child,
    #[cfg(windows)]
    job_object: Option<platform::WindowsJobObject>,
}

/// Manages all background and stopped jobs.
pub struct JobManager {
    jobs: HashMap<u32, Job>,
    next_id: u32,
}

impl JobManager {
    pub fn new() -> Self {
        Self {
            jobs: HashMap::new(),
            next_id: 1,
        }
    }

    /// Register a new background job. Returns its job ID.
    pub fn add(&mut self, command: String, child: Child) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        #[cfg(windows)]
        let job_object = platform::WindowsJobObject::attach(&child);
        self.jobs.insert(
            id,
            Job {
                id,
                command,
                child,
                state: JobState::Running,
                #[cfg(windows)]
                job_object,
            },
        );
        id
    }

    /// Register an already-suspended child process as a `Stopped` job (PLAN-095).
    pub fn add_stopped(&mut self, command: String, child: Child) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        #[cfg(windows)]
        let job_object = platform::WindowsJobObject::attach(&child);
        #[cfg(windows)]
        if let Some(ref jo) = job_object {
            // `child.id()` was already suspended once by `ash-core` before returning
            // `Suspended(child)`; only suspend any additional descendant processes.
            let root_pid = child.id();
            let extra_pids: Vec<u32> = jo
                .process_ids()
                .into_iter()
                .filter(|&p| p != root_pid)
                .collect();
            if !extra_pids.is_empty() {
                let _ = platform::suspend_pids(&extra_pids);
            }
        }

        self.jobs.insert(
            id,
            Job {
                id,
                command,
                child,
                state: JobState::Stopped,
                #[cfg(windows)]
                job_object,
            },
        );
        id
    }

    /// Take a job out of the manager for foreground execution, resuming it if stopped (PLAN-095).
    pub fn take_for_foreground(&mut self, id: u32) -> Result<ForegroundJob> {
        let state = self
            .jobs
            .get(&id)
            .ok_or_else(|| miette!("fg: job {} not found", id))?
            .state
            .clone();
        if state == JobState::Stopped {
            self.resume_job(id)?;
        }
        let job = self
            .jobs
            .remove(&id)
            .ok_or_else(|| miette!("fg: job {} not found", id))?;
        Ok(ForegroundJob {
            id: job.id,
            command: job.command,
            child: job.child,
            #[cfg(windows)]
            job_object: job.job_object,
        })
    }

    /// Re-insert a foregrounded job as `Stopped` under its original job ID (PLAN-095).
    pub fn reinsert_stopped_job(&mut self, mut fg: ForegroundJob) {
        #[cfg(windows)]
        {
            if fg.job_object.is_none() {
                fg.job_object = platform::WindowsJobObject::attach(&fg.child);
            }
            if let Some(ref jo) = fg.job_object {
                // `fg.child.id()` was already suspended once by `wait_foreground_child`.
                let root_pid = fg.child.id();
                let extra_pids: Vec<u32> = jo
                    .process_ids()
                    .into_iter()
                    .filter(|&p| p != root_pid)
                    .collect();
                if !extra_pids.is_empty() {
                    let _ = platform::suspend_pids(&extra_pids);
                }
            }
        }

        self.jobs.insert(
            fg.id,
            Job {
                id: fg.id,
                command: fg.command,
                child: fg.child,
                state: JobState::Stopped,
                #[cfg(windows)]
                job_object: fg.job_object,
            },
        );
    }

    /// Count active `(running, stopped)` jobs (PLAN-095).
    pub fn counts(&self) -> (usize, usize) {
        let mut running = 0usize;
        let mut stopped = 0usize;
        for job in self.jobs.values() {
            match job.state {
                JobState::Running => running += 1,
                JobState::Stopped => stopped += 1,
                JobState::Done => {}
            }
        }
        (running, stopped)
    }

    /// Get a mutable reference to a job by ID.
    pub fn get_mut(&mut self, id: u32) -> Option<&mut Job> {
        self.jobs.get_mut(&id)
    }

    /// Remove a job by ID (returns it so the caller can wait on it).
    pub fn remove(&mut self, id: u32) -> Option<Job> {
        self.jobs.remove(&id)
    }

    /// Get the most recent job ID (highest number).
    pub fn last_job_id(&self) -> Option<u32> {
        self.jobs.keys().copied().max()
    }

    /// Poll all jobs and update their state. Remove finished jobs.
    /// Returns notifications for newly-finished jobs.
    pub fn reap_finished(&mut self) -> Vec<(u32, String, i32)> {
        let mut finished = Vec::new();
        let mut to_remove = Vec::new();

        for (&id, job) in &mut self.jobs {
            if job.state == JobState::Done {
                continue;
            }
            match job.child.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code().unwrap_or(-1);
                    let cmd = job.command.clone();
                    finished.push((id, cmd, code));
                    to_remove.push(id);
                }
                Ok(None) => {
                    // Still running
                }
                Err(_) => {
                    to_remove.push(id);
                }
            }
        }

        for id in &to_remove {
            self.jobs.remove(id);
        }

        finished
    }

    /// Format the job list for display.
    pub fn format_jobs(&mut self) -> String {
        // Reap finished jobs first
        let finished = self.reap_finished();

        let mut output = String::new();

        // Report newly finished jobs
        for (id, cmd, _code) in &finished {
            output.push_str(&format!("[{}]  Done    {}\n", id, cmd));
        }

        // List remaining jobs
        let mut ids: Vec<u32> = self.jobs.keys().copied().collect();
        ids.sort();

        for id in &ids {
            if let Some(job) = self.jobs.get(id) {
                let state = match job.state {
                    JobState::Running => "Running",
                    JobState::Stopped => "Stopped",
                    JobState::Done => "Done",
                };
                output.push_str(&format!("[{}]  {:<8}{}\n", job.id, state, job.command));
            }
        }

        if output.is_empty() {
            output = "No active jobs.\n".to_string();
        }

        output
    }

    /// Suspend a running job (platform-specific).
    pub fn suspend_job(&mut self, id: u32) -> Result<()> {
        let job = self.jobs.get_mut(&id).ok_or_else(|| miette!("suspend: job {} not found", id))?;
        if job.state != JobState::Running {
            miette::bail!("job {} is not running", id);
        }
        #[cfg(windows)]
        if let Some(ref jo) = job.job_object {
            let pids = jo.process_ids();
            if !pids.is_empty() {
                platform::suspend_pids(&pids)?;
                job.state = JobState::Stopped;
                return Ok(());
            }
        }
        platform::suspend_child(&mut job.child)?;
        job.state = JobState::Stopped;
        Ok(())
    }

    /// Resume a stopped job (platform-specific).
    pub fn resume_job(&mut self, id: u32) -> Result<()> {
        let job = self.jobs.get_mut(&id).ok_or_else(|| miette!("bg: job {} not found", id))?;
        if job.state != JobState::Stopped {
            miette::bail!("job {} is not stopped", id);
        }
        #[cfg(windows)]
        if let Some(ref jo) = job.job_object {
            let pids = jo.process_ids();
            if !pids.is_empty() {
                platform::resume_pids(&pids)?;
                job.state = JobState::Running;
                return Ok(());
            }
        }
        platform::resume_child(&mut job.child)?;
        job.state = JobState::Running;
        Ok(())
    }

    /// Disown a job: detach it from shell tracking (and Windows Job Object `KILL_ON_JOB_CLOSE`).
    pub fn disown(&mut self, id: u32) -> Result<String> {
        let mut job = self
            .jobs
            .remove(&id)
            .ok_or_else(|| miette!("disown: job {} not found", id))?;
        #[cfg(windows)]
        if let Some(ref mut jo) = job.job_object {
            jo.detach();
        }
        Ok(job.command)
    }

    /// Wait for a specific job (or all active jobs if `id` is `None`), returning the last exit code.
    pub fn wait_job(&mut self, id: Option<u32>) -> Result<i32> {
        if let Some(target) = id {
            let mut job = self
                .jobs
                .remove(&target)
                .ok_or_else(|| miette!("wait: job {} not found", target))?;
            let status = job
                .child
                .wait()
                .map_err(|e| miette!("wait: failed waiting on job {}: {}", target, e))?;
            return Ok(status.code().unwrap_or(1));
        }
        let mut ids: Vec<u32> = self.jobs.keys().copied().collect();
        ids.sort();
        let mut last_code = 0i32;
        for jid in ids {
            if let Some(mut job) = self.jobs.remove(&jid) {
                let status = job
                    .child
                    .wait()
                    .map_err(|e| miette!("wait: failed waiting on job {}: {}", jid, e))?;
                last_code = status.code().unwrap_or(1);
            }
        }
        Ok(last_code)
    }

    /// Terminate a background job and remove it.
    pub fn kill_job(&mut self, id: u32) -> Result<String> {
        let mut job = self
            .jobs
            .remove(&id)
            .ok_or_else(|| miette!("kill: job {} not found", id))?;
        #[cfg(windows)]
        if let Some(ref jo) = job.job_object {
            jo.terminate();
        }
        let _ = job.child.kill();
        let _ = job.child.wait();
        Ok(job.command)
    }

    /// Check if there are any active jobs.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Raw read-only access to the jobs map (for iteration in builtins).
    pub fn jobs_raw(&self) -> &HashMap<u32, Job> {
        &self.jobs
    }
}

// ── Platform-specific suspend/resume ────────────────────────

pub(crate) mod platform {
    #[cfg(unix)]
    use miette::miette;
    use miette::Result;
    use std::process::Child;

    /// Windows Job Object wrapper ensuring background job trees are cleaned up
    /// on drop unless explicitly `detach()`ed via `disown`.
    #[cfg(windows)]
    pub struct WindowsJobObject {
        handle: *mut std::ffi::c_void,
        disowned: bool,
    }

    #[cfg(windows)]
    unsafe impl Send for WindowsJobObject {}

    #[cfg(windows)]
    #[repr(C)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[cfg(windows)]
    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[cfg(windows)]
    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[cfg(windows)]
    impl WindowsJobObject {
        const JOB_OBJECT_EXTENDED_LIMIT_INFO: u32 = 9;
        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

        pub fn attach(child: &Child) -> Option<Self> {
            use std::os::windows::io::AsRawHandle;
            extern "system" {
                fn CreateJobObjectW(
                    lpJobAttributes: *mut std::ffi::c_void,
                    lpName: *const u16,
                ) -> *mut std::ffi::c_void;
                fn SetInformationJobObject(
                    hJob: *mut std::ffi::c_void,
                    JobObjectInformationClass: u32,
                    lpJobObjectInformation: *const std::ffi::c_void,
                    cbJobObjectInformationLength: u32,
                ) -> i32;
                fn AssignProcessToJobObject(
                    hJob: *mut std::ffi::c_void,
                    hProcess: *mut std::ffi::c_void,
                ) -> i32;
                fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
            }
            let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
            if handle.is_null() {
                return None;
            }
            let mut info: JobObjectExtendedLimitInformation = unsafe { std::mem::zeroed() };
            info.basic_limit_information.limit_flags = Self::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_info = unsafe {
                SetInformationJobObject(
                    handle,
                    Self::JOB_OBJECT_EXTENDED_LIMIT_INFO,
                    (&info as *const JobObjectExtendedLimitInformation).cast(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                )
            };
            let ok_assign =
                unsafe { AssignProcessToJobObject(handle, child.as_raw_handle() as *mut _) };
            if ok_info == 0 || ok_assign == 0 {
                unsafe { CloseHandle(handle) };
                return None;
            }
            Some(Self {
                handle,
                disowned: false,
            })
        }

        pub fn detach(&mut self) {
            extern "system" {
                fn SetInformationJobObject(
                    hJob: *mut std::ffi::c_void,
                    JobObjectInformationClass: u32,
                    lpJobObjectInformation: *const std::ffi::c_void,
                    cbJobObjectInformationLength: u32,
                ) -> i32;
            }
            let info: JobObjectExtendedLimitInformation = unsafe { std::mem::zeroed() };
            unsafe {
                SetInformationJobObject(
                    self.handle,
                    Self::JOB_OBJECT_EXTENDED_LIMIT_INFO,
                    (&info as *const JobObjectExtendedLimitInformation).cast(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
            }
            self.disowned = true;
        }

        pub fn terminate(&self) {
            extern "system" {
                fn TerminateJobObject(hJob: *mut std::ffi::c_void, uExitCode: u32) -> i32;
            }
            if !self.handle.is_null() {
                unsafe { TerminateJobObject(self.handle, 1) };
            }
        }

        /// Query all process IDs currently belonging to this Windows Job Object.
        pub fn process_ids(&self) -> Vec<u32> {
            const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;
            #[repr(C)]
            struct JobObjectBasicProcessIdList {
                number_of_assigned_processes: u32,
                number_of_process_ids_in_list: u32,
                process_id_list: [usize; 64],
            }
            extern "system" {
                fn QueryInformationJobObject(
                    hJob: *mut std::ffi::c_void,
                    JobObjectInformationClass: u32,
                    lpJobObjectInformation: *mut std::ffi::c_void,
                    cbJobObjectInformationLength: u32,
                    lpReturnLength: *mut u32,
                ) -> i32;
            }
            if self.handle.is_null() {
                return Vec::new();
            }
            let mut list: JobObjectBasicProcessIdList = unsafe { std::mem::zeroed() };
            let mut ret_len = 0u32;
            let ok = unsafe {
                QueryInformationJobObject(
                    self.handle,
                    JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                    (&mut list as *mut JobObjectBasicProcessIdList).cast(),
                    std::mem::size_of::<JobObjectBasicProcessIdList>() as u32,
                    &mut ret_len,
                )
            };
            if ok == 0 {
                return Vec::new();
            }
            let count = (list.number_of_process_ids_in_list as usize).min(64);
            list.process_id_list[..count]
                .iter()
                .map(|&pid| pid as u32)
                .filter(|&pid| pid != 0)
                .collect()
        }
    }

    #[cfg(windows)]
    impl Drop for WindowsJobObject {
        fn drop(&mut self) {
            extern "system" {
                fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
            }
            if !self.handle.is_null() {
                unsafe { CloseHandle(self.handle) };
                self.handle = std::ptr::null_mut();
            }
        }
    }

    /// Suspend all threads of a list of process IDs (Windows).
    #[cfg(windows)]
    pub fn suspend_pids(pids: &[u32]) -> Result<()> {
        if pids.is_empty() {
            return Ok(());
        }
        extern "system" {
            fn OpenThread(dwDesiredAccess: u32, bInheritHandle: i32, dwThreadId: u32) -> *mut std::ffi::c_void;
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
        let mut entry: ThreadEntry = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<ThreadEntry>() as u32;
        let mut suspended = 0u32;
        if unsafe { Thread32First(snapshot, &mut entry) } != 0 {
            loop {
                if pids.contains(&entry.th32OwnerProcessID) && entry.th32ThreadID != 0 {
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
            miette::bail!("no threads found for processes {:?}", pids);
        }
        Ok(())
    }

    /// Resume all threads of a list of process IDs (Windows).
    #[cfg(windows)]
    pub fn resume_pids(pids: &[u32]) -> Result<()> {
        if pids.is_empty() {
            return Ok(());
        }
        extern "system" {
            fn OpenThread(dwDesiredAccess: u32, bInheritHandle: i32, dwThreadId: u32) -> *mut std::ffi::c_void;
            fn ResumeThread(hThread: *mut std::ffi::c_void) -> u32;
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
        let mut entry: ThreadEntry = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<ThreadEntry>() as u32;
        if unsafe { Thread32First(snapshot, &mut entry) } != 0 {
            loop {
                if pids.contains(&entry.th32OwnerProcessID) && entry.th32ThreadID != 0 {
                    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                    if !thread.is_null() {
                        unsafe {
                            ResumeThread(thread);
                            CloseHandle(thread);
                        }
                    }
                }
                entry.dwSize = std::mem::size_of::<ThreadEntry>() as u32;
                if unsafe { Thread32Next(snapshot, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snapshot) };
        Ok(())
    }

    /// Suspend all threads of a child process.
    #[cfg(windows)]
    pub fn suspend_child(child: &mut Child) -> Result<()> {
        suspend_pids(&[child.id()])
    }

    /// Resume all threads of a child process.
    #[cfg(windows)]
    pub fn resume_child(child: &mut Child) -> Result<()> {
        resume_pids(&[child.id()])
    }

    /// Suspend a child process group (Unix: send SIGSTOP to -pgid, fallback to pid).
    #[cfg(unix)]
    pub fn suspend_child(child: &mut Child) -> Result<()> {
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

    /// Resume a child process group (Unix: send SIGCONT to -pgid, fallback to pid).
    #[cfg(unix)]
    pub fn resume_child(child: &mut Child) -> Result<()> {
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        const SIGCONT: i32 = 19;
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )))]
        const SIGCONT: i32 = 18;
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let pid = child.id() as i32;
        let ret = unsafe { kill(-pid, SIGCONT) };
        let ret = if ret != 0 {
            unsafe { kill(pid, SIGCONT) }
        } else {
            ret
        };
        if ret != 0 {
            miette::bail!("failed to resume process {}", child.id());
        }
        Ok(())
    }
}
