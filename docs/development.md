# hotswap: development

How to build hotswap, check a change, and use the test machines. [testing.md](testing.md) says what the
tests cover.

## Toolchain

- **Rust:** stable, edition 2024, pinned in `rust-toolchain.toml`. `rustup` installs it on first use.
- **Release profile:** stripped, with full LTO and one codegen unit, which keep the binary small.
- **Docker:** for the Linux checks and the contract check.
- **Windows checks:** QEMU (`brew install qemu`), `cargo-xwin`, and the Rust target
  `aarch64-pc-windows-msvc`, which the script adds itself.
- **Test machines:** QEMU for the Windows and Ubuntu VMs, and Tart (`brew install cirruslabs/cli/tart`)
  for the macOS VM.

## Checks

Every change passes `tools/check.sh`. Builds, test runs, and VM runs take more than a few seconds, so run
them in the background with their output in a file.

| Script | Runs on | What it does |
| --- | --- | --- |
| `tools/check.sh` | macOS or Linux | `cargo fmt --check`, clippy over every target with `-D warnings`, and every test. |
| `tools/linux/check.sh` | macOS, with Docker | `tools/check.sh` in a Debian container built from `tools/linux/Dockerfile`. The repository is mounted at `/work`, and the build goes to named volumes, so the host's `target/` is untouched. Arguments run instead, such as `bash` or `cargo test -p hotswap-adapters`. |
| `tools/windows/check.sh` | macOS, with the VM up | Clippy for Windows on ARM, then the workspace's tests, cross-built with `cargo-xwin` and run in the Windows VM over SSH. `--build` stops after the build; a test name filter goes to every test program. |
| `tools/contract/check.sh` | macOS, with Docker | Opt-in: the real Claude Code and Codex against fake servers (see [testing.md](testing.md)). |

cargo-xwin downloads the Windows SDK and compiles the C parts (the bundled SQLite and `ring`) with clang.
The script names the toolchain's `llvm-ar` as `llvm-lib`, which it archives with. The end-to-end tests find
the binary beside their own folder, as cargo lays them out.

## The API schema

`api/schema.json` is generated from the message types in `crates/protocol`, and a test fails when it is out
of date. After changing a message, rewrite it and check it in with the change:

```sh
HOTSWAP_WRITE_SCHEMA=1 cargo test -p hotswap-protocol --test schema
```

Another test reads every `json client` and `json daemon` example in [api.md](api.md), so a changed message
needs its examples changed too.

## Test machines

Three VMs run hotswap away from your machine, for checks by hand and by script ([testing.md](testing.md)
says what each offers). Each keeps its disk and SSH key outside the repository, under `~/VMs`, and every
script works with no one at the screen. The credentials are test credentials, not secrets.

| Machine | Scripts | Reached by | Screen | User / password | RAM | Disk |
| --- | --- | --- | --- | --- | --- | --- |
| Windows 11 ARM64 (QEMU) | `tools/windows/` | SSH `127.0.0.1:2232` | VNC `127.0.0.1:5916` | `hotswap` / `hotswap` | 6 GB | 18 GB |
| Ubuntu 26.04 with GNOME (QEMU) | `tools/linux/vm/` | SSH `127.0.0.1:2242` | VNC `127.0.0.1:5917` | `hotswap` / `hotswap` | 4 GB | 7 GB |
| macOS 15 (Tart) | `tools/macos/vm/` | SSH to `tart ip hotswap-macos`, `tart exec` | `tart run` without `--no-graphics` | `admin` / `admin` | 4 GB | a clone of Tart's 33 GB cached image; only changed blocks take space |

The Mac has 24 GB, shared with other work. Run one VM at a time, check `memory_pressure` before booting
one, and stop it as soon as you're done. SSH takes only the key; the passwords are for the screen.

