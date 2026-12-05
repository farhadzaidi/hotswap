#!/usr/bin/env bash
# Builds the Windows test VM, once, from a Windows 11 ISO for this host's architecture, with no one at the
# screen. Setup reads autounattend.xml from a small seed ISO, installs Windows on a 64 GB disk with an
# `admin` administrator (password `admin`), and logs admin on once to run firstboot.ps1. That turns on the
# OpenSSH server with this VM's key, adds the `hotswap` user (setup-user.ps1), which logs on to the console
# at every boot from then on, and powers off. Takes about an hour, much of it Windows Update serving the
# OpenSSH server; VNC on 127.0.0.1:5916 shows the screen meanwhile.
#
#   tools/windows/create.sh <windows.iso>        or HOTSWAP_WINDOWS_ISO=<windows.iso>
#
# The ISO, in English (United States):
#   x86-64  The Windows 11 Enterprise evaluation, "ISO - Enterprise" for 64-bit, from
#           https://www.microsoft.com/en-us/evalcenter/download-windows-11-enterprise
#           It runs for 90 days, then shuts down every hour; build the VM again then.
#   ARM64   Windows 11 for Arm64, from https://www.microsoft.com/en-us/software-download/windows11arm64
#           with the virtio-win drivers' ISO in HOTSWAP_WINDOWS_DRIVERS_ISO, since Windows on ARM has no
#           driver for QEMU's network cards: https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso
#
#   HOTSWAP_WINDOWS_IMAGE         The edition to install, by index or name: 1 on x86-64 (the evaluation ISO
#                                 has one), "Windows 11 Pro" on ARM64.
#   HOTSWAP_WINDOWS_PRODUCT_KEY   The key Setup takes. None on x86-64; on ARM64, Microsoft's published KMS
#                                 client key for Pro, which installs Pro without activating it.

# guest_arch and the firmware come from host.sh, two sources down, deeper than shellcheck follows.
# shellcheck disable=SC2154

set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

iso="${1:-${HOTSWAP_WINDOWS_ISO:-}}"
drivers_iso="${HOTSWAP_WINDOWS_DRIVERS_ISO:-}"
seed="$vm_dir/seed.iso"

if [[ -z "$iso" ]]; then
    echo "Usage: $0 <windows.iso>, or set HOTSWAP_WINDOWS_ISO. The script's header says which ISO." >&2
    exit 2
fi
[[ -f "$iso" ]] || { echo "No ISO at $iso." >&2; exit 1; }
[[ -z "$drivers_iso" || -f "$drivers_iso" ]] || { echo "No ISO at $drivers_iso." >&2; exit 1; }
[[ -f "$disk" ]] && { echo "The VM already exists at $vm_dir." >&2; exit 1; }

case "$guest_arch" in
    x86_64)
        windows_arch=amd64
        image="${HOTSWAP_WINDOWS_IMAGE:-1}"
        product_key="${HOTSWAP_WINDOWS_PRODUCT_KEY-}"
        ;;
    aarch64)
        windows_arch=arm64
        image="${HOTSWAP_WINDOWS_IMAGE:-Windows 11 Pro}"
        product_key="${HOTSWAP_WINDOWS_PRODUCT_KEY-W269N-WFGWX-YVC9B-4J6C9-T83GX}"
        if [[ -z "$drivers_iso" ]]; then
            echo "Windows on ARM needs the virtio-win drivers for its network card. Set HOTSWAP_WINDOWS_DRIVERS_ISO to virtio-win.iso; the script's header says where to get it." >&2
            exit 1
        fi
        ;;
    *)
        echo "Windows 11 runs on x86-64 and ARM64, not $guest_arch." >&2
        exit 1
        ;;
esac
if [[ "$image" =~ ^[0-9]+$ ]]; then image_key=INDEX; else image_key=NAME; fi

# Fails here, before anything is written, when this host can't run the VM.
qemu_resolve
host_need qemu-img qemu qemu-img qemu-utils
if $windows_tpm; then host_need swtpm swtpm swtpm swtpm; fi

# Escapes text for XML, then for the replacement side of a sed s|...|...| command.
sed_text() {
    printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' -e 's/[\\|&]/\\&/g'
}

# Fills in the answer file's markers, and keeps or drops its optional blocks.
answer_file() {
    local script=(
        -e "s|@ARCH@|$windows_arch|g"
        -e "s|@IMAGE_KEY@|$image_key|"
        -e "s|@IMAGE_VALUE@|$(sed_text "$image")|"
        -e "s|@PRODUCT_KEY@|$(sed_text "$product_key")|"
    )
    if $windows_tpm; then
        script+=(-e '/@NO_TPM_BEGIN@/,/@NO_TPM_END@/d')
    else
        script+=(-e '/@NO_TPM_BEGIN@/d' -e '/@NO_TPM_END@/d')
    fi
    if [[ -n "$product_key" ]]; then
        script+=(-e '/@PRODUCT_KEY_BEGIN@/d' -e '/@PRODUCT_KEY_END@/d')
    else
        script+=(-e '/@PRODUCT_KEY_BEGIN@/,/@PRODUCT_KEY_END@/d')
    fi
    sed "${script[@]}" "$here/autounattend.xml"
}

mkdir -p "$vm_dir"
[[ -f "$ssh_key" ]] || ssh-keygen -q -t ed25519 -N '' -C hotswap-windows-vm -f "$ssh_key"

seed_dir="$(mktemp -d)"
trap 'rm -rf "$seed_dir"' EXIT
mkdir "$seed_dir/hotswap"
answer_file >"$seed_dir/autounattend.xml"
cp "$here/firstboot.ps1" "$here/setup-user.ps1" "$seed_dir/hotswap/"
cp "$ssh_key.pub" "$seed_dir/hotswap/id_ed25519.pub"
host_make_iso HOTSWAP_SEED "$seed" "$seed_dir"

# Windows 11 checks for at least 64 GB; the disk takes only what Windows writes.
qemu-img create -q -f qcow2 "$disk" 64G
cp "$efi_vars_template" "$efi_vars"

# The ISOs go on a USB controller of their own, which every Windows and UEFI build reads, after the VM's
# other devices, so those keep the addresses they have later. The disk boots first, so once Windows is
# on it, the restarts during Setup don't start the installer again.
launch_extra=(-device "qemu-xhci,id=media")
attach_iso() {
    launch_extra+=(
        -drive "if=none,id=$1,media=cdrom,readonly=on,file=$2"
        -device "usb-storage,bus=media.0,drive=$1,removable=on${3:+,bootindex=$3}"
    )
}
attach_iso installer "$iso" 1
attach_iso seed "$seed"
[[ -z "$drivers_iso" ]] || attach_iso drivers "$drivers_iso"
disk_options=,bootindex=0

launch_vm
# The installer's boot loader waits a few seconds for a key before it boots from the ISO.
for _ in $(seq 40); do
    sleep 1
    press_key spc 2>/dev/null || true
done

echo "Installing Windows; VNC on 127.0.0.1:$((5900 + vnc_display)) shows the screen."
if ! wait_for_exit 10800; then
    echo "Setup didn't finish within three hours. Look at the screen over VNC; if the first logon's setup failed, its log is C:\\hotswap-setup.log in the VM. tools/windows/stop.sh stops it." >&2
    exit 1
fi
rm -f "$seed"
echo "The VM is ready: tools/windows/start.sh"
