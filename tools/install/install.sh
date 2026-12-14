#!/bin/sh
# Installs hotswap on a Mac or a Linux PC, or updates it to the latest release, and sets it up.
# Published with each release, so people can run:
#
#   curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/install.sh | sh
#
# Options, after `sh -s --` in that command (`... | sh -s -- --no-setup`):
#   --no-setup          only put hotswap in place; leave `hotswap install` to you
#   --no-modify-path    never offer to add ~/.local/bin to PATH; print the line instead
#
# It downloads the latest release's archive for this computer into a temporary folder, checks it
# against the release's SHA256SUMS, and puts hotswap at ~/.local/bin/hotswap. Then it runs `hotswap
# install` from there, which points the hooks and the background service at that path and starts the
# daemon through the service, or after an update restarts it with the new version. Run
# again, it updates the same way, or says it's up to date. A copy from Homebrew is left to
# `brew upgrade`. When ~/.local/bin isn't on PATH, it asks before adding one marked line to the
# shell's startup file, which `hotswap uninstall` removes.
#
# Written for any POSIX sh, since the command above pipes it to sh. Nothing runs before the last
# line, so a download cut short runs nothing.
set -u

# ==== Configuration ==============================================================
# File names may hold {version} and {arch} (x86_64 or aarch64 on Linux).
app_name=hotswap
app_command=hotswap
releases_default='https://github.com/farhadzaidi/hotswap/releases'
# What comes before the version in a release tag.
tag_prefix=v
# An environment variable that points the script at a local copy of the releases, for tests.
releases_override_var=HOTSWAP_RELEASES_URL
# A file every release holds, whose name carries the version: how the latest version is found.
version_anchor='hotswap-{version}-macos-universal.tar.gz'

# One universal archive for both kinds of Mac; one per architecture on Linux. Each holds the
# command in one top folder named like the archive without .tar.gz.
macos_tarball='hotswap-{version}-macos-universal.tar.gz'
linux_tarball='hotswap-{version}-linux-{arch}.tar.gz'
# The glibc of Ubuntu 22.04, which the Linux builds are made on; older systems can't run them.
minimum_glibc=2.35

# Where hotswap goes. `hotswap install`, run from here, points the hooks and the background service
# here, so an update in place keeps them.
install_dir="$HOME/.local/bin"

# Homebrew's name for hotswap's formula.
brew_name=hotswap

# Whether to run `hotswap install` once hotswap is in place, so this one command sets everything
# up and an update restarts the daemon. false leaves it to the person; --no-setup does that for
# one run.
run_setup=true

# The comment on the line this adds to a shell's startup file to put ~/.local/bin on PATH;
# `hotswap uninstall` removes the lines it marks, so keep it the same as PATH_LINE_MARKER in
# crates/core/src/setup/removal.rs.
path_marker="added by the $app_command installer"
# ==== End of configuration =======================================================

# Prints the version of an installed hotswap at $1, from its `hotswap <version>` line, or nothing
# for a copy too old to have --version.
installed_cli_version() {
    "$1" --version 2>/dev/null | sed -n "1s/^$app_command \([0-9][0-9.]*\)\$/\1/p"
}

say() {
    printf '%s\n' "$*"
}

fail() {
    say "$*"
    exit 1
}

# Whether version $1 is older than version $2, both numbers joined by dots.
older() {
    [ "$1" != "$2" ] &&
        [ "$(printf '%s\n%s\n' "$1" "$2" | sort -t. -k1,1n -k2,2n -k3,3n | head -n 1)" = "$1" ]
}

fetch() {
    curl -fsSL --retry 2 -o "$2" "$1"
}

# A file name template with this release's values filled in.
file_name() {
    printf '%s' "$1" | sed -e "s/{version}/$version/g" -e "s/{arch}/$arch/g"
}

# Downloads the release's file $1 into the work folder and checks it against SHA256SUMS.
download() {
    say "Downloading $1…"
    fetch "$releases/download/$tag_prefix$version/$1" "$work/$1" ||
        fail "Couldn't download $1. Check your connection and try again."
    expected="$(awk -v name="$1" '{ file = $2; sub(/^\*/, "", file); if (file == name) { print tolower($1); exit } }' "$work/SHA256SUMS")"
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$work/$1" | cut -d ' ' -f 1)"
    else
        actual="$(shasum -a 256 "$work/$1" | cut -d ' ' -f 1)"
    fi
    [ -n "$expected" ] && [ "$expected" = "$actual" ] ||
        fail "$1 doesn't match the release's SHA256SUMS, so it wasn't installed. Try again later."
}

