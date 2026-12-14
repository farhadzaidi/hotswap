#!/usr/bin/env bash
# Runs a cmd.exe command in the logged-on user's console session on the Windows test machine, waits until
# it ends, prints what it wrote, and exits with its exit code. Credential Manager and the logon task work
# only there; an SSH session has no stored credentials and no desktop. The SSH user must be the one logged
# on to the console.
#
#   tools/windows/console.sh 'cmdkey /list'
#   tools/windows/console.sh 'set HOTSWAP_HOME=%TEMP%\hs&& hotswap.exe doctor' 10
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"
require_machine windows

if [[ $# -lt 1 || $# -gt 2 ]]; then
    echo "Usage: $0 <command> [minutes]" >&2
    exit 2
fi
# The remote shell is PowerShell; a single-quoted string there takes everything literally but '.
command="'${1//\'/\'\'}'"
minutes="${2:-10}"
[[ $minutes =~ ^[0-9]+$ ]] || { echo "minutes must be a whole number" >&2; exit 2; }

machine_ssh 'New-Item -Force -ItemType Directory hotswap-console | Out-Null'
"$here/copy.sh" "$here/console.ps1" machine:hotswap-console/
exec "$here/ssh.sh" "Set-ExecutionPolicy -Scope Process Bypass -Force; & \"\$HOME\\hotswap-console\\console.ps1\" -Command $command -Minutes $minutes; exit \$LASTEXITCODE"
