#!/usr/bin/env bash
# Shuts the macOS test VM down cleanly, or powers it off when it doesn't stop within two minutes.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

vm_running || exit 0
tart stop --timeout 120 "$vm_name"
