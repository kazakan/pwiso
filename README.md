# pwiso

[![CI](https://github.com/kazakan/pwiso/actions/workflows/ci.yml/badge.svg)](https://github.com/kazakan/pwiso/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/pwiso.svg)](https://crates.io/crates/pwiso)

Run several copies of a Windows program side by side, each with its own drive
letters and COM ports, as ordinary windows on the same desktop.

```
pwiso run --map Q:=D:\runs\1 --map COM8=COM12 -- C:\app\app.exe
pwiso run --map Q:=D:\runs\2 --map COM8=COM13 -- C:\app\app.exe
```

Both copies open `Q:\...` and `COM8`. The first one really works in `D:\runs\1`
and talks to `COM12`; the second in `D:\runs\2` and to `COM13`. Nothing else on
the machine sees `Q:` or the changed `COM8`.

## Why

Some programs can't be told where to work: the drive letter and the serial port
are fixed. One copy at a time is fine; two copies collide on the same folder and
the same port. Containers and virtual machines separate them, but their windows
are no longer on your desktop, where a test runner, a screen recorder or a person
can see them, take screenshots and send input.

pwiso changes only what those names mean, for one program and the processes it
starts. The program still runs as you, on your desktop, with your rights. No
administrator rights, drivers or code injection are needed.

Typical uses:

- running GUI or hardware-in-the-loop tests of such a program in parallel, one
  folder and one (real or virtual) serial port per copy;
- starting each run from a clean folder;
- pointing a program at a fake device (for example a named pipe) instead of real
  hardware.

## Install

```
cargo install pwiso
```

or download `pwiso.exe` from the [releases](https://github.com/kazakan/pwiso/releases)
(x64 and ARM64). pwiso works on Windows 10 and 11.

## Usage

```
pwiso run [options] -- PROGRAM [ARGS]...
```

| Option | Meaning |
| --- | --- |
| `-m`, `--map NAME=TARGET` | Inside PROGRAM, `NAME` resolves to `TARGET`. Repeatable. |
| `--map-copy NAME=DIR` | Like `--map`, but to a fresh copy of the folder `DIR`, made for this run and removed afterwards. Every run starts from the same files, and `DIR` is never changed. Repeatable. |
| `--keep-copies` | Keep the `--map-copy` folders afterwards, e.g. to look at what a failed test left; their paths are printed to stderr. |
| `-e`, `--env KEY=VALUE` | Set an environment variable for PROGRAM. Repeatable. |
| `--clean-env` | Start from a minimal environment instead of pwiso's: Windows' own variables (`SystemRoot`, `ComSpec`, `TEMP`, `USERPROFILE`, ...) and a `Path` of the Windows folders. `--env` and `--temp` still apply. The program then behaves the same whoever starts it. |
| `-C`, `--cwd DIR` | Working directory for PROGRAM. Default: the current one. |
| `--new-console` | Give a console PROGRAM its own console window instead of pwiso's stdin, stdout and stderr. |
| `--temp DIR` | Point `TMP` and `TEMP` at `DIR` (created if missing), so copies don't share temporary files. |
| `--wait-tree` | Wait until PROGRAM and every process it started have exited, not just PROGRAM. For launchers that start the real program and exit. |
| `--timeout SECS` | End PROGRAM and everything it started after `SECS` seconds, and exit with 124. |
| `-q`, `--quiet` | Don't print `pwiso: pid N` to stderr. |

Limits apply to PROGRAM and everything it starts, together:

| Option | Meaning |
| --- | --- |
| `--memory-limit SIZE` | Cap on committed memory, e.g. `512M`, `2G`. Allocations beyond it fail. |
| `--cpu-rate PERCENT` | Cap on CPU time, 1 to 100 percent of the whole machine. |
| `--cpus LIST` | Run only on these logical CPUs, e.g. `0,2-3`. |
| `--max-processes N` | At most `N` processes at once; starting more fails. |
| `--no-clipboard` | No reading or writing the clipboard, so a copy can't see or overwrite what another copied. |
| `--isolate-windows` | The program can't use windows of processes outside its tree: no reading their text, sending them messages, moving, hiding or closing them (it can still find them). Processes outside, such as a test runner, can still see, capture and drive the program's windows. |
| `--no-crash-dialog` | A process in the tree that crashes ends at once, with the exception code as its exit code (e.g. `0xC0000005`), instead of showing the "has stopped working" dialog and waiting for someone to close it. |
| `--protect-system` | No changing machine-wide settings that other programs see: system parameters (mouse, keyboard, fonts, wallpaper), display settings such as the resolution, new desktops, logging off or shutting down. The calls fail with access denied. |
| `--private-atoms` | A global atom table of its own (`GlobalAddAtom`, DDE) instead of the desktop's. |

`NAME` is a drive letter (`Q:`) or a device name (`COM8`, `LPT1`, or any other
name a program opens as `\\.\NAME`). `TARGET` is one of:

| TARGET | Example | Meaning |
| --- | --- | --- |
| an existing folder | `Q:=D:\runs\1` | `Q:\a.txt` is `D:\runs\1\a.txt` |
| a device name | `COM8=COM12` | opening `COM8` opens `COM12` |
| an NT path (one leading `\`) | `COM8=\Device\NamedPipe\fake_com8` | opening `COM8` opens the named pipe `\\.\pipe\fake_com8` |

A mapping may also hide a name that exists: `--map D:=E:\copy-of-d` shows the
program `E:\copy-of-d` as its D: drive.

pwiso prints the program's process id to stderr, waits for it and exits with its
exit code. If pwiso itself fails (bad arguments, the program can't start) it exits
with 125. When pwiso ends or is killed, the program and every process it started
end too, so a test runner can clean up by killing pwiso. Without `--wait-tree`,
processes PROGRAM leaves running are ended when it exits.

The program gets pwiso's stdin, stdout and stderr, so console programs work in
pipes and scripts as usual.

### From Rust

pwiso is also a library:

```rust
use pwiso::{Command, Mapping};

let mut child = Command::new(r"C:\app\app.exe")
    .arg("--verbose")
    .map(Mapping::folder("Q:", r"D:\runs\1")?)
    .map(Mapping::device("COM8", "COM12")?)
    .spawn()?;
println!("pid {}", child.id());
let exit_code = child.wait()?;
```

Dropping the `Child` (or `Child::kill`) ends the program and everything it started.
`Command` also has `map_copy`, `keep_copies`, `clean_env` (which keeps the variables in `CLEAN_ENV_KEEP`), `temp_dir`, `memory_limit`, `cpu_rate`, `cpu_affinity`,
`max_processes`, `block_clipboard`, `private_global_atoms`, `protect_system`, `isolate_windows` and `no_crash_dialog`; `Child` has
`wait_timeout`, `wait_all` (the whole tree), `copies` (where the copies are) and `process_ids`, which lists every
process in the tree, handy for finding the windows of a program that opens them
from a child process.

## How it works

Windows resolves drive letters and device names through the object manager's
DOS device directory, `\??`. `C:` there is a symbolic link to
`\Device\HarddiskVolume3`, `COM8` a link to something like `\Device\Serial1`.
Windows keeps one such directory per logon session and looks there before the
global one (`\GLOBAL??`); that is why a drive made with `subst` or `net use` is not
visible in an elevated window.

pwiso:

1. starts PROGRAM suspended in a new logon session of the current user
   (`CreateProcessWithLogonW` with `LOGON_NETCREDENTIALS_ONLY`, as `runas /netonly`
   does), so it gets a DOS device directory of its own;
2. creates the mappings as symbolic links in that directory (it opens the
   directory while impersonating the new process); targets are looked up in
   `\GLOBAL??`, so mappings never chain into each other;
3. puts the process in a job object that kills it, and what it starts, when pwiso
   goes away, and that carries the memory, CPU, process and clipboard limits;
4. resumes it.

Child processes inherit the logon session and therefore the mappings. Because the
names are resolved in the kernel, every way of opening a file or a device sees
them: Win32, the C runtime, .NET, Java, 32-bit and 64-bit programs alike.

## Limits

- **Network logons.** Outbound network logons from the program (SMB shares, NTLM
  proxies) use placeholder credentials and fail. Drives mapped with `net use` in
  your session are not visible inside; map the share to a letter with `--map`
  only if it is reachable without credentials.
- **Only names in `\??`.** TCP and UDP ports, named mutexes, shared memory, the
  registry and `%APPDATA%` are shared with every other process, as usual. A
  program that allows only one running copy (through a named mutex) still does.
  `--temp` covers programs that use the temporary folder; `--env` can point other
  variables elsewhere, for programs that read them.
- **Port lists.** A program that lists serial ports (registry
  `HARDWARE\DEVICEMAP\SERIALCOMM`, SetupAPI) still sees the real list, without
  mapped names that don't exist globally.
- **Input focus.** All copies share one desktop, so keyboard input goes to the
  window in front. Tools that drive several copies at once need to take turns
  for input; screenshots of each window work in parallel.
- pwiso needs the Secondary Logon service (`seclogon`), which is enabled by default.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).


