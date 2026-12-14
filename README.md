<div align="center">
<h3><img src="site/hotswap.svg" width="128" height="128" alt=""><br>hotswap</h3>
<p>Run Claude Code and Codex across several accounts, and never get stopped by a usage limit.</p>
<p>
  <a href="#install">Install</a> ·
  <a href="#commands">Commands</a> ·
  <a href="docs/spec.md">How it works</a> ·
  <a href="https://github.com/farhadzaidi/hotswap/issues">Report a bug</a>
</p>
<p>
  <a href="https://github.com/farhadzaidi/hotswap/releases/latest"><img src="https://img.shields.io/github/v/release/farhadzaidi/hotswap" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
</p>
</div>

```text
$ hotswap list

CLAUDE   ● code  ○ desktop

  code: switched to home 12s ago · sessions catch up within 65s

  ●○ home (code/desktop)  READY             5h  ██░░░░░░░░░░   18%  resets 6 PM
     home@example.com                       wk  ████░░░░░░░░   40%  resets Thu 9 AM


     work (code)          OUT               5h  ████████████  100%  back 3:40 PM
     work@example.com                       wk  ███████░░░░░   61%  resets Wed 2 AM

CODEX

  ●  side                 READY             wk  ███░░░░░░░░░   27%  resets Fri 11 AM
     side@example.com
```

You sign in to each of your accounts once. When the one you're on runs low or hits its limit, hotswap
switches to the account with the most room left, and the session that got cut off picks up where it
stopped.

- **Keeps your logins.** Claude Code, the Claude desktop app, and Codex each keep their own saved logins, so switching never asks you to sign in again.
- **Switches on its own.** Near or at a limit, it moves to the account with the most room, wakes the Claude Code sessions that stopped, and continues the Codex threads.
- **Switches by hand** with one command, such as `hotswap claude-code use work`.
- **Shows usage at a glance.** `hotswap list` shows each account's 5-hour and weekly windows, when they reset, and the banked resets you can spend.
- **Keeps your secrets safe.** Saved logins are encrypted, with the key in your system's password store.
- **Lets other apps in.** A local [API](docs/api.md) lets a GUI or another tool show accounts, follow switches, and run its own sessions.
- **Everywhere.** macOS, Linux, and Windows, from one small program that runs in the background.

## Install

**[Download hotswap](https://farhadzaidi.github.io/hotswap/)**. The page picks the right file for your computer, and has the commands to install with Homebrew or in one line from a terminal. Every file is also on the [releases page](https://github.com/farhadzaidi/hotswap/releases/latest).

hotswap runs on macOS, on Linux with glibc 2.35 or later (Ubuntu 22.04 or newer), and on Windows, with Apple silicon, Intel, x64, or Arm64 processors. It works with whichever of Claude Code, the Claude desktop app, and Codex you have.

Once it's installed:

- `hotswap install` sets up the hooks Claude Code and Codex run, starts the background service, and saves the login each app is using now. The one-line install runs it for you; after Homebrew or a download, run it yourself.
- Add your other accounts, signing in to each once: `hotswap claude-code login`, or `hotswap codex login`.
- `hotswap list` shows them all. Auto-swap is on from here; `hotswap auto off` leaves switching to you.
- If something seems off, `hotswap doctor` checks the setup and says what to fix.

To update, run the one-line install again. With Homebrew, run `brew upgrade hotswap`, then `hotswap install` so the background service restarts with the new version. After a download, replace the old file and run `hotswap install` again.

### Notes for your system

<details>
<summary><b>macOS</b></summary>

- **Installing a download.** Unpack the `.tar.gz`, put `hotswap` in a folder on your `PATH` where it can stay, such as `~/.local/bin`, and run `hotswap install` from there. The hooks and the background service run hotswap from that place; if you move it, run `hotswap install` again.
- **Keychain.** The encryption key and Claude Code's login live in the Keychain. The first time hotswap reads the Claude desktop app's login, macOS asks; choose **Always Allow**.
- **Apps.** Claude Code, the Claude desktop app, and Codex, both the CLI and the app.
- **Background service.** A launchd agent. Its log is `~/Library/Application Support/hotswap/hotswap.log`; `hotswap debug on` makes it detailed.
- [Where hotswap keeps its files](docs/spec.md#platforms-plat)

</details>

<details>
<summary><b>Linux</b></summary>

- **Installing a download.** Get the `x86_64` or `aarch64` archive for your processor, unpack it, put `hotswap` in a folder on your `PATH` where it can stay, such as `~/.local/bin`, and run `hotswap install` from there. If you move it, run `hotswap install` again.
- **Password store.** The encryption key goes in the Secret Service, such as GNOME Keyring. Where none is running, such as on a server, it goes in a private folder instead, and `hotswap doctor` warns you.
- **Apps.** Claude Code and the Codex CLI. There's no official Claude desktop app for Linux.
- **Background service.** A systemd user service. Its log is `~/.local/share/hotswap/hotswap.log`; `hotswap debug on` makes it detailed.
- [Where hotswap keeps its files](docs/spec.md#platforms-plat)

</details>

<details>
<summary><b>Windows</b></summary>

- **Installing a download.** Get the `x64` or `arm64` `.zip` for your PC, unzip it, put `hotswap.exe` in a folder on your `Path` where it can stay, and run `hotswap install` from there. The one-line install uses `%LOCALAPPDATA%\Programs\hotswap`.
- **Password store.** The encryption key goes in Credential Manager.
- **Apps.** Claude Code and the Codex CLI. The Claude desktop app isn't supported on Windows yet.
- **Background service.** A task that runs when you log on. Its log is `%LOCALAPPDATA%\hotswap\hotswap.log`; `hotswap debug on` makes it detailed.
- [Where hotswap keeps its files](docs/spec.md#platforms-plat)

</details>

<details>
<summary><b>Every system</b></summary>

- **Claude Code's account check.** A switch moves running Claude Code sessions to another of your accounts, which Claude Code would otherwise stop with "This session belongs to another account". So `hotswap install` sets `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` in `~/.claude/settings.json`, and hotswap approves each move between your saved accounts in `~/.claude.json`.
- **Building it yourself.** [CONTRIBUTING.md](CONTRIBUTING.md) has the steps.

</details>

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

The uninstall script runs `hotswap uninstall`, which removes the hooks and the background service, then deletes hotswap and the `PATH` line the one-line install added:

```sh
# macOS and Linux
/bin/bash -c "$(curl -fsSL https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.sh)"
```

```powershell
# Windows, in PowerShell
irm https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.ps1 | iex
```

With Homebrew, run `hotswap uninstall`, then `brew uninstall hotswap`. After a download, run `hotswap uninstall`, then delete the file.

Each app keeps the login it's using, and your saved accounts stay for next time. To delete those too, with the encryption key and hotswap's files, run `hotswap uninstall --purge` first.

## Contributing

- **Found a bug, or have an idea?** [Open an issue](https://github.com/farhadzaidi/hotswap/issues).
- **Found a security problem?** Report it privately, as [SECURITY.md](SECURITY.md) describes.
- **Want to build hotswap yourself, or send a change?** Start with [CONTRIBUTING.md](CONTRIBUTING.md). [docs/architecture.md](docs/architecture.md) shows how it's built, and [docs/spec.md](docs/spec.md) spells out every rule it follows.

## Privacy

hotswap keeps your logins and everything it knows on your computer, and talks only to Anthropic and OpenAI, with your own logins. It sends no telemetry and checks for no updates. [PRIVACY.md](PRIVACY.md) has the details.

## License

hotswap is released under the [MIT License](LICENSE).
