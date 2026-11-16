#!/usr/bin/env bash
# Builds a release binary, signs it on macOS, puts it at ~/.local/bin/hotswap, and runs `hotswap install`,
# which writes the hooks and restarts the daemon through the background service with the new binary.
# Arguments go on to `hotswap install`, such as --no-auto.
#
# The build's output goes to target/install-build.log, so the script runs unattended and in the background;
# its last lines are shown when the build fails.
set -euo pipefail

cd "$(dirname "$0")/.."

os="$(uname -s)"
case "$os" in
Darwin | Linux) ;;
*)
    echo "install.sh: $os isn't supported yet" >&2
    exit 1
    ;;
esac

install_dir="$HOME/.local/bin"
target="$install_dir/hotswap"
identity="hotswap Local Signing"
keychain="$HOME/Library/Keychains/hotswap-signing.keychain-db"
password_file="$HOME/Library/Application Support/hotswap/signing-keychain-password"
log="target/install-build.log"

echo "Building the release binary (output in $log)..."
mkdir -p target
if ! cargo build --release --package hotswap >"$log" 2>&1; then
    tail -n 30 "$log" >&2
    echo "install.sh: the build failed; $log has the whole output" >&2
    exit 1
fi

mkdir -p "$install_dir"
# Copied beside the target and renamed over it, so a running hook never sees half a binary.
staged="$(mktemp "$install_dir/.hotswap.XXXXXX")"
trap 'rm -f "$staged"' EXIT
cp target/release/hotswap "$staged"
chmod 755 "$staged"

if [ "$os" = Darwin ]; then
    if [ -f "$keychain" ] && [ -f "$password_file" ]; then
        # The password guards only this signing keychain and sits in a file readable by the user alone,
        # so passing it to `security` costs nothing that file doesn't already give away.
        security unlock-keychain -p "$(cat "$password_file")" "$keychain"
        codesign --force --sign "$identity" --keychain "$keychain" --identifier dev.hotswap "$staged"
        echo "Signed with \"$identity\"."
    else
        codesign --force --sign - --identifier dev.hotswap "$staged"
        echo "Signed ad hoc: macOS asks again for Keychain access after every rebuild."
        echo "Run tools/macos/signing-identity.sh once to sign every build the same way."
    fi
fi

mv -f "$staged" "$target"
trap - EXIT
echo "Installed $target."

"$target" install "$@"
