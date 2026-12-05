#!/usr/bin/env bash
# Builds the macOS test VM, once: clones it from the Cirrus Labs Sequoia base image (user admin, password
# admin, logged on to the desktop at boot), puts an SSH key in it, and runs guest-setup.sh inside. The
# base image comes from Tart's cache when it's there, else from the registry. Leaves the VM running.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

base_image="${HOTSWAP_MACOS_BASE_IMAGE:-ghcr.io/cirruslabs/macos-sequoia-base:latest}"

if ! tart get "$vm_name" >/dev/null 2>&1; then
    tart clone "$base_image" "$vm_name"
    tart set "$vm_name" --cpu 4 --memory 4096
    # A new VM may get an earlier VM's address.
    rm -f "$known_hosts"
fi
vm_running || launch_vm
vm_host >/dev/null
authorize_key
wait_for_ssh 300

"$here/copy.sh" "$here/guest-setup.sh" vm:guest-setup.sh
vm_ssh 'bash guest-setup.sh && rm guest-setup.sh'
echo "The VM is set up and running: tools/macos/vm/ssh.sh <command>"
