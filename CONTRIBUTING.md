# Contributing to hotswap

This is the guide to working on hotswap: setting up, building and checking a change, the test machines,
and the other technical pieces. The [README](README.md) covers using it.

## Getting started

```sh
git clone https://github.com/farhadzaidi/hotswap.git
cd hotswap
cargo build                      # the pinned toolchain installs itself first
tools/check.sh                   # formatting, clippy, every test (on Linux, prefer tools/linux/check.sh)
```

Then try a change without touching your own logins, in the sandbox: a throwaway home with fake servers and
stand-ins for the apps.

```sh
cargo build -p hotswap -p hotswap-sandbox
target/debug/sandbox up
target/debug/sandbox account add anthropic work
target/debug/sandbox signin claude-code work
target/debug/sandbox list
target/debug/sandbox down --rm
```

Read [docs/spec.md](docs/spec.md) for what hotswap does, rule by rule, and
[docs/architecture.md](docs/architecture.md) for how the crates fit together.

## Where things are

hotswap is one Rust binary that plays three roles: the commands you run, a background daemon that owns all
of hotswap's state, and the hook client that Claude Code and Codex run at the end of each turn. The
workspace splits it into crates:

| Folder | What's in it |
| --- | --- |
| `crates/protocol` | The daemon's API: every message, how they're framed, the version, and the JSON Schema in `api/schema.json`. |
| `crates/core` | Every decision hotswap makes, as plain functions: which account to pick, what a usage reading means, what to print. |
| `crates/engine` | The daemon's state and event loop. |
| `crates/adapters` | Everything that touches the outside world: files, the encrypted vault, the OS password store, the apps' logins, the HTTP calls, processes, file watching, the background service. |
| `crates/hotswap` | The binary itself: the command line, the hook client, the daemon's socket, `install`, `doctor`. |
| `crates/sandbox` | Fakes of the outside world, fake Anthropic and OpenAI servers, stand-ins for `claude` and `codex`, the scenario tests, and the `sandbox` tool. |
| `site/` | The download page, published with GitHub Pages. Its Commands section lists every command in `hotswap help`, and a test keeps the two in step. |
| `tools/` | The check scripts, `install.sh` (a build of your own), the release's install and uninstall scripts in `install/` and `uninstall/`, the release's macOS build in `macos/build-release.sh`, and the test-machine scripts. |
| `docs/` | [spec.md](docs/spec.md) (what hotswap does, rule by rule), [architecture.md](docs/architecture.md) (how it's built), [api.md](docs/api.md) (the daemon's API, for apps that build on it), [testing.md](docs/testing.md) (the test layers), and [releasing/](docs/releasing/README.md) (cutting a release and publishing to Homebrew). |

## Sending a change

Work on a branch, run the checks for every OS your change touches (below), and open a pull request against
`main`. Keep one commit per logical change, with a message that says what changed and why. A change in
behavior updates [docs/spec.md](docs/spec.md) in the same pull request.

Contributions are accepted under hotswap's licence, GPL-3.0-or-later with the additional terms in
[NOTICE](NOTICE), and you keep the copyright in yours. There's no contributor agreement to sign.

## Toolchain

- **Rust:** stable, edition 2024, pinned in `rust-toolchain.toml`. `rustup` installs it on first use.
- **Release profile:** optimized for size (`opt-level = "s"`), stripped, with full LTO and one codegen unit.
- **Docker:** for the Linux checks and the contract check.
- **Licence notices:** `cargo-about` (`cargo install --locked --features cli cargo-about@0.9.3`), when
  `Cargo.lock` changes (below). It's a build tool, not a dependency of the binary.
- **Windows checks:** `cargo-xwin` (`cargo install cargo-xwin`), clang (Xcode's on macOS; on Linux the
  `clang` package, with its `clang-cl`), and the Rust target for the host's architecture,
  `aarch64-pc-windows-msvc` or `x86_64-pc-windows-msvc`, which the script adds itself.
