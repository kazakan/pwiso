//! Run a Windows program with its own drive letters and device names.
//!
//! Some programs insist on a fixed drive letter (`Q:\data`) or a fixed serial
//! port (`COM8`). Two copies of such a program can't run at the same time on one
//! machine, because both would use the same folder and the same port. `pwiso`
//! starts a program so that, inside it and every process it starts, chosen
//! names point somewhere else:
//!
//! ```no_run
//! use pwiso::{Command, Mapping};
//!
//! let mut child = Command::new(r"C:\app\app.exe")
//!     .map(Mapping::folder("Q:", r"D:\runs\1")?)   // Q:\...  -> D:\runs\1\...
//!     .map(Mapping::device("COM8", "COM12")?)     // COM8    -> COM12
//!     .spawn()?;
//! println!("pid {}", child.id());
//! let code = child.wait()?;
//! # Ok::<(), pwiso::Error>(())
//! ```
//!
//! The program runs as the same user, on the same desktop, with the same rights:
//! its windows are ordinary windows that other programs can see, capture and
//! send input to. Nothing else on the machine sees the mapping.
//!
//! # How it works
//!
//! Drive letters and device names such as `COM8` are symbolic links in the
//! object manager's DOS device directory (`\??`). Windows keeps one such
//! directory per logon session, looked at before the global one
//! (`\GLOBAL??`). [`Command::spawn`] starts the program suspended in a new logon
//! session of the current user (the same mechanism as `runas /netonly`, which
//! needs no administrator rights), creates the mappings as symbolic links in that
//! session's directory, and resumes it. The links live as long as the [`Child`]. Child
//! processes inherit the logon session, so they see the same mappings. The
//! program is also put in a job object, so [`Child::kill`] and dropping the
//! [`Child`] end it together with everything it started.
//!
//! # Beyond mappings
//!
//! [`Command`] can also keep other resources apart: a fresh copy of a folder for
//! each run ([`Command::map_copy`]), a temporary folder ([`Command::temp_dir`]), a
//! minimal environment ([`Command::clean_env`]), job limits
//! ([`Command::memory_limit`], [`Command::cpu_rate`], [`Command::cpu_affinity`],
//! [`Command::max_processes`]), UI restrictions ([`Command::block_clipboard`],
//! [`Command::private_global_atoms`], [`Command::isolate_windows`],
//! [`Command::protect_system`]), no crash dialogs ([`Command::no_crash_dialog`])
//! and, with a test account ([`Command::account`], the [`accounts`] module), its
//! own `HKEY_CURRENT_USER` and user folders.
//!
//! # Limits
//!
//! * Outbound network logons (SMB shares, NTLM proxies) from the program use
//!   placeholder credentials and fail; drives mapped with `net use` in the
//!   caller's session are not visible inside.
//! * Only names opened through `\??` are mapped: drive letters, `COM`/`LPT`
//!   ports and other device names. TCP ports, named mutexes and
//!   `HKEY_LOCAL_MACHINE` are shared with every other process, as usual; so are
//!   `HKEY_CURRENT_USER` and `AppData`, unless the program runs as a test account.
//! * The command line can be at most 1023 characters.
//! * A program that lists serial ports (registry `HARDWARE\DEVICEMAP\SERIALCOMM`,
//!   SetupAPI) still sees the real list.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

#[cfg(not(windows))]
compile_error!("pwiso works on Windows only. On Linux, bubblewrap (`bwrap --bind`) or `unshare -m` do the same job.");

pub mod accounts;
mod sys;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

/// Error from building a mapping or starting the program.
#[derive(Debug)]
pub struct Error {
    message: String,
    source: Option<std::io::Error>,
}

impl Error {
    pub(crate) fn msg(message: impl Into<String>) -> Self {
        Error { message: message.into(), source: None }
    }

    pub(crate) fn io(message: impl Into<String>, source: std::io::Error) -> Self {
        Error { message: message.into(), source: Some(source) }
    }

