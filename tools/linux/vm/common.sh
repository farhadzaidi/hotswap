#!/usr/bin/env bash
# Shared settings for the Ubuntu desktop test VM, sourced by the other scripts. The VM's disk, firmware
# variables, cloud-init seed, and SSH key live outside the repository, in HOTSWAP_UBUNTU_VM_DIR. Its ports
# stay clear of the Windows test VM (2232, 5916) and the other project's VMs (2222, 5915).

# The shared scripts read these settings, and set guest_arch and the firmware for the ones below.
# shellcheck disable=SC2034,SC2154

vm_dir="${HOTSWAP_UBUNTU_VM_DIR:-$HOME/VMs/hotswap-ubuntu}"
ssh_port="${HOTSWAP_UBUNTU_SSH_PORT:-2242}"
vnc_display="${HOTSWAP_UBUNTU_VNC_DISPLAY:-17}"
vm_user="${HOTSWAP_UBUNTU_USER:-hotswap}"
ssh_key="${HOTSWAP_UBUNTU_SSH_KEY:-$vm_dir/id_ed25519}"

disk="$vm_dir/disk.qcow2"
efi_vars="$vm_dir/efi-vars.fd"
seed="$vm_dir/seed.iso"
vm_log="$vm_dir/qemu.log"
serial_log="$vm_dir/serial.log"

# shellcheck source=../../lib/qemu-vm.sh
source "$(dirname "${BASH_SOURCE[0]}")/../../lib/qemu-vm.sh"

# Starts the VM in the background (see start_qemu). The display gives GNOME a kernel mode-setting device
# to run Wayland on. The serial console, where boot and cloud-init print, goes to a file. The cloud-init
# seed stays attached, since cloud-init reads it only on the first boot.
launch_vm() {
    start_qemu hotswap-ubuntu 4G virtio-net-pci \
        -drive "if=virtio,format=qcow2,discard=unmap,file=$disk" \
        -drive "if=virtio,format=raw,readonly=on,file=$seed" \
        -serial "file:$serial_log"
}
