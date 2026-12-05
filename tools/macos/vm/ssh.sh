#!/usr/bin/env bash
# Runs a shell command in the macOS test VM, or opens a shell with no arguments.
#
#   tools/macos/vm/ssh.sh sw_vers
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

exec_ssh "$@"