    /// The Windows error code behind this error, if there is one.
    pub fn raw_os_error(&self) -> Option<i32> {
        self.source.as_ref().and_then(|e| e.raw_os_error())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Some(e) => write!(f, "{}: {e}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_ref().map(|e| e as _)
    }
}

/// Result of pwiso operations.
pub type Result<T> = std::result::Result<T, Error>;

/// One name that resolves to something else inside the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    name: String,
    target: String,
}

impl Mapping {
    /// `name` (a drive letter such as `Q:`) shows the contents of the existing
    /// folder `folder`.
    pub fn folder(name: &str, folder: impl AsRef<Path>) -> Result<Self> {
        let name = check_name(name)?;
        let folder = folder.as_ref();
        if !folder.is_dir() {
            return Err(Error::msg(format!("folder `{}` does not exist", folder.display())));
        }
        let abs = std::fs::canonicalize(folder).map_err(|e| Error::io(format!("folder `{}`", folder.display()), e))?;
        let abs = abs.to_string_lossy();
        // canonicalize gives \\?\C:\... or \\?\UNC\server\share\...
        let abs = abs.strip_prefix(r"\\?\").unwrap_or(&abs);
        // Through \GLOBAL??, not \??: inside the program \?? is the mapped
        // directory itself, so `C:=C:\x` or `COM8=COM9` + `COM9=COM8` would loop.
        Ok(Mapping { name, target: format!(r"\GLOBAL??\{abs}") })
    }

    /// `name` opens the global device called `device` instead, e.g. `COM8` -> `COM12`.
    pub fn device(name: &str, device: &str) -> Result<Self> {
        let name = check_name(name)?;
        let device = check_name(device).map_err(|_| Error::msg(format!("bad device name `{device}`")))?;
        Ok(Mapping { name, target: format!(r"\GLOBAL??\{device}") })
    }

    /// `name` points at the NT object path `nt_path`, e.g. `\Device\NamedPipe\fake_com8`.
    pub fn nt_path(name: &str, nt_path: &str) -> Result<Self> {
        let name = check_name(name)?;
        if !nt_path.starts_with('\\') || nt_path.starts_with(r"\\") {
            return Err(Error::msg(format!("`{nt_path}` is not an NT path (it must start with a single \\)")));
        }
        Ok(Mapping { name, target: nt_path.to_string() })
    }

    /// Parse `NAME=TARGET` as the command line takes it. TARGET is an NT path if it
    /// starts with a single `\`, a folder if it contains `:`, `\` or `/`, and a
    /// device name otherwise.
    pub fn parse(spec: &str) -> Result<Self> {
        let (name, target) =
            spec.split_once('=').ok_or_else(|| Error::msg(format!("`{spec}`: expected NAME=TARGET, e.g. Q:=D:\\data or COM8=COM12")))?;
        if target.is_empty() {
            return Err(Error::msg(format!("`{spec}`: empty TARGET")));
        }
        if target.starts_with('\\') && !target.starts_with(r"\\") {
            Mapping::nt_path(name, target)
        } else if target.contains([':', '\\', '/']) {
            Mapping::folder(name, target)
        } else {
            Mapping::device(name, target)
        }
    }

    /// The name as the program uses it, upper case (`Q:`, `COM8`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The NT path the name resolves to inside the program.
    pub fn target(&self) -> &str {
        &self.target
    }
}

/// `q:` -> `Q:`, `com8` -> `COM8`. A name is one path component; `X:` must be a letter.
fn check_name(name: &str) -> Result<String> {
    let n = name.trim().trim_end_matches('\\').to_ascii_uppercase();
    let bad = n.is_empty()
        || n.contains(['\\', '/', '=', '"', '*', '?', '<', '>', '|'])
        || (n.contains(':') && !(n.len() == 2 && n.as_bytes()[0].is_ascii_alphabetic() && n.ends_with(':')));
    if bad {
        return Err(Error::msg(format!("bad NAME `{name}` (want a drive letter like Q: or a device name like COM8)")));
    }
    Ok(n)
}

/// How the program's standard handles are set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Console {
    /// The program gets the caller's stdin, stdout and stderr; a console program
    /// gets no console window of its own. GUI programs are not affected.
    #[default]
    Inherit,
    /// A console program gets a new console window.
    New,
}

