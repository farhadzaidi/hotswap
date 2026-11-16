# hotswap

hotswap keeps several logins for Claude Code, the Claude desktop app, and Codex, and switches between
them. Sign in to each account once; after that a switch is one command. When a Claude Code or Codex
account nears or hits its usage limit, hotswap switches to the account with the most room, and the
sessions that stopped carry on.

One binary plays three roles: the command you run, a small daemon that owns all state, and the hook client
that Claude Code and Codex run at each turn end.

## Operating systems

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Claude Code: switching and auto-swap | yes | yes | yes |
| Codex: switching and auto-swap | CLI and app | CLI | CLI |
| Claude desktop app | yes | no | not yet |
| Background service | launchd agent | systemd user service | logon task |
| Vault key | Keychain | Secret Service, else a private folder | Credential Manager |

## Install

On macOS, create the local signing identity once, so a Keychain "Always Allow" survives rebuilds:

```sh
tools/macos/signing-identity.sh
```

Then, on macOS or Linux:

```sh
tools/install.sh
```

It builds a release binary, signs it on macOS, copies it to `~/.local/bin/hotswap`, and runs
`hotswap install`. That writes the hooks, starts the background service, saves each app's active login,
and prints the one-time steps left. Run it again after each change; it restarts the daemon.

On Windows, build `hotswap.exe`, copy it to `%LOCALAPPDATA%\Programs\hotswap\hotswap.exe`, and run
`hotswap install` there.

`hotswap uninstall` removes the hooks and the service. `--purge` also deletes the saved logins, the vault
key, and hotswap's files. The apps keep the logins they use now.

## Commands

`hotswap help` prints:

```
hotswap keeps several logins for Claude Code, the Claude desktop app, and Codex, and switches between them.

Usage: hotswap [app] <command>

  list [--json]                   Saved accounts, usage, and banked resets. --json adds full emails,
                                  login expiry, and the plan.
  <app> use <name>                Switch to <name>.
  <app> next                      Switch to the account with the most room.
  <app> reserve <name> [on|off]   Mark or unmark a reserve account.
  <app> rename <old> <new>        Rename an account.
  <app> remove <name>             Forget a saved login.
  [app] reset <name> [<kind|id>]  Spend a full banked reset on <name>, or the kind (fable, 5-hour,
                                  weekly) or the reset named. claude-code and codex only.
  [app] reset list [<name>]       Each account's banked resets by kind, with its plan.
  <app> login                     Sign in to another account and save it.
  auto [on|off]                   Show or set the auto-swap default.
  <app> auto [on|off|default]     Show or set one app's auto-swap setting.
  debug [on|off]                  Show or set detailed logging.
  install [--no-auto] [--no-service]
                                  Set up the hooks and the background service.
  uninstall [--purge]             Remove the hooks and the service. --purge also deletes saved logins.
  doctor                          Check the setup.
  help                            Show the commands.

Claude Code through the remote account, reachable from the Claude app (no app):

  remote                          Whether remote runs, and the remote and local sessions.
  remote <session>|all            Make sessions remote.
  remote new <folder> [--title <title>]
                                  Start a new remote session in a folder.
  remote off [<session>]          Make sessions local; with no session, every one, and stop the
                                  orchestrator.
  remote attach <session>         Show a background session in this terminal.
  remote setup [<name>] [--folder <dir>] [--mode <mode>] [--title <title>]
                                  Set remote up on a saved account, or change the orchestrator.
  remote remove                   Undo setup.
  init zsh|bash|fish|pwsh         Print the shell hook that shows a moved session in its terminal.

Apps: claude-code, claude-desktop, codex. Without an app, a command acts on every app, and so does all.
hotswap <app> alone lists that app.
```

Other programs reach the daemon through the same API the commands use; [docs/api.md](docs/api.md) is its
reference, and `hotswap api endpoint` says where the daemon listens.

## Checks

| Where | Command | What it runs |
| --- | --- | --- |
| macOS | `tools/check.sh` | formatting, clippy, every test |
| Linux | `tools/linux/check.sh` | the same, in a Debian container |
| Windows | `tools/windows/start.sh`, then `tools/windows/check.sh` | clippy for Windows, then the tests in the Windows VM |

`tools/contract/check.sh` is an opt-in check of the real Claude Code and Codex against fake servers.

## Sandbox

The sandbox runs the real binary and daemon in a throwaway home, with fake Anthropic and OpenAI servers
and stand-ins for the apps. It never touches your logins, apps, or service manager.

```sh
cargo build -p hotswap -p hotswap-sandbox
target/debug/sandbox up                       # a sandbox in /tmp/hs-XXXXXX
target/debug/sandbox account add anthropic work
target/debug/sandbox signin claude-code work
target/debug/sandbox list
target/debug/sandbox shell                    # your shell, inside it
target/debug/sandbox exec node docs/examples/node/hotswap.mjs hotswap subscribe   # a host, inside it
target/debug/sandbox run crates/sandbox/scenarios/limit-switch.scenario
target/debug/sandbox down --rm
```

`sandbox help` lists every command.

## Docs

- [docs/architecture.md](docs/architecture.md): how hotswap is built, and its measured performance.
- [docs/development.md](docs/development.md): the toolchain, the check scripts, the test machines, signing.
- [docs/testing.md](docs/testing.md): the test layers and their safety rules.
- [docs/spec.md](docs/spec.md): what hotswap does, rule by rule.
- [docs/api.md](docs/api.md): the daemon's API, for programs that show accounts, follow events, or run
  their own sessions.
- [docs/examples/node/hotswap.mjs](docs/examples/node/hotswap.mjs): a complete API client in plain
  JavaScript, with no dependencies.
