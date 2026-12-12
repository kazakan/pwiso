#![allow(dead_code)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, PIPE_ACCESS_INBOUND};
use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

/// A fresh empty folder under the temp dir, removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("pwiso-test-{}-{}-{tag}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

pub fn unique(tag: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("pwiso_test_{}_{}_{tag}", std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

/// A named pipe `\\.\pipe\<name>` standing in for a serial device: accepts one
/// client and returns everything it wrote.
pub fn fake_device(name: &str) -> std::thread::JoinHandle<String> {
    let path: Vec<u16> = OsStr::new(&format!(r"\\.\pipe\{name}")).encode_wide().chain(Some(0)).collect();
    let pipe = unsafe { CreateNamedPipeW(path.as_ptr(), PIPE_ACCESS_INBOUND, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 0, 4096, 0, std::ptr::null()) };
    assert_ne!(pipe, INVALID_HANDLE_VALUE, "CreateNamedPipeW: {}", std::io::Error::last_os_error());
    let pipe = pipe as usize;
    std::thread::spawn(move || {
        let pipe = pipe as _;
        unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut n = 0u32;
            let ok = unsafe { ReadFile(pipe, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
            if ok == 0 || n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n as usize]);
        }
        unsafe { CloseHandle(pipe) };
        String::from_utf8_lossy(&got).into_owned()
    })
}

/// True if process `pid` has ended (or never existed) within `timeout`.
pub fn ends_within(pid: u32, timeout: Duration) -> bool {
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        return true;
    }
    let r = unsafe { WaitForSingleObject(h, timeout.as_millis() as u32) };
    unsafe { CloseHandle(h) };
    r == WAIT_OBJECT_0
}
