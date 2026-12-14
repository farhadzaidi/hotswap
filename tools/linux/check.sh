#!/usr/bin/env bash
# Runs tools/check.sh on Linux, in a container built from tools/linux/Dockerfile with the repository mounted
# at /work. Build output and the crate cache go to named volumes, so the host's target/ is never touched.
# Each checkout builds into its own folder there: worktrees all mount at /work, so a shared one would let
# one checkout's build of a crate stand in for another's.
# Arguments run instead of tools/check.sh, such as `bash` for a shell or `cargo test -p hotswap-adapters`.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
image="hotswap-linux"
build_dir="/target/$(printf '%s' "$repo" | sha256sum | cut -c1-16)"
toolchain="$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$repo/rust-toolchain.toml")"

docker build --quiet --build-arg "RUST_TOOLCHAIN=$toolchain" --tag "$image" "$here" >/dev/null

if [ $# -eq 0 ]; then
    set -- tools/check.sh
fi
tty=()
if [ -t 0 ] && [ -t 1 ]; then
    tty=(--interactive --tty)
fi

exec docker run --rm --init ${tty[@]+"${tty[@]}"} \
    --volume "$repo:/work" \
    --volume hotswap-linux-target:/target \
    --env CARGO_TARGET_DIR="$build_dir" \
    --volume hotswap-linux-registry:/usr/local/cargo/registry \
    --volume hotswap-linux-git:/usr/local/cargo/git \
    "$image" "$@"
