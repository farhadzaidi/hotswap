#!/usr/bin/env bash
# Copies files into or out of the Windows test VM. A path that starts with `vm:` is in the VM, relative to
# the user's home folder unless absolute.
#
#   tools/windows/copy.sh target/x.exe vm:tests/
#   tools/windows/copy.sh -r vm:tests/out target/out
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

exec_copy "$@"
