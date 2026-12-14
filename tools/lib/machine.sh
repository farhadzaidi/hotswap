#!/usr/bin/env bash
# How the scripts reach a test machine: a VM or a spare computer that isn't the owner's, over SSH with a key.
# Sourced by the scripts that run on one. The machine is named by these settings:
#
#   TEST_MACHINE_HOST          its address
#   TEST_MACHINE_PORT          its SSH port (22)
#   TEST_MACHINE_USER          the user to log in as
#   TEST_MACHINE_KEY           the private key that user accepts
#   TEST_MACHINE_OS            macos, windows, or linux; a script for one OS checks it
#   TEST_MACHINE_KNOWN_HOSTS   where its host key is kept (target/test-machine/known_hosts)
#
# CONTRIBUTING.md's "Test machines" says what each machine needs.

# Commands are meant to expand here, before they go to the machine.
# shellcheck disable=SC2029

# Ends the script unless the settings name a machine, of the given OS when one is given.
require_machine() {
    local name
    for name in TEST_MACHINE_HOST TEST_MACHINE_USER TEST_MACHINE_KEY TEST_MACHINE_OS; do
        if [[ -z "${!name:-}" ]]; then
            echo "Set $name to name the test machine; CONTRIBUTING.md's \"Test machines\" lists the settings." >&2
            exit 1
        fi
    done
    if [[ -n "${1:-}" && "$TEST_MACHINE_OS" != "$1" ]]; then
        echo "This script runs on a $1 test machine, and TEST_MACHINE_OS is $TEST_MACHINE_OS." >&2
        exit 1
    fi
    [[ -f "$TEST_MACHINE_KEY" ]] || { echo "No SSH key at $TEST_MACHINE_KEY (TEST_MACHINE_KEY)." >&2; exit 1; }
    known_hosts="${TEST_MACHINE_KNOWN_HOSTS:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/target/test-machine/known_hosts}"
    mkdir -p "$(dirname "$known_hosts")"
}

ssh_options() {
    printf '%s\n' \
        -i "$TEST_MACHINE_KEY" \
        -p "${TEST_MACHINE_PORT:-22}" \
        -o IdentitiesOnly=yes \
        -o BatchMode=yes \
        -o StrictHostKeyChecking=accept-new \
        -o "UserKnownHostsFile=$known_hosts" \
        -o ConnectTimeout=10 \
        -o ServerAliveInterval=15 \
        -o LogLevel=ERROR
}

machine_ssh() {
    local options=()
    while IFS= read -r line; do options+=("$line"); done < <(ssh_options)
    ssh "${options[@]}" "$TEST_MACHINE_USER@$TEST_MACHINE_HOST" "$@"
}

# Replaces the script with ssh running the given command on the machine, or a shell with no command.
exec_ssh() {
    local options=()
    while IFS= read -r line; do options+=("$line"); done < <(ssh_options)
    if [[ $# -eq 0 ]]; then
        exec ssh -t "${options[@]}" "$TEST_MACHINE_USER@$TEST_MACHINE_HOST"
    fi
    exec ssh "${options[@]}" "$TEST_MACHINE_USER@$TEST_MACHINE_HOST" "$@"
}

# Replaces the script with scp. A path that starts with `machine:` is on the machine, relative to the user's
# home folder unless absolute.
exec_copy() {
    local options=() args=() arg
    while IFS= read -r line; do
        # scp names the port with -P where ssh uses -p.
        [[ "$line" == -p ]] && line=-P
        options+=("$line")
    done < <(ssh_options)
    for arg in "$@"; do
        case "$arg" in
            machine:*) args+=("$TEST_MACHINE_USER@$TEST_MACHINE_HOST:${arg#machine:}") ;;
            *) args+=("$arg") ;;
        esac
    done
    exec scp -q "${options[@]}" "${args[@]}"
}
