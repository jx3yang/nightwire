//! Windows process trees. Each independently stoppable agent owns a separate job.
//! Keep the Job alive through all child I/O. Dropping it ends all descendants.
#![cfg(windows)]

mod search;
pub use search::paths;

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
};

pub const SPAWN_FLAGS: u32 = CREATE_SUSPENDED | CREATE_NO_WINDOW;

pub struct Job(OwnedHandle);

// Takes ownership of a freshly returned process, thread, snapshot or job handle.
unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

impl Job {
    pub fn new() -> io::Result<Self> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: null security attributes give a non-inheritable, unnamed job.
        unsafe {
            let job = owned(CreateJobObjectW(null(), null()))?;
            if SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(job))
        }
    }

    /// Spawn without letting any agent code run before job assignment.
    pub fn spawn(&self, cmd: &mut Command) -> io::Result<Child> {
        let mut child = cmd.creation_flags(SPAWN_FLAGS).spawn()?;
        if let Err(error) = self.attach_and_resume(child.id()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(child)
    }

    /// For asynchronous runtimes: pass only a child just spawned with
    /// SPAWN_FLAGS. Keep the child handle alive and kill it on any error.
    pub fn attach_and_resume(&self, pid: u32) -> io::Result<()> {
        // std::process closes the primary thread handle after CreateProcess.
        // Find that thread again while the child is suspended, then verify
        // ownership on the opened handle before resuming.
        unsafe {
            let process = owned(OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid))?;
            if AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
            let mut row = THREADENTRY32::default();
            row.dwSize = size_of_val(&row) as u32;
            let mut found = Thread32First(snapshot.as_raw_handle(), &mut row);
            while found != 0 {
                if row.th32OwnerProcessID == pid {
                    let thread = owned(OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                        0,
                        row.th32ThreadID,
                    ))?;
                    if GetProcessIdOfThread(thread.as_raw_handle()) == pid {
                        match ResumeThread(thread.as_raw_handle()) {
                            1 => return Ok(()),
                            u32::MAX => return Err(io::Error::last_os_error()),
                            _ => return Err(io::Error::other("Unexpected child suspend count")),
                        }
                    }
                }
                found = Thread32Next(snapshot.as_raw_handle(), &mut row);
            }
        }
        Err(io::Error::other("Suspended child thread not found"))
    }
}
