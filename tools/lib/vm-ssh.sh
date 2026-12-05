#!/usr/bin/env bash
# SSH into a test VM, sourced through each VM's common.sh. The caller sets vm_dir, vm_user, ssh_key,
# ssh_port, and vm_log, and defines vm_host (where SSH listens) and vm_running. Known hosts live in vm_dir.

# The caller sets the variables above. Commands are meant to expand here, before they go to the VM.
# shellcheck disable=SC2154,SC2029

known_hosts="$vm_dir/known_hosts"

ssh_options() {
    printf '%s\n' \
        -i "$ssh_key" \
        -p "$ssh_port" \
        -o IdentitiesOnly=yes \
        -o BatchMode=yes \
        -o StrictHostKeyChecking=accept-new \
        -o "UserKnownHostsFile=$known_hosts" \
        -o ConnectTimeout=5 \
        -o LogLevel=ERROR
}

vm_ssh() {
    local options=()
    while IFS= read -r line; do options+=("$line"); done < <(ssh_options)
    ssh "${options[@]}" "$vm_user@$(vm_host)" "$@"
}

# Replaces the script with ssh running the given command in the VM, or a shell with no command.
exec_ssh() {
    local options=() host
    while IFS= read -r line; do options+=("$line"); done < <(ssh_options)
    host="$(vm_host)"
    if [[ $# -eq 0 ]]; then
        exec ssh -t "${options[@]}" "$vm_user@$host"
    fi
    exec ssh "${options[@]}" "$vm_user@$host" "$@"
}

# Replaces the script with scp. A path that starts with `vm:` is in the VM, relative to the user's home
# folder unless absolute.
exec_copy() {
    local options=() args=() host
    while IFS= read -r line; do
        # scp names the port with -P where ssh uses -p.
        [[ "$line" == -p ]] && line=-P
        options+=("$line")
    done < <(ssh_options)
    host="$(vm_host)"
    for arg in "$@"; do
        case "$arg" in
            vm:*) args+=("$vm_user@$host:${arg#vm:}") ;;
            *) args+=("$arg") ;;
        esac
    done
    exec scp -q "${options[@]}" "${args[@]}"
}

# Waits until SSH answers, for at most the given number of seconds.
wait_for_ssh() {
    local deadline=$((SECONDS + $1))
    until vm_ssh 'exit 0' 2>/dev/null; do
        if ! vm_running; then
            echo "The VM stopped before SSH answered. See $vm_log." >&2
            return 1
        fi
        if ((SECONDS >= deadline)); then
            echo "SSH did not answer within $1 seconds." >&2
            return 1
        fi
        sleep 5
    done
}
