//! Kill-on-close process jobs (Win32).
//!
//! A job object owns a process *tree*: grandchildren spawned after the process
//! is assigned are contained, and closing the handle terminates everything it
//! owns. Integration plugins are assigned to one before any RPC is sent, so a
//! hung or crashed plugin can never leave a descendant behind.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// An owned kill-on-close job handle.
#[derive(Debug)]
pub struct ProcessJob {
    handle: HANDLE,
}

// The job handle is an owned kernel handle; it may be moved between threads
// (the owner exclusively closes/terminates it).
unsafe impl Send for ProcessJob {}

impl ProcessJob {
    /// Create a kill-on-close job and assign `pid` to it. Returns `None` when
    /// the OS refuses (the caller then falls back to a tree kill).
    pub fn assign(pid: u32) -> Option<Self> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if configured == 0 {
                CloseHandle(job);
                return None;
            }
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                CloseHandle(job);
                return None;
            }
            let assigned = AssignProcessToJobObject(job, process);
            CloseHandle(process);
            if assigned == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self { handle: job })
        }
    }

    /// Terminate every process in the job.
    pub fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.handle, 9);
        }
    }
}

impl Drop for ProcessJob {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}
