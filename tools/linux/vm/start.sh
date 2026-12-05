#!/usr/bin/env bash
# Boots the Ubuntu desktop test VM headless and waits until SSH answers. The test user logs on to a GNOME
# Wayland session at boot; a VNC viewer on 127.0.0.1:5917 shows it.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

[[ -f "$disk" ]] || { echo "No VM disk at $disk. Build it with tools/linux/vm/create.sh." >&2; exit 1; }
vm_running || launch_vm
wait_for_ssh 300
echo "The VM is up: tools/linux/vm/ssh.sh <command>"
