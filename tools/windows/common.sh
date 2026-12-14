#!/usr/bin/env bash
# Shared settings for the scripts that run on a Windows test machine (tools/lib/machine.sh), sourced by the
# other scripts: how to reach it, and the Rust target its architecture needs. Each script calls
# require_machine before it reaches the machine.

# shellcheck source=../lib/machine.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib/machine.sh"

# The Rust target for the machine's architecture, TEST_MACHINE_ARCH (arm64 or x64), this host's by default.
case "${TEST_MACHINE_ARCH:-$(uname -m)}" in
    arm64 | aarch64) target=aarch64-pc-windows-msvc ;;
    x64 | x86_64 | amd64) target=x86_64-pc-windows-msvc ;;
    *)
        echo "TEST_MACHINE_ARCH is arm64 or x64." >&2
        exit 1
        ;;
esac

# Readies cargo-xwin for the target: the target itself and the LLVM tools. The bundled SQLite and rustls's
# crypto have C parts. cargo-xwin compiles them with clang against the Windows SDK it downloads, and
# archives them with llvm-lib, which is the toolchain's llvm-ar run under that name. Run from the repo.
use_xwin() {
    if ! command -v cargo-xwin >/dev/null; then
        echo "cargo-xwin is missing. Install it with: cargo install cargo-xwin" >&2
        exit 1
    fi
    # In clang mode, cargo-xwin's SDK spells every header in lower case, and SQLite's <Windows.h> is found
    # only on a case-insensitive file system, as macOS has. clang-cl mode's SDK adds the mixed-case names.
    local compiler=clang
    if [[ "$(uname -s)" != Darwin ]]; then
        compiler=clang-cl
    fi
    if ! command -v "$compiler" >/dev/null; then
        echo "$compiler is missing. Install it with: brew install llvm (macOS), or the clang package (Linux)" >&2
        exit 1
    fi
    rustup target add "$target" >/dev/null 2>&1
    rustup component add llvm-tools >/dev/null 2>&1
    local tools host
    tools="$PWD/target/windows-tools"
    mkdir -p "$tools"
    host="$(rustc -vV | sed -n 's/^host: //p')"
    ln -sf "$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-ar" "$tools/llvm-lib"
    export PATH="$tools:$PATH" XWIN_CROSS_COMPILER="${XWIN_CROSS_COMPILER:-$compiler}"
}

# Reads cargo's JSON messages on standard input, and prints `test <path>` or `bin <path>` for each program
# it built.
built_programs() {
    python3 -I -c '
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message.get("reason") == "compiler-artifact" and message.get("executable"):
        kind = "test" if message["profile"]["test"] else "bin"
        print(kind, message["executable"])
'
}