- **Test machines:** a VM or spare computer for each OS you test on, reached over SSH. "Test machines"
  below says what each needs.

## Checks

Every change passes `tools/check.sh`. Builds, test runs, and test-machine runs take more than a few seconds, so run
them in the background with their output in a file.

| Script | Runs on | What it does |
| --- | --- | --- |
| `tools/check.sh` | macOS or Linux | `cargo fmt --check`, clippy over every target with `-D warnings`, and every test. |
| `tools/linux/check.sh` | macOS or Linux, with Docker | `tools/check.sh` in a Debian container built from `tools/linux/Dockerfile`. The repository is mounted at `/work`, and the build goes to named volumes, so the host's `target/` is untouched. Arguments run instead, such as `bash` or `cargo test -p hotswap-adapters`. |
| `tools/windows/check.sh` | macOS or Linux, with a Windows test machine | Clippy for Windows on the machine's architecture, then the workspace's tests, cross-built with `cargo-xwin` and run on the Windows test machine over SSH. `--build` stops after the build; a test name filter goes to every test program. |
| `tools/contract/check.sh` | macOS or Linux, with Docker | Opt-in: the real Claude Code and Codex against fake servers (see [testing.md](docs/testing.md)). |

On Linux, prefer `tools/linux/check.sh` to running `tools/check.sh` natively: the container keeps the tests
away from your desktop session and its D-Bus. Each daemon the tests start takes one inotify instance, and
Linux allows 128 per user by default, shared with the host's other programs; on a busy desktop the live
tests can fail with "Too many open files". Run them with fewer threads then:

```sh
tools/linux/check.sh bash -c 'cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && RUST_TEST_THREADS=2 cargo test --workspace'
```

cargo-xwin downloads the Windows SDK and compiles the C parts (the bundled SQLite and `ring`) with clang.
On Linux it drives clang as `clang-cl`, whose copy of the SDK has the mixed-case header names SQLite
includes, which a case-sensitive file system needs. The script names the toolchain's `llvm-ar` as
`llvm-lib`, which it archives with. The end-to-end tests find the binary beside their own folder, as cargo
lays them out.

## The API schema

`api/schema.json` is generated from the message types in `crates/protocol`, and a test fails when it is out
of date. After changing a message, rewrite it and check it in with the change:

```sh
HOTSWAP_WRITE_SCHEMA=1 cargo test -p hotswap-protocol --test schema
```

Another test reads every `json client` and `json daemon` example in [api.md](docs/api.md), so a changed message
needs its examples changed too.

## Third-party notices

