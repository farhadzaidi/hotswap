#!/usr/bin/env bash
# What the QEMU test VMs share, sourced by each VM's common.sh after it sets vm_dir, ssh_port, vm_user,
# ssh_key, and vm_log. SSH is forwarded from localhost. The VM's QEMU pid file and QMP socket live in
# vm_dir.

pid_file="$vm_dir/qemu.pid"
qmp_socket="$vm_dir/qmp.sock"
efi_code="$(brew --prefix qemu 2>/dev/null || echo /opt/homebrew)/share/qemu/edk2-aarch64-code.fd"

vm_host() {
    echo 127.0.0.1
}

vm_running() {
    [[ -f "$pid_file" ]] && kill -0 "$(cat "$pid_file")" 2>/dev/null
}

source "$(dirname "${BASH_SOURCE[0]}")/vm-ssh.sh"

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
    vm_running || return 0
    qmp '{"execute": "system_powerdown"}'
    if ! wait_for_exit 120; then
        qmp '{"execute": "quit"}'
        wait_for_exit 30
    fi
}
