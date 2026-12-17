#!/usr/bin/env bash
# Runs the real Claude Code, Codex, and Claude Agent SDK against fake servers, in a container with no
# network, and checks the assumptions hotswap makes about them (docs/testing.md). It is not part of
# tools/check.sh; .github/workflows/contract.yml runs it daily against the latest versions.
#
#   tools/contract/check.sh                  the latest versions from npm
#   CLAUDE_CODE_VERSION=2.1.319 CODEX_VERSION=0.167.0 CLAUDE_AGENT_SDK_VERSION=0.3.319 tools/contract/check.sh
#   OTHER_CLAUDE_CODE_VERSION=2.1.322 OTHER_CODEX_VERSION=0.167.0 tools/contract/check.sh --mixed
#
# Every login in it is invented. Nothing from this machine goes into the container.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
image="hotswap-contract"
runner=(bash /contract/run.sh)
other_claude=""
other_codex=""
if [[ $# -eq 1 && $1 == --mixed ]]; then
    image+="-mixed"
    other_claude="${OTHER_CLAUDE_CODE_VERSION:-}"
    other_codex="${OTHER_CODEX_VERSION:-}"
    if [[ -z $other_claude && -z $other_codex ]]; then
        echo "Set OTHER_CLAUDE_CODE_VERSION or OTHER_CODEX_VERSION (or both) for --mixed." >&2
        exit 2
    fi
    runner=(python3 /contract/mixed.py)
    if [[ -n $other_claude ]]; then runner+=(claude); fi
    if [[ -n $other_codex ]]; then runner+=(codex); fi
elif [[ $# -ne 0 ]]; then
    echo "usage: $0 [--mixed]" >&2
    exit 2
fi

docker build --quiet \
    --build-arg "CLAUDE_CODE_VERSION=${CLAUDE_CODE_VERSION:-latest}" \
    --build-arg "CODEX_VERSION=${CODEX_VERSION:-latest}" \
    --build-arg "CLAUDE_AGENT_SDK_VERSION=${CLAUDE_AGENT_SDK_VERSION:-latest}" \
    --build-arg "OTHER_CLAUDE_CODE_VERSION=$other_claude" \
    --build-arg "OTHER_CODEX_VERSION=$other_codex" \
    --build-arg "FRESH=$(date +%Y-%m-%d)" \
    --tag "$image" "$here" >/dev/null

exec docker run --rm --init --network none "$image" "${runner[@]}"
