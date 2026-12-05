# hotswap

**Run Claude Code and Codex across several accounts, and never get stopped by a usage limit.**

You sign in to each of your accounts once. From then on, hotswap keeps an eye on usage, and when the
account you're on runs low or hits its limit, it switches to the account with the most room left. The
session that got cut off picks up where it stopped, without you doing anything.

You can also switch by hand at any time, with one command.

```sh
hotswap list                  # every account, and how much of its usage is left
hotswap claude-code use work  # switch Claude Code to the "work" account
hotswap codex next            # switch Codex to whichever account has the most room
```

## What it does

- **Keeps your logins.** Claude Code, the Claude desktop app, and Codex each get their own set of saved
  logins. Switching swaps the login the app uses; you never sign in again.
- **Switches on its own.** When an account hits its limit, hotswap moves to the account with the most
  room, wakes the Claude Code sessions that stopped, and continues the Codex threads. It also switches a
  little early, once an account passes 90% of a window while another is still below that, so most turns
  never hit the limit at all. Signing in to an account that is already out, through hotswap or in the
  app itself, moves on to one with room before a turn fails there.
- **Shows usage at a glance.** `hotswap list` shows each account's 5-hour and weekly windows, when they
  reset, and any banked resets you can spend.
- **Holds accounts in reserve.** Mark an account as a reserve and hotswap only reaches for it when every
  other account is out.
- **Keeps sessions reachable from the Claude app.** `hotswap remote` runs Claude Code sessions on an
  account set aside for it, with Remote Control on, so switches never cut them off and you can pick them
  up from the Claude app, on your phone or computer.
- **Keeps your secrets safe.** Saved logins are encrypted on disk, with the key in your system's password
  store (Keychain, Credential Manager, or the Secret Service).
- **Lets other apps in.** A local API lets a GUI or another tool show accounts, follow switches as they
  happen, and run its own sessions ([docs/api.md](docs/api.md)).

## Platforms

|                                       | macOS         | Linux                  | Windows            |
| ------------------------------------- | ------------- | ---------------------- | ------------------ |
| Claude Code: switching and auto-swap  | ✓             | ✓                      | ✓                  |
| Codex: switching and auto-swap        | CLI and app   | CLI                    | CLI                |
| Claude desktop app                    | ✓             | — (no official app)    | not yet            |
| Runs in the background with           | launchd       | systemd user service   | a logon task       |
| Encryption key kept in                | Keychain      | Secret Service ¹       | Credential Manager |

¹ Where no Secret Service is running, such as on a server, the key goes in a private folder instead, and
`hotswap doctor` warns you.

## Install

You need [Rust](https://rustup.rs); the right toolchain installs itself on the first build.

**macOS or Linux**

```sh
git clone https://github.com/farhadzaidi/hotswap.git
cd hotswap
tools/macos/signing-identity.sh   # macOS only, once: keeps Keychain approvals across rebuilds
tools/install.sh
```

`tools/install.sh` builds hotswap, puts it at `~/.local/bin/hotswap`, sets up the hooks Claude Code and
Codex run, starts the background service, and saves the login each app is using now. It ends by listing
anything left for you to do. Run it again after you pull changes.

**Windows**

Build `hotswap.exe`, copy it to `%LOCALAPPDATA%\Programs\hotswap\hotswap.exe`, and run
`hotswap install` from there.

**Check that it worked**

```sh
hotswap doctor
```

## Getting started

The account you're signed in to now is saved by `install`. Add the others one at a time:

```sh
hotswap claude-code login     # sign in to another Claude account and save it
hotswap codex login           # the same for Codex
hotswap list                  # see them all
```

Each account is named after its display name or email address. To call it something else, use
`hotswap <app> rename <old> <new>`.

That's all the setup there is. Auto-swap is on by default; `hotswap auto off` turns it off if you'd
rather only switch by hand.

If something doesn't behave as you expect, turn on detailed logging with `hotswap debug on` and look in
the log: `~/Library/Application Support/hotswap/hotswap.log` on macOS, `~/.local/share/hotswap/hotswap.log`
on Linux, and `%LOCALAPPDATA%\hotswap\hotswap.log` on Windows.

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

## Uninstall

```sh
hotswap uninstall           # removes the hooks and the background service
hotswap uninstall --purge   # also deletes every saved login, the encryption key, and hotswap's files
```

Each app keeps the login it's using at the time.

## How it works

hotswap is one program in three roles:

- **The daemon** runs in the background. It owns every saved login and all of hotswap's state, watches
  the apps' login files, and makes every decision.
- **The hook client** is what Claude Code and Codex run at the end of each turn. It tells the daemon how
  the turn ended, and passes back the daemon's answer, such as "continue, you're on a new account now".
- **Commands** like `hotswap list` send one request to the daemon and print its answer.

[docs/architecture.md](docs/architecture.md) has the full picture, and [docs/spec.md](docs/spec.md)
spells out every rule hotswap follows.

## Working on hotswap

[CONTRIBUTING.md](CONTRIBUTING.md) covers setting up, building, testing, and the test machines.
