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

## Toolchain

- **Rust:** stable, edition 2024, pinned in `rust-toolchain.toml`. `rustup` installs it on first use.
- **Release profile:** stripped, with full LTO and one codegen unit, which keep the binary small.
- **Docker:** for the Linux checks and the contract check.
- **Licence notices:** `cargo-about` (`cargo install --locked --features cli cargo-about@0.9.3`), when
  `Cargo.lock` changes (below). It's a build tool, not a dependency of the binary.
- **Windows checks:** `cargo-xwin` (`cargo install cargo-xwin`), clang (Xcode's on macOS; on Linux the
  `clang` package, with its `clang-cl`), and the Rust target for the host's architecture,
  `aarch64-pc-windows-msvc` or `x86_64-pc-windows-msvc`, which the script adds itself.
- **Test machines:** QEMU for the Windows and Ubuntu VMs, and Tart for the macOS VM. "Test machines"
  below lists the packages for each host.

## Checks

Every change passes `tools/check.sh`. Builds, test runs, and VM runs take more than a few seconds, so run
them in the background with their output in a file.

| Script | Runs on | What it does |
| --- | --- | --- |
| `tools/check.sh` | macOS or Linux | `cargo fmt --check`, clippy over every target with `-D warnings`, and every test. |
| `tools/linux/check.sh` | macOS or Linux, with Docker | `tools/check.sh` in a Debian container built from `tools/linux/Dockerfile`. The repository is mounted at `/work`, and the build goes to named volumes, so the host's `target/` is untouched. Arguments run instead, such as `bash` or `cargo test -p hotswap-adapters`. |
| `tools/windows/check.sh` | macOS or Linux, with the VM up | Clippy for Windows on the host's architecture, then the workspace's tests, cross-built with `cargo-xwin` and run in the Windows VM over SSH. `--build` stops after the build; a test name filter goes to every test program. |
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
every release archive beside LICENSE. `cargo-about` writes it from `about.toml` (the accepted licences and
the release's targets) and the template `about.hbs`. CI fails when it is out of date, so whenever
`Cargo.lock` changes, rewrite it and check it in with the change:

```sh
cargo fetch --locked
cargo about generate --frozen --fail -m crates/hotswap/Cargo.toml -c about.toml -o THIRD-PARTY-NOTICES.md about.hbs
```

A crate under a licence `about.toml` doesn't accept fails the generation. Adding a licence to the list is
the owner's call, as a new dependency is.

## Test machines

Three VMs run hotswap away from your machine, for checks by hand and by script ([testing.md](docs/testing.md)
says what each offers). Each keeps its disk and SSH key outside the repository, under `~/VMs`, and every
script works with no one at the screen. The credentials are test credentials, not secrets.

| Machine | Scripts | Reached by | Screen | User / password | RAM | Disk |
| --- | --- | --- | --- | --- | --- | --- |
| Windows 11 (QEMU) | `tools/windows/` | SSH `127.0.0.1:2232` | VNC `127.0.0.1:5916` | `hotswap` / `hotswap` | 6 GB | 18 GB |
| Ubuntu 26.04 with GNOME (QEMU) | `tools/linux/vm/` | SSH `127.0.0.1:2242` | VNC `127.0.0.1:5917` | `hotswap` / `hotswap` | 4 GB | 7 GB |
| macOS 15 (Tart) | `tools/macos/vm/` | SSH to `tart ip hotswap-macos`, `tart exec` | `tart run` without `--no-graphics` | `admin` / `admin` | 4 GB | a clone of Tart's 33 GB cached image; only changed blocks take space |

The QEMU VMs run the host's own architecture, on its hypervisor: Windows 11 ARM64 and Ubuntu arm64 on an
Apple Silicon Mac, Windows 11 x64 and Ubuntu amd64 on an x86-64 PC. A VM built on one can't move to the
other.

Run one VM at a time on a machine shared with other work, check free memory first (`memory_pressure` on
macOS, `free -g` on Linux), and stop the VM as soon as you're done. SSH takes only the key; the passwords
are for the screen.

Every VM has the same scripts: `start.sh` boots it with no window and waits for SSH, `stop.sh` shuts it
down cleanly (or powers it off after two minutes), `ssh.sh [command]` runs a command or opens a shell,
`copy.sh <from> <to>` copies files (a `vm:` path is in the VM), and `screenshot.sh <file.png>` saves the
screen. `create.sh` (`setup.sh` for macOS) builds the VM once.

### Hosts

| Host | VMs | Install |
| --- | --- | --- |
| macOS on Apple Silicon | Windows, Ubuntu, macOS | `brew install qemu cirruslabs/cli/tart`, and `swtpm` only for a Windows VM with a TPM |
| Fedora on x86-64 | Windows, Ubuntu | `sudo dnf install qemu-system-x86 qemu-img edk2-ovmf swtpm genisoimage` |
| Debian or Ubuntu on x86-64 | Windows, Ubuntu | `sudo apt install qemu-system-x86 qemu-utils ovmf swtpm genisoimage` |
| Linux on ARM64 | Windows, Ubuntu (untried) | Fedora: `qemu-system-aarch64 qemu-img edk2-aarch64 genisoimage`; Debian: `qemu-system-arm qemu-utils qemu-efi-aarch64 genisoimage` |

The macOS VM needs Tart, which needs an Apple Silicon Mac; its scripts stop at once anywhere else.

**KVM on Linux.** The VMs need hardware virtualization. Turn on SVM Mode (AMD) or Intel Virtualization
Technology (VT-x) in the PC's firmware (BIOS) settings and reboot. Then `lsmod | grep kvm` lists `kvm_amd`
or `kvm_intel`, and `/dev/kvm` exists. Fedora lets every user open it; elsewhere, join its group
(`sudo usermod -aG kvm "$USER"`) and log in again. Without KVM the scripts stop and say what to do.

### How the scripts are put together

| File | Decides |
| --- | --- |
| `tools/lib/host.sh` | Everything that depends on the host, in one place: its OS and architecture, and for QEMU the emulator, the accelerator (`hvf` on macOS, `kvm` on Linux), the machine (`virt` with GICv3 on ARM64, `q35` on x86-64), the CPU, the screen, the TPM model, and the UEFI firmware, found among the places Homebrew and the Linux distributions install it. Also how to make an ISO (`hdiutil`, or `genisoimage`, `mkisofs`, or `xorrisofs`) and a SHA-256 sum. |
| `tools/lib/qemu-vm.sh` | What the QEMU VMs share, with no platform in it: starting QEMU with the devices every VM has, the software TPM, QMP, the screenshot, and the clean shutdown. |
| `tools/lib/vm-ssh.sh` | SSH and scp into any VM, the macOS one included. |
| Each VM's `common.sh` | That VM's settings and devices: its folder, ports, disks, memory, and network card. |

On an Apple Silicon Mac the QEMU command lines are the ones the VMs were built with. These variables
override what `host.sh` finds:

| Variable | Does |
| --- | --- |
| `HOTSWAP_VM_ACCEL=tcg` | Emulates the CPU when no hypervisor is usable. Far too slow for tests; it proves a command line. |
| `HOTSWAP_EFI_CODE`, `HOTSWAP_EFI_VARS` | The UEFI firmware and its variables template, both or neither. |
| `HOTSWAP_EFI_SECURE=1` or `0` | Whether that firmware is a Secure Boot build, which needs SMM. Guessed from its name. |

### The Windows VM

Windows 11 for the host's architecture, with its disk, firmware variables, TPM state, and SSH key in
`~/VMs/hotswap-windows` (`HOTSWAP_WINDOWS_VM_DIR`). On x86-64 it boots Secure Boot firmware with
Microsoft's keys, and has a software TPM, `swtpm`, which `start.sh` starts and which ends with QEMU:
Windows 11 won't install without them there. The ARM64 VM has neither (`HOTSWAP_WINDOWS_TPM=1` adds the
TPM). Its network card is an Intel `e1000e` on x86-64, which Windows has a driver for, and virtio on ARM64,
whose driver comes from the virtio-win ISO.