# Stops when version $1 is already installed, or newer than the release.
stop_if_current() {
    [ -n "$1" ] || return 0
    if [ "$1" = "$version" ]; then
        say "$app_name $version is already up to date."
        exit 0
    fi
    if older "$version" "$1"; then
        say "$app_name $1 is installed, which is newer than the latest release, $version."
        exit 0
    fi
}

# Stops when Homebrew installed hotswap; Homebrew updates it.
check_homebrew() {
    for brew in "$(command -v brew 2>/dev/null)" /opt/homebrew/bin/brew /usr/local/bin/brew \
        /home/linuxbrew/.linuxbrew/bin/brew; do
        if [ -n "$brew" ] && [ -d "${brew%/bin/brew}/Cellar/$brew_name" ]; then
            fail "$app_name is installed with Homebrew, so update it with brew upgrade $brew_name, then run $app_command install."
        fi
    done
}

# The startup files of the user's shell, one per line, where a PATH line goes.
shell_profiles() {
    case "$(basename "${SHELL:-sh}")" in
        bash)
            printf '%s\n' "$HOME/.bashrc"
            # Terminal windows on macOS start login shells, which read .bash_profile instead.
            [ "$system" = Darwin ] && [ -f "$HOME/.bash_profile" ] && printf '%s\n' "$HOME/.bash_profile"
            ;;
        zsh) printf '%s\n' "${ZDOTDIR:-$HOME}/.zshrc" ;;
        fish) printf '%s\n' "${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/$app_command.fish" ;;
        *) printf '%s\n' "$HOME/.profile" ;;
    esac
}

# The marked line that puts folder $2 on PATH, in startup file $1's language.
path_line() {
    # shellcheck disable=SC2016 # $PATH is written to the file unexpanded
    case "$1" in
        *.fish) printf 'fish_add_path --global --path "%s" # %s\n' "$2" "$path_marker" ;;
        *) printf 'export PATH="%s:$PATH" # %s\n' "$2" "$path_marker" ;;
    esac
}

# Asks a question on the terminal, even when this script came through a pipe; Enter means
# yes. Fails when there's no terminal to ask in.
ask() {
    { printf '%s [Y/n] ' "$1" >/dev/tty && read -r answer </dev/tty; } 2>/dev/null || return 1
    case "$answer" in
        [nN]*) return 1 ;;
        *) return 0 ;;
    esac
}

