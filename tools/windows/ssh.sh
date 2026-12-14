#!/usr/bin/env bash
# Runs a PowerShell command on the Windows test machine, or opens a shell with no arguments.
#
#   tools/windows/ssh.sh '$PSVersionTable.PSVersion'
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"
require_machine windows

exec_ssh "$@"
