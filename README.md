<div align="center">
<h3><img src="site/hotswap.svg" width="128" height="128" alt=""><br>hotswap</h3>
<p>Run coding agents across several accounts and never get stopped by a usage limit.</p>
<p>
  <a href="#install">Install</a> ·
  <a href="https://farhadzaidi.github.io/hotswap/#commands">Commands</a> ·
  <a href="https://github.com/farhadzaidi/hotswap/issues">Report a bug</a>
</p>
<p>
  <a href="https://github.com/farhadzaidi/hotswap/releases/latest"><img src="https://img.shields.io/github/v/release/farhadzaidi/hotswap" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
</p>
</div>

Works with Claude Code and Codex. Sign in to each of your accounts once; when the one you're on runs low or
hits its limit, hotswap switches to the account with the most room left, and your sessions keep going.

- **Keeps your logins** for Claude Code, the Claude desktop app, and Codex, so switching never asks you to sign in again.
- **Switches on its own** near or at a limit, or by hand with one command.
- **Shows usage at a glance**: each account's 5-hour and weekly windows, and when they reset.
- **Keeps your secrets safe**: saved logins are encrypted, with the key in your system's password store.
- **Runs everywhere**: macOS, Linux (with systemd), and Windows, from one small program in the background.

## Install

**[Download hotswap](https://farhadzaidi.github.io/hotswap/)**: the page picks the right file for your computer. Every file is also on the [releases page](https://github.com/farhadzaidi/hotswap/releases/latest).

To update, run the one-line install again, or update the way you installed and run `hotswap install`.

#### Notes for your system

<details>
<summary><b>macOS</b></summary>

- With the Claude desktop app, macOS asks once whether hotswap may use "Claude Safe Storage": click **Always Allow**.

</details>

<details>
<summary><b>Windows</b></summary>

- A download through a browser may get a SmartScreen warning, since the Windows build isn't signed; the one-line install doesn't.

</details>

## Quick start

```sh
hotswap claude-code login       # add another account (hotswap codex login for Codex)
hotswap list                    # every account, its usage, and when it resets
hotswap claude-code use work    # switch to the account named work
hotswap codex next              # switch to the account with the most room
hotswap auto off                # switch only by hand
hotswap doctor                  # check the setup
```

See the [Commands](https://farhadzaidi.github.io/hotswap/#commands) page for all of them.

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

## Contributing

Apps that run their own Codex process can [claim recovery of individual turns](docs/api.md#recovering-a-codex-turn).
hotswap still manages the account switch. The app sends the continuation through its own process.

Bug reports and pull requests are welcome: [CONTRIBUTING.md](CONTRIBUTING.md) covers building, testing, and trying a change without touching your own logins. Report security problems privately, as [SECURITY.md](SECURITY.md) says.

## Privacy

hotswap keeps everything on your computer and talks only to Anthropic's and OpenAI's servers, with your own login: no telemetry, no update checks. [PRIVACY.md](PRIVACY.md) lists what it stores, reads, and connects to.

## License

GNU GPL v3 or later, in [LICENSE](LICENSE). Forks are welcome under a name of their own, keeping the author credit; [NOTICE](NOTICE) has these additional terms. The licences of the libraries it's built from are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
