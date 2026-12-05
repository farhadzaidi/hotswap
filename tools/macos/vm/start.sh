#!/usr/bin/env bash
# Boots the macOS test VM with no window and waits until SSH answers. The admin user logs on to the
# desktop at boot.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

[[ -f "$ssh_key" ]] || { echo "No SSH key at $ssh_key. Run tools/macos/vm/setup.sh first." >&2; exit 1; }
vm_running || launch_vm
wait_for_ssh 300
echo "The VM is up: tools/macos/vm/ssh.sh <command>"
