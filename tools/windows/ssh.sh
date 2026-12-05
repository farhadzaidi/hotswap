#!/usr/bin/env bash
# Runs a PowerShell command in the Windows test VM, or opens a shell with no arguments.
#
#   tools/windows/ssh.sh '$PSVersionTable.PSVersion'
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

exec_ssh "$@"
