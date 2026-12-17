# hotswap: testing

How hotswap is tested, layer by layer, and the rules every test follows. [CONTRIBUTING.md](../CONTRIBUTING.md)
says how to run the checks.

## Safety rules

No test, sandbox, or test-machine run touches the real machine:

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
  `install` without it. launchd and systemd know one service per user, not per home.
- **Cleanup:** a test stops what it started and removes its folders, however it ends.

## Layers

| Layer | Where | What it runs |
| --- | --- | --- |
| API contract tests | `crates/protocol` | Every message kind through the framing and back, tolerance of unknown fields and values, times in UTC, oversize and cut-short frames, the checked-in `api/schema.json`, and every example in [api.md](api.md). |
| Core unit tests | `crates/core` | Every rule as a pure function: account choice (with property tests), the limit decision, waits, notes, messages, banked resets, the list's layout and the guard that it draws every snapshot field (`LIST-15`), settings. |
| Engine and adapter unit tests | `crates/engine`, `crates/adapters` | State saving and migration, the API boundary's error codes and snapshot values, the vault, the apps' files, the service files and commands, and the HTTP adapters against local `tiny_http` servers. |
| Scenario tests | `crates/sandbox/tests/scenarios/` | The real engine with a fake of every port and a fake clock, driven through the API's requests as any client sends them. One scenario per rule; a six-hour wait runs instantly. `stopping.rs` runs the loop itself and stops it from outside while a login read never returns (`World::stall_login_reads`). |
| Binary end-to-end tests | `crates/hotswap/tests/` | The real `hotswap` binary and daemon in a throwaway machine (`tests/support`): commands, hooks, install and uninstall, the desktop app, and the API on the daemon's socket (the handshake, unknown and malformed requests, `list --json`, `api endpoint`, a host's turn end with its progress and verdict). `stopping.rs` starts the daemon as an application would (below). On Windows, `windows.rs` covers the daemon on a named pipe of its own, `api endpoint`, commands and the hook client reaching it, a switch, `install`'s hooks, and a stop by `daemon.shutdown` with a subscriber and a hold. The tests in `tests/shared` are written once and run on both, on the endpoint `api endpoint` names: a host's hold, whose connection stays open with nothing more on it until the daemon stops, and the log noting when each hold ends. |
| Live sandbox | `crates/sandbox/src/live` | The real binary and daemon in a throwaway home, with fake servers and stand-ins for `claude`, `codex`, and the apps. |
| Scenario scripts | `crates/sandbox/scenarios/` | Short scripts the sandbox runs end to end. `crates/sandbox/tests/live/scenario_files.rs` runs every one, so none rots. |
| Node client | `crates/sandbox/tests/live/node_client.rs` | The example host client, `docs/examples/node/hotswap.mjs`, run by Node in a live sandbox: it lists accounts, follows a switch as events, holds a session, gets a session's verdict, and reports a refusal's code. It passes with a note when `node` isn't on `PATH`. |
| Linux container | `tools/linux/` | Every test above on Debian, with no D-Bus session, so the vault key uses the folder store. |
| Windows test machine | `tools/windows/` | The workspace's tests, cross-built on macOS or Linux, run as a standard user on a Windows 11 test machine (ARM64 or x64). |
| Contract check | `tools/contract/` | The real Claude Code and Codex against fake servers, opt-in (see below). |
| Test machines | `tools/lib/machine.sh`, `tools/windows/console.sh` | macOS, Ubuntu desktop, and Windows test machines, and the Windows machine's console session, for checks by hand and by script (see below). |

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

Test machines (`TEST-10`) run hotswap away from your machine: a VM or a spare computer for each OS, reached
over SSH with a key, with nobody at the screen. [CONTRIBUTING.md](../CONTRIBUTING.md) lists the settings that
name one and what each needs.

- **macOS:** a user logged on to the desktop.
- **Ubuntu:** GNOME on Wayland, with the user logged on at boot, and the user's service manager.
- **Windows:** a standard user logged on to the console at boot. `tools/windows/console.sh` runs a command
  in that console session, where Credential Manager and the logon task work.

