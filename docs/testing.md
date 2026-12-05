# hotswap: testing

How hotswap is tested, layer by layer, and the rules every test follows. [CONTRIBUTING.md](../CONTRIBUTING.md)
says how to run the checks.

## Safety rules

No test, sandbox, or VM run touches the real machine:

- **Logins:** never the Keychain or Credential Manager items, `~/.claude/.credentials.json`,
  `~/.claude.json`, `~/.claude/settings.json`, anything under `$CODEX_HOME`, or the desktop app's files.
- **Homes:** every test that runs hotswap builds its own `Env`, or a throwaway `HOME`, `HOTSWAP_HOME`, and
  `CODEX_HOME`.
- **Password store:** tests use the folder store (`file_stores`), never the OS password store.
- **Services:** every call goes to a fake server on `127.0.0.1` (`endpoints`). Nothing calls Anthropic or
  OpenAI.
- **Apps and terminals:** app paths point at stand-ins whose names are no real app's, and fake sessions
  run without a terminal.
- **Service manager:** tests pass `install --no-service`, and the sandbox refuses `uninstall` and any
  `install` without it. launchd and systemd know one service per user, not per home. Remote has no
  service of its own.
- **Remote:** the `claude` stand-in plays the remote config's sign-in, background sessions with their
  job records and background process, `claude stop`, `rm`, `agents`, and `attach`, inside the sandbox
  only, with its files under the sandbox's folders (`TEST-12`). Scenario tests fake the remote config,
  Claude Code's files, its background process, and `claude` instead.
- **Shell hook:** a test runs the hook `hotswap init` prints in a real zsh and bash, in a pseudo-terminal
  from `script`, with a recorder in place of `hotswap` (`TEST-13`).
- **Cleanup:** a test stops what it started and removes its folders, however it ends.

## Layers

| Layer | Where | What it runs |
| --- | --- | --- |
| API contract tests | `crates/protocol` | Every message kind through the framing and back, tolerance of unknown fields and values, times in UTC, oversize and cut-short frames, the checked-in `api/schema.json`, and every example in [api.md](api.md). |
| Core unit tests | `crates/core` | Every rule as a pure function: account choice (with property tests), the limit decision, waits, notes, messages, banked resets, the list's layout and the guard that it draws every snapshot field (`LIST-15`), settings. |
| Engine and adapter unit tests | `crates/engine`, `crates/adapters` | State saving and migration, the API boundary's error codes and snapshot values, the vault, the apps' files, the service files and commands, and the HTTP adapters against local `tiny_http` servers. |
| Scenario tests | `crates/sandbox/tests/scenarios/` | The real engine with a fake of every port and a fake clock, driven through the API's requests as any client sends them. One scenario per rule; a six-hour wait runs instantly. `stopping.rs` runs the loop itself and stops it from outside while a login read never returns (`World::stall_login_reads`). |
| Binary end-to-end tests | `crates/hotswap/tests/` | The real `hotswap` binary and daemon in a throwaway machine (`tests/support`): commands, hooks, install and uninstall, the desktop app, and the API on the daemon's socket (the handshake, unknown and malformed requests, `list --json`, `api endpoint`, a host's turn end with its progress and verdict). `stopping.rs` starts the daemon as an application would (below). On Windows, `windows.rs` covers the daemon on a named pipe of its own, `api endpoint`, commands and the hook client reaching it, a switch, `install`'s hooks, and a stop by `daemon.shutdown` with a subscriber and a hold. The tests in `tests/shared` are written once and run on both, on the endpoint `api endpoint` names: a host's hold, whose connection stays open with nothing more on it until the daemon stops, and the log noting when each hold ends. |
| Live sandbox | `crates/sandbox/src/live` | The real binary and daemon in a throwaway home, with fake servers and stand-ins for `claude`, `codex`, and the apps. `crates/sandbox/tests/live/remote.rs` runs `hotswap remote` end to end in one. |
| Scenario scripts | `crates/sandbox/scenarios/` | Short scripts the sandbox runs end to end. `crates/sandbox/tests/live/scenario_files.rs` runs every one, so none rots. |
| Node client | `crates/sandbox/tests/live/node_client.rs` | The example host client, `docs/examples/node/hotswap.mjs`, run by Node in a live sandbox: it lists accounts, follows a switch as events, holds a session, gets a session's verdict, and reports a refusal's code. It passes with a note when `node` isn't on `PATH`. |
| Linux container | `tools/linux/` | Every test above on Debian, with no D-Bus session, so the vault key uses the folder store. |
| Windows VM | `tools/windows/` | The workspace's tests, cross-built on macOS or Linux, run as a standard user in a Windows 11 VM of the host's architecture (ARM64 or x64). |
| Contract check | `tools/contract/` | The real Claude Code and Codex against fake servers, opt-in (see below). |
| Test VMs | `tools/macos/vm/`, `tools/linux/vm/`, `tools/windows/console.sh` | The macOS and Ubuntu desktop VMs, and the Windows VM's console session, for checks by hand and by script (see below). |

The scenario tests' fakes (`crates/sandbox/src/fakes.rs`) share one scripted world (`world.rs`). The fake
servers (`services.rs`) keep accounts of their own: in memory for the binary's end-to-end tests, and in a
file for the live sandbox. Either way, an account's tokens, IDs, and email all derive from its handle. The
settings that keep a throwaway home off the real machine are written in one place (`guards.rs`), for the
live sandbox and the end-to-end tests alike.

