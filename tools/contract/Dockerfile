# The contract check's image: Node, the real Claude Code and Codex from npm, and Python to drive an
# interactive session in a pseudo-terminal. Only the build reaches the network; the check runs without one.
FROM node:24-bookworm

ARG CLAUDE_CODE_VERSION=latest
ARG CODEX_VERSION=latest
# Changes once a day, so a "latest" install is fetched again rather than taken from the build cache.
ARG FRESH=none

RUN echo "$FRESH" >/dev/null \
    && npm install --global --no-fund --no-audit \
        "@anthropic-ai/claude-code@$CLAUDE_CODE_VERSION" "@openai/codex@$CODEX_VERSION" \
    && useradd --create-home tester

COPY . /contract

USER tester
WORKDIR /home/tester
CMD ["bash", "/contract/run.sh"]
