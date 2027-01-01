//! `--no-crash-dialog` / `Command::no_crash_dialog`.
//!
//! Crashes are made with `rundll32 kernel32.dll,DebugBreak` (an unhandled breakpoint
//! exception, 0x80000003). Only runs with the flag crash for real: without it, the
//! crash would put an error dialog on the desktop of whoever runs the tests.

mod common;

use std::process::{Command, Output};
use std::time::{Duration, Instant};

const BREAKPOINT: u32 = 0x8000_0003;
const DIE_ON_UNHANDLED_EXCEPTION: u32 = 0x400;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pwiso")).args(args).output().unwrap()
}

#[test]
fn a_crash_ends_the_program_at_once_with_the_exception_code() {
    let start = Instant::now();
    let o = run(&["run", "-q", "--no-crash-dialog", "--timeout", "60", "--", "rundll32.exe", "kernel32.dll,DebugBreak"]);
    assert_eq!(o.status.code().map(|c| c as u32), Some(BREAKPOINT), "{o:?}");
    assert!(start.elapsed() < Duration::from_secs(30), "took {:?}", start.elapsed());
}

#[test]
fn a_crash_in_a_child_process_ends_it_too() {
    // A batch file, so %errorlevel% is read after rundll32 has ended.
    let dir = common::TempDir::new("crash-child");
    let bat = dir.0.join("crash.cmd");
    std::fs::write(&bat, "@echo off\r\nrundll32.exe kernel32.dll,DebugBreak\r\necho child-exit=%errorlevel%\r\n").unwrap();
    let o = run(&["run", "-q", "--no-crash-dialog", "--timeout", "60", "--", "cmd", "/c", &bat.display().to_string()]);
    assert!(o.status.success(), "{o:?}");
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains(&format!("child-exit={}", BREAKPOINT as i32)), "{out}");
}
#[test]
fn library_setter_applies_it() {
    let start = Instant::now();
    let mut child = pwiso::Command::new("rundll32.exe").arg("kernel32.dll,DebugBreak").no_crash_dialog(true).spawn().unwrap();
    assert_eq!(child.wait_timeout(Duration::from_secs(60)).unwrap(), Some(BREAKPOINT));
    assert!(start.elapsed() < Duration::from_secs(30));
}

/// The job's limit flags, read from inside the program.
fn limit_flags(extra: &[&str]) -> u32 {
    let script = r#"
Add-Type -Name K -Namespace W -MemberDefinition '[DllImport("kernel32")] public static extern bool QueryInformationJobObject(IntPtr j, int c, byte[] i, int l, IntPtr r);'
$b = New-Object byte[] 64; [void][W.K]::QueryInformationJobObject([IntPtr]::Zero, 2, $b, 64, [IntPtr]::Zero)
"flags=" + [BitConverter]::ToUInt32($b, 16)
"#;
    let dir = common::TempDir::new("crash-flags");
    let file = dir.0.join("flags.ps1");
    std::fs::write(&file, script).unwrap();
    let file = file.display().to_string();
    let args = [&["run", "-q"][..], extra, &["--", "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &file]].concat();
    let o = run(&args);
    let out = String::from_utf8_lossy(&o.stdout);
    out.lines().find_map(|l| l.trim().strip_prefix("flags=")).unwrap_or_else(|| panic!("{o:?}")).parse().unwrap()
}

#[test]
fn the_job_carries_the_flag_only_when_asked() {
    assert_ne!(limit_flags(&["--no-crash-dialog"]) & DIE_ON_UNHANDLED_EXCEPTION, 0);
    assert_eq!(limit_flags(&[]) & DIE_ON_UNHANDLED_EXCEPTION, 0);
}