/// A program to start with mappings, in the manner of [`std::process::Command`].
#[derive(Debug, Clone)]
pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    maps: Vec<Mapping>,
    env: Vec<(OsString, OsString)>,
    cwd: Option<PathBuf>,
    console: Console,
    pub(crate) temp_dir: Option<PathBuf>,
    pub(crate) limits: Limits,
    copies: Vec<CopySpec>,
    keep_copies: bool,
    pub(crate) clean_env: bool,
    account: Option<AccountChoice>,
    grants: Vec<PathBuf>,
    /// Set by `spawn` for a run as a test account: its name and password, and the
    /// environment Windows gives it.
    pub(crate) logon: Option<(String, String)>,
    pub(crate) base_env: Option<Vec<(OsString, OsString)>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AccountChoice {
    Any,
    Named(String),
}

/// Variables [`Command::clean_env`] keeps from the caller: what Windows itself and
/// most programs need to run, nothing about the caller's tools or settings. `Path`
/// is set to the Windows folders.
pub const CLEAN_ENV_KEEP: &[&str] = &[
    "ALLUSERSPROFILE",
    "APPDATA",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "COMPUTERNAME",
    "COMSPEC",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "PUBLIC",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "USERDOMAIN",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

/// A folder to copy for each run (see [`Command::map_copy`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CopySpec {
    name: String,
    source: PathBuf,
}

/// Limits for the program and everything it starts, enforced by its job object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) memory: Option<usize>,
    pub(crate) cpu_rate: Option<u32>,
    pub(crate) affinity: Option<usize>,
    pub(crate) processes: Option<u32>,
    pub(crate) block_clipboard: bool,
    pub(crate) private_atoms: bool,
    pub(crate) protect_system: bool,
    pub(crate) isolate_windows: bool,
    pub(crate) no_crash_dialog: bool,
}

