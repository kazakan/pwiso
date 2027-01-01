//! Test accounts: `pwiso accounts ...`, `--account`, `--grant`.
//!
//! Each test uses its own account store (`PWISO_ACCOUNT_STORE`), so nothing here
//! touches the store of whoever runs the tests.
//!
//! The end-to-end test creates real Windows accounts, so it needs an administrator and
//! runs only with `PWISO_ACCOUNT_TESTS=1` (set in CI, whose runner is an administrator).
//! It removes the accounts it made, also when it fails.

mod common;

use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn pwiso(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pwiso")).env("PWISO_ACCOUNT_STORE", store).args(args).output().unwrap()
}

fn text(o: &Output) -> (String, String) {
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn is_admin() -> bool {
    // `net session` needs an administrator and changes nothing.
    Command::new("net").arg("session").output().is_ok_and(|o| o.status.success())
}

#[test]
fn empty_store_lists_nothing_and_cannot_run() {
    let store = common::TempDir::new("acct-empty");
    let o = pwiso(&store.0, &["accounts", "list"]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(text(&o).0, "");
    let o = pwiso(&store.0, &["run", "-q", "--account", "any", "--", "cmd", "/c", "exit 0"]);
    assert_eq!(o.status.code(), Some(125));
    assert!(text(&o).1.contains("no test accounts"), "{o:?}");
}

#[test]
fn unknown_account_is_reported() {
    let store = common::TempDir::new("acct-unknown");
    let o = pwiso(&store.0, &["run", "-q", "--account", "nobody-here", "--", "cmd", "/c", "exit 0"]);
    assert_eq!(o.status.code(), Some(125));
    assert!(text(&o).1.contains("no stored password for test account `nobody-here`"), "{o:?}");
}

#[test]
fn accounts_in_use_are_shown_and_skipped() {
    let store = common::TempDir::new("acct-lease");
    for n in ["fake-1", "fake-2"] {
        std::fs::write(store.0.join(format!("{n}.dpapi")), b"not dpapi").unwrap();
    }
    // Hold fake-1 the way a running pwiso does.
    let held = OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(store.0.join("fake-1.lease")).unwrap();

    let (out, _) = text(&pwiso(&store.0, &["accounts", "list"]));
    assert_eq!(out.lines().collect::<Vec<_>>(), ["fake-1\tin use", "fake-2"]);

    let o = pwiso(&store.0, &["run", "-q", "--account", "fake-1", "--", "cmd", "/c", "exit 0"]);
    assert_eq!(o.status.code(), Some(125));
    assert!(text(&o).1.contains("`fake-1` is in use"), "{o:?}");

    // `any` skips fake-1 and takes fake-2, whose stored password is not DPAPI data.
    let o = pwiso(&store.0, &["run", "-q", "--account", "any", "--", "cmd", "/c", "exit 0"]);
    assert_eq!(o.status.code(), Some(125));
    assert!(text(&o).1.contains("decrypting the password"), "{o:?}");

    let held2 = OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(store.0.join("fake-2.lease")).unwrap();
    let o = pwiso(&store.0, &["run", "-q", "--account", "any", "--", "cmd", "/c", "exit 0"]);
    assert!(text(&o).1.contains("all 2 test accounts are in use"), "{o:?}");
    drop((held, held2));

    let (out, _) = text(&pwiso(&store.0, &["accounts", "list"]));
    assert_eq!(out.lines().collect::<Vec<_>>(), ["fake-1", "fake-2"]);
}

#[test]
fn library_reports_the_same() {
    let store = common::TempDir::new("acct-lib");
    // The library reads the store from the environment of this test process; only this
    // test sets it, and it only reads it through pwiso::accounts below.
    std::env::set_var("PWISO_ACCOUNT_STORE", &store.0);
    assert_eq!(pwiso::accounts::store_dir(), store.0);
    assert!(pwiso::accounts::list().unwrap().is_empty());
    std::fs::write(store.0.join("lib-1.dpapi"), b"x").unwrap();
    let all = pwiso::accounts::list().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name(), "lib-1");
    assert!(!all[0].in_use());
    let err = pwiso::Command::new("cmd").args(["/c", "exit 0"]).account("lib-1").spawn().unwrap_err();
    assert!(err.to_string().contains("decrypting the password"), "{err}");
    std::env::remove_var("PWISO_ACCOUNT_STORE");
}

#[test]
fn create_and_delete_need_an_administrator() {
    if is_admin() {
        eprintln!("skipped: running as administrator");
        return;
    }
    let store = common::TempDir::new("acct-noadmin");
    let o = pwiso(&store.0, &["accounts", "create", "1", "--prefix", "pwno-"]);
    assert_eq!(o.status.code(), Some(125));
    assert!(text(&o).1.contains("run as administrator"), "{o:?}");
    assert_eq!(text(&pwiso(&store.0, &["accounts", "list"])).0, "", "nothing stored for an account that was not made");
}

/// Deletes the accounts with `prefix` from `store` when dropped, so a failing test
/// leaves no accounts behind.
struct Cleanup<'a> {
    store: &'a Path,
    prefix: &'a str,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let o = pwiso(self.store, &["accounts", "delete", "--prefix", self.prefix]);
        eprintln!("cleanup: {}{}", text(&o).0, text(&o).1);
    }
}

