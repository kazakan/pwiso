//! `--isolate-windows` / `Command::isolate_windows`: the program cannot use windows
//! of processes outside its tree, while those processes can still use its windows.

mod common;

use common::{unique, TempDir};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

/// A hidden form titled `args[0]` that closes itself after `args[1]` ms.
const FORM: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object Windows.Forms.Form; $f.Text = $args[0]; $f.ShowInTaskbar = $false; $f.WindowState = 'Minimized'
$t = New-Object Windows.Forms.Timer; $t.Interval = [int]$args[1]; $t.add_Tick({ $f.Close() }); $t.Start()
[void]$f.ShowDialog()
"#;

/// Find the window titled `args[0]`, read its title and ask it to close.
const PROBE: &str = r#"
Add-Type -Name U -Namespace W -MemberDefinition @"
[DllImport("user32", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
[DllImport("user32", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
"@
$h = [IntPtr]::Zero
for ($i = 0; $i -lt 100 -and $h -eq [IntPtr]::Zero; $i++) { $h = [W.U]::FindWindowW([NullString]::Value, $args[0]); if ($h -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 100 } }
"found=$($h -ne [IntPtr]::Zero)"
$sb = New-Object Text.StringBuilder 256; [void][W.U]::GetWindowTextW($h, $sb, 256); "text=$sb"
"close=" + [W.U]::PostMessageW($h, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
"#;

struct Scripts {
    _dir: TempDir,
    form: String,
    probe: String,
}

fn scripts() -> Scripts {
    let dir = TempDir::new("windows");
    let write = |name: &str, body: &str| {
        let p = dir.0.join(name);
        std::fs::write(&p, body).unwrap();
        p.display().to_string()
    };
    let (form, probe) = (write("form.ps1", FORM), write("probe.ps1", PROBE));
    Scripts { _dir: dir, form, probe }
}

fn ps_file(file: &str, args: &[&str]) -> Vec<String> {
    ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", file].iter().chain(args).map(|s| s.to_string()).collect()
}

fn pwiso(flags: &[&str], program: &[String]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pwiso"));
    c.args(["run", "-q"]).args(flags).arg("--").args(program);
    c
}

fn parse(o: &Output) -> (String, String, String) {
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let get = |k: &str| out.lines().find_map(|l| l.trim().strip_prefix(k)).unwrap_or_default().to_string();
    (get("found="), get("text="), get("close="))
}

fn outside_form(s: &Scripts, title: &str) -> Child {
    let [exe, rest @ ..] = &ps_file(&s.form, &[title, "30000"])[..] else { unreachable!() };
    Command::new(exe).args(rest).stdout(Stdio::null()).spawn().unwrap()
}

fn exits_within(child: &mut Child, t: Duration) -> bool {
    let end = std::time::Instant::now() + t;
    while std::time::Instant::now() < end {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn isolated_program_cannot_use_an_outside_window() {
    let s = scripts();
    let title = unique("outside");
    let mut form = outside_form(&s, &title);
    let o = pwiso(&["--isolate-windows"], &ps_file(&s.probe, &[&title])).output().unwrap();
    let (found, text, close) = parse(&o);
    // Windows can still be enumerated, but not read or sent messages.
    assert_eq!(found, "True", "{o:?}");
    assert_eq!(text, "", "reading the title should fail: {o:?}");
    assert_eq!(close, "False", "posting WM_CLOSE should fail: {o:?}");
    assert!(!exits_within(&mut form, Duration::from_secs(1)), "the outside window must survive");
    form.kill().unwrap();
    form.wait().unwrap();
}

#[test]
fn program_without_the_flag_can() {
    let s = scripts();
    let title = unique("outside-ok");
    let mut form = outside_form(&s, &title);
    let o = pwiso(&[], &ps_file(&s.probe, &[&title])).output().unwrap();
    let (found, text, close) = parse(&o);
    assert_eq!((found.as_str(), text.as_str(), close.as_str()), ("True", title.as_str(), "True"), "{o:?}");
    assert!(exits_within(&mut form, Duration::from_secs(10)), "WM_CLOSE should have closed the outside form");
}

#[test]
fn outside_processes_can_still_use_the_isolated_programs_windows() {
    let s = scripts();
    let title = unique("inside");
    let mut isolated = pwiso(&["--isolate-windows"], &ps_file(&s.form, &[&title, "30000"])).spawn().unwrap();
    let [exe, rest @ ..] = &ps_file(&s.probe, &[&title])[..] else { unreachable!() };
    let o = Command::new(exe).args(rest).output().unwrap();
    let (found, text, close) = parse(&o);
    assert_eq!((found.as_str(), text.as_str(), close.as_str()), ("True", title.as_str(), "True"), "{o:?}");
    assert!(exits_within(&mut isolated, Duration::from_secs(10)), "closing its window should end the program");
}

#[test]
fn library_setter_applies_it() {
    let s = scripts();
    let title = unique("outside-lib");
    let mut form = outside_form(&s, &title);
    let mut c = pwiso::Command::new("powershell");
    c.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &format!("$o = & '{}' '{title}'; if ($o -contains 'close=False') {{ exit 3 }}", s.probe),
    ]);
    let mut child = c.isolate_windows(true).spawn().unwrap();
    assert_eq!(child.wait().unwrap(), 3);
    form.kill().unwrap();
    form.wait().unwrap();
}