`THIRD-PARTY-NOTICES.md` holds the licences of the crates the released binary is built from, and ships in
every release archive beside LICENSE and NOTICE. `cargo-about` writes it from `about.toml` (the accepted
licences and the release's targets) and the template `about.hbs`. CI fails when it is out of date, so
whenever `Cargo.lock` changes, rewrite it and check it in with the change:

```sh
cargo fetch --locked
cargo about generate --frozen --fail -m crates/hotswap/Cargo.toml -c about.toml -o THIRD-PARTY-NOTICES.md about.hbs
```

A crate under a licence `about.toml` doesn't accept fails the generation. Adding a licence to the list is
the owner's call, as a new dependency is.

## Test machines

A test machine runs hotswap away from your own machine and logins, for checks by hand and by script
([testing.md](docs/testing.md) says what each offers). It's a VM or a spare computer whose state nobody
minds losing, never the one you work at, and it has only invented accounts. Throw it away or reset it after
a run.

The scripts reach it over SSH with a key, through these settings (`tools/lib/machine.sh`):

| Variable | Is |
| --- | --- |
| `TEST_MACHINE_HOST` | its address |
| `TEST_MACHINE_PORT` | its SSH port, 22 if unset |
| `TEST_MACHINE_USER` | the user to log in as |
| `TEST_MACHINE_KEY` | the private key that user accepts, so nothing asks for a password |
| `TEST_MACHINE_OS` | `macos`, `windows`, or `linux`; a script for one OS checks it |
| `TEST_MACHINE_KNOWN_HOSTS` | where its host key is kept, `target/test-machine/known_hosts` if unset |
| `TEST_MACHINE_ARCH` | Windows only: `arm64` or `x64`, the build to copy over; this host's by default |

What each machine needs:

| Machine | Needs |
| --- | --- |
| Windows 11, ARM64 or x64 | A standard (not administrator) user, logged on to the console at every boot, so its interactive session (Credential Manager, the logon task) exists. The OpenSSH server, with Windows PowerShell as its shell and your key for that user. No sleep or automatic updates. |
| Ubuntu with GNOME on Wayland | A user logged on to the desktop at boot, with its user service manager, and `sudo` without a password. |
| macOS | A user logged on to the desktop, Remote Login (SSH) with your key, and `sudo` without a password. |

| Script | Does |
| --- | --- |
| `tools/windows/check.sh` | Runs the workspace's tests on the Windows machine (see "Checks"). |
| `tools/windows/console.sh <command> [minutes]` | Runs a `cmd.exe` command in the console session, waits for it (ten minutes at most by default), prints its output, and exits with its status. |
| `tools/windows/ssh.sh [command]` | Runs a PowerShell command, or opens a shell. |
| `tools/windows/copy.sh <from> <to>` | Copies files; a `machine:` path is on the machine. |

On macOS and Ubuntu, reach the machine with `ssh -i "$TEST_MACHINE_KEY" -p "$TEST_MACHINE_PORT"
"$TEST_MACHINE_USER@$TEST_MACHINE_HOST"`, and `scp` with the same options.

Tests on Windows run as the standard user. A session opened over SSH with a key has no stored
credentials, so Credential Manager refuses it, and the tests use the folder store. Anything that needs
Credential Manager, the logon task, or the desktop runs in the console session, through a one-time
scheduled task. `console.sh` registers it through the Task Scheduler's COM interface, because a standard
user's SSH session can't reach the ScheduledTasks cmdlets. The SSH user must be the one logged on to the
console.

If the machine is a VM on a machine you share with other work, run one at a time, check free memory first
(`memory_pressure` on macOS, `free -g` on Linux), don't run Docker alongside it, and stop it as soon as
you're done.

## Installing a build

```sh
tools/install.sh                  # macOS or Linux, after each change
```

`install.sh` builds a release binary, signs it on macOS, puts it at `~/.local/bin/hotswap`, and runs
`hotswap install` from there, which points the hooks and the background service at that path and restarts
the daemon through the service.
Arguments go on to `hotswap install`, such as `--no-auto`. The build's output goes to
`target/install-build.log`.

Never run it, or any `hotswap` command, during development unless you mean to change your own setup. Use
the sandbox instead.

On Windows, build `hotswap.exe` with `cargo build --release`, copy it to
`%LOCALAPPDATA%\Programs\hotswap\hotswap.exe`, and run `hotswap install` from there.

This is for a build of your own. People who use hotswap install a release with the scripts in
`tools/install/` (see [Releasing](docs/releasing/README.md)).

## Signing and the Keychain on macOS

`install.sh` signs each build ad hoc. The Keychain lets a program read an item without asking only when
the program's partition is on the item's partition list, and a program signed without an Apple team has
the partition `cdhash:<its hash>`, which changes with every build, whatever certificate signed it. So
hotswap keeps its Keychain items (its vault key, and Claude Code's login on macOS) through
`/usr/bin/security`, as Claude Code does: its partition is `apple-tool:`, the same for every build of
hotswap. The secret goes to `security -i` on standard input, never in its arguments.

An install from before that kept the vault key in an item only hotswap's own build could read. The
first read through `security` asks once; `install.sh` makes that read itself, so the question comes while
you watch, and says to click Always Allow. It also takes the signing keychain those versions made,
`~/Library/Keychains/hotswap-signing.keychain-db`, off the keychain search list and deletes it with its
password file: once locked, a keychain on that list can make macOS ask for its password, which nobody
knows.
