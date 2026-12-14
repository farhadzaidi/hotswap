#!/usr/bin/env bash
# Shared settings for the macOS test VM, a Tart clone of the Cirrus Labs Sequoia base image, sourced by the
# other scripts. Tart keeps the disk; the SSH key and the run log live in HOTSWAP_MACOS_VM_DIR.

vm_name="${HOTSWAP_MACOS_VM:-hotswap-macos}"
vm_dir="${HOTSWAP_MACOS_VM_DIR:-$HOME/VMs/hotswap-macos}"
vm_user="${HOTSWAP_MACOS_USER:-admin}"
ssh_key="${HOTSWAP_MACOS_SSH_KEY:-$vm_dir/id_ed25519}"
ssh_port=22
vm_log="$vm_dir/tart-run.log"

# shellcheck source=../../lib/host.sh
source "$(dirname "${BASH_SOURCE[0]}")/../../lib/host.sh"
# Tart runs macOS through Apple's Virtualization framework, which only Apple Silicon Macs have.
host_require macos aarch64 "The macOS VM runs in Tart, which needs an Apple Silicon Mac."
if ! command -v tart >/dev/null; then
    echo "Tart is missing. Install it with: brew install cirruslabs/cli/tart" >&2
    exit 1
fi

# Other Tart VMs may share this host; a typo in HOTSWAP_MACOS_VM must never reach one of them.
if [[ "$vm_name" != hotswap-* ]]; then
    echo "Refusing to manage $vm_name: the scripts manage only a VM whose name starts with hotswap-." >&2
    exit 1
fi

# The VM is on Tart's shared network, at an address its DHCP server hands out.
vm_host() {
    tart ip --wait 120 "$vm_name"
}

vm_running() {
    tart list --source local --format json \
        | python3 -I -c 'import json, sys; sys.exit(not any(v["Name"] == sys.argv[1] and v["State"] == "running" for v in json.load(sys.stdin)))' "$vm_name"
}

# shellcheck source=../../lib/vm-ssh.sh
source "$(dirname "${BASH_SOURCE[0]}")/../../lib/vm-ssh.sh"

# `tart run` stays in the foreground for the VM's life, so it runs detached, with no window.
launch_vm() {
    mkdir -p "$vm_dir"
    nohup tart run --no-graphics --no-audio --no-clipboard "$vm_name" >"$vm_log" 2>&1 &
    disown
}

# Puts the SSH key in the VM through the guest agent, which needs no password, the first time.
authorize_key() {
    [[ -f "$ssh_key" ]] || ssh-keygen -q -t ed25519 -N '' -C hotswap-macos-vm -f "$ssh_key"
    tart exec -i "$vm_name" /bin/sh -c \
        'mkdir -p ~/.ssh && chmod 700 ~/.ssh && cat > ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys' \
        <"$ssh_key.pub"
}
