#!/usr/bin/env bash
# Formatting, lints, and tests for the whole workspace. Every change passes this.
set -euo pipefail

cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
