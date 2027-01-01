//! `--clean-env` / `Command::clean_env`: a minimal environment instead of the caller's.

mod common;

use std::collections::BTreeMap;
use std::process::{Command, Output};

fn run_set(extra: &[&str], caller_var: Option<(&str, &str)>) -> (Output, BTreeMap<String, String>) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pwiso"));
    c.args(["run", "-q"]).args(extra).args(["--", "cmd", "/c", "set"]);
    if let Some((k, v)) = caller_var {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    let vars = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_uppercase(), v.to_string()))
        .collect();
    (o, vars)
}

#[test]
fn the_callers_variables_do_not_reach_the_program() {
    let (o, vars) = run_set(&["--clean-env"], Some(("PWISO_CALLER_SECRET", "leaked")));
    assert!(o.status.success(), "{o:?}");
    assert!(!vars.contains_key("PWISO_CALLER_SECRET"), "{vars:?}");
    for k in vars.keys() {
        // cmd adds PROMPT itself.
        assert!(pwiso::CLEAN_ENV_KEEP.contains(&k.as_str()) || k == "PATH" || k == "PROMPT", "unexpected {k}");
    }
    let (_, normal) = run_set(&[], Some(("PWISO_CALLER_SECRET", "leaked")));
    assert_eq!(normal.get("PWISO_CALLER_SECRET").map(String::as_str), Some("leaked"));
}

#[test]
fn windows_basics_are_kept_and_path_is_reset() {
    let (_, vars) = run_set(&["--clean-env"], None);
    for k in ["SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        assert!(vars.contains_key(k), "{k} missing: {vars:?}");
    }
    assert_eq!(vars["SYSTEMROOT"], std::env::var("SystemRoot").unwrap());
    let path = vars["PATH"].to_lowercase();
    let root = std::env::var("SystemRoot").unwrap().to_lowercase();
    assert!(path.starts_with(&format!(r"{root}\system32;")), "{path}");
    assert!(!path.contains(".cargo") && !path.contains(".rustup"), "caller's Path leaked: {path}");
}

#[test]
fn env_and_temp_still_apply() {
    let dir = common::TempDir::new("clean-temp");
    let t = dir.0.join("t");
    let (_, vars) =
        run_set(&["--clean-env", "-e", "MY_SETTING=on", "-e", r"PATH=C:\Windows\system32", "--temp", t.to_str().unwrap()], None);
    assert_eq!(vars["MY_SETTING"], "on");
    assert_eq!(vars["PATH"], r"C:\Windows\system32");
    assert_eq!(vars["TEMP"], t.display().to_string());
    assert_eq!(vars["TMP"], t.display().to_string());
}

#[test]
fn programs_still_start_and_find_system_tools() {
    // powershell and where.exe come from the reset Path; a program given by full path works too.
    let o = Command::new(env!("CARGO_BIN_EXE_pwiso"))
        .args(["run", "-q", "--clean-env", "--", "cmd", "/c", "where whoami & powershell -NoProfile -Command \"'ps-ok'\""])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && out.to_lowercase().contains("whoami.exe") && out.contains("ps-ok"), "{o:?}");
}

#[test]
fn library_setter_applies_it() {
    let dir = common::TempDir::new("clean-lib");
    let out = dir.0.join("set.txt");
    let mut child = pwiso::Command::new("cmd")
        .args(["/c", &format!("set > {}", out.display())]) // no inner quotes: cmd does not read \" (the temp path has no spaces)
        .env("PWISO_LIB_VAR", "kept")
        .clean_env(true)
        .spawn()
        .unwrap();
    assert_eq!(child.wait().unwrap(), 0);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("PWISO_LIB_VAR=kept"));
    assert!(!text.to_uppercase().contains("CARGO_"), "cargo's variables must not leak:\n{text}");
}
