# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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

[Unreleased]: https://github.com/kazakan/pwiso/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/kazakan/pwiso/releases/tag/v0.1.0

