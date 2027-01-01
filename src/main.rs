//! `pwiso run [options] -- PROGRAM [ARGS]...`: see `pwiso --help`.

use pwiso::{Command, Console, Mapping};
use std::ffi::OsString;
use std::process::ExitCode;
use std::time::Duration;

/// Exit code for errors of pwiso itself (bad arguments, PROGRAM failed to start),
/// as `env`, `timeout` and `nohup` use it.
const PWISO_ERROR: u8 = 125;
/// Exit code when --timeout ends PROGRAM, as `timeout` uses it.
const TIMED_OUT: u8 = 124;

const USAGE: &str = "\
pwiso - run a Windows program with its own drive letters and device names

usage: pwiso run [options] -- PROGRAM [ARGS]...
       pwiso accounts create N [--prefix P] | list | delete [--prefix P]

Inside PROGRAM and every process it starts, each mapped NAME resolves to its
TARGET. Nothing else on the machine sees the change.

options:
  -m, --map NAME=TARGET  NAME is a drive letter (Q:) or a device name (COM8).
                         TARGET is an existing folder (Q:=D:\\runs\\1), another
                         device name (COM8=COM12) or an NT path starting with a
                         single \\ (COM8=\\Device\\NamedPipe\\fake_com8). Repeatable.
      --map-copy NAME=DIR  like --map, but to a fresh copy of the folder DIR, made
                         for this run and removed afterwards. Repeatable.
      --keep-copies      keep the --map-copy folders afterwards (printed to stderr).
  -e, --env KEY=VALUE    set an environment variable for PROGRAM. Repeatable.
      --clean-env        start from a minimal environment (Windows' own variables,
                         Path = the Windows folders) instead of pwiso's; --env and
                         --temp still apply.
  -C, --cwd DIR          working directory for PROGRAM (default: the current one).
      --new-console      give a console PROGRAM its own console window instead of
                         pwiso's stdin, stdout and stderr.
      --temp DIR         point TMP and TEMP at DIR (created if missing).
      --wait-tree        wait until PROGRAM and every process it started have
                         exited, not just PROGRAM (for launchers that exit early).
      --timeout SECS     end PROGRAM and its processes after SECS seconds and exit
                         with 124.
      --account NAME     run PROGRAM as the test account NAME (`any`: the first
                         free one), with its own HKCU, AppData and user folders.
      --grant DIR        with --account: give the account modify rights on DIR
                         first (e.g. PROGRAM's folder). Repeatable.

limits (for PROGRAM and everything it starts, together):
      --memory-limit SIZE  committed memory cap, e.g. 512M or 2G; allocations fail.
      --cpu-rate PERCENT   CPU time cap, 1-100 percent of the whole machine.
      --cpus LIST          run only on these logical CPUs, e.g. 0,2-3.
      --max-processes N    at most N processes at once; more fail to start.
      --no-clipboard       no reading or writing the clipboard (emptying it
                           still works).
      --private-atoms      own global atom table (GlobalAddAtom, DDE).
      --isolate-windows    no using windows of processes outside PROGRAM's tree
                           (they can still use PROGRAM's windows).
      --no-crash-dialog    a process that crashes ends at once (exit code = the
                           exception code) instead of showing an error dialog.
      --protect-system     no changing system parameters or display settings, no
                           new desktops, no logging off or shutting down.

  -q, --quiet            don't print `pwiso: pid N` to stderr.
  -h, --help             show this help.
  -V, --version          show the version.

test accounts (local users for --account; create and delete need an administrator):
  accounts create N [--prefix P]  create or refresh P1..PN (default prefix pwiso-):
                         random passwords kept encrypted for you, hidden from the
                         sign-in screen, member of Users only.
  accounts list          the test accounts and whether each is in use.
  accounts delete [--prefix P]  delete them with their profiles and passwords.

pwiso waits for PROGRAM and exits with its exit code (125 if pwiso itself
fails). If pwiso ends or is killed, PROGRAM and everything it started end too.

examples:
  pwiso run --map Q:=D:\\runs\\1 --map COM8=COM12 -- C:\\app\\app.exe
  pwiso run -m Q:=D:\\runs\\2 -m COM8=COM13 -- C:\\app\\app.exe --verbose";

struct Options {
    cmd: Command,
    quiet: bool,
    wait_tree: bool,
    timeout: Option<Duration>,
}

enum Accounts {
    Create { count: u32, prefix: String },
    List,
    Delete { prefix: Option<String> },
}

enum Parsed {
    Run(Box<Options>),
    Accounts(Accounts),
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
        Ok(Parsed::Accounts(a)) => return accounts(a),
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
    if opts.cmd.keeps_copies() {
        for dir in child.copies() {
            eprintln!("pwiso: copy kept at {}", dir.display());
        }
    }
    let waited = match (opts.wait_tree, opts.timeout) {
        (true, t) => child.wait_all(t),
        (false, Some(t)) => child.wait_timeout(t),
        (false, None) => child.wait().map(Some),
    };
    match waited {
        // ExitCode only carries a u8; process::exit keeps the full 32-bit code
        // (e.g. 0xC0000005 for a crash). Dropping `child` first ends what PROGRAM left running.
        Ok(Some(code)) => {
            drop(child);
            std::process::exit(code as i32)
        }
        Ok(None) => {
            eprintln!("pwiso: timed out after {}s; ending PROGRAM", opts.timeout.unwrap_or_default().as_secs_f64());
            drop(child);
            ExitCode::from(TIMED_OUT)
        }
        Err(e) => {
            eprintln!("pwiso: {e}");
            ExitCode::from(PWISO_ERROR)
        }
    }
}

fn accounts(a: Accounts) -> ExitCode {
    let result = match a {
        Accounts::Create { count, prefix } => pwiso::accounts::create(count, &prefix).map(|names| {
            for n in names {
                println!("{n}");
            }
        }),
        Accounts::List => pwiso::accounts::list().map(|all| {
            for a in all {
                println!("{}{}", a.name(), if a.in_use() { "\tin use" } else { "" });
            }
        }),
        Accounts::Delete { prefix } => pwiso::accounts::delete(prefix.as_deref()).map(|names| {
            for n in names {
                println!("deleted {n}");
            }
        }),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pwiso: {e}");
            ExitCode::from(PWISO_ERROR)
        }
    }
}

fn parse_accounts(mut it: impl Iterator<Item = OsString>) -> Result<Parsed, String> {
    let mut words = vec![];
    for a in it.by_ref() {
        words.push(a.into_string().map_err(|a| format!("bad argument `{}`", a.to_string_lossy()))?);
    }
    let mut prefix = None;
    let mut rest = vec![];
    let mut w = words.into_iter();
    while let Some(a) = w.next() {
        match a.as_str() {
            "--prefix" => prefix = Some(w.next().ok_or("--prefix needs a value")?),
            "-h" | "--help" => return Ok(Parsed::Help),
            _ => rest.push(a),
        }
    }
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let a = match rest[..] {
        ["create", n] => Accounts::Create {
            count: n.parse().ok().filter(|c| (1..=64).contains(c)).ok_or_else(|| format!("accounts create `{n}`: expected 1-64"))?,
            prefix: prefix.unwrap_or_else(|| pwiso::accounts::DEFAULT_PREFIX.into()),
        },
        ["list"] if prefix.is_none() => Accounts::List,
        ["delete"] => Accounts::Delete { prefix },
        [] => return Err("accounts: expected create N, list or delete".into()),
        _ => return Err(format!("accounts: bad arguments `{}`", rest.join(" "))),
    };
    Ok(Parsed::Accounts(a))
}

/// `512M`, `2G`, `1048576` (bytes), `64K`.
fn parse_size(v: &str) -> Result<usize, String> {
    let bad = || format!("--memory-limit `{v}`: expected a size like 512M or 2G");
    let t = v.trim().to_ascii_uppercase();
    let t = t.strip_suffix('B').unwrap_or(&t);
    let (num, mult) = match t.chars().last() {
        Some('K') => (&t[..t.len() - 1], 1usize << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        _ => (t, 1),
    };
    let n: usize = num.trim().parse().map_err(|_| bad())?;
    n.checked_mul(mult).filter(|&b| b > 0).ok_or_else(bad)
}

/// `0,2-3` -> bits 0, 2 and 3.
fn parse_cpus(v: &str) -> Result<usize, String> {
    let bad = || format!("--cpus `{v}`: expected CPU numbers like 0,2-3 (0 to {})", usize::BITS - 1);
    let mut mask = 0usize;
    for part in v.split(',') {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (u32, u32) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
        if a > b || b >= usize::BITS {
            return Err(bad());
        }
        for cpu in a..=b {
            mask |= 1 << cpu;
        }
    }
    Ok(mask)
}
fn parse(args: Vec<OsString>) -> Result<Parsed, String> {
    let mut it = args.into_iter();
    let first = it.next();
    match first.as_ref().and_then(|a| a.to_str()) {
        None => return Ok(Parsed::Help),
        Some("-h" | "--help" | "help") => return Ok(Parsed::Help),
        Some("-V" | "--version") => return Ok(Parsed::Version),
        Some("run") => {}
        Some("accounts") => return parse_accounts(it),
        Some(other) => return Err(format!("unknown command `{other}`")),
    }
    let mut maps = vec![];
    let mut copies: Vec<(String, String)> = vec![];
    let mut keep_copies = false;
    let mut env = vec![];
    let mut cwd = None;
    let mut console = Console::Inherit;
    let mut quiet = false;
    let mut wait_tree = false;
    let mut timeout = None;
    let mut temp = None;
    let (mut memory, mut cpu_rate, mut cpus, mut max_processes) = (None, None, None, None);
    let (mut no_clipboard, mut private_atoms, mut protect_system, mut isolate_windows) = (false, false, false, false);
    let mut no_crash_dialog = false;
    let mut clean_env = false;
    let mut account = None;
    let mut grants = vec![];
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
            "--map-copy" => {
                let v = value("--map-copy")?;
                let (n, d) = v
                    .split_once('=')
                    .filter(|(n, d)| !n.is_empty() && !d.is_empty())
                    .ok_or_else(|| format!("--map-copy `{v}`: expected NAME=DIR"))?;
                copies.push((n.to_string(), d.to_string()));
            }
            "--keep-copies" => keep_copies = true,
            "-e" | "--env" => {
                let v = value("--env")?;
                let (k, val) =
                    v.split_once('=').filter(|(k, _)| !k.is_empty()).ok_or_else(|| format!("--env `{v}`: expected KEY=VALUE"))?;
                env.push((k.to_string(), val.to_string()));
            }
            "-C" | "--cwd" => cwd = Some(value("--cwd")?),
            "--new-console" => console = Console::New,
            "-q" | "--quiet" => quiet = true,
            "--wait-tree" => wait_tree = true,
            "--timeout" => {
                let v = value("--timeout")?;
                let secs: f64 = v
                    .parse()
                    .ok()
                    .filter(|s: &f64| s.is_finite() && *s > 0.0)
                    .ok_or_else(|| format!("--timeout `{v}`: expected seconds"))?;
                timeout = Some(Duration::from_secs_f64(secs));
            }
            "--temp" => temp = Some(value("--temp")?),
            "--memory-limit" => memory = Some(parse_size(&value("--memory-limit")?)?),
            "--cpu-rate" => {
                let v = value("--cpu-rate")?;
                cpu_rate = Some(v.trim_end_matches('%').parse::<u32>().map_err(|_| format!("--cpu-rate `{v}`: expected 1-100"))?);
            }
            "--cpus" => cpus = Some(parse_cpus(&value("--cpus")?)?),
            "--max-processes" => {
                let v = value("--max-processes")?;
                max_processes = Some(v.parse::<u32>().map_err(|_| format!("--max-processes `{v}`: expected a number"))?);
            }
            "--no-clipboard" => no_clipboard = true,
            "--private-atoms" => private_atoms = true,
            "--protect-system" => protect_system = true,
            "--isolate-windows" => isolate_windows = true,
            "--no-crash-dialog" => no_crash_dialog = true,
            "--clean-env" => clean_env = true,
            "--account" => account = Some(value("--account")?),
            "--grant" => grants.push(value("--grant")?),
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
    for (n, d) in copies {
        cmd.map_copy(&n, d).map_err(|e| format!("--map-copy {e}"))?;
    }
    cmd.keep_copies(keep_copies);
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    if let Some(d) = temp {
        cmd.temp_dir(d);
    }
    match account.as_deref() {
        Some("any") => {
            cmd.any_account();
        }
        Some(n) => {
            cmd.account(n);
        }
        None if !grants.is_empty() => return Err("--grant needs --account".into()),
        None => {}
    }
    for g in grants {
        cmd.grant(g);
    }
    if let Some(b) = memory {
        cmd.memory_limit(b);
    }
    if let Some(p) = cpu_rate {
        cmd.cpu_rate(p).map_err(|e| format!("--cpu-rate: {e}"))?;
    }
    if let Some(m) = cpus {
        cmd.cpu_affinity(m).map_err(|e| format!("--cpus: {e}"))?;
    }
    if let Some(n) = max_processes {
        cmd.max_processes(n).map_err(|e| format!("--max-processes: {e}"))?;
    }
    cmd.block_clipboard(no_clipboard)
        .private_global_atoms(private_atoms)
        .protect_system(protect_system)
        .isolate_windows(isolate_windows)
        .no_crash_dialog(no_crash_dialog)
        .clean_env(clean_env);
    Ok(Parsed::Run(Box::new(Options { cmd, quiet, wait_tree, timeout })))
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
    fn map_copy_and_keep_copies() {
        let tmp = std::env::temp_dir();
        let Ok(Parsed::Run(o)) = p(&["run", "--map-copy", &format!("q:={}", tmp.display()), "--keep-copies", "--", "a"]) else { panic!() };
        assert!(o.cmd.keeps_copies());
        assert!(o.cmd.mappings().is_empty(), "copies become mappings only when the program starts");
    }

    #[test]
    fn protect_system_flag() {
        assert!(matches!(p(&["run", "--protect-system", "--", "a"]), Ok(Parsed::Run(_))));
        assert!(matches!(p(&["run", "--isolate-windows", "--", "a"]), Ok(Parsed::Run(_))));
        assert!(matches!(p(&["run", "--no-crash-dialog", "--", "a"]), Ok(Parsed::Run(_))));
        assert!(matches!(p(&["run", "--clean-env", "--", "a"]), Ok(Parsed::Run(_))));
    }

    #[test]
    fn sizes_and_cpu_lists() {
        assert_eq!(parse_size("512M"), Ok(512 << 20));
        assert_eq!(parse_size("2gb"), Ok(2 << 30));
        assert_eq!(parse_size("4096"), Ok(4096));
        assert!(parse_size("0").is_err() && parse_size("M").is_err());
        assert_eq!(parse_cpus("0"), Ok(1));
        assert_eq!(parse_cpus("0,2-3"), Ok(0b1101));
        assert!(parse_cpus("64").is_err() && parse_cpus("").is_err());
    }

    #[test]
    fn help_and_version() {
        assert!(matches!(p(&[]), Ok(Parsed::Help)));
        assert!(matches!(p(&["--help"]), Ok(Parsed::Help)));
        assert!(matches!(p(&["run", "-h"]), Ok(Parsed::Help)));
        assert!(matches!(p(&["-V"]), Ok(Parsed::Version)));
    }

    #[test]
    fn accounts_commands() {
        let p = |a: &[&str]| parse(a.iter().map(OsString::from).collect());
        assert!(
            matches!(p(&["accounts", "create", "4"]), Ok(Parsed::Accounts(Accounts::Create { count: 4, ref prefix })) if prefix == "pwiso-")
        );
        assert!(
            matches!(p(&["accounts", "create", "2", "--prefix", "t-"]), Ok(Parsed::Accounts(Accounts::Create { count: 2, ref prefix })) if prefix == "t-")
        );
        assert!(matches!(p(&["accounts", "list"]), Ok(Parsed::Accounts(Accounts::List))));
        assert!(matches!(p(&["accounts", "delete"]), Ok(Parsed::Accounts(Accounts::Delete { prefix: None }))));
        assert!(matches!(p(&["accounts", "--prefix", "t-", "delete"]), Ok(Parsed::Accounts(Accounts::Delete { prefix: Some(_) }))));
        assert!(matches!(p(&["accounts", "--help"]), Ok(Parsed::Help)));
        assert!(matches!(p(&["run", "--account", "any", "--grant", "C:\\x", "--", "a"]), Ok(Parsed::Run(_))));
        assert!(matches!(p(&["run", "--account", "pwiso-1", "--", "a"]), Ok(Parsed::Run(_))));
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            &["frobnicate"][..],
            &["accounts"],
            &["accounts", "create"],
            &["accounts", "create", "0"],
            &["accounts", "create", "65"],
            &["accounts", "create", "x"],
            &["accounts", "list", "--prefix", "a"],
            &["accounts", "delete", "extra"],
            &["accounts", "create", "2", "--prefix"],
            &["run", "--grant", "C:\\x", "--", "a"],
            &["run", "--account"],
            &["run", "app.exe"],
            &["run", "--"],
            &["run", "--map", "Q", "--", "a"],
            &["run", "--map"],
            &["run", "--env", "=x", "--", "a"],
            &["run", "--bogus", "--", "a"],
            &["run", "--timeout", "0", "--", "a"],
            &["run", "--cpu-rate", "0", "--", "a"],
            &["run", "--cpu-rate", "101", "--", "a"],
            &["run", "--cpus", "3-1", "--", "a"],
            &["run", "--memory-limit", "lots", "--", "a"],
            &["run", "--max-processes", "0", "--", "a"],
            &["run", "--map-copy", "Q:", "--", "a"],
            &["run", "--map-copy", r"Q:=C:\no\such\folder\pwiso", "--", "a"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }
}
