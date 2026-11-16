#!/usr/bin/env bash
# Shared settings for the Ubuntu desktop test VM, sourced by the other scripts. The VM's disk, firmware
# variables, cloud-init seed, and SSH key live outside the repository, in HOTSWAP_UBUNTU_VM_DIR. Its ports
# stay clear of the Windows test VM (2232, 5916) and the other project's VMs (2222, 5915).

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

source "$(dirname "${BASH_SOURCE[0]}")/../../lib/qemu-vm.sh"

# Starts QEMU in the background: no window, VNC on localhost only, QMP for a clean shutdown, and SSH
# forwarded from localhost. virtio-gpu gives GNOME a kernel mode-setting display to run Wayland on; the
# USB tablet keeps the VNC pointer absolute. The serial console, where boot and cloud-init print, goes
# to a file. The cloud-init seed stays attached, since cloud-init reads
# it only on the first boot.
launch_vm() {
    rm -f "$qmp_socket"
    qemu-system-aarch64 \
        -name hotswap-ubuntu \
        -machine virt,highmem=on,gic-version=3 \
        -accel hvf \
        -cpu host \
        -smp 4 \
        -m 4G \
        -drive "if=pflash,format=raw,readonly=on,file=$efi_code" \
        -drive "if=pflash,format=raw,file=$efi_vars" \
        -drive "if=virtio,format=qcow2,discard=unmap,file=$disk" \
        -drive "if=virtio,format=raw,readonly=on,file=$seed" \
        -device qemu-xhci,id=xhci \
        -device usb-kbd,bus=xhci.0 \
        -device usb-tablet,bus=xhci.0 \
        -device virtio-gpu-pci \
        -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:$ssh_port-:22" \
        -device virtio-net-pci,netdev=net0 \
        -display none \
        -serial "file:$serial_log" \
        -vnc "127.0.0.1:$vnc_display" \
        -qmp "unix:$qmp_socket,server=on,wait=off" \
        -pidfile "$pid_file" \
        -daemonize \
        -D "$vm_log"
}
