#!/usr/bin/env bash
# Saves the macOS test VM's screen as a PNG. The base image lets SSH sessions capture the screen.
#
#   tools/macos/vm/screenshot.sh /tmp/macos.png
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

[[ $# -eq 1 ]] || { echo "Usage: $0 <file.png>" >&2; exit 2; }
vm_running || { echo "The macOS VM isn't running." >&2; exit 1; }
vm_ssh 'screencapture -x /tmp/hotswap-screen.png'
"$here/copy.sh" vm:/tmp/hotswap-screen.png "$1"
vm_ssh 'rm /tmp/hotswap-screen.png'
