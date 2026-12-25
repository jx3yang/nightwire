#![cfg(windows)]

use nightwire_jobs::Job;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};

#[test]
fn child_with_grandchild() {
    if std::env::var_os("NW_JOB_TEST_CHILD").is_none() {
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "grandchild"])
        .env("NW_JOB_TEST_GRANDCHILD", "1")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    println!("PID:{}", child.id());
    std::io::stdout().flush().unwrap();
    child.wait().unwrap();
}

#[test]
fn grandchild() {
    if std::env::var_os("NW_JOB_TEST_GRANDCHILD").is_some() {
        thread::sleep(Duration::from_secs(15));
    }
}

fn launch(job: &Job) -> (std::process::Child, OwnedHandle) {
    let mut child = job
        .spawn(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "child_with_grandchild", "--nocapture"])
                .env("NW_JOB_TEST_CHILD", "1")
                .stdout(Stdio::piped()),
        )
        .unwrap();
    let pid = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .find_map(|line| line.unwrap().split_once("PID:")?.1.parse::<u32>().ok())
        .unwrap();
    let grandchild = unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        assert!(!h.is_null());
        OwnedHandle::from_raw_handle(h)
    };
    (child, grandchild)
}

#[test]
fn closing_job_stops_descendants_and_leaves_sibling_tree_alive() {
    let a = Job::new().unwrap();
    let b = Job::new().unwrap();
    let (mut first, first_tree) = launch(&a);
    let (mut second, second_tree) = launch(&b);
    drop(a);
    assert_eq!(
        unsafe { WaitForSingleObject(first_tree.as_raw_handle(), 5000) },
        0
    );
    first.wait().unwrap();
    assert!(second.try_wait().unwrap().is_none());
    assert_eq!(
        unsafe { WaitForSingleObject(second_tree.as_raw_handle(), 0) },
        258
    );
    drop(b);
    assert_eq!(
        unsafe { WaitForSingleObject(second_tree.as_raw_handle(), 5000) },
        0
    );
    second.wait().unwrap();
}