Every VM has the same scripts: `start.sh` boots it with no window and waits for SSH, `stop.sh` shuts it
down cleanly (or powers it off after two minutes), `ssh.sh [command]` runs a command or opens a shell,
`copy.sh <from> <to>` copies files (a `vm:` path is in the VM), and `screenshot.sh <file.png>` saves the
screen. They share `tools/lib/vm-ssh.sh`, and the QEMU VMs also `tools/lib/qemu-vm.sh`.

### The Windows VM

A Windows 11 ARM64 VM with its disk, firmware variables, and SSH key in `~/VMs/hotswap-windows`
(`HOTSWAP_WINDOWS_VM_DIR`).

| Script | Does |
| --- | --- |
| `tools/windows/console.sh <command> [minutes]` | Runs a `cmd.exe` command in the console session, waits for it (ten minutes at most by default), prints its output, and exits with its status. |
| `tools/windows/setup-user.ps1` | Adds the `hotswap` test user, once, from an administrator's shell. |

Tests run as `hotswap`, a standard user who logs on to the console at boot. A session opened over SSH with
a key has no stored credentials, so Credential Manager refuses it. The tests therefore use the folder
store. Anything that needs Credential Manager, the logon task, or the desktop runs in the console session,
through a one-time scheduled task. `console.sh` registers it through the Task Scheduler's COM interface,
because a standard user's SSH session can't reach the ScheduledTasks cmdlets.

### The Ubuntu desktop VM

Ubuntu 26.04 LTS on ARM64, with its disk, firmware variables, cloud-init seed, and SSH key in
`~/VMs/hotswap-ubuntu` (`HOTSWAP_UBUNTU_VM_DIR`). `hotswap` logs on to a GNOME 50 Wayland session at boot,
with no lock screen, notification banners, or first-login tour, and has `sudo` without a password.

`tools/linux/vm/create.sh` builds it once, in about ten minutes: it downloads the Ubuntu cloud image and
checks it against the published checksum, then boots it with `user-data.yaml`, which installs the desktop
and powers off. It uses the cloud image and cloud-init, which autoinstall is built on, rather than the
desktop installer, so no installer image has to be repacked, and the download is a tenth the size.

### The macOS VM

`hotswap-macos`, a Tart clone of `ghcr.io/cirruslabs/macos-sequoia-base:latest` (macOS 15), which logs
`admin` on to the desktop at boot and has `sudo` without a password. Tart keeps its disk; the SSH key is in
`~/VMs/hotswap-macos` (`HOTSWAP_MACOS_VM_DIR`). The scripts refuse a VM name that starts with `snappy-`,
which belongs to another project.

`tools/macos/vm/setup.sh` builds it once: it clones the image, puts the SSH key in through the guest
agent, and runs `guest-setup.sh` inside, which keeps the screen awake.

## Installing a build

```sh
tools/macos/signing-identity.sh   # macOS, once
tools/install.sh                  # macOS or Linux, after each change
```

`install.sh` builds a release binary, signs it on macOS, puts it at `~/.local/bin/hotswap`, and runs
`hotswap install`, which writes the hooks and restarts the daemon through the background service.
Arguments go on to `hotswap install`, such as `--no-auto`. The build's output goes to
`target/install-build.log`.

Never run it, or any `hotswap` command, during development unless you mean to change your own setup. Use
the sandbox instead.

## Signing on macOS

macOS ties a Keychain "Always Allow" to the program's signature. `tools/macos/signing-identity.sh` creates
a self-signed code-signing identity, `hotswap Local Signing`, in a keychain of its own,
`~/Library/Keychains/hotswap-signing.keychain-db`. Its password sits in a file only you can read, in
hotswap's settings folder, so `install.sh` unlocks it without asking. Every build signed with it carries
the same signature, so the Keychain asks once. Without it, builds are signed ad hoc, and macOS asks again
after each rebuild. Running the script again changes nothing.

## Conventions

[AGENTS.md](../AGENTS.md) has the rules for code, comments, errors, secrets, and dependencies.
[architecture.md](architecture.md) has the lints and the approved dependencies.
