//! Compatibility entry point for the Python launcher only. Native callers
//! use the library directly and do not need a helper process.
#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::{env, io, os::windows::ffi::OsStrExt, process};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            JobObjects::*, SystemServices::JOB_OBJECT_ASSIGN_PROCESS, Threading::GetCurrentProcess,
        },
    };
    let mut args = env::args_os().skip(1);
    let name = args.next().ok_or_else(|| io::Error::other("Missing job"))?;
    let exe = args
        .next()
        .ok_or_else(|| io::Error::other("Missing executable"))?;
    let name: Vec<u16> = name.encode_wide().chain([0]).collect();
    // Join before creating the agent. The original owner alone retains the
    // job handle, so even a crash between these steps cleans up the tree.
    unsafe {
        let job = OpenJobObjectW(JOB_OBJECT_ASSIGN_PROCESS, 0, name.as_ptr());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let ok = AssignProcessToJobObject(job, GetCurrentProcess());
        let error = io::Error::last_os_error();
        CloseHandle(job);
        if ok == 0 {
            return Err(error);
        }
    }
    let status = process::Command::new(exe).args(args).status()?;
    process::exit(status.code().unwrap_or(1))
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This helper requires Windows.");
    std::process::exit(1);
}
