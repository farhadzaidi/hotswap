#!/usr/bin/env bash
# Lints the workspace for Windows, cross-builds its tests for Windows on this host's architecture (ARM64
# or x64), and runs them in the Windows test VM, which must be running (tools/windows/start.sh). Works
# from macOS or Linux. With `--build`, it stops after the lints and the build. A test name filter, if
# given, is passed to every test program.
#
#   tools/windows/check.sh [--build] [filter]
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"
build_only=false
if [[ "${1:-}" == --build ]]; then
    build_only=true
    shift
fi
filter=("$@")

cd "$repo"
use_xwin

cargo xwin clippy --workspace --all-targets --target "$target" -- -D warnings

# The test programs, and the binary the end-to-end tests run, which they find beside their own folder.
artifacts="$(cargo xwin test --workspace --target "$target" --no-run --message-format json | built_programs)"
$build_only && exit 0

vm_running || { echo "The Windows VM isn't running. Start it with tools/windows/start.sh." >&2; exit 1; }
folder=hotswap-tests
vm_ssh "Remove-Item -Recurse -Force -ErrorAction Ignore $folder; New-Item -ItemType Directory -Path $folder\\deps | Out-Null"
tests=()
while read -r kind program; do
    case "$kind" in
        test)
            "$here/copy.sh" "$program" "vm:$folder/deps/"
            tests+=("$(basename "$program")")
            ;;
        bin) "$here/copy.sh" "$program" "vm:$folder/" ;;
    esac
done <<<"$artifacts"

status=0
for program in "${tests[@]}"; do
    echo "== $program"
    vm_ssh "cd $folder; & .\\deps\\$program ${filter[*]:-}; exit \$LASTEXITCODE" || status=1
done
exit "$status"
