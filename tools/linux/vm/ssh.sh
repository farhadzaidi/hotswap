#!/usr/bin/env bash
# Runs a shell command in the Ubuntu desktop test VM, or opens a shell with no arguments.
#
#   tools/linux/vm/ssh.sh 'loginctl list-sessions'
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

exec_ssh "$@"