**Stopping a daemon an application started** (`crates/hotswap/tests/stopping.rs`). The daemon runs
detached, as an application starts one: its own process group, no terminal, output going nowhere, either
as the test's child or re-parented after the process that started it exits. Clients connect over the
socket, and the test sends SIGTERM or SIGINT, then checks that the process exits within
`core::stop::LIMIT`, that a subscriber's last message is `daemon_stopping`, the log lines, that the socket
is gone and the lock is free, and that the next start is clean. One case makes Claude Code's login a FIFO
with no writer, so the request reading it never returns, as a password-store read does while a prompt
nobody sees waits; another holds a session, opens a sign-in, and leaves a subscriber that never reads.
SIGHUP must leave the daemon serving. Windows has no signals for a detached daemon, so its test covers
`daemon.shutdown`; the forced exit past the limit is covered by unit tests of the stop watch
(`daemon/signals.rs`) with recorded signals and a recorded exit.

The OS integrations that need a real login session are not run by any test: the Keychain, launchd,
and quitting and opening the macOS apps. Their command lines, scripts,
and files have unit tests, and a real install (`tools/install.sh`) exercises them.

## The live sandbox

`sandbox up` starts one in `/tmp/hs-XXXXXX`: a fake `HOME`, `HOTSWAP_HOME`, and `CODEX_HOME`; fake
Anthropic and OpenAI servers on one local port; stand-in `claude` and `codex` commands; a stand-in Codex
daemon; `install --no-service`; and the daemon, started directly. Commands then drive it:

```sh
sandbox account add anthropic work        # a fake account
sandbox signin claude-code work           # the app signs in to it by itself
sandbox usage work 5h=100 --reset 60      # it is out for an hour
sandbox session fail s1                   # a Claude Code turn fails at the limit
sandbox list
sandbox exec node docs/examples/node/hotswap.mjs hotswap list   # any program, inside the sandbox
sandbox log
sandbox down --rm
```

A scenario script is the same commands, one per line, plus `expect` lines on the exit code, the wake
message, the log, the list, and the `codex` calls. An `expect` waits up to 30 seconds for its text and
passes as soon as it shows up, so scripts need no sleeps. `sandbox run <file>` runs one in a fresh sandbox
and removes it afterwards.

The live sandbox runs on macOS and Linux. Its stand-ins are symbolic links to the sandbox binary, which acts
as the program it is run as, and its Codex daemon listens on a Unix socket.

## Test machines

The test VMs (`TEST-10`) run hotswap away from your machine; [CONTRIBUTING.md](../CONTRIBUTING.md) says how to
build and start each one, and what each host needs installed. Scripts on the host start and stop each VM,
run a command in it, copy files in and out, and save its screen, with nobody at the screen.

| Host | VMs it runs |
| --- | --- |
| macOS on Apple Silicon | Windows 11 ARM64 and Ubuntu arm64 (QEMU with the Hypervisor framework), macOS (Tart) |
| Linux on x86-64 | Windows 11 x64 and Ubuntu amd64 (QEMU with KVM) |

- **macOS VM:** the `admin` user, logged on to the desktop at boot.
- **Ubuntu VM:** GNOME 50 on Wayland, with `hotswap` logged on at boot, and the user's service manager.
- **Windows VM:** `hotswap`, a standard user logged on to the console at boot. `tools/windows/console.sh`
  runs a command in that console session, where Credential Manager and the logon task work.

## The contract check

hotswap relies on behavior of Claude Code and Codex that no one publishes (spec: "Assumptions about other
tools"). `tools/contract/check.sh` checks it against the real programs:

```sh
tools/contract/check.sh                                         # the latest versions
CLAUDE_CODE_VERSION=2.1.319 CODEX_VERSION=0.167.0 tools/contract/check.sh
```

It builds an image with Claude Code and Codex from npm, then runs the check in a container with no network.
Inside, invented logins point both programs at fake servers (`fake-anthropic.js`, `fake-chatgpt.js`), and
a recording hook (`record-hook.sh`) keeps each hook's input. It prints one line per assumption and exits 1
when any fails. It takes about two minutes and is not part of `tools/check.sh`.

How the fakes reach each program:

- **Claude Code** sends its OAuth login to `ANTHROPIC_BASE_URL`. A `429` with
  `anthropic-ratelimit-unified-status: rejected` and the five-hour headers ends the turn with a
  `StopFailure` of `rate_limit`. A normal answer whose `anthropic-ratelimit-unified-grace-5h-utilization`
  is above 0 starts a grace window, and the next request in the turn adds the usage-limit note. The note
  is behind a server-side flag, `tengu_lantern_wick_mode`; the check sets it in Claude Code's cached
  flags in `~/.claude.json`.
- **Codex** with a ChatGPT login uses `chatgpt_base_url` for its account calls. Its built-in provider
  first asks the backend which workspace server to use, which the fake doesn't answer, so the check
  configures a provider of its own with `requires_openai_auth = true` and the fake's URL. A `429` with
  `usage_limit_reached` and `x-codex-rate-limit-reached-type` ends the turn at the limit.

The real transcripts these runs write are the source of the fixtures in `crates/core/src/session/fixtures/`:
a Claude Code note with its `usageLimitNote` tag, and the end of a Codex rollout at a limit. The check's run
ends at the limit, so the next turn after it (`codex-rollout-next-turn.jsonl`) is written by hand in the
same shape, with the `task_started` entry from Codex's event protocol.

Not covered yet: the Codex `Stop` hook's input, and that Codex runs no hook for a turn that fails at a
limit, because Codex runs a hook only after it is approved with a hash of its command;
`codex queue --resume` against a running Codex daemon (the check confirms only the flags); how often
running Claude Code sessions re-read the login; and the Remote Control dialogs, since the fake servers
don't serve Remote Control.
