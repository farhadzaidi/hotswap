#!/usr/bin/env bash
# Shared settings for the Windows 11 test VM, sourced by the other scripts. Windows runs on the host's
# architecture: ARM64 on an Apple Silicon Mac, x64 on an x86-64 PC. The VM's disk, firmware variables,
# TPM state, and SSH key live outside the repository, in HOTSWAP_WINDOWS_VM_DIR.

# The shared scripts read these settings, and set guest_arch and the firmware for the ones below.
# shellcheck disable=SC2034,SC2154

vm_dir="${HOTSWAP_WINDOWS_VM_DIR:-$HOME/VMs/hotswap-windows}"
ssh_port="${HOTSWAP_WINDOWS_SSH_PORT:-2232}"
vnc_display="${HOTSWAP_WINDOWS_VNC_DISPLAY:-16}"
vm_user="${HOTSWAP_WINDOWS_USER:-hotswap}"
ssh_key="${HOTSWAP_WINDOWS_SSH_KEY:-$vm_dir/id_ed25519}"

disk="$vm_dir/disk.qcow2"
efi_vars="$vm_dir/efi-vars.fd"
vm_log="$vm_dir/qemu.log"

# shellcheck source=../lib/qemu-vm.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib/qemu-vm.sh"

# Windows 11 on x86-64 won't install without a TPM, so that VM has a software one. The ARM64 VM was
# installed without one (create.sh skips Setup's check there), so the Mac needs no swtpm.
case "${HOTSWAP_WINDOWS_TPM:-}" in
    1) windows_tpm=true ;;
    0) windows_tpm=false ;;
    *) if [[ "$guest_arch" == x86_64 ]]; then windows_tpm=true; else windows_tpm=false; fi ;;
esac
# What create.sh adds for the install: options for the NVMe disk's device, and QEMU arguments that go
# last, for the installer's ISOs.
disk_options=
launch_extra=()

# Starts the VM in the background (see start_qemu). NVMe needs no driver in Windows.
launch_vm() {
    local nic=virtio-net-pci extra=(${launch_extra[@]+"${launch_extra[@]}"})
    qemu_resolve
    if [[ "$guest_arch" == x86_64 ]]; then
        # Windows has a driver for this Intel card; virtio's needs the virtio-win drivers.
        nic=e1000e
        # Hyper-V enlightenments make Windows' timers and spinlocks cheap under KVM.
        if [[ "$qemu_accel" == kvm ]]; then
            qemu_cpu+=,hv_relaxed,hv_vapic,hv_spinlocks=0x1fff,hv_time
        fi
    fi
    if $windows_tpm; then
        start_tpm
        extra+=("${tpm_args[@]}")
    fi
    start_qemu hotswap-windows 6G "$nic" \
        -drive "if=none,id=disk0,format=qcow2,discard=unmap,file=$disk" \
        -device "nvme,drive=disk0,serial=hotswap-disk0$disk_options" \
        -- ${extra[@]+"${extra[@]}"}
}

# The Rust target for Windows on this host's architecture.
target="$guest_arch-pc-windows-msvc"

# Readies cargo-xwin for the target: the target itself and the LLVM tools. The bundled SQLite and rustls's
# crypto have C parts. cargo-xwin compiles them with clang against the Windows SDK it downloads, and
# archives them with llvm-lib, which is the toolchain's llvm-ar run under that name. Run from the repo.
use_xwin() {
    if ! command -v cargo-xwin >/dev/null; then
        echo "cargo-xwin is missing. Install it with: cargo install cargo-xwin" >&2
        exit 1
    fi
    # In clang mode, cargo-xwin's SDK spells every header in lower case, and SQLite's <Windows.h> is found
    # only on a case-insensitive file system, as macOS has. clang-cl mode's SDK adds the mixed-case names.
    local compiler=clang
    if [[ "$host_os" != macos ]]; then
        compiler=clang-cl
    fi
    host_need "$compiler" llvm clang clang
    rustup target add "$target" >/dev/null 2>&1
    rustup component add llvm-tools >/dev/null 2>&1
    local tools host
    tools="$PWD/target/windows-tools"
    mkdir -p "$tools"
    host="$(rustc -vV | sed -n 's/^host: //p')"
    ln -sf "$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar" "$tools/llvm-lib"
    export PATH="$tools:$PATH" XWIN_CROSS_COMPILER="${XWIN_CROSS_COMPILER:-$compiler}"
}

# Reads cargo's JSON messages on standard input, and prints `test <path>` or `bin <path>` for each program
# it built.
built_programs() {
    python3 -I -c '
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message.get("reason") == "compiler-artifact" and message.get("executable"):
        kind = "test" if message["profile"]["test"] else "bin"
        print(kind, message["executable"])
'
}
