# The Linux build and test image: the Rust toolchain on Debian, the C compiler that the bundled SQLite and
# ring need, `ps` and `pgrep`, which hotswap and the sandbox run, and Node.js, which runs the example API
# client in its test. It runs as an ordinary user, so permission checks behave as they do for a real
# user, and it has no D-Bus session, so the password store is the folder store, as on a server.
FROM debian:stable-slim

ARG RUST_TOOLCHAIN

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl gcc libc6-dev nodejs procps \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    CARGO_TARGET_DIR=/target \
    PATH=/usr/local/cargo/bin:$PATH

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
            --component clippy --component rustfmt \
    && useradd --create-home dev \
    && mkdir -p "$CARGO_HOME/registry" "$CARGO_HOME/git" "$CARGO_TARGET_DIR" \
    && chown -R dev "$CARGO_HOME/registry" "$CARGO_HOME/git" "$CARGO_TARGET_DIR"

USER dev
WORKDIR /work
