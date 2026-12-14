#!/usr/bin/env bash
# Copies files onto or off the Windows test machine. A path that starts with `machine:` is on the machine,
# relative to the user's home folder unless absolute.
#
#   tools/windows/copy.sh target/x.exe machine:tests/
#   tools/windows/copy.sh -r machine:tests/out target/out
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"
require_machine windows

exec_copy "$@"