impl Command {
    /// A command for `program`: a path, or a name looked up the way `CreateProcess`
    /// does. No mappings, arguments or limits yet; the caller's environment and
    /// working directory.
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        Command {
            program: program.as_ref().to_owned(),
            args: vec![],
            maps: vec![],
            env: vec![],
            cwd: None,
            console: Console::Inherit,
            temp_dir: None,
            limits: Limits::default(),
            copies: vec![],
            keep_copies: false,
            clean_env: false,
            account: None,
            grants: vec![],
            logon: None,
            base_env: None,
        }
    }

    /// Add one argument. It is quoted for the program as needed.
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(arg.as_ref().to_owned());
        self
    }

    /// Add several arguments.
    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args.extend(args.into_iter().map(|a| a.as_ref().to_owned()));
        self
    }

    /// Add a mapping. A later mapping of the same name wins.
    pub fn map(&mut self, mapping: Mapping) -> &mut Self {
        self.copies.retain(|c| c.name != mapping.name);
        self.maps.retain(|m| m.name != mapping.name);
        self.maps.push(mapping);
        self
    }

    /// Set an environment variable for the program (on top of the caller's environment).
    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.env.push((key.as_ref().to_owned(), value.as_ref().to_owned()));
        self
    }

    /// Working directory of the program. Default: the caller's.
    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.cwd = Some(dir.as_ref().to_owned());
        self
    }

    /// How a console program gets its console: pwiso's stdin, stdout and stderr
    /// ([`Console::Inherit`], the default) or a new console window ([`Console::New`]).
    pub fn console(&mut self, console: Console) -> &mut Self {
        self.console = console;
        self
    }

    /// Map `name` (a drive letter) to a fresh copy of the folder `source`, made when
    /// the program starts and removed when the [`Child`] is dropped. Every run starts
    /// from the same files, and the original is never changed. The copy is made under
    /// the system temporary folder. A later mapping of the same name wins.
    pub fn map_copy(&mut self, name: &str, source: impl AsRef<Path>) -> Result<&mut Self> {
        let name = check_name(name)?;
        let source = source.as_ref();
        if !source.is_dir() {
            return Err(Error::msg(format!("folder `{}` does not exist", source.display())));
        }
        self.maps.retain(|m| m.name != name);
        self.copies.retain(|c| c.name != name);
        self.copies.push(CopySpec { name, source: source.to_owned() });
        Ok(self)
    }

    /// Keep the folders made by [`Command::map_copy`] after the program ends, e.g. to
    /// look at what a failed test left behind. [`Child::copies`] says where they are.
    pub fn keep_copies(&mut self, yes: bool) -> &mut Self {
        self.keep_copies = yes;
        self
    }

    /// Whether [`Command::keep_copies`] is on.
    pub fn keeps_copies(&self) -> bool {
        self.keep_copies
    }

    /// Stop the program changing machine-wide settings that every other program
    /// sees: system parameters (`SystemParametersInfo`: mouse, keyboard, fonts,
    /// wallpaper, ...), display settings (`ChangeDisplaySettings`: resolution), new
    /// desktops (`CreateDesktop`, `SwitchDesktop`), and logging off or shutting down
    /// (`ExitWindowsEx`). The calls fail with an access-denied error.
    pub fn protect_system(&mut self, yes: bool) -> &mut Self {
        self.limits.protect_system = yes;
        self
    }

    /// Stop the program using windows and other USER handles of processes outside
    /// its tree: it cannot send them messages, read their text, move, hide or close
    /// them. Processes outside, such as a test runner, can still see, capture and
    /// drive the program's windows.
    pub fn isolate_windows(&mut self, yes: bool) -> &mut Self {
        self.limits.isolate_windows = yes;
        self
    }

    /// When a process in the tree crashes (an unhandled exception), end it at once
    /// with the exception code as its exit code, instead of showing the "has stopped
    /// working" dialog and waiting for someone to close it. Every process in the tree
    /// runs with the `SEM_NOGPFAULTERRORBOX` error mode.
    pub fn no_crash_dialog(&mut self, yes: bool) -> &mut Self {
        self.limits.no_crash_dialog = yes;
        self
    }

    /// Run the program as the test account `name` (see [`accounts`]) instead of as the
    /// caller: it gets that account's own `HKEY_CURRENT_USER`, `AppData` and user
    /// folders, and its windows still open on the caller's desktop. The account must
    /// be free; it is taken until the [`Child`] is dropped.
    ///
    /// The account can read what the local Users group can, the `--map-copy` copies and
    /// the `temp_dir` folder; give it the program's own folder with [`Command::grant`].
    pub fn account(&mut self, name: impl Into<String>) -> &mut Self {
        self.account = Some(AccountChoice::Named(name.into()));
        self
    }

    /// Like [`Command::account`], with the first test account that is free.
    pub fn any_account(&mut self) -> &mut Self {
        self.account = Some(AccountChoice::Any);
        self
    }

    /// With [`Command::account`]: give the account modify rights on `dir` (and what
    /// is in it) before the program starts. The right stays on the folder.
    pub fn grant(&mut self, dir: impl Into<PathBuf>) -> &mut Self {
        self.grants.push(dir.into());
        self
    }

    /// Start from a minimal environment instead of the caller's: only the variables
    /// in [`CLEAN_ENV_KEEP`] and a `Path` of the Windows folders, plus those set with
    /// [`Command::env`] and [`Command::temp_dir`]. The program's behaviour then does
    /// not depend on what the caller happened to have set.
    pub fn clean_env(&mut self, yes: bool) -> &mut Self {
        self.clean_env = yes;
        self
    }

    /// Give the program its own temporary folder: `TMP` and `TEMP` point at `dir`,
    /// which is created when the program starts if it does not exist.
    pub fn temp_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        let dir = dir.as_ref().to_owned();
        self.env("TMP", &dir).env("TEMP", &dir);
        self.temp_dir = Some(dir);
        self
    }

    /// Cap the memory committed by the program and everything it starts, together.
    /// Allocations beyond it fail.
    pub fn memory_limit(&mut self, bytes: usize) -> &mut Self {
        self.limits.memory = Some(bytes);
        self
    }

    /// Cap the CPU time of the program and everything it starts at `percent` (1 to 100)
    /// of the whole machine.
    pub fn cpu_rate(&mut self, percent: u32) -> Result<&mut Self> {
        if !(1..=100).contains(&percent) {
            return Err(Error::msg(format!("CPU rate {percent}% is not between 1 and 100")));
        }
        self.limits.cpu_rate = Some(percent);
        Ok(self)
    }

    /// Run only on the logical processors whose bits are set in `mask` (bit 0 = CPU 0).
    pub fn cpu_affinity(&mut self, mask: usize) -> Result<&mut Self> {
        if mask == 0 {
            return Err(Error::msg("CPU affinity mask is empty"));
        }
        self.limits.affinity = Some(mask);
        Ok(self)
    }

    /// At most `n` processes may run at once in the program's tree (the program included);
    /// starting one more fails.
    pub fn max_processes(&mut self, n: u32) -> Result<&mut Self> {
        if n == 0 {
            return Err(Error::msg("max processes must be at least 1"));
        }
        self.limits.processes = Some(n);
        Ok(self)
    }

    /// Keep the program away from the clipboard: it can neither read what others
    /// copied nor put its own data there. Windows still lets it empty the clipboard.
    pub fn block_clipboard(&mut self, yes: bool) -> &mut Self {
        self.limits.block_clipboard = yes;
        self
    }

    /// Give the program its own global atom table (`GlobalAddAtom`, used by DDE and
    /// some single-instance checks) instead of the desktop's.
    pub fn private_global_atoms(&mut self, yes: bool) -> &mut Self {
        self.limits.private_atoms = yes;
        self
    }

    /// The mappings, in the order they are defined.
    pub fn mappings(&self) -> &[Mapping] {
        &self.maps
    }

    /// Start the program. It is running (resumed) when this returns.
    pub fn spawn(&self) -> Result<Child> {
        let mut copies = Copies { dirs: vec![], keep: self.keep_copies };
        let mut cmd = self.clone();
        for c in &self.copies {
            let dir = copy_target(&c.name);
            copies.dirs.push(dir.clone());
            copy_dir(&c.source, &dir).map_err(|e| Error::io(format!("copying `{}` to `{}`", c.source.display(), dir.display()), e))?;
            cmd.maps.push(Mapping::folder(&c.name, &dir)?);
        }
        if let Some(dir) = &cmd.temp_dir {
            // Created here, not in Command::temp_dir, so a Command can be built before the folder exists.
            std::fs::create_dir_all(dir).map_err(|e| Error::io(format!("creating temp folder `{}`", dir.display()), e))?;
        }
        let mut lease = None;
        if let Some(choice) = &self.account {
            let (name, l) = match choice {
                AccountChoice::Any => accounts::lease_any()?,
                AccountChoice::Named(n) => (n.clone(), accounts::lease(n)?),
            };
            let password = accounts::load_password(&name)?;
            for dir in copies.dirs.iter().chain(&cmd.temp_dir).chain(&self.grants) {
                accounts::grant(&name, dir)?;
            }
            cmd.base_env = Some(accounts::environment(&name, &password)?);
            cmd.logon = Some((name.clone(), password));
            lease = Some((name, l));
        }
        let inner = sys::spawn(&cmd)?;
        Ok(Child { inner, copies, lease })
    }
}

