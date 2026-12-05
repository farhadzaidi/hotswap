#!/usr/bin/env bash
# Boots the Windows test VM headless and waits until SSH answers. A VNC viewer on 127.0.0.1:5916 shows
# its screen.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

[[ -f "$disk" ]] || { echo "No VM disk at $disk. Build it with tools/windows/create.sh <windows.iso>." >&2; exit 1; }
vm_running || launch_vm
wait_for_ssh 600
echo "The VM is up: tools/windows/ssh.sh <command>"
