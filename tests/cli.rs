//! End-to-end tests of the `pwiso` command: they start real processes in new
//! logon sessions, so they need the Secondary Logon service (seclogon), which is
//! on by default.

mod common;

use common::{ends_within, fake_device, unique, TempDir};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

fn pwiso() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pwiso"))
}

fn run(args: &[&str]) -> std::process::Output {
    pwiso().args(args).output().expect("start pwiso")
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn exit_code_passes_through() {
    let o = run(&["run", "-q", "--", "cmd", "/c", "exit 7"]);
    assert_eq!(o.status.code(), Some(7), "{o:?}");
    let o = run(&["run", "-q", "--", "cmd", "/c", "exit 0"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
}

#[test]
fn prints_the_pid_unless_quiet() {
    let o = run(&["run", "--", "cmd", "/c", "exit 0"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("pwiso: pid "), "{err}");
    let o = run(&["run", "-q", "--", "cmd", "/c", "exit 0"]);
    assert!(o.stderr.is_empty(), "{o:?}");
}

#[test]
fn stdin_stdout_and_stderr_pass_through() {
    let mut child = pwiso().args(["run", "-q", "--", "findstr", "keep"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"keep this\ndrop this\nkeep that\n").unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(stdout(&o).lines().collect::<Vec<_>>(), ["keep this", "keep that"]);

    let o = run(&["run", "-q", "--", "cmd", "/c", "echo to-stderr 1>&2"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("to-stderr"), "{o:?}");
}

#[test]
fn env_and_working_directory() {
    let dir = TempDir::new("cwd");
    let o = run(&[
        "run",
        "-q",
        "-e",
        "PWISO_GREETING=hello there",
        "-C",
        dir.0.to_str().unwrap(),
        "--",
        "cmd",
        "/c",
        "echo %PWISO_GREETING%& cd",
    ]);
    let out = stdout(&o);
    let lines: Vec<_> = out.lines().map(str::trim).collect();
    assert_eq!(lines[0], "hello there");
    assert_eq!(std::fs::canonicalize(lines[1]).unwrap(), std::fs::canonicalize(&dir.0).unwrap());

    // Default: pwiso's own working directory, not System32.
    let o = pwiso().args(["run", "-q", "--", "cmd", "/c", "cd"]).current_dir(&dir.0).output().unwrap();
    assert_eq!(std::fs::canonicalize(stdout(&o).trim()).unwrap(), std::fs::canonicalize(&dir.0).unwrap());
}

#[test]
fn arguments_with_spaces_and_quotes_arrive_intact() {
    // `where` would be simpler, but findstr /c: shows the argument exactly.
    let mut child = pwiso()
        .args(["run", "-q", "--", "findstr", "/c:two words \"quoted\""])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"x two words \"quoted\" y\ntwo words\n").unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(stdout(&o).trim(), "x two words \"quoted\" y");
}

#[test]
fn drive_letter_maps_to_a_folder_for_children_and_grandchildren() {
    let dir = TempDir::new("drive");
    std::fs::write(dir.0.join("marker.txt"), "inside the folder").unwrap();
    let map = format!("Q:={}", dir.0.display());
    let o = run(&["run", "-q", "-m", &map, "--", "cmd", "/c", r"type Q:\marker.txt& cmd /c echo from grandchild> Q:\grandchild.txt"]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(stdout(&o).trim(), "inside the folder");
    let written = std::fs::read_to_string(dir.0.join("grandchild.txt")).unwrap();
    assert_eq!(written.trim(), "from grandchild");
}

#[test]
fn mapping_is_invisible_outside() {
    let dir = TempDir::new("outside");
    std::fs::write(dir.0.join("only-in-folder.txt"), "x").unwrap();
    let map = format!("Q:={}", dir.0.display());
    let o = run(&["run", "-q", "-m", &map, "--", "cmd", "/c", r"if exist Q:\only-in-folder.txt (echo yes) else (echo no)"]);
    assert_eq!(stdout(&o).trim(), "yes");
    assert!(!std::path::Path::new(r"Q:\only-in-folder.txt").exists(), "the test process must not see the mapping");
    let o = run(&["run", "-q", "--", "cmd", "/c", r"if exist Q:\only-in-folder.txt (echo yes) else (echo no)"]);
    assert_eq!(stdout(&o).trim(), "no", "a run without the mapping must not see it either");
}

#[test]
fn com_port_maps_to_another_device() {
    let pipe = unique("com8");
    let device = fake_device(&pipe);
    let map = format!(r"COM8=\Device\NamedPipe\{pipe}");
    let o = run(&["run", "-q", "-m", &map, "--", "cmd", "/c", "echo hello device> COM8"]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(device.join().unwrap().trim(), "hello device");
}

#[test]
fn com_port_maps_to_a_real_device() {
    // NUL stands in for a real driver-backed device: opening COM8 opens it.
    let o = run(&["run", "-q", "-m", "COM8=NUL", "--", "cmd", "/c", "echo to the device> COM8 && echo written"]);
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("written"), "{o:?}");
}

#[test]
fn new_console_gives_the_program_its_own_console() {
    let dir = TempDir::new("newcon");
    let file = dir.0.join("ran.txt");
    let o = run(&["run", "-q", "--new-console", "--", "cmd", "/c", &format!("echo on screen& echo ran> {}", file.display())]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "", "output goes to the new console, not to pwiso's stdout");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "ran");
}

#[test]
fn two_instances_run_side_by_side_with_their_own_folders() {
    let (a, b) = (TempDir::new("inst-a"), TempDir::new("inst-b"));
    let spawn = |dir: &TempDir, id: &str| {
        pwiso()
            .args(["run", "-q", "-m", &format!("Q:={}", dir.0.display()), "-e", &format!("ID={id}"), "--", "cmd", "/c"])
            .arg(r"ping -n 2 127.0.0.1 >nul & echo %ID%> Q:\id.txt")
            .spawn()
            .unwrap()
    };
    let (mut pa, mut pb) = (spawn(&a, "first"), spawn(&b, "second"));
    assert!(pa.wait().unwrap().success() && pb.wait().unwrap().success());
    assert_eq!(std::fs::read_to_string(a.0.join("id.txt")).unwrap().trim(), "first");
    assert_eq!(std::fs::read_to_string(b.0.join("id.txt")).unwrap().trim(), "second");
}

#[test]
fn killing_pwiso_ends_the_program() {
    let mut p = pwiso().args(["run", "--", "cmd", "/c", "ping -n 120 127.0.0.1 >nul"]).stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(p.stderr.take().unwrap()).read_line(&mut line).unwrap();
    let pid: u32 = line.trim().strip_prefix("pwiso: pid ").expect(&line).parse().unwrap();
    assert!(!ends_within(pid, Duration::from_millis(300)), "program ended on its own");
    p.kill().unwrap();
    p.wait().unwrap();
    assert!(ends_within(pid, Duration::from_secs(10)), "program {pid} still running after pwiso was killed");
}

#[test]
fn own_errors_exit_with_125() {
    for args in [&["run", "--map", "Q:", "--", "cmd"][..], &["run", "cmd"], &["nope"], &["run", "--", r"C:\no\such\program.exe"]] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(125), "{args:?}: {o:?}");
        assert!(String::from_utf8_lossy(&o.stderr).starts_with("pwiso: "), "{args:?}: {o:?}");
    }
    let o = run(&["run", "-m", r"Q:=C:\no\such\folder\pwiso", "--", "cmd"]);
    assert_eq!(o.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&o.stderr).contains("does not exist"), "{o:?}");
}

#[test]
fn help_and_version() {
    let o = run(&["--help"]);
    assert!(o.status.success() && stdout(&o).contains("usage: pwiso run"));
    let o = run(&["--version"]);
    assert_eq!(stdout(&o).trim(), format!("pwiso {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_mapping_can_hide_a_drive_that_exists() {
    let dir = TempDir::new("hide-c");
    std::fs::write(dir.0.join("marker.txt"), "not the real C:").unwrap();
    let cmd = std::env::var("ComSpec").unwrap();
    let o = run(&["run", "-q", "-m", &format!("C:={}", dir.0.display()), "--", &cmd, "/c", r"type C:\marker.txt"]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(stdout(&o).trim(), "not the real C:");
}

#[test]
fn two_names_can_swap() {
    let (a, b) = (TempDir::new("swap-a"), TempDir::new("swap-b"));
    std::fs::write(a.0.join("which.txt"), "a").unwrap();
    std::fs::write(b.0.join("which.txt"), "b").unwrap();
    // P: -> a, Q: -> b, then a second run with the targets the other way round:
    // targets are resolved globally, so the links never chain into each other.
    let o = run(&[
        "run",
        "-q",
        "-m",
        &format!("P:={}", b.0.display()),
        "-m",
        &format!("Q:={}", a.0.display()),
        "--",
        "cmd",
        "/c",
        r"type P:\which.txt Q:\which.txt 2>nul",
    ]);
    assert_eq!(stdout(&o).trim(), "ba", "{o:?}");
}
