#!/usr/bin/env bash
# Runs the real Claude Code, Codex, and Claude Agent SDK against fake servers, in a container with no
# network, and checks the assumptions hotswap makes about them (docs/testing.md). It is not part of
# tools/check.sh; .github/workflows/contract.yml runs it daily against the latest versions.
#
#   tools/contract/check.sh                  the latest versions from npm
#   CLAUDE_CODE_VERSION=2.1.319 CODEX_VERSION=0.167.0 CLAUDE_AGENT_SDK_VERSION=0.3.319 tools/contract/check.sh
#
# Every login in it is invented. Nothing from this machine goes into the container.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
image="hotswap-contract"

docker build --quiet \
    --build-arg "CLAUDE_CODE_VERSION=${CLAUDE_CODE_VERSION:-latest}" \
    --build-arg "CODEX_VERSION=${CODEX_VERSION:-latest}" \
    --build-arg "CLAUDE_AGENT_SDK_VERSION=${CLAUDE_AGENT_SDK_VERSION:-latest}" \
    --build-arg "FRESH=$(date +%Y-%m-%d)" \
    --tag "$image" "$here" >/dev/null

exec docker run --rm --init --network none "$image"
