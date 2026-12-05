#!/usr/bin/env bash
# Copies files into or out of the Ubuntu desktop test VM. A path that starts with `vm:` is in the VM,
# relative to the test user's home folder unless absolute.
#
#   tools/linux/vm/copy.sh target/hotswap vm:bin/
#   tools/linux/vm/copy.sh -r vm:out target/out
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

exec_copy "$@"
