# Working in hotswap

Read [README.md](README.md), then [docs/spec.md](docs/spec.md) and
[docs/architecture.md](docs/architecture.md). [docs/development.md](docs/development.md) covers the
toolchain, the check scripts, the Windows VM, and signing; [docs/testing.md](docs/testing.md) covers the
test layers, the sandbox, and the contract check.

## Safety

- Never touch the owner's real logins:
  - the Keychain or Credential Manager items;
  - `~/.claude/.credentials.json`, `~/.claude.json`, and `~/.claude/settings.json`;
  - anything under `$CODEX_HOME` (default `~/.codex`);
  - the Claude desktop app's files.
- Never run `hotswap` (any command, the daemon, or `install`), `tools/install.sh`, or the sandbox
  against the owner's real home folder. Use the sandbox's throwaway home, or the test VMs.
- Never quit, open, or restart the owner's apps.
- Never type into the owner's terminals.
- Never change the owner's service manager: launchd, systemd, or scheduled tasks.
- Never call the real Anthropic or OpenAI endpoints from tests or the sandbox.
- The remote is `origin`. Don't add or change remotes. Push only when the owner asks, and never
  force-push or rewrite history.
- Commit only when the owner asks.

## Architecture

- `crates/core` does no I/O, reads no clock, and has no async code. Every decision lives there.
- The engine owns all runtime state and is the only writer of hotswap's files. It reaches the outside
  world only through the ports it defines.
- Adapters implement the ports. They translate and make no decisions.
- The sandbox implements the same ports with fakes. Shipped code has no test-only branches.
- Commands and the hook client stay small and synchronous. Only the daemon runs an async runtime.

## Code

- No `unwrap` or `expect` outside tests. Errors are typed with `thiserror`, and user-facing errors
  carry their message.
- Secrets use the secret type. Never log or print them, and never put them in errors or process
  arguments.
- Comments say why, in a line or two. No change narration, no spec IDs, no ticket references, and no
  tool or assistant names.
- Test names say what they check in plain words.
- New dependencies need the owner's approval. The approved list is in `docs/architecture.md`.
- This is a standalone project. Don't reference other projects' code, names, or history in code,
  docs, or commit messages.

## Before you finish a change

- `tools/check.sh` passes.
- Anything that takes more than about ten seconds (builds, test runs, the sandbox, VMs) runs in the
  background, with its output in a file.
- When the owner asks for commits: one commit per logical change, with a message that says what
  changed and why. Never rewrite history.
