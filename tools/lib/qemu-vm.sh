#!/usr/bin/env bash
# What the QEMU test VMs share, sourced by each VM's common.sh after it sets vm_dir, ssh_port, vnc_display,
# vm_user, ssh_key, vm_log, and efi_vars. SSH is forwarded from localhost. The VM's QEMU pid file and QMP
# socket, and its software TPM's state, live in vm_dir. host.sh decides everything that depends on the
# host; nothing here names a platform.

# The caller sets the variables above; tpm_args is for the caller.
# shellcheck disable=SC2154,SC2034

pid_file="$vm_dir/qemu.pid"
qmp_socket="$vm_dir/qmp.sock"
tpm_dir="$vm_dir/tpm"
tpm_socket="$vm_dir/swtpm.sock"
tpm_pid_file="$vm_dir/swtpm.pid"

# shellcheck source=host.sh
source "$(dirname "${BASH_SOURCE[0]}")/host.sh"

vm_host() {
    echo 127.0.0.1
}

vm_running() {
    [[ -f "$pid_file" ]] && kill -0 "$(cat "$pid_file")" 2>/dev/null
}

# shellcheck source=vm-ssh.sh
source "$(dirname "${BASH_SOURCE[0]}")/vm-ssh.sh"

# Starts QEMU in the background: no window, VNC on localhost only, QMP for a clean shutdown, a USB
# keyboard and tablet (which keeps the VNC pointer absolute), and SSH forwarded from localhost. After the
# network card's model come the VM's own devices, such as its disks, which go before the shared ones so
# every device keeps the PCI address the guest has known since it was installed. Arguments after `--`
# go last, where they move no other device.
#
#   start_qemu <name> <memory> <network card model> [QEMU arguments] [-- QEMU arguments]
start_qemu() {
    local name="$1" memory="$2" nic="$3" own=()
    shift 3
    while [[ $# -gt 0 && "$1" != -- ]]; do
        own+=("$1")
        shift
    done
    [[ $# -eq 0 ]] || shift
    qemu_resolve
    [[ -f "$efi_vars" ]] || { echo "No UEFI variables at $efi_vars." >&2; exit 1; }
    rm -f "$qmp_socket"
    "$qemu_binary" \
        -name "$name" \
        -machine "$qemu_machine" \
        -accel "$qemu_accel" \
        -cpu "$qemu_cpu" \
        -smp 4 \
        -m "$memory" \
        ${qemu_firmware[@]+"${qemu_firmware[@]}"} \
        -drive "if=pflash,format=raw,readonly=on,file=$efi_code" \
        -drive "if=pflash,format=raw,file=$efi_vars" \
        ${own[@]+"${own[@]}"} \
        -device qemu-xhci,id=xhci \
        -device usb-kbd,bus=xhci.0 \
        -device usb-tablet,bus=xhci.0 \
        "${qemu_display[@]}" \
        -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:$ssh_port-:22" \
        -device "$nic,netdev=net0" \
        -display none \
        -vnc "127.0.0.1:$vnc_display" \
        -qmp "unix:$qmp_socket,server=on,wait=off" \
        -pidfile "$pid_file" \
        -daemonize \
        -D "$vm_log" \
        "$@"
}

# Starts a software TPM 2.0 for the VM, its state kept in vm_dir, and sets tpm_args to the QEMU arguments
# that attach it. swtpm ends by itself when QEMU lets go of it.
start_tpm() {
    host_need swtpm swtpm swtpm swtpm
    qemu_resolve
    stop_tpm
    mkdir -p "$tpm_dir"
    swtpm socket --tpm2 \
        --tpmstate "dir=$tpm_dir" \
        --ctrl "type=unixio,path=$tpm_socket" \
        --pid "file=$tpm_pid_file" \
        --log "file=$vm_dir/swtpm.log" \
        --terminate \
        --daemon
    tpm_args=(
        -chardev "socket,id=tpm-socket,path=$tpm_socket"
        -tpmdev "emulator,id=tpm0,chardev=tpm-socket"
        -device "$qemu_tpm_device,tpmdev=tpm0"
    )
}

# Stops the VM's software TPM, if one is left over.
stop_tpm() {
    if [[ -f "$tpm_pid_file" ]]; then
        kill "$(cat "$tpm_pid_file")" 2>/dev/null || true
    fi
    rm -f "$tpm_pid_file" "$tpm_socket"
}

# Sends one QMP command, given as JSON.
qmp() {
    python3 -I - "$qmp_socket" "$1" <<'PY'
import json, socket, sys

sock = socket.socket(socket.AF_UNIX)
sock.connect(sys.argv[1])
stream = sock.makefile("rw")
stream.readline()
for command in ('{"execute": "qmp_capabilities"}', sys.argv[2]):
    stream.write(command + "\n")
    stream.flush()
    while "event" in json.loads(stream.readline()):
        pass
PY
}

# Presses a key on the VM's keyboard, by its QEMU name, such as spc or ret.
press_key() {
    qmp "{\"execute\": \"send-key\", \"arguments\": {\"keys\": [{\"type\": \"qcode\", \"data\": \"$1\"}]}}"
}

# Waits until QEMU exits, for at most the given number of seconds.
wait_for_exit() {
    local deadline=$((SECONDS + $1))
    while vm_running; do
        ((SECONDS < deadline)) || return 1
        sleep 2
    done
}

# Saves the VM's screen as a PNG.
screenshot() {
    local raw
    raw="$(mktemp "$vm_dir/screen.XXXXXX")"
    qmp "{\"execute\": \"screendump\", \"arguments\": {\"filename\": \"$raw\", \"format\": \"png\"}}"
    mv "$raw" "$1"
}

# Shuts the VM down cleanly, or powers it off when it doesn't stop within two minutes.
stop_vm() {
    if vm_running; then
        qmp '{"execute": "system_powerdown"}'
        if ! wait_for_exit 120; then
            qmp '{"execute": "quit"}'
            wait_for_exit 30
        fi
    fi
    stop_tpm
}
