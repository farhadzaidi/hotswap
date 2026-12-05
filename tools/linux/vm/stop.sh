#!/usr/bin/env bash
# Shuts the Ubuntu desktop test VM down cleanly, or powers it off when it doesn't stop within two minutes.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

stop_vm
