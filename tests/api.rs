//! Tests of the library API (`pwiso::Command`).

mod common;

use common::{ends_within, fake_device, unique, TempDir};
use pwiso::{Command, Mapping};
use std::time::Duration;

#[test]
fn spawn_wait_and_exit_code() {
    let mut child = Command::new("cmd").args(["/c", "exit 3"]).spawn().unwrap();
    assert!(child.id() > 0);
    assert_eq!(child.wait().unwrap(), 3);
    assert_eq!(child.try_wait().unwrap(), Some(3));
}

#[test]
fn kill_ends_the_program() {
    let mut child = Command::new("cmd").args(["/c", "ping -n 120 127.0.0.1 >nul"]).spawn().unwrap();
    assert_eq!(child.try_wait().unwrap(), None);
    child.kill().unwrap();
    assert_eq!(child.wait().unwrap(), 1);
}

#[test]
fn dropping_the_child_ends_the_program() {
    let child = Command::new("cmd").args(["/c", "ping -n 120 127.0.0.1 >nul"]).spawn().unwrap();
    let pid = child.id();
    drop(child);
    assert!(ends_within(pid, Duration::from_secs(10)));
}

#[test]
fn folder_and_device_mappings() {
    let dir = TempDir::new("api");
    let pipe = unique("api_com");
    let device = fake_device(&pipe);
    let mut child = Command::new("cmd")
        .args(["/c", r"echo via drive> Q:\out.txt& echo via port> com8"])
        .map(Mapping::folder("Q:", &dir.0).unwrap())
        .map(Mapping::nt_path("COM8", &format!(r"\Device\NamedPipe\{pipe}")).unwrap())
        .spawn()
        .unwrap();
    assert_eq!(child.wait().unwrap(), 0);
    assert_eq!(std::fs::read_to_string(dir.0.join("out.txt")).unwrap().trim(), "via drive");
    assert_eq!(device.join().unwrap().trim(), "via port");
}

#[test]
fn spawn_error_names_the_program() {
    let err = Command::new(r"C:\no\such\program.exe").spawn().unwrap_err();
    assert!(err.to_string().contains(r"C:\no\such\program.exe"), "{err}");
    assert_eq!(err.raw_os_error(), Some(2));
}
