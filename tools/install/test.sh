#!/usr/bin/env bash
# Runs install.sh and uninstall.sh end to end in the Linux container, never on this machine:
#
#   tools/linux/check.sh tools/install/test.sh
#
# It builds the release binary and makes two releases from it, laid out as GitHub's are, in a folder
# the scripts reach through HOTSWAP_RELEASES_URL. The older release's binary has its version written
# over with an older one of the same length, so it stays runnable, is another build, and says the
# older version to --version. Each case runs in a throwaway home:
# a fresh install, which sets hotswap up and starts the daemon; an update, which restarts the
# daemon with the new binary; a run with nothing new; a download that doesn't match SHA256SUMS;
# --no-setup; a copy from Homebrew; the PATH question at a terminal; and the uninstall script, which
# runs `hotswap uninstall`, with and without --purge, for the install script's copy and Homebrew's. The container has no service manager, so the copy of install.sh that runs
# passes --no-service to `hotswap install`, but for one case, which runs the script as published to show
# what a system without systemd gets. Each home keeps hotswap's key in the folder store, as every test
# does, but one: a purge with the default store where no Secret Service runs, as on a server. Output
# goes to target/install-test/.
set -euo pipefail

# The container has no D-Bus session, so hotswap keeps its key in a folder of the throwaway home.
# Anywhere else it would reach the desktop's Secret Service, so refuse.
if [ ! -f /.dockerenv ] || [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    echo "Run this in the Linux container: tools/linux/check.sh tools/install/test.sh" >&2
    exit 1
fi

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$root/target/install-test"
rm -rf "$out"
mkdir -p "$out"
scratch="$(mktemp -d)"
releases="$scratch/releases"
site="$scratch/release"

new="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)"
# The same length as the version it stands in for, every digit a 0: 0.1.0 becomes 0.0.0.
old="$(printf '%s' "$new" | tr '1-9' '0')"
[ "$old" != "$new" ] || { echo "FAIL the crate's version, $new, has nothing older of its length"; exit 1; }
broken=9.9.9
machine="$(uname -m)"

fail() {
    echo "FAIL $*"
    exit 1
}

pass() {
    echo "ok   $*"
}

echo "Building the release binary (output in $out/build.log)…"
cargo build --release --locked --package hotswap >"$out/build.log" 2>&1 || fail "the build; see $out/build.log"
binary="${CARGO_TARGET_DIR:-$root/target}/release/hotswap"
cp "$binary" "$scratch/hotswap-$new"
LC_ALL=C sed "s/${new//./\\.}/$old/g" "$binary" >"$scratch/hotswap-$old"
chmod 755 "$scratch/hotswap-$old"
[ "$("$scratch/hotswap-$old" --version)" = "hotswap $old" ] || fail "the older build doesn't say it's $old"
cp "$scratch/hotswap-$new" "$scratch/hotswap-$broken"

# A release as ship makes it: an archive per platform, each holding hotswap in one top folder, and
# SHA256SUMS. The macOS archive is a stand-in; the script reads the version from its name.
make_release() {
    local version="$1" folder="$releases/download/v$1" top
    mkdir -p "$folder"
    top="hotswap-$version-linux-$machine"
    mkdir -p "$scratch/tree/$top"
    cp "$scratch/hotswap-$version" "$scratch/tree/$top/hotswap"
    cp "$root/README.md" "$root/LICENSE" "$root/NOTICE" "$root/THIRD-PARTY-NOTICES.md" "$scratch/tree/$top/"
    tar -czf "$folder/$top.tar.gz" -C "$scratch/tree" "$top"
    : >"$folder/hotswap-$version-macos-universal.tar.gz"
    (cd "$folder" && sha256sum -- * >SHA256SUMS)
}
make_release "$old"
make_release "$new"
make_release "$broken"
# Changed after its checksums were written.
printf 'x' >>"$releases/download/v$broken/hotswap-$broken-linux-$machine.tar.gz"

# Makes version $1 the latest release.
publish() {
    rm -rf "$site"
    mkdir -p "$site/latest/download"
    ln -s "$releases/download" "$site/download"
    cp "$releases/download/v$1/SHA256SUMS" "$site/latest/download/"
}

# The scripts as published, but setting hotswap up without the background service.
# shellcheck disable=SC2016 # the line as written in install.sh
setup_line='    "$program" install </dev/null ||'
grep -qxF "$setup_line" "$here/install.sh" || fail "install.sh doesn't run: $setup_line"
sed "s#^    \"\$program\" install </dev/null ||\$#    \"\$program\" install --no-service </dev/null ||#" \
    "$here/install.sh" >"$scratch/install.sh"
cp "$here/install.sh" "$scratch/install-as-published.sh"
cp "$root/tools/uninstall/uninstall.sh" "$scratch/uninstall.sh"

base_path="/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin"
export HOTSWAP_RELEASES_URL="file://$site"

# A new throwaway home, with nothing of this one's. hotswap keeps its key in the folder store, as
# every test does.
new_home() {
    HOME="$(mktemp -d "$scratch/home.XXXXXX")"
    export HOME SHELL=/bin/bash PATH="$base_path"
    unset XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME HOTSWAP_HOME CODEX_HOME
    mkdir -p "$HOME/.config/hotswap"
    printf '{"debug": {"file_stores": true}}\n' >"$HOME/.config/hotswap/settings.json"
}

# Runs install.sh with sh (dash here), with no terminal, saving what it said in $said.
install() {
    status=0
    said="$(sh "$scratch/install.sh" "$@" </dev/null 2>&1)" || status=$?
    printf '%s\n' "$said" >>"$out/output.log"
}

uninstall() {
    status=0
    said="$(bash "$scratch/uninstall.sh" "$@" </dev/null 2>&1)" || status=$?
    printf '%s\n' "$said" >>"$out/output.log"
}

says() {
    grep -qF -- "$1" <<<"$said" || fail "$2: expected \"$1\" in: $said"
}

daemon_pid() {
    pgrep -f -- "^$HOME/.local/bin/hotswap daemon" || true
}

hooks_installed() {
    grep -qF "$HOME/.local/bin/hotswap hook" "$HOME/.claude/settings.json" 2>/dev/null
}

stop_daemons() {
    pkill -f -- "^$scratch/home.*/hotswap daemon" 2>/dev/null || true
}
trap stop_daemons EXIT

# 1. A fresh install puts the binary at the install path and sets hotswap up.
new_home
publish "$old"
install
((status == 0)) || fail "fresh install exited $status: $said"
says "Installed hotswap $old at $HOME/.local/bin/hotswap." "fresh install"
cmp -s "$HOME/.local/bin/hotswap" "$scratch/hotswap-$old" || fail "fresh install: the binary isn't the release's"
hooks_installed || fail "fresh install: no hooks in ~/.claude/settings.json"
first="$(daemon_pid)"
[ -n "$first" ] || fail "fresh install: no daemon running"
says "export PATH=\"\$HOME/.local/bin:\$PATH\" # added by the hotswap installer" "fresh install, no terminal"
[ ! -e "$HOME/.bashrc" ] || fail "fresh install: changed ~/.bashrc without asking"
pass "a fresh install puts hotswap in place, writes the hooks, starts the daemon, and prints the PATH line"

# 2. An update replaces the binary and restarts the daemon with it.
publish "$new"
install
((status == 0)) || fail "update exited $status: $said"
says "Updated hotswap $old → $new." "update"
cmp -s "$HOME/.local/bin/hotswap" "$scratch/hotswap-$new" || fail "update: the binary isn't the new release's"
second="$(daemon_pid)"
[ -n "$second" ] && [ "$second" != "$first" ] || fail "update: the daemon wasn't restarted ($first, then $second)"
! kill -0 "$first" 2>/dev/null || fail "update: the old daemon is still running"
pass "an update replaces the binary and restarts the daemon"

# 3. Run again with nothing new, it says so and leaves the daemon alone.
install
((status == 0)) || fail "current exited $status: $said"
says "hotswap $new is already up to date." "current"
[ "$(daemon_pid)" = "$second" ] || fail "current: the daemon was restarted"
pass "a run with nothing new says it's up to date"

# 4. A download that doesn't match SHA256SUMS is refused, and the installed copy stays.
publish "$broken"
install
((status != 0)) || fail "mismatch: exited 0"
says "doesn't match the release's SHA256SUMS" "mismatch"
cmp -s "$HOME/.local/bin/hotswap" "$scratch/hotswap-$new" || fail "mismatch: the installed binary changed"
pass "a download that doesn't match SHA256SUMS is refused"

# 5. The uninstall script runs hotswap uninstall, which deletes the binary too, and keeps the accounts.
uninstall
((status == 0)) || fail "uninstall exited $status: $said"
says "removed ~/.local/bin/hotswap" "uninstall"
[ ! -e "$HOME/.local/bin/hotswap" ] || fail "uninstall: the binary is still there"
! hooks_installed || fail "uninstall: the hooks are still there"
[ -z "$(daemon_pid)" ] || fail "uninstall: the daemon is still running"
[ -d "$HOME/.local/share/hotswap" ] || fail "uninstall: deleted hotswap's files without --purge"
uninstall
((status == 0)) || fail "uninstall again exited $status: $said"
says "hotswap isn't installed." "uninstall again"
says "$HOME/.local/share/hotswap" "uninstall again"
pass "uninstall.sh removes the hooks, the daemon, and the binary, and keeps the saved accounts"

# 6. --purge goes to hotswap uninstall.
new_home
publish "$new"
install
((status == 0)) || fail "install before purge exited $status: $said"
uninstall --purge
((status == 0)) || fail "uninstall --purge exited $status: $said"
[ ! -e "$HOME/.local/share/hotswap" ] && [ ! -e "$HOME/.config/hotswap" ] || fail "uninstall --purge: hotswap's files are still there"
[ ! -e "$HOME/.local/bin/hotswap" ] || fail "uninstall --purge: the binary is still there"
pass "uninstall.sh --purge deletes hotswap's files too"

# 7. --no-setup only puts the binary in place.
new_home
install --no-setup
((status == 0)) || fail "--no-setup exited $status: $said"
[ -x "$HOME/.local/bin/hotswap" ] || fail "--no-setup: no binary"
! hooks_installed || fail "--no-setup: wrote the hooks"
[ -z "$(daemon_pid)" ] || fail "--no-setup: started the daemon"
says "To set hotswap up (the hooks and the background service), run: hotswap install" "--no-setup"
pass "--no-setup leaves hotswap install to the person"

# 8. A copy from Homebrew is left to brew.
new_home
mkdir -p "$HOME/brew/bin" "$HOME/brew/Cellar/hotswap"
printf '#!/bin/sh\n' >"$HOME/brew/bin/brew"
chmod 755 "$HOME/brew/bin/brew"
PATH="$HOME/brew/bin:$PATH" install
((status != 0)) || fail "homebrew: exited 0"
says "brew upgrade hotswap" "homebrew"
[ ! -e "$HOME/.local/bin/hotswap" ] || fail "homebrew: installed a second copy"
pass "a copy from Homebrew is left to brew upgrade"

# 9. At a terminal, it offers to put ~/.local/bin on PATH, and the uninstall script takes it off.
new_home
said="$(printf 'y\n' | script -qec "sh $scratch/install.sh" /dev/null 2>&1)"
printf '%s\n' "$said" >>"$out/output.log"
says "Added $HOME/.local/bin to your PATH." "path at a terminal"
[ "$(grep -cF 'added by the hotswap installer' "$HOME/.bashrc")" = 1 ] || fail "path at a terminal: ~/.bashrc doesn't hold one marked line"
hooks_installed || fail "path at a terminal: no hooks in ~/.claude/settings.json"
! grep -qF "Add ~/.local/bin to PATH" <<<"$said" || fail "path at a terminal: hotswap install asked for the PATH line again"
uninstall
((status == 0)) || fail "uninstall after the path line exited $status: $said"
! grep -qF 'added by the hotswap installer' "$HOME/.bashrc" || fail "uninstall: the PATH line is still in ~/.bashrc"
says "removed the PATH line from ~/.bashrc" "uninstall after the path line"
pass "at a terminal it adds one PATH line, and uninstall.sh removes it"

# 10. Unknown options are refused.
install --system
((status != 0)) || fail "unknown option: install exited 0"
uninstall --yes
((status != 0)) || fail "unknown option: uninstall exited 0"
pass "unknown options are refused"

# 11. With the default password store and none running, as on a server, --purge deletes the key from
# the folder store, where hotswap keeps it then. Making the key needs a saved account, which needs the
# network, so the case puts one there itself.
new_home
rm "$HOME/.config/hotswap/settings.json"
install
((status == 0)) || fail "install with the default store exited $status: $said"
key="$HOME/.local/share/hotswap/password-store/hotswap/vault-key"
mkdir -p "$(dirname "$key")"
head -c 32 /dev/urandom >"$key"
uninstall --purge
((status == 0)) || fail "uninstall --purge with no password store exited $status: $said"
[ ! -e "$HOME/.local/share/hotswap" ] && [ ! -e "$HOME/.config/hotswap" ] || fail "uninstall --purge with no password store: hotswap's files are still there"
pass "uninstall.sh --purge with no password store running deletes the key from the folder store"

# 12. A copy from Homebrew, found on PATH, is removed with brew. The stand-in brew records what it's
# asked and removes the formula's folder, as brew does.
new_home
brew_prefix="$HOME/brew"
cellar="$brew_prefix/Cellar/hotswap/$new"
mkdir -p "$cellar/bin" "$brew_prefix/bin"
cp "$scratch/hotswap-$new" "$cellar/bin/hotswap"
ln -s "../Cellar/hotswap/$new/bin/hotswap" "$brew_prefix/bin/hotswap"
printf '#!/bin/sh\necho "$@" >"%s"\nrm -rf "%s"\n' "$HOME/brew-args" "$brew_prefix/Cellar/hotswap" >"$brew_prefix/bin/brew"
chmod 755 "$brew_prefix/bin/brew"
PATH="$brew_prefix/bin:$PATH" "$brew_prefix/bin/hotswap" install --no-service </dev/null >>"$out/output.log" 2>&1 ||
    fail "homebrew: hotswap install didn't finish"
grep -qF "$brew_prefix/bin/hotswap hook" "$HOME/.claude/settings.json" || fail "homebrew: no hooks at brew's link"
PATH="$brew_prefix/bin:$PATH" uninstall
((status == 0)) || fail "uninstall of homebrew's copy exited $status: $said"
[ "$(cat "$HOME/brew-args" 2>/dev/null)" = "uninstall hotswap" ] || fail "homebrew: brew wasn't asked to uninstall hotswap"
says "removed hotswap with Homebrew" "uninstall of homebrew's copy"
[ ! -e "$cellar" ] || fail "homebrew: the Cellar copy is still there"
! grep -qF "hotswap hook" "$HOME/.claude/settings.json" || fail "homebrew: the hooks are still there"
pass "uninstall.sh removes a copy from Homebrew with brew"

# 13. The one-liner as published, on a system without systemd, as this container is: hotswap install
# fails saying hotswap needs systemd, and the uninstall script still removes everything.
new_home
! command -v systemctl >/dev/null || fail "no systemd: the container has a systemctl"
status=0
said="$(sh "$scratch/install-as-published.sh" </dev/null 2>&1)" || status=$?
printf '%s\n' "$said" >>"$out/output.log"
((status != 0)) || fail "no systemd: install exited 0"
says "hotswap: couldn't set up the background service: this system has no systemd user service manager (no systemctl), so hotswap can't keep switching in the background; hotswap needs systemd and doesn't fit a system without it" "no systemd"
says "hotswap is installed, but setup didn't finish; see the message above." "no systemd"
[ ! -e "$HOME/.config/systemd/user/hotswap.service" ] || fail "no systemd: install wrote a unit"
uninstall
((status == 0)) || fail "uninstall without systemd exited $status: $said"
says "removed ~/.local/bin/hotswap" "uninstall without systemd"
[ ! -e "$HOME/.local/bin/hotswap" ] || fail "uninstall without systemd: the binary is still there"
! hooks_installed || fail "uninstall without systemd: the hooks are still there"
[ -z "$(daemon_pid)" ] || fail "uninstall without systemd: the daemon is still running"
pass "without systemd, install says hotswap needs it, and uninstall.sh still removes everything"

rm -rf "$scratch"
echo "Every case passed."
