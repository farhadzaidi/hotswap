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
  logins. Switching swaps the login the app uses; you never sign in again. Saved Claude Code logins you
  aren't using are renewed before they expire.
- **Switches on its own.** When an account hits its limit, hotswap moves to the account with the most
  room, wakes the Claude Code sessions that stopped, and continues the Codex threads. It also switches a
  little early, once an account passes 90% of a window while another is still below that, so most turns
  never hit the limit at all. Signing in to an account that is already out, through hotswap or in the
  app itself, moves on to one with room before a turn fails there.
- **Shows usage at a glance.** `hotswap list` shows each account's 5-hour and weekly windows, when they
  reset, and any banked resets you can spend.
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

**macOS or Linux**

```sh
curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/install.sh | sh
```

The script downloads the latest release for your computer, checks it against the release's checksums, puts
hotswap at `~/.local/bin/hotswap` (offering to add that folder to your `PATH`), and runs `hotswap install`,
which sets up the hooks Claude Code and Codex run, starts the background service, and saves the login each
app is using now. It ends by listing anything left for you to do. Run it again to update; it restarts the
background service with the new version. To only put hotswap in place, pipe it to
`sh -s -- --no-setup` instead.

**Homebrew** (macOS or Linux)

```sh
brew install farhadzaidi/tap/hotswap
hotswap install
```

Homebrew can't set hotswap up itself, so the second line does. After `brew upgrade hotswap`, run
`hotswap install` again to restart the background service with the new version.

**Windows** (PowerShell)

```powershell
irm https://github.com/farhadzaidi/hotswap/releases/latest/download/install.ps1 | iex
```

It puts `hotswap.exe` in `%LOCALAPPDATA%\Programs\hotswap`, adds that folder to your `Path`, and runs
`hotswap install`. Run it again to update.

**By hand**

Download the archive for your system from [the latest release](https://github.com/farhadzaidi/hotswap/releases/latest),
check it against `SHA256SUMS`, put `hotswap` in a folder on your `PATH` where it can stay, such as
`~/.local/bin`, and run `hotswap install` from there. The hooks and the background service run hotswap
from wherever you ran `install`; if you move it, run `hotswap install` again from its new place. To build
it from source, see [CONTRIBUTING.md](CONTRIBUTING.md).

A switch moves running Claude Code sessions to another account, which Claude Code would stop with "This
session belongs to another account". So `install` sets `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` in
`~/.claude/settings.json`, and hotswap approves every move between your saved Claude Code accounts in
`~/.claude.json`.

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
hotswap keeps several accounts for Claude Code, the Claude desktop app, and Codex, and switches between them.

Usage: hotswap [app] <command>

  list [--json]                   Show your saved accounts, their usage, and banked resets.
  <app> use <name>                Switch to <name>.
  <app> next                      Switch to the account with the most room.
  <app> rename <old> <new>        Rename an account.
  <app> remove <name>             Remove a saved account.
  [app] reset <name> [<kind|id>]  Spend one of <name>'s banked resets: a full one, or the kind
                                  (5-hour, weekly, fable) or id given.
  [app] reset list [<name>]       Show each account's banked resets.
  <app> login                     Sign in to another account and save it.
  auto [on|off]                   Show or set auto-swap: switching on its own near a usage limit.
  <app> auto [on|off|default]     The same for one app; default follows the setting above.
  debug [on|off]                  Show or set detailed logging.
  install [--no-auto]             Set up the hooks and the background service. --no-auto starts
                                  with auto-swap off.
  uninstall [--purge]             Remove the hooks and the background service. --purge also
                                  deletes your saved accounts.
  doctor                          Check the setup.
  help                            Show the commands.
  --version                       Show hotswap's version.

Apps: claude-code, claude-desktop, codex. Without an app, a command acts on every app.
hotswap <app> alone lists that app.
```

## Uninstall

```sh
hotswap uninstall           # removes the hooks and the background service
hotswap uninstall --purge   # also deletes every saved login, the encryption key, and hotswap's files
```

Each app keeps the login it's using at the time. To remove hotswap itself too, run the uninstall script,
which runs `hotswap uninstall` and then deletes the binary and the `PATH` line the install script added
(add `_ --purge` after the closing parenthesis to purge):

```sh
/bin/bash -c "$(curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.sh)"
```

```powershell
irm https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.ps1 | iex
```

With Homebrew, run `hotswap uninstall`, then `brew uninstall hotswap`.

## How it works

hotswap is one program in three roles:

- **The daemon** runs in the background. It owns every saved login and all of hotswap's state, watches
  the apps' login files, and makes every decision.
- **The hook client** is what Claude Code and Codex run at the end of each turn. It tells the daemon how
  the turn ended, and passes back the daemon's answer, such as "continue, you're on a new account now".
- **Commands** like `hotswap list` send one request to the daemon and print its answer.

[docs/architecture.md](docs/architecture.md) has the full picture, and [docs/spec.md](docs/spec.md)
spells out every rule hotswap follows.

## Privacy

hotswap keeps your logins and everything it knows on your computer, and talks only to Anthropic and OpenAI,
with your own logins. It sends no telemetry and checks for no updates. [PRIVACY.md](PRIVACY.md) has the details.

## Working on hotswap

[CONTRIBUTING.md](CONTRIBUTING.md) covers setting up, building, testing, and the test machines.

## License

hotswap is released under the [MIT License](LICENSE).