| Script | Does |
| --- | --- |
| `tools/windows/create.sh <windows.iso>` | Builds the VM once, with no one at the screen (below). |
| `tools/windows/console.sh <command> [minutes]` | Runs a `cmd.exe` command in the console session, waits for it (ten minutes at most by default), prints its output, and exits with its status. |
| `tools/windows/setup-user.ps1` | Adds the `hotswap` test user, from an administrator's shell. `create.sh` runs it; by hand, run it once. |

Tests run as `hotswap`, a standard user who logs on to the console at boot. A session opened over SSH with
a key has no stored credentials, so Credential Manager refuses it. The tests therefore use the folder
store. Anything that needs Credential Manager, the logon task, or the desktop runs in the console session,
through a one-time scheduled task. `console.sh` registers it through the Task Scheduler's COM interface,
because a standard user's SSH session can't reach the ScheduledTasks cmdlets.

**Building it.** Download the ISO for the host, in English (United States), then run `create.sh` with its
path (or set `HOTSWAP_WINDOWS_ISO`). It takes about an hour; VNC shows the screen meanwhile.

| Host | ISO |
| --- | --- |
| x86-64 | The Windows 11 Enterprise evaluation, "ISO - Enterprise" for 64-bit, from the [Evaluation Center](https://www.microsoft.com/en-us/evalcenter/download-windows-11-enterprise). It runs for 90 days; build the VM again after that. |
| ARM64 | Windows 11 for Arm64, from [Microsoft's download page](https://www.microsoft.com/en-us/software-download/windows11arm64), and the [virtio-win ISO](https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso) in `HOTSWAP_WINDOWS_DRIVERS_ISO`. |

`create.sh` writes `autounattend.xml` to a small seed ISO, with `firstboot.ps1`, `setup-user.ps1`, and the
VM's public key, and boots the installer with both attached. Setup wipes the disk, installs Windows with
an `admin` administrator (password `admin`), and logs admin on once, which runs `firstboot.ps1`: it
installs the drivers on the virtio-win disc if one is attached, installs and starts the OpenSSH server
with PowerShell as its shell and the key authorized for admin, runs `setup-user.ps1`, turns off sleep,
and powers off. If a step fails, the VM stays on, with the log in `C:\hotswap-setup.log`.
`HOTSWAP_WINDOWS_IMAGE` picks another edition, by index or name, and `HOTSWAP_WINDOWS_PRODUCT_KEY` gives
Setup a key; the defaults suit the ISOs above. `HOTSWAP_WINDOWS_USER=admin tools/windows/ssh.sh` reaches
the administrator.

### The Ubuntu desktop VM

Ubuntu 26.04 LTS for the host's architecture, with its disk, firmware variables, cloud-init seed, and SSH
key in `~/VMs/hotswap-ubuntu` (`HOTSWAP_UBUNTU_VM_DIR`). `hotswap` logs on to a GNOME 50 Wayland session at
boot, with no lock screen, notification banners, or first-login tour, and has `sudo` without a password.

`tools/linux/vm/create.sh` builds it once, in about ten minutes: it downloads the Ubuntu cloud image for
the host's architecture (amd64 or arm64) and checks it against the published checksum, then boots it with
`user-data.yaml`, which installs the desktop and powers off. It uses the cloud image and cloud-init, which
autoinstall is built on, rather than the desktop installer, so no installer image has to be repacked, and
the download is a tenth the size.

### The macOS VM

`hotswap-macos`, a Tart clone of `ghcr.io/cirruslabs/macos-sequoia-base:latest` (macOS 15), which logs
`admin` on to the desktop at boot and has `sudo` without a password. Tart keeps its disk; the SSH key is in
`~/VMs/hotswap-macos` (`HOTSWAP_MACOS_VM_DIR`). The scripts manage only a VM whose name starts with
`hotswap-`, so a typo in `HOTSWAP_MACOS_VM` can't reach another VM on the host.

`tools/macos/vm/setup.sh` builds it once: it clones the image, puts the SSH key in through the guest
agent, and runs `guest-setup.sh` inside, which keeps the screen awake.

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
