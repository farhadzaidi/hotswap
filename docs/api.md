# hotswap: API reference

How a program talks to the hotswap daemon: to show accounts and usage, follow what happens as it
happens, get auto-swap for sessions it runs itself, and sign in to new accounts. The CLI and the hook
client use this same API, and nothing else.

This is API version 1. [spec.md](spec.md) has its rules, with IDs such as `API-24`, and
[architecture.md](architecture.md#api) says how it is built. `api/schema.json` is the JSON Schema of
every message, generated from the code.

Every message below is checked by a test: a block marked `json client` is a message a client sends,
and a block marked `json daemon` is one the daemon sends.

## Contents

1. [Overview](#overview)
2. [Finding the daemon](#finding-the-daemon)
3. [Messages on the wire](#messages-on-the-wire)
4. [The handshake](#the-handshake)
5. [Conventions](#conventions)
6. [Requests](#requests)
7. [Accounts and usage](#accounts-and-usage)
8. [Settings](#settings)
9. [Sessions](#sessions)
10. [Signing in](#signing-in)
11. [Events](#events)
12. [Errors](#errors)
13. [Versions and compatibility](#versions-and-compatibility)
14. [Security](#security)
15. [A Node.js client](#a-nodejs-client)

## Overview

- **One daemon per user** owns every account, saved login, and setting. It runs in the background,
  started at login, and listens on a local endpoint that only the user can open.
- **A connection carries one request.** The client sends a `hello` and one request. The daemon sends
  its `hello`, maybe some progress, then one result or one error. A subscription's result is followed
  by events until the connection closes. A hold's result is followed by nothing, and its connection
  stays open until the client closes it.
- **Closing cancels.** A request the daemon is still holding, such as a session's verdict while every
  account is out, is cancelled when its client closes the connection.
- **No secrets.** No message carries a token, cookie, or login. Sign-ins put the new login where the
  daemon reads it itself.
- **The daemon decides.** Statuses, the next account, when to wake a session: a host shows what the
  daemon says, and applies no rule of its own.

## Finding the daemon

Run `hotswap api endpoint`. It prints one line of JSON:

```json
{"endpoint": {"type": "unix", "path": "/Users/me/Library/Application Support/hotswap/hotswap.sock"}, "running": true, "owner_checked": true, "service": "installed"}
```

- `endpoint` is a Unix socket (`path`) on macOS and Linux, or a named pipe (`name`) on Windows.
- `running` says whether a daemon answered there.
- `owner_checked` says whether the endpoint is known to be the user's: always on macOS and Linux,
  where it sits in a private folder; on Windows, when the running daemon's pipe passed hotswap's owner
  check (see [Security](#security)).
- `service` says whether hotswap's background service is installed for this home, `installed` or
  `not_installed`. When it is, the service owns the daemon and starts it again from the installed copy,
  so a host that ships its own copy of hotswap never stops that daemon
  ([Versions](#versions-and-compatibility)). There is one service per user, and it runs the daemon of
  the home it was installed from, so a service installed for another `HOTSWAP_HOME` reads as
  `not_installed`.

`hotswap api endpoint --start` first starts the daemon if none answers: through the background service
when it is installed for this home, else directly. It waits until the daemon answers, then prints the
same line. It exits 1 with `hotswap: <message>` on standard error when the daemon doesn't start.

Both honour `HOTSWAP_HOME`, so pass it through when you run hotswap in a separate home.

The defaults, for reference only; they can change, so ask `hotswap api endpoint`:

| OS | Endpoint |
| --- | --- |
| macOS | `~/Library/Application Support/hotswap/hotswap.sock` |
| Linux | `$XDG_RUNTIME_DIR/hotswap.sock`, else `~/.local/share/hotswap/hotswap.sock` |
| Windows | `\\.\pipe\hotswap-<user>` |
| any, with `HOTSWAP_HOME` | `$HOTSWAP_HOME/hotswap.sock`; on Windows the pipe's name adds a hash of the folder |

When the daemon stops, connections close. A host that loses its connection asks
`hotswap api endpoint --start` again before it reconnects.

### When the daemon stops

The daemon stops on `daemon.shutdown`, on SIGTERM or SIGINT, and on Windows on a console's Ctrl-C,
Ctrl-Break, or closing, which a daemon started in the background never gets. SIGHUP doesn't stop it: the
terminal or application it was started from going away leaves it serving every other client. A stop ends
within 5 seconds, whatever clients are doing:

- `daemon.shutdown` is answered `shutting_down` at once, even while another request is in progress.
- A request already in progress, and those that arrived before the stop, get 2 seconds between them to be
  answered. One that isn't, such as one waiting on a password-store prompt nobody answers, gets the
  `shutting_down` error, and nothing it was doing is saved.
- Each subscriber gets `daemon_stopping`, then its connection closes. A hold's connection closes with no
  message, and an open sign-in ends.
- The socket is removed, and the next daemon starts as usual, even after one that was killed.

## Messages on the wire

Each message is:

1. its length in bytes, as a 4-byte little-endian unsigned integer;
2. that many bytes of UTF-8 JSON, holding one object.

A message may be at most 8 MB (8,388,608 bytes). Either side closes the connection on a longer one, or
on one that isn't a JSON object.

A connection goes like this:

```
client                                    daemon
  │ ◄──────────────────────────── hello      sent as soon as the client connects
  │ hello ───────────────────────────►
  │ request ─────────────────────────►       within 10 seconds of connecting
  │ ◄───────────────────────── progress      zero or more
  │ ◄──────────────────── result | error     exactly one
  │ ◄───────────────────────────── event     only after `subscribed`, until either side closes
```

- A client may send its hello and request without waiting for the daemon's hello, unless the request
  sets a field added later, such as a reset's `kind`: an older daemon would ignore the field, so that
  request waits until the hello lists the field's capability.
- A client sends nothing after its request. When it has its answer, or no longer wants it, it closes
  the connection.
- The daemon closes the connection after an error, and after any result but `subscribed` and
  `session_held`.

## The handshake

The daemon's hello:

```json daemon
{
  "type": "hello",
  "api_version": 1,
  "daemon": {"version": "0.2.0", "run_id": "7f3a9c0e5b1d4e2a"},
  "capabilities": [
    "accounts.list", "accounts.use", "accounts.next", "accounts.rename", "accounts.remove",
    "accounts.reset", "accounts.verify",
    "settings.get", "settings.set_auto_swap", "settings.set_debug",
    "session.turn_ended", "session.hold", "session.recovery",
    "sign_in.begin", "sign_in.finish", "sign_in.cancel",
    "events.subscribe",
    "daemon.shutdown",
    "event.app_changed", "event.settings_changed", "event.switched", "event.account_saved",
    "event.signed_out", "event.account_back", "event.limit_hit", "event.session_waiting",
    "event.session_resumed", "event.reset_spent", "event.daemon_stopping",
    "accounts.reset.kind"
  ]
}
```

- `api_version` is the API version the daemon speaks.
- `daemon.version` is hotswap's own version, for display and bug reports.
- `run_id` changes each time the daemon starts.
- `capabilities` names each request kind the daemon handles, each event kind it sends (`event.<kind>`),
  and each optional request field added after version 1 began (`<request kind>.<field>`). Check one
  before you rely on it.

The client's hello:

```json client
{"type": "hello", "api_version": 1, "client": {"name": "example-app", "version": "1.2.0"}}
```

`client` goes only into hotswap's log. When the daemon speaks another API version, it answers
`unsupported_version` and closes the connection (see [Versions](#versions-and-compatibility)).

## Conventions

- **Names** of fields, enum values, and kinds are `snake_case`. Request kinds start with their area:
  `accounts.use`. App IDs are the command names: `claude-code`, `claude-desktop`, `codex`.
- **Unions** are objects whose `type` field names the variant. In TypeScript, each one is a
  discriminated union on `type`.
- **Times** are RFC 3339 strings in UTC, such as `"2026-11-12T15:04:05Z"`, maybe with a fraction of a
  second. `new Date(text)` reads them.
- **Durations** are whole seconds, in fields whose names end in `_seconds`.
- **Percentages** are numbers, and can pass 100.
- **Missing values** are `null`. The daemon always sends every field it knows. In a request, leaving
  out an optional field is the same as sending `null`.
- **Accounts** are identified by their account key: an opaque string, unique among one service's
  accounts. Don't parse it. A name is a label that `accounts.rename` changes, so keep the key. A
  request names an account with `key` or `name`, exactly one of the two.
- **Open enums.** Every enum value the daemon sends may gain new values. Show or skip a value you
  don't know; never fail on it. The same goes for fields, progress, and events you don't know.

## Requests

| Request | Does | Result |
| --- | --- | --- |
| `accounts.list` | Accounts and usage | `accounts` |
| `accounts.use` | Switch an app to an account | `switched` or `already_on` |
| `accounts.next` | Switch an app to the account with the most room | `switched` |
| `accounts.rename` | Rename an account | `renamed` |
| `accounts.remove` | Forget an app's saved login | `removed` |
| `accounts.reset` | Spend one of an account's banked resets | `reset_spent` |
| `accounts.verify` | Find saved logins filed under the wrong account | `verified` |
| `settings.get` | The settings | `settings` |
| `settings.set_auto_swap` | Turn auto-swap on or off | `settings` |
| `settings.set_debug` | Detailed logging and the early-switch override | `settings` |
| `session.turn_ended` | Report a session's turn end; get a verdict | `continue` or `done` |
| `session.recovery` | Claim one Codex turn and acknowledge recovery | `done` or `continue` |
| `session.hold` | Hold a session you run, so the daemon leaves it to you | `session_held`, then nothing until you close |
| `sign_in.begin` | Start signing in to another account | `sign_in_started` |
| `sign_in.finish` | Save the account just signed in to | `signed_in` or `sign_in_unconfirmed` |
| `sign_in.cancel` | End a sign-in | `sign_in_cancelled` |
| `events.subscribe` | Follow changes as they happen | `subscribed`, then events |
| `daemon.shutdown` | Stop the daemon, ahead of requests in progress ([When the daemon stops](#when-the-daemon-stops)) | `shutting_down` |

Every result arrives as `{"type": "result", "result": {...}}`, and every error as
`{"type": "error", "error": {...}}` ([Errors](#errors)).

### `environment`

Claude Code bypasses hotswap's saved login when `CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_OAUTH_TOKEN`,
`ANTHROPIC_API_KEY`, or `ANTHROPIC_AUTH_TOKEN` is set where it runs. The daemon can't see your
environment, so the requests that care take an optional `environment`: the names of the variables that
are set and not empty where you run the app.

```json
{"set_variables": ["HOME", "PATH", "ANTHROPIC_API_KEY"]}
```

Send names only, never values. Sending every name is fine; the daemon looks only at the ones it knows.
Without `environment`, the daemon assumes none of them is set.

## Accounts and usage

### `accounts.list`

```json client
{"type": "accounts.list", "apps": null, "refresh": false, "environment": {"set_variables": ["HOME", "PATH"]}}
```

| Field | Type | |
| --- | --- | --- |
| `apps` | app IDs, or `null` | Only these apps; `null` means every app. |
| `refresh` | boolean, default `false` | Read usage from the services first, as `hotswap list` does. |
| `environment` | `environment`, or `null` | For Claude Code's setup problem. |

- The daemon first saves each app's active login if it is new.
- With `refresh`, it reads every saved login's usage, reusing a reading under 20 seconds old. That
  takes about as long as one call to the service. When that finds an app's active account out, or at the
  early-switch percentage, with auto-swap on, the daemon switches after it answers, as at a turn end.
  The answer shows the accounts as read; subscribers hear of the switch.
- Without it, it calls no usage endpoint, and answers at once with the readings it has: one under 20
  seconds old as `recent`, else the last one under 10 minutes old as `stand_in`, else `unknown`.
- **Refresh only when a person asks**, such as when they open your accounts panel or press refresh.
  The services rate-limit each login after a few calls, and hotswap needs those calls to switch well.
  For live updates, subscribe to [events](#events) instead of polling.

The result:

```json daemon
{
  "type": "result",
  "result": {
    "type": "accounts",
    "accounts": {
      "as_of": "2026-11-12T15:04:05Z",
      "apps": [
        {
          "app": "claude-code",
          "service": "anthropic",
          "setup_problem": null,
          "auto_swap": {"on": true, "follows_default": true},
          "active": {"type": "saved", "key": "user-7d1c/org-41f0", "name": "work"},
          "last_switch": {"at": "2026-11-12T15:03:50Z", "to": {"key": "user-7d1c/org-41f0", "name": "work"}},
          "settling_until": "2026-11-12T15:04:25Z",
          "chat_signed_out": false,
          "threadless_rollouts": 0,
          "accounts": [
            {
              "key": "user-7d1c/org-41f0",
              "name": "work",
              "email": "me@work.example",
              "in_use": true,
              "expires_at": "2026-12-01T09:00:00Z",
              "signed_out": null,
              "renewal_failed": null,
              "usage": {
                "type": "known",
                "status": "ready",
                "peak_percent": 51.0,
                "back_at": null,
                "windows": [
                  {"period": "five_hour", "used_percent": 51.0, "resets_at": "2026-11-12T17:30:00Z", "out": false},
                  {"period": "weekly", "used_percent": 12.5, "resets_at": "2026-11-17T08:00:00Z", "out": false}
                ],
                "fable": {"used_percent": 19.0, "resets_at": "2026-11-17T08:00:00Z", "out": false, "share_of_weekly_percent": 50.0},
                "plan": null,
                "read_at": "2026-11-12T15:04:04Z",
                "source": "fresh",
                "rate_limited_until": null,
                "resets": {
                  "count": 4,
                  "usable_count": 1,
                  "kinds": [
                    {"kind": "full", "count": 1, "usable_count": 1, "reasons": [], "usable_at": null},
                    {"kind": "fable", "count": 3, "usable_count": 0, "reasons": ["cooldown"], "usable_at": null}
                  ],
                  "next_expires_at": "2026-12-10T22:00:00Z",
                  "items": [
                    {"id": "grant_8f2a", "kind": "full", "label": null, "clears": ["five_hour", "seven_day"], "count": 1, "expires_at": null, "usable": true, "reason": null},
                    {"id": "grant_41c7", "kind": "fable", "label": "Fable reset", "clears": ["seven_day_overage_included"], "count": 3, "expires_at": "2026-12-10T22:00:00Z", "usable": false, "reason": "cooldown"}
                  ]
                },
                "unlisted_resets": null
              }
            },
            {
              "key": "user-02aa/org-41f0",
              "name": "personal",
              "email": "me@home.example",
              "in_use": false,
              "expires_at": null,
              "signed_out": null,
              "renewal_failed": null,
              "usage": {
                "type": "known",
                "status": "out",
                "peak_percent": 100.0,
                "back_at": "2026-11-12T16:00:00Z",
                "windows": [
                  {"period": "five_hour", "used_percent": 100.0, "resets_at": "2026-11-12T16:00:00Z", "out": true},
                  {"period": "weekly", "used_percent": 0.0, "resets_at": null, "out": false}
                ],
                "fable": null,
                "plan": null,
                "read_at": "2026-11-12T14:58:31Z",
                "source": "stand_in",
                "rate_limited_until": "2026-11-12T15:08:00Z",
                "resets": null,
                "unlisted_resets": null
              }
            },
            {
              "key": "user-93e5/org-41f0",
              "name": "spare",
              "email": "spare@home.example",
              "in_use": false,
              "expires_at": null,
              "signed_out": {"at": "2026-11-11T22:10:00Z", "reason": "expired", "message": "login expired"},
              "renewal_failed": null,
              "usage": {"type": "unknown", "rate_limited_until": null}
            }
          ]
        },
        {
          "app": "codex",
          "service": "openai",
          "setup_problem": {"code": "keyring", "message": "Codex keeps its login in the system keyring, which hotswap can't switch; remove cli_auth_credentials_store = \"keyring\" from Codex's config.toml"},
          "auto_swap": {"on": false, "follows_default": false},
          "active": {"type": "none"},
          "last_switch": null,
          "settling_until": null,
          "chat_signed_out": false,
          "threadless_rollouts": 0,
          "accounts": []
        }
      ]
    }
  }
}
```

An **app entry**:

| Field | Type | |
| --- | --- | --- |
| `app` | app ID | |
| `service` | `anthropic` or `openai` | Who issues the app's accounts. The two Claude apps share accounts. |
| `setup_problem` | `{code, message}`, or `null` | When set, hotswap doesn't manage the app until it's fixed. Show `message`. |
| `auto_swap` | `{on, follows_default}`, or `null` | `null` for `claude-desktop`, which can't auto-swap. |
| `active` | union | `saved` (with `key` and `name`), `unsaved` (a login hotswap couldn't confirm), or `none` (signed out of the app). |
| `last_switch` | `{at, to}`, or `null` | The last switch, by any client or by auto-swap. |
| `settling_until` | time, or `null` | `claude-code` only: running sessions may use the previous login until then. |
| `chat_signed_out` | boolean | `claude-desktop` only: the app has a login, but its chat is signed out. |
| `threadless_rollouts` | number | `codex` only: how many files named like Codex rollouts the daemon couldn't tell the thread of since it started, so auto-swap at a usage limit may miss those threads. The log names each file. `0` for the other apps. |
| `accounts` | account entries | The app's saved accounts, in the order hotswap first saved them. |

Setup problem codes: `environment` (a Claude Code variable is set), `not_installed`, `not_available`
(on this OS), `keyring` (Codex keeps its logins in the keyring), and `unreadable`.

An **account entry**:

| Field | Type | |
| --- | --- | --- |
| `key` | string | The account key. |
| `name`, `email` | string, string or `null` | |
| `in_use` | boolean | The app uses this account now. |
| `expires_at` | time, or `null` | When the login stops working unless used. Warn within 3 days. |
| `signed_out` | `{at, reason, message}`, or `null` | The login no longer works; sign in to it again. `reason` is `rejected`, `expired`, or `logged_out`. |
| `renewal_failed` | `{at, reason}`, or `null` | The daemon's last renewal of the saved login before it expires failed, and it tries again a day later. `reason` is for people. |
| `usage` | union | Below. |

**Usage** is `unknown`, or `known`:

| Field | Type | |
| --- | --- | --- |
| `status` | `ready`, `low`, or `out` | `out`: a window is full. `low`: the peak is 80% or more. |
| `peak_percent` | number | The higher window. |
| `back_at` | time, or `null` | For an `out` account: when every full window has reset. `null` when unknown. |
| `windows` | windows | Only the windows the account's plan has. |
| `fable` | Fable's allowance, or `null` | Some Anthropic accounts have a weekly allowance of their own for the Fable model. Below. |
| `plan` | `{id, name}`, or `null` | The plan the service reports: its `id`, such as `pro`, and a short `name` to show, such as `Pro`, or `null` when the id has none; never show the `id` to a person. Codex reports one; Anthropic doesn't. |
| `read_at` | time | When the service gave this reading. |
| `source` | `fresh`, `recent`, or `stand_in` | Read for this request; reused because it is under 20 seconds old; or the last reading, standing in while the service won't answer. |
| `rate_limited_until` | time, or `null` | Until when the service asked hotswap not to call. With `refresh`, a `stand_in` reading without it stands in because the read failed. |
| `resets` | banked resets, or `null` | The account's banked resets with this reading. `null` means they couldn't be read, not that there are none. |
| `unlisted_resets` | number, or `null` | How many resets the account holds when `resets` is `null` only because their list couldn't be read: Codex's credit count without its credit list. Such resets can't be spent until they can be listed. |

For `unknown`, `rate_limited_until` says until when the service asked hotswap not to call, or is `null`.

A **window**: `period` (`five_hour` or `weekly`), `used_percent`, `resets_at`, and `out`.

**Fable's allowance**: `used_percent`, `resets_at`, and `out` as for a window, but of Fable's own
allowance, not of the whole weekly limit; and `share_of_weekly_percent`, how much of the whole weekly
limit the allowance is, or `null` when the service doesn't say. It counts toward neither `status` nor
`peak_percent`, and choosing an account ignores it.

**Banked resets** are resets an account holds and can spend later; each clears some of its windows at once.
Anthropic lists them in grants, and Codex as reset credits, each a grant of one:

| Field | Type | |
| --- | --- | --- |
| `count` | number | How many the account holds. |
| `usable_count` | number | How many of them can be used now. |
| `kinds` | kinds | Each kind held, in the order `full`, `five_hour`, `weekly`, `fable`: its `count`, its `usable_count`, the `reasons` the others can't be used now, and `usable_at`, when the ones the weekly window holds (`blocked_weekly`) become usable: the weekly window's reset time, or `null` when that isn't known or no reset is held so. |
| `next_expires_at` | time, or `null` | The earliest end of any. |
| `items` | resets | Each grant: its `id` (what `accounts.reset` takes), `kind`, `label`, the service's names for the windows it `clears`, its `count`, `expires_at`, whether it is `usable` now (`null` when the service says so only for the account, as Codex does), and the `reason` it isn't. |

A kind is `full` (every window), `five_hour`, `weekly`, or `fable` (gives back weekly usage). A reason is
`cooldown` (another reset was spent moments ago), `blocked_weekly` (the weekly window is full),
`needs_limit` (held until the account reaches a limit), `not_applicable` (Codex counts fewer credits as
applying now than the account holds; this only informs, and a spend is still sent), or
`not_usable_now`. Grants that have ended or haven't started aren't listed.

Every value is as of `as_of`, the daemon's time. A window whose reset time has passed shows 0% and a
`null` reset time: it starts again with the account's next message. Subscribers get a new entry at the
moment a window resets ([events](#events)).

`hotswap list --json` prints the `accounts` object above, read with `refresh`. `hotswap list` draws the
same object as text.

### `accounts.use`

```json client
{"type": "accounts.use", "app": "claude-code", "key": "user-02aa/org-41f0", "name": null, "environment": null}
```

Switches the app to the account.

```json daemon
{
  "type": "result",
  "result": {
    "type": "switched",
    "app": "claude-code",
    "from": {"key": "user-7d1c/org-41f0", "name": "work"},
    "account": {
      "key": "user-02aa/org-41f0", "name": "personal", "email": "me@home.example", "in_use": true,
      "expires_at": null, "signed_out": null, "renewal_failed": null,
      "usage": {"type": "unknown", "rate_limited_until": null}
    },
    "picked": null,
    "sessions_stay": false,
    "warnings": []
  }
}
```

- `already_on` has `app` and `account`, and means nothing changed.
- `picked` is `null` here; `accounts.next` sets it.
- `warnings` lists what the switch stopped and couldn't bring back, each `{code, message}`:
  `reopen_failed` (the app was open and didn't reopen) or `restart_daemon_failed` (Codex's background
  daemon). Show the message; it says what to do.
- `sessions_stay` is `true` when sessions already running keep the account they started with: for Codex,
  while a Codex session runs in a terminal.

Errors: `no_such_account`, `signed_out`, `setup_problem`, `app_did_not_quit`, `not_supported`.

### `accounts.next`

```json client
{"type": "accounts.next", "app": "codex", "environment": null}
```

Switches to the account with the most room. Answers `switched`, whose `picked` says why it chose the
account: `most_room` (the lowest peak usage), `only_one_with_room` (no other account had room),
`weekly_resets_first` (a near tie, won by the weekly window that resets first), or `next_in_line` (no
usage was known, so the next in saved order). Errors: `too_few_accounts`;
`no_account_with_room`, whose details say when the first account is back; and `setup_problem`,
`signed_out`, and `app_did_not_quit`, as for `accounts.use`.

### `accounts.rename`, `accounts.remove`

```json client
{"type": "accounts.rename", "app": "claude-code", "key": "user-02aa/org-41f0", "name": null, "new_name": "home", "environment": null}
```

```json client
{"type": "accounts.remove", "app": "codex", "key": null, "name": "old", "environment": null}
```

- `renamed` carries `app`, `old_name`, and the entry. A name is shared by the apps of one service, so
  renaming in `claude-code` renames in `claude-desktop` too. Names use only letters, digits, `.`, `_`,
  and `-`, and `list` is reserved for `hotswap reset list`; errors: `name_taken` (also for `list`),
  `bad_request`.
- `removed` carries `app` and `account` (`{key, name}`). It refuses the active login with
  `active_login`, except for an absent app, which has none.
- An app whose `setup_problem` is `not_installed` or `not_available` is absent: these two change only
  hotswap's records of it, so they go ahead, while the requests that act on its live login are refused
  with `setup_problem`. Any other setup problem refuses these too.

### `accounts.reset`

```json client
{"type": "accounts.reset", "app": null, "key": null, "name": "work", "kind": "full", "reset_id": null, "environment": {"set_variables": ["HOME", "PATH"]}}
```

Spends one banked reset with the request the app itself sends, as `hotswap reset work` does. `app` is
`claude-code` or `codex`; `null` lets the daemon find the one the account is saved for. Name what to
spend with one of:

- `kind` (`full`, `five_hour`, `weekly`, or `fable`): the usable reset of that kind that expires first;
- `reset_id`: that reset, from the account's `items`.

A request with neither spends a full reset, as `"kind": "full"` does: a Fable reset, or any other kind,
is spent only when named. Send `kind` only when the daemon lists `accounts.reset.kind`; an older daemon
ignores it and spends whatever reset expires first. Nothing is sent until a fresh reading shows a reset
that can be used now, and the request is never sent twice.

```json daemon
{
  "type": "result",
  "result": {
    "type": "reset_spent",
    "app": "claude-code",
    "account": {
      "key": "user-7d1c/org-41f0", "name": "work", "email": "me@work.example", "in_use": true,
      "expires_at": null, "signed_out": null, "renewal_failed": null,
      "usage": {"type": "unknown", "rate_limited_until": null}
    },
    "reset": {"id": "grant_8f2a", "kind": "full"},
    "cleared": ["five_hour", "seven_day"],
    "windows_reset": null,
    "active": {
      "type": "switched",
      "from": {"key": "user-02aa/org-41f0", "name": "personal"},
      "to": {"key": "user-7d1c/org-41f0", "name": "work"},
      "active_out": true,
      "warnings": []
    },
    "waits_ended": 2,
    "threads_continuing": 0
  }
}
```

- `account` is the entry after the spend. The daemon drops the account's readings in every app, then
  reads this app's usage once more.
- `cleared` names the windows Anthropic cleared; `windows_reset` is how many Codex reset.
- `active` says what the app's active account did, as when an account comes back. The daemon checks the
  active account as a turn end's check would, only while the app's auto-swap is on:
  - `auto_swap_off`: nothing followed the spend: no switch, no wait ended, and no thread continued. The
    app stays `on` its account (`null` when it has no saved login active);
  - `already_on`: the app uses the account already, and it has room;
  - `switched`: the active account was out (`active_out`), or at the early-switch percentage, so the app
    switched `to` the account hotswap chose, which need not be the one the reset was spent on, `from` the
    account it used (`null` when hotswap couldn't name it), with the switch's `warnings` (see
    `accounts.use`);
  - `banked`: the active account has room, or its usage is unknown, so the app stays `on` it (`null`
    when the app has no saved login active), and the account is ready when needed;
  - `stayed_out`: the active account is out, and no other account has room, so the app stays `on` it;
  - `switch_failed`: the switch `to` an account failed: the app stays `on` its account, and `message`
    says why.
- `waits_ended` is how many sessions' waits for an account (`session.turn_ended`'s `waiting` progress)
  ended. Each gets its verdict as at the end of its wait: `continue`, after the settle time when the
  app switched.
- `threads_continuing` is how many Codex threads that stopped at a limit, and weren't continued since,
  continue through Codex's own daemon.
- Subscribers get `reset_spent`, a switch as `switched` with the trigger `command`, and the app's entry as
  `app_changed`.

Errors: `not_supported` (`claude-desktop`, whose resets Claude Code spends), `no_such_account`,
`ambiguous_account` (the name is saved for both apps; its details name them), `setup_problem`,
`signed_out`, `bad_request` (both `kind` and `reset_id`), `resets_unknown`, `no_resets`,
`no_such_reset` (no reset has the id, or none is of the kind; its details carry what was asked and the
account's resets), `reset_not_usable` (with the reasons and the account's resets), `reset_refused` (the
service spent nothing; its `answer`, such as `cooldown`), and `reset_failed`.

```json daemon
{
  "type": "error",
  "error": {
    "code": "no_such_reset",
    "message": "work has no full reset",
    "details": {
      "type": "no_such_reset",
      "kind": "full",
      "reset_id": null,
      "resets": {
        "count": 3, "usable_count": 3,
        "kinds": [{"kind": "fable", "count": 3, "usable_count": 3, "reasons": [], "usable_at": null}],
        "next_expires_at": "2026-12-10T22:00:00Z",
        "items": [{"id": "grant_41c7", "kind": "fable", "label": "Fable reset", "clears": ["five_hour", "seven_day_overage_included"], "count": 3, "expires_at": "2026-12-10T22:00:00Z", "usable": true, "reason": null}]
      }
    }
  }
}
```

### `accounts.verify`

```json client
{"type": "accounts.verify"}
```

```json daemon
{"type": "result", "result": {"type": "verified", "misfiled": [{"app": "claude-code", "account": {"key": "user-7d1c/org-41f0", "name": "work"}}]}}
```

Lists saved `claude-code` logins whose token belongs to another account. It calls the service once per
saved login, so run it on request, as `hotswap doctor` does. When a login can't be checked, as when
Anthropic can't be reached, it fails with `internal` rather than leave that login out of the list.

## Settings

### `settings.get`

```json client
{"type": "settings.get"}
```

```json daemon
{
  "type": "result",
  "result": {
    "type": "settings",
    "settings": {
      "auto_swap": {
        "default": true,
        "apps": [
          {"app": "claude-code", "on": true, "follows_default": true},
          {"app": "codex", "on": false, "follows_default": false}
        ]
      },
      "debug": {"log": false, "early_switch": {"type": "default"}, "overrides": false}
    }
  }
}
```

`early_switch` is `{"type": "default"}` (90%), `{"type": "off"}`, or
`{"type": "percent", "percent": 70}`. `overrides` says whether any debug setting other than `log` is
set.

### `settings.set_auto_swap`, `settings.set_debug`

```json client
{"type": "settings.set_auto_swap", "app": "codex", "value": "default"}
```

```json client
{"type": "settings.set_debug", "log": true, "early_switch": null}
```

- `set_auto_swap` with `app: null` sets the default (`on` or `off`; `default` gets `bad_request`); with
  an app it sets that app (`on`, `off`, or `default` to follow the default). `claude-desktop` gets
  `not_supported`. Turning auto-swap off ends every session waiting for an account.
- `set_debug` changes what it is given; `null` leaves a setting alone. Errors: `invalid_setting`.
- Both answer `settings`.

## Sessions

An app that runs its own Claude Code or Codex sessions, such as through the Claude Agent SDK, reports
each turn end with `session.turn_ended`. The daemon applies exactly the rules it applies to Claude
Code's and Codex's own hooks, and answers with a verdict: continue, with a message for the session, or
done. While a session runs, the app holds it with `session.hold`, so the daemon leaves it to the app.

### `session.turn_ended`

```json client
{
  "type": "session.turn_ended",
  "app": "claude-code",
  "session": {
    "id": "0f3c9a21-5b7e-4c1d-9f2a-6e8b7d0c1a23",
    "transcript_path": "/Users/me/.claude/projects/-src-app/0f3c9a21-5b7e-4c1d-9f2a-6e8b7d0c1a23.jsonl",
    "cwd": "/src/app"
  },
  "outcome": "usage_limit",
  "waits": true,
  "app_pid": null,
  "environment": {"set_variables": ["HOME", "PATH"]}
}
```

| Field | Type | |
| --- | --- | --- |
| `app` | `claude-code` or `codex` | |
| `session.id` | string | The session's ID (Codex: the thread's). |
| `session.transcript_path` | string, or `null` | The session's transcript. hotswap reads only its last 200 KB, for usage-limit notes and Codex's limit markers, and keeps nothing of it. |
| `session.cwd` | string, or `null` | Shown in messages. |
| `outcome` | `completed` or `usage_limit` | `usage_limit` when the turn failed at a usage limit. |
| `waits` | boolean, default `true` | Hosts leave it on. Off is for the hook client ([below](#how-the-hook-client-uses-it)); for a session a connection holds, off gets `bad_request` ([Holding a session](#holding-a-session)). |
| `app_pid` | number, or `null` | From the hook client only. |
| `environment` | `environment`, or `null` | A session that bypasses the saved login gets `done` at once. |

While it decides, the daemon may send progress:

```json daemon
{"type": "progress", "progress": {"type": "settling", "until": "2026-11-12T15:04:40Z"}}
```

```json daemon
{"type": "progress", "progress": {"type": "waiting", "until": "2026-11-12T16:01:00Z", "back_at": "2026-11-12T16:00:00Z"}}
```

- `settling`: hotswap switched, or switched moments ago; running sessions need until `until` to use
  the new login, and the verdict comes then.
- `waiting`: every account is out. The daemon decides again at `until`, a minute after the first
  account is back (`back_at`), or as long as a Claude Code hook may run when that is later, so `until`
  can come before `back_at`. It decides sooner when the login changes: after a switch, or once the
  settle time has passed after a new login such as a sign-in. The verdict can be hours away.

Then the verdict:

```json daemon
{
  "type": "result",
  "result": {
    "type": "continue",
    "message": "[hotswap] A usage limit may have interrupted your last turn. Your current account, personal, has usage available. Continue the work you were doing when the limit hit. If you were running subagents or coordinating other sessions that also stopped at the limit, tell them to continue too. If nothing was interrupted, end your turn without replying.",
    "account": {"key": "user-02aa/org-41f0", "name": "personal"},
    "switched": true,
    "restart": false
  }
}
```

```json daemon
{"type": "result", "result": {"type": "done", "reason": "no_account_with_room"}}
```

- **`continue`**: send `message`, or words of your own, as the session's next turn. `account` is the
  active account, and `switched` says whether hotswap switched since the session failed. When
  `restart` is on, start a new app process for the session first ([Codex](#codex-sessions)).
- **`done`**: nothing for the session to do. `reason` says why, for your UI:

  | Reason | |
  | --- | --- |
  | `nothing_to_do` | The turn ended normally, a Codex thread isn't due a continuation, or the session ran a turn since it reported this one, so its wake was dropped. |
  | `auto_swap_off` | Auto-swap is off for the app, or was turned off while the session waited. |
  | `too_few_accounts` | Fewer than two saved logins. |
  | `no_account_with_room` | No account has room for the session now, and none comes back soon enough to wait for. |
  | `no_account_back` | A wait ended and no account is back. |
  | `cannot_switch_safely` | hotswap can't identify the active login, so switching would lose it. |
  | `switch_failed` | The switch failed; the log says why. |
  | `woken_recently` | The session was woken in the last 30 seconds. |
  | `account_unknown` | The active account is unknown. |
  | `setup_problem` | The session's environment bypasses the saved login. |
  | `handed_off` | `waits` was off; the daemon follows up itself. |

### Holding a session

```json client
{"type": "session.hold", "app": "codex", "session": {"id": "0199a213-81c0-7800-8aa1-bbab2a035a53"}}
```

```json daemon
{"type": "result", "result": {"type": "session_held", "app": "codex", "session_id": "0199a213-81c0-7800-8aa1-bbab2a035a53"}}
```

`session.hold` holds a session you run yourself for as long as you keep its connection open. Send it
when the session starts, on a connection of its own, and close the connection when the session ends.
The daemon sends nothing more on it. Check the capability `session.hold` first.

- **While any connection holds a Codex thread**, the daemon never continues it itself through Codex's
  own daemon: not when it finds the thread's limit in the rollouts, not after a banked reset is spent,
  and not when a continuation it planned before the hold falls due. It still handles the limit, and
  still switches when the limit calls for it. Your own `session.turn_ended` gets its verdict as before:
  `continue` with `restart` on when the thread is due a continuation, which you carry out in a new
  Codex process.
- **A Claude Code session** is woken only through its own client's verdict, so a hold changes nothing
  for it. Hold it anyway, as every session you run.
- **Report a held session's turn ends with `waits` on.** With `waits` off, the daemon would follow up
  the turn itself, which it never does for a held session, so it answers `bad_request` naming `waits`,
  and the turn end does nothing. That also keeps hotswap's own hooks harmless if they run in a session
  you hold: the Codex hook and a headless session's failure hook are refused, their hook client exits 0
  silently, and your own report carries the turn.
- **When the hold ends**, only an explicit turn claim remains. Ending a hold
  continues nothing by itself.
- **Holds aren't kept.** When the daemon stops, it closes every hold's connection, with no message
  first. Hold your sessions again once you reconnect.
- `app` is `claude-code` or `codex`; `claude-desktop` gets `not_supported`. Several connections may
  hold one session; it stays held until the last one closes.

### Recovering a Codex turn

Check for the `session.recovery` capability. Keep the connection hold as well. A host that
runs its own Codex process registers each accepted `turn/start` with a fresh random claim
and the returned turn ID. Viewing history, attaching to a shared server, following a session
or steering an existing turn does not transfer responsibility.

```json
{"type":"session.recovery","action":"track","app":"codex","session":{"id":"0199a213-81c0-7800-8aa1-bbab2a035a53","transcript_path":"/home/me/.codex/sessions/2026/12/16/rollout-2026-12-16T12-00-00-0199a213-81c0-7800-8aa1-bbab2a035a53.jsonl"},"turn_id":"turn-1","claim":"ae486901-941a-431a-8fd9-aab3199f6141"}
```

Keep those identifiers for all five actions. Include the same environment as for a turn end.

| Action | When to send it |
| --- | --- |
| `track` | After the server accepts the turn. A successful registration returns `done` with `nothing_to_do`. |
| `limit` | Instead of reporting a usage limit with `session.turn_ended`. Report ordinary turns as usual. |
| `retry` | When an account has room after `no_account_with_room`. The daemon rechecks the current turn and account. |
| `confirm` | Once the server accepts the continuation. Only now does the daemon emit `session_resumed`. |
| `cancel` | On an explicit stop, superseding input or abandoned continuation. |

Only a `continue` verdict authorizes input. Restart as directed and send the supplied message once.
A grant is reserved on disk before the response. If the connection drops during
`limit`, a host can repeat `limit` with the same claim after reconnecting. The daemon
refuses a second grant, even when the first reply was lost. An uncertain send or
`done` with `recovery_closed` requires manual review. Never retry through the old turn-end
route or a second executable. An unavailable or ambiguous turn ID prevents a grant.
A later turn in the same thread can belong to another writer. The original creator stays
in the transcript even after the writer changes.

While any turn claim remains, `state.json` requires a daemon that understands version 3.
Older daemons refuse to open it. This prevents a downgrade from forgetting an outstanding
grant. The daemon writes version 2 again once all claims expire.

### What a host does

- **Hold each session you run** with `session.hold` for as long as it runs, so the daemon leaves it
  to you ([Holding a session](#holding-a-session)).
- **Report ordinary turn ends** of sessions you run as `completed`, with the transcript path when you have
  one. That runs the early switch, which moves off an account before it hits its limit, and it finds
  usage-limit notes that Claude Code adds without failing the turn. It also delivers wakes hotswap
  left for the session, such as about a headless session it started that stopped at a limit.
- **Report a turn that failed at a usage limit** with `session.recovery` for a claimed Codex turn,
  or as `usage_limit` for other turns. Report each failed turn once. The
  daemon counts failures, and a second one on an account that seems to have room makes it switch.
- **Keep the connection open** until the verdict. Show `settling` and `waiting` progress if you like.
  To give up, such as when the person stops the session, close the connection; the daemon cancels the
  wait.
- **On `continue`**, continue the session with the message.
- **Start sessions with the saved login:** without the four variables of [`environment`](#environment),
  with Claude Code's default config folder, and with Codex's own `CODEX_HOME`. Pass `environment` so
  the daemon can tell.
- **Keep hotswap's hooks out of your sessions**, or a turn is reported twice: either don't load the
  user's Claude Code settings in them, or set `HOTSWAP_HOOKS=off` in their environment, which makes
  the hook client do nothing.
- **After a restart of your own**, verify the turn and its writer. Reconcile a pending claim with
  the same identifiers. Never create a new claim for a previous failure or repeat an old
  `session.turn_ended` report.

### What the daemon does

Everything else: reading usage, choosing the account, switching, the settle time, waiting for the first
account back, spacing wakes, remembering handled notes and markers, and logging each decision. Several
sessions can hit a limit at once; the first one switches, and the rest find the new account has room.

### Codex sessions

For Codex, report `usage_limit` when your Codex client tells you the turn reached a usage limit, or
`completed` with the transcript path and the daemon finds Codex's limit marker. When an account became
usable since hotswap last continued the thread (a switch, a spent reset, a new login with room, or a
window's reset), the verdict is `continue` with `restart` on, at once: a running Codex process keeps
the login it started with, so start a new one, then send the message on the thread. `switched` says
whether the active account changed since the turn ended. A thread continues at most once each time an
account becomes usable (`done` with `nothing_to_do` otherwise), and not while every account is out
(`no_account_with_room`).

The daemon also watches Codex's rollouts in `$CODEX_HOME/sessions`, because Codex runs no hook for a
turn that fails at a usage limit. It may find your thread's limit there before your report arrives:
after a switch, your Codex process keeps the old login until you restart it, so its thread can fail on
the old account well after the switch. Hold the thread while your process runs it
([Holding a session](#holding-a-session)): without a hold, the daemon has Codex's own daemon continue
the thread, a second process driving the same thread as yours. A report of `usage_limit` still gets its
verdict. A report of `completed` then finds the limit handled, and gets `done`, and only an unheld
thread is continued by Codex's own daemon. So report `usage_limit` whenever your Codex client tells you
of one.

### How the hook client uses it

The hook client that Claude Code and Codex run is one more client of this request:

| Hook | `outcome` | `waits` | Exit code |
| --- | --- | --- | --- |
| `claude-code stop` | `completed` | on | 2 with the message on `continue`, else 0 |
| `claude-code stop-failure`, interactive or TypeScript SDK | `usage_limit` | on | 2 with the message on `continue`, else 0 |
| `claude-code stop-failure`, `claude -p` | `usage_limit` | off | 0 at once |
| `codex stop` | `completed` | off | 0 at once |

The TypeScript Agent SDK reports `CLAUDE_CODE_ENTRYPOINT=sdk-ts` for both string and streaming
input. Only an open input stream can reliably receive a delayed wake. If you supply a string prompt,
report `session.turn_ended` in your host with `HOTSWAP_HOOKS=off` and send the
`continue` message on the resumed session.

With `waits` off, the daemon answers `done` (`handed_off`) at once and follows up itself: a headless
session's exit code can't wake it, so the daemon leaves the wake for its next turn end and for the
session that started it; and a switch may quit the Codex app that ran the hook, so the daemon continues
the thread through Codex's own daemon. A session a connection holds is the exception: its turn end with
`waits` off gets `bad_request` ([Holding a session](#holding-a-session)).

## Signing in

A sign-in has three steps: `sign_in.begin`, then you run a command the daemon names, then
`sign_in.finish`. The login never passes through the API: the app writes it where the daemon reads it.

### `sign_in.begin`

```json client
{"type": "sign_in.begin", "app": "codex", "environment": {"set_variables": ["HOME", "PATH"]}}
```

The daemon saves the app's current login, then answers with the step:

```json daemon
{
  "type": "result",
  "result": {
    "type": "sign_in_started",
    "sign_in": "si-7f3a9c0e5b1d4e2a-1",
    "app": "codex",
    "expires_at": "2026-11-12T15:34:05Z",
    "step": {
      "type": "run",
      "program": "codex",
      "args": ["login"],
      "add_env": {"CODEX_HOME": "/Users/me/Library/Application Support/hotswap/sign-in/3c9e07a1d45b28f6"}
    },
    "warnings": []
  }
}
```

| App | Step |
| --- | --- |
| `claude-code` | `run`: `claude` `auth login`. |
| `codex` | `run` `codex login` with `CODEX_HOME` set to a private folder the daemon made for this sign-in. `codex login` must not see the current login, because it logs out of it first. |
| `claude-desktop` | `in_app`: the daemon quit the desktop app, removed its login from this machine without signing out, and reopened it at its sign-in screen. The person signs in there. When it couldn't reopen the app, `warnings` has `reopen_failed`, as for a switch. |

For `run`:

- `program` names the app's command, `claude` or `codex`. Run your own copy, including a bundled
  executable when you ship one. Older daemons can return an absolute path for Codex. You can use
  your own Codex executable for those replies too. Keep the arguments and environment below.
- Run it with your environment plus `add_env`, and without the variables of
  [`environment`](#environment).
- Run it where the person can follow it: a terminal, or a pane that shows its output and lets it open
  the browser. Wait for it to exit.
- On Windows, run it only when its file name is `claude` or `codex` ([Security](#security)).

Errors: `setup_problem`, `cannot_save_login` (hotswap couldn't save the current login, so it changed
nothing), `app_did_not_quit`.

### `sign_in.finish`

```json client
{"type": "sign_in.finish", "sign_in": "si-7f3a9c0e5b1d4e2a-1"}
```

```json daemon
{
  "type": "result",
  "result": {
    "type": "signed_in",
    "app": "codex",
    "account": {
      "key": "user-a91f/acct-77b0", "name": "side", "email": "side@home.example", "in_use": true,
      "expires_at": null, "signed_out": null, "renewal_failed": null,
      "usage": {"type": "unknown", "rate_limited_until": null}
    },
    "new_account": true,
    "warnings": [],
    "out": null
  }
}
```

- `claude-code`: the daemon saves the new login, trying for about three seconds to confirm whose it is.
- `codex`: the daemon reads the new login from the sign-in folder, refuses an API-key login
  (`api_key_login`), installs it as a switch, saves it, and removes the folder.
- `claude-desktop`: the daemon saves the app's new login. Call it once the person has signed in.
- `new_account` says whether hotswap didn't know the account before; signing in to a known account
  repairs its saved login.
- `out` is set when the account is already out. For `claude-code` and `codex`, the daemon reads the new
  account's usage as the sign-in finishes, and when it is out and auto-swap is on, switches to the
  account it would choose at a limit, before a turn fails there. `out` is `null` when the account has
  room, its usage is unknown, or the app doesn't auto-swap. The account stays saved either way, and
  `account` is its entry after the check, so `in_use` is `false` when the app moved off it. `warnings`
  holds what either switch couldn't bring back.

```json daemon
{
  "type": "result",
  "result": {
    "type": "signed_in",
    "app": "claude-code",
    "account": {
      "key": "user-5e2b/org-41f0", "name": "spare", "email": "spare@home.example", "in_use": false,
      "expires_at": "2026-12-16T15:20:11Z", "signed_out": null, "renewal_failed": null,
      "usage": {"type": "unknown", "rate_limited_until": null}
    },
    "new_account": true,
    "warnings": [],
    "out": {
      "back_at": "2026-11-12T20:40:00Z",
      "then": {"type": "switched", "to": {"key": "user-7d1c/org-41f0", "name": "work"}},
      "message": "claude-code: spare is out until 3:40 PM, so hotswap switched to work"
    }
  }
}
```

| `out` field | Meaning |
| --- | --- |
| `back_at` | When the account is back: the time its full windows reset; `null` when that is unknown. |
| `then` | What the daemon did: `switched` (with `to`, the account the app uses now), `auto_swap_off` or `no_account_with_room` (the app stays on the account), or `switch_failed` (with `message`; the app stays). |
| `message` | All of it in a line, for people. `hotswap <app> login` prints it after the account is saved. |
- `sign_in_unconfirmed` (with `app`) means the sign-in worked but the service hasn't confirmed the
  account yet; it shows up in `accounts.list` in a moment.

Errors: `no_such_sign_in`, `sign_in_failed` (the command left no login), `api_key_login`,
`account_unconfirmed`, and for `codex`, whose new login is installed as a switch, `app_did_not_quit`.

### `sign_in.cancel`

```json client
{"type": "sign_in.cancel", "sign_in": "si-7f3a9c0e5b1d4e2a-1"}
```

```json daemon
{"type": "result", "result": {"type": "sign_in_cancelled"}}
```

Ends the sign-in and removes its folder. Cancel when the person gives up or the command fails. A
sign-in also ends by itself:

- 30 minutes after it began, at `expires_at`;
- when another `sign_in.begin` for the same app starts; one that is refused leaves it as it was;
- when the daemon stops or restarts.

Sign-ins of different apps are independent. Once a sign-in has ended, `sign_in.finish` and
`sign_in.cancel` with its ID get `no_such_sign_in`.

Errors: `no_such_sign_in`.

No connection stays open while the step runs, and the daemon never needs your terminal: run the step
however suits you, in a terminal or a pane, and take as long as the person needs, up to `expires_at`.

## Events

### `events.subscribe`

```json client
{"type": "events.subscribe", "apps": null, "environment": {"set_variables": ["HOME", "PATH"]}}
```

`apps` limits the subscription to those apps' entries and events; `null` means every app.
`environment` judges the entries' setup problems, as for `accounts.list`.

The result has the run ID, the settings, and a snapshot read without `refresh`:

```json daemon
{
  "type": "result",
  "result": {
    "type": "subscribed",
    "run_id": "7f3a9c0e5b1d4e2a",
    "settings": {
      "auto_swap": {"default": true, "apps": [{"app": "claude-code", "on": true, "follows_default": true}, {"app": "codex", "on": true, "follows_default": true}]},
      "debug": {"log": false, "early_switch": {"type": "default"}, "overrides": false}
    },
    "accounts": {"as_of": "2026-11-12T15:04:05Z", "apps": []}
  }
}
```

Events follow on the same connection, each in an envelope:

```json daemon
{
  "type": "event",
  "seq": 1,
  "at": "2026-11-12T15:20:11Z",
  "event": {
    "type": "switched",
    "app": "claude-code",
    "from": {"key": "user-7d1c/org-41f0", "name": "work"},
    "to": {"key": "user-02aa/org-41f0", "name": "personal"},
    "trigger": "usage_limit"
  }
}
```

| Event | Fields | When |
| --- | --- | --- |
| `app_changed` | `entry` (an app entry) | Anything in the app's entry changed, including by time alone: a window reset, an account came back, the settle time ended, a reading stopped being recent or standing in. |
| `settings_changed` | `settings` | The settings changed. |
| `switched` | `app`, `from`, `to`, `trigger` | hotswap switched an app's account, or a sign-in through hotswap left the app on another account. `trigger`: `command` (including the switch after `accounts.reset`), `sign_in`, `usage_limit` (including the switch off a new login that is out, from a sign-in or one made in the app itself), `early_switch`, or `account_back`. `from` is `null` when hotswap didn't know the login before. |
| `account_saved` | `app`, `account` | hotswap saved an account it didn't know, from any sign-in, including one made in the app itself. |
| `signed_out` | `app`, `account`, `reason`, `message` | A saved login stopped working. |
| `account_back` | `app`, `account` | An account that was out has room again: by a new reading, or at its reset time. |
| `limit_hit` | `app`, `session_id`, `account`, `decision`, `reason` | A Claude Code session hit a usage limit. `decision`: `stay`, `switch`, or `wait`; `reason` is the log's wording. A Codex limit shows as `switched` with `usage_limit`. |
| `session_waiting` | `app`, `session_id`, `until`, `back_at` | A session waits for the first account back. |
| `session_resumed` | `app`, `session_id`, `account` | hotswap woke a session or continued a Codex thread. |
| `reset_spent` | `app`, `account`, `reset` | A client spent one of the account's banked resets: `reset` is its `{id, kind}`. |
| `daemon_stopping` | | The daemon is stopping; the connection closes next. |

`account`, `from`, and `to` are `{key, name}`; `limit_hit`'s `account` is `null` when hotswap doesn't
know the account the session was on. Sessions in events include every client's, so a GUI
can show terminal sessions waiting too. A login the app changes by itself, such as a sign-in in the app,
is no `switched`: the app's entry shows its new `active` account.

- **Keeping a copy.** Keep the snapshot, and replace an app's entry with each `app_changed`. The other
  events say what happened, for notifications and activity lists; you never need them to stay
  current.
- **Order.** `seq` counts this subscription's events from 1, and events arrive in that order. The
  events of one daemon step come together, all with the step's time in `at`: the events that say what
  happened first, then `settings_changed`, then the entries that changed, at most one per app. Events
  start with the step after the snapshot, which already shows the one before.
- **Slow readers.** The daemon never waits for you. It queues up to 256 messages per subscription;
  when the queue is full, it ends the subscription: nothing more is queued, and the connection closes
  once you have read what was.
- **Reconnecting.** Events aren't kept, and there's no resume. Subscribe again, and start from the new
  snapshot. A different `run_id` means the daemon restarted in between.
- **Cost.** An idle subscription costs the daemon its connection, and a wake at each moment an entry
  changes by time alone. Without subscribers the daemon sets no such timer.

## Errors

```json daemon
{
  "type": "error",
  "error": {
    "code": "no_account_with_room",
    "message": "claude-code: no other account can take over: home is out until 4 PM · spare is out until Tue 9 AM",
    "details": {"type": "no_account_with_room", "first_back_at": "2026-11-12T16:00:00Z", "any_signed_out": false}
  }
}
```

- React to `code`; show `message`, which is what the CLI prints. It can name a `hotswap` command.
- `details` is `null`, or an object whose `type` is the code and whose other fields depend on it.
- Codes are open: show the message for a code you don't know.

| Code | When | `details` |
| --- | --- | --- |
| `bad_request` | A message or field is malformed or missing. | `{field}` |
| `unknown_request` | The daemon doesn't know the request kind; it may be older than you. | |
| `unsupported_version` | You speak another API version. | `{api_version}`, the daemon's |
| `not_supported` | The app or option can't do this: `claude-desktop` auto-swap, resets, or sessions. An app this OS lacks has the setup problem `not_available` instead. | |
| `setup_problem` | The app's setup bypasses the saved login. | `{app, problem: {code, message}}` |
| `no_such_account` | No saved login of the app has that key or name; for `accounts.reset` without an app, no app has. | |
| `ambiguous_account` | `accounts.reset` without an app: the name is saved for both apps that spend resets. | `{apps}` |
| `resets_unknown` | The account's usage or banked resets can't be read now. | |
| `no_resets` | The account holds no banked resets. | |
| `no_such_reset` | No banked reset of the account has that id, or is of that kind. | `{kind, reset_id, resets}`: what was asked, and the account's resets |
| `reset_not_usable` | The reset, or every reset of the kind, can't be used now. | `{reasons, resets}` |
| `reset_refused` | The service answered the spend but spent nothing. | `{answer, reason}` |
| `reset_failed` | The spend request failed; check the account before trying again, as the reset may have been spent. | |
| `name_taken` | Another account of the service has that name. | |
| `signed_out` | The account's login no longer works; sign in to it again. | `{reason, email}` |
| `active_login` | Removing the login the app uses now. | |
| `too_few_accounts` | Choosing needs at least two saved logins. | |
| `no_account_with_room` | Every other account is out or signed out; the message says why for each. | `{first_back_at, any_signed_out}` |
| `app_did_not_quit` | The app didn't quit within 20 seconds; ask the person to quit it. | |
| `cannot_save_login` | The current login can't be saved, so nothing changed. | |
| `account_unconfirmed` | A Codex sign-in's account couldn't be confirmed; nothing was installed. | |
| `api_key_login` | Codex signed in with an API key; hotswap manages ChatGPT logins only. | |
| `sign_in_failed` | The sign-in's command left no login. | |
| `no_such_sign_in` | The sign-in ID is unknown, or the sign-in ended. | |
| `invalid_setting` | A setting's value is out of range. | |
| `shutting_down` | The daemon stopped before it answered: the request was waiting, or it didn't finish within the stop's 2 seconds. | |
| `internal` | Something failed inside hotswap. The message says what, such as `couldn't find the account`, and `hotswap.log` says why. | |

## Versions and compatibility

- **The API version** is one number, in both hellos. It changes only when something breaks. The daemon
  speaks one version; a client speaking another gets `unsupported_version`, with the daemon's version
  in `details`, and the connection closes. Tell the person which side to update.
- **Within a version, the API only grows:** new requests, new optional request fields, new fields in
  results, progress, and events, new kinds of progress, events, and errors, and new enum values.
- **Breaking** is anything else: removing or renaming a request, field, or value; changing a field's
  type or meaning; making an optional field required; or giving an existing request a new kind of
  result.
- **Capabilities** tell you what this daemon has. A request kind missing from them gets
  `unknown_request`. A field added later is listed as `<request kind>.<field>`; the daemon ignores
  fields it doesn't know, so send one only when it's listed.
- **Be a tolerant reader:** ignore fields, progress, and events you don't know, and treat every enum
  value as open.
- **hotswap's own CLI and hook client** follow the same rules. After an update, a running daemon from
  the older build keeps serving them as long as it has what they need; otherwise the CLI asks for
  `hotswap install`, which restarts the daemon.
- **A host that ships its own copy of hotswap** shares the home's one daemon, whichever binary started
  it. It never stops a daemon that the background service owns (`api endpoint` says `"service":
  "installed"`), since the service would start the installed copy again; when that daemon lacks what the
  host needs, tell the person to update the installed hotswap. With no service installed, a host may
  stop a daemon older than its own copy (`daemon.version`) with `daemon.shutdown`, then start its own
  with `api endpoint --start`.

## Security

- **Same user only.** On macOS and Linux the socket sits in a folder only the user can open. On
  Windows the pipe is owned by the user, open to the user alone, and closed to other machines.
- **No gates beyond that.** Any program running as the user can make every request: switch accounts,
  remove saved logins, start sign-ins, or stop the daemon. That's no more than it could do to the apps'
  login files directly. hotswap gates nothing further.
- **No secrets cross.** No message carries a token, cookie, password-store item, or `auth.json`. A
  subscriber learns account names, emails, and usage, which belong to the same user.
- **Windows pipe names are shared by every user.** Another user could create a pipe with the daemon's
  name while no daemon runs, and answer in its place. hotswap's own clients check the pipe's owner
  before they send anything. Node.js can't, so a Node host:
  - runs `hotswap api endpoint --start` just before it connects, and connects only when
    `owner_checked` is true;
  - runs a sign-in's `program` only when its file name is `claude` or `codex` (with `.exe` or `.cmd`).
- **The transcript path** you send is read by the daemon, last 200 KB only, for markers. Nothing of it
  comes back or is stored.
- **Your client name** goes into hotswap's log, cut to 64 characters, without control characters.

## A Node.js client

[`docs/examples/node/hotswap.mjs`](examples/node/hotswap.mjs) is a complete client in a few hundred
lines of plain JavaScript, for Node.js 20 or later, with no dependencies: Node's `net` reaches Unix
sockets and named pipes alike, and `child_process` runs `hotswap api endpoint --start`. A test runs it
against a sandbox daemon on macOS and Linux. Copy it, or read it as a guide for a client in another
language.

| Export | Does |
| --- | --- |
| `createClient({hotswap, client})` | A client of the daemon that the `hotswap` binary at that path reaches. `client` is the name and version for hotswap's log. |
| `client.request(kind, fields, {onProgress, signal})` | One request on its own connection. Resolves with its result, after passing any progress to `onProgress`; rejects with an `ApiError` (`code`, `message`, `details`). Aborting `signal` closes the connection, which cancels the request. |
| `client.listAccounts({apps, refresh, signal})` | `accounts.list` with this process's `environment`; resolves with the snapshot. |
| `client.subscribe({apps, onSnapshot, onEvent, onError})` | Follows events until the function it returns is called. Whenever the connection ends, it subscribes again, after a pause that doubles from half a second up to 30 seconds while it keeps failing, and `onSnapshot` gets the new snapshot. |
| `findEndpoint(hotswap)` | Runs `hotswap api endpoint --start` and returns the path or pipe name to connect to, refusing an endpoint whose owner wasn't checked. Each connection runs it first. |
| `environment(env)` | The `environment` field for the variables set in `env`, by name only. |
| `ApiError` | A refusal. The client also raises one itself, with the daemon's codes, when the daemon's hello shows another API version (`unsupported_version`) or lacks the request's kind (`unknown_request`). |

Using it:

```js
import { createClient, environment } from "./hotswap.mjs";

const hotswap = createClient({ hotswap: hotswapPath, client: { name: "example-app", version: "1.2.0" } });

// Accounts, refreshed because the person opened the panel.
const accounts = await hotswap.listAccounts({ refresh: true });

// A live copy: the snapshot, then each change to it.
let view;
const unsubscribe = hotswap.subscribe({
  onSnapshot: (subscribed) => {
    view = subscribed;
    render(view);
  },
  onEvent: (event) => {
    if (event.type === "app_changed") {
      view.accounts.apps = view.accounts.apps.map((entry) => (entry.app === event.entry.app ? event.entry : entry));
    } else if (event.type === "settings_changed") {
      view.settings = event.settings;
    } else {
      notify(event);
    }
    render(view);
  },
});

// A session of ours failed at a usage limit.
const verdict = await hotswap.request(
  "session.turn_ended",
  {
    app: "claude-code",
    session: { id: sessionId, transcript_path: transcriptPath, cwd },
    outcome: "usage_limit",
    environment: environment(sessionEnv),
  },
  { onProgress: showStatus, signal: stopButton.signal },
);
if (verdict.type === "continue") await session.send(verdict.message);
```

From a terminal, `node hotswap.mjs <hotswap> list`, `subscribe [<app>...]`, and
`request <kind> [<fields as JSON>]` print what the daemon answers, one line of JSON each.

- **Electron:** run the client in the main process, which has Node's `net`, and pass what the windows
  need to them; a window can't open the socket or the pipe.
- **Types:** `api/schema.json` describes every message. Generators such as `json-schema-to-typescript`
  turn it into TypeScript types, with each union discriminated on `type`.