# Makes sure folder $1 is on PATH in new terminals: when it isn't already, offers to add a
# marked line to the shell's startup files, or prints the line to add. Once added, it's on this
# script's PATH too, so `hotswap install` doesn't ask for it again.
ensure_on_path() {
    case ":$PATH:" in
        *":$1:"*) return 0 ;;
    esac
    written="$1"
    case "$1" in
        "$HOME"/*) written="\$HOME${1#"$HOME"}" ;;
    esac
    profiles="$(shell_profiles)"
    first="$(printf '%s\n' "$profiles" | head -n 1)"
    if grep -qF "$path_marker" "$first" 2>/dev/null; then
        say "Open a new terminal to run $app_command, or run: export PATH=\"$written:\$PATH\""
        PATH="$1:$PATH"
        return 0
    fi
    if $modify_path && ask "$1 isn't on your PATH. Add it in $(printf '%s\n' "$profiles" | tr '\n' ' ' | sed 's/ $//')?"; then
        printf '%s\n' "$profiles" | while IFS= read -r profile; do
            grep -qF "$path_marker" "$profile" 2>/dev/null && continue
            if ! { mkdir -p "$(dirname "$profile")" && printf '\n%s\n' "$(path_line "$profile" "$written")" >>"$profile"; }; then
                say "Couldn't add a line to $profile."
            fi
        done
        say "Added $1 to your PATH. Open a new terminal, or run: export PATH=\"$written:\$PATH\""
        PATH="$1:$PATH"
    else
        say "$1 isn't on your PATH. To run $app_command, add this line to $first:"
        say "  $(path_line "$first" "$written")"
    fi
}

check_macos() {
    case "$(uname -m)" in
        arm64 | x86_64) arch=universal ;;
        *) fail "$app_name doesn't run on $(uname -m) Macs." ;;
    esac
    template="$macos_tarball"
}

check_linux() {
    case "$(uname -m)" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) fail "$app_name runs on x86_64 and Arm64 PCs, and this one is $(uname -m)." ;;
    esac
    template="$linux_tarball"
    [ -n "$minimum_glibc" ] || return 0
    glibc="$(getconf GNU_LIBC_VERSION 2>/dev/null | sed -n 's/^glibc //p')"
    [ -n "$glibc" ] || fail "$app_name needs glibc $minimum_glibc or later, and this system doesn't use glibc."
    older "$glibc" "$minimum_glibc" && fail "$app_name needs glibc $minimum_glibc or later, and this system has $glibc."
    return 0
}

# Unpacks archive $1 and puts its hotswap in the install folder, copied beside it and renamed over
# it, so a running daemon or hook never sees half a binary. Stops when the same build is there.
install_binary() {
    tar -xzf "$work/$1" -C "$work" || fail "Couldn't unpack $1."
    new="$work/${1%.tar.gz}/$app_command"
    [ -f "$new" ] || fail "$1 doesn't hold $app_command where expected."
    if [ -z "$installed" ] && cmp -s "$new" "$program"; then
        say "$app_name $version is already up to date."
        exit 0
    fi
    mkdir -p "$install_dir" || fail "Couldn't make $install_dir."
    staged="$install_dir/.$app_command.new"
    if ! { cp "$new" "$staged" && chmod 755 "$staged" && mv -f "$staged" "$program"; }; then
        rm -f "$staged"
        fail "Couldn't put $app_name in $install_dir."
    fi
}

# Runs `hotswap install`: the hooks, the background service, and a daemon of this version.
set_up() {
    if ! $run_setup || ! $setup; then
        say "To set $app_name up (the hooks and the background service), run: $app_command install"
        return 0
    fi
    say "Setting $app_name up with $app_command install…"
    "$program" install </dev/null ||
        fail "$app_name is in place, but $app_command install didn't finish. Run $app_command install again once you've fixed what it said."
}

cleanup() {
    [ -n "${work:-}" ] && rm -rf "$work"
}

main() {
    setup=true
    modify_path=true
    for argument in "$@"; do
        case "$argument" in
            --no-setup) setup=false ;;
            --no-modify-path) modify_path=false ;;
            -h | --help)
                say "Installs or updates $app_name from its latest release, then runs $app_command install."
                say "Options: --no-setup (leave $app_command install to you), --no-modify-path (print the PATH line"
                say "instead of offering to add it)."
                exit 0
                ;;
            *) fail "$argument isn't an option. Use --no-setup, --no-modify-path, or neither." ;;
        esac
    done

    eval "releases=\${$releases_override_var:-}" 2>/dev/null || releases=''
    [ -n "$releases" ] || releases="$releases_default"

    system="$(uname -s)"
    case "$system" in
        Darwin | Linux) ;;
        *) fail "This installs $app_name on macOS and Linux. On Windows, use install.ps1." ;;
    esac
    [ "$(id -u)" != 0 ] || fail "Run this as yourself, not as root: $app_name sets itself up for the user who runs it."
    command -v curl >/dev/null 2>&1 || fail "This needs curl. Install it with your package manager, then run this again."
    check_homebrew
    if [ "$system" = Darwin ]; then
        check_macos
    else
        check_linux
    fi

    work="$(mktemp -d "${TMPDIR:-/tmp}/$app_command-install.XXXXXX")" || fail "Couldn't make a temporary folder."
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM

    say "Finding the latest release…"
    fetch "$releases/latest/download/SHA256SUMS" "$work/SHA256SUMS" ||
        fail "Couldn't reach GitHub to find the latest release. Check your connection and try again."
    anchor="$(printf '%s' "$version_anchor" | sed -e 's/[].[*^$\\/]/\\&/g' -e 's/{version}/\\([0-9][0-9.]*\\)/')"
    version="$(sed -n "s/^[0-9a-fA-F]\{64\} [ *]$anchor\$/\1/p" "$work/SHA256SUMS" | head -n 1)"
    [ -n "$version" ] || fail "The latest release doesn't list $app_name's files. Try again later."
    say "The latest release is $app_name $version."

    program="$install_dir/$app_command"
    installed=''
    [ -x "$program" ] && installed="$(installed_cli_version "$program")"
    stop_if_current "$installed"
    file="$(file_name "$template")"
    download "$file"
    existed=false
    [ -e "$program" ] && existed=true
    install_binary "$file"
    if [ -n "$installed" ]; then
        say "Updated $app_name $installed → $version."
    elif $existed; then
        say "Updated $app_name to $version."
    else
        say "Installed $app_name $version at $program."
    fi
    ensure_on_path "$install_dir"
    set_up
}

main "$@"
