# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2027-01-01

### Added

- `--temp DIR` (`Command::temp_dir`): a temporary folder of its own for the program.
- `--wait-tree` (`Child::wait_all`): wait for the program and everything it started.
- `--timeout SECS`: end the program tree after a time limit; exit code 124.
- Job limits for the program tree: `--memory-limit`, `--cpu-rate`, `--cpus`,
  `--max-processes`, `--no-clipboard` and `--private-atoms`, with matching
  `Command` methods.
- `Child::wait_timeout` and `Child::process_ids` (every process in the tree).
- `--map-copy NAME=DIR` (`Command::map_copy`): map a drive letter to a fresh copy
  of a folder for each run, removed afterwards; `--keep-copies` keeps it.
- `--protect-system` (`Command::protect_system`): the program tree cannot change
  system parameters or display settings, create or switch desktops, or log off
  and shut down Windows.
- `--isolate-windows` (`Command::isolate_windows`): the program tree cannot use
  windows of processes outside it; outside processes can still use its windows.
- `--no-crash-dialog` (`Command::no_crash_dialog`): a crashing process ends at once
  with the exception code instead of waiting on an error dialog.
- `--clean-env` (`Command::clean_env`, `CLEAN_ENV_KEEP`): start the program from a
  minimal environment instead of the caller's.
- Test accounts: `pwiso accounts create | list | delete`, `--account NAME|any` and
  `--grant DIR` (`Command::account`, `any_account`, `grant`, the `accounts` module)
  run a program as a local test user with its own HKCU, AppData and user folders,
  with its windows on the caller's desktop.

### Changed

- README and crate docs describe every kind of isolation pwiso offers, and the
  1023-character command-line limit. `--no-clipboard` documents that Windows
  still lets the program empty the clipboard.

### Fixed

- Starting several programs at once no longer fails with "An instance of the
  service is already running" while the Secondary Logon service is starting up.

## [0.1.0] - 2026-12-12

### Added

- `pwiso run [options] -- PROGRAM [ARGS]...` starts PROGRAM in a new logon session
  of the current user, where `--map NAME=TARGET` makes a drive letter or device name
  resolve to a folder, another device name or an NT path. Child processes see the
  same mappings; no other process does.
- `--env`, `--cwd`, `--new-console` and `--quiet` options.
- Exit code of PROGRAM is passed through; pwiso's own errors exit with 125.
- PROGRAM and everything it starts end when pwiso ends or is killed (job object).
- stdin, stdout and stderr are passed to PROGRAM.
- Library API: `pwiso::Command`, `pwiso::Mapping`, `pwiso::Child`.
- Licensed under Apache-2.0.

[Unreleased]: https://github.com/kazakan/pwiso/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/kazakan/pwiso/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/kazakan/pwiso/releases/tag/v0.1.0

