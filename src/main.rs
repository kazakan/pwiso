//! `pwiso run [options] -- PROGRAM [ARGS]...`: see `pwiso --help`.

use pwiso::{Command, Console, Mapping};
use std::ffi::OsString;
use std::process::ExitCode;

/// Exit code for errors of pwiso itself (bad arguments, PROGRAM failed to start),
/// as `env`, `timeout` and `nohup` use it.
const PWISO_ERROR: u8 = 125;

const USAGE: &str = "\
pwiso - run a Windows program with its own drive letters and device names

usage: pwiso run [options] -- PROGRAM [ARGS]...

Inside PROGRAM and every process it starts, each mapped NAME resolves to its
TARGET. Nothing else on the machine sees the change.

options:
  -m, --map NAME=TARGET  NAME is a drive letter (Q:) or a device name (COM8).
                         TARGET is an existing folder (Q:=D:\\runs\\1), another
                         device name (COM8=COM12) or an NT path starting with a
                         single \\ (COM8=\\Device\\NamedPipe\\fake_com8). Repeatable.
  -e, --env KEY=VALUE    set an environment variable for PROGRAM. Repeatable.
  -C, --cwd DIR          working directory for PROGRAM (default: the current one).
      --new-console      give a console PROGRAM its own console window instead of
                         pwiso's stdin, stdout and stderr.
  -q, --quiet            don't print `pwiso: pid N` to stderr.
  -h, --help             show this help.
  -V, --version          show the version.

pwiso waits for PROGRAM and exits with its exit code (125 if pwiso itself
fails). If pwiso ends or is killed, PROGRAM and everything it started end too.

examples:
  pwiso run --map Q:=D:\\runs\\1 --map COM8=COM12 -- C:\\app\\app.exe
  pwiso run -m Q:=D:\\runs\\2 -m COM8=COM13 -- C:\\app\\app.exe --verbose";

struct Options {
    cmd: Command,
    quiet: bool,
}

enum Parsed {
    Run(Options),
    Help,
    Version,
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let opts = match parse(args) {
        Ok(Parsed::Run(o)) => o,
        Ok(Parsed::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Version) => {
            println!("pwiso {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("pwiso: {e}\nTry `pwiso --help`.");
            return ExitCode::from(PWISO_ERROR);
        }
    };
    let mut child = match opts.cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pwiso: {e}");
            return ExitCode::from(PWISO_ERROR);
        }
    };
    if !opts.quiet {
        eprintln!("pwiso: pid {}", child.id());
    }
    match child.wait() {
        // ExitCode only carries a u8; process::exit keeps the full 32-bit code
        // (e.g. 0xC0000005 for a crash). Dropping `child` first ends what PROGRAM left running.
        Ok(code) => {
            drop(child);
            std::process::exit(code as i32)
        }
        Err(e) => {
            eprintln!("pwiso: {e}");
            ExitCode::from(PWISO_ERROR)
        }
    }
}

fn parse(args: Vec<OsString>) -> Result<Parsed, String> {
    let mut it = args.into_iter();
    let first = it.next();
    match first.as_ref().and_then(|a| a.to_str()) {
        None => return Ok(Parsed::Help),
        Some("-h" | "--help" | "help") => return Ok(Parsed::Help),
        Some("-V" | "--version") => return Ok(Parsed::Version),
        Some("run") => {}
        Some(other) => return Err(format!("unknown command `{other}`")),
    }
    let mut maps = vec![];
    let mut env = vec![];
    let mut cwd = None;
    let mut console = Console::Inherit;
    let mut quiet = false;
    loop {
        let Some(a) = it.next() else { return Err("missing `-- PROGRAM`".into()) };
        let a = a.into_string().map_err(|a| format!("bad option `{}`", a.to_string_lossy()))?;
        let mut value = |opt: &str| -> Result<String, String> {
            let v = it.next().ok_or_else(|| format!("{opt} needs a value"))?;
            v.into_string().map_err(|v| format!("{opt}: `{}` is not valid Unicode", v.to_string_lossy()))
        };
        match a.as_str() {
            "--" => break,
            "-m" | "--map" => maps.push(Mapping::parse(&value("--map")?).map_err(|e| format!("--map {e}"))?),
            "-e" | "--env" => {
                let v = value("--env")?;
                let (k, val) =
                    v.split_once('=').filter(|(k, _)| !k.is_empty()).ok_or_else(|| format!("--env `{v}`: expected KEY=VALUE"))?;
                env.push((k.to_string(), val.to_string()));
            }
            "-C" | "--cwd" => cwd = Some(value("--cwd")?),
            "--new-console" => console = Console::New,
            "-q" | "--quiet" => quiet = true,
            "-h" | "--help" => return Ok(Parsed::Help),
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    let program = it.next().ok_or("missing PROGRAM after --")?;
    let mut cmd = Command::new(program);
    cmd.args(it).console(console);
    for m in maps {
        cmd.map(m);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    Ok(Parsed::Run(Options { cmd, quiet }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Parsed, String> {
        parse(args.iter().map(OsString::from).collect())
    }

    #[test]
    fn parses_a_full_command() {
        let Ok(Parsed::Run(o)) =
            p(&["run", "-m", "com8=com12", "--map", r"Q:=\Device\X", "-e", "A=b=c", "-q", "--", "app.exe", "--x", "y z"])
        else {
            panic!("not a run")
        };
        assert!(o.quiet);
        let names: Vec<_> = o.cmd.mappings().iter().map(|m| (m.name(), m.target())).collect();
        assert_eq!(names, [("COM8", r"\GLOBAL??\COM12"), ("Q:", r"\Device\X")]);
    }

    #[test]
    fn help_and_version() {
        assert!(matches!(p(&[]), Ok(Parsed::Help)));
        assert!(matches!(p(&["--help"]), Ok(Parsed::Help)));
        assert!(matches!(p(&["run", "-h"]), Ok(Parsed::Help)));
        assert!(matches!(p(&["-V"]), Ok(Parsed::Version)));
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            &["frobnicate"][..],
            &["run", "app.exe"],
            &["run", "--"],
            &["run", "--map", "Q", "--", "a"],
            &["run", "--map"],
            &["run", "--env", "=x", "--", "a"],
            &["run", "--bogus", "--", "a"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }
}
