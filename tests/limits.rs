//! End-to-end tests of waiting, timeouts, the temp folder and job limits.

mod common;

use common::{ends_within, TempDir};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn pwiso() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pwiso"))
}

fn run(args: &[&str]) -> Output {
    pwiso().args(args).output().expect("start pwiso")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn ps(script: &str) -> [&str; 4] {
    ["powershell", "-NoProfile", "-Command", script]
}

/// Write `body` to a batch file in `dir` and return its path. cmd.exe does not read
/// `\"` the way other programs do, so anything with inner quotes goes in a file.
fn batch(dir: &TempDir, name: &str, body: &str) -> String {
    let path = dir.0.join(name);
    std::fs::write(&path, format!("@echo off\r\n{body}\r\n")).unwrap();
    path.display().to_string()
}

/// A batch file that starts a child writing `late.txt` after a second, and exits at once.
fn launcher(dir: &TempDir) -> (String, std::path::PathBuf) {
    let file = dir.0.join("late.txt");
    let body = format!(r#"start "" /b cmd /c "ping -n 2 127.0.0.1 >nul & echo late> "{}"""#, file.display());
    (batch(dir, "launch.cmd", &body), file)
}

#[test]
fn wait_tree_waits_for_what_the_program_left_running() {
    let dir = TempDir::new("tree");
    let (script, file) = launcher(&dir);
    let o = run(&["run", "-q", "--wait-tree", "--", "cmd", "/c", &script]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "late");
}

#[test]
fn without_wait_tree_leftovers_end_with_the_program() {
    let dir = TempDir::new("no-tree");
    let (script, file) = launcher(&dir);
    let o = run(&["run", "-q", "--", "cmd", "/c", &script]);
    assert!(o.status.success(), "{o:?}");
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!file.exists(), "the left-over child should have been ended with pwiso");
}

#[test]
fn timeout_ends_the_program_and_exits_124() {
    let start = Instant::now();
    let o = run(&["run", "--timeout", "0.5", "--", "cmd", "/c", "ping -n 30 127.0.0.1 >nul"]);
    assert_eq!(o.status.code(), Some(124), "{o:?}");
    assert!(start.elapsed() < Duration::from_secs(10));
    let err = String::from_utf8_lossy(&o.stderr);
    let pid: u32 = err.lines().next().unwrap().strip_prefix("pwiso: pid ").unwrap().parse().unwrap();
    assert!(ends_within(pid, Duration::from_secs(5)));
    assert!(err.contains("timed out"), "{err}");

    let o = run(&["run", "-q", "--timeout", "30", "--", "cmd", "/c", "exit 4"]);
    assert_eq!(o.status.code(), Some(4), "a program that ends in time keeps its exit code");
}

#[test]
fn timeout_with_wait_tree_covers_the_children() {
    let dir = TempDir::new("tree-timeout");
    let script = batch(&dir, "bg.cmd", r#"start "" /b ping -n 30 127.0.0.1 >nul"#);
    let o = run(&["run", "-q", "--wait-tree", "--timeout", "0.5", "--", "cmd", "/c", &script]);
    assert_eq!(o.status.code(), Some(124), "{o:?}");
}

#[test]
fn temp_folder_is_per_instance_and_created() {
    let dir = TempDir::new("temp");
    let temp = dir.0.join("made").join("by-pwiso");
    let o = run(&["run", "-q", "--temp", temp.to_str().unwrap(), "--", "cmd", "/c", r"echo %TEMP%& echo %TMP%& echo x> %TEMP%\f.txt"]);
    assert!(o.status.success(), "{o:?}");
    let t = temp.display().to_string();
    assert_eq!(stdout(&o).lines().map(str::trim).collect::<Vec<_>>(), [&t, &t]);
    assert!(temp.join("f.txt").exists());
}

#[test]
fn memory_limit_makes_big_allocations_fail() {
    let script = "try { $b = [byte[]]::new(512MB); 'allocated' } catch { 'refused' }";
    let o = run(&[&["run", "-q", "--memory-limit", "256M", "--"][..], &ps(script)].concat());
    assert_eq!(stdout(&o).trim(), "refused", "{o:?}");
    let o = run(&[&["run", "-q", "--"][..], &ps(script)].concat());
    assert_eq!(stdout(&o).trim(), "allocated", "{o:?}");
}

#[test]
fn max_processes_stops_the_program_starting_more() {
    let o = run(&["run", "-q", "--max-processes", "1", "--", "cmd", "/c", "cmd /c echo child-ran"]);
    assert!(!stdout(&o).contains("child-ran"), "{o:?}");
    let o = run(&["run", "-q", "--max-processes", "2", "--", "cmd", "/c", "cmd /c echo child-ran"]);
    assert!(stdout(&o).contains("child-ran"), "{o:?}");
}

#[test]
fn cpus_sets_the_affinity() {
    let script = "[Diagnostics.Process]::GetCurrentProcess().ProcessorAffinity";
    let o = run(&[&["run", "-q", "--cpus", "0", "--"][..], &ps(script)].concat());
    assert_eq!(stdout(&o).trim(), "1", "{o:?}");
}

/// CPU time (ms) a PowerShell busy loop gets in `ms` milliseconds of wall time, as
/// "cpu=N wall=M".
fn busy_loop(extra: &[&str], ms: u32) -> (f64, f64) {
    let script = format!(
        "$p = [Diagnostics.Process]::GetCurrentProcess(); $c0 = $p.TotalProcessorTime.TotalMilliseconds; \
         $sw = [Diagnostics.Stopwatch]::StartNew(); while ($sw.ElapsedMilliseconds -lt {ms}) {{ }}; $p.Refresh(); \
         'cpu=' + ($p.TotalProcessorTime.TotalMilliseconds - $c0) + ' wall=' + $sw.ElapsedMilliseconds"
    );
    let o = run(&[&["run", "-q"][..], extra, &["--"], &ps(&script)].concat());
    let out = stdout(&o);
    let num = |key: &str| -> f64 {
        let v = out.split_whitespace().find_map(|w| w.strip_prefix(key)).unwrap_or_else(|| panic!("{o:?}"));
        v.replace(',', ".").parse().unwrap()
    };
    (num("cpu="), num("wall="))
}

#[test]
fn cpu_rate_caps_the_cpu_time() {
    let cpus = std::thread::available_parallelism().unwrap().get() as f64;
    // 1% of the whole machine is 0.01 * cpus of one CPU. Only measurable while that is
    // well below what one busy thread takes on its own.
    if cpus > 30.0 {
        eprintln!("skipped: {cpus} CPUs, a 1% cap is not distinguishable from one busy thread");
        return;
    }
    let (free_cpu, free_wall) = busy_loop(&[], 2000);
    let (capped_cpu, capped_wall) = busy_loop(&["--cpu-rate", "1"], 2000);
    eprintln!("free: {free_cpu} ms CPU in {free_wall} ms; capped at 1%: {capped_cpu} ms CPU in {capped_wall} ms");
    assert!(free_cpu > 0.7 * free_wall, "an uncapped busy loop should use most of one CPU");
    let cap = 0.01 * cpus * capped_wall;
    assert!(capped_cpu < (cap * 3.0).max(0.35 * capped_wall), "capped loop got {capped_cpu} ms CPU; cap is about {cap} ms");
}

/// Reading and writing in one test: the clipboard is one for the whole desktop, and a
/// blocked write still empties it (see README), so the steps must not interleave.
#[test]
fn no_clipboard_blocks_reading_and_writing() {
    let get = [
        "powershell",
        "-NoProfile",
        "-STA",
        "-Command",
        "Add-Type -AssemblyName System.Windows.Forms; 'got=' + [Windows.Forms.Clipboard]::GetText()",
    ];
    let read = |extra: &[&str]| stdout(&run(&[&["run", "-q"][..], extra, &["--"], &get].concat())).trim().to_string();
    // Put a marker on the clipboard from outside (this replaces what is on it).
    let marker = common::unique("clip");
    let set =
        Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &format!("Set-Clipboard -Value '{marker}'")]).output().unwrap();
    assert!(set.status.success(), "{set:?}");

    assert_eq!(read(&["--no-clipboard"]), "got=", "reading is blocked");
    assert_eq!(read(&[]), format!("got={marker}"), "and possible without the flag");

    let write =
        "Add-Type -AssemblyName System.Windows.Forms; try { [Windows.Forms.Clipboard]::SetText('pwiso-test'); 'set' } catch { 'blocked' }";
    let o = run(&["run", "-q", "--no-clipboard", "--", "powershell", "-NoProfile", "-STA", "-Command", write]);
    assert_eq!(stdout(&o).trim(), "blocked", "{o:?}");
    assert_ne!(read(&[]), "got=pwiso-test", "the blocked write must not reach the clipboard");
}
#[test]
fn private_atoms_hide_the_desktops_atoms() {
    // Every desktop has the atoms of the standard clipboard formats and window classes;
    // a private table starts empty, so a well-known global atom name is not found.
    let script = "Add-Type -Name A -Namespace W -MemberDefinition \
        '[DllImport(\"kernel32\", CharSet=CharSet.Unicode)] public static extern ushort GlobalAddAtom(string s); \
         [DllImport(\"kernel32\", CharSet=CharSet.Unicode)] public static extern ushort GlobalFindAtom(string s);'; \
        [W.A]::GlobalFindAtom($env:PWISO_ATOM)";
    let name = common::unique("atom");
    let add = format!("{script}; [void][W.A]::GlobalAddAtom('{name}')");
    // Add the atom from one instance that keeps running, then look for it from others.
    let mut holder = pwiso()
        .args(["run", "-q", "-e", &format!("PWISO_ATOM={name}"), "--"])
        .args(ps(&format!("{add}; Start-Sleep 6")))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let shared = run(&[&["run", "-q", "-e", &format!("PWISO_ATOM={name}"), "--"][..], &ps(script)].concat());
    let private = run(&[&["run", "-q", "--private-atoms", "-e", &format!("PWISO_ATOM={name}"), "--"][..], &ps(script)].concat());
    holder.kill().unwrap();
    let _ = holder.wait();
    assert_ne!(stdout(&shared).trim(), "0", "shared table should see the atom: {shared:?}");
    assert_eq!(stdout(&private).trim(), "0", "{private:?}");
}

#[test]
fn library_process_ids_and_wait_all() {
    let dir = TempDir::new("api-tree");
    let script = batch(&dir, "bg.cmd", r#"start "" /b ping -n 3 127.0.0.1 >nul"#);
    let mut child = pwiso::Command::new("cmd").args(["/c", &script]).spawn().unwrap();
    assert_eq!(child.wait().unwrap(), 0);
    let ids = child.process_ids().unwrap();
    assert!(!ids.is_empty() && !ids.contains(&child.id()), "cmd has exited, its ping is still there: {ids:?}");
    assert_eq!(child.wait_all(Some(Duration::from_millis(100))).unwrap(), None);
    assert_eq!(child.wait_all(Some(Duration::from_secs(20))).unwrap(), Some(0));
    assert!(child.process_ids().unwrap().is_empty());
}

#[test]
fn library_rejects_bad_limits() {
    let mut c = pwiso::Command::new("cmd");
    assert!(c.cpu_rate(0).is_err() && c.cpu_rate(101).is_err() && c.cpu_rate(50).is_ok());
    assert!(c.cpu_affinity(0).is_err() && c.max_processes(0).is_err());
}