/// A new, unused folder name under the system temporary folder.
fn copy_target(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let tag: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let base = std::env::temp_dir();
    loop {
        let dir = base.join(format!("pwiso-{}-{}-{tag}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        if !dir.exists() {
            return dir;
        }
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Folders made by `map_copy`; removed on drop unless kept.
struct Copies {
    dirs: Vec<PathBuf>,
    keep: bool,
}

impl Drop for Copies {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        for dir in &self.dirs {
            // The job was just closed; its processes may take a moment to let go of files.
            for _ in 0..50 {
                if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
}

/// A running program started by [`Command::spawn`].
///
/// Dropping it, or [`Child::kill`], ends the program and every process it
/// started (they share a job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
/// To let it run on, call [`Child::wait`] first.
pub struct Child {
    // Declared first so it is dropped first: the program tree ends before its copies go.
    inner: sys::Child,
    copies: Copies,
    lease: Option<(String, accounts::Lease)>,
}

impl Child {
    /// The test account the program runs as, if any.
    pub fn account(&self) -> Option<&str> {
        self.lease.as_ref().map(|(n, _)| n.as_str())
    }

    /// Process id of the program.
    pub fn id(&self) -> u32 {
        self.inner.pid
    }

    /// Wait for the program to exit and return its exit code. Processes it
    /// started are left alone until the `Child` is dropped.
    pub fn wait(&mut self) -> Result<u32> {
        self.inner.wait(None).map(|c| c.expect("infinite wait returned"))
    }

    /// Wait up to `timeout` for the program to exit. `None` if it is still running.
    pub fn wait_timeout(&mut self, timeout: std::time::Duration) -> Result<Option<u32>> {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        self.inner.wait(Some(ms))
    }

    /// Wait until the program and every process it started have exited, and return
    /// the program's exit code. Use this for programs that start the real work in a
    /// child and exit (launchers, installers, `cmd /c start`). With `timeout`,
    /// `None` means something was still running when it passed.
    pub fn wait_all(&mut self, timeout: Option<std::time::Duration>) -> Result<Option<u32>> {
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        loop {
            if self.inner.active_processes()? == 0 {
                return self.inner.wait(None);
            }
            if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return Ok(None);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    /// Ids of the processes still running in the program's tree: the program and
    /// everything it started, however deep, even if a process in between has exited.
    /// Useful to find the windows of a program that opens them from a child process.
    pub fn process_ids(&self) -> Result<Vec<u32>> {
        self.inner.process_ids()
    }

    /// The folders made by [`Command::map_copy`], in the order of the calls.
    pub fn copies(&self) -> &[PathBuf] {
        &self.copies.dirs
    }

    /// The exit code if the program has exited, without waiting.
    pub fn try_wait(&mut self) -> Result<Option<u32>> {
        self.inner.wait(Some(0))
    }

    /// End the program and everything it started, with exit code 1.
    pub fn kill(&mut self) -> Result<()> {
        self.inner.kill()
    }
}

impl fmt::Debug for Child {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Child").field("pid", &self.inner.pid).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalised() {
        assert_eq!(check_name("q:").unwrap(), "Q:");
        assert_eq!(check_name(" com8 ").unwrap(), "COM8");
        assert_eq!(check_name("Q:\\").unwrap(), "Q:");
        for bad in ["", "1:", "QQ:", "a\\b", "a/b", "C:x", "x=y"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parse_picks_the_kind_of_target() {
        let tmp = std::env::temp_dir();
        let m = Mapping::parse(&format!("q:={}", tmp.display())).unwrap();
        assert_eq!(m.name(), "Q:");
        assert!(m.target().starts_with(r"\GLOBAL??\") && !m.target().contains(r"\\?\"), "{}", m.target());

        let m = Mapping::parse("com8=com12").unwrap();
        assert_eq!((m.name(), m.target()), ("COM8", r"\GLOBAL??\COM12"));

        let m = Mapping::parse(r"COM8=\Device\NamedPipe\x").unwrap();
        assert_eq!(m.target(), r"\Device\NamedPipe\x");

        assert!(Mapping::parse("Q:").is_err());
        assert!(Mapping::parse("Q:=").is_err());
        assert!(Mapping::parse(r"Q:=C:\definitely\not\here\pwiso").is_err());
        assert!(Mapping::nt_path("COM8", r"\\server\share").is_err());
    }

    #[test]
    fn later_mapping_of_a_name_wins() {
        let mut c = Command::new("x");
        c.map(Mapping::device("COM8", "COM1").unwrap()).map(Mapping::device("com8", "COM2").unwrap());
        assert_eq!(c.mappings().len(), 1);
        assert_eq!(c.mappings()[0].target(), r"\GLOBAL??\COM2");
    }
}
