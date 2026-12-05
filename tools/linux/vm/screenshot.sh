#!/usr/bin/env bash
# Saves the Ubuntu desktop test VM's screen as a PNG.
#
#   tools/linux/vm/screenshot.sh /tmp/ubuntu.png
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

[[ $# -eq 1 ]] || { echo "Usage: $0 <file.png>" >&2; exit 2; }
vm_running || { echo "The Ubuntu VM isn't running." >&2; exit 1; }
screenshot "$1"
