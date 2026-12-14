#!/bin/bash
# Removes hotswap from a Mac or a Linux PC. Published with each release, so people can run:
#
#   /bin/bash -c "$(curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.sh)"
#
# Options, after `_` in that command (`... uninstall.sh)" _ --purge`):
#   --purge   also delete the saved accounts, the encryption key, and hotswap's files; they're
#             kept otherwise
#
# It finds the installed hotswap and runs `hotswap uninstall`, which removes everything: the hooks, the
# background service, and the daemon, then the program itself the way it was installed (the copy
# install.sh put at ~/.local/bin/hotswap with the PATH line it added, or Homebrew's with brew). Each app
# keeps the login it's using.
set -uo pipefail

# ==== Configuration ==============================================================
app_name=hotswap
app_command=hotswap
# hotswap's install path, where install.sh puts it.
install_dir="$HOME/.local/bin"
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
    leftovers
    exit 0
fi

arguments=(uninstall)
$purge && arguments+=(--purge)
"$program" "${arguments[@]}" </dev/null
status=$?
if ((status != 0)); then
    say "$app_command uninstall didn't finish. Run this again once you've fixed what it said."
    exit "$status"
fi
