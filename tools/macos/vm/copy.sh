#!/usr/bin/env bash
# Copies files into or out of the macOS test VM. A path that starts with `vm:` is in the VM, relative to
# the admin user's home folder unless absolute.
#
#   tools/macos/vm/copy.sh target/release/hotswap vm:bin/
#   tools/macos/vm/copy.sh -r vm:out target/out
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

exec_copy "$@"
