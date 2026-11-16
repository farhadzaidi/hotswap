#!/usr/bin/env bash
# Creates the local code-signing identity "hotswap Local Signing", once, in a keychain of its own. Every
# build that tools/install.sh signs with it carries the same signature, so a Keychain "Always Allow" for
# hotswap lasts across rebuilds. The keychain's password goes in a file only the user can read, so
# install.sh unlocks the keychain without asking. Running this again changes nothing.
set -euo pipefail

if [ "$(uname -s)" != Darwin ]; then
    echo "signing-identity.sh: only macOS signs hotswap" >&2
    exit 1
fi

name="hotswap Local Signing"
keychain="$HOME/Library/Keychains/hotswap-signing.keychain-db"
config_dir="$HOME/Library/Application Support/hotswap"
password_file="$config_dir/signing-keychain-password"
# macOS's own LibreSSL writes a PKCS #12 file that `security import` reads; OpenSSL 3 needs extra flags.
openssl=/usr/bin/openssl

has_identity() {
    [ -f "$keychain" ] && security find-identity -p codesigning "$keychain" | grep -qF "\"$name\""
}

if has_identity; then
    echo "The signing identity \"$name\" already exists in $keychain."
    exit 0
fi

umask 077
mkdir -p "$config_dir"
chmod 700 "$config_dir"

if [ ! -f "$password_file" ]; then
    if [ -f "$keychain" ]; then
        echo "signing-identity.sh: $keychain exists, but its password file $password_file is gone." >&2
        echo "Remove the keychain with: security delete-keychain \"$keychain\", then run this again." >&2
        exit 1
    fi
    "$openssl" rand -base64 32 >"$password_file"
fi
chmod 600 "$password_file"
password="$(cat "$password_file")"

# The passwords below guard only this keychain and a temporary file, both readable by the user alone.
if [ ! -f "$keychain" ]; then
    security create-keychain -p "$password" "$keychain"
    echo "Created the keychain $keychain."
fi
# No timeout and no lock on sleep; install.sh unlocks it before each signing anyway.
security set-keychain-settings "$keychain"
security unlock-keychain -p "$password" "$keychain"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cat >"$work/identity.conf" <<CONF
[req]
distinguished_name = subject
x509_extensions = code_signing
prompt = no
[subject]
CN = $name
[code_signing]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CONF
"$openssl" req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$work/identity.conf" \
    -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
transfer="$("$openssl" rand -hex 16)"
"$openssl" pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -name "$name" \
    -out "$work/identity.p12" -passout "pass:$transfer"
security import "$work/identity.p12" -k "$keychain" -P "$transfer" -T /usr/bin/codesign
# Lets codesign use the key without a dialog.
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null

if ! has_identity; then
    echo "signing-identity.sh: the identity didn't land in $keychain" >&2
    exit 1
fi
echo "Created the signing identity \"$name\". tools/install.sh signs with it from now on."
