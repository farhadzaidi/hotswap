# hotswap: behavior spec

hotswap keeps several logins for Claude Code, the Claude desktop app, and Codex, and switches between
them. You sign in to each account once. After that, a switch is one command. For Claude Code and Codex,
hotswap also switches on its own when an account nears or hits its usage limit, and Claude Code
sessions that stopped at the limit continue on the new account. This is called auto-swap.

This file says what hotswap does. [architecture.md](architecture.md) says how it is built. The spec
guides the build. When the build is done, docs that describe the code as it is replace it.

Each requirement has an ID, such as `PICK-03`, for review and coverage tracking. IDs never appear in
code or test names.

## Contents

1. [Terms](#terms)
2. [Apps](#apps-app)
3. [Accounts and names](#accounts-and-names-acct)
4. [Saved logins](#saved-logins-login)
5. [Identifying the active account](#identifying-the-active-account-ident)
6. [Usage](#usage-usage)
7. [Banked resets](#banked-resets-reset)
8. [Choosing an account](#choosing-an-account-pick)
9. [Switching](#switching-switch)
10. [Signing in](#signing-in-signin)
11. [Signed-out and expired logins](#signed-out-and-expired-logins-out)
12. [Claude Code usage limits](#claude-code-usage-limits-limit)
13. [Waking sessions](#waking-sessions-wake)
14. [When every account is out](#when-every-account-is-out-wait)
15. [Early switch](#early-switch-early)
16. [Headless Claude Code sessions](#headless-claude-code-sessions-headless)
17. [Codex auto-swap](#codex-auto-swap-codex)
18. [Claude desktop app](#claude-desktop-app-desk)
19. [Remote Control](#remote-control-rc)
20. [Remote](#remote-remote)
21. [Commands](#commands-cli)
22. [The list](#the-list-list)
23. [Settings](#settings-set)
24. [Daemon and hook client](#daemon-and-hook-client-dmn)
25. [API](#api-api)
26. [Install, uninstall, doctor](#install-uninstall-doctor-inst)
27. [Secrets and privacy](#secrets-and-privacy-sec)
28. [Log](#log-log)
29. [Platforms](#platforms-plat)
30. [Performance](#performance-perf)
31. [Testing and the sandbox](#testing-and-the-sandbox-test)
32. [Assumptions about other tools](#assumptions-about-other-tools)
33. [Open questions](#open-questions)

## Terms

| Term | Meaning |
| --- | --- |
| App | A program whose login hotswap manages: `claude-code`, `claude-desktop`, or `codex`. |
| Service | The company that issues an account: Anthropic for `claude-code` and `claude-desktop`, OpenAI for `codex`. |
| Account | One identity at a service. Its **account key** is the account UUID plus the organization UUID for Anthropic, and the ChatGPT user ID plus the ChatGPT account (workspace) ID for OpenAI. |
| Name | The label you use for an account in commands, such as `work`. |
| Login | The credentials an app holds for one account. |
| Active login | The login an app uses now. Its account is the **active account**. |
| Saved login | A copy of a login that hotswap keeps, one per app and account. |
| Usage window | A usage-limit period: the 5-hour window and the weekly window. Each has a percentage used and a reset time. |
| Peak usage | The higher percentage of an account's two windows. |
| Banked reset | A reset an account holds and can spend later: it clears one or more of the account's usage windows at once. Anthropic lists them in grants, Codex as reset credits. |
| Out, low, ready | An account's usage status (see `USAGE-10`). |
| Has room | Not out, and the login works. |
| Reserve account | An account that is chosen only when every other account is out. |
| Auto-swap | Switching without a command, at or near a usage limit. |
| Settle time | How long after a switch every running Claude Code session takes to use the new login. |
| Wake | A message that tells a Claude Code session to continue its work. |
| Session | One Claude Code or Codex conversation. A **headless** session runs without a terminal UI (`claude -p` or an SDK run). |
| Daemon | The background hotswap process. It owns all state. |
| Hook client | The small hotswap process that Claude Code and Codex run as a hook. It passes the event to the daemon. |
| API | The messages that clients and the daemon exchange over the daemon's endpoint (`API`). |
| Client | A program that talks to the daemon through the API: a command, the hook client, or a host. |
| Host | Any other client, such as a GUI that shows accounts and usage, or an app that runs its own Claude Code or Codex sessions. |
| Verdict | The daemon's answer when a session's turn ends: continue, with a message for the session, or done. |
| Remote config | A second Claude Code config folder, signed in to one account that switches never touch (`REMOTE-01`). |
| Remote account | The account the remote config is signed in to, usually a reserve account. |
| Background session | A Claude Code session started with `claude --bg`, which Claude Code's own background process for its config runs without a terminal; `claude attach` shows it in one. |
| Remote session | A background session on the remote config with Remote Control on, so it stays in the Claude app across switches. |
| Local session | A session on Claude Code's own config, under whichever account is active. |
| Orchestrator | The remote session hotswap keeps running, which you open from the Claude app to run commands on the machine (`REMOTE-24`). |
| Shell hook | Lines a shell loads from its startup file that show a moved session again in its terminal at the next prompt (`REMOTE-32`). |

## Apps (`APP`)

- **APP-01** hotswap manages three apps, always shown in this order:

  | App | Covers | Service |
  | --- | --- | --- |
  | `claude-code` | Claude Code in a terminal, and its IDE extensions | Anthropic |
  | `claude-desktop` | The Claude desktop app: chat, Cowork, and the Code tab | Anthropic |
  | `codex` | The Codex CLI and the Codex app, which share one login | OpenAI |

- **APP-02** An app has a **setup problem** when its setup bypasses the saved login. hotswap then
  refuses to manage that app, and says why. The daemon judges each app's setup. Claude Code's variables
  matter where Claude Code runs, in a shell or a host, not in the daemon's environment, so a client
  passes the names of the variables that are set where it runs (`API-30`). A setup that can't be read
  counts as a problem too.
  - `use`, `next`, `reserve`, `rename`, `remove`, `reset`, and `login` refuse with one line:
    `<app>: <problem>. hotswap won't manage it until that's fixed.` A problem that makes the app absent
    has nothing to fix, so only `use`, `next`, `reset`, and `login`, which act on its live login, refuse
    it, with its absence line instead, and say it before they ask the daemon. `reserve`, `rename`, and
    `remove` change only hotswap's records, which outlive the app, so they go ahead (`INST-06`).
  - `list` and `doctor` show the problem (`LIST-08`, `INST-05`).
  - A hook judges its session's own environment instead (`LIMIT-05`).

  The problems:
  - `claude-code`: `CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY`, or
    `ANTHROPIC_AUTH_TOKEN` is set.
  - `claude-desktop`: the app is not installed at its configured location (`SET-06`).
  - `codex`: the top level of `$CODEX_HOME/config.toml` sets `cli_auth_credentials_store` to
    `"keyring"` (in either quote style). A table further down the file does not count. A missing
    `auth.json` is not a problem: `use` creates it.
- **APP-03** Each app has exactly one way to add an account (`SIGNIN`).
- **APP-04** Only `claude-code` and `codex` auto-swap. `claude-desktop` has no usage-limit hook, so
  you switch it with `use` or `next`.

## Accounts and names (`ACCT`)

- **ACCT-01** hotswap keys an account by its account key. The name is only a label.
- **ACCT-02** An account has one name across the apps of its service. An Anthropic account that is
  saved for both `claude-code` and `claude-desktop` has a single name. Names are unique within a
  service. An Anthropic account and an OpenAI account can share a name.
- **ACCT-03** A new account gets a name from its display name, or else from the part of its email
  before `@`, or else `account`. The name is lowercased and keeps only `a-z` and `0-9`. When the name
  is taken or reserved (`ACCT-09`), hotswap adds `2`, then `3`, and so on.
- **ACCT-04** A name may contain only letters, digits, `.`, `_`, and `-`. `rename` refuses any other
  name, a name that is already taken, and a reserved name (`ACCT-09`).
- **ACCT-05** The saved order is the order in which hotswap first saved each account. Ties in account
  choice follow it.
- **ACCT-06** `rename` changes the label for every app of the service. Saved logins, usage readings,
  reserve marks, and signed-out marks stay with the account.
- **ACCT-07** `hotswap <app> remove <name>` forgets that app's saved login for the account. The
  account itself goes when no saved login is left. hotswap refuses to remove the active login and says
  to switch to another account first. An absent app (`INST-06`) has no active login, so any of its saved
  logins can go, and what it left on disk isn't read.
- **ACCT-08** The reserve mark belongs to an app's saved login, not to the whole account.
- **ACCT-09** `list` is a reserved name, because `hotswap reset list` shows the banked resets
  (`RESET-17`): with an account named `list`, the command would be ambiguous. `rename` refuses it, and a
  new account whose name would be `list` is saved as `list2`. An account saved as `list` by an older
  hotswap keeps its name until it is renamed; `reset list` always means the view.

## Saved logins (`LOGIN`)

- **LOGIN-01** Before every switch and every sign-in, hotswap saves the outgoing active login with its
  newest tokens.
- **LOGIN-02** `claude-code` and `codex` renew their tokens while an account is in use, and the old
  refresh token then stops working. When the active login belongs to a saved account and its tokens
  differ from the saved copy, hotswap writes the active login over the saved copy:
  - `claude-code`: the access token or the refresh token differs.
  - `codex`: the content of `auth.json` differs.
  - `claude-desktop`: never. The app writes its files constantly, its files lag behind its memory
    while it runs, and changing accounts in it means logging out, which ends the session.
- **LOGIN-03** The daemon watches the login files and handles a change within about a second. Several
  changes inside that second are handled once:
  - `claude-code`: `~/.claude.json`, which Claude Code rewrites often and `/login` rewrites. Where
    Claude Code keeps its login in a file (`PLAT-02`), the daemon also watches that file.
  - `codex`: `$CODEX_HOME/auth.json`. That covers `codex login`, a sign-in in the Codex app, and Codex
    renewing its tokens.

  A login file whose folder doesn't exist yet is watched from the nearest folder that does, and from
  its own folder once that appears. On a change, the daemon saves an account it has not seen under a new name (`ACCT-03`), and refreshes
  the saved copy of a known account (`LOGIN-02`). If no login is left, it applies `OUT-01` or `OUT-02`.
  So you can sign in with an app's own command and still switch back later.
- **LOGIN-04** hotswap saves a new account only when it can confirm whose login it is:
  - `claude-code`: the token's account (`IDENT-01`) must match `oauthAccount` in `~/.claude.json`. The
    saved login then carries its own profile.
  - `claude-desktop`: the profile endpoint accepts one of its tokens.
  - `codex`: the `id_token` names a ChatGPT login (`IDENT-03`).
- **LOGIN-05** Sometimes hotswap can't identify the active login, such as an expired token it has
  never seen:
  - When the login's tokens match a saved copy, it counts as that account.
  - Otherwise, `use` and `login` go on without saving it and log that.
  - In that case auto-swap refuses to switch, because the switch would lose that login.
  - `claude-desktop login` refuses to clear the app's login (`SIGNIN-03`).
- **LOGIN-06** When a saved login's access token has expired, hotswap renews it with its refresh token
  before it uses the login. For `claude-code`, a token that expires within 60 seconds counts as
  expired. hotswap saves the renewed login before it makes any other call, because the old refresh
  token stops working.
- **LOGIN-07** hotswap never renews the login an app is using, because the app renews it itself. A
  saved login whose refresh token matches the app's current one counts as in use, even when hotswap
  can't name the active account. While its access token is expired, its usage reads as unknown.
- **LOGIN-08** A renewal that the token endpoint rejects (`400`, `401`, or `403`) means the login has
  expired (`OUT-01`). A rate limit, a server error, or a network failure is temporary and changes
  nothing.
- **LOGIN-09** A saved `claude-code` login holds three parts:
  1. `claudeAiOauth` from Claude Code's credential store (`PLAT-02`).
  2. `oauthAccount` from `~/.claude.json`.
  3. The Remote Control device enrollment for the account: `trustedDeviceToken` and
     `trustedDeviceEnrolledAfterRefusalAtMs`.

  To apply it, hotswap:
  - replaces `claudeAiOauth`;
  - replaces the enrollment keys when the saved login has them;
  - keeps every other key in the credential store, such as `mcpOAuth`, which belongs to the machine;
  - writes `oauthAccount` into `~/.claude.json` and keeps the rest of that file.

  When hotswap saves a known account while `~/.claude.json` names a different account (a stale copy
  that a running session wrote back), it keeps the `oauthAccount` from the account's saved login.
  Each login is always saved under its own account.
- **LOGIN-10** A saved `claude-desktop` login holds the `oauth:` entries of the app's `config.json`
  and the app's whole `Cookies` database.
- **LOGIN-11** A saved `codex` login holds the text of `auth.json`. hotswap accepts only ChatGPT
  logins (`auth_mode` is `chatgpt` and an `id_token` is present). It rejects API-key logins.
- **LOGIN-12** A login made in the app can land on an account that is already out, such as by
  Claude Code's `/login`, and the app's next turn would then fail at its limit. When the login watch
  (`LOGIN-03`) finds `claude-code` or `codex` on another account than hotswap last saw active, while
  auto-swap is on for the app and at least two logins are saved, hotswap reads that account's usage at
  once, which may reuse a recent reading (`USAGE-04`, `USAGE-05`). When the account is out and
  `PICK-01` chooses another account, hotswap switches to it as at a usage limit: it logs the switch
  (`codex: login changed, the active account is out (5h 100%): side -> work`) and sends `switched` with
  `usage_limit` (`API-43`). No turn failed, so it wakes nothing. Otherwise the app stays, and an out
  account that stays is logged. hotswap's own switches don't count as a new login, since each one records
  the account it switched to first, and neither do renewed tokens of the same account. While a sign-in
  through hotswap is under way for the app, its finish checks the new account instead (`SIGNIN-05`).

## Identifying the active account (`IDENT`)

- **IDENT-01** `claude-code`: hotswap asks the profile endpoint which account the access token belongs
  to. It keeps the answer, keyed by a SHA-256 hash of the token, for two days. It never trusts
  `~/.claude.json` alone, because running sessions write their own copy of that file back, and that
  copy can name a different account.
- **IDENT-02** `claude-desktop`: hotswap decrypts the app's `oauth:` entries (`DESK-04`). It reads the
  account and the organization from a token's cache key, which starts with
  `acct:<account>|<client>:<organization>:`, so it needs no network call to name the active account.
  Before it saves a login, it confirms the account with the profile endpoint.
- **IDENT-03** `codex`: hotswap reads the claims of the `id_token` in `auth.json`:
  - from `https://api.openai.com/auth`, it reads `chatgpt_user_id` (else `sub`) and
    `chatgpt_account_id` (else `tokens.account_id`);
  - from the claims themselves, it reads `email` and `name`.

  hotswap does not verify the token's signature. It only reads whom the token names.
- **IDENT-04** hotswap tries a profile call that fails on the network up to three times, waiting
  0.5 seconds and then 1 second between tries. It then reports that it couldn't reach the service.
  A rejected token means the account is unknown.

## Usage (`USAGE`)

- **USAGE-01** Anthropic usage: `GET https://api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1`
  with the bearer token, `anthropic-beta: oauth-2025-04-20`, and Claude Code's user agent,
  `claude-cli/2.1.322 (external, cli)`, as Claude Code sends it; the query asks for the banked resets too
  (`RESET-01`). hotswap reads two windows from the response:
  - `five_hour` becomes the 5-hour window, and `seven_day` becomes the weekly window;
  - `utilization` is the percentage used, and `resets_at` is the reset time.

  `claude-code` and `claude-desktop` each read with their own login. For the same account, the two
  apps can report different numbers.
- **USAGE-02** OpenAI usage: `GET https://chatgpt.com/backend-api/wham/usage` with the bearer token and
  `ChatGPT-Account-Id`. hotswap reads `rate_limit.primary_window` and
  `rate_limit.secondary_window`:
  - `used_percent` is the percentage used;
  - `reset_at`, in seconds, is the reset time;
  - a window whose `limit_window_seconds` is a day or less is the 5-hour window, and any other is the
    weekly window. The plan decides which windows exist.

  It reads the banked resets from the same response (`RESET-02`), and the account's plan from
  `plan_type`. The plan is part of the reading (`USAGE-04`–`USAGE-07`). Anthropic's usage response names
  no plan.
- **USAGE-03** Each read ends in one of four results:
  - **limits**: the windows, and the banked resets when they can be read (`RESET-03`);
  - **rate-limited until T**: a `429`, with T from `Retry-After`, or 300 seconds when it is missing;
  - **rejected**: a `401` or `403`, which means signed out (`OUT-01`);
  - **unknown**.
- **USAGE-04** hotswap reuses a reading less than 20 seconds old, unless the caller needs a fresh one.
  Many sessions hit a limit within the same minute, and the endpoint rate-limits each login after a
  few calls in a row.
- **USAGE-05** After a `429`, hotswap does not ask about that account until T passes. Until then, it
  uses the account's last reading if that reading is less than 10 minutes old. An older reading counts
  as unknown. hotswap logs each `429`.
- **USAGE-06** A read times out after 10 seconds. hotswap tries a timeout, a network error, or a failed
  response other than `401`, `403`, or `429` once more, after 2 seconds. If it still fails, hotswap
  logs the reason and falls back as in `USAGE-05`.
- **USAGE-07** hotswap keeps readings per app and account key, so a rename keeps them. They survive a
  daemon restart, so a restart doesn't cause a burst of calls.
- **USAGE-08** hotswap reads usage only when something needs it:
  - `list`;
  - `next`;
  - a usage limit;
  - a due early-switch check;
  - the end of the wait when every account is out;
  - a Codex thread continuation;
  - a new login: a finished sign-in (`SIGNIN-05`), or another account the login watch finds active
    (`LOGIN-12`).

  Nothing reads usage on a timer while nothing is happening.
- **USAGE-09** Some logins can't be read normally:
  - A saved `claude-code` login that can't be renewed reads as out, with the error "login expired".
  - A `claude-desktop` login with no unexpired token reads as unknown.
  - An active `codex` login whose access token has expired reads as unknown, without a call
    (`LOGIN-07`).
- **USAGE-10** An account's status:
  - **out**: a window is at 100% or more, and its reset time is in the future or unknown;
  - **low**: not out, and its peak usage is 80% or more;
  - **ready**: anything else.

  A window whose reset time has passed counts as usable again. Unknown usage counts as having room.
- **USAGE-11** Some Anthropic accounts have a weekly allowance of their own for the Fable model. hotswap
  reads it from the usage response's `limits` list:
  - Fable's allowance is the one entry whose `kind` is `weekly_scoped`, `group` is `weekly`,
    `scope.model.display_name` is `Fable`, and `scope.surface` is `null`, which covers every surface.
  - Its `percent` is the share of Fable's own allowance used, from 0 to 100, and `resets_at` its reset
    time, or `null`.
  - The `weekly_scoped_shares` entry whose `limit_index` is that entry's position in `limits` gives
    `allowance_percent_of_weekly`: how much of the whole weekly limit the allowance is, from 0 to 100.

  No such entry, more than one, or one whose percentage or reset time doesn't read leaves the reading
  without Fable. A share that is missing, given twice, or out of range leaves out only the share. The
  Fable reading is part of the reading (`USAGE-04`–`USAGE-07`). It never changes the account's status,
  its peak usage, or which account hotswap chooses.

## Banked resets (`RESET`)

An account can hold banked resets. Spending one clears some of the account's usage windows at once.
hotswap shows them in the list and spends one on request. It never spends one on its own.

- **RESET-01** Anthropic: the usage response's `cedar_ember` lists the account's grants when its
  `eligible` is `true`. hotswap reads from each grant:
  - its `id`, `type`, `label`, and whether it `gives_back_weekly`;
  - what it clears (`clears`, the service's names for windows, such as `five_hour`);
  - how many resets it holds (`resets_left`), and whether it is `paused`;
  - when it starts (`starts_at`) and ends (`ends_at`);
  - whether it can be used now (`usable_now`), why not (`unavailable_reason`), and whether it needs a
    limit to be used (`use_requires_limit`).
- **RESET-02** OpenAI: the usage response's `rate_limit_reset_credits` says how many credits the
  account holds (`available_count`) and how many apply now (`applicable_available_count`). When it holds
  any, hotswap lists them with `GET https://chatgpt.com/backend-api/wham/rate-limit-reset-credits`, with
  `USAGE-02`'s headers. It keeps each credit whose `status` is `available`, with its `id`, `reset_type`,
  `title`, and `expires_at`.
- **RESET-03** A missing or malformed inventory makes the account's resets unknown, never none. Its
  usage stays as read. An inventory is malformed when:
  - Anthropic: `cedar_ember` is missing or not eligible, `grants` isn't a list, or a grant lacks a
    string `id`, a boolean `paused`, or a whole `resets_left` of 0 or more, or has a start or end that
    isn't a time;
  - OpenAI: `available_count` isn't a whole number of 0 or more, or the credit list can't be read, or a
    credit lacks a string `id`, `reset_type`, or `status`, or has an `expires_at` that isn't a time.
- **RESET-04** The resets an account holds are counted as of now. A grant that is paused, holds none,
  hasn't started, or has ended counts for nothing. The resets are part of a reading, so they are kept
  and stand in with it (`USAGE-04`–`USAGE-07`).
- **RESET-05** Each reset has a kind, decided as Claude Code decides it:
  - a grant that gives back weekly usage is a **Fable** reset;
  - else its type names it: `session` is a **5-hour** reset, `weekly` a **weekly** one, and `full` and
    Codex's `codex_rate_limits` a **full** one;
  - else what it clears decides: the 5-hour window alone is a 5-hour reset, other windows alone a weekly
    one, and both or none a full one.

  Anthropic gives full and Fable resets the same type, `full`, so `gives_back_weekly` is what tells them
  apart. A full reset clears the 5-hour window, the whole weekly limit, and Fable's allowance; a Fable
  reset clears the 5-hour window and Fable's allowance, and gives back Fable's weekly use only. The label
  is kept as given and never decides the kind, and a type hotswap doesn't know is judged by what it
  clears.
- **RESET-06** Whether a reset can be used now:
  - Anthropic: when `usable_now` is `true`. Otherwise the reason is its `unavailable_reason`: `cooldown`
    (another reset was spent moments ago), `blocked_seven_day` (shown as blocked weekly: the weekly
    window is full), `needs_limit`, or another reason. Without a reason, it needs a limit, unless
    `use_requires_limit` is `false`.
  - OpenAI: a credit doesn't say. When every credit is of one kind and the applicable count is lower
    than the credits held, only that many can be used now, and the rest are not usable now.
- **RESET-07** For each kind, hotswap counts the resets and how many of them can be used now, and names
  why the others can't. The kinds go in this order: full, 5-hour, weekly, Fable.
- **RESET-08** `hotswap [app] reset <name> [<kind|id>]` spends one of the account's banked resets with
  the request the app itself sends:
  - `claude-code`: `POST https://api.anthropic.com/api/organizations/<organization>/reset_rate_limits`
    with `{"program": "cedar_ember", "grant_id": <id>, "request_id": <a new UUID>}`, `USAGE-01`'s
    headers, and `content-type: application/json`;
  - `codex`: `POST https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume` with
    `{"redeem_request_id": <a new UUID>, "credit_id": <id>}` and `USAGE-02`'s headers;
  - `claude-desktop`: refused. A reset belongs to the account, so the message says to run
    `hotswap claude-code reset <name>` where the account is saved for Claude Code.

  A spend may switch the app (`RESET-15`), so an app that isn't installed here is refused with its
  absence line (`INST-06`).
- **RESET-09** A spend names what it takes: a kind, or a reset's id. Without either, the command names
  the full kind, so `hotswap reset <name>` spends only a full reset. A Fable reset, or a reset of any
  other kind, is spent only when the command names it, by its kind (`full`, `5-hour`, `weekly`, or
  `fable`, in any case) or by its id. Nothing else spends one: not a host's request (`API-66`), and never
  the daemon on its own. Among the resets of the kind named, hotswap spends the one that can be used now
  and expires first; a reset with no end comes last.
- **RESET-10** Before it sends anything, hotswap reads the account's usage fresh (`USAGE-04`). It refuses
  when:
  - the usage or the resets can't be read now, including a rate-limited or standing-in reading;
  - the login is signed out (`SWITCH-02`);
  - the account holds no resets;
  - no reset has that id, or none is of that kind. The refusal lists the account's resets, and says
    how to spend another kind;
  - the reset, or every reset of the kind, can't be used now. The refusal names why, and lists the
    account's resets.
- **RESET-11** hotswap spends with the account's own login, as it reads usage: the app's active login
  when it is the account's, else the saved login, renewed first when its access token has expired
  (`LOGIN-06`, `LOGIN-07`).
- **RESET-12** hotswap never retries a spend, because a second request could spend a second reset:
  - a timeout, a network failure, or a server error says the reset may have been spent, and to check
    `reset list` before trying again;
  - a `401` or `403` says the service rejected the login, and a `429` to try again in a few minutes;
  - an answer that spent nothing (Anthropic's `result`, or Codex's `code`, other than `reset`) is
    refused with what the service said, such as `cooldown` or `not_limited`.
- **RESET-13** After a spend, hotswap drops the account's readings in every app it is saved on, so the
  next list reads each app again. A rate limit stays (`USAGE-05`). It then reads the app's usage once,
  logs `<app>: spent a banked reset (<id>) on <name>`, follows up (`RESET-15`), and says what happened as
  checklist lines:

  > `  ✓ Spent a full reset on work: cleared 5h and weekly`  
  > `  ✓ work now: 5h 0%, 7d 40% · 2 banked resets left`  
  > `  ✓ Switched claude-code to work: home was out`  
  > `  ✓ Waking 2 sessions that waited at the usage limit`

  Anthropic says what it cleared; Codex says how many windows it reset (`: reset 2 windows`).
- **RESET-14** `hotswap reset <name> [<kind|id>]` without an app spends with the app that can spend
  resets and has the account saved: `claude-code` or `codex`. A name saved for both is refused, naming
  both commands. A name saved only for `claude-desktop` gets `RESET-08`'s refusal. An app of the two
  that isn't installed here is left out, with its absence line as a note, and the other one spends
  (`INST-06`).
- **RESET-15** A spent reset gives the account room, and hotswap follows up as when an account comes back:
  - When the app's active account is out, hotswap switches the app to the account, as `use` does
    (`SWITCH-03`), and says so: `Switched <app> to <name>: <active> was out`. When the active account has
    room, or its usage is unknown, hotswap stays and says the reset is banked: `Stayed on <active>,
    which has room; <name>'s reset is banked for later`. When the account is the active one, there is
    nothing to switch. A switch that fails leaves the spend done, and says why as a warning line.
  - Every Claude Code session whose wait for the first account back (`WAIT-01`) is still on ends its
    wait at once, and the wait ends as `WAIT-02` says: the session wakes, after the settle time when the
    spend switched.
  - Every Codex thread that stopped at a limit and wasn't continued since continues (`CODEX-05`): the
    spend counts as the switch that thread was waiting for. That includes a thread continued before on
    the same account. A thread a client holds is left to its client (`API-80`), and doesn't count.

  It says how many sessions wake and how many threads continue, and leaves out a line for none.
- **RESET-16** `reset` and `reset list` show a refusal or a failure as a report, not as one `hotswap:`
  line: a `✗` headline in red; detail rows under it, lined up in columns, such as the account's resets
  (`RESET-17`); then a `Next:` line with what to run or do. Commands in it are dimmed, never in
  backticks. The command exits 1. For example:

  ```
    ✗ work has no full reset

        Fable   ×3   clears 5h and Fable weekly   expires Dec 10   usable now

      Next:  hotswap reset work fable
  ```

  A full reset that can't be used now says why in the headline: `work's full reset can't be used now
  (cooldown)`.
- **RESET-17** `hotswap [app] reset list [<name>]` shows the banked resets of every account, or of
  `<name>`, from the same snapshot as `list` (`API-32`), with its usage read fresh:
  - one section per service, as in `list` (`LIST-01`), with the accounts in the list's order;
  - one line per kind an account holds (`RESET-07`): the kind, `×<count>`, what it clears, the earliest
    end among them, and `usable now`, or why not, such as `cooldown`, or both counts when only some can
    be used (`1 usable now, 2 cooldown`). A reset that names no window, such as a Codex credit, reads
    `clears every window`. A column empty on every line takes no room;
  - the account's name on its first line, with its plan dimmed after it, by a readable name such as
    `Pro`, never the service's own id;
  - the columns lined up across every section.

  Accounts without resets, or whose resets are unknown, are left out. With none left, it says `No banked
  resets.`, or `<name> has no banked resets.`. A name no app has saved is a refusal (`RESET-16`).

## Choosing an account (`PICK`)

- **PICK-01** To choose the next account for an app (`next`, a limit, the end of a wait, a new login
  that is out), hotswap considers the app's other saved logins that have room. It ranks them in this
  order:
  1. Accounts that are not reserve accounts.
  2. The lowest peak usage.
  3. Known usage before unknown usage.
  4. Saved order, starting after the current account and wrapping around.

  When no other account has room, hotswap does not switch.
- **PICK-02** Choosing needs at least two saved logins for the app. Otherwise hotswap says:
  "Need at least 2 saved accounts. Log in to another account first."
- **PICK-03** A reserve account is chosen only when every other account is out. Among several reserve
  accounts, the one with the most room wins.
- **PICK-04** When every account is out, the first one back is the account whose full windows reset
  soonest. hotswap names that time in messages and uses it for `WAIT`.

## Switching (`SWITCH`)

- **SWITCH-01** `hotswap <app> use <name>` makes the account's saved login the app's active login.
  When the account is already active, hotswap says `<app>: already on <name>` and changes nothing.
  `use` and `next` refuse an app that isn't installed here with its absence line (`INST-06`).
- **SWITCH-02** hotswap refuses to switch to a signed-out account. It names the reason and says to run
  `hotswap <app> login` and sign in as that account's email.
- **SWITCH-03** A switch runs these steps in order:
  1. It stops what holds the login in memory: it quits the Claude desktop app or the Codex app if it
     is open.
  2. It saves the outgoing login (`LOGIN-01`).
  3. It writes the target login.
  4. It records the time of the switch.
  5. It brings back what it stopped: it reopens an app that was open, and restarts Codex's background
     daemon (`CODEX-03`).

  Step 5 always runs, even when an earlier step fails.
- **SWITCH-04** hotswap waits up to 20 seconds for an app to quit. If the app is still running, the
  switch fails with "The <app> did not quit. Quit it yourself and try again."
- **SWITCH-05** The success message is `<app>: switched to <name> (<email>) (5h 18%, 7d 40%)`,
  including the windows that are known. For `codex`, it adds that Codex sessions already running in
  a terminal keep the account they started with. When a step 5 action fails, hotswap prints a warning
  that says what to run, such as `codex app-server daemon restart`.
- **SWITCH-06** hotswap makes one switch at a time, across every command and hook.
- **SWITCH-07** `hotswap <app> next` switches to the account that `PICK-01` chooses. When every other
  account is out, it switches nothing and says: "Every other <app> account is [signed out or] at its
  usage limit. The first one is back at <time>."

## Signing in (`SIGNIN`)

- **SIGNIN-01** `hotswap claude-code login` signs in to another account:
  1. hotswap saves the outgoing login.
  2. It runs `claude auth login` in your terminal.
  3. It saves the new login. If the account is already saved, the new login replaces its saved copy,
     which repairs a saved login that stopped working.

  hotswap tries to confirm the new account up to six times, 0.5 seconds apart. If it can't, it says
  the sign-in worked but it couldn't confirm the account yet, and to run `list` in a moment.

  Signing in with Claude Code's own `/login` also works, because `LOGIN-03` saves the new login, and
  `LOGIN-12` checks whether it is out.
- **SIGNIN-02** `hotswap codex login`:
  1. hotswap saves the outgoing login.
  2. It runs `codex login` with `CODEX_HOME` set to a new, empty folder that the daemon makes in its
     data folder, whose `config.toml` sets `cli_auth_credentials_store = "file"` (`API-60`). `codex
     login` logs out of any login it finds first, which would end that account's session, so it must
     not see the current one.
  3. The daemon reads the new `auth.json` from that folder and rejects an API-key login.
  4. As one switch (`SWITCH-03`, `SWITCH-06`), it saves whatever is active now, installs the new
     login, and saves it. Another command may have switched while the browser was open.
  5. The daemon removes the folder.

  A sign-in made outside hotswap is saved through `LOGIN-03`.
- **SIGNIN-03** `hotswap claude-desktop login`:
  1. hotswap quits the app and saves its current login.
  2. It removes only the claude.ai cookies and the `oauth:` entries from this machine. It does not
     sign out, because signing out in the app ends that session on Anthropic's side, and a saved copy
     of it would then open at the sign-in screen.
  3. It reopens the app at its sign-in screen.
  4. It says: sign in to the next account in the app, then run `hotswap claude-desktop list` to save
     it.

  If hotswap can't save the current login, it refuses and changes nothing.
- **SIGNIN-04** The interactive sign-in runs in the client's own process, because it needs your
  terminal and browser, or a host's window. The daemon saves the outgoing login before it, and reads
  and saves the new login after it, so no login crosses the API (`API-21`). The CLI and hosts use the
  same steps (`API-59`–`API-65`). `login` refuses an app that isn't installed here with its absence
  line before it begins (`INST-06`), such as `codex isn't installed: …`. When the program the daemon
  names still isn't there to run, `login` cancels the sign-in and fails with the same line.
- **SIGNIN-05** A sign-in can land on an account that is already out, and the app's next turn would
  then fail at its limit. So when a `claude-code` or `codex` sign-in finishes, hotswap reads the new
  account's usage at once, which may reuse a recent reading (`USAGE-04`, `USAGE-05`). It reads the other
  accounts only when the new one is out, auto-swap is on, and at least two logins are saved. When the
  new account is out:
  - with auto-swap on and another account that `PICK-01` chooses, hotswap switches to that account as
    at a usage limit (`SWITCH-03`), and sends `switched` with `usage_limit`. No turn failed, so it wakes
    nothing;
  - otherwise the app stays on the new account.

  The account is saved either way. The result says the account is out, when it is back (the time its
  full windows reset), and what hotswap did:
  - `claude-code: syed3 is out until 3:40 PM, so hotswap switched to work`;
  - `claude-code: syed3 is out until 3:40 PM, and no other account has room, so hotswap stays on it`;
  - `codex: syed3 is out until 3:40 PM, and auto-swap is off, so hotswap stays on it`.

  A Codex sign-in that switches away quits and reopens the Codex app, and restarts its daemon, twice:
  once to install the new login, and once to leave it. A new account with room, or whose usage is
  unknown, stays, and sessions waiting at the usage limit decide again (`WAIT-06`). The desktop app
  doesn't auto-swap, so its sign-in reads no usage.

## Signed-out and expired logins (`OUT`)

- **OUT-01** hotswap marks an app's saved login as signed out, with the time and the reason, in these
  cases:
  - A usage read with it is rejected (`401` or `403` on an unexpired token), for any app.
  - A saved `claude-code` or `codex` login can't be renewed (`LOGIN-08`). The reason is "login
    expired".
  - `codex`: `auth.json` is removed, or left without tokens. Only logging out does that: **Log out**
    in the app, `codex logout`, and the start of `codex login`. hotswap marks the account it last saw
    active.
- **OUT-02** After a Claude Code `/logout`, no login is left. hotswap then reads usage with each saved
  `claude-code` login to find the one whose session ended, and marks it.
- **OUT-03** hotswap never reads usage with the active login's expired access token (`LOGIN-07`).
- **OUT-04** A signed-out login:
  - shows as signed out in `list`;
  - fails `doctor`;
  - is refused by `use` (`SWITCH-02`);
  - is skipped by `next` and auto-swap.
- **OUT-05** The mark clears when you sign in to the account again, or when a live usage read with the
  login works. A cached reading never clears it.
- **OUT-06** hotswap logs each new mark once: `<app>: <name> is signed out (<reason>); sign in to it
  again with hotswap <app> login`.

## Claude Code usage limits (`LIMIT`)

- **LIMIT-01** hotswap installs two Claude Code hooks (`INST-01`):
  - `StopFailure`, with matcher `rate_limit`, `asyncRewake`, and a 6-hour timeout. It runs when a turn
    fails at a usage limit.
  - `Stop`, with `asyncRewake` and a 6-hour timeout. It runs at every turn end.
- **LIMIT-02** A turn that reaches a usage limit does not always fail. Claude Code can instead add a
  note to the session and let the turn end normally. A `Stop` event counts as a usage limit only when
  the last 200 KB of the session's transcript has such a note:
  - the entry has `type` `user` and `isMeta` true;
  - its `usageLimitNote` is `wrap_up`, or, in an entry without a `usageLimitNote` hotswap knows, its
    string content starts with `[Usage limit reached`;
  - no later entry clears it: one whose `usageLimitNote` is `release`, or, without a `usageLimitNote`
    hotswap knows, whose content starts with `[Earlier usage-limit notes no longer apply`;
  - hotswap has not handled that note before (by its `uuid`, else its `timestamp`).

  The tag decides over the text, because Claude Code can take both notes' text from the server. A
  `near_limit` note neither counts nor clears: it says the 5-hour window is nearly used, so the account
  still has room. It runs the early check at once instead (`EARLY-06`). hotswap remembers handled notes
  for a day. Text that only quotes the note, such as tool output or a reply, does not count. A `StopFailure`
  also marks the session's latest note as handled.
- **LIMIT-03** On a usage limit, hotswap records a failure for the session and keeps failures for one
  hour. When auto-swap is on and at least two logins are saved, it reads live usage. Then it decides:

  | Condition | Result | Wake |
  | --- | --- | --- |
  | Auto-swap is off, or fewer than two logins are saved | Stay | No |
  | The active account is out or signed out, or hotswap can't identify it | Switch to the account `PICK-01` chooses. When no other account has room, wait (`WAIT`) | After the settle time, or when an account is back |
  | The active account has room, and the last switch was less than the settle time ago | Stay: the session was still on the previous login | After the settle time |
  | The active account has room, and this session failed twice on it after the settle time | Switch: the account hit a limit that the usage numbers don't show | After the settle time |
  | The active account has room otherwise | Stay | At once |

  "Live usage" may reuse a reading under 20 seconds old (`USAGE-04`). The first row that matches applies. So an active account that is out switches at once, even right
  after another switch. The last row makes the session try again on the same account. If that try
  fails too, the row above it applies, and hotswap switches. When that row finds no other account
  with room, the session stays without a wake. A switch that the hook can't make safely
  (`LOGIN-05`) is a stay without a wake, because a wake would only fail again.
- **LIMIT-04** The settle time is 35 seconds. Running Claude Code sessions re-read the login at most
  every 30 seconds, so a session that just failed can send its next request on the old login for up
  to 30 seconds after a switch.
- **LIMIT-05** A hook does nothing when the session's environment bypasses the saved login (`APP-02`).
  Neither does a host's session request whose `environment` names such a variable (`API-50`).
- **LIMIT-06** A hook never fails the session. An error goes to the log, and the hook exits 0.
- **LIMIT-07** hotswap logs every decision with the reason, for example:
  - `claude-code: limit hit on work, staying: the session was still on the previous login`;
  - `claude-code: limit hit, the active account is out (5h 3%, 7d 20%): work -> personal`.

## Waking sessions (`WAKE`)

- **WAKE-01** To wake a session, the hook exits with code 2 and writes the message to standard error.
  Claude Code passes the message to the session, which continues. A host gets the message in a
  `continue` verdict instead, and sends it to the session itself (`API-51`).
- **WAKE-02** A wake waits until the settle time after the last switch has passed. A switch that lands
  during the wait starts the wait again.
- **WAKE-03** hotswap wakes a session at most once every 30 seconds. Every failure in a burst asks to
  wake its session at the same moment.
- **WAKE-04** The wake message is:

  > [hotswap] A usage limit may have interrupted your last turn. Your current account, <name>, has
  > usage available. Continue the work you were doing when the limit hit. If you were running
  > subagents or coordinating other sessions that also stopped at the limit, tell them to continue
  > too. If nothing was interrupted, end your turn without replying.

- **WAKE-05** A wake that hotswap leaves for a session (`HEADLESS-03`) is delivered at that session's
  next turn end. It is delivered only if auto-swap is still on and the active account has room, and
  is dropped otherwise. Left wakes expire after one hour.

## When every account is out (`WAIT`)

- **WAIT-01** When the active account and every other account are out, the hook keeps running until the
  first account is back (`PICK-04`), plus one minute. When that is past the hook timeout less 5 minutes,
  it waits until then instead, so a new account or a switch in that time still wakes the session
  (`WAIT-06`); a reset after it is left to Claude Code's own automatic continue. When no account's reset
  time is known, it doesn't wait.
- **WAIT-02** At the end of the wait, hotswap reads usage again:
  1. If auto-swap was turned off meanwhile, it does nothing.
  2. If the active account has room, it wakes the session.
  3. Otherwise, if `PICK-01` chooses an account whose usage is known, it switches to it and wakes the
     session.

  Several sessions can wait at once. Only the first one switches, and the rest find the active
  account has room and wake. A banked reset spent during the wait ends it at once (`RESET-15`), and a
  change of login ends it early (`WAIT-06`).
- **WAIT-03** After a long wait, the active login's access token can be expired, so its usage reads as
  unknown. hotswap still wakes the session, but only when the active account is still the one that hit
  the limit and its own reset time has passed. A rejected login is not woken.
- **WAIT-04** A reserve account is used before waiting.
- **WAIT-05** In testing, Claude Code's own automatic continue stayed set after hotswap woke a session.
  hotswap can't cancel it.
- **WAIT-06** When Claude Code's login changes during a wait, every wait decides again, as `WAIT-02`
  says, without waiting for its time:
  - after any switch to another account: by hand, auto-swap, or another session's limit. The wake
    still waits for the settle time after the switch (`WAKE-02`);
  - after a login hotswap didn't switch to: a sign-in through hotswap (`SIGNIN-01`), or one in Claude
    Code, such as `/login` (`LOGIN-12`). The wait decides once the settle time has passed, so the
    sessions continue on the new login, unless its own time comes first.

  So signing in to a new account with room wakes the sessions waiting at the limit, on it. A wait that
  decides early and finds no account back goes on until its time, instead of ending without a wake.

## Early switch (`EARLY`)

A turn that fails at the limit can open Claude Code's `/rate-limit-options` menu, which holds the
session until you answer it. So hotswap switches before the active account reaches its limit.

- **EARLY-01** At a turn end, at most once every 5 minutes across all sessions of an app, hotswap reads
  the active account's usage. It reads the other accounts only when the active account is out, or at
  the early-switch percentage or more on either window. The endpoint rate-limits each login after a
  few calls, so the check stays this sparse.
- **EARLY-02** When the check reads the other accounts, it decides:
  - If the active account is out, it switches to the account `PICK-01` chooses.
  - If another account with room is below the percentage, it switches to the one with the most room
    among those.
  - It never moves to a reserve account.
  - It never moves away from a reserve account in use while that account has room.
- **EARLY-03** The turn ended normally, so an early switch wakes nothing. Sessions use the new account
  within 30 seconds.
- **EARLY-04** The early-switch percentage is 90%. It is part of auto-swap and has no setting of its
  own. A debug setting can change it to 50–99% or turn it off (`SET-04`).
- **EARLY-05** A usage-limit note that was handled earlier does not stop the check.
- **EARLY-06** When a Claude Code turn ends on a `near_limit` note (`LIMIT-02`) that hotswap has not
  handled, the check runs at once: it skips the 5-minute spacing and reads the active account fresh.
  The account is about to run out, and waiting for the spacing could let a turn fail at the limit
  first. The note counts once, and hotswap remembers it with the handled notes. With the early switch
  off (`EARLY-04`), the note changes nothing, since only an out account would move.

## Headless Claude Code sessions (`HEADLESS`)

- **HEADLESS-01** A session is headless when `CLAUDE_CODE_ENTRYPOINT` is `sdk-cli` in the hook's
  environment.
- **HEADLESS-02** Claude Code waits for a headless session's `Stop` hook, so exit code 2 makes the
  session continue. A headless session that ends its turn on the usage-limit note is handled like an
  interactive one.
- **HEADLESS-03** After a failed turn, a headless session's `StopFailure` exit code can't wake it, and
  the session usually exits. For a `StopFailure` in a headless session:
  1. The hook client hands the event to the daemon with `waits` off (`API-53`), and returns as soon as
     the daemon answers, which it does at once.
  2. The daemon finds which session started the headless one: the `CLAUDE_CODE_SESSION_ID` in the
     starting environment of the headless process (`CLAUDE_PID`) that is not its own ID. It reads
     this while the process still exists.
  3. The daemon applies `LIMIT-03`.
  4. When the result calls for a wake, the daemon leaves two wakes (`WAKE-05`): one for the headless
     session, in case it is still running, and one for the session that started it. It keeps one
     entry per headless session.
- **HEADLESS-04** The message for the session that started the headless one is:

  > [hotswap] A headless Claude session you started stopped at a usage limit: <id> (in <cwd>, at
  > <time>). Your current account, <name>, has usage available. If its work is unfinished, resume it
  > with `claude -p --resume <id>` or run it again.

  With several headless sessions, the message lists each one and uses `<session id>` in the command.
- **HEADLESS-05** A headless session that no Claude Code session started gets no message.

## Codex auto-swap (`CODEX`)

- **CODEX-01** hotswap installs a `Stop` hook in `$CODEX_HOME/hooks.json`, which has the same shape as
  Claude Code's settings. The entry has only `type` and `command`: no `asyncRewake` and no timeout. At each turn end, the daemon does nothing more unless one of these is true:
  - the early check is due (`EARLY-01`);
  - the last 200 KB of the session's transcript has a limit marker that hotswap has not handled. A
    limit skips the 5-minute spacing and reads the active account fresh.

  A **limit marker** is the entry Codex records when a turn reaches a usage limit: a whole JSON line
  with a `timestamp`, whose `payload.rate_limits.rate_limit_reached_type` has any value but `null`,
  such as `rate_limit_reached` or `workspace_member_credits_depleted`. Text that only quotes one does
  not count, and neither does a marker from an earlier turn (`CODEX-09`). A marker counts once: hotswap
  keys it by the thread and its `timestamp`, and remembers it for a day, so later turn ends over the
  same marker are ordinary turn ends. The `Stop` hook and the rollout watch (`CODEX-08`) share these
  records, so whichever sees a marker first handles it.

  The Codex hook client never waits for the check. It sends the event with `waits` off (`API-53`), and
  the daemon answers at once and runs the check afterwards, because a switch quits the Codex app, which
  can be the process that ran the hook. A host that runs Codex sessions waits for a verdict instead
  (`API-54`).
- **CODEX-02** When the active account is out, hotswap switches to the account `PICK-01` chooses. When
  it is at the early-switch percentage, hotswap switches as in `EARLY-02`.
- **CODEX-03** A `codex` switch:
  1. quits the Codex app if it is open;
  2. replaces `auth.json` (mode `0600`);
  3. restarts Codex's background daemon when it runs. The daemon is any process whose command line
     contains `app-server --listen unix://` and `--managed-daemon`, with any flags in between;
  4. reopens the app if it was open.

  The Codex app and its daemon read the login once, when they start. In testing, the daemon kept a
  revoked login for an hour until it restarted.
- **CODEX-04** Codex sessions already running in a terminal keep the account they started with. New
  Codex runs and the app use the new account.
- **CODEX-05** hotswap continues a Codex thread that stopped at a usage limit. It does so when the
  transcript shows the limit, and hotswap has switched to an account with room, or a banked reset was
  spent (`RESET-15`), since it last continued that thread:
  1. About 10 seconds after the switch, once the restarted daemon is up, hotswap runs
     `codex queue --thread <id> --message <wake message> --resume`. After a spent reset with no switch,
     no daemon restarts, so it runs at once.
  2. Codex's daemon runs the continued turn with the new login, whether the thread started in the app,
     a terminal, or `codex exec`. A terminal session that stopped at the limit doesn't show the
     continued work until `codex resume <id>`.
  3. If the command fails, the log says to run `codex resume <id>`.

  With no earlier continuation of the thread, any earlier switch counts, which covers a terminal
  session that stopped on the old account. hotswap continues a thread at most once per switch or spent
  reset, so a thread that fails on the new account too is left alone until the next one. After a spent
  reset, the threads that stopped at a limit and weren't continued since continue too (`RESET-15`),
  though no turn end of theirs is new. It continues nothing while every account is out or auto-swap is off. It remembers
  continued threads for a day. The message is the one in `WAKE-04`.

  hotswap never continues a thread a client holds (`API-79`, `API-80`): that client runs the thread in a
  Codex process of its own, which a second process continuing the thread would race. The client gets
  the continuation as its own turn end's verdict (`API-54`) instead.
- **CODEX-06** hotswap runs Codex commands with the first `codex` that works:
  1. the configured binary (`SET-06`);
  2. `codex` on `PATH`;
  3. the CLI bundled inside the Codex app.
- **CODEX-07** Codex runs a hook only after you approve its exact command. Codex records the approval
  in `config.toml` under `[hooks.state]`, in keys like `"<hooks.json path>:stop:0:0"`: the hook file, the
  event, and the hook's place. One
  approval covers every Codex account. hotswap's hook command never changes (`INST-02`), so a rebuild
  never asks again.
- **CODEX-08** Codex runs no `Stop` hook for a turn that fails at a usage limit, such as when the
  workspace is out of credits. The limit marker in the thread's rollout is then the only sign. So the
  daemon also watches the rollouts:
  - Codex writes each thread to `$CODEX_HOME/sessions/<year>/<month>/<day>/rollout-<time>-<thread
    id>.jsonl`, where the thread ID is a UUID. A thread keeps writing to the folder of the day it
    started.
  - The daemon watches `$CODEX_HOME/sessions` and every folder below it, or the nearest folder that
    exists until it appears (`LOGIN-03`). It gathers the files written for a second, then reads the
    last 200 KB of each rollout among them.
  - It acts on a rollout's latest limit marker when the marker is no more than 2 minutes old and not
    handled yet (`CODEX-01`). So a daemon start, or a rollout written again after a pause, never acts
    on an old limit.
  - It handles those markers as a `Stop` hook that found them, with `waits` off: one check with a fresh
    read (`CODEX-01`, `CODEX-02`), then each thread's continuation (`CODEX-05`). The guards are the
    same: nothing switches or continues while auto-swap is off or every account is out, and a thread
    continues at most once per switch.
  - A thread a client holds (`API-80`) is left to its client: its marker is handled and the check runs,
    but it isn't continued.
  - It logs `codex: thread <id> stopped at a usage limit without a turn end`.
- **CODEX-09** A limit marker counts only in the thread's latest turn. Codex records the start of each
  turn as an `event_msg` entry whose `payload.type` is `task_started`. A marker with such an entry after
  it in the tail belongs to a turn that is over: the thread ran again, so that limit no longer stops it.
  As with markers, only a whole entry counts, and text that quotes one doesn't. Both the `Stop` hook
  (`CODEX-01`) and the rollout watch (`CODEX-08`) apply this.

## Claude desktop app (`DESK`)

- **DESK-01** The app holds its login in memory and writes it back when it quits. A switch therefore:
  1. quits the app;
  2. saves the outgoing login;
  3. replaces the `oauth:` entries in `config.json` and the whole `Cookies` database, and removes
     `Cookies-journal`;
  4. reopens the app if it was open.

  Every cookie in the app changes, not only the claude.ai session.
- **DESK-02** `list` and `doctor` read the app's files while it runs. The newest cookies can still be
  in memory, so a login saved from a running app can be older than its current session. The next
  switch saves the login again after the app quits.
- **DESK-03** When the app has a login, is closed, and its cookies hold no claude.ai `sessionKey`,
  `list` and `doctor` note that chat is signed out. Without a login, "not logged in" already says it.
- **DESK-04** The app encrypts its `oauth:` entries with Electron's safe storage:
  - macOS (the `v10` format): AES-128-CBC with an IV of 16 spaces. The key is PBKDF2-HMAC-SHA1 of the
    "Claude Safe Storage" Keychain password, with salt `saltysalt`, 1003 iterations, and 16 bytes. The
    first read asks you to allow Keychain access.
  - Windows: see `PLAT-03`.
- **DESK-05** hotswap reads usage with the app's own unexpired tokens:
  - It tries tokens with the `user:profile` scope first, then the newest first.
  - When every unexpired token is rejected, the login is signed out.
  - When it has no unexpired token, its usage is unknown.

## Remote Control (`RC`)

Claude Code's Remote Control registers a session under the account Claude Code is signed in to. When
that account changes, Claude Code shuts down each running session's Remote Control for good. The Claude
mobile and desktop apps show one account at a time, so a switch takes your sessions off the phone. Remote
(`REMOTE`) keeps sessions in the app across switches.

- **RC-08** The Remote Control device enrollment is saved and restored with each account's login
  (`LOGIN-09`). Switching to another account and back keeps the enrollment.

`RC-01` to `RC-07` and `RC-09` to `RC-17` described turning Remote Control on and off by typing
`/remote-control` into terminals. hotswap no longer types into terminals; they are retired.

## Remote (`REMOTE`)

Remote keeps Claude Code sessions in the Claude app while hotswap switches the shared login. A **remote**
session runs on a second Claude Code config folder, signed in to one account that switches never touch,
with Remote Control on, so the Claude app reaches it. A **local** session runs on Claude Code's own
config, under whichever account is active. A remote session is a Claude Code **background session**
(`claude --bg`), which Claude Code's own background process runs without a terminal; `claude attach`
shows it in one. The **orchestrator** is a remote session hotswap keeps running, which you open from the
Claude app to run commands on the machine.

Moves never type into a terminal. A move stops the session and resumes its conversation as a background
session on the other config. An opt-in shell prompt hook then shows it again in the terminal it ran in.

| Command | What it does |
| --- | --- |
| `remote` | Whether remote runs, the remote and local sessions, their links, and how to attach to each (`REMOTE-10`). |
| `remote <session>\|all` | Make sessions remote (`REMOTE-12`). |
| `remote new <folder> [--title <title>]` | Start a new remote session in a folder (`REMOTE-29`). |
| `remote off [<session>]` | Make sessions local; with no session, every one, and stop the orchestrator (`REMOTE-14`). |
| `remote attach <session>` | Show a background session in this terminal (`REMOTE-31`). |
| `remote setup [<name>] [--folder <dir>] [--mode <mode>] [--title <title>]` | Set remote up on a saved account, or change the orchestrator's folder, mode, or title (`REMOTE-02`). |
| `remote remove` | Undo setup (`REMOTE-33`). |
| `init zsh\|bash\|fish\|pwsh` | Print the shell hook (`REMOTE-32`). |

### The remote config

- **REMOTE-01** The remote config is the folder `claude-remote` in hotswap's state folder (`PLAT-01`).
  Claude Code keeps a separate login per config folder, so hotswap's switches, which write Claude Code's
  own login, never reach it. Remote Control registers its sessions under the remote account, which
  therefore stays in the Claude app. hotswap reads the remote account from `oauthAccount` in the
  folder's `.claude.json`. The remote account stays in the rotation: when it is a saved reserve account,
  hotswap still switches Claude Code to it when every other account is out.
- **REMOTE-03** Setup mirrors your Claude Code setup into the remote config. Without it, a session there
  would miss its conversations, settings, and trusted folders:
  - It links `projects` to `~/.claude/projects`, which holds conversations and memory. A session
    resumes in either config only because both share it. Setup is refused while the remote config has
    a `projects` folder of its own.
  - It links `CLAUDE.md`, `skills`, `agents`, `commands`, and `plugins` when they exist. An entry the
    remote config already has as its own stays, and setup names it.
  - It writes `settings.json` from `~/.claude/settings.json`, without hotswap's hooks, plus the remote
    hooks (`REMOTE-16`). When your default mode or the orchestrator's mode is `bypassPermissions`, it
    sets `skipDangerousModePermissionPrompt`.
  - It copies into the remote config's `.claude.json` the trusted folders
    (`projects.<path>.hasTrustDialogAccepted`) and `mcpServers` from `~/.claude.json`, and sets
    `hasCompletedOnboarding` and `remoteDialogSeen`, which accepts the Remote Control consent screen
    ahead of time. Every other key, such as its sign-in, stays.
  - A file it would write with the same contents stays untouched.
  - On macOS and Linux a link is a symbolic link. On Windows, which needs a privilege for those, a
    folder is linked with a directory junction and a file with a hard link.

  The daemon mirrors again each time it starts while remote is set up, so installing a new build
  refreshes the mirror (`INST-01`). `remote new` mirrors again before it checks its folder's trust.
- **REMOTE-07** Every `claude` that hotswap runs for remote runs without the variables a Claude Code
  session passes to the processes it starts: `CLAUDECODE`, `CLAUDE_CODE_CHILD_SESSION`,
  `CLAUDE_CODE_SESSION_ID`, `CLAUDE_CODE_MESSAGING_SOCKET`, `CLAUDE_CODE_MESSAGING_TOKEN`,
  `CLAUDE_CODE_SESSION_ATTENDED`, `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_EXECPATH`, `CLAUDE_PID`,
  `CLAUDE_CODE_BRIDGE_SESSION_ID`, and `CLAUDE_EFFORT`. On the remote config it sets `CLAUDE_CONFIG_DIR`
  to the remote config; on your own config it removes `CLAUDE_CONFIG_DIR`. A `claude` started with those
  variables takes itself for a child session: it stops saving its transcript, and resume breaks.
- **REMOTE-22** Claude Code runs every background session of a config under one background process of
  that config, which starts with the first `claude` that needs it and keeps that `claude`'s environment.
  Each background session takes its environment from that process, not from the command that started
  it. hotswap starts the process itself, by running `claude` with the environment of `REMOTE-07`, so no
  session inherits a session's variables.

### Setting up

- **REMOTE-02** `hotswap remote setup [<name>] [--folder <dir>] [--mode <mode>] [--title <title>]` sets
  remote up on the saved `claude-code` account `<name>`, and keeps its choices in `settings.json` under
  `remote` (`SET-07`):
  - **folder:** where the orchestrator works. The command's folder the first time, else the one kept.
  - **mode:** the orchestrator's permission mode, one of `acceptEdits`, `auto`, `bypassPermissions`,
    `default`, `dontAsk`, and `plan`. Your own `permissions.defaultMode` in `~/.claude/settings.json` the
    first time, else `default`.
  - **title:** the orchestrator's name in the Claude app, `Remote orchestrator` unless given.

  It refuses your home folder, where Claude Code never saves folder trust, and a folder that Claude Code
  doesn't trust: neither it nor a folder above it has `hasTrustDialogAccepted` under `projects` in
  `~/.claude.json`. Running it again is safe. `--folder`, `--mode`, and `--title` change only those
  choices and never sign in.
- **REMOTE-04** The remote account:
  1. While the remote config isn't signed in, setup needs `<name>`, a saved `claude-code` account.
     Without one, or with a name hotswap hasn't saved, it lists the saved accounts with each reserve
     account marked, and an example command with a reserve account when there is one.
  2. An account that isn't a reserve account needs a confirmation first. setup says what a reserve
     account is and how to make one, and asks `Use <name> for remote anyway? [y/N]`. No, Enter, or no
     terminal changes nothing.
  3. setup says `Sign in as <email> (<name>) in the browser window that opens.`, then runs `claude auth
     login --email <email>` in its terminal with the environment of `REMOTE-07`, which fills the email in
     on the login page. Without a terminal it says to run setup in one. hotswap never sees that login
     (`SEC-01`).
  4. After the sign-in it compares the account that signed in with `<name>`. When they differ, it signs
     the remote config out (`claude auth logout`, and the login Claude Code keeps for that folder in the
     password store), starts nothing, and names the account it expected and the one it got.
  5. A sign-in cancelled with Ctrl-C, or that `claude auth login` ends with an error, says it was
     cancelled and how `claude auth login` ended. When `claude` can't run, it says the sign-in failed and
     why. One that ends without a login says it didn't complete.
  6. A first setup that doesn't end signed in to `<name>` keeps no remote settings and removes the remote
     config folder.
  7. Once the remote config is signed in, a name is optional. The signed-in account's name works like no
     name. Another account is refused: setup changes nothing, shows the signed-in account and the one
     asked for, and says to run `remote remove`, then `remote setup <name>`.
- **REMOTE-05** Once the remote config is signed in, setup keeps the settings and starts the
  orchestrator when it doesn't run, or restarts it when its folder, mode, or title changed
  (`REMOTE-25`). It prints a checklist (`REMOTE-34`):
  - `Account`: `<email> (<name> · reserve)`, with `, not a reserve account` and a warning mark for a
    saved account that isn't one;
  - `Remote config`, as a warning, when it keeps its own entries (`REMOTE-03`);
  - `Orchestrator`: `"<title>" in <folder>, <mode> mode · <state>`, where the state is `starting`,
    `restarted`, `connecting`, or `connected`, and `, new conversation` when it started one;
  - after a first setup, `Next:` and `in the Claude app (<email>), open "<title>" in the Code tab`, then
    how to change the folder, mode, or title, dimmed.

### The orchestrator

- **REMOTE-24** The orchestrator is a background session on the remote config. hotswap starts it once
  per conversation: `claude --bg --remote-control <title> --name <title> --permission-mode <mode>
  --append-system-prompt <job> <message>`, in its folder. Both names are the same text, since Claude
  Code keeps only `--name` for its later starts. The first message asks it to reply only `ready`.
  hotswap records the session's background job ID from `claude`'s output, `backgrounded · <job ID>`, and
  finds the orchestrator by that job ID and its process, never by name.
- **REMOTE-25** Its job is a short text: what the orchestrator is for; the hotswap commands it runs
  (`hotswap remote`, `hotswap remote <session>`, `hotswap remote off <session>`, `hotswap remote new
  <folder>`); to reply in one or two lines, with the link when there is one, relaying hotswap's own words
  when it reports a problem; and what it must never do: stop itself, run `hotswap remote off` without a
  session, or run `hotswap remote remove`. Claude Code keeps a background conversation's system prompt
  from its first start, so the job is fixed per conversation. hotswap keeps a hash of the job with the
  conversation. A new folder or a changed job starts a new conversation, and hotswap stops the old one
  and removes its job record (`claude rm`); the conversation itself stays. A changed mode or title stops
  it, removes its job record, and resumes the same conversation with the new flags.
- **REMOTE-26** hotswap restarts the orchestrator with `claude --bg --resume <id> <message>` and no
  other flags: Claude Code then wakes the same session with the flags it was started with, Remote Control
  and its name included. With any flag, Claude Code would start a copy under a new ID. hotswap never
  removes the job record of a conversation it keeps. It restarts the orchestrator when:
  - its process is gone: after 10 seconds, doubling for each run in a row that ended within a minute of
    its start, up to 5 minutes. The message asks it to finish an answer it was writing, or else to reply
    only `ready`;
  - it has had no Remote Control connection for 2 minutes, or 15 minutes while busy: it is stopped first,
    with the same message;
  - the machine slept, seen as a check more than a minute late: once it is idle, the same way;
  - its usage limit reset (`REMOTE-17`): once it is idle, with the message `[hotswap] The usage limit on
    this account has reset. If a message went unanswered because of the limit, answer it now. Otherwise
    reply only: ready.`
- **REMOTE-27** While the orchestrator should run, the daemon checks it once a minute (`DMN-07`). It
  should run from setup or a move until `remote off` without a session stops it, or `remote remove`
  forgets it. The daemon logs each start and restart with its reason, and its link,
  `https://claude.ai/code/<bridgeSessionId>`, when it first connects.
- **REMOTE-28** When Claude Code's background process for a config ends, every background session of
  that config ends within about a minute, unless a `claude` command starts the process again in time.
  So while the orchestrator should run, the daemon checks both configs every 15 seconds. When a config
  has background sessions running and the process named in its `daemon.status.json` (`supervisorPid`)
  doesn't run as `claude`, the daemon runs `claude agents --json` there (`REMOTE-07`), which starts the
  process again. It logs that it did. The orchestrator's own check restarts the orchestrator if it ended
  anyway.

### Sessions

- **REMOTE-11** The remote sessions are the remote config's session status files with `kind` `bg`
  whose process runs as `claude`, apart from the orchestrator. The local sessions are those of your own
  config with `kind` `interactive` or `bg` whose process runs as `claude`. A background session's file
  has its job ID (`jobId`); its process is a generic `claude` with no session flags, so its start time
  tells it from a later process (`REMOTE-21`).
- **REMOTE-10** `hotswap remote` shows one of three states:
  - **Running:** a `REMOTE` heading, `reachable from the Claude app · <email> (<name> · reserve)`, then
    the orchestrator and each remote session, one row each: a dot, the name, `connected` or `connecting`,
    and the short ID, or for the orchestrator its folder and mode. A connected session has its link on
    the next line. Each remote session has its attach command on a line of its own. Without remote
    sessions, a dim line says `hotswap remote <session>` or `hotswap remote new <folder>` adds one.
  - **Set up, stopped:** the same, with the orchestrator `set up, stopped` and `hotswap remote <session>
    starts it again`.
  - **Not set up:** `! Remote isn't set up`, with `Next:  hotswap remote setup <name>` in the folder the
    orchestrator should work in. A remote config that isn't signed in counts as not set up.

  When local sessions run, a `LOCAL` heading, `not reachable from the Claude app · hotswap remote
  <session> makes one remote`, lists them, one per line, with the attach command of each background one.
  Without the shell hook in the command's shell (`REMOTE-32`), a dim last line says how to add it.
- **REMOTE-12** `hotswap remote <session>|all` makes local sessions remote, named as `REMOTE-35` says.
  It starts the orchestrator when it doesn't run. Each session, all at once:
  1. A session that waits on a prompt is skipped: stopping it would lose the question.
  2. A session with no conversation yet (no `<id>.jsonl` under `~/.claude/projects`) is skipped: Claude
     Code can't resume it in the background, nor give a background session a chosen ID.
  3. hotswap reads its permission flags: `--dangerously-skip-permissions`,
     `--allow-dangerously-skip-permissions`, and `--permission-mode <mode>` (or `=<mode>`). An
     interactive session's come from its command line; a background session's from the flags its job
     record saved (`respawnFlags` in `<config>/jobs/<job ID>/state.json`).
  4. It queues an attach for each terminal that shows the session (`REMOTE-30`), before anything stops.
  5. It stops the session: an interactive one with SIGTERM, then SIGKILL after 10 seconds; a background
     one by stopping its attach clients the same way, then with `claude stop <job ID>`, then by signal
     when it still runs 10 seconds later. It confirms the process exited (`REMOTE-21`): Claude Code
     starts a copy of a conversation that a running process still has open. A session that doesn't exit
     is skipped with `it did not stop`. A stopped background session's job record is removed
     (`claude rm`).
  6. It removes any job record the remote config has left for the session, since with one, a resume
     with flags starts a copy.
  7. It resumes the session on the remote config: `claude --bg --resume <id> --remote-control <name>
     --name <name> <flags> <message>`, in the session's folder (`REMOTE-07`). `<name>` is the session's
     name, or its short ID.
  8. It waits up to 60 seconds for the session's status file on the remote config, with a
     `bridgeSessionId`.

  The results are `now remote`, with the link; `skipped: <why>`; `now remote, but Remote Control did not
  connect`; `stopped, but it did not start again; run claude --resume <id> to continue it`; and, when
  `claude` itself can't run, `stopped, but hotswap couldn't run claude to move it; run claude --resume
  <id> to continue it`. A session that is remote now also gets its attach command, unless its terminal
  claimed the queued attach already (`REMOTE-30`). The daemon carries the move out, so a command that
  runs inside a session can move that session: the command ends with it, and the log and the events
  still get the result.
- **REMOTE-13** The continue message is:

  > [hotswap] hotswap stopped this session to move it to another account. Continue what you were
  > doing. If you had background work running, check whether it finished, and restart it if needed.

  Unsent text in the session's input box is not carried along.
- **REMOTE-14** `hotswap remote off [<session>]` makes remote sessions local, each as `REMOTE-12` does
  with these differences:
  - it stops the session on the remote config and removes its job record there;
  - Claude Code reconnects a resumed session to the Remote Control session its transcript or job record
    names last. So, with the job record gone, hotswap appends the record that `/remote-control` →
    "Disconnect this session" writes, `{"type":"bridge-session","sessionId":"<id>","bridgeSessionId":"",
    "lastSequenceNum":0}`, to the session's transcript, and the session resumes with Remote Control off;
  - it resumes it on your own config without `--remote-control`: `claude --bg --resume <id> --name
    <name> <flags> <message>`, and waits for its status file there;
  - the result is `now local`.

  Without a session, it makes every remote session local, then stops the orchestrator and its checks.
  The orchestrator's conversation, its job record, the remote config, and its sign-in stay; a move or
  `remote setup` starts it again. Run inside the orchestrator (`REMOTE-36`), it leaves the orchestrator
  running and says so. The orchestrator can't be named: hotswap keeps it running.
- **REMOTE-29** `hotswap remote new <folder> [--title <title>]` starts a new remote session in
  `<folder>`: `claude --bg --remote-control <title> --name <title> --permission-mode <mode> <message>` on
  the remote config, with the orchestrator's mode. The title is the folder's name unless given. It
  refuses a folder that isn't one, and a folder the remote config doesn't trust after the mirror
  (`REMOTE-03`), since the trust prompt would wait where nobody sees it. It waits up to 60 seconds for
  the session to connect, then prints `<title> (in <folder>): new remote session` with its link and its
  attach command. It works inside the orchestrator.
- **REMOTE-21** hotswap signals a process only while its pid still runs the process hotswap chose. When
  it chooses a session, or a session's attach client, it reads the process on its pid: its command line
  and when it started. Right before each signal, it reads them again:
  - the same command line and start time: the pid still runs it, and gets the signal;
  - no process, or another one: the process is gone, and a new one took its pid. It counts as stopped,
    and hotswap forgets the pid and never signals it;
  - when the process can't be read, it gets no signal, and counts as not stopped.

  The start time is what tells a reused pid apart: a session started as plain `claude`, and every
  background session, has the same command line as the next one.
- **REMOTE-35** A command names a session by its Claude Code session name, or else by the start of its
  ID, among the sessions it acts on: local ones for `remote <session>`, remote ones for `remote off`, and
  background ones of either config for `remote attach`. A name that matches several is refused with each
  one's `<name> (<short id>)`, or its short ID alone when it has no name, and "use more of the ID". A
  name that matches none is refused with the running sessions.
- **REMOTE-36** A command runs inside the orchestrator when the orchestrator's process is among the
  command's parent processes. The client sends its own pid for that check.

### Back in the terminal

- **REMOTE-30** A move queues an attach for each terminal that shows the session: the terminal of an
  interactive session's process, or of each `claude attach` process of a background session (`claude
  attach <job ID>` or `claude attach <name>`). Its **terminal key** is the process's tty without `/dev/`,
  each `/` as `_` (`ttys004`, `pts_3`). On Windows, which has no tty, it is `pid-<pid>` of the process's
  parent, the shell that started it.
  - The daemon queues the attach before it stops anything: the shell shows its prompt the moment the
    process exits, and the hook looks only then.
  - A queued attach is a file, `attach/<key>` in hotswap's state folder, which the shell hook checks
    for, and the session it names, which only the daemon knows.
  - It ends 2 minutes after it was queued, when a terminal claims it, or when the move doesn't start the
    session. So a tty that a new terminal reuses later never fires it. The daemon removes every queued
    attach when it starts.
  - A claim waits until the move has started the session, then gets its attach command. A claim of an
    attach whose move failed gets nothing, with the move's result.
- **REMOTE-31** `hotswap remote attach <session>` shows a running background session of either config
  in this terminal: `claude attach <job ID>`, with the environment of `REMOTE-07` for its config. Ctrl+Z
  detaches and leaves the session running; so does closing the terminal. The shell hook runs `hotswap
  remote attach --queued <key>`, which claims the attach queued for its terminal, waits for it, and does
  nothing when none is queued.
- **REMOTE-32** `hotswap init zsh|bash|fish|pwsh` prints the shell hook for that shell, to load from its
  startup file, such as `eval "$(hotswap init zsh)"` in `~/.zshrc`. hotswap never edits a shell's startup
  files; `remote`, a move's result, and `doctor` say how to add the line. The hook:
  - works out its terminal key once, when it loads;
  - before each prompt, checks only whether `attach/<key>` exists, so a prompt costs no process;
  - when it does, runs `hotswap remote attach --queued <key>`;
  - sets `HOTSWAP_SHELL_HOOK` to the shell's name, which `doctor` and `remote` look for.

  The hook runs only at a prompt, so a session moved while its shell sat at a prompt shows again after
  the next command; its attach command still works.

### Removing remote

- **REMOTE-33** `hotswap remote remove` undoes setup:
  1. It makes every remote session local (`REMOTE-14`). While one stays remote, such as one that didn't
     stop, it stops there, removes nothing else, and says why.
  2. It stops the orchestrator, removes its job record, and forgets it.
  3. It waits up to 15 seconds for the remote config's Claude Code background process to exit, so
     nothing writes into the folder after it is gone. When it doesn't, it removes nothing else.
  4. It signs the remote config out with `claude auth logout`, and removes the login Claude Code keeps
     for that folder in the password store.
  5. It deletes the remote config folder, the remote settings, and the remote state. Deleting the folder
     removes its links, not what they point to, so your conversations stay. It never deletes a folder
     that holds `~/.claude`.

  It also cleans up a remote config that never signed in. It refuses to run inside the orchestrator,
  which it would stop.

### What remote commands print

- **REMOTE-34** Every refused or failed remote command exits 1 and prints a checklist failure: a `✗`
  headline, detail rows aligned in columns, commands dimmed and never in backticks, and a `Next:` line
  with each step aligned under the first. `remote <session>`, `remote off`, `remote new`, and `remote
  remove` print one `✓` or `✗` line per session, `<name> (<short id>): <result>`, or the short ID alone
  for a session without a name, with its link and its attach command dimmed on lines under it, and exit 1
  when any session failed. Colors appear only on a terminal, without `NO_COLOR`, from the list's palette
  (`LIST-09`).

### The remote account's limit

- **REMOTE-16** The remote config's `settings.json` holds two hooks:
  - `StopFailure`, with matcher `rate_limit`, running `hotswap hook claude-code remote-stop-failure`;
  - `Stop`, running `hotswap hook claude-code remote-stop`.

  Neither has `asyncRewake` or a timeout: the hook client sends `session.turn_ended` with `remote` on and
  `waits` off (`API-49`), and exits at once. hotswap's switching hooks are not in the remote config, so
  a limit there never switches the shared login, and `LIMIT-05` doesn't apply to these hooks.
- **REMOTE-17** The daemon counts a remote turn end as the remote account's limit when it is a
  `StopFailure`, or a `Stop` whose transcript ends on a usage-limit note hotswap has not handled
  (`LIMIT-02`). Then:
  1. The daemon reads the remote account's usage fresh. A reading with room means a short rate limit:
     nothing moves, and the log says so.
  2. When the turn was the orchestrator's, the daemon notes when the limit resets: when the reading's
     first window is back, or 5 hours later when it can't tell. The orchestrator restarts then
     (`REMOTE-26`).
  3. When remote sessions run, it makes them local, as `remote off` does, including those waiting on a
     prompt such as the usage-limit menu, at most once in 2 minutes. It counts a move-back toward that
     only when it had sessions to move. The orchestrator stays.
  4. It logs `claude-code: remote: the remote account reached its usage limit in session <id>; making
     the remote sessions local`, then each session's result.

### Hosts

- **REMOTE-18** A host that runs its own Claude Code sessions, such as through the Agent SDK, names them
  in a remote request's `host_sessions` (`API-69`, `API-70`). The daemon never stops or starts a host's
  session. Each gets the result `host` with a `host_action`, which says what the host does itself:
  - to make it remote: stop it, then start it again with the arguments, the variables to set and to
    remove (`REMOTE-07`), and the continue message the daemon gives;
  - to make it local: stop it first, then ask, so the daemon clears Remote Control in its transcript
    (`REMOTE-14`); then start it again with the arguments and the variables to remove the daemon gives.

  A host reports the turn ends of its remote sessions with `remote` on. When the remote account reaches
  its limit (`REMOTE-17`), the verdict is `done` with the reason `remote_limit`, and the host makes its
  session local itself.

### Platforms

- **REMOTE-19** Remote works on macOS, Linux, and Windows. On Windows the mirror links with junctions
  and hard links (`REMOTE-03`), and a terminal's key is its shell's pid (`REMOTE-30`). Nothing of
  remote needs a service of its own: the daemon starts and watches everything.

`REMOTE-05` to `REMOTE-09`, `REMOTE-15`, and `REMOTE-20` described an always-on `claude remote-control`
server, the hub, with its own background service and health record. The orchestrator replaces it;
`REMOTE-05` is reused for setup's result, and the others are retired.

## Commands (`CLI`)

- **CLI-01** The usage is `hotswap [app] <command>`. Without an app, a command acts on every app
  where that makes sense. `hotswap <app>` alone lists that app. `all` in the app position means every
  app.

  | Command | What it does |
  | --- | --- |
  | `list [--json]` | Saved accounts, usage, and banked resets (`LIST`). `--json` prints the API's snapshot instead (`API-32`), which also has the full emails, login expiry, the plan, and Fable's share of the weekly limit (`LIST-14`). |
  | `<app> use <name>` | Switch to `<name>` (`SWITCH`). |
  | `<app> next` | Switch to the account with the most room (`SWITCH-07`). |
  | `<app> reserve <name> [on\|off]` | Mark or unmark a reserve account. |
  | `<app> rename <old> <new>` | Rename an account (`ACCT-06`). |
  | `<app> remove <name>` | Forget a saved login (`ACCT-07`). |
  | `[app] reset <name> [<kind\|id>]` | Spend one of the account's banked resets: a full one, or the kind or the reset named (`RESET-08`–`RESET-16`). |
  | `[app] reset list [<name>]` | Each account's banked resets by kind, with its plan (`RESET-17`). |
  | `<app> login` | Sign in to another account and save it (`SIGNIN`). |
  | `auto [on\|off]` | Show or set the auto-swap default. |
  | `<app> auto [on\|off\|default]` | Show or set one app's auto-swap setting. |
  | `debug [on\|off]` | Show or set detailed logging, and show the debug overrides (`SET-04`). |
  | `remote` | Whether remote runs, and the remote and local sessions (`REMOTE-10`). |
  | `remote <session>\|all` | Make sessions remote (`REMOTE-12`). |
  | `remote new <folder> [--title <title>]` | Start a new remote session in a folder (`REMOTE-29`). |
  | `remote off [<session>]` | Make sessions local; with no session, every one, and stop the orchestrator (`REMOTE-14`). |
  | `remote attach <session>` | Show a background session in this terminal (`REMOTE-31`). |
  | `remote setup [<name>] [--folder <dir>] [--mode <mode>] [--title <title>]` | Set remote up, or change the orchestrator's folder, mode, or title (`REMOTE-02`). |
  | `remote remove` | Undo setup (`REMOTE-33`). |
  | `init zsh\|bash\|fish\|pwsh` | Print the shell hook that shows a moved session again in its terminal (`REMOTE-32`). |
  | `install [--no-auto] [--no-service]` | Set up hooks and the background service (`INST-01`). |
  | `uninstall [--purge]` | Remove hooks and the service (`INST-04`). |
  | `doctor` | Check the setup (`INST-05`). |
  | `help` | Show the commands. |

  `hotswap daemon` runs the daemon in the foreground, `hotswap hook <app> <event>` is the hook client,
  and `hotswap api endpoint [--start]` tells hosts where the daemon listens (`API-02`). `remote` takes no
  app, though `claude-code remote` works too; any other app is refused with "remote works only with
  claude-code". `help` lists none of the hidden commands, and none of the `debug` overrides.
- **CLI-02** An error prints one line, `hotswap: <message>`, and exits 1, except a remote command's,
  which prints the checklist failure of `REMOTE-34`. An unknown command says to run `hotswap help`. A command that needs an app and has none prints its usage and the list of apps.
- **CLI-03** `help` works on any machine and needs no daemon. `hotswap` with no arguments prints the help.
- **CLI-04** Every other command talks to the daemon. If no daemon answers, the command starts it,
  through the background service when it is installed for this home (`DMN-08`) and directly otherwise,
  and then tries again.
- **CLI-05** The messages for the other commands:
  - `reserve`: `<app>: <name> is a reserve account: hotswap switches to it only when every other
    account is out`, or `<app>: <name> is no longer a reserve account`.
  - `rename`: `renamed <old> to <new>`.
  - `remove`: `<app>: removed <name>`.
  - `login`: `<app>: saved <name>` or `<app>: updated <name>`.
  - `auto`: `auto-swap default: on`, then one line per auto-swap app, `<app>: on (default)` or
    `<app>: off`.
  - `claude-desktop auto` is refused: it can't switch on its own, because it has no usage-limit hook.

## The list (`LIST`)

- **LIST-01** The list has a blank line above and below it. The Anthropic apps share one section,
  headed `CLAUDE   ● code  ○ desktop`. Codex has its own section, headed `CODEX`. When the command
  names a single Claude app, that section is headed with the app's title, `CLAUDE CODE` or
  `CLAUDE DESKTOP`. A blank line follows each heading, and one separates sections. Headings carry no
  totals.
- **LIST-02** Each account takes two lines, a third for its Fable bar, and the resets line. Two blank
  lines separate accounts. For example:

  ```
    ● work (code/desktop)  READY · reserve   5h    ████░░░░░░░░   38%  resets 11 PM
      work@example.com     ! expires Nov 14  wk    ░░░░░░░░░░░░    7%  resets Wed 2 AM
      ↻ 3 Fable · next expires Dec 10        fable ██░░░░░░░░░░   19%  resets Wed 2 AM
  ```

  - **Line 1:** the in-use marks, the name, the status column, and the first window's bar.
  - **Line 2:** the email, the expiry warning (`LIST-07`) in the status column, and the second window's
    bar.
  - **Line 3:** the Fable bar (`LIST-16`), for an account with a Fable reading.
  - **Then** another Claude app's differing reading in the bar column (`LIST-04`).
  - **The resets line** (`LIST-13`): for an account with a Fable bar, on line 3, in the name and status
    columns, when it fits there with 2 spaces to spare. Otherwise, and for an account with two bar lines
    or fewer, on a line of its own after the bar lines.

  The parts:
  - **In-use marks:** `●` when Claude Code uses the account, `○` when the desktop app uses it, and `●`
    in the Codex section, in that order.
  - **The name**, then in the Claude section a dim tag that names the apps the account is saved on,
    such as `(code/desktop)`.
  - **The email**, dimmed, under the name. One longer than 30 characters is cut to 29 and `…`, so one
    long address doesn't widen every row; `list --json` has it whole (`LIST-14`).
  - **The status word:** `READY`, `LOW`, or `OUT`, in green, yellow, or red. A reserve account is marked
    once, dimmed: ` · reserve` after the status word, or `reserve` alone when there is no status word,
    because the usage is unknown or the login is signed out. Every view marks a reserve account this
    way.
  - **The window bars**, labelled `5h` and `wk`, in that order, from line 1. An account without a 5-hour
    window, such as most Codex plans, shows its weekly bar on line 1. The labels share one width across
    every row of the list, so when any account shows a `fable` bar, every account's bars line up.

  Every row starts with two spaces. The marks column is as wide as the most marks any row has. The name
  column is as wide as the longest name with its tag, or the longest email, plus 2. The status column
  is 18 wide, or as wide as its longest entry plus 2. Columns line up across sections.
- **LIST-03** A window bar looks like `5h  ██████░░░░░░   51%  resets 3:30 PM`:
  - its label, padded to the list's label width of at least 3, and a space: `5h` and `wk` keep two
    spaces before their bars, and `fable` one;
  - 12 cells, with `percent × 12 / 100` of them filled, rounded down;
  - filled cells in red when the window is out, yellow at 80% or more, and green otherwise, on a gray
    track;
  - the percentage, right-aligned in four characters, in the same color;
  - the reset time, dimmed;
  - for an out window, `back <time>` instead of the reset time;
  - for a window with no future reset time, `resets 5h after first use` (or `7d`): the window starts
    with the account's next message.
- **LIST-04** Each Claude app reads usage with its own login. When the other Claude app's reading
  differs in status, a line in the bar column after the bars shows it, such as
  `desktop: LOW (5h 81%, 7d 20%)`.
- **LIST-05** Without a reading, the bar column shows `usage unknown` (dimmed), the error in red
  (`signed out`, `login expired`), or `signed out` for a signed-out login. While the service asks hotswap
  not to call, `usage unknown` says until when: `usage unknown (usage checks rate-limited until 1:34 PM)`.
- **LIST-06** Rows are ordered:
  1. accounts in use;
  2. ready accounts, then low accounts, each with the most room first;
  3. out accounts, the soonest back first;
  4. accounts with unknown usage.
- **LIST-07** A login's expiry is its refresh token's expiry, when the app reports one. For the active
  login, hotswap reads it live. When a login expires within 7 days, the row's second line shows a
  yellow `! expires <date>` in the status column. The date itself is in `list --json` (`LIST-14`).
- **LIST-08** Notes appear above an app's accounts, indented like the rows and followed by a blank
  line. An absent app (`INST-06`) shows only its absence line, as `! <line>` without the short app
  name, since the line names the app. Otherwise an app with a setup problem shows only that problem,
  judged with the command's environment (`API-30`), as `doctor` does:
  - its setup problem;
  - `! not logged in`;
  - `! chat is signed out` (`DESK-03`);
  - `no saved accounts`;
  - for `claude-code` within the settle time, `switched to <name> 12s ago · sessions catch up within
    30s`.
- **LIST-09** Colors appear only on a terminal, and only when `NO_COLOR` is unset. They come from the
  256-color palette, whose entries are fixed colors that a terminal theme can't remap: green 77,
  yellow 221, red 203, dim 245, faint 240, track 238.
- **LIST-10** Times are rounded to the nearest minute and shown in local time:
  - `2:20 PM`, or `3 PM` on the hour, for today;
  - `Thu 3 AM` on the next seven days, including the same weekday a week from today, which a weekly
    window that starts now resets on;
  - `Oct 22 3 AM` otherwise.

  Dates look like `Nov 12`.
- **LIST-11** Before it lists, hotswap saves each app's active login if it is new. The desktop app has
  no file watcher (`LOGIN-03`), so this is how its sign-ins get saved. `use` and `next` do the same
  before they switch.
- **LIST-12** The list is drawn from the API's snapshot of accounts and usage (`API-24`), and only from
  it, but for one fact: whether an app's command is installed (`INST-06`), which depends on the `PATH`
  the command runs with, not the daemon's, so the command finds it out itself. `list --json` is the
  snapshot alone. Each rule above is a way of showing the snapshot's values; none reads anything else.
- **LIST-13** The resets line, under the email, shows an account's banked resets by kind, dimmed:
  `↻ 1 full · 3 Fable · next expires Dec 10`.
  - Each kind (`RESET-07`) shows its count and its name: `full`, `5-hour`, `weekly`, or `Fable`.
  - A kind with no reset usable now is fainter still, with why in parentheses: `3 Fable (cooldown)`.
    The reasons read `cooldown`, `blocked weekly`, `needs a limit`, and `not usable now` for any other.
  - A kind with some usable shows the usable count, then the rest and why: `1 Fable (+1 blocked weekly)`.
  - Last comes the earliest end of any reset: `next expires <date>`, or `expires <date>` when the account
    holds one reset.

  An account without resets, or whose resets are unknown, has no resets line.
- **LIST-14** The list has one view; there is no `-v`. What it leaves out stays in `list --json`
  (`API-32`): each full email, each login's expiry date, the plan, and Fable's share of the weekly limit.
  Each kind of banked reset, with what it clears and when it expires, is in `reset list` (`RESET-17`),
  which also shows the plan. The windows a reset clears read `5h`, `weekly`, `Opus weekly`, and `Sonnet
  weekly` there; the extra weekly usage (`seven_day_overage_included`) reads `Fable weekly` for a Fable
  reset and `weekly` otherwise.
- **LIST-15** Every field of the snapshot is drawn by `list` or `reset list`, or named, with the reason,
  as one they leave out. Each field `list` leaves out is named with the reason, and with whether
  `reset list` shows it; a test checks both, so the views and the API can't drift apart.
- **LIST-16** An account with a Fable reading (`USAGE-11`) shows a third bar, labelled `fable`, for
  Fable's own weekly allowance, under the weekly bar. It is drawn as `LIST-03` draws a window, with
  `resets 7d after first use` when it has no reset time.
- **LIST-17** A reading that stands in after a failed refresh (`USAGE-05`, `USAGE-06`) shows as plain
  bars, with no note, as a fresh one does. It stands in for at most 10 minutes after the service gave
  it; after that, the account's usage is unknown (`LIST-05`). The list applies no age of its own: the
  daemon's snapshot says whether a reading still stands in (`API-29`).
- **LIST-18** Every line of the list that shows a reset time fits in 100 columns, with both Claude apps'
  marks, a 30-character email, and Fable bars. A window that hasn't started (`resets 5h after first
  use`) shows no time, and may be wider.

## Settings (`SET`)

- **SET-01** Settings live in `settings.json` (`PLAT-01`). Only the daemon writes it. Clients send it
  changes through the API (`API-36`).
- **SET-02** Auto-swap is on by default. Each app can override the default, and `<app> auto default`
  removes the override. `install --no-auto` turns the default off.
- **SET-03** Turning auto-swap off cancels pending waits (`WAIT`) and drops left wakes (`WAKE-05`).
- **SET-04** The `debug` settings:
  - `log`: detailed logging on or off (`LOG-02`).
  - `early_switch`: the early-switch percentage (50–99), or off.
  - `settle_seconds` and `early_check_minutes`: shorter timings for testing.
  - `endpoints`: other base URLs for the four hosts hotswap calls (the Anthropic API, Anthropic token
    renewal, the ChatGPT usage API, and OpenAI token renewal), for the sandbox.
  - `file_stores`: keep every password-store item in a private folder,
    `<data>/password-store/<service>/<account>`, instead of the OS password store. That covers the vault
    key, Claude Code's login on macOS, and the desktop app's safe-storage password (`SEC-01`,
    `PLAT-02`). It is the same store hotswap uses on a machine with no password store.

  `hotswap debug` shows them, and `help` leaves them out.
- **SET-07** The remote settings (`REMOTE-02`) live under `remote`: the orchestrator's folder, mode, and
  title. A `name` kept by an earlier build reads as the title.
- **SET-05** Reserve marks are stored by account key, so a rename keeps them.
- **SET-06** The paths to the Claude desktop app, the Codex app, and the `codex` binary are settings,
  with defaults per OS (`PLAT`).

## Daemon and hook client (`DMN`)

- **DMN-01** Each user runs one daemon. It owns all state and is the only process that writes
  hotswap's files.
- **DMN-02** Every client reaches the daemon over a local socket that only the user can open: a Unix
  socket with mode `0600` inside a `0700` folder, or a named pipe on Windows. Every user shares the
  pipes' names, so the pipe is owned by the user, open to the user alone, and closed to other machines;
  a client checks its owner before it sends anything, and never lets the daemon act as it.
- **DMN-03** Both sides send a `hello` first, with the API version (`API-04`). When the daemon speaks
  another version or lacks a capability the client needs, the CLI says to restart the daemon
  (`hotswap install` does it, `INST-03`), and the hook client exits 0 (`API-15`).
- **DMN-04** The hook client is a client of the session API (`API-58`):
  1. it exits 0 at once when `HOTSWAP_HOOKS` is `off` in its environment (`API-57`);
  2. it reads the hook's JSON input from standard input, including input that arrives late on a
     non-blocking standard input;
  3. it checks `LIMIT-05` itself;
  4. it sends `session.turn_ended`: the app, the session ID, the transcript path, the working folder,
     the outcome, whether it waits, and `CLAUDE_PID`;
  5. it waits for the verdict, ignoring progress, then exits 0, or writes the message to standard
     error and exits 2.

  If the daemon can't be reached, the hook client exits 0 and prints nothing.
- **DMN-05** When a client's connection closes while the daemon still holds an answer for it, such as
  a hook whose session ended, the daemon cancels that request's pending wake or wait. A request sent
  with `waits` off holds nothing, so its follow-up goes on (`API-53`).
- **DMN-06** The daemon keeps its state across restarts: accounts, settings, usage readings, marks,
  handled notes, continued threads, and left wakes. A wait in progress ends with the restart, and its
  hook client exits 0.
- **DMN-07** While nothing happens, the daemon uses no CPU. Only a watched file changing, a request, or
  a timer it set wakes it. It sets timers for waits, and, only while a client subscribes to events, for
  the next moment an app's entry changes by time alone (`API-46`), and, while the orchestrator should
  run, for its check once a minute (`REMOTE-27`) and the check of Claude Code's background processes
  every 15 seconds (`REMOTE-28`). A queued attach ends on a timer too (`REMOTE-30`). While Codex runs, its rollouts
  change often, and the daemon reads them at most once a second (`CODEX-08`); while Codex is idle, they
  cost nothing.
- **DMN-08** The daemon runs as a background service (`PLAT-01`), which starts it at login and restarts
  it if it fails. A daemon that exits cleanly, such as one that finds another daemon running, is not
  restarted. The service also carries the `PATH` from install time, so the daemon finds the same
  `codex` you do. There is one service per user: installing from a second `HOTSWAP_HOME` replaces it.
  The service records the `HOTSWAP_HOME` it was installed from, or none for the default home, and it
  counts as installed only for that home: hotswap starts the daemon through it, and `uninstall` removes
  it, only from there. Every other home starts its daemon directly.

  Remote has no service of its own: the daemon starts and watches the orchestrator (`REMOTE-27`).

  On Windows the service is a Task Scheduler task that runs at your logon. Task Scheduler sets no
  variables, so the daemon gets your own environment variables (`PATH`, and `CODEX_HOME` if you set
  it), and installing the service from a moved `HOTSWAP_HOME` is refused. The task restarts the daemon
  only when it fails to start, not when it exits with an error.

## API (`API`)

The daemon's endpoint is a public, documented, versioned API. The CLI and the hook client are two of
its clients. Hosts use it too: a GUI that shows accounts and usage, or an app that runs its own Claude
Code or Codex sessions and wants auto-swap for them. [api.md](api.md) is the reference for host authors.

### Connecting

- **API-01** Every client uses the same messages. The CLI and the hook client use no request, field,
  or file that a host can't.
- **API-02** `hotswap api endpoint` prints one line of JSON: the endpoint (a Unix socket's path or a
  named pipe's name), whether a daemon answers there, whether the endpoint is known to be the
  user's (always for a socket in its private folder, and for a pipe once the running daemon's pipe
  passed the owner check), and whether the background service (`DMN-08`) is installed for this home:
  `installed` or `not_installed`, which is also what a service installed for another home reads as. A
  host that ships its own copy of hotswap reads the last to know whether a service owns the daemon.
  With `--start`, it first starts the daemon as other commands do (`CLI-04`), and waits until it
  answers. It honours `HOTSWAP_HOME`. `help` doesn't list it.
- **API-03** Each message is a 4-byte little-endian length, then that many bytes of UTF-8 JSON holding
  one object. Either side closes the connection on a message over 8 MB, or one that isn't a JSON
  object.
- **API-04** The daemon sends its `hello` as soon as a client connects: the API version, its own
  version, its run ID, and its capabilities. The client sends its own `hello`: the API version it
  speaks, and its name and version. A client may send its hello and its request without waiting for
  the daemon's hello.
- **API-05** A connection carries one request. The daemon answers it with one result or one error, and
  may send progress messages before that. A subscription's result is followed by events until either
  side closes the connection. A hold's result (`API-79`) is followed by nothing, and its connection stays
  open until either side closes it.
- **API-06** A client sends nothing after its request. Closing the connection cancels whatever the
  daemon still holds for the request (`DMN-05`).
- **API-07** A client that sends no request within 10 seconds of connecting is disconnected.
- **API-08** The client's name and version go only into the log, with control characters removed and
  cut to 64 characters. The daemon trusts nothing in them.

### Versions and compatibility

- **API-09** The API version is a single number. Version 1 replaces the internal protocol (version 5).
  The version changes only for a breaking change. The daemon speaks one version. To a client of
  another version, it answers `unsupported_version` with its own version, and closes the connection.
- **API-10** Within a version, the API only grows:
  - new request kinds;
  - new optional fields in requests;
  - new fields in results, progress, and events;
  - new kinds of progress, events, and errors;
  - new values in any enum the daemon sends.

  Anything else is breaking: removing or renaming a request, a field, or a value; changing a field's
  type or meaning; making an optional field required; and adding a result kind to an existing request.

  The one exception is a **retired** request or field. It leaves the daemon's capabilities, a retired
  request then answers `unknown_request`, and [api.md](api.md) lists it under "Retired" with what
  replaced it. Since a client checks a capability before it relies on one (`API-11`), a client that
  follows that rule sees the request gone, not changed. hotswap retires only what has had no client but
  its own, as remote's first requests had.
- **API-11** The daemon's `hello` lists its capabilities: each request kind it handles, such as
  `accounts.use`; each event kind it sends, such as `event.switched`; and each optional request field
  added after its version began, as `<request kind>.<field>`. A client checks a capability before it
  relies on it.
- **API-12** The daemon ignores request fields it doesn't know. So a client sends a field that was
  added later only when the daemon lists its capability.
- **API-13** A client ignores fields it doesn't know, and progress and events of kinds it doesn't know.
  Every enum value the daemon sends is open: a client shows or skips a value it doesn't know, and never
  fails on it.
- **API-14** A request of a kind the daemon doesn't know gets `unknown_request`. A request with a
  missing or invalid field gets `bad_request`, which names the field.
- **API-15** The CLI and the hook client check the version and the capabilities they need, like any
  client. A daemon from another build that passes keeps serving them. One that doesn't makes the CLI
  say to restart the daemon (`hotswap install` does it, `INST-03`), and the hook client exit 0.

### Conventions

- **API-16** Field names, enum values, and the kinds of requests, results, progress, events, and errors
  are `snake_case`. A request kind starts with its area, such as `accounts.use`. App IDs keep their
  command names, such as `claude-code`.
- **API-17** Every union is an object whose `type` field names its variant. No message uses an array as
  a tuple, or a union without `type`.
- **API-18** Times are RFC 3339 strings in UTC, such as `2026-11-12T15:04:05Z`, and may carry a
  fraction of a second. Durations are whole seconds, in fields whose names end in `_seconds`.
  Percentages are numbers, and can pass 100.
- **API-19** The daemon sends every field it knows, with `null` for no value. In a request, a missing
  optional field and `null` mean the same.
- **API-20** A request names an account by its account key (`key`) or its name (`name`), exactly one of
  the two. Results and events carry both. A host keeps the key, because a rename changes the name.

### Secrets and trust

- **API-21** No message carries a token, a cookie, a password-store item, an `auth.json`, or any other
  part of a saved login. A sign-in leaves the new login where the daemon reads it itself (`API-60`).
- **API-22** Only the user can reach the endpoint (`DMN-02`). Any program that runs as the user can make
  every request, and hotswap gates none of them further. Such a program can already change the apps'
  logins directly (`SEC-08`), and the API gives it no secret.
- **API-23** On Windows, every user shares the pipes' names. hotswap's own clients check that the pipe
  is the user's before they send anything (`DMN-02`). A host that can't check it runs `hotswap api
  endpoint --start` just before it connects, and connects only when that reports the pipe checked. It
  runs a sign-in's command (`API-61`) only when the program is `claude` or `codex`.

### Accounts and usage

- **API-24** `accounts.list` answers with a snapshot: the daemon's time (`as_of`), and an entry for each
  app, in the order of `APP-01`. It covers every app, or only the apps the request names.
- **API-25** An app's entry has:
  - the app and its service;
  - its setup problem, if any, as a code and the message `list` shows (`APP-02`);
  - auto-swap, on or off, and whether that follows the default; none for `claude-desktop`;
  - the active account: a saved account's key, a login hotswap couldn't confirm (`unsaved`), or no
    login (`none`);
  - the last switch: when, and to which account;
  - for `claude-code`, until when running sessions still catch up with a switch (`settling_until`,
    `LIMIT-04`);
  - whether the desktop app's chat is signed out (`DESK-03`);
  - its saved accounts, in saved order (`ACCT-05`).
- **API-26** An account's entry has:
  - its key, name, and email;
  - whether the app uses it now, and whether it is a reserve account;
  - when its login expires (`LIST-07`);
  - its signed-out mark: when, a reason code (`rejected`, `expired`, or `logged_out`), and the message
    `list` shows (`OUT-01`);
  - its usage.
- **API-27** Usage is either `unknown`, with until when the service asked hotswap not to call
  (`USAGE-05`), or `known`, with:
  - the status (`ready`, `low`, or `out`), the peak usage, and for an out account when it is back
    (`USAGE-10`, `PICK-04`);
  - each window the plan has, `five_hour` or `weekly`: the percentage used, the reset time, and whether
    it is out;
  - when the service gave the reading (`read_at`), and where it came from: `fresh`, read for this
    request; `recent`, reused (`USAGE-04`); or `stand_in`, the last reading, while the service can't
    give one (`USAGE-05`, `USAGE-06`);
  - until when the service asked hotswap not to call (`rate_limited_until`), as for `unknown`. With
    `refresh`, a `stand_in` reading without it stands in because the read failed;
  - Fable's own weekly allowance (`USAGE-11`), or `null`: the percentage used, the reset time, whether
    it is full, and its share of the whole weekly limit, or `null`. It is apart from the windows and
    counts toward neither the status nor the peak;
  - the plan the service reports (`USAGE-02`), or `null`: its id as the service gives it, and a readable
    name, such as `Pro` for `pro`. An id hotswap doesn't know is named from its words
    (`self_serve_business_prolite` reads `Self-serve Business Pro Lite`), so no client shows the
    service's id to a person;
  - the banked resets of the reading, or `null` when they are unknown (`RESET-03`): how many the account
    holds and how many can be used now; each kind (`RESET-07`) with its count, its usable count, and why
    the others can't be used; the earliest end of any; and each reset with its id, kind, label, the
    windows it clears, its count, its end, and whether it can be used now and why not (`RESET-06`).
- **API-28** Every value is as of `as_of`. A window whose reset time has passed shows 0% and no reset
  time, as `list` does (`LIST-03`), and so does Fable's allowance. A reset that has ended, or hasn't
  started, isn't listed (`RESET-04`).
- **API-29** `accounts.list` first saves each app's active login if it is new (`LIST-11`). With
  `refresh`, it reads usage as `list` does (`USAGE-04`–`USAGE-06`, `PERF-04`). Without it, it reads no
  usage, and answers with the readings the daemon has: one under 20 seconds old as `recent`, else the
  last one under 10 minutes old as `stand_in` (`USAGE-05`), else `unknown`. A host refreshes when a person
  asks, never on a timer (`USAGE-08`).
- **API-30** A request may carry `environment`: the names of the variables that are set, and not empty,
  where the client runs the app. The daemon judges Claude Code's variables (`APP-02`) by these names,
  and the rest of each app's setup by itself. It never receives the variables' values.
- **API-31** While an app has a setup problem, a request that changes its accounts or logins is refused
  with `setup_problem`: `accounts.use`, `accounts.next`, `accounts.set_reserve`, `accounts.rename`,
  `accounts.remove`, `accounts.reset`, and `sign_in.begin`. A problem that makes the app absent
  (`not_installed`, `not_available`) refuses only those that act on its live login: `accounts.use`,
  `accounts.next`, `accounts.reset`, and `sign_in.begin` (`INST-06`).
- **API-32** `hotswap list --json` prints the snapshot that `accounts.list` gives with `refresh` and the
  command's environment. `hotswap list` draws the same snapshot as text (`LIST`), and `hotswap reset
  list` draws its banked resets (`RESET-17`). Neither needs a request of its own.
- **API-33** `accounts.use`, `accounts.next`, `accounts.set_reserve`, `accounts.rename`, and
  `accounts.remove` do what their commands do (`SWITCH`, `ACCT`). Their results carry the account's
  entry, except that `accounts.remove` names the account by key and name. A switch's result also
  carries the account it switched from, and the warnings of `SWITCH-05`, each as a code and a message.
  `accounts.use`'s `remote_control` field is retired (`API-10`): hotswap no longer types into terminals.
- **API-34** `accounts.verify` lists the saved `claude-code` logins whose unexpired token belongs to
  another account, for `doctor` (`INST-05`).
- **API-67** `terminals.check` is retired (`API-10`): hotswap no longer types into terminals, so they
  need no setup step.
- **API-66** `accounts.reset` spends one banked reset (`RESET-08`–`RESET-15`). It names the account,
  optionally the app, and what to spend: a `kind`, or a `reset_id`, not both. A request that names
  neither spends a full reset, as one with `kind` `full` does, so no request spends a Fable reset or
  another kind without naming it (`RESET-09`); hotswap's CLI always names the kind. Without an app, the
  daemon finds it (`RESET-14`). Its result, `reset_spent`, carries:
  - the app, the account's entry after the spend, the reset it spent (id and kind), the windows
    Anthropic says it cleared, and how many windows Codex says it reset;
  - what the app's active account did (`RESET-15`): it is the account, it switched to the account (from
    which, with the warnings of `SWITCH-05`), or it stayed and the reset is banked (on which);
  - how many waits ended, and how many Codex threads continue.

  Each refusal has its own code (`API-39`); those that list the account's resets carry them in their
  details. The spend goes out as the event `reset_spent`, and a switch as `switched` (`command`).

### Settings

- **API-35** `settings.get` answers with the settings a client may see: the auto-swap default, each
  auto-swap app's setting and whether it follows the default, detailed logging, the early-switch
  override, and whether any debug override is on. App paths and `endpoints` stay out.
- **API-36** `settings.set_auto_swap` sets the default, or one app's setting to `on`, `off`, or
  `default` (`SET-02`, `SET-03`). `settings.set_debug` sets detailed logging and the early-switch
  override (`SET-04`). Each answers with the settings.
- **API-37** `daemon.shutdown` stops the daemon once it has answered.

### Errors

- **API-38** An error has a code, the message the CLI prints (`CLI-02`), and details for the codes that
  have them. A client shows the message for a code it doesn't know.
- **API-39** The codes:

  | Code | When | Details |
  | --- | --- | --- |
  | `bad_request` | A message or field is malformed or missing. | the field |
  | `unknown_request` | The daemon doesn't know the request kind. | |
  | `unsupported_version` | The client speaks another API version. | the daemon's version |
  | `not_supported` | The app or option doesn't do this: `claude-desktop` auto-swap, resets, or sessions (`API-79`). An app this OS lacks is a setup problem (`API-31`). | |
  | `setup_problem` | `API-31`. | the app and its problem |
  | `no_such_account` | No saved login of the app has that key or name; for `accounts.reset` without an app, no app has. | |
  | `ambiguous_account` | `RESET-14`: the name is saved for both apps that spend resets. | the apps |
  | `resets_unknown` | `RESET-10`: the account's usage or resets can't be read now. | |
  | `no_resets` | `RESET-10`: the account holds no banked resets. | |
  | `no_such_reset` | `RESET-10`: no reset of the account has that id, or is of that kind. | what was asked, and the account's resets |
  | `reset_not_usable` | `RESET-10`: the reset, or every reset of the kind, can't be used now. | why, and the account's resets |
  | `reset_refused` | `RESET-12`: the service answered but spent nothing. | its answer and reason |
  | `reset_failed` | `RESET-12`: the spend request failed; the reset may have been spent. | |
  | `name_taken` | `ACCT-04`: the name is taken, or reserved (`ACCT-09`). | |
  | `signed_out` | `SWITCH-02`. | the reason code and the email |
  | `active_login` | `ACCT-07`: removing the active login. | |
  | `too_few_accounts` | `PICK-02`. | |
  | `no_account_with_room` | `SWITCH-07`. | when the first one is back, and whether any is signed out |
  | `app_did_not_quit` | `SWITCH-04`. | |
  | `cannot_save_login` | `SIGNIN-03` or `LOGIN-05`: the outgoing login can't be saved. | |
  | `account_unconfirmed` | A Codex sign-in's account can't be confirmed, so nothing is installed. | |
  | `api_key_login` | `LOGIN-11`. | |
  | `sign_in_failed` | The sign-in left no login. | |
  | `no_such_sign_in` | The sign-in ID is unknown, or the sign-in ended. | |
  | `invalid_setting` | A value breaks a rule of `SET`. | |
  | `remote_not_set_up` | `API-75`. | |
  | `no_such_session` | `API-75`. | the sessions running |
  | `ambiguous_session` | `API-75`. | the sessions it matches |
  | `orchestrator_session` | `API-75`. | |
  | `inside_orchestrator` | `API-75`. | |
  | `folder_refused` | `REMOTE-02`, `REMOTE-29`: the home folder, a folder Claude Code doesn't trust, or not a folder. | the folder and why |
  | `remote_projects_folder` | `REMOTE-03`. | |
  | `remote_account_needed` | `REMOTE-04`: setup needs a saved account to sign in to. | the name given, if any, and the saved accounts |
  | `remote_account_not_reserve` | `REMOTE-04`: the account isn't a reserve account, and the request didn't confirm it. | the account |
  | `remote_other_account` | `REMOTE-04`: the remote config is signed in to another account. | both accounts |
  | `wrong_remote_account` | `REMOTE-04`: the sign-in ended on another account, which hotswap signed out. | both accounts |
  | `remote_sign_in_incomplete` | `REMOTE-04`: the sign-in ended without a login. | |
  | `remote_did_not_stop` | `REMOTE-33`: a process of remote didn't stop, so nothing else was removed. | |
  | `shutting_down` | The daemon stops before it answers. | |
  | `internal` | `API-40`. | |

- **API-40** An error inside hotswap, such as a file that can't be read, is `internal`. Its message says
  to look in `hotswap.log`, which has the cause.

### Events

- **API-41** `events.subscribe` keeps the connection open for events. Its result has the daemon's run
  ID, the settings, and a snapshot as `accounts.list` gives it without `refresh`. Events follow until
  the client closes the connection or the daemon stops.
- **API-42** A subscription may name apps; it then gets only those apps' entries and events. It may
  carry `environment`, by which its entries' setup problems are judged (`API-30`).
- **API-43** The events:

  | Event | When |
  | --- | --- |
  | `app_changed` | Anything in an app's entry changed (`API-46`). It carries the whole entry. |
  | `settings_changed` | The settings changed. It carries them. |
  | `switched` | hotswap switched an app's account, or a sign-in through hotswap moved the app to another: from which, to which, and why (`command`, which covers the switch after a spent reset, `sign_in`, `usage_limit`, which covers the switch off a new login that is out (`SIGNIN-05`, `LOGIN-12`), `early_switch`, or `account_back`). |
  | `account_saved` | A new account was saved, from any sign-in (`LOGIN-03`, `SIGNIN`). |
  | `signed_out` | A login got its signed-out mark (`OUT-01`). |
  | `account_back` | An account that was out has room again, by a new reading or by its reset time. |
  | `limit_hit` | A Claude Code session hit a usage limit: the account, and whether hotswap stays, switches, or waits (`LIMIT-03`). |
  | `session_waiting` | A session waits for the first account back (`WAIT-01`). |
  | `session_resumed` | hotswap woke a session or continued a Codex thread. |
  | `reset_spent` | A client spent a banked reset (`API-66`): the app, the account, and the reset. |
  | `remote_moved` | Sessions were made remote (`API-76`). |
  | `remote_moved_back` | Sessions were made local (`API-76`). |
  | `orchestrator_changed` | The orchestrator's state or link changed (`API-76`). |
  | `daemon_stopping` | The daemon stops cleanly. |

- **API-44** Each event carries `seq`, which counts the subscription's events from 1, and the time. A
  subscriber gets every event of its subscription, in order.
- **API-45** The daemon handles one thing at a time (`DMN-01`). It sends the events of one such step
  together, after the step: first the events that say what happened, then the entries that changed.
  An app's entry goes out at most once per step.
- **API-46** `app_changed` goes out whenever anything in the entry changes, including by time alone: a
  window resets, an out account is back, the settle time ends, or a reading stops being recent or
  standing in (`API-29`). Its values follow `API-28`.
- **API-47** The daemon never waits for a subscriber. Each subscription queues at most 256 messages.
  When the queue is full, the daemon ends the subscription: it queues nothing more, and closes the
  connection once the client has read what was queued. The client subscribes again and starts from the
  new snapshot.
- **API-48** Events aren't kept. A new subscription, including one after a daemon restart, starts from
  its snapshot. A daemon that stops cleanly sends `daemon_stopping` first. A new run ID means the
  daemon restarted.

### Sessions

- **API-49** `session.turn_ended` reports that a turn of a Claude Code or Codex session ended. It
  carries:
  - the app, the session's ID, and its transcript path and working folder when known;
  - the outcome: `completed`, or `usage_limit` when the turn failed at a usage limit;
  - whether the client waits for the verdict (`waits`, on unless set);
  - `environment` (`API-30`);
  - from a hook client, the ID of the app's process that ran the hook (`CLAUDE_PID`);
  - `remote`, when the session runs on the remote config (`API-77`).
- **API-50** The daemon applies the same rules to every client: `LIMIT`, `WAKE`, `WAIT`, `EARLY`,
  `HEADLESS`, and `CODEX`. A `completed` turn whose transcript ends on an unhandled usage-limit note
  (`LIMIT-02`) or Codex limit marker (`CODEX-01`) counts as a limit. An `environment` that bypasses the
  saved login makes the request do nothing (`LIMIT-05`).
- **API-51** The verdict is one of:
  - `continue`: the message for the session (`WAKE-04`, `HEADLESS-04`), the active account, whether
    hotswap switched since the session failed, and `restart` (`API-54`);
  - `done`: nothing for the session to do, with a reason code, such as `auto_swap_off` or
    `no_account_with_room`.
- **API-52** Before the verdict, the daemon may send progress: `settling`, with when the wake goes out
  (`WAKE-02`); or `waiting`, with when it decides again and when the first account is back (`WAIT-01`).
- **API-53** With `waits` off, the daemon answers `done` (`handed_off`) at once and follows up itself:
  it leaves wakes for the session and for the session that started it (`HEADLESS-03`), or continues the
  Codex thread with `codex queue` (`CODEX-05`). It never follows up a session a client holds
  (`API-80`), so for such a session `waits` off gets `bad_request`, naming `waits`, and the turn end
  does nothing: the client that holds the session runs it and needs the verdict.
- **API-54** With `waits` on, a Codex limit leads to a verdict instead of `codex queue`: `continue`
  when the thread is due a continuation (`CODEX-05`), and `done` otherwise. Its `restart` is on: a
  running Codex process keeps the login it started with (`CODEX-04`), so the host starts a new one
  before it continues. `restart` is off for Claude Code, whose sessions pick up the login within the
  settle time.
- **API-55** A host that runs sessions:
  - holds each session it runs for as long as it runs, so the daemon leaves it to the host (`API-79`);
  - reports every turn end of every session it runs, with `waits` on, so the early switch runs and
    left wakes go out (`EARLY`, `WAKE-05`), and it gets each verdict (`API-53`);
  - reports a turn that failed at a usage limit as `usage_limit`;
  - passes the transcript path when it has one, so notes and markers are found;
  - starts its sessions with the saved login: none of the variables of `APP-02`, and Codex's own
    `CODEX_HOME`;
  - keeps the connection open until the verdict, and closes it to give up, such as when the person
    stops the session;
  - on `continue`, sends the message, or words of its own, as the session's next turn, after it starts
    a new app process when `restart` is on.
- **API-56** The daemon does the rest: reading usage, choosing and switching accounts, the settle time,
  waits, wake spacing, handled notes and markers, and the log.
- **API-57** A host keeps hotswap's hooks out of the sessions it reports, so no turn is reported twice.
  `HOTSWAP_HOOKS=off` in a session's environment makes the hook client exit 0 at once.
- **API-58** The hook client maps hooks onto `session.turn_ended`:

  | Hook | Outcome | `waits` |
  | --- | --- | --- |
  | `claude-code stop` | `completed` | on |
  | `claude-code stop-failure`, interactive | `usage_limit` | on |
  | `claude-code stop-failure`, headless (`HEADLESS-01`) | `usage_limit` | off: its exit code can't wake the session (`HEADLESS-03`) |
  | `codex stop` | `completed` | off: the switch may quit the app that ran it (`CODEX-01`) |
  | `claude-code remote-stop` | `completed`, with `remote` | off: making sessions local stops the session that ran it (`REMOTE-16`) |
  | `claude-code remote-stop-failure` | `usage_limit`, with `remote` | off, as above |

  It turns `continue` into exit code 2 with the message, and anything else into exit code 0
  (`DMN-04`).
- **API-79** `session.hold` holds a session that a client runs itself: it names the app (`claude-code`
  or `codex`) and the session's ID, as `session.turn_ended` does. The daemon answers `session_held`, with
  the app and the session's ID, sends nothing more on that connection, and keeps the hold until the
  client closes the connection or the daemon stops, which closes it without a message. `claude-desktop`
  gets `not_supported`. Holds live in memory only; a client holds its sessions again after a daemon
  restart. The log notes, in detail, when a hold starts and when it ends: as soon as its client closes the
  connection, and for each hold still open, as the daemon stops.
- **API-80** While any open connection holds a session, the daemon never continues it itself. For a
  held Codex thread:
  - the rollout watch still handles its limit marker, so a later turn end over the same marker is an
    ordinary one, and still runs the check that may switch (`CODEX-08`), but plans no continuation;
  - a spent reset doesn't continue it, and doesn't count it among the threads that continue
    (`RESET-15`);
  - a continuation planned before the hold is dropped when it falls due.

  Nothing else changes: the client's own `session.turn_ended` gets its verdict as for any session
  (`API-54`). A Claude Code session is woken only through its own client's verdict, so a hold changes
  nothing for it. A turn end of a held session with `waits` off is refused (`API-53`), since nothing would
  follow it up. So when hotswap's hooks run in a held session after all (`API-57`), the Codex hook and a
  headless session's failure hook change nothing, and their hook client exits 0 (`API-58`); the host's
  own report carries the turn.
- **API-81** When a hold ends, the daemon treats the session as any other again. Ending a hold continues
  nothing by itself.

### Signing in

- **API-59** `sign_in.begin` starts a sign-in for an app. The daemon saves the outgoing login
  (`LOGIN-01`) and answers with a sign-in ID, when the sign-in expires, the client's step, and the
  warnings of `SWITCH-05` for what reopening the desktop app couldn't bring back.
- **API-60** The steps:
  - `claude-code`: `run` `claude auth login`.
  - `codex`: `run` `codex login`, adding `CODEX_HOME` set to a new, private folder in hotswap's data
    folder, whose `config.toml` keeps the login in a file (`SIGNIN-02`). The program is the first
    `codex` that works (`CODEX-06`), or `codex` for the client to find on its `PATH`.
  - `claude-desktop`: `in_app`. The daemon has quit the app, cleared its login, and reopened it at its
    sign-in screen (`SIGNIN-03`).
- **API-61** The client runs a `run` step itself: the program, its arguments, and the added variables,
  where the person can follow it, such as a terminal or a pane in the host's window. It waits for the
  program to end. For `in_app`, the person signs in in the desktop app.
- **API-62** `sign_in.finish` saves the new login:
  - `claude-code`: it confirms the account as `SIGNIN-01` does;
  - `codex`: it reads `auth.json` from the sign-in folder, rejects an API-key login, and installs and
    saves the login as one switch (`SIGNIN-02`);
  - `claude-desktop`: it saves the app's new login.

  It answers `signed_in`, with the account's entry, whether the account is new, and, when the account is
  out, when it is back, what hotswap did about it, and a message that says so (`SIGNIN-05`); or
  `sign_in_unconfirmed` (`SIGNIN-01`).
- **API-63** `sign_in.cancel` ends a sign-in. A sign-in that isn't finished within 30 minutes ends by
  itself. A new `sign_in.begin` for the same app ends the one before, once the new one has started; a
  begin that is refused leaves it. Sign-ins of different apps don't affect each other. A daemon that
  stops or restarts ends every sign-in. Finishing or cancelling a sign-in that ended is refused with
  `no_such_sign_in`.
- **API-64** However a sign-in ends, the daemon removes its folder. At start, it removes any sign-in
  folder left from before.
- **API-65** `hotswap <app> login` uses these requests, and runs the step in its own terminal
  (`SIGNIN-04`). It cancels the sign-in when the step fails, can't start, or is stopped with Ctrl-C,
  which ends the step's program but not the command.

### Remote

- **API-68** `remote.status` answers `remote_status`: the remote settings; the remote account (its
  email, its key and name when saved, and whether it is a reserve account); the state (`not_set_up`,
  `stopped`, or `running`); the orchestrator (`stopped`, `connecting`, or `connected`, its link, its job
  ID, and the daemon's last restart of it, with when and why); the remote sessions; and the local
  sessions (`REMOTE-10`, `REMOTE-11`). Each session has its ID, name, folder, job ID for a background
  one, whether Remote Control is connected, its link, and its attach command (`REMOTE-31`) when it is a
  background session. Before setup, it answers with no settings.
- **API-69** `remote.on` makes the local sessions it names remote, or every one with `all`
  (`REMOTE-12`), and gives a host the move for each of `host_sessions` (`REMOTE-18`). It answers
  `remote_moved` with each session's result: its outcome code, the message the CLI prints, its link, its
  attach command, whether its terminal claimed the queued attach, and for a host's session the
  `host_action`.
- **API-70** `remote.off` makes the remote sessions it names local, or every one with `all`
  (`REMOTE-14`), and gives a host the move for each of `host_sessions`. With `stop` on, it then stops the
  orchestrator, unless the request comes from inside it (`REMOTE-36`). It answers `remote_moved_back`
  with each session's result, as `remote.on` does, and what became of the orchestrator.
- **API-71** `remote.new` starts a new remote session in a folder, with an optional title
  (`REMOTE-29`), and answers `remote_moved` with its result.
- **API-72** `remote.setup` takes the account's name, the folder, the mode, the title, the client's
  folder, `confirm_unreserved`, and `after_sign_in`, each optional (`REMOTE-02`, `REMOTE-04`). It answers
  `remote_set_up`: the settings; the entries the mirror kept as the remote config's own; the remote
  account; the orchestrator's state; and while the remote config isn't signed in, the sign-in step to
  run (`run`, as `API-60`) and the account it must sign in to. The client runs the step, then sends
  `remote.setup` again with `after_sign_in` on, whatever became of the step, so a first setup that didn't
  sign in is undone.
- **API-73** `remote.remove` undoes setup (`REMOTE-33`) and answers `remote_removed`: each session's
  result, whether it stopped the orchestrator, signed the remote config out, and deleted the remote
  config folder, or kept it because it holds `~/.claude`.
- **API-74** `remote.attach` names a background session, or a terminal key with `queued` (`REMOTE-30`,
  `REMOTE-31`). It answers `remote_attach` with the session and the `claude attach` command to run, or
  for a terminal key, `nothing_queued`, with the move's result when its move failed. A queued attach is
  answered once its move has started the session.
- **API-75** A remote request before setup, or before the remote config is signed in, is refused with
  `remote_not_set_up`, except `remote.status`, `remote.setup`, and `remote.remove`. A session name that
  matches nothing is `no_such_session`, and one that matches several is `ambiguous_session`, with their
  lines (`REMOTE-35`). Naming the orchestrator in `remote.off` is `orchestrator_session`. `remote.remove`
  from inside the orchestrator is `inside_orchestrator`. Setup's and `remote.new`'s refusals of a folder
  are `folder_refused`, and of a remote config with its own `projects` folder `remote_projects_folder`.
  Setup's refusals about the account have codes of their own (`API-39`). A client sends `caller_pid`,
  its own process ID, with `remote.off` and `remote.remove`, for the check of `REMOTE-36`.
- **API-76** The events `remote_moved` (sessions made remote, with each session's result),
  `remote_moved_back` (sessions made local: by `command`, or by `usage_limit` (`REMOTE-17`), with each
  session's result), and `orchestrator_changed` (the orchestrator's state or link changed, with the
  reason for a restart).
- **API-77** `session.turn_ended` takes `remote`: the session runs on the remote config
  (`REMOTE-16`). Such a turn end applies only `REMOTE-17`, never `LIMIT`, and an `environment` with
  `CLAUDE_CONFIG_DIR` doesn't bypass it. Its verdict is `done`: `remote_limit` when hotswap made the
  sessions local, `nothing_to_do` otherwise.
- **API-78** Retired (`API-10`): `remote.move` (now `remote.on`), `remote.back` and `remote.stop` (now
  `remote.off`), `remote.remote_control`, `remote.hub_command`, `terminals.check`, the event
  `hub_changed` (now `orchestrator_changed`), and `accounts.use`'s `remote_control`. `remote.status` and
  `remote.setup` keep their kinds with reworked results, which no client but hotswap's own has used.

## Install, uninstall, doctor (`INST`)

- **INST-01** `hotswap install`:
  1. writes the Claude Code hooks (`LIMIT-01`) into `~/.claude/settings.json` and the Codex hook
     (`CODEX-01`) into `$CODEX_HOME/hooks.json`. It replaces older hotswap entries and keeps every other
     hook, including other commands in the same group. hotswap recognizes its own entries by the
     command, whether the path is single-quoted, double-quoted, or bare. It writes them whether or not
     the apps are installed, so they work once an app is;
  2. registers and starts the background service, unless `--no-service` is given;
  3. saves each app's active login, and prints it for each app that isn't absent (`INST-06`);
  4. prints the one-time steps left, in order, leaving out what concerns an absent app:
     - add the install folder to `PATH`, if it is missing;
     - approve the Codex hook: run `codex` in a terminal and trust it, or use `/hooks` there;
     - start a new Claude Code session, so it loads the hooks;
     - sign in to each account once (`SIGNIN`), naming `hotswap <app> login` for each app that isn't
       absent.
- **INST-02** A hook's command is `<install path> hook <app> <event>`, with the path quoted for the shell
  when it needs quoting. The events are `stop-failure`
  and `stop` for Claude Code, `remote-stop-failure` and `remote-stop` in the remote config
  (`REMOTE-16`), and `stop` for Codex. The install path never
  changes between builds, so the command stays the same.

  On Windows, Claude Code runs a command in Git Bash when it is installed and in PowerShell otherwise,
  so its hooks give the install path as `command` and `hook <app> <event>` as `args`, which it runs
  without a shell. Codex runs a command in PowerShell there, so its hook is
  `& '<install path>' hook codex stop`, with each single quote in the path doubled.
- **INST-03** `tools/install.sh` builds a release binary, signs it ad hoc on macOS (`PLAT-05`), copies
  it to the install path, runs `hotswap install`, and restarts the daemon.
- **INST-04** `hotswap uninstall`:
  - removes hotswap's hook entries. It keeps the other commands in a group, drops groups and events
    left empty, and drops the `hooks` key when nothing is left;
  - stops and removes the background service, but only when this home installed it;
  - removes hotswap's hooks from the remote config's `settings.json` (`REMOTE-16`). The remote config,
    its sign-in, and its sessions stay; `remote remove` removes them (`REMOTE-33`).

  `--purge` also deletes the vault key, every saved login, and hotswap's files, in that order: without
  the key a saved login left behind can't be opened, and when the key can't be deleted, nothing is, so
  running it again finishes the job. A folder is removed only when nothing but hotswap's files was in
  it. The logins the apps use now stay as they are.
- **INST-05** `hotswap doctor` prints sections with `✓`, `!`, and `✗` lines, and exits 1 when any check
  fails. It never starts the daemon, which judges each app's setup (`APP-02`), so without a running
  daemon an app's setup and accounts are unknown. An absent app (`INST-06`), a missing service, and fewer
  than two saved logins are warnings; an active login that isn't saved is a failure.
  - **hotswap section:**
    - the OS;
    - the install path, and whether it is on `PATH`;
    - whether the daemon runs, whether it speaks this build's API version with every capability the
      CLI needs (`API-15`), and whether it is this build;
    - whether the background service is installed, and for this home: one installed for another home
      warns;
    - the last log line;
    - whether debug logging or any debug override is on.
  - **One section per app.** An absent app's section is one warning: its absence line (`INST-06`).
    Otherwise:
    - its setup problem;
    - the app's version (`claude --version`, `codex --version`);
    - whether the hooks are present and current. A hook is current when it has the same command,
      matcher, `asyncRewake`, and timeout as `install` writes. Missing or outdated events are named.
      `disableAllHooks` in Claude Code's settings fails;
    - whether Codex has approved the hook;
    - the active account, and whether it is saved;
    - for `claude-code`, a saved login whose unexpired token belongs to another account fails, with
      the command that repairs it;
    - fewer than two saved logins;
    - each signed-out login;
    - each login that expired or expires within 7 days.
  - **remote section**, once remote is set up (`REMOTE-02`). Before setup there is no such section.
    - whether the remote config is signed in. Not signed in fails, with `hotswap remote setup`, which
      signs it in (`REMOTE-04`). A saved account that isn't a reserve account warns;
    - whether the remote hooks are present and current in the remote config's `settings.json`, judged
      as the app's hooks are. Missing or outdated hooks fail, with `hotswap remote setup`, which writes
      them (`REMOTE-03`);
    - the orchestrator: connected passes, with its link; connecting warns; stopped passes, since
      `hotswap remote <session>` starts it (`REMOTE-27`);
    - the daemon's last restart of the orchestrator, with when and why;
    - the shell hook: present in `doctor`'s own shell passes, missing warns with the line to add to the
      shell's startup file (`REMOTE-32`).

    The daemon reports the sign-in and the orchestrator (`API-68`). Without it, they are unknown, which
    warns.

- **INST-06** An app is **absent** when hotswap can't use it here at all, and it has nothing to set up,
  check, or sign in to:
  - its setup problem (`APP-02`) is that this OS lacks it or it is not installed where the settings say:
    the desktop app on Linux and Windows (`PLAT-03`), or on macOS without the app;
  - or its command isn't found where the client runs it: `claude` on `PATH` for `claude-code`, and
    `codex` as `doctor` finds it for its version (the configured command, `PATH`, then the Codex app's
    own). Claude Code's IDE extensions don't count: hotswap needs the `claude` command. On Windows a
    command named without an extension is found as Windows finds it, with each extension in `PATHEXT`
    in turn (Windows' default list when it is unset), so an npm-installed `claude.cmd` or `codex.cmd`
    counts. Only the extensions a program can be started by count (`.com`, `.exe`, `.bat`, `.cmd`):
    `PATHEXT`'s script hosts, such as `.vbs` and `.js`, can't start one as itself. hotswap then runs a command from where it found it, which is how a `.cmd` runs at all.

  Every command that shows an app's state judges absence this one way and says it in one line, which
  names the app, says why, and, where something can be done, what:
  - this OS lacks the app, or it isn't where the settings say: `<app>: <problem>`, such as
    `claude-desktop: not available on this OS` or `claude-desktop: not installed at <path>`;
  - its command isn't found: `<app> isn't installed: there's no <command> command on your PATH;
    install it to use <app> with hotswap`, such as `codex isn't installed: there's no codex command on
    your PATH; install it to use codex with hotswap`.

  An absent app is never shown as `not logged in`, which would read as a sign-in to make. `list`, `doctor`,
  `install`, `login`, and the refusals of `APP-02` say no more about an absent app than its line
  (`LIST-08`, `INST-05`, `INST-01`, `SIGNIN-04`).

  An absent app has no live login to act on. So the commands that act on it, `use`, `next`, `reset`
  (spending a banked reset may switch the app), and `login`, refuse an absent app before they send
  anything to the daemon: `hotswap: <line>`, and exit 1. `reset` says it as that one line too, not as
  `RESET-16`'s report. The command line judges absence itself, by looking only, without the daemon and
  without running anything: whether the app's command is found, as above, and whether the desktop app
  is where the settings say. Without an app, `reset <name>` acts on both apps that spend resets
  (`RESET-14`): it leaves an absent one out, prints its line on standard error as a note, and goes on
  with the other; with neither installed, it refuses with both lines.

  The commands that manage only hotswap's own records still run for an absent app: `reserve`, `rename`,
  `remove`, and `auto`, so a saved login can be removed after its app is uninstalled (`ACCT-07`). So do
  `list`, which shows the absence line itself (`LIST-08`), and `reset list`. The daemon, which judges the
  desktop app's absence as a setup problem, lets them through too (`APP-02`, `API-31`). `remote` takes
  only `claude-code` and works through the remote account, not Claude Code's login, so it isn't refused
  here.

## Secrets and privacy (`SEC`)

- **SEC-01** Saved logins live only in the vault. Each saved login is a file encrypted with an
  authenticated cipher. The key lives in the OS password store: the Keychain on macOS, Credential
  Manager on Windows, and the Secret Service on Linux. Where no password store is available, the key
  lives in the folder store (`SET-04`), and `doctor` warns about it. Two hotswap homes (`HOTSWAP_HOME`) never
  share saved logins or a key. On macOS the key's item trusts `/usr/bin/security` (`PLAT-05`), so any program
  running as you can read it without a prompt, as it can Claude Code's own login.
- **SEC-02** No other hotswap file holds a token. The identity cache holds only token hashes.
- **SEC-03** Secrets never appear in the log, in errors, in process arguments, in debug output, or in
  any API message (`API-21`). In code, a secret's type can't be printed and is wiped from memory when
  dropped.
- **SEC-04** hotswap reads only the end of a transcript or a Codex rollout, and keeps only a note's or a
  marker's ID. It never stores conversation text. The only line it ever writes to a transcript is the
  record that turns Remote Control off (`REMOTE-14`). The orchestrator's job is hotswap's own text, of
  which it keeps a hash (`REMOTE-25`).
- **SEC-05** hotswap contacts only `api.anthropic.com`, `platform.claude.com`, `chatgpt.com`, and
  `auth.openai.com`. It sends no telemetry and checks for no updates.
- **SEC-06** On macOS and Linux, hotswap's folders are `0700` and its files `0600`. On Windows they
  are inside your profile, which only you, administrators, and the system can open.
- **SEC-07** Every file write is atomic: hotswap writes a temporary file, then renames it. Files that
  belong to an app keep their permissions.
- **SEC-08** Other processes running as you can read the apps' own logins, because the apps store them
  that way. hotswap's vault is no weaker than the logins it copies.

## Log (`LOG`)

- **LOG-01** `hotswap.log` gets one line per decision: a local timestamp (`2026-11-07 14:20:05`) and the
  message. It records switches, stays with their reasons, saves, signed-out marks, `429`s, failed
  reads, hook errors, and warnings.
- **LOG-02** With debug logging on, lines tagged `debug` show how hotswap reached each decision:
  - each hook event, with its session and duration;
  - each usage read: reused, fresh, or standing in;
  - the inputs to each limit decision;
  - each wait and each wake.
- **LOG-03** When the log passes 5 MB, it moves to `hotswap.log.1`, replacing the one before.
- **LOG-04** hotswap shows no notifications. Only `doctor` reads the log, for its last line, and no
  decision depends on the log.

## Platforms (`PLAT`)

- **PLAT-01** Where things live (`HOTSWAP_HOME` overrides the data and config folders):

  | | macOS | Linux | Windows |
  | --- | --- | --- | --- |
  | Install path | `~/.local/bin/hotswap` | `~/.local/bin/hotswap` | `%LOCALAPPDATA%\Programs\hotswap\hotswap.exe` |
  | Settings | `~/Library/Application Support/hotswap/` | `~/.config/hotswap/` | `%APPDATA%\hotswap\` |
  | State, vault, log | `~/Library/Application Support/hotswap/` | `~/.local/share/hotswap/` | `%LOCALAPPDATA%\hotswap\` |
  | Socket | in the state folder | `$XDG_RUNTIME_DIR/hotswap.sock`, else the state folder | `\\.\pipe\hotswap-<user>` |
  | Background service | launchd agent | systemd user service | a task that runs at logon |
  | Password store | Keychain | Secret Service | Credential Manager |

  With `HOTSWAP_HOME` set, the socket stays in that folder, and on Windows the pipe's name adds a hash
  of that folder, so a second home never reaches another home's daemon.

- **PLAT-02** Claude Code's credential store:
  - **macOS:** the Keychain generic password with service `Claude Code-credentials` and account `$USER`
    (when it contains only `A-Z`, `a-z`, `0-9`, `.`, `_`, and `-`; otherwise `claude-code-user`).
    Claude Code reads and writes it with `/usr/bin/security`, and so does hotswap (`PLAT-05`).
  - **Linux and Windows:** `~/.claude/.credentials.json` (`%USERPROFILE%\.claude\.credentials.json`).
  - With the `file_stores` debug setting on macOS, the login is an item in the folder store (`SET-04`).
- **PLAT-03** The Claude desktop app:
  - **macOS:** `/Applications/Claude.app`, with data in `~/Library/Application Support/Claude/`
    (`config.json`, `Cookies`).
  - **Windows:** not supported yet; `doctor` says the app is not available on this OS, as on Linux.
    Its data is in `%APPDATA%\Claude\`, with the cookies where Chromium keeps them,
    `Network\Cookies`. Electron's safe storage there seals each value with AES-256-GCM: `v10`, a
    12-byte nonce, then the ciphertext and a 16-byte tag. The key is `os_crypt.encrypted_key` in
    `Local State`: base64 of `DPAPI` and the key sealed with DPAPI for the user. Reading it needs
    DPAPI (`windows-sys`) and AES-GCM, a dependency not yet approved. Quitting and reopening the app
    need a Windows way too, since there is no `osascript`.
  - **Linux:** no official app and no default location. `doctor` says the app is not available on this
    OS. A path set in settings is still honoured.
- **PLAT-04** The Codex app:
  - **macOS:** `/Applications/ChatGPT.app` (bundle ID `com.openai.codex`). The bundled CLI is at
    `Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex` inside the app.

  For both apps, hotswap goes only by the configured app path (`SET-06`). An app is running when a
  process runs from inside its bundle. hotswap quits it with `osascript` by its path, and opens it with
  `open -a <path>`. When the configured app doesn't exist, the app is not installed: it is never
  running, and nothing is quit or opened.
  - **Linux:** the Codex command-line tool only; there is no Codex app and no default location.
  - **Windows:** the Codex command-line tool only, as on Linux: `codex.exe` from Codex's installer, or
    npm's `codex.cmd`, is found on `PATH` through `PATHEXT` (`INST-06`). hotswap neither quits nor
    reopens a Codex app on Windows.
- **PLAT-05** On macOS, hotswap reads and writes its Keychain items (the vault key, `SEC-01`, and Claude
  Code's login, `PLAT-02`) through `/usr/bin/security`, as Claude Code does, so the Keychain never
  asks, whichever build runs. A program signed without an Apple team is on an item's partition list
  only by its code hash, which changes with every build, and Claude Code's item lists only
  `apple-tool:`, the partition of Apple's tools; read directly, it asked on every read. A secret goes to
  `security -i` on standard input, never in its arguments; one too long for its 4095-byte line goes
  through the Keychain's library instead. The desktop app's safe-storage password stays on the library
  (`DESK-04`), so that app's own item keeps its protection from other programs.

  `tools/install.sh` signs the binary ad hoc. A vault key made by an earlier version trusts only that
  build, so its first read through `security` asks once: `install.sh` reads it while you watch, and says
  to click Always Allow. It also takes the signing keychain earlier versions made,
  `~/Library/Keychains/hotswap-signing.keychain-db`, off the keychain search list and deletes it and its
  password file, since a locked keychain on that list makes macOS ask for a password nobody knows.
- **PLAT-06** The shell hook (`REMOTE-32`): zsh and bash on macOS and Linux, fish wherever it runs, and
  PowerShell 7 (`pwsh`) on every OS, with Windows PowerShell 5.1 too on Windows. It works in any
  terminal, since it needs nothing from the terminal but its shell's prompt.

## Performance (`PERF`)

These are targets. The latest measurements are in [architecture.md](architecture.md#performance).

- **PERF-01** A hook that leads to no action completes in under 10 ms at the 95th percentile on the
  development Mac, measured from process start to exit.
- **PERF-02** An idle daemon uses no CPU and less than 15 MB of resident memory.
- **PERF-03** The release binary is under 10 MB.
- **PERF-04** `list` reads every account's usage in parallel, so it takes about as long as the slowest
  read.
- **PERF-05** A hook or host session waiting for an account to come back costs only its open
  connection, a few MB at most. So does an idle event subscription.

## Testing and the sandbox (`TEST`)

- **TEST-01** Scenario tests run the real engine in one process, with a fake of everything outside it
  and a fake clock. Waits of hours run instantly. Every rule in this spec has a scenario.
- **TEST-02** The sandbox runs the real binary and daemon in a throwaway home folder:
  - fake Anthropic and OpenAI servers;
  - fake Claude Code and Codex sessions that send the same hook events real ones do;
  - stand-in apps for the Claude desktop app and the Codex app;
  - a fake `codex` command.

  Commands drive it: add accounts, set usage, end turns, hit limits, sign in, and sign out. Each
  scenario runs as a script, and an interactive shell lets you poke at it by hand. A script's
  expectations on the log, the list, and the `codex` calls wait up to 30 seconds for their text, and
  pass as soon as it shows up, so scripts need no fixed sleeps.
- **TEST-03** Neither the sandbox nor any test touches the real machine:
  - real logins: the Keychain items and credential files;
  - `~/.claude.json` and `~/.claude/settings.json`;
  - `$CODEX_HOME`;
  - the real apps, real terminals, real shells' startup files, or the real service manager;
  - the real `claude`, and Claude Code's background processes;
  - the real Anthropic or OpenAI servers.

  The sandbox enforces this with:
  - a guard that refuses `uninstall` and any `install` without `--no-service`, because launchd and
    systemd know one service per user, not per home;
  - the throwaway home folder;
  - `file_stores` and `endpoints` (`SET-04`);
  - app paths that point at the stand-ins (`SET-06`), whose names are no real app's, so opening one
    can't reach a real app;
  - a `claude` stand-in first on the sandbox's `PATH`, which refuses to run outside a sandbox;
  - `install --no-service`;
  - fake sessions started without a terminal.
- **TEST-04** Every test runs on each OS: on macOS, in a Linux container, and in a Windows VM. The
  integrations that need a real login session (the Keychain, launchd, and quitting and reopening the
  macOS apps) are tested through their command lines, scripts, and files; a real install exercises them.
  `claude` isn't installed in the Windows VM, so remote is covered there by unit and scenario tests only.
- **TEST-05** A contract check, `tools/contract/check.sh`, runs the real `claude` and `codex` against
  fake servers, in a container with no network. It confirms that the assumptions below still hold after
  Claude Code or Codex updates. It is opt-in and not part of the normal checks.
- **TEST-06** Test names say what they check in plain words.
- **TEST-07** `api/schema.json` is the API's JSON Schema, generated from the message types and checked
  in. A test fails when it is out of date. Another test reads every JSON example in
  [api.md](api.md) as the message it is labelled as, so the reference can't drift from the code.
- **TEST-08** A small Node.js client, `docs/examples/node/hotswap.mjs`, runs in a test against a live
  sandbox daemon on macOS and Linux. It finds the endpoint with `hotswap api endpoint`, lists accounts,
  subscribes, sees a switch arrive as events, and gets a verdict for a session that hit a limit. Where
  Node.js isn't installed, the test passes with a note that it was skipped.
- **TEST-10** Test machines run hotswap for checks by hand and by script: a macOS VM, an Ubuntu VM with a
  GNOME Wayland desktop, and the Windows VM. A script on the host (macOS, or Linux for the Ubuntu and
  Windows VMs) starts and stops each, runs a command in it, copies files in and out, and saves its
  screen, with no person at the screen. On Windows, a script runs a command in the logged-on console
  session, where Credential Manager and the logon task work. None of them is the owner's machine.
- **TEST-12** The `claude` stand-in plays what remote needs, only inside a sandbox, keeping its files
  where Claude Code keeps them for the config `CLAUDE_CONFIG_DIR` names (or `~/.claude`): status files
  in `sessions/`, job records in `jobs/<job ID>/state.json`, and its background process in
  `daemon.status.json`:
  - `claude auth login` and `claude auth logout` sign the config folder in and out;
  - `claude --bg [--resume <id>] …` prints `backgrounded · <job ID> · <name>` and starts a background
    session with `kind` `bg` and its job ID, connected when it got `--remote-control`, which runs until
    `claude stop <job ID>`; with flags, it refuses a session whose job record is still there, as Claude
    Code starts a copy;
  - `claude stop`, `claude rm`, `claude agents --json`, and `claude attach <job ID>`, which prints the
    session it shows and returns;
  - `claude session <name>` is an interactive session in your own config, without a terminal, that runs
    until it is stopped.

  Scenario tests use fakes of the remote config, `claude`, Claude Code's files, and its background
  process instead, including one that dies.
- **TEST-13** A test runs the shell hook that `hotswap init zsh` and `hotswap init bash` print in a real
  pseudo-terminal: it queues an attach for the terminal's key, lets the shell draw a prompt, and checks
  that the hook ran the attach command once, and nothing at the next prompt. Where `script` or the shell
  isn't installed, the test passes with a note that it was skipped.

`TEST-09` and `TEST-11`, the stand-in interactive session's screens and the terminal adapters' tests in
real terminals, are retired with the typing they tested.

## Assumptions about other tools

None of these is a published contract. Re-check them after Claude Code, Codex, or the Anthropic and
OpenAI services change. The contract check (`TEST-05`) last ran with Claude Code 2.1.319 and Codex
0.167.0 on 2026-11-13.

**Confirmed by the contract check:**
- Claude Code sends its OAuth login to `ANTHROPIC_BASE_URL`, so a fake server can stand in for
  Anthropic.
- The `StopFailure` and `Stop` hook input: `session_id`, `transcript_path`, and `cwd`. A usage limit
  runs `StopFailure` with `error` `rate_limit`, which the `rate_limit` matcher selects. Claude Code ends
  a turn that way on a `429` whose `anthropic-ratelimit-unified-status` is `rejected`, sent with the
  five-hour headers; it retries a `429` without them.
- `asyncRewake` and exit code 2 wake an interactive session after a `StopFailure`. Claude Code waits for
  a headless session's `Stop` hook, and exit code 2 continues it.
- `CLAUDE_CODE_ENTRYPOINT` is `sdk-cli` in a headless session's hooks and `cli` in an interactive one's,
  and `CLAUDE_PID` is set in both.
- The usage-limit note: a `user` entry with `isMeta` true, a `uuid`, a `timestamp`, and content that
  starts with `[Usage limit reached`. Claude Code adds it in a grace window, which the API reports with
  `anthropic-ratelimit-unified-grace-5h-utilization` (or `-7d-`) above 0, and only while a server-side
  flag turns the note on. The entry carries `usageLimitNote` `wrap_up`.
- Codex's limit marker in a thread's rollout: an `event_msg` entry with a `timestamp`, whose
  `payload.type` is `token_count` and whose `payload.rate_limits.rate_limit_reached_type` names the
  limit, such as `rate_limit_reached`. It is `null` in other token counts.
- A thread's rollout is `$CODEX_HOME/sessions/<year>/<month>/<day>/rollout-<time>-<thread id>.jsonl`, with
  a UUID for the thread ID.
- `codex queue` takes `--thread`, `--message`, and `--resume`.
- On Linux, Claude Code keeps its login in `~/.claude/.credentials.json`.

**Read from Claude Code 2.1.319's code:** Claude Code tags its usage-limit notes with `usageLimitNote`,
and takes their text from a server-side flag when one is set, so only the tag is reliable:
- `wrap_up`: the account reached its limit, and the turn may wrap up in a grace window. Its default text
  starts with `[Usage limit reached`.
- `near_limit`: the 5-hour window passed 95%. Its text starts with `[Usage limit approaching`.
- `release`: the grace window ended, so earlier notes no longer apply. Its text comes only from the
  server. Claude Code adds it only after a `wrap_up` or `near_limit` note.

hotswap reads the tag first, and the text only for an entry without a tag it knows (`LIMIT-02`).

**Not checked yet:**
- The profile, usage, and token endpoints and their response shapes, and the usage endpoint's rate
  limit: in testing, the fifth call in a row returned `429` with `Retry-After: 300`. The contract check
  never calls the real services.
- The banked-reset inventory (`cedar_ember`, Codex's reset credits) and the requests that spend a reset
  (`RESET-01`, `RESET-02`, `RESET-08`), taken from what Claude Code 2.1.323 and Codex 0.167.0 send.
  Whether the usage endpoint needs Claude Code's user agent to list the grants is untested.
- Fable's allowance in the usage response (`USAGE-11`): the `limits` entry scoped to the Fable model on
  every surface, and `weekly_scoped_shares` joined to it by `limit_index`, as Anthropic's usage page
  shows them.
- The `event_msg` entry whose `payload.type` is `task_started`, which starts each Codex turn
  (`CODEX-09`). It comes from Codex's own event protocol; the contract check's run ends at the limit, so
  it never records a second turn.
- Running Claude Code sessions re-read the login at most every 30 seconds.
- The starting session's `CLAUDE_CODE_SESSION_ID` in a headless process's starting environment.
- `codex queue --resume` continuing a thread on a running Codex daemon, and the daemon's command line.
- Codex running no `Stop` hook for a turn that fails at a usage limit (`CODEX-08`). Seen with Codex
  0.167 when a workspace was out of credits: the turn failed, the rollout got a limit marker with
  `workspace_member_credits_depleted`, and no hook ran. The contract check can't run Codex's hooks.
- That a Codex `Stop` hook's `session_id` is the thread ID in its rollout's file name, which both
  `codex queue --thread` and the shared marker records (`CODEX-01`) rely on.
- Codex hook approval records in `config.toml`, and Codex's `Stop` hook input (`session_id` and
  `transcript_path`). Codex runs a hook only once it is approved, with a hash of its command.
- Claude Code's session status files' `bridgeSessionId`: the contract check's fake servers don't serve
  Remote Control.
- The Claude desktop app's `oauth:` entries, token cache key format, and safe-storage format.
**Seen by hand with Claude Code 2.1.325 on macOS (2026-11-15), not yet run against hotswap:**
- Claude Code keeps a separate login, trust, background process, job records, status files, and
  transcripts per `CLAUDE_CONFIG_DIR`. `claude attach`, `stop`, and `logs` find a job only with the same
  `CLAUDE_CONFIG_DIR`. That is why the remote config links `projects` (`REMOTE-03`).
- `claude --bg … <message>` prints `backgrounded · <job ID> · <name>` and returns in under a second when
  the config's background process runs, about 1.3 seconds when it starts it. The job ID is the first
  8 characters of the session ID. `--session-id` is ignored with `--bg`, and `--bg --resume` of an ID
  with no transcript crashes and restarts in a loop.
- An interactive session's status file in `~/.claude/sessions/` has `kind` `interactive`, a
  `sessionId`, and `status` `idle` while it waits for input.
- A background session's status file has `kind` `bg` and `jobId`, a connected one `bridgeSessionId`
  (`session_…`), and one without Remote Control no `bridgeSessionId` at all. Its process is a generic
  `claude bg-spare` under Claude Code's background process, with a pty of its own.
- `--remote-control <name>` works with `--bg`. A session connects about 0.3 seconds after it starts. The
  job record keeps `--name` but not the title given to `--remote-control`, so both get the same text.
- `--bg --resume <id> <message>` keeps the session ID and sends the message as the first prompt. Once a
  job record exists for the ID, any flag starts a copy under a new ID; without flags it wakes the same
  session with its saved flags. So does a running process that still has the conversation open.
  `claude rm <job ID>` removes the job record, and the transcript stays.
- A resume, in the background or not, reconnects to the Remote Control session its transcript records
  last, and a wake to the one its job record names. With no job record, the empty `bridge-session`
  record keeps Remote Control off.
- `--append-system-prompt` works on a new background conversation and is ignored on a resume: the first
  system prompt is kept (`--system-prompt-snapshot`).
- `claude attach <job ID>` shows the session with its scrollback; Ctrl+Z detaches, and closing the
  terminal leaves it running. Attaching to a stopped session starts it. Whether an attach client ends
  when its session is stopped is not known.
- Claude Code's background process takes the environment of the `claude` that started it, exits 5
  seconds after its last session and client go, and keeps `supervisorPid` in `daemon.status.json`. When
  it is killed, its sessions end about 75 seconds later unless a `claude` command starts it again; that
  a new one adopts them was not seen.
- A background session in a folder the config doesn't trust shows the trust prompt in the terminal that
  started it. One in a config that isn't signed in starts, and waits with "Not logged in".
- A shell's `precmd` (zsh) runs at the first prompt after the foreground process exits, so a file
  written before the process exits is seen there. A file written while the shell sits at its prompt
  waits for the next prompt.
- `claude auth login --email <email>` fills the email in on the login page.

**Not checked yet for remote:**
- Whether `--bg` starts a session with no first message.
- Whether `CLAUDE_PID` or a session's parent processes reach a command run from a background session's
  tools, which `REMOTE-36` relies on.
- Resuming a conversation on the remote config whose Remote Control session belongs to another account.
- `remoteDialogSeen` and `hasCompletedOnboarding` in a config's `.claude.json` skipping the Remote
  Control consent and onboarding screens.
- Directory junctions and hard links for the mirror on Windows with Claude Code, and its background
  sessions there.

## Open questions

These get answered during the build. Each answer lands in this spec.

1. **Claude Code on Linux and Windows:** answered. Off macOS, Claude Code keeps the login in
   `<config dir>/.credentials.json` (`~/.claude`, or `CLAUDE_CONFIG_DIR`). The file has the Keychain
   item's JSON shape and mode `0600`, and Claude Code reloads it when its modification time changes. The
   contract check confirms Claude Code 2.1.319 reads it on Linux.
2. **The Claude desktop app on Windows:** partly answered (`PLAT-03`): its folders, cookie path, and
   safe-storage format are known, and reading them needs AES-GCM, which is not approved yet. How to quit
   and reopen it is still open, so the app is not supported on Windows.
3. **The Codex app on Windows:** answered for now. hotswap manages the Codex CLI only there
   (`PLAT-04`). Whether a Codex app and its daemon need restarting on Windows is still open.
4. **Claude Code hooks on Windows:** answered from the strings in Claude Code 2.1.319. A hook command
   runs in Git Bash when it is installed (`CLAUDE_CODE_GIT_BASH_PATH`, else found on its own), and in
   PowerShell otherwise; a hook's `shell` (`bash` or `powershell`) overrides that, and a hook with
   `args` runs its program with no shell. `asyncRewake` and exit code 2 go through the same code on
   every OS. Codex 0.167 runs a hook's `commandWindows`, else its `command`, in the session's shell,
   which on Windows is PowerShell. hotswap writes hooks for both (`INST-02`). Not yet confirmed with
   the real apps in the Windows VM.
5. **Headless sessions on Windows:** answered. `sysinfo` reads another process's environment from its
   memory, which works for your own processes. That is the process's environment now, not as it
   started; a headless Claude Code that changed `CLAUDE_CODE_SESSION_ID` in its own environment would
   hide the session that started it, which then gets no message (`HEADLESS-05`).
6. **Codex's `cli_auth_credentials_store = "auto"`:** should it count as a setup problem, like
   `"keyring"`?
7. **Linux without a running Secret Service** (servers, containers): answered. The vault key falls back
   to the folder store, and `doctor` warns.
8. **Keychain prompts:** answered (`PLAT-05`). A stable self-signed signature didn't help: the Keychain
   checks an item's partition list, where a program without an Apple team appears by its code hash.
   Through `security`, `Claude Code-credentials` and the vault key never ask. `Claude Safe Storage`
   still asks on the first read after each rebuild, once with Always Allow.
9. **How a host bundles hotswap:** answered. A host may ship the binary inside its own app. It never
   runs `install` or `uninstall`, writes no hooks, and installs no service, so no hook depends on where
   its copy lives (`INST-02`). It starts the daemon with its own copy's `api endpoint --start`, which uses
   the installed background service when there is one (`API-02`). It sets `HOTSWAP_HOOKS=off` in the
   sessions it runs and reports them itself (`API-55`, `API-57`).
10. **Which install owns the daemon:** answered. One daemon runs per home, whichever binary started it:
    the installed service's when a service is installed (`DMN-08`), else the first client that needs
    one. Builds of one API version share it (`API-15`). A host uses the default home, never one of its
    own, since two homes would write the same apps' logins (`SEC-01`).
11. **Updates between a host and the daemon:** answered. A host never stops a daemon that a service
    owns, since the service would start the installed copy again; when that daemon lacks what the host
    needs, the host tells the person to update the installed copy. A host may stop and replace a daemon
    when no service is installed (`api endpoint` says which, `API-02`) and the daemon is older than its
    own copy.
12. **Claude SDK sessions:** whether a running SDK session re-reads the login within the settle time as
    an interactive one does (`LIMIT-04`), and which SDK result marks a turn that failed at a usage
    limit. Until confirmed, hosts follow `API-55` and the settle time applies to them unchanged.
13. **Codex hosts:** whether a host's own Codex process needs a pause after a switch before it starts,
    as Codex's daemon does (`CODEX-05`), and how long.
14. **Windows pipe checks for hosts:** Node.js can't check a named pipe's owner. `API-23` narrows what a
    pipe made by another user could do, but a native check for hosts would close it.
15. **Sessions made local after the remote account's limit** run as background sessions on your own
    config, which the shell hook shows again in their terminals. A session whose terminal has no hook
    keeps working unseen until someone attaches to it.
16. **The orchestrator's restarts** each send a message, which costs a turn. Whether a plain restart
    should use `claude respawn <job ID>`, which sends nothing, is open.
17. **A conversation that `/clear` replaces** inside the orchestrator: whether its job record follows
    the new session ID, which the restarts read.
