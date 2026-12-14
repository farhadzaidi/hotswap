#!/usr/bin/env bash
# Builds the universal macOS hotswap for a release, on the release workflow's macOS runner: both
# architectures, joined with lipo into target/universal-apple-darwin/release/hotswap, then signed. With the
# Developer ID identity the workflow imported (SHIP_SIGN_IDENTITY), it signs with the hardened runtime and a
# secure timestamp, which notarization needs; without one, as in a dry run with no secrets, ad hoc. It also
# zips the binary into target/notarize/hotswap.zip, the form Apple's notary service takes a bare program in.
set -euo pipefail

cd "$(dirname "$0")/../.."

# The signature's identifier, the same as tools/install.sh gives its ad hoc builds.
identifier="dev.hotswap"
targets=(aarch64-apple-darwin x86_64-apple-darwin)
out="target/universal-apple-darwin/release"
zip="target/notarize/hotswap.zip"

slices=()
for target in "${targets[@]}"; do
    cargo build --release --locked --package hotswap --target "$target"
    slices+=("target/$target/release/hotswap")
done

mkdir -p "$out"
lipo -create -output "$out/hotswap" "${slices[@]}"
lipo "$out/hotswap" -verify_arch arm64 x86_64

if [ -n "${SHIP_SIGN_IDENTITY:-}" ]; then
    keychain=()
    if [ -n "${SHIP_KEYCHAIN:-}" ]; then
        keychain=(--keychain "$SHIP_KEYCHAIN")
    fi
    codesign --force --sign "$SHIP_SIGN_IDENTITY" ${keychain[@]+"${keychain[@]}"} \
        --options runtime --timestamp --identifier "$identifier" "$out/hotswap"
    echo "Signed with the Developer ID identity."
else
    codesign --force --sign - --identifier "$identifier" "$out/hotswap"
    echo "Signed ad hoc: no Developer ID identity was available."
fi
codesign --verify --strict --verbose=2 "$out/hotswap"

mkdir -p "$(dirname "$zip")"
rm -f "$zip"
ditto -c -k --keepParent "$out/hotswap" "$zip"
