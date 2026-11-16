#!/usr/bin/env bash
# Runs inside the macOS test VM, from setup.sh: keeps the screen awake, so a screenshot shows the desktop.
# Running it again changes nothing.
set -euo pipefail

sudo pmset -a sleep 0 displaysleep 0 disksleep 0
defaults -currentHost write com.apple.screensaver idleTime -int 0
