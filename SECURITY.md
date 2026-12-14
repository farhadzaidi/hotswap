# Security

hotswap holds people's logins for Claude Code, the Claude desktop app, and Codex, so a security problem
in it can hand someone else's account to an attacker. Please report one privately.

## Reporting a vulnerability

Use GitHub's private reporting: open
[a new security advisory](https://github.com/farhadzaidi/hotswap/security/advisories/new) (the
**Security** tab, then **Report a vulnerability**). Only you and the maintainer can see it. Please don't open
a public issue, pull request, or discussion about it.

Say what you found, how to reproduce it, and which version and OS you used (`hotswap doctor` prints
both). The maintainer answers in the advisory. A fix goes out in a new release, and the advisory is
published once people can update.

## What's in scope

The latest release, and the `main` branch. In particular:

- anything that lets another user on the computer, a website, or a program on the network read or use a
  saved login, the vault's key, or an app's current login;
- a token or cookie that ends up somewhere it shouldn't: the log, an error, a process's arguments, the
  local API, or an unencrypted file;
- the local API answering anyone but your own user;
- the install and uninstall scripts, and the release archives and their checksums.

Out of scope: problems in Claude Code, the Claude desktop app, Codex, or Anthropic's and OpenAI's
services themselves, and attacks that need a program already running as your user. Such a program can
read the apps' own logins just as well as hotswap's, so hotswap doesn't try to hide them from it.

## How hotswap protects logins

- **Encrypted at rest.** Each saved login is a file encrypted with XChaCha20-Poly1305 and a random
  nonce. The encryption names the app, the account, and the part, so a file moved to another account's
  place fails to open. File names are hashes and don't show whose login is inside.
- **The key stays in the system's password store**: the Keychain on macOS, Credential Manager on Windows,
  or the Secret Service on Linux. Where no password store runs, such as on a server, the key goes in a
  private folder instead, and `hotswap doctor` warns about it.
- **Private files.** On macOS and Linux, hotswap's folders are `0700` and its files `0600`. On Windows
  they are inside your user profile. Every write goes to a temporary file that then replaces the old
  one, and files that belong to an app keep their own permissions.
- **Secrets stay out of sight.** Tokens never go in the log, in errors, in process arguments, or in the
  local API's messages, and are wiped from memory when hotswap is done with them. `state.json` keeps
  only hashes of tokens.
- **A local API for your user only**: a socket that only your user can open, or on Windows a named pipe
  whose access list names only your user.
- **No other connections.** hotswap talks only to `api.anthropic.com`, `platform.claude.com`,
  `chatgpt.com`, and `auth.openai.com`, over HTTPS. [PRIVACY.md](PRIVACY.md) has the details.
