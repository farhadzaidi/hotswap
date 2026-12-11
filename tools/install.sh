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
# hotswap's own Keychain item, which keeps the key to the saved logins.
vault_key_service="hotswap"
vault_key_account="vault-key"
# The signing keychain earlier versions made, and its password file, which nothing uses now.
old_keychain="$HOME/Library/Keychains/hotswap-signing.keychain-db"
old_password_file="$HOME/Library/Application Support/hotswap/signing-keychain-password"
log="target/install-build.log"

echo "Building the release binary (output in $log)..."
mkdir -p target
if ! cargo build --release --package hotswap >"$log" 2>&1; then
    tail -n 30 "$log" >&2
    echo "install.sh: the build failed; $log has the whole output" >&2
    exit 1
fi

# Takes the old signing keychain off the keychain search list, where a locked keychain makes macOS ask
# for a password nobody knows, then deletes it and its password file. Only the list and the files are
# touched, never the keychain's contents, so this can't ask for anything.
remove_old_signing_keychain() {
    local listed keep=()
    while IFS= read -r listed; do
        listed="${listed#"${listed%%[![:space:]]*}"}"
        listed="${listed#\"}"
        listed="${listed%\"}"
        if [ -n "$listed" ] && [ "$listed" != "$old_keychain" ]; then
            keep+=("$listed")
        fi
    done < <(security list-keychains -d user)
    if [ "${#keep[@]}" -gt 0 ] && security list-keychains -d user | grep -qF "\"$old_keychain\""; then
        security list-keychains -d user -s "${keep[@]}"
        echo "Took $old_keychain off the keychain search list."
    fi
    if [ -f "$old_keychain" ] || [ -f "$old_password_file" ]; then
        rm -f "$old_keychain" "$old_password_file"
        echo "Removed the old signing keychain, which hotswap no longer uses."
    fi
}

mkdir -p "$install_dir"
# Copied beside the target and renamed over it, so a running hook never sees half a binary.
staged="$(mktemp "$install_dir/.hotswap.XXXXXX")"
trap 'rm -f "$staged"' EXIT
cp target/release/hotswap "$staged"
chmod 755 "$staged"

if [ "$os" = Darwin ]; then
    # hotswap keeps its Keychain items through macOS's `security` command, which they trust whatever
    # hotswap's own signature, so an ad hoc signature, new with every build, costs no Keychain prompt.
    codesign --force --sign - --identifier dev.hotswap "$staged"
    echo "Signed ad hoc."
    remove_old_signing_keychain
fi

mv -f "$staged" "$target"
trap - EXIT
echo "Installed $target."

# An earlier version made the vault key's item trust only hotswap's own build, so the first read through
# `security` asks once. Reading it here puts that question in front of the person running the install,
# not behind the daemon at some later turn. A lookup without -w reads no secret and never asks.
if [ "$os" = Darwin ] &&
    security find-generic-password -s "$vault_key_service" -a "$vault_key_account" >/dev/null 2>&1; then
    echo "Checking that hotswap can read its key in your Keychain. If macOS asks whether \"security\" may"
    echo "use \"hotswap\", enter your login password and click Always Allow. It asks once, after updating"
    echo "from a version that kept the key another way, and never again after that."
    if ! security find-generic-password -s "$vault_key_service" -a "$vault_key_account" -w >/dev/null 2>&1; then
        echo "install.sh: hotswap couldn't read its key; it asks again when the daemon next needs it" >&2
    fi
fi

"$target" install "$@"