fn run_as(store: &Path, account: &str, extra: &[&str], command: &str) -> Output {
    let args = [&["run", "-q", "--account", account, "-C", r"C:\"][..], extra, &["--", "cmd", "/c", command]].concat();
    pwiso(store, &args)
}

fn user_exists(name: &str) -> bool {
    Command::new("net").args(["user", name]).output().unwrap().status.success()
}

#[test]
fn end_to_end_with_real_accounts() {
    if std::env::var_os("PWISO_ACCOUNT_TESTS").is_none() {
        eprintln!("skipped: set PWISO_ACCOUNT_TESTS=1 and run as administrator");
        return;
    }
    assert!(is_admin(), "PWISO_ACCOUNT_TESTS needs an administrator");
    let store = common::TempDir::new("acct-e2e");
    let prefix = "pwt-";
    let _cleanup = Cleanup { store: &store.0, prefix };

    // Create.
    let t = Instant::now();
    let o = pwiso(&store.0, &["accounts", "create", "2", "--prefix", prefix]);
    assert!(o.status.success(), "{o:?}");
    eprintln!("create 2 accounts: {:?}", t.elapsed());
    assert_eq!(text(&o).0.lines().collect::<Vec<_>>(), ["pwt-1", "pwt-2"]);
    assert!(user_exists("pwt-1") && user_exists("pwt-2"));
    // Passwords are stored encrypted, never in the clear.
    let sealed = std::fs::read(store.0.join("pwt-1.dpapi")).unwrap();
    assert!(sealed.len() > 100);
    // Hidden from the sign-in screen.
    let q = Command::new("reg")
        .args(["query", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList", "/v", "pwt-1"])
        .output()
        .unwrap();
    assert!(q.status.success() && String::from_utf8_lossy(&q.stdout).contains("0x0"), "{q:?}");
    // Running create again refreshes them.
    assert!(pwiso(&store.0, &["accounts", "create", "2", "--prefix", prefix]).status.success());

    // Runs as the account; start time.
    for i in 0..3 {
        let t = Instant::now();
        let o = run_as(&store.0, "pwt-1", &[], "whoami");
        assert!(o.status.success(), "{o:?}");
        eprintln!("run {i} as pwt-1: {:?}", t.elapsed());
        assert!(text(&o).0.trim().to_lowercase().ends_with(r"\pwt-1"), "{o:?}");
    }
    let t = Instant::now();
    let o = pwiso(&store.0, &["run", "-q", "-C", r"C:\", "--", "cmd", "/c", "exit 0"]);
    assert!(o.status.success());
    eprintln!("run as the caller, for comparison: {:?}", t.elapsed());

    // Own user folders and AppData.
    let (p1, p2) = (
        text(&run_as(&store.0, "pwt-1", &[], "echo %USERPROFILE% & echo %APPDATA%")).0,
        text(&run_as(&store.0, "pwt-2", &[], "echo %USERPROFILE% & echo %APPDATA%")).0,
    );
    let mine = std::env::var("USERPROFILE").unwrap();
    assert!(p1.contains("pwt-1") && p2.contains("pwt-2") && !p1.contains(&mine), "{p1} / {p2}");

    // Own HKCU: a value written as pwt-1 is not seen by pwt-2 or the caller.
    let key = format!(r"HKCU\Software\pwiso-test-{}", std::process::id());
    let o = run_as(&store.0, "pwt-1", &[], &format!(r"reg add {key} /v who /d one /f"));
    assert!(o.status.success(), "{o:?}");
    assert!(run_as(&store.0, "pwt-1", &[], &format!(r"reg query {key} /v who")).status.success());
    assert!(!run_as(&store.0, "pwt-2", &[], &format!(r"reg query {key} /v who")).status.success());
    assert!(!Command::new("reg").args(["query", &key]).output().unwrap().status.success());

    // --account any picks free accounts: two at once get different ones.
    let hold = Command::new(env!("CARGO_BIN_EXE_pwiso"))
        .env("PWISO_ACCOUNT_STORE", &store.0)
        .args(["run", "-q", "--account", "any", "-C", r"C:\", "--", "cmd", "/c", "ping -n 4 127.0.0.1 >nul"])
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let (out, _) = text(&pwiso(&store.0, &["accounts", "list"]));
    assert_eq!(out.lines().filter(|l| l.ends_with("in use")).count(), 1, "{out}");
    let o = run_as(&store.0, "any", &[], "whoami");
    assert!(text(&o).0.trim().ends_with("pwt-2"), "{o:?}");
    let o = hold.wait_with_output().unwrap();
    assert!(o.status.success());

    // Drive mappings and copies work as the account; --grant opens a folder to it.
    let src = common::TempDir::new("acct-src");
    std::fs::write(src.0.join("seed.txt"), "seed").unwrap();
    let o = run_as(
        &store.0,
        "pwt-1",
        &["--map-copy", &format!("Q:={}", src.0.display())],
        "type Q:\\seed.txt && echo new> Q:\\new.txt && type Q:\\new.txt",
    );
    assert!(o.status.success() && text(&o).0.contains("seed") && text(&o).0.contains("new"), "{o:?}");
    let shared = common::TempDir::new("acct-grant");
    let file = shared.0.join("note.txt");
    std::fs::write(&file, "granted").unwrap();
    let o = run_as(&store.0, "pwt-1", &[], &format!("type {}", file.display()));
    assert!(!o.status.success(), "the caller's temp folder must be closed to the account: {o:?}");
    let o = run_as(&store.0, "pwt-1", &["--grant", &shared.0.display().to_string()], &format!("type {}", file.display()));
    assert!(o.status.success() && text(&o).0.contains("granted"), "{o:?}");

    // The account's windows open on this desktop, and this process can read them.
    let title = format!("pwiso-acct-{}", std::process::id());
    let form = shared.0.join("form.ps1");
    std::fs::write(
        &form,
        format!("Add-Type -AssemblyName System.Windows.Forms; $f = New-Object Windows.Forms.Form; $f.Text = '{title}'; $f.ShowDialog()"),
    )
    .unwrap();
    // Started through the CLI: the library reads the store from this process's
    // environment, which another test changes.
    let mut win = Command::new(env!("CARGO_BIN_EXE_pwiso"))
        .env("PWISO_ACCOUNT_STORE", &store.0)
        .args(["run", "-q", "--account", "pwt-2", "--grant"])
        .arg(&shared.0)
        .args(["-C", r"C:\", "--", "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&form)
        .spawn()
        .unwrap();
    let wide: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let mut hwnd = std::ptr::null_mut();
    for _ in 0..100 {
        hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
        if !hwnd.is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!hwnd.is_null(), "the account's window did not show up on this desktop");
    let mut buf = [0u16; 128];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    assert_eq!(String::from_utf16_lossy(&buf[..n as usize]), title);
    // Ending pwiso ends the form (its job is closed).
    win.kill().unwrap();
    let _ = win.wait();
    std::thread::sleep(Duration::from_millis(500));

    // Delete removes the users, their profiles and the stored passwords.
    let o = pwiso(&store.0, &["accounts", "delete", "--prefix", prefix]);
    assert!(o.status.success(), "{o:?}");
    assert!(!user_exists("pwt-1") && !user_exists("pwt-2"));
    assert_eq!(text(&pwiso(&store.0, &["accounts", "list"])).0, "");
    assert!(!Path::new(r"C:\Users\pwt-1").exists(), "profile folder left behind");
}

#[link(name = "user32")]
extern "system" {
    fn FindWindowW(class: *const u16, title: *const u16) -> *mut std::ffi::c_void;
    fn GetWindowTextW(hwnd: *mut std::ffi::c_void, buf: *mut u16, len: i32) -> i32;
}
