<div align="center">
<h3><img src="site/hotswap.svg" width="128" height="128" alt=""><br>hotswap</h3>
<p>Run Claude Code and Codex across several accounts, and never get stopped by a usage limit.</p>
<p>
  <a href="#install">Install</a> ·
  <a href="#commands">Commands</a> ·
  <a href="https://github.com/farhadzaidi/hotswap/issues">Report a bug</a>
</p>
<p>
  <a href="https://github.com/farhadzaidi/hotswap/releases/latest"><img src="https://img.shields.io/github/v/release/farhadzaidi/hotswap" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
</p>
</div>

Sign in to each of your accounts once. When the one you're on runs low or hits its limit, hotswap switches
to the account with the most room left, and the session that got cut off picks up where it stopped.

- **Keeps your logins** for Claude Code, the Claude desktop app, and Codex, so switching never asks you to sign in again.
- **Switches on its own** near or at a limit, or by hand with one command.
- **Shows usage at a glance**: each account's 5-hour and weekly windows, and when they reset.
- **Keeps your secrets safe**: saved logins are encrypted, with the key in your system's password store.
- **Runs everywhere**: macOS, Linux, and Windows, from one small program in the background.

## Install

**[Download hotswap](https://farhadzaidi.github.io/hotswap/)**: the page picks the right file for your computer. Every file is also on the [releases page](https://github.com/farhadzaidi/hotswap/releases/latest).

It runs on macOS, Linux with glibc 2.35 or later (Ubuntu 22.04 or newer), and Windows, and works with whichever of Claude Code, the Claude desktop app, and Codex you have.

1. `hotswap install` sets up the hooks and the background service, and saves the login each app is using now. The one-line install runs it for you; after Homebrew or a download, run it yourself.
2. `hotswap claude-code login` or `hotswap codex login` adds another account.
3. `hotswap list` shows them all. Auto-swap is on from here; `hotswap doctor` checks the setup if something seems off.

To update, run the one-line install again. Otherwise run `brew upgrade hotswap` or replace the file, then `hotswap install`, so the background service restarts with the new version.

## Commands

| Command | What it does |
| --- | --- |
| `hotswap list` | Show your accounts, their usage, and when they reset. |
| `hotswap claude-code use work` | Switch to the account named `work`. |
| `hotswap codex login` | Sign in to another account and save it. |
| `hotswap auto off` | Turn off auto-swap and switch only by hand. |
| `hotswap doctor` | Check the setup. |

A page explaining each command is coming to the website.

<details>
<summary><b>All commands</b> (<code>hotswap help</code>)</summary>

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
  uninstall [--purge]             Remove hotswap and everything it set up. --purge also deletes
                                  your saved accounts.
  doctor                          Check the setup.
  help                            Show the commands.
  --version                       Show hotswap's version.

Apps: claude-code, claude-desktop, codex. Without an app, a command acts on every app.
hotswap <app> alone lists that app.
```

</details>

## Uninstall

Run `hotswap uninstall`, or:

```sh
# macOS and Linux
/bin/bash -c "$(curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.sh)"
```

```powershell
# Windows, in PowerShell
irm https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.ps1 | iex
```

It removes hotswap and everything it set up, whichever way you installed it, and keeps your saved accounts; `hotswap uninstall --purge` deletes those too.

---

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Privacy](PRIVACY.md) · [License (MIT)](LICENSE)
