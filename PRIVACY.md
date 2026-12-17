# Privacy

hotswap keeps everything on your computer. It has no server of its own, sends no telemetry or crash
reports, and never checks for updates. This page says what it stores, what it reads, what it changes,
and where it connects.

## What it stores

All of it is in hotswap's own folders. On macOS and Linux only your user can open them; on Windows they
are inside your user profile, which only you, administrators, and the system can open.

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Saved logins, `state.json`, the log | `~/Library/Application Support/hotswap/` | `~/.local/share/hotswap/` | `%LOCALAPPDATA%\hotswap\` |
| `settings.json` | `~/Library/Application Support/hotswap/` | `~/.config/hotswap/` | `%APPDATA%\hotswap\` |

- **Saved logins**, in the `vault` folder, one encrypted file per login. For Claude Code that is its
  login, for Codex its `auth.json`, and for the Claude desktop app its sign-in entries and its whole
  `Cookies` database. File names are hashes, so they don't show whose login is inside.
- **The vault's encryption key**, in your system's password store: the Keychain on macOS, Credential
  Manager on Windows, or the Secret Service on Linux. Where no password store is running, such as on a
  server, the key goes in a private `password-store` folder beside the vault instead, and
  `hotswap doctor` warns you.
- **`state.json`**: for each account, its name, email address, display name, account and organization
  (or workspace) IDs, plan, recent usage readings, banked resets, when its login expires, and whether it
  was signed out. It also keeps SHA-256 hashes of access tokens (never the tokens), the IDs of the
  Claude Code sessions and Codex threads it is tracking, the paths of Codex rollout files, and the
  working folder of a headless Claude Code session waiting to be woken. For a host that handles
  Codex recovery it records the turn ID, random claim, time and recovery status, including the
  destination account of a pending offer. It holds no login tokens and no
  conversation text.
- **`settings.json`**: your choices, such as whether auto-swap is on.
- **`hotswap.log`**: one line per decision, such as a switch and why, with account names and session
  IDs. With `hotswap debug on` it adds how each decision was reached. It never holds a token. When it
  passes 5 MB it becomes `hotswap.log.1`, replacing the one before.

`hotswap uninstall --purge` deletes all of this, including the key. Each app keeps the login it is
using at the time.

## What it reads

- **The apps' current logins**, so it can save them and see when they change:
  - Claude Code's login: the `Claude Code-credentials` item in the Keychain on macOS, or
    `~/.claude/.credentials.json` elsewhere, and the account entry in `~/.claude.json`;
  - Codex's `auth.json` in `$CODEX_HOME` (by default `~/.codex`), and its `config.toml` to check where
    Codex keeps its login;
  - on macOS, the Claude desktop app's `config.json` and `Cookies` database in
    `~/Library/Application Support/Claude/`, and its "Claude Safe Storage" password in the Keychain,
    which decrypts the login in `config.json`.
- **The end of session transcripts**: the last part of a Claude Code transcript or a Codex rollout, to
  find a usage-limit notice. It keeps only the notice's ID, never the conversation, and never writes to
  a transcript.
- **Your own running programs**: the command lines of your processes, to see whether Codex or one of the
  apps is running, and the `CLAUDE_CODE_SESSION_ID` variable a Claude Code process started with, to tell
  which session started a headless one.

## What it changes

- **The apps' login files**, when it switches an account: the same files listed above.
- **`~/.claude/settings.json`**: `hotswap install` adds hotswap's hooks and sets
  `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG`; `hotswap uninstall` takes both out again.
- **`~/.claude.json`**: hotswap approves moves between your saved Claude Code accounts, so a running
  session can follow a switch. These approvals stay after you uninstall.
- **`$CODEX_HOME/hooks.json`**: `hotswap install` adds hotswap's hook, and `hotswap uninstall` removes
  it.
- **A background service**: a launchd agent on macOS, a systemd user service on Linux, or a task that
  runs at logon on Windows. `hotswap uninstall` removes it.
- **The apps themselves, on macOS**: switching the Claude desktop app or the Codex app quits and reopens
  it.

hotswap writes other apps' files keeping their permissions, and leaves every key it doesn't manage as
it was.

## Where it connects

hotswap itself connects only to these hosts, always over HTTPS and always with your own login:

| Host | What for |
| --- | --- |
| `api.anthropic.com` | Your Claude account's profile and usage, and spending a banked reset you asked for |
| `platform.claude.com` | Renewing a saved Claude Code login before it expires |
| `chatgpt.com` | Your Codex account's usage and resets, and spending a reset you asked for |
| `auth.openai.com` | Renewing a saved Codex login |

What it sends is your access token (or, to renew a login, your refresh token), and for a reset, the
account's organization and which reset to spend. Nothing goes anywhere else: no telemetry, no crash
reports, no update checks. The only way to change these hosts is the `debug.endpoints` setting, which
exists for testing.

The hotswap command runs `claude` or `codex` to sign in. hotswap can also run `codex` to continue a
thread after a switch. A host using the local API runs its own sign-in step and handles its claimed
turns. Those programs connect to their own services, just as when you run them.

## The local API

The daemon listens on a socket (a named pipe on Windows) that only your user can open, and its answers
never include a token. Any program running as you can use it, just as it could read the apps' own
login files.

## Questions

Ask in [the issue tracker](https://github.com/farhadzaidi/hotswap/issues). To report a security
problem, see [SECURITY.md](SECURITY.md).

_Last updated December 13, 2026._
