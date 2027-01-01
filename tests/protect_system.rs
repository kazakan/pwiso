//! `--protect-system` / `Command::protect_system`.
//!
//! Only harmless calls are made for real: setting a system parameter to the value
//! it already has, creating (and closing) a desktop, and testing a display mode
//! with CDS_TEST. Logging off cannot be tried safely; the test reads the job's UI
//! restrictions from inside the program instead.

use std::process::{Command, Output};

const PROBE: &str = r#"
Add-Type -Name U -Namespace W -MemberDefinition @"
[DllImport("user32", SetLastError=true)] public static extern bool SystemParametersInfoW(uint a, uint p, ref uint v, uint f);
[DllImport("user32", SetLastError=true)] public static extern bool SystemParametersInfoW(uint a, uint p, IntPtr v, uint f);
[DllImport("user32", SetLastError=true, CharSet=CharSet.Unicode)] public static extern IntPtr CreateDesktopW(string n, IntPtr d, IntPtr m, uint f, uint a, IntPtr s);
[DllImport("user32")] public static extern bool CloseDesktop(IntPtr h);
[DllImport("user32", CharSet=CharSet.Unicode)] public static extern int ChangeDisplaySettingsW(IntPtr m, uint f);
[DllImport("kernel32")] public static extern bool QueryInformationJobObject(IntPtr j, int c, ref uint i, uint l, IntPtr r);
"@
$beep = [uint32]0; [void][W.U]::SystemParametersInfoW(1, 0, [ref]$beep, 0)
"spi=" + [W.U]::SystemParametersInfoW(2, $beep, [IntPtr]::Zero, 0)
$h = [W.U]::CreateDesktopW("pwiso-test-desktop", 0, 0, 0, 0x10000000, 0)
"desktop=" + ($h -ne [IntPtr]::Zero); if ($h -ne [IntPtr]::Zero) { [void][W.U]::CloseDesktop($h) }
"display=" + [W.U]::ChangeDisplaySettingsW([IntPtr]::Zero, 2)
$ui = [uint32]0; [void][W.U]::QueryInformationJobObject([IntPtr]::Zero, 4, [ref]$ui, 4, 0); "ui=$ui"
"#;

mod common;

/// The probe as a script file (a command line longer than 1024 characters would not start).
fn script(tag: &str, body: &str) -> (common::TempDir, String) {
    let dir = common::TempDir::new(tag);
    let path = dir.0.join("probe.ps1");
    std::fs::write(&path, body).unwrap();
    let path = path.display().to_string();
    (dir, path)
}

fn probe(extra: &[&str]) -> Vec<(String, String)> {
    let (_dir, file) = script("protect", PROBE);
    let o: Output = Command::new(env!("CARGO_BIN_EXE_pwiso"))
        .args(["run", "-q"])
        .args(extra)
        .args(["--", "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &file])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn get<'a>(r: &'a [(String, String)], key: &str) -> &'a str {
    &r.iter().find(|(k, _)| k == key).unwrap_or_else(|| panic!("no {key} in {r:?}")).1
}

const SYSTEMPARAMETERS: u32 = 0x08;
const DISPLAYSETTINGS: u32 = 0x10;
const DESKTOP: u32 = 0x40;
const EXITWINDOWS: u32 = 0x80;

#[test]
fn protected_program_cannot_change_system_settings() {
    let r = probe(&["--protect-system"]);
    assert_eq!(get(&r, "spi"), "False", "SystemParametersInfo set should fail");
    assert_eq!(get(&r, "desktop"), "False", "CreateDesktop should fail");
    assert_ne!(get(&r, "display"), "0", "ChangeDisplaySettings should not succeed");
    let ui: u32 = get(&r, "ui").parse().unwrap();
    let all = SYSTEMPARAMETERS | DISPLAYSETTINGS | DESKTOP | EXITWINDOWS;
    assert_eq!(ui & all, all, "ui restrictions {ui:#x}");
}

#[test]
fn unprotected_program_can() {
    let r = probe(&[]);
    assert_eq!(get(&r, "spi"), "True");
    assert_eq!(get(&r, "desktop"), "True");
    assert_eq!(get(&r, "display"), "0");
    assert_eq!(get(&r, "ui"), "0");
}

#[test]
fn protection_combines_with_the_other_ui_limits() {
    let r = probe(&["--protect-system", "--no-clipboard", "--private-atoms"]);
    let ui: u32 = get(&r, "ui").parse().unwrap();
    // READCLIPBOARD 0x02, WRITECLIPBOARD 0x04, GLOBALATOMS 0x20.
    let all = SYSTEMPARAMETERS | DISPLAYSETTINGS | DESKTOP | EXITWINDOWS | 0x02 | 0x04 | 0x20;
    assert_eq!(ui, all, "ui restrictions {ui:#x}");
}

#[test]
fn library_setter_applies_it() {
    let (_dir, file) = script("protect-lib", &format!("$o = & {{ {PROBE} }}; if ($o -contains 'spi=False') {{ exit 3 }}"));
    let mut child = pwiso::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &file])
        .protect_system(true)
        .spawn()
        .unwrap();
    assert_eq!(child.wait().unwrap(), 3);
}
