#!/usr/bin/env bash
# Shared settings for the Windows 11 ARM64 test VM, sourced by the other scripts. The VM's disk, firmware
# variables, and SSH key live outside the repository, in HOTSWAP_WINDOWS_VM_DIR.

vm_dir="${HOTSWAP_WINDOWS_VM_DIR:-$HOME/VMs/hotswap-windows}"
ssh_port="${HOTSWAP_WINDOWS_SSH_PORT:-2232}"
vnc_display="${HOTSWAP_WINDOWS_VNC_DISPLAY:-16}"
vm_user="${HOTSWAP_WINDOWS_USER:-hotswap}"
ssh_key="${HOTSWAP_WINDOWS_SSH_KEY:-$vm_dir/id_ed25519}"

disk="$vm_dir/disk.qcow2"
efi_vars="$vm_dir/efi-vars.fd"
vm_log="$vm_dir/qemu.log"

source "$(dirname "${BASH_SOURCE[0]}")/../lib/qemu-vm.sh"

# Starts QEMU in the background: no window, VNC on localhost only, QMP for a clean shutdown, and SSH
# forwarded from localhost. NVMe needs no driver in Windows.
launch_vm() {
    rm -f "$qmp_socket"
    qemu-system-aarch64 \
        -name hotswap-windows \
        -machine virt,highmem=on,gic-version=3 \
        -accel hvf \
        -cpu host \
        -smp 4 \
        -m 6G \
        -drive "if=pflash,format=raw,readonly=on,file=$efi_code" \
        -drive "if=pflash,format=raw,file=$efi_vars" \
        -drive "if=none,id=disk0,format=qcow2,discard=unmap,file=$disk" \
        -device nvme,drive=disk0,serial=hotswap-disk0 \
        -device qemu-xhci,id=xhci \
        -device usb-kbd,bus=xhci.0 \
        -device usb-tablet,bus=xhci.0 \
        -device virtio-gpu-pci \
        -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:$ssh_port-:22" \
        -device virtio-net-pci,netdev=net0 \
        -display none \
        -vnc "127.0.0.1:$vnc_display" \
        -qmp "unix:$qmp_socket,server=on,wait=off" \
        -pidfile "$pid_file" \
        -daemonize \
        -D "$vm_log"
}

target=aarch64-pc-windows-msvc

# Readies cargo-xwin for Windows on ARM: the target and the LLVM tools. The bundled SQLite and rustls's
# crypto have C parts. cargo-xwin compiles them with clang against the Windows SDK it downloads, and
# archives them with llvm-lib, which is the toolchain's llvm-ar run under that name. Run from the repo.
use_xwin() {
    rustup target add "$target" >/dev/null 2>&1
    rustup component add llvm-tools >/dev/null 2>&1
    local tools host
    tools="$PWD/target/windows-tools"
    mkdir -p "$tools"
    host="$(rustc -vV | sed -n 's/^host: //p')"
    ln -sf "$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar" "$tools/llvm-lib"
    export PATH="$tools:$PATH" XWIN_CROSS_COMPILER=clang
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