## The contract check

hotswap relies on behavior of Claude Code and Codex that no one publishes (spec: "Assumptions about other
tools"). `tools/contract/check.sh` checks it against the real programs:

```sh
tools/contract/check.sh                                         # the latest versions
CLAUDE_CODE_VERSION=2.1.319 CODEX_VERSION=0.167.0 CLAUDE_AGENT_SDK_VERSION=0.3.319 tools/contract/check.sh
```

It builds an image with Claude Code, Codex, and the Claude Agent SDK from npm, then runs the check in a
container with no network. Inside, invented logins point every program at fake servers
(`fake-anthropic.js`, `fake-chatgpt.js`), and a recording hook (`record-hook.sh`) keeps each hook's input.
It prints the versions, then one line per assumption, and exits 1 when any fails. It takes a few minutes
and is not part of `tools/check.sh`. It needs Docker.

Each way hotswap meets the two programs gets its own run:

- **Claude Code, headless and interactive.** `claude -p`, and an interactive session in a pseudo-terminal
  (`interactive.py`): the hooks' input and `CLAUDE_CODE_ENTRYPOINT`, a `Stop` hook's exit code 2, the
  `StopFailure` a usage limit runs, and the usage-limit note in the transcript.
- **The Claude Agent SDK.** `sdk-session.mjs` runs a session as a program built on the SDK does, with the
  SDK's defaults, which load the user's settings and so hotswap's hooks. Both input modes use
  `sdk-ts`. For streaming input the check requires one wake request and a second successful result
  in the same session after both `Stop` and a usage-limit `StopFailure`. In the latter case, the fake
  lifts the limit before the hook returns. A separate check verifies the single-prompt limitation.
  The hook exits 2 after two seconds, the query yields one successful result and no wake reaches
  the backend. A change in either direction fails the check. An immediate hook races input closing.
- **`codex exec`.** The turn reaches the fake backend, and a turn at a limit writes a limit marker.
- **Codex's app server.** `app-server.py` speaks the JSON-RPC protocol apps embed `codex app-server` with
  (`initialize`, `thread/start`, `turn/start`) over standard input and output. `codex app-server
  generate-ts` writes the protocol's types, for when it changes. A turn at a limit writes a limit marker,
  and a turn the fake refuses because the workspace is out of credits writes one with
  `workspace_member_credits_depleted`.

For both Codex paths, the rollout must be `sessions/<year>/<month>/<day>/rollout-<time>-<thread
id>.jsonl`, where the thread ID may be followed by `_` and anything, and the thread ID must be the first
entry's `session_meta` `payload.id`; for the app server, also the ID `thread/start` gave.

How the fakes reach each program:

- **Claude Code** sends its OAuth login to `ANTHROPIC_BASE_URL`. A `429` with
  `anthropic-ratelimit-unified-status: rejected` and the five-hour headers ends the turn with a
  `StopFailure` of `rate_limit`. A normal answer whose `anthropic-ratelimit-unified-grace-5h-utilization`
  is above 0 starts a grace window, and the next request in the turn adds the usage-limit note. The note
  is behind a server-side flag, `tengu_lantern_wick_mode`; the check sets it in Claude Code's cached
  flags in `~/.claude.json`. The Agent SDK runs the Claude Code it bundles, which reads the same files.
- **Codex** with a ChatGPT login uses `chatgpt_base_url` for its account calls. Its built-in provider
  first asks the backend which workspace server to use, which the fake doesn't answer, so the check
  configures a provider of its own with `requires_openai_auth = true` and the fake's URL. A `429` with
  `usage_limit_reached` ends the turn at the limit, and the limit the marker names comes from
  `x-codex-rate-limit-reached-type`: `rate_limit_reached`, or `workspace_member_credits_depleted` when the
  fake's mode is `credits`. `codex exec` and the app server read the same `config.toml`.

The real transcripts these runs write are the source of the fixtures in `crates/core/src/session/fixtures/`:
a Claude Code note with its `usageLimitNote` tag, and the end of a Codex rollout at a limit. The daily run
ends at the limit, so the next turn after it (`codex-rollout-next-turn.jsonl`) is written by hand in the
same shape, with the `task_started` entry from Codex's event protocol.

### Sharing a home across versions

Use `--mixed` to run just the shared-home checks. Set one or both `OTHER_` versions to select the
programs to check. The first install uses the usual version variables, defaulting to `latest`.

```sh
OTHER_CODEX_VERSION=0.167.0 tools/contract/check.sh --mixed
CLAUDE_CODE_VERSION=2.1.348 CODEX_VERSION=0.178.0 \
  OTHER_CLAUDE_CODE_VERSION=2.1.322 OTHER_CODEX_VERSION=0.167.0 tools/contract/check.sh --mixed
```

The image holds two installations at separate paths. For each program, `mixed.py` starts in a clean
temporary home, runs one version and then the other against the files it left behind, and repeats in
the opposite order in another clean home. The report gives both installed versions and the direction.
The check fails if the versions resolve to the same release or either direction fails.

- **Claude Code** runs a headless turn, then resumes by session ID with the other binary. Both Stop
  hooks must name the same transcript and session. The fake must receive the original OAuth login
  and, on resume, the first and second prompts together.
- **Codex** reads the Stop hook's hash with `hooks/list` and saves its approval with
  `config/value/write`. The first app server completes a turn and hits a usage limit on the next.
  The other server must report the saved thread as idle or unloaded and identify the failure
  by reading just the latest turn before resuming.
  The check runs separately for a rate limit and an exhausted workspace credit balance.
  The other server resumes by thread ID, with both prior turns, and completes one more turn. The
  check compares the server's turn IDs with the rollout's `task_started` entries, the limit marker
  and both successful Stop hook inputs. The original creator stays in `session_meta`. Only the
  writer approves the hook. Both servers must use the same ChatGPT login at the fake backend.
  After the successful resume, the reader must reject missing and unrecognized rollouts without
  creating or rewriting them.

`fixtures.sh` seeds the invented OAuth logins for both modes. The mixed check also exercises
`codex login --with-api-key` and the other version's `codex login status` in a separate folder with
an invented key. It covers Linux file storage. Browser sign-in, OS password stores, desktop packaging
and the Agent SDK are outside this mode.

### The daily run

`.github/workflows/contract.yml` runs the check every day, and on demand from the Actions tab, against the
latest versions, so a change in Claude Code, Codex, or the SDK shows up without pinning one. The job
summary shows the versions and the whole output. The job that runs the check can only read the
repository; a second job, which can only write issues, reports:

- When a check fails, it opens an issue labelled `contract-drift` (making the label if it's missing) with
  the versions and the failing checks' lines, or, when an issue with that label is open, comments on it
  instead. When the check couldn't run at all, such as when npm was down, the issue has the end of the
  output.
- When the check passes again, it comments on the open issue and closes it.

A failure means a program changed what hotswap relies on, or that the check's fakes need to follow it.
Re-run it by hand with the versions in the issue, and with the last good ones, to see which.

The daily run leaves Codex's Stop hook unapproved. Only `--mixed` checks its input, that Codex
runs no Stop hook at a limit and the `task_started` entry on the next turn.

Not covered yet:

- `codex queue --resume` against a running Codex daemon (the check confirms only the flags), and Codex's
  managed daemon (`app-server --listen unix:// --managed-daemon`), which the check doesn't start.
- Rollouts named with a suffix after the thread ID: the check accepts one, but with the app server over
  standard input and output it has only seen rollouts without one.
- Claude Code finding the session that started a headless one (`CLAUDE_CODE_SESSION_ID` in the headless
  process's starting environment), and an Agent SDK session started from inside a Claude Code session.
- The Agent SDK for Python, which sets its own `CLAUDE_CODE_ENTRYPOINT`.
- How often running Claude Code sessions re-read the login.
- The real services' endpoints, which the check never calls.
