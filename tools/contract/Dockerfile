# The contract check's image: Node, the real Claude Code, Codex, and Claude Agent SDK from npm, and Python
# to drive an interactive session in a pseudo-terminal. Only the build reaches the network; the check runs
# without one.
FROM node:24-bookworm

ARG CLAUDE_CODE_VERSION=latest
ARG CODEX_VERSION=latest
ARG CLAUDE_AGENT_SDK_VERSION=latest
# Changes once a day, so a "latest" install is fetched again rather than taken from the build cache.
ARG FRESH=none

RUN echo "$FRESH" >/dev/null \
    && npm install --global --no-fund --no-audit \
        "@anthropic-ai/claude-code@$CLAUDE_CODE_VERSION" "@openai/codex@$CODEX_VERSION" \
    && mkdir /sdk && cd /sdk && npm init --yes >/dev/null \
    && npm install --no-fund --no-audit "@anthropic-ai/claude-agent-sdk@$CLAUDE_AGENT_SDK_VERSION" \
    && useradd --create-home tester

# A program built on the Agent SDK, sdk-session.mjs, imports it from here.
ENV SDK_HOME=/sdk
COPY . /contract

USER tester
WORKDIR /home/tester
CMD ["bash", "/contract/run.sh"]
