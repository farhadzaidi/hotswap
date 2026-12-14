#!/bin/bash
# Removes hotswap from a Mac or a Linux PC. Published with each release, so people can run:
#
#   /bin/bash -c "$(curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.sh)"
#
# Options, after `_` in that command (`... uninstall.sh)" _ --purge`):
#   --purge   also delete the saved accounts, the encryption key, and hotswap's files; they're
#             kept otherwise
#
# `hotswap uninstall` is the one place that knows how to take hotswap's setup down: this finds the
# installed hotswap and runs it, which removes the hooks and the background service and stops the
# daemon. Then it deletes the binary install.sh put at ~/.local/bin/hotswap, or says to remove
# Homebrew's with brew, and removes the PATH line install.sh added, if any. Each app keeps the
# login it's using.
set -uo pipefail

# ==== Configuration ==============================================================
app_name=hotswap
app_command=hotswap
# hotswap's install path, where install.sh puts it.
install_dir="$HOME/.local/bin"
# Homebrew's name for hotswap's formula.
brew_name=hotswap
# The comment on the PATH line install.sh adds to shell startup files; the same as there.
path_marker="added by the $app_command installer"
# Where hotswap keeps its settings and saved accounts, for when the binary is already gone.
macos_folders=("$HOME/Library/Application Support/hotswap")
linux_folders=("$HOME/.config/hotswap" "$HOME/.local/share/hotswap")
# ==== End of configuration =======================================================

purge=false
for argument in "$@"; do
    case "$argument" in
        --purge) purge=true ;;
        -h | --help)
            echo "Removes $app_name. Options: --purge (also delete the saved accounts and $app_name's files)."
            exit 0
            ;;
        *)
            echo "$argument isn't an option. Use --purge, or nothing."
            exit 2
            ;;
    esac
done

say() {
    printf '%s\n' "$*"
}

# The installed hotswap: the one at the install path, else the one on PATH.
find_program() {
    if [[ -x "$install_dir/$app_command" ]]; then
        echo "$install_dir/$app_command"
    elif command -v "$app_command" >/dev/null 2>&1; then
        command -v "$app_command"
    fi
}

# Whether Homebrew installed hotswap.
from_homebrew() {
    local brew
    for brew in "$(command -v brew 2>/dev/null)" /opt/homebrew/bin/brew /usr/local/bin/brew \
        /home/linuxbrew/.linuxbrew/bin/brew; do
        [[ -n "$brew" && -d "${brew%/bin/brew}/Cellar/$brew_name" ]] && return 0
    done
    return 1
}

# Deletes the binary at the install path: install.sh's copy, or a link to Homebrew's that older
# Homebrew caveats asked for.
remove_program() {
    local program="$install_dir/$app_command"
    if [[ -e "$program" || -L "$program" ]]; then
        rm -f -- "$program" && say "Removed $program."
    fi
    if from_homebrew; then
        say "$app_name came from Homebrew. To remove it, run: brew uninstall $brew_name"
    fi
}

# Removes the line install.sh added to put the install path on PATH, from each startup file
# that has it. Each file is rewritten in place, so a linked startup file stays linked.
remove_path_lines() {
    local profile kept fish="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/$app_command.fish"
    for profile in "$HOME/.bashrc" "$HOME/.bash_profile" "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.profile"; do
        if [[ ! -f "$profile" ]] || ! grep -qF "$path_marker" "$profile"; then continue; fi
        kept="$(grep -vF "$path_marker" "$profile")"
        printf '%s\n' "$kept" >"$profile" && say "Removed $app_name's PATH line from $profile."
    done
    if [[ -f "$fish" ]] && grep -qF "$path_marker" "$fish"; then
        rm -f "$fish" && say "Removed $fish."
    fi
}

# Without the program, says where hotswap's files are, which only `hotswap uninstall --purge`
# deletes completely: the encryption key is in the system's password store.
leftovers() {
    local folders=() folder found=()
    if [[ "$(uname -s)" == Darwin ]]; then
        folders=("${macos_folders[@]}")
    else
        folders=("${linux_folders[@]}")
    fi
    for folder in "${folders[@]}"; do [[ -e "$folder" ]] && found+=("$folder"); done
    [[ ${#found[@]} -gt 0 ]] || return 0
    say "$app_name's settings and saved accounts are still here:"
    printf '  %s\n' "${found[@]}"
    if $purge; then
        say "To delete them with the encryption key, install $app_name again and run: $app_command uninstall --purge"
    fi
}

case "$(uname -s)" in
    Darwin | Linux) ;;
    *)
        say "This removes $app_name from macOS and Linux. On Windows, use uninstall.ps1."
        exit 1
        ;;
esac

program="$(find_program)"
if [[ -z "$program" ]]; then
    say "$app_name isn't installed."
    remove_path_lines
    leftovers
    exit 0
fi

arguments=(uninstall)
$purge && arguments+=(--purge)
"$program" "${arguments[@]}" </dev/null
status=$?
if ((status != 0)); then
    say "$app_command uninstall didn't finish, so $app_name is still installed. Run this again once you've fixed what it said."
    exit "$status"
fi
remove_program
remove_path_lines
