//! `--map-copy` / `Command::map_copy`: a fresh copy of a folder for every run.

mod common;

use common::TempDir;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn pwiso() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pwiso"))
}

fn run(args: &[&str]) -> Output {
    pwiso().args(args).output().expect("start pwiso")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A source folder with a file and a nested folder.
fn source() -> TempDir {
    let src = TempDir::new("copy-src");
    std::fs::write(src.0.join("config.txt"), "original").unwrap();
    std::fs::create_dir_all(src.0.join("sub").join("deeper")).unwrap();
    std::fs::write(src.0.join("sub").join("deeper").join("data.txt"), "nested").unwrap();
    src
}

fn kept_copies(o: &Output) -> Vec<PathBuf> {
    String::from_utf8_lossy(&o.stderr).lines().filter_map(|l| l.strip_prefix("pwiso: copy kept at ")).map(PathBuf::from).collect()
}

#[test]
fn the_program_sees_a_copy_and_the_original_is_untouched() {
    let src = source();
    let map = format!("Q:={}", src.0.display());
    let script =
        r"type Q:\config.txt& type Q:\sub\deeper\data.txt& echo changed> Q:\config.txt& echo new> Q:\new.txt& del Q:\sub\deeper\data.txt";
    let o = run(&["run", "-q", "--map-copy", &map, "--", "cmd", "/c", script]);
    assert!(o.status.success(), "{o:?}");
    let out = stdout(&o);
    assert!(out.contains("original") && out.contains("nested"), "{out}");
    assert_eq!(std::fs::read_to_string(src.0.join("config.txt")).unwrap(), "original");
    assert!(src.0.join("sub").join("deeper").join("data.txt").exists());
    assert!(!src.0.join("new.txt").exists());
}

#[test]
fn every_run_starts_from_the_original() {
    let src = source();
    let map = format!("Q:={}", src.0.display());
    for _ in 0..2 {
        let o = run(&[
            "run",
            "-q",
            "--map-copy",
            &map,
            "--",
            "cmd",
            "/c",
            r"if exist Q:\left-over.txt (echo dirty) else (echo clean)& echo x> Q:\left-over.txt",
        ]);
        assert_eq!(stdout(&o).trim(), "clean", "{o:?}");
    }
}

#[test]
fn the_copy_is_removed_afterwards_unless_kept() {
    let src = source();
    let map = format!("Q:={}", src.0.display());
    // Ask for the copy's location through the mapping's target: `cd` on Q: shows Q:\,
    // so have the program write a marker and look for copies holding it afterwards.
    let o = run(&["run", "--keep-copies", "--map-copy", &map, "--", "cmd", "/c", r"echo kept> Q:\marker.txt"]);
    assert!(o.status.success(), "{o:?}");
    let kept = kept_copies(&o);
    assert_eq!(kept.len(), 1, "{o:?}");
    assert_eq!(std::fs::read_to_string(kept[0].join("marker.txt")).unwrap().trim(), "kept");
    assert_eq!(std::fs::read_to_string(kept[0].join("config.txt")).unwrap(), "original");
    std::fs::remove_dir_all(&kept[0]).unwrap();

    let mut child = pwiso::Command::new("cmd").args(["/c", "exit 0"]).map_copy("Q:", &src.0).unwrap().spawn().unwrap();
    let dir = child.copies()[0].clone();
    assert!(dir.join("config.txt").exists());
    assert_eq!(child.wait().unwrap(), 0);
    drop(child);
    assert!(!dir.exists(), "{} should be gone", dir.display());
}

#[test]
fn the_copy_is_removed_even_when_the_program_is_killed() {
    let src = source();
    let mut child = pwiso::Command::new("cmd")
        .args(["/c", r"cd /d Q:\sub & ping -n 60 127.0.0.1 >nul"])
        .map_copy("Q:", &src.0)
        .unwrap()
        .spawn()
        .unwrap();
    let dir = child.copies()[0].clone();
    std::thread::sleep(std::time::Duration::from_millis(500));
    child.kill().unwrap();
    drop(child);
    assert!(!dir.exists(), "{} should be gone", dir.display());
}

#[test]
fn two_copies_of_one_source_run_side_by_side() {
    let src = source();
    let spawn = |id: &str| {
        pwiso::Command::new("cmd")
            .args(["/c", &format!(r"echo {id}> Q:\config.txt& ping -n 2 127.0.0.1 >nul& type Q:\config.txt")])
            .map_copy("Q:", &src.0)
            .unwrap()
            .keep_copies(true)
            .spawn()
            .unwrap()
    };
    let (mut a, mut b) = (spawn("first"), spawn("second"));
    assert_eq!((a.wait().unwrap(), b.wait().unwrap()), (0, 0));
    let read = |c: &pwiso::Child| std::fs::read_to_string(c.copies()[0].join("config.txt")).unwrap();
    assert_eq!((read(&a).trim(), read(&b).trim()), ("first", "second"));
    assert_ne!(a.copies()[0], b.copies()[0]);
    for c in [&a, &b] {
        std::fs::remove_dir_all(&c.copies()[0]).unwrap();
    }
    assert_eq!(std::fs::read_to_string(src.0.join("config.txt")).unwrap(), "original");
}

#[test]
fn map_and_map_copy_of_the_same_name_replace_each_other() {
    let (src, other) = (source(), TempDir::new("copy-other"));
    std::fs::write(other.0.join("config.txt"), "other").unwrap();
    let mut c = pwiso::Command::new("cmd");
    c.args(["/c", r"type Q:\config.txt"]);
    c.map_copy("Q:", &src.0).unwrap().map(pwiso::Mapping::folder("q:", &other.0).unwrap());
    let mut child = c.spawn().unwrap();
    assert!(child.copies().is_empty(), "the later --map wins");
    child.wait().unwrap();

    c.map_copy("q:", &src.0).unwrap();
    assert!(c.mappings().is_empty(), "the later --map-copy wins");
    let child = c.spawn().unwrap();
    assert_eq!(child.copies().len(), 1);
}

#[test]
fn bad_copy_arguments_are_refused() {
    let missing = Path::new(r"C:\no\such\folder\pwiso");
    assert!(pwiso::Command::new("cmd").map_copy("Q:", missing).is_err());
    assert!(pwiso::Command::new("cmd").map_copy("1:", std::env::temp_dir()).is_err());
    for args in [
        &["run", "--map-copy", r"Q:=C:\no\such\folder\pwiso", "--", "cmd"][..],
        &["run", "--map-copy", "Q:", "--", "cmd"],
        &["run", "--map-copy", "=x", "--", "cmd"],
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(125), "{args:?}: {o:?}");
    }
}
