# hotswap: behavior spec

hotswap keeps several logins for Claude Code, the Claude desktop app, and Codex, and switches between
them. You sign in to each account once. After that, a switch is one command. For Claude Code and Codex,
hotswap also switches on its own when an account nears or hits its usage limit, and Claude Code
sessions that stopped at the limit continue on the new account. This is called auto-swap.

This file says what hotswap does. [architecture.md](architecture.md) says how it is built. The spec
guides the build. When the build is done, docs that describe the code as it is replace it.

Each requirement has an ID, such as `SWITCH-06`, for review and coverage tracking. IDs never appear in
code or test names. A retired ID is never used again, and neither are the retired prefixes `RC` and
`REMOTE`.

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
19. [Commands](#commands-cli)
20. [The list](#the-list-list)
21. [Settings](#settings-set)
22. [Daemon and hook client](#daemon-and-hook-client-dmn)
23. [API](#api-api)
24. [Install, uninstall, doctor](#install-uninstall-doctor-inst)
25. [Secrets and privacy](#secrets-and-privacy-sec)
26. [Log](#log-log)
27. [Platforms](#platforms-plat)
28. [Performance](#performance-perf)
29. [Testing and the sandbox](#testing-and-the-sandbox-test)
30. [Assumptions about other tools](#assumptions-about-other-tools)
31. [Open questions](#open-questions)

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
| Auto-swap | Switching without a command, at or near a usage limit. |
| Settle time | How long after a switch every running Claude Code session takes to use the new login. |
| Wake | A message that tells a Claude Code session to continue its work. |
| Session | One Claude Code or Codex conversation. For hook routing, a **headless** session runs `claude -p`. An SDK can keep its input open to receive wakes. |
| Daemon | The background hotswap process. It owns all state. |
| Hook client | The small hotswap process that Claude Code and Codex run as a hook. It passes the event to the daemon. |
| API | The messages that clients and the daemon exchange over the daemon's endpoint (`API`). |
| Client | A program that talks to the daemon through the API: a command, the hook client, or a host. |
| Host | Any other client, such as a GUI that shows accounts and usage, or an app that runs its own Claude Code or Codex sessions. |
| Verdict | The daemon's answer when a session's turn ends: continue, with a message for the session, or done. |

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
  - `use`, `next`, `rename`, `remove`, `reset`, and `login` refuse with one line, `<app>: <problem>`,
    whose problem says what fixes it where something can: `ANTHROPIC_API_KEY is set, so Claude Code
    ignores your saved accounts; unset it to let hotswap switch Claude Code`, or `Codex keeps its login in
    the system keyring, which hotswap can't switch; remove cli_auth_credentials_store = "keyring" from
    Codex's config.toml`. A problem that makes the app absent
    has nothing to fix, so only `use`, `next`, `reset`, and `login`, which act on its live login, refuse
    it, with its absence line instead, and say it before they ask the daemon. `rename` and `remove`
    change only hotswap's records, which outlive the app, so they go ahead (`INST-06`).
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
  and signed-out marks stay with the account.
- **ACCT-07** `hotswap <app> remove <name>` forgets that app's saved login for the account. The
  account itself goes when no saved login is left. hotswap refuses to remove the active login and says
  to switch to another account first. An absent app (`INST-06`) has no active login, so any of its saved
  logins can go, and what it left on disk isn't read. When the updated state can't be saved, or the saved
  login can't be deleted, `remove` fails and the account stays, with its login.
- **ACCT-09** `list` is a reserved name, because `hotswap reset list` shows the banked resets
  (`RESET-17`): with an account named `list`, the command would be ambiguous. `rename` refuses it, and a
  new account whose name would be `list` is saved as `list2`. An account saved as `list` by an older
  hotswap keeps its name until it is renamed; `reset list` always means the view.

`ACCT-08` is retired.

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
  token stops working. Whatever made the renewal, and whatever the call it was for answers, hotswap then
  records the new refresh token's expiry, or none when the service names none, and forgets an earlier
  failed renewal.
- **LOGIN-07** hotswap never renews the login an app is using, because the app renews it itself, not
  even to switch to it: a switch then writes the saved login as it is. A saved login whose refresh token matches the app's current one counts as in use, even when hotswap
  can't name the active account. While its access token is expired, its usage reads as unknown. While
  the app has a login hotswap can't read, any saved login may be the one in use, so none of that app's
  is renewed until the app's login can be read; an expired one's usage reads as unknown. A login that
  still holds a refresh token but no access token is such a login, not an empty one: the app can renew
  it. So is one whose access token is blank, in every app: a blank token authorizes nothing, and saving
  that login would replace a working saved copy.
- **LOGIN-08** A renewal that the token endpoint rejects (`400`, `401`, or `403`) means the login has
  expired (`OUT-01`). A rate limit, a server error, or a network failure is temporary and changes
  nothing. New tokens that hotswap can't apply or save are different: they have already ended the saved
  ones, so a switch to that login fails before it changes the app's login. A success answer hotswap
  can't read counts the same, since the service may have issued new tokens in it: one it can't parse,
  and one whose body is cut short or times out after the success status.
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
  Each login is always saved under its own account, so switching to another account and back keeps
  the account's device enrollment.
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
- **LOGIN-13** Claude Code records in each session the account it started on. From version 2.1.339, it
  stops a session whose account differs from the signed-in one, with "This session belongs to another
  account", unless the move between the two accounts is approved. A switch changes the account under
  running sessions, so hotswap keeps every move between two saved `claude-code` accounts approved in
  `~/.claude.json`:
  - `approvedAccountMoves` holds `true` under `login:<account>:<organization>>login:<account>:<organization>`
    for each ordered pair of saved accounts, the account moved from first. Each direction is a move of
    its own.
  - `knownAccounts` holds each saved account under its account UUID, with its `emailAddress` and, under
    `organizations`, its organization's name by organization UUID, so Claude Code's dialogs can name it.
    What Claude Code recorded there wins. Otherwise the email is the account's, and the organization's
    name comes from the account's saved login, then from `oauthAccount` when it names the same
    organization, and is the organization's UUID when neither names it.
  - Every other key stays, and so do the approvals between accounts that aren't both saved. A file
    without either key gets it only when there is something to put in it.
  - When an account's `claude-code` login is removed, the moves between it and the accounts still saved
    go. hotswap remembers the removal until a sync drops them, so a later sync finishes a removal whose
    own sync failed.

  hotswap syncs the file when the daemon starts, when it saves a new `claude-code` account, at `rename`
  and `remove`, and at every `claude-code` switch before it writes the target login (`SWITCH-03`), so no
  session sees the new account without the approval. A missing `~/.claude.json` is left missing. A sync
  that fails never fails what it ran for; it is logged: `claude-code: couldn't approve session moves
  between saved accounts in ~/.claude.json (<reason>); hotswap tries again at the next switch`.
- **LOGIN-14** Claude Code and its running sessions write `~/.claude.json` too, so hotswap writes it as
  Claude Code does. This covers the approvals (`LOGIN-13`) and `oauthAccount` (`LOGIN-09`):
  - It holds Claude Code's lock on the file while it reads and writes: an empty folder named
    `.claude.json.lock` beside the file's own path, a link's included. It waits up to 5 seconds for
    another holder, and takes over a lock nobody has touched for 10 seconds. A lock it can't take fails
    the write: hotswap never writes the file without it.
  - It reads the file just before it writes, and writes only when its change changes it.
  - It writes a new file beside the file and renames it over it, keeping the file's mode. It follows a
    link, so the link stays a link.
  - When the file changed since it was read, it renames nothing.
  - It never rewrites a file that isn't a JSON object.
  - Once written, it reads the file again, and when another program wrote over the change, the write
    failed.

  A failed try is tried once more after a short pause, except for a lock it couldn't take: waiting again
  would hold up a switch twice as long. The approvals never create a missing file. `oauthAccount` does,
  since Claude Code needs it beside the login.
- **LOGIN-15** A `claude-code` refresh token expires when it isn't renewed for a while, so a saved login
  that no session uses would expire. hotswap renews each saved `claude-code` login whose refresh token
  expires within 5 days (`LIST-07`):
  - The daemon keeps one timer, at the earliest time a saved login comes due.
  - It never renews the login the app uses (`LOGIN-07`): the account last seen active, or a saved login
    whose refresh token is the app's current one. A login the app uses, or whose active login can't be
    read, is tried again a day later.
  - A login that is signed out, or whose expiry is unknown, isn't renewed.
  - It saves the renewed login first (`LOGIN-06`), with the new expiry, and logs `claude-code: renewed
    <name>'s login before it expires`.
  - A renewal that the token endpoint rejects marks the login expired (`LOGIN-08`), and `list` shows
    `login expired`.
  - Any other failure is tried again a day later. Only detailed logging (`LOG-02`) logs it:
    `claude-code: couldn't renew <name>'s login before it expires (<reason>)`. The user sees the failure
    only as the expiry nears: once the login is within 3 days of expiry, `doctor`'s one warning about it
    adds the reason (`INST-05`), and the retries stay out of sight.

  The token endpoint says how long the new refresh token lasts (`refresh_token_expires_in`). Every
  renewal of a `claude-code` login keeps that as the login's expiry, and drops an expiry the endpoint
  doesn't give, rather than keep one that no longer holds.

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
  A rejected token means the account is unknown. An answer that can't be read, even one cut short
  after its status, is not tried again.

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

  Nothing reads usage on a timer while nothing is happening. Any of these reads that gets a fresh
  reading of the active account also runs the early-switch check on it (`EARLY-01`), which reuses that
  reading instead of reading again.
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
- **USAGE-12** A plan has a short name for people, so a long id doesn't widen a column:
  - Codex's business plans (`self_serve_business_prolite`, `self_serve_business_usage_based`) read
    `Business`, its enterprise plans (`enterprise_cbp_automation`, `enterprise_cbp_trial`,
    `enterprise_cbp_usage_based`) `Enterprise`, and `free_workspace` `Free`;
  - an id of one word reads as that word, capitalized: `pro` reads `Pro`, `prolite` `Pro Lite`;
  - any other id has no short name, and no view shows it, since a person should never see the service's
    id.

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

  When Codex's `available_count` reads but its credit list doesn't, the resets are unknown, and hotswap
  keeps that count beside them, so `list` and `reset list` can still say how many the account holds
  (`LIST-13`, `RESET-17`).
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
    than the credits held, only that many count as usable now, and the rest are **not applicable now**.
    Codex doesn't say what that means, and has spent credits on accounts that weren't at a limit, so it
    only informs: a spend never refuses on it, and Codex's answer to the spend decides (`RESET-12`).
  - A reset that can't be used now becomes usable at a time hotswap can name or not. A reset blocked by
    the weekly window becomes usable when the weekly window resets, which the reading gives. hotswap
    keeps that time with the kind (`API-27`).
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
    account's resets. A Codex credit that is only not applicable now (`RESET-06`) is sent.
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
  that isn't installed here is left out without a word, since the command didn't ask about it, and the
  other one spends (`INST-06`).
- **RESET-15** A spent reset gives the account room, and hotswap follows up as when an account comes back,
  only while the app's auto-swap is on. With auto-swap off, nothing follows: no switch, no wake, and no
  continued thread. The command says `Stayed on <active>: auto-swap is off` when the account isn't the
  active one.

  With auto-swap on:
  - hotswap checks the active account as a turn end's check does (`EARLY-01`, `EARLY-02`), without its
    spacing: it reads the other accounts only when the active account is out or at the early-switch
    percentage. When the active account is out, it switches to the account `PICK-01`
    chooses, which need not be the account the reset was spent on. When the active account is at the
    early-switch percentage, it switches as an early switch does. A switch is made as `use` makes one
    (`SWITCH-03`), and the command says so: `Switched <app> to <to>: <active> was out`, or `was near its
    limit`. A switch that fails leaves the spend done, and says why as a warning line.
  - Otherwise the app stays. When the active account has room, or its usage is unknown, the command says
    `Stayed on <active>, which has room; <name> is ready when needed`, and nothing when the account is
    the active one. When the active account is out and no other account has room, it warns `Stayed on
    <active>, which is out: no other account has room`.
  - Every Claude Code session whose wait for the first account back (`WAIT-01`) is still on ends its
    wait at once, and the wait ends as `WAIT-02` says: the session wakes, after the settle time when the
    spend switched.
  - Every stalled Codex thread continues (`CODEX-10`): the spend makes an account usable, as a switch
    does. That includes a thread continued before on the same account. A thread a client holds is left
    to its client (`API-80`), and doesn't count.

  It says how many sessions wake and how many threads continue, and leaves out a line for none.
- **RESET-16** `reset` and `reset list` show a refusal or a failure as a report, not as one `hotswap:`
  line: a `✗` headline in red; detail rows under it, lined up in columns, such as the account's resets
  (`RESET-17`); then a `Next:` line with what to run or do. Commands in it are dimmed, never in
  backticks. The command exits 1. For example:

  ```
    ✗ work has no full reset

        Fable clears 5h + Fable weekly
        Fable ×3   expires Dec 10

      Next:  hotswap reset work fable
  ```

  The account's resets show as `reset list` shows them (`RESET-17`), without the name column, under the
  legend of what each kind clears. A full reset that can't be used now says when it becomes usable in
  the headline: `work's full reset can't be used now (usable in a few minutes)`.
- **RESET-17** `hotswap [app] reset list [<name>]` shows the banked resets of every account, or of
  `<name>`, from the same snapshot as `list` (`API-32`), with its usage read fresh:
  - one section per service, as in `list` (`LIST-01`), with the accounts in the list's order;
  - the section's title, then on the same line a dimmed legend of what each kind in the section clears,
    such as `CLAUDE   full clears 5h + weekly · Fable clears 5h + Fable weekly`. The kinds go in the
    order full, Fable, 5-hour, weekly. A kind none of whose resets names a window, such as a Codex
    credit, `clears every window`. A legend that would pass 100 columns goes on at its next part, on a
    line of its own under the first part;
  - one line per kind an account holds (`RESET-07`): the kind and `×<count>`, the earliest end among
    them, and, only when some can't be used now, in yellow, when they become usable (`LIST-13`), with how
    many when only some can be used (`2 usable in a few minutes`). A reset usable now shows no status. A
    status that would take the line past 100 columns goes on the next line, under the kind;
  - the account's name on its first line, with its plan dimmed after it, by its short name (`USAGE-12`);
  - each section's columns sized to its own lines. A column empty on every line takes no room.

  For example:

  ```
  CLAUDE   full clears 5h + weekly · Fable clears 5h + Fable weekly

    work   full  ×1   expires Dec 12
           Fable ×3   expires Dec 10   usable in a few minutes

  CODEX   full clears every window

    side · Pro   full ×2   1 Codex: not applicable now
  ```

  A Codex account whose credit count is known but whose credits can't be listed (`RESET-03`) shows one
  line: `banked ×<count>`, and `details unavailable`. Accounts without resets, or whose resets are
  unknown, are left out. With none left, it says `No banked resets.`, or `<name> has no banked resets.`. A
  name no app has saved is a refusal (`RESET-16`).

## Choosing an account (`PICK`)

- **PICK-01** To choose the next account for an app (`next`, a limit, the end of a wait, a new login
  that is out, a spent reset), hotswap considers the app's other saved logins that have room. It ranks
  them in this order:
  1. Known usage below the early-switch percentage (`EARLY-04`), then known usage at or above it, then
     unknown usage. With the early switch off, known usage comes before unknown usage, with no split.
     The split keeps a choice off an account that the next early check would leave.
  2. The lowest peak usage, counting the other Claude app's account as fuller (`PICK-05`).
  3. Any account before the other Claude app's account.
  4. Saved order, starting after the current account and wrapping around.

  Then the weekly reset can win a near tie (`PICK-06`). When no other account has room, hotswap does
  not switch.
- **PICK-02** Choosing needs at least two saved logins for the app. Otherwise hotswap says
  `<app>: only one saved account; add another with hotswap <app> login`, or with none,
  `<app>: no saved accounts; add one with hotswap <app> login`.
- **PICK-04** When every account is out, the first one back is the account whose full windows reset
  soonest. hotswap names that time in messages and uses it for `WAIT`.
- **PICK-05** A choice for `claude-code` or `claude-desktop` spares the account the other Claude app was
  last seen using: it counts that account's peak usage as 20 points higher. Two apps on one account
  drain its 5-hour window twice as fast. So the other app's account is chosen only when it has more than
  20 points more room than every other account in its group (`PICK-01`), or when no other account has
  room. Codex has no other app, so nothing is spared.
- **PICK-06** Among near ties, the account whose weekly window resets first wins, since its unused room
  expires first. When the best account by `PICK-01` isn't the other Claude app's account and its peak
  usage is 75% or less, another account wins over it when that account:
  - is in the same group of `PICK-01`'s first step, has known usage, and isn't the other Claude app's
    account;
  - has a peak usage of 75% or less, at most 10 points above the best account's;
  - and has its weekly reset in an earlier 12-hour step, counted from now. A weekly window with no
    reset time ahead counts as no reset, which comes last.

  Among several such accounts, the one with the earliest step wins, and a tie keeps the `PICK-01` order.
  This applies to every app.

`PICK-03` is retired.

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

  Step 5 always runs, even when an earlier step fails. For `claude-code`, the session moves between saved
  accounts are approved between steps 2 and 3 (`LOGIN-13`), and the outgoing login is renewed after the
  switch (`SWITCH-08`).
- **SWITCH-04** hotswap waits up to 20 seconds for an app to quit. If the app is still running, the
  switch fails with "The <app> did not quit. Quit it yourself and try again." When hotswap can't tell
  whether the app runs, the switch fails before step 1, as does a desktop sign-in (`SIGNIN-03`): an app
  left running could write its login back. Every switch, by hand or automatic, checks whether the app
  runs before anything it does that can renew a login (`LOGIN-06`): before it reads other accounts' usage
  to choose the target, or else before it renews the target. When the check fails, that read renews no
  saved login, so an expired one's usage reads as unknown, and a switch it chooses fails having
  renewed nothing. That check only guards the renewals: the app can open or quit while usage is read or
  the target renewed, so the switch asks again just before step 1, and quits and reopens the app as it
  finds it then.
- **SWITCH-05** The success message is `<app>: switched to <name> (<email> · 5h 18%, 7d 40%)`,
  including the windows that are known. Under it:
  - when the account is out, which `use` allows without asking, a line says so and when it is back, as
    the list does (`LIST-03`, `LIST-10`): `<name> is out · back 3:40 PM`, or `<name> is out` when that
    isn't known;
  - for `codex`, while a Codex session runs, a line says that running Codex sessions keep their account
    (`CODEX-04`). When a step 5 action fails, hotswap prints a warning
  that says what to run, such as `codex app-server daemon restart`.
- **SWITCH-06** hotswap makes one switch at a time, across every command and hook.
- **SWITCH-07** `hotswap <app> next` switches to the account that `PICK-01` chooses, and its success
  message (`SWITCH-05`) says why, first in the parenthesis: `switched to work (most room · <email> · 5h
  18%, 7d 40%)`. The reasons:
  - `most room`: the lowest peak usage (`PICK-01`, `PICK-05`);
  - `only one with room`: no other account has room;
  - `its week resets first`: a near tie, won by the weekly reset (`PICK-06`);
  - `next in line`: no account's usage is known, so the next in saved order.

  When no other account has room, it switches nothing and says why, account by account (`SWITCH-09`):
  "No other <app> account can take over: <reasons>."
- **SWITCH-08** A running Claude Code session keeps its access token in memory. It reads the login again
  only after a `401`, near the token's expiry, or when it has no token, and a usage limit is none of
  these. So after every `claude-code` switch, hotswap renews the outgoing account's saved login and saves
  it as `LOGIN-06` does. That ends the old access token: a session still on it gets a `401` at its next
  request, reads the login again, and moves to the new account.
  - The renewal is a step of its own after the switch, so it never delays or fails the switch.
  - It is skipped when the outgoing login wasn't a saved account's, or is the target.
  - It is skipped when the login is the app's login again by the time the step runs (`LOGIN-07`).
  - A renewal the token endpoint rejects marks the login expired (`OUT-01`). Any other failure is only
    logged: `claude-code: sessions still on <name> stay on it until they restart (<reason>)`. A renewal
    that goes through is logged too: `claude-code: moved sessions still on <name> to the account in use`.
- **SWITCH-09** Why hotswap can't switch to an account reads, for each other saved account without room:
  `signed out`, with the reason only when the login expired (`signed out (login expired)`), else
  `out until <time>` when its full windows' reset is known (`PICK-04`), else `out`. Accounts with the
  same reason share it, in saved order: `a is signed out (login expired) · b, c are out until Tue 10 AM`.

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

  If hotswap can't save the current login, it refuses and changes nothing. `oauth:` entries that hold
  tokens hotswap can't read, or only blank ones (`LOGIN-07`), are a login it can't save, not an empty
  one.
- **SIGNIN-04** The interactive sign-in runs in the client's own process, because it needs your
  terminal and browser, or a host's window. The daemon saves the outgoing login before it, and reads
  and saves the new login after it, so no login crosses the API (`API-21`). The CLI and hosts use the
  same steps (`API-59`–`API-65`). `login` refuses an app that isn't installed here with its absence
  line before it begins (`INST-06`), such as `codex isn't installed (…)`. When the program the daemon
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
  - `claude-code: spare is out until 3:40 PM, so hotswap switched to work`;
  - `claude-code: spare is out until 3:40 PM, and no other account has room, so hotswap stays on it`;
  - `codex: spare is out until 3:40 PM, and auto-swap is off, so hotswap stays on it`.

  A Codex sign-in that switches away quits and reopens the Codex app, and restarts its daemon, twice:
  once to install the new login, and once to leave it. A new account with room, or whose usage is
  unknown, stays, sessions waiting at the usage limit decide again (`WAIT-06`), and stalled Codex
  threads continue (`CODEX-10`). The desktop app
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
- **OUT-06** hotswap logs each new mark once: `<app>: <name> is signed out (<reason>); sign in again
  with hotswap <app> login`. The reason names the service that refused the login (`Anthropic rejected
  it`, `OpenAI rejected it`), or is `login expired` or `logged out`.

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
- **LIMIT-04** The settle time is 65 seconds, on every OS. After a switch, a running session's next
  request on the old login gets a `401` (`SWITCH-08`), and the session reads the login again. That read
  can come from a cache up to 30 seconds old, and a stale read is tried again 30 seconds later, so a
  session that just failed can send requests on the old login for up to 60 seconds after a switch.
- **LIMIT-05** A hook does nothing when the session's environment bypasses the saved login (`APP-02`).
  Neither does a host's session request whose `environment` names such a variable (`API-50`).
- **LIMIT-06** A hook never fails the session. An error goes to the log, and the hook exits 0.
- **LIMIT-07** hotswap logs every decision with the reason, for example:
  - `claude-code: limit hit on work, staying: the session was still on the previous login`;
  - `claude-code: limit hit, the active account is out (5h 3%, 7d 20%): work -> personal`.

  A decision that finds no other account with room (a wait, or a stay without a wake) adds why for each
  account (`SWITCH-09`): `claude-code: limit hit on work, waiting until 2 PM: every account is out; home:
  out until 1:30 PM · spare: signed out (login expired)`.

## Waking sessions (`WAKE`)

- **WAKE-01** To wake a session, the hook exits with code 2 and writes the message to standard error.
  Claude Code passes the message to the session, which continues. A host gets the message in a
  `continue` verdict instead, and sends it to the session itself (`API-51`).
- **WAKE-02** A wake waits until the settle time after the last switch has passed, or until the
  session's transcript shows that Claude Code noticed the switch (`WAKE-06`). A switch that lands during
  the wait starts the wait again.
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
- **WAKE-06** From version 2.1.326, Claude Code stops its own automatic continue within about 30 seconds
  after its login changes, and asks for a prompt. The session is on the new login by then, so a wake
  goes out as soon as the session's transcript records that, without waiting for the settle time. The
  entry counts when:
  - its `type` is `system` and its `content` holds `your login changed`, as in `Automatic continue
    stopped · your login changed or ended · send a prompt to continue`;
  - it comes after the end the transcript had when the hook's event reached the daemon;
  - its `timestamp` is at or after the last switch.

  So an entry from before the hook doesn't count, and a failure soon after an early wake waits out the
  settle time instead of losing its wake to `WAKE-03`. The daemon watches the transcripts of the
  sessions whose wakes it holds, and reads one within about a second of a write. The settle time stays
  the backstop, and a turn end without a transcript path waits for it.
- **WAKE-07** A session's own wake is dropped when the session ran a turn since its hook's event reached
  the daemon, such as when you sent a prompt while the wake waited. hotswap reads the transcript from
  that point when the wake would go out:
  - After a `StopFailure`, a turn ran when the latest `assistant` entry is a reply, not an API error
    (`isApiErrorMessage`).
  - After a `Stop`, a turn ran when an entry that starts a turn comes first, and the latest `assistant`
    entry after it is a reply, not an API error. A `user` entry starts a turn: a prompt, a task
    notification, or Claude Code's own automatic continue. One whose content is all tool results
    doesn't: it belongs to the turn that called the tool. The turn that just ended can write its last
    replies after its `Stop` hook started, and those don't count.

  A wake left for a session (`WAKE-05`) is judged from the `Stop` that delivers it. A wake about headless
  sessions the session started (`HEADLESS-04`) still goes out. The verdict for a dropped wake is `done`
  with `nothing_to_do`, and the debug log says `claude-code: dropped the wake for session <id>: it ran a
  turn since the limit`.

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

`WAIT-04` is retired.

## Early switch (`EARLY`)

A turn that fails at the limit can open Claude Code's `/rate-limit-options` menu, which holds the
session until you answer it. So hotswap switches before the active account reaches its limit.

- **EARLY-01** hotswap checks the active account whenever it has a fresh reading of it: a reading the
  service just gave, not one reused from the last 20 seconds (`USAGE-04`). The reading comes from:
  - a turn end, at most once every 5 minutes across all sessions of an app. The endpoint rate-limits
    each login after a few calls, so turn ends read this sparsely. A turn end's check runs even when it
    reuses a reading;
  - any other read that needs usage (`USAGE-08`), such as `list`, `next`, a host's `accounts.list` with
    `refresh`, or the end of a wait. The check reuses that reading, so it adds no call to the active
    account. It runs once the read's own request is answered, so `list` shows its table as it read it,
    with no line about the switch; the log has the switch as usual. Readings in quick succession are
    checked once, and a reading of an account the app has switched off since isn't checked. A read
    that decides by a rule of its own on the same reading, a usage limit (`LIMIT-03`), a spent reset
    (`RESET-15`), or a new login (`LOGIN-12`), isn't checked again.

  The check runs only while the app's auto-swap is on and at least two logins are saved, so never for
  `claude-desktop`. It counts as the turn end's check for the 5-minute spacing. It reads the other
  accounts only when the active account is out, or at the early-switch percentage or more on either
  window, reusing readings under 20 seconds old. A check on a reading taken for something else logs that
  the account has room, or that no other account is better, only in the debug log.
- **EARLY-02** Whenever hotswap has a fresh reading of the active account and the check reads the other
  accounts, it decides:
  - If the active account is out, it switches to the account `PICK-01` chooses.
  - If another account with room is below the percentage, it switches to the one `PICK-01` chooses
    among those.
- **EARLY-03** An early switch wakes nothing: no turn failed. Sessions use the new account within the
  settle time (`LIMIT-04`). A switch made this way is otherwise the same as one at a turn end: for
  Claude Code, the old login is renewed (`SWITCH-08`); for Codex, the switch is `CODEX-03`'s, and the
  stalled threads continue (`CODEX-10`).
- **EARLY-04** The early-switch percentage is 90%. It is part of auto-swap and has no setting of its
  own. A debug setting can change it to 50–99% or turn it off (`SET-04`).
- **EARLY-05** A usage-limit note that was handled earlier does not stop the check.
- **EARLY-06** When a Claude Code turn ends on a `near_limit` note (`LIMIT-02`) that hotswap has not
  handled, the check runs at once: it skips the 5-minute spacing and reads the active account fresh.
  The account is about to run out, and waiting for the spacing could let a turn fail at the limit
  first. The note counts once, and hotswap remembers it with the handled notes. With the early switch
  off (`EARLY-04`), the note changes nothing, since only an out account would move.

## Headless Claude Code sessions (`HEADLESS`)

- **HEADLESS-01** Only `CLAUDE_CODE_ENTRYPOINT=sdk-cli` (`claude -p`) hands a failure to the daemon.
  A TypeScript Agent SDK session reports `sdk-ts` and can keep its input open. Its hooks wait for
  verdicts on both `Stop` and `StopFailure`, as interactive hooks do.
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
- **HEADLESS-06** Both a single string prompt and an open input stream report `sdk-ts`. A single
  prompt can finish before the wake reaches the SDK. A host that needs automatic continuation
  must keep streaming input open through the wake, or handle `session.turn_ended` itself and
  disable the hooks (`API-55` to `API-57`).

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
- **CODEX-02** When a check finds the active account out, hotswap switches to the account `PICK-01`
  chooses. When it is at the early-switch percentage, hotswap switches as in `EARLY-02`. The check runs
  at a turn end, at a limit, and on any fresh reading of the active account (`EARLY-01`), such as the one
  `list` takes.
- **CODEX-03** A `codex` switch:
  1. quits the Codex app if it is open;
  2. replaces `auth.json` (mode `0600`);
  3. restarts Codex's background daemon when it runs. The daemon is any process of the user hotswap runs
     as whose command line contains `app-server --listen unix://` and `--managed-daemon`, with any flags
     in between. Another user's daemon holds that user's login, not this one;
  4. reopens the app if it was open. The app keeps running in the menu bar after its window closes, so
     before it quits the app, hotswap counts the app's windows on screen. With none, it reopens the app
     hidden, in the background, so it comes back to the menu bar without a window. When the windows can't
     be counted, it reopens the app as usual. A minimized window, one on another Space, and one of an app
     hidden with Cmd-H aren't on screen.

  The Codex app and its daemon read the login once, when they start. In testing, the daemon kept a
  revoked login for an hour until it restarted.
- **CODEX-04** Codex sessions already running in a terminal keep the account they started with. New
  Codex runs and the app use the new account. A Codex switch by hand (`use`, `next`) says so under its
  line, but only while such a session runs: `Running codex sessions keep their account until you restart
  them.` A session is any process of the user hotswap runs as whose program is `codex`, run as anything
  but `app-server`: the switch restarts Codex's daemon and reopens the app, so those move. When the
  processes can't be listed, the line shows.
- **CODEX-05** hotswap continues a Codex thread that stopped at a usage limit. It does so when the
  transcript shows the limit, and an account became usable (`CODEX-10`) since it last continued that
  thread:
  1. About 10 seconds after the switch, once the restarted daemon is up, hotswap runs
     `codex queue --thread <id> --message <wake message> --resume`. After a spent reset with no switch,
     no daemon restarts, so it runs at once.
  2. Codex's daemon runs the continued turn with the new login, whether the thread started in the app,
     a terminal, or `codex exec`. A terminal session that stopped at the limit doesn't show the
     continued work until `codex resume <id>`.
  3. If the command fails, the log says to run `codex resume <id>`.

  With no earlier continuation of the thread, any earlier switch counts, which covers a terminal
  session that stopped on the old account. hotswap continues a thread at most once each time an account
  becomes usable, so a thread that fails on the new account too is left alone until the next time. It
  continues nothing while every account is out or auto-swap is off. It remembers continued threads for
  a day. The message is the one in `WAKE-04`.

  hotswap never continues a thread a client holds (`API-79`, `API-80`): that client runs the thread in a
  Codex process of its own, which a second process continuing the thread would race. The client gets
  the continuation as its own turn end's verdict (`API-54`) instead.

  hotswap never continues a sub-agent thread, one another thread spawned. Codex refuses `codex queue` for
  it, and the wake message to its parent tells the agent to restart its sub-agents. A thread is a
  sub-agent when its rollout's first line, Codex's `session_meta` entry, has
  `payload.source.subagent.thread_spawn`, which names the parent in `parent_thread_id`. hotswap reads at
  most 256 KB of that line when it handles the thread's limit marker. Its marker still counts for the
  check (`CODEX-01`, `CODEX-08`), so it can switch, but the thread is never planned a continuation, and
  never stalled (`CODEX-10`). The debug log says so once per marker: `codex: thread <id> is a sub-agent,
  so its parent continues it`. A first line that can't be read counts as no sub-agent's.
- **CODEX-06** hotswap runs Codex commands with the first `codex` that works:
  1. the configured binary (`SET-06`);
  2. `codex` on `PATH`;
  3. the CLI bundled inside the Codex app.
- **CODEX-07** Codex runs a hook only after you approve its exact command. Codex records the approval
  in `config.toml` under `[hooks.state]`, in keys like `"<hooks.json path>:stop:0:0"`: the hook file, the
  event, and the hook's place. One
  approval covers every Codex account. hotswap's hook command stays the same while hotswap is run from
  the same path (`INST-02`), so a rebuild or an upgrade never asks again; `install` run from another path
  changes the command, and so asks for the approval again (`INST-01`).
- **CODEX-08** Codex runs no `Stop` hook for a turn that fails at a usage limit, such as when the
  workspace is out of credits. The limit marker in the thread's rollout is then the only sign. So the
  daemon also watches the rollouts:
  - Codex writes each thread to `$CODEX_HOME/sessions/<year>/<month>/<day>/rollout-<time>-<thread
    id>.jsonl`, where the thread ID is a UUID. A thread keeps writing to the folder of the day it
    started. For a thread its app server runs, Codex adds `_` and more after the thread ID, as in
    `rollout-<time>-<thread id>_<uuid>.jsonl`, and one thread can have several such files. The thread is
    the UUID right after the time, whatever follows it.
  - A file named like a rollout, `rollout-*.jsonl`, whose name doesn't say its thread is read for it in
    its first line: Codex's first entry, of type `session_meta`, whose `payload.id` is the thread ID, a
    UUID. hotswap reads at most 256 KB of that line. When neither the name nor the first line says the
    thread, a limit in that file goes unseen, so the daemon logs `codex: couldn't tell which thread
    <file> belongs to, so auto-swap at a usage limit may miss that thread`, once per file each time it
    starts, however often Codex writes to it. No command prints it, and `doctor` notes it (`INST-05`).
  - The daemon watches `$CODEX_HOME/sessions` and every folder below it, or the nearest folder that
    exists until it appears (`LOGIN-03`). When it appears, the files already in it count as written,
    since a rollout written before the watch moved there made no event of its own. It gathers the files
    written for a second, then reads the last 200 KB of each rollout among them.
  - It acts on a rollout's latest limit marker when the marker is no more than 2 minutes old and not
    handled yet (`CODEX-01`). So a daemon start, or a rollout written again after a pause, never acts
    on an old limit.
  - It handles those markers as a `Stop` hook that found them, with `waits` off: one check with a fresh
    read (`CODEX-01`, `CODEX-02`), then each thread's continuation (`CODEX-05`). The guards are the
    same: nothing switches or continues while auto-swap is off or every account is out, and a thread
    continues at most once each time an account becomes usable.
  - A thread a client holds (`API-80`) is left to its client: its marker is handled and the check runs,
    but it isn't continued.
  - It logs `codex: thread <id> stopped at a usage limit without a turn end`.
- **CODEX-09** A limit marker counts only in the thread's latest turn. Codex records the start of each
  turn as an `event_msg` entry whose `payload.type` is `task_started`. A marker with such an entry after
  it in the tail belongs to a turn that is over: the thread ran again, so that limit no longer stops it.
  As with markers, only a whole entry counts, and text that quotes one doesn't. Both the `Stop` hook
  (`CODEX-01`) and the rollout watch (`CODEX-08`) apply this, and so does the check before a
  continuation (`CODEX-11`).
- **CODEX-10** A thread that stopped at a limit and wasn't continued since is **stalled**. Stalled
  threads continue (`CODEX-05`) whenever an account becomes usable, though no turn end of theirs is new:
  - after any `codex` switch: by hand, by auto-swap, including one on a fresh reading (`EARLY-01`), or
    by a sign-in through hotswap (`SIGNIN-02`);
  - after a login hotswap didn't switch to (`LOGIN-12`), such as a sign-in in the Codex app, when the new
    account isn't out;
  - after a spent reset (`RESET-15`);
  - when a saved account is back. While a thread is stalled and auto-swap is on, the daemon keeps one
    timer, a minute past the earliest time a saved account that is out is back, by the last reading of
    it (the time its full windows reset, `PICK-04`). When it fires, hotswap checks the active account as
    at a limit (`CODEX-02`), with a fresh read, so it switches off an account that is still out. Then the
    stalled threads continue.

  Each logs why: `codex: <why>, so <n> threads that stopped at a usage limit continue`. A thread a
  client holds is left to its client (`API-80`). A sub-agent thread is never stalled, so it neither
  continues nor keeps the timer (`CODEX-05`). With auto-swap off, nothing continues.
- **CODEX-11** Before hotswap continues a stalled thread itself, it reads the thread's rollout again.
  hotswap keeps the rollout's path with the thread's handled marker (`CODEX-01`). When the rollout's
  latest turn no longer ends at a limit (`CODEX-09`), or the rollout is gone, the thread ran again some
  other way, such as `codex resume`. It is no longer stalled, and isn't continued: `codex: thread <id> ran
  again since its usage limit, so it isn't continued`. A rollout that can't be read leaves the thread
  stalled.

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

## Commands (`CLI`)

- **CLI-01** The usage is `hotswap [app] <command>`. Without an app, a command acts on every app
  where that makes sense. `hotswap <app>` alone lists that app. `all` in the app position means every
  app; `help` doesn't mention it.

  | Command | What it does |
  | --- | --- |
  | `list [--json]` | Saved accounts, usage, and banked resets (`LIST`). `--json` prints the API's snapshot instead (`API-32`), which also has the full emails, login expiry, the plan, and Fable's share of the weekly limit (`LIST-14`). |
  | `<app> use <name>` | Switch to `<name>` (`SWITCH`). |
  | `<app> next` | Switch to the account with the most room (`SWITCH-07`). |
  | `<app> rename <old> <new>` | Rename an account (`ACCT-06`). |
  | `<app> remove <name>` | Remove a saved account (`ACCT-07`). |
  | `[app] reset <name> [<kind\|id>]` | Spend one of the account's banked resets: a full one, or the kind or the reset named (`RESET-08`–`RESET-16`). |
  | `[app] reset list [<name>]` | Each account's banked resets by kind, with its plan (`RESET-17`). |
  | `<app> login` | Sign in to another account and save it (`SIGNIN`). |
  | `auto [on\|off]` | Show or set auto-swap: switching on its own near a usage limit. |
  | `<app> auto [on\|off\|default]` | The same for one app; `default` follows the setting above. |
  | `debug [on\|off]` | Show or set detailed logging, and show the debug overrides (`SET-04`). |
  | `install [--no-auto]` | Set up hooks and the background service (`INST-01`). `--no-auto` starts with auto-swap off. |
  | `uninstall [--purge]` | Remove hotswap and everything it set up: the hooks, the background service, and the program (`INST-04`). `--purge` also deletes the saved accounts. |
  | `doctor` | Check the setup (`INST-05`). |
  | `help` | Show the commands. |
  | `--version` | Print `hotswap <version>`, this build's version; `-V` too (`CLI-03`). |

  `hotswap daemon` runs the daemon in the foreground, `hotswap hook <app> <event>` is the hook client,
  and `hotswap api endpoint [--start]` tells hosts where the daemon listens (`API-02`). `help` lists none
  of the hidden commands, none of the `debug` overrides, and not `install --no-service`, which the
  sandbox and tests use.
- **CLI-02** An error prints one line, `hotswap: <message>`, and exits 1. An unknown command says to run
  `hotswap help`. A command that needs an app and has none prints its usage and the list of apps. Output
  that can't all be written, such as to a full disk, is an error too; a reader that went away, such as a
  pager that quit, is not. An error that can't be written to standard error goes unsaid, and the command
  still exits with its code.
- **CLI-03** `help` works on any machine and needs no daemon. `hotswap` with no arguments prints the help.
  `--version` (or `-V`) likewise prints one line, `hotswap <version>`, the version this binary was built
  as, such as `hotswap 0.1.0`; the install scripts and the Homebrew formula read it.
- **CLI-04** Every other command talks to the daemon. If no daemon answers, the command starts it,
  through the background service when it is installed for this home (`DMN-08`) and directly otherwise,
  and then tries again.
- **CLI-05** The messages for the other commands:
  - `rename`: `renamed <old> to <new>`.
  - `remove`: `<app>: removed <name>`.
  - `login`: `<app>: saved <name>` or `<app>: updated <name>`.
  - `auto`: `auto-swap default: on`, then one line per auto-swap app, `<app>: on (follows the default)`
    or `<app>: off`.
  - `claude-desktop auto` is refused: `claude-desktop has no auto-swap; switch it by hand with hotswap
    claude-desktop next`.

## The list (`LIST`)

- **LIST-01** The list has a blank line above and below it. The Anthropic apps share one section,
  headed `CLAUDE   ● code  ○ desktop`. Codex has its own section, headed `CODEX`. When the command
  names a single Claude app, that section is headed with the app's title, `CLAUDE CODE` or
  `CLAUDE DESKTOP`. On an OS that can't have the desktop app (`PLAT-03`), the section is Claude Code's
  alone, as when the command names it: headed `CLAUDE CODE`, with no app tags or app names in its notes,
  and the desktop app shows only its absence line (`LIST-08`). A blank line follows each heading, and
  one separates sections. Headings carry no totals.
- **LIST-02** Each account takes two lines, a third for its Fable bar, and the resets line. Two blank
  lines separate accounts. For example:

  ```
    ● work (code/desktop)  READY             5h    ████░░░░░░░░   38%  resets 11 PM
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
  - **The status word:** `READY`, `LOW`, or `OUT`, in green, yellow, or red.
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
  - for a window with no future reset time, `starts on first use`: the window starts with the account's
    next message.
- **LIST-04** Each Claude app reads usage with its own login. When the other Claude app's reading
  differs in status, a line in the bar column after the bars shows it, such as
  `desktop: LOW (5h 81%, 7d 20%)`.
- **LIST-05** Without a reading, the bar column shows `usage unknown` (dimmed), or the signed-out mark's
  message in red (`signed out`) for a signed-out login. An expired login (`LIST-07`) says so in the status
  column instead, so an account whose login expired in every app it is saved on shows nothing more in
  the bar column. While the service asks hotswap not to call, `usage unknown` says until when: `usage
  unknown (usage checks rate-limited until 1:34 PM)`.
- **LIST-06** Rows are ordered:
  1. accounts in use;
  2. ready accounts, then low accounts, each with the most room first;
  3. out accounts, the soonest back first;
  4. accounts with unknown usage.
- **LIST-07** A login's expiry is its refresh token's expiry, when the app reports one. For the active
  login, hotswap reads it live. The row's second line shows in the status column:
  - a red `login expired` when the login expired: it is signed out because its renewal was refused
    (`OUT-01`), or its expiry has passed. In the Claude section, when only one of the apps the account is
    saved on has an expired login, it names that app: `login expired (code)`;
  - otherwise, when a login expires within 3 days, a yellow `! expires <date>`. The date itself is in
    `list --json` (`LIST-14`). hotswap renews a saved `claude-code` login 5 days before it expires
    (`LOGIN-15`), so the warning means those renewals failed, or the app's own login went unused.

  Another Claude app's reading (`LIST-04`) leaves out an app whose login expired, since the status column
  says it.
- **LIST-08** Notes appear above an app's accounts, indented like the rows and followed by a blank
  line. An absent app (`INST-06`) shows only its absence line, as `! <line>` without the short app
  name, since the line names the app, such as `! codex isn't installed (no codex command on your
  PATH)`. Otherwise an app with a setup problem shows only that problem,
  judged with the command's environment (`API-30`), as `doctor` does:
  - its setup problem;
  - `! not logged in`;
  - `! chat is signed out` (`DESK-03`);
  - `no saved accounts`;
  - `! login expired: <names> · sign in again with hotswap <app> login`, naming the accounts whose saved
    login in that app expired (`LIST-07`), in saved order;
  - `! signed out: <names> · sign in again with hotswap <app> login`, the same for the other signed-out
    logins (`LIST-05`);
  - for `claude-code` within the settle time, `switched to <name> 12s ago · sessions catch up within
    65s`, which names the settle time.

  A note that would pass 100 columns goes on at its next ` · ` part, on a line of its own under the
  note's first part.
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
  - A kind with no reset usable now is fainter still, with when it becomes usable in parentheses:
    `3 Fable (usable in a few minutes)`. The reasons (`RESET-06`) read:
    - a cooldown: `usable in a few minutes`;
    - blocked by the weekly window: `usable <time>`, the weekly window's reset time (`LIST-10`), or
      `usable after the weekly reset` when that isn't known;
    - held until a limit: `usable at a limit`;
    - Codex's applicable count: `Codex: not applicable now`;
    - any other: `not usable now`.
  - A kind with some usable shows the usable count, then the rest and why:
    `1 Fable (+1 usable Sat 2 PM)`.
  - Last comes the earliest end of any reset: `next expires <date>`, or `expires <date>` when the account
    holds one reset.

  An account whose resets are unknown but whose Codex credit count is known (`RESET-03`) shows the count
  alone: `↻ 2 resets`. An account without resets, or whose resets are unknown otherwise, has no resets
  line.
- **LIST-14** The list has one view; there is no `-v`. What it leaves out stays in `list --json`
  (`API-32`): each full email, each login's expiry date, the plan, and Fable's share of the weekly limit.
  Each kind of banked reset, with what it clears and when it expires, is in `reset list` (`RESET-17`),
  which also shows the plan's short name (`USAGE-12`). The windows a reset clears read `5h`, `weekly`, `Opus weekly`, and `Sonnet
  weekly` there; the extra weekly usage (`seven_day_overage_included`) reads `Fable weekly` for a Fable
  reset and `weekly` otherwise.
- **LIST-15** Every field of the snapshot is drawn by `list` or `reset list`, or named, with the reason,
  as one they leave out. Each field `list` leaves out is named with the reason, and with whether
  `reset list` shows it; a test checks both, so the views and the API can't drift apart.
- **LIST-16** An account with a Fable reading (`USAGE-11`) shows a third bar, labelled `fable`, for
  Fable's own weekly allowance, under the weekly bar. It is drawn as `LIST-03` draws a window, with
  `starts on first use` when it has no reset time.
- **LIST-17** A reading that stands in after a failed refresh (`USAGE-05`, `USAGE-06`) shows as plain
  bars, with no note, as a fresh one does. It stands in for at most 10 minutes after the service gave
  it; after that, the account's usage is unknown (`LIST-05`). The list applies no age of its own: the
  daemon's snapshot says whether a reading still stands in (`API-29`).
- **LIST-18** Every line of the list that shows a window fits in 100 columns, with both Claude apps'
  marks, a 30-character email, Fable bars, and a red `login expired` in the status column: one with a
  reset time, and one that hasn't started (`starts on first use`).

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
- **SET-06** The paths to the Claude desktop app, the Codex app, and the `codex` binary are settings,
  with defaults per OS (`PLAT`).

`SET-05` and `SET-07` are retired.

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
  hook client exits 0. A rename or a settings change is saved before the daemon answers it; one it
  can't save changes nothing and fails with `internal` (`API-40`).
- **DMN-07** While nothing happens, the daemon uses no CPU. Only a watched file changing, a request, or
  a timer it set wakes it. It sets timers for waits, and, only while a client subscribes to events, for
  the next moment an app's entry changes by time alone (`API-46`). While Codex runs, its rollouts
  change often, and the daemon reads them at most once a second (`CODEX-08`); while Codex is idle, they
  cost nothing.
- **DMN-08** The daemon runs as a background service (`PLAT-01`), which starts it at login and restarts
  it if it fails. A daemon that exits cleanly, such as one that finds another daemon running, is not
  restarted. The service also carries the `PATH` from install time, so the daemon finds the same
  `codex` you do. There is one service per user: installing from a second `HOTSWAP_HOME` replaces it.
  The service records the `HOTSWAP_HOME` it was installed from, or none for the default home, and it
  counts as installed only for that home: hotswap starts the daemon through it, and `uninstall` removes
  it, only from there. Every other home starts its daemon directly.

  On Linux the service needs systemd. A system without `systemctl` on `PATH`, as most containers are,
  has no service manager to run it, so it has no service at all, whatever unit file is there: hotswap
  starts the daemon directly, `uninstall` has no service to remove, and `install` and `doctor` fail
  (`INST-01`, `INST-05`), each saying `this system has no systemd user service manager (no systemctl),
  so hotswap can't keep switching in the background; hotswap needs systemd and doesn't fit a system
  without it`. A `systemctl` that is there and fails is an error as before.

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
  the daemon's hello, unless the request sets a field added later (`API-12`).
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

  The one exception is a **retired** request or field. It leaves the daemon's capabilities, and a
  retired request then answers `unknown_request`. Since a client checks a capability before it relies
  on one (`API-11`), a client that follows that rule sees the request gone, not changed. hotswap retires
  only what has had no client but its own.
- **API-11** The daemon's `hello` lists its capabilities: each request kind it handles, such as
  `accounts.use`; each event kind it sends, such as `event.switched`; and each optional request field
  added after its version began, as `<request kind>.<field>`. A client checks a capability before it
  relies on it.
- **API-12** The daemon ignores request fields it doesn't know. So a client sends a field that was
  added later only when the daemon lists its capability: it waits for the daemon's hello, and sends a
  request that sets one only once the hello lists it.
- **API-13** A client ignores fields it doesn't know, and progress and events of kinds it doesn't know.
  Every enum value the daemon sends is open: a client shows or skips a value it doesn't know, and never
  fails on it.
- **API-14** A request of a kind the daemon doesn't know gets `unknown_request`. A request with a
  missing or invalid field gets `bad_request`, which names the field.
- **API-15** The CLI and the hook client check the version and the capabilities they need, like any
  client. A daemon from another build that passes keeps serving them. One that doesn't, or that answers
  something the CLI can't read, makes the CLI say one thing however it found out: `the daemon is a
  different hotswap version; restart it with hotswap install` (`INST-03`). The hook client exits 0.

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
  - whether the app uses it now;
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
  - the plan the service reports (`USAGE-02`), or `null`: its id as the service gives it, and its short
    name (`USAGE-12`), or `null` when it has none, so no client shows the service's id to a person;
  - the banked resets of the reading, or `null` when they are unknown (`RESET-03`): how many the account
    holds and how many can be used now; each kind (`RESET-07`) with its count, its usable count, why
    the others can't be used, and when a blocked one becomes usable, when that is known (`RESET-06`); the
    earliest end of any; and each reset with its id, kind, label, the windows it clears, its count, its
    end, and whether it can be used now and why not;
  - when the resets are unknown but Codex gave their count, that count (`RESET-03`), or `null`.
- **API-28** Every value is as of `as_of`. A window whose reset time has passed shows 0% and no reset
  time, as `list` does (`LIST-03`), and so does Fable's allowance. A reset that has ended, or hasn't
  started, isn't listed (`RESET-04`).
- **API-29** `accounts.list` first saves each app's active login if it is new (`LIST-11`). With
  `refresh`, it reads usage as `list` does (`USAGE-04`–`USAGE-06`, `PERF-04`). Without it, it reads no
  usage, and answers with the readings the daemon has: one under 20 seconds old as `recent`, else the
  last one under 10 minutes old as `stand_in` (`USAGE-05`), else `unknown`. A host refreshes when a person
  asks, never on a timer (`USAGE-08`). A refresh that gets a fresh reading of an app's active account
  runs the early-switch check on it after the answer (`EARLY-01`), so a switch can follow; subscribers
  hear of it as of any switch.
- **API-30** A request may carry `environment`: the names of the variables that are set, and not empty,
  where the client runs the app. The daemon judges Claude Code's variables (`APP-02`) by these names,
  and the rest of each app's setup by itself. It never receives the variables' values.
- **API-31** While an app has a setup problem, a request that changes its accounts or logins is refused
  with `setup_problem`: `accounts.use`, `accounts.next`, `accounts.rename`, `accounts.remove`,
  `accounts.reset`, and `sign_in.begin`. A problem that makes the app absent (`not_installed`,
  `not_available`) refuses only those that act on its live login: `accounts.use`, `accounts.next`,
  `accounts.reset`, and `sign_in.begin` (`INST-06`).
- **API-32** `hotswap list --json` prints the snapshot that `accounts.list` gives with `refresh` and the
  command's environment. `hotswap list` draws the same snapshot as text (`LIST`), and `hotswap reset
  list` draws its banked resets (`RESET-17`). Neither needs a request of its own.
- **API-33** `accounts.use`, `accounts.next`, `accounts.rename`, and `accounts.remove` do what their
  commands do (`SWITCH`, `ACCT`). Their results carry the account's entry, except that `accounts.remove`
  names the account by key and name. A switch's result also carries the account it switched from, and
  the warnings of `SWITCH-05`, each as a code and a message.
- **API-34** `accounts.verify` lists the saved `claude-code` logins whose unexpired token belongs to
  another account, for `doctor` (`INST-05`). When a saved login can't be read or is missing from the
  vault, or Anthropic can't be reached to say whom its token belongs to, it fails (`internal`,
  `couldn't check the saved logins`) rather than count that login as filed right.
- **API-66** `accounts.reset` spends one banked reset (`RESET-08`–`RESET-15`). It names the account,
  optionally the app, and what to spend: a `kind`, or a `reset_id`, not both. A request that names
  neither spends a full reset, as one with `kind` `full` does, so no request spends a Fable reset or
  another kind without naming it (`RESET-09`); hotswap's CLI always names the kind. Without an app, the
  daemon finds it (`RESET-14`). Its result, `reset_spent`, carries:
  - the app, the account's entry after the spend, the reset it spent (id and kind), the windows
    Anthropic says it cleared, and how many windows Codex says it reset;
  - what the app's active account did (`RESET-15`): nothing, because auto-swap is off (on which); it is
    the account; it switched (from which, to which, whether the account it left was out or near its
    limit, and the warnings of `SWITCH-05`); it stayed, with room, and the account is ready when needed
    (on which); it stayed on an out account, with no other account with room (on which); or the switch
    failed (on which, to which, and why);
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
  | `shutting_down` | The daemon stops before it answers. | |
  | `internal` | `API-40`. | |

- **API-40** An error inside hotswap, such as a file that can't be read, is `internal`. Its message says
  what failed, such as `couldn't find the account`, and `hotswap.log` has the cause. The CLI adds where
  the log is: `couldn't find the account; the log says why: <log path>`.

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
  - from a hook client, the ID of the app's process that ran the hook (`CLAUDE_PID`).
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
  | `claude-code stop-failure`, interactive or TypeScript SDK | `usage_limit` | on |
  | `claude-code stop-failure`, headless (`HEADLESS-01`) | `usage_limit` | off: its exit code can't wake the session (`HEADLESS-03`) |
  | `codex stop` | `completed` | off: the switch may quit the app that ran it (`CODEX-01`) |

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
- **API-81** When a hold ends, any turn claim remains in effect. Ending a hold continues
  nothing by itself.

- **API-82** `session.recovery` registers the latest client-run Codex turn by session ID, turn ID
  and an opaque claim. The claim survives a disconnect or restart for the continued-thread retention
  period and while a handled marker for that thread remains. State with claims requires version 3
  so an older daemon cannot forget them. State without claims remains at version 2.
  The daemon still checks limits and switches. It never continues that turn through its own
  command. A verified later start supersedes the claim. A missing start is ambiguous.
- **API-83** A matching `limit` checks once and a later `retry` rechecks eligibility. Require a
  matching rollout and latest turn before granting. Persist the grant before answering `continue`.
  Only a matching `confirm` records the continuation and announces it. `cancel` closes it without
  announcing. A competing claim, superseded turn or spent grant receives `done` with `recovery_closed`.
  Only the first matching confirmation or cancellation can settle a grant.

### Signing in

- **API-59** `sign_in.begin` starts a sign-in for an app. The daemon saves the outgoing login
  (`LOGIN-01`) and answers with a sign-in ID, when the sign-in expires, the client's step, and the
  warnings of `SWITCH-05` for what reopening the desktop app couldn't bring back.
- **API-60** The steps:
  - `claude-code`: `run` `claude auth login`.
  - `codex`: `run` `codex login`, adding `CODEX_HOME` set to a new, private folder in hotswap's data
    folder, whose `config.toml` keeps the login in a file (`SIGNIN-02`). The daemon returns the name
    `codex`. The client chooses its executable. For `hotswap codex login`, the command looks up
    `codex` locally in the order in `CODEX-06`, even when an older daemon returns an absolute path.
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

`API-67` to `API-78` are retired.

## Install, uninstall, doctor (`INST`)

- **INST-01** `hotswap install` prints what it did, then under `Left to do:` only the steps not done
  yet, numbered, and nothing at all when none is left:
  1. writes the Claude Code hooks (`LIMIT-01`) into `~/.claude/settings.json` and the Codex hook
     (`CODEX-01`) into `$CODEX_HOME/hooks.json`. It replaces older hotswap entries and keeps every other
     hook, including other commands in the same group. hotswap recognizes its own entries by the
     command, whether the path is single-quoted, double-quoted, or bare. It writes them whether or not
     the apps are installed, so they work once an app is. In `~/.claude/settings.json` it also sets
     `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` to `1` in `env`, keeping the rest of `env`, which turns Claude
     Code's session-account dialog off in every session (`LOGIN-13`);
  2. registers and starts the background service, unless `--no-service` is given: `started the
     background service; hotswap now starts at login`. When it can't, `install` fails with `couldn't set
     up the background service: <reason>`; on Linux without systemd it writes no unit first, and the
     reason says hotswap needs systemd (`DMN-08`);
  3. saves each app's active login, and prints the account in use for each app that isn't absent
     (`INST-06`): `<app>: using <name>`, `<app>: not logged in`, or, when it can't tell whose the login
     is, `<app>: couldn't tell which account is signed in, so it isn't saved yet; check again with
     hotswap <app> list`;
  4. prints the steps left, in order, leaving out what concerns an absent app:
     - add the program's folder (`INST-02`) to `PATH`, if it is missing;
     - approve hotswap's hook in Codex, if Codex hasn't, or if `install` just changed Codex's hook file,
       since Codex approves a hook's exact command (`CODEX-07`): `start codex and accept the prompt, or
       type /hooks`;
     - start a new Claude Code session, so it loads the hooks, only when `install` changed
       `~/.claude/settings.json`: a session already running has the hooks otherwise;
     - add each account to switch between (`SIGNIN`), naming `hotswap <app> login` for each app that
       isn't absent and has fewer than two saved accounts;
  5. on Linux, when systemd doesn't keep this user's services running while the user is logged out
     (lingering is off) and the background service was installed, ends with an unnumbered note:
     `Optional: to keep switching while you're logged out (over SSH, say), run sudo loginctl
     enable-linger <user>`. A lingering state `loginctl` can't report adds no note.
- **INST-02** The hooks and the background service run hotswap by the path `install` was run by, so
  hotswap works wherever it was put, with no fixed install path. That path is:
  - the path the person ran, when it leads to the running program: the path the command's first argument
    names, made absolute, or for a bare name, where `PATH` finds it. A link stays a link, because a link
    is what stays put: Homebrew's `bin/hotswap` keeps its path across `brew upgrade` while the file it
    leads to moves to each version's own folder;
  - otherwise, the running program's own path, as the OS reports it.

  The program must be named `hotswap` (`hotswap.exe` on Windows), the name hotswap knows its own hook
  entries by; `install` refuses another name: `<path> must be named hotswap for hotswap to know its own
  hooks; rename it, then run it again`. Windows' names ignore case, so there the name is read as the file
  spells it: cmd.exe starts `hotswap` by `PATHEXT`'s spelling, `hotswap.EXE`, and the hooks still name
  `hotswap.exe`. A path that isn't valid UTF-8 is refused too. Running `install`
  again from another path moves every hook and the service there.

  A hook's command is `<program> hook <app> <event>`, with the path quoted for the shell when it needs
  quoting. The events are `stop-failure` and `stop` for Claude Code, and `stop` for Codex. The path
  stays the same between builds and upgrades installed in the same place, so the command does too.

  On Windows, Claude Code runs a command in Git Bash when it is installed and in PowerShell otherwise,
  so its hooks give the program's path as `command` and `hook <app> <event>` as `args`, which it runs
  without a shell. Codex runs a command in PowerShell there, so its hook is
  `& '<program>' hook codex stop`, with each single quote in the path doubled.
- **INST-03** `tools/install.sh` builds a release binary, signs it ad hoc on macOS (`PLAT-05`), copies
  it to `~/.local/bin/hotswap`, runs `hotswap install` from there, and restarts the daemon.
- **INST-04** `hotswap uninstall`:
  - removes hotswap's hook entries. It keeps the other commands in a group, drops groups and events
    left empty, and drops the `hooks` key when nothing is left;
  - removes `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` from `env` in `~/.claude/settings.json`, but only while
    it still holds `1`, the value `install` writes, and drops `env` when nothing is left in it. The
    approvals in `~/.claude.json` stay;
  - stops and removes the background service, but only when this home installed it. Where there is no
    service manager, as on Linux without systemd (`DMN-08`), there is no service, so there is nothing to
    remove and `uninstall` goes on. When the service manager is there and can't remove it, `uninstall`
    fails with `couldn't remove the background service: <reason>` and keeps the service's file, so running it again finishes the job, unless the service manager
    answers that it has no such service. A lookup that fails another way, such as one that is refused,
    doesn't count as that answer. On Windows, `schtasks` fails the same way for both and says which only
    in the display language, so there the answer is a failed lookup with no file for the task in Task
    Scheduler's folder, which reads the same in every language. A daemon of another version can't be asked to stop, so `uninstall` names
    the command that stops it: `pkill -f 'hotswap daemon'`, or on Windows `taskkill /f /im hotswap.exe`.
    A daemon that answers that it is stopping, or closes the connection without answering, as one the
    service manager is stopping does, is already stopping, so `uninstall` waits for it to end and goes on.

  `--purge` also deletes the vault key, every saved login, and hotswap's files, in that order: without
  the key a saved login left behind can't be opened, and when the key can't be deleted, nothing is, so
  running it again finishes the job. The key goes from both places it may be kept, the password store and
  the folder store (`SEC-01`). A password store that isn't there or can't be reached, as on a server with
  no Secret Service, holds no key, so the purge goes on; one that is there and refuses to delete it fails
  the purge. A purge never follows a link: when the vault's folder, or an app's folder in it, is a link,
  it removes the link and leaves what the link leads to alone, since that may hold the user's own files. Saved logins there can't be read without the key, so the purge still
  succeeds, and names each such place: `left <path> alone, since a link led there; the saved logins in it
  can't be read now that the key is gone, so delete them yourself if you like`.
  It holds the daemon's lock while it deletes, so a daemon that starts meanwhile leaves at once; when a
  daemon already holds the lock, such as one still starting, nothing is deleted and `uninstall` fails.
  A folder is removed only when nothing but hotswap's files was in it. The logins the apps use now stay
  as they are: `deleted your saved accounts and hotswap's files; each app stays signed in to the account
  it's using`.

  Once all of that has succeeded, `uninstall` removes the program itself, the way it was installed, so one
  command removes everything. How it was installed is judged from the running program's own path, with
  every link resolved:
  - **the install scripts' path** (`PLAT-01`), when the running program is the file there, not a link
    there that leads elsewhere: `uninstall` deletes it, `removed ~/.local/bin/hotswap`. On Windows it
    removes the install folder, `%LOCALAPPDATA%\Programs\hotswap`. Windows can't delete a running
    program, so hotswap renames it aside in that folder (`hotswap.exe.<pid>.old`), deletes the rest of the
    folder, and starts a hidden PowerShell of its own that waits for `uninstall` to exit, then deletes the
    folder's `.old` files and the folder once it is empty, trying again for 30 seconds while another
    hotswap process still holds one: `removed <folder>; its last file goes as soon as this command exits`.
    When that can't start, it asks Windows to delete them at the next restart (`removed <folder>; its last
    file goes the next time Windows starts`), which Windows allows only to an administrator; when that
    fails too, `uninstall` fails. Then it removes what the install script added to put that folder on
    `PATH`, and only that: on macOS and Linux each line marked `# added by the hotswap installer`, with
    the blank line the script put before it, from `~/.bashrc`, `~/.bash_profile`, `.zshrc` in `$ZDOTDIR`
    (else the home folder), and `~/.profile`, each rewritten in place so a linked file stays linked, and
    fish's `conf.d/hotswap.fish` (in `$XDG_CONFIG_HOME`, else `~/.config`), which holds only that line, as
    a whole: `removed the PATH line from ~/.bashrc`, `removed ~/.config/fish/conf.d/hotswap.fish`. On
    Windows it takes the install folder off the user's `Path`, comparing each entry expanded, without
    case, and without a trailing backslash, and keeping every other entry as written, then tells running
    programs the environment changed: `took <folder> off your Path`;
  - **Homebrew**, when the program is in a Cellar, as `<prefix>/Cellar/hotswap/<version>/bin/hotswap`
    (Homebrew's `bin/hotswap` and `opt/hotswap` links lead there): `uninstall` runs that prefix's
    `bin/brew uninstall hotswap`: `removed hotswap with Homebrew`. When it fails, `uninstall` fails with
    `Homebrew couldn't remove hotswap (<brew's last line of errors>); run brew uninstall hotswap to
    finish`;
  - **anywhere else**, which hotswap didn't put there, it leaves the program and ends with `to remove
    hotswap itself, delete <path>`.

  A program or `PATH` line that can't be removed fails `uninstall` once it has printed what it did.
- **INST-05** `hotswap doctor` prints a report, and exits 1 when any check fails. It never starts the
  daemon, which judges each app's setup (`APP-02`), so without a running daemon an app's setup and
  accounts are unknown and go unsaid. The report shows what the user must fix (`✗`, a failure) or should
  look at (`!`, a warning), and information about a choice the user made, unmarked. A check that passes
  shows only when it says something the user knows hotswap by; one that passes and only says how
  hotswap works inside goes unsaid. Each problem's fix is on its own line under it, indented, as a
  command where there is one:

  ```
  hotswap 0.1.0 · Linux x86_64

    ✓ installed at ~/.local/bin/hotswap
    ✓ running, and starts at login
      detailed logging is on; turn it off with hotswap debug off

  Claude Code 2.1.0

    ✓ hooks installed
    ✓ 3 saved accounts, using side
    ! personal's login expires Dec 15
        sign in again before then with hotswap claude-code login

  Codex 0.50.0

    ✗ Codex hasn't approved hotswap's hook, so Codex won't switch on its own
        approve it: start codex and accept the prompt, or type /hooks
    ✓ 2 saved accounts, using spare
    ✗ main is signed out
        sign in again with hotswap codex login

  2 problems.
  ```

  Each section's heading, then a blank line, then its lines; a blank line between sections; and last,
  the number of failures: `No problems.`, `1 problem.`, or `<n> problems.`
  - **hotswap section**, headed `hotswap <version> · <OS> <architecture>`:
    - where this hotswap is, as `install` would name it from here (`INST-02`): `✓ installed at <path>`;
      a folder missing from `PATH` warns, with the line to add it; a program the hooks can't name fails,
      with the reason;
    - the daemon and the background service: `✓ running, and starts at login` when both are so, else
      each on its own line. A daemon that isn't running fails, with `hotswap list` to start it. A daemon
      that speaks another API version, lacks a capability the CLI needs (`API-15`), or answers what the
      CLI can't read fails, and one of another build that still serves this one warns, both as `the
      daemon is a different hotswap version`, with `restart it with hotswap install`. A missing service,
      one not loaded, one installed for another home (`HOTSWAP_HOME`), and an OS without one warn; a
      Linux system without systemd fails, with the reason `install` gives (`DMN-08`);
    - the vault key kept in a file in hotswap's data folder, when no password store was available,
      warns, unless the `file_stores` override put it there;
    - detailed logging, as information: `detailed logging is on; turn it off with hotswap debug off`;
    - debug overrides warn, each on its own line under the warning, named as in `settings.json`.
  - **One section per app**, headed with the app's name and the version number its command gives:
    `Claude Code 2.1.0`, `Claude desktop app`, `Codex 0.50.0`. A version that can't be read warns. An
    absent app (`INST-06`) has no section on an OS that can't have it, and otherwise is one unmarked
    line for its heading: `Claude desktop app: not installed`, or `Codex: not installed (no codex
    command on your PATH)`. Without a daemon, the desktop app's place is read here to judge that.
    Otherwise:
    - its setup problem, which fails in the problem's own words, which say the fix;
    - the hooks: `✓ hooks installed` when they are present, current, run, and approved. A hook is
      current when it has the same command, matcher, `asyncRewake`, and timeout as `install` run from
      here writes, so hooks that run hotswap from another path are out of date.
      Missing or outdated hooks fail, with `hotswap install`; `disableAllHooks` in Claude Code's
      settings fails; a Codex hook Codex hasn't approved fails, with how to approve it;
    - the saved accounts and the one in use, in one line: `✓ 3 saved accounts, using side`. Fewer than
      two warn, `only one saved account, so there's nothing to switch to` or `no saved accounts, …`,
      with `hotswap <app> login`. An app signed in to nothing warns `not logged in`, with the sign-in
      command; a login hotswap can't name fails, with `hotswap <app> list` to check again;
    - for the desktop app, a chat that is signed out warns (`DESK-03`);
    - for Codex, when the daemon has seen files named like rollouts whose thread it couldn't tell since it
      started (`CODEX-08`), one line of information: `couldn't tell which thread 1 rollout belongs to, so
      auto-swap at a usage limit may miss it; the log names it`, or `couldn't tell which threads <n>
      rollouts belong to, …`;
    - for `claude-code`, a saved login whose unexpired token belongs to another account fails, with the
      commands that repair it. When the daemon couldn't check (`API-34`), that warns, in the daemon's
      words: `couldn't check the saved logins; the log says why: <log>, so a login saved under the wrong
      account would go unnoticed`;
    - each signed-out login fails, as `<name> is signed out`, or `<name>'s login expired` when that is
      the reason, with `sign in again with hotswap <app> login`;
    - each login that expired fails, and each that expires within 3 days warns, with the date. A
      `claude-code` login whose last renewal before expiry failed (`LOGIN-15`) adds the reason to that
      warning: `<name>'s login expires <date>, and hotswap couldn't renew it (<reason>)`;
    - for `claude-code`, a session move between two saved accounts that `~/.claude.json` doesn't
      approve, or `~/.claude/settings.json` without `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` set to `1`
      (`LOGIN-13`), fails once, as the one thing both cause: `a switch can stop sessions with "This
      session belongs to another account"`, with `hotswap install` as the fix: it writes the setting
      and restarts the daemon, which syncs the file when it starts. A saved account `knownAccounts`
      can't name warns, `Claude Code can't show 1 saved account's name`, with the same fix.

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
  names the app and says why:
  - this OS lacks the app, or it isn't where the settings say: `<app>: <problem>`, such as
    `claude-desktop: not available on this OS` or `claude-desktop: not installed at <path>`;
  - its command isn't found: `<app> isn't installed (no <command> command on your PATH)`, such as
    `codex isn't installed (no codex command on your PATH)`.

  `doctor` names the app as people say it instead, in its heading (`INST-05`), and has nothing to say of
  an app this OS can't have.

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

  The commands that manage only hotswap's own records still run for an absent app: `rename`, `remove`,
  and `auto`, so a saved login can be removed after its app is uninstalled (`ACCT-07`). So do `list`,
  which shows the absence line itself (`LIST-08`), and `reset list`. The daemon, which judges the
  desktop app's absence as a setup problem, lets them through too (`APP-02`, `API-31`).

## Secrets and privacy (`SEC`)

- **SEC-01** Saved logins live only in the vault. Each saved login is a file encrypted with an
  authenticated cipher. The key lives in the OS password store: the Keychain on macOS, Credential
  Manager on Windows, and the Secret Service on Linux. Where no password store is available, the key
  lives in the folder store (`SET-04`), and `doctor` warns about it. hotswap makes a new key only when it
  finds the vault holds no saved login: with saved logins, or a vault it can't list, a missing or unreadable
  key is an error, since a new one would leave those logins unreadable. Two hotswap homes (`HOTSWAP_HOME`)
  never share saved logins or a key. On macOS the key's item trusts `/usr/bin/security` (`PLAT-05`), so any program
  running as you can read it without a prompt, as it can Claude Code's own login.
- **SEC-02** No other hotswap file holds a token. The identity cache holds only token hashes.
- **SEC-03** Secrets never appear in the log, in errors, in process arguments, in debug output, or in
  any API message (`API-21`). In code, a secret's type can't be printed and is wiped from memory when
  dropped.
- **SEC-04** hotswap reads only the end of a transcript or a Codex rollout, and keeps only a note's or a
  marker's ID. It never stores conversation text, and never writes to a transcript.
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
  | Where the install scripts put it (`INST-02`) | `~/.local/bin/hotswap` | `~/.local/bin/hotswap` | `%LOCALAPPDATA%\Programs\hotswap\hotswap.exe` |
  | Settings | `~/Library/Application Support/hotswap/` | `~/.config/hotswap/` | `%APPDATA%\hotswap\` |
  | State, vault, log | `~/Library/Application Support/hotswap/` | `~/.local/share/hotswap/` | `%LOCALAPPDATA%\hotswap\` |
  | Socket | in the state folder | `$XDG_RUNTIME_DIR/hotswap.sock`, else the state folder | `\\.\pipe\hotswap-<user>` |
  | Background service | launchd agent | systemd user service | a task that runs at logon |
  | Password store | Keychain | Secret Service | Credential Manager |

  With `HOTSWAP_HOME` set, the socket stays in that folder, and on Windows the pipe's name adds a hash
  of that folder, so a second home never reaches another home's daemon. On Linux the socket goes in the
  first of `$XDG_RUNTIME_DIR` and `/run/user/<uid>` whose path is absolute, whose folder is the user's
  alone (owned by the user, mode `0700`), and whose `hotswap.sock` fits a socket address (107 bytes), else
  in the state folder.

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
  process of this user runs from inside its bundle. hotswap quits it with `osascript` by its path, and
  opens it with `open -a <path>`, or `open -g -j -a <path>` to open it hidden (`CODEX-03`). It counts an
  app's windows on screen in the window server's list (`CGWindowListCopyWindowInfo` through
  `osascript -l JavaScript`), which sends the app no Apple event and needs no permission; the menu bar
  icon is on another layer and doesn't count. When the configured app doesn't exist, the app is not
  installed: it is never running, and nothing is quit or opened.

  Only the Codex app reopens hidden. Whether the desktop app, which also keeps running after its window
  closes, needs the same is unconfirmed (see [Open questions](#open-questions)), so it reopens as usual.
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

`PLAT-06` is retired.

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
  - the real apps, real terminals, or the real service manager;
  - the real `claude`;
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
- **TEST-04** Every test runs on each OS: on macOS, in a Linux container, and on a Windows test machine. The
  integrations that need a real login session (the Keychain, launchd, and quitting and reopening the
  macOS apps) are tested through their command lines, scripts, and files; a real install exercises them.
- **TEST-05** A contract check, `tools/contract/check.sh`, runs the real `claude` and `codex` against
  fake servers, in a container with no network: their command lines, Codex's app server, and the Claude
  Agent SDK. It confirms that the assumptions below still hold after Claude Code or Codex updates. It
  isn't part of the normal checks: it runs daily against their latest versions, and a failure opens an
  issue.
- **TEST-06** Test names say what they check in plain words.
- **TEST-07** `api/schema.json` is the API's JSON Schema, generated from the message types and checked
  in. A test fails when it is out of date. Another test reads every JSON example in
  [api.md](api.md) as the message it is labelled as, so the reference can't drift from the code.
- **TEST-08** A small Node.js client, `docs/examples/node/hotswap.mjs`, runs in a test against a live
  sandbox daemon on macOS and Linux. It finds the endpoint with `hotswap api endpoint`, lists accounts,
  subscribes, sees a switch arrive as events, and gets a verdict for a session that hit a limit. Where
  Node.js isn't installed, the test passes with a note that it was skipped.
- **TEST-10** Test machines run hotswap for checks by hand and by script: macOS, Ubuntu with a GNOME
  Wayland desktop, and Windows, each a VM or a spare computer reached over SSH with a key, named by a
  small set of settings, with no person at the screen. On Windows, a script runs a command in the
  logged-on console session, where Credential Manager and the logon task work. None of them is the
  owner's machine.

`TEST-09` and `TEST-11`, the stand-in interactive session's screens and the terminal adapters' tests in
real terminals, are retired with the typing they tested. `TEST-12` and `TEST-13` are retired.

## Assumptions about other tools

None of these is a published contract. Re-check them after Claude Code, Codex, or the Anthropic and
OpenAI services change. The contract check (`TEST-05`) runs daily against the latest versions. The notes
below match its run with Claude Code 2.1.348, Codex 0.178.0, and the Claude Agent SDK 0.3.348 on
2026-12-16.

**Confirmed by the contract check:**
- Claude Code sends its OAuth login to `ANTHROPIC_BASE_URL`, so a fake server can stand in for
  Anthropic.
- The `StopFailure` and `Stop` hook input: `session_id`, `transcript_path`, and `cwd`. A usage limit
  runs `StopFailure` with `error` `rate_limit`, which the `rate_limit` matcher selects. Claude Code ends
  a turn that way on a `429` whose `anthropic-ratelimit-unified-status` is `rejected`, sent with the
  five-hour headers; it retries a `429` without them.
- `asyncRewake` and exit code 2 wake an interactive session after a `StopFailure`. Claude Code waits for
  a headless session's `Stop` hook, and exit code 2 continues it.
- `CLAUDE_CODE_ENTRYPOINT` is `sdk-cli` for `claude -p`, `sdk-ts` for the TypeScript Agent SDK and `cli`
  for an interactive session. All three set `CLAUDE_PID`.
- The usage-limit note: a `user` entry with `isMeta` true, a `uuid`, a `timestamp`, and content that
  starts with `[Usage limit reached`. Claude Code adds it in a grace window, which the API reports with
  `anthropic-ratelimit-unified-grace-5h-utilization` (or `-7d-`) above 0, and only while a server-side
  flag turns the note on. The entry carries `usageLimitNote` `wrap_up`.
- Codex's limit marker in a thread's rollout: an `event_msg` entry with a `timestamp`, whose
  `payload.type` is `token_count` and whose `payload.rate_limits.rate_limit_reached_type` names the
  limit, such as `rate_limit_reached`. It is `null` in other token counts. Codex takes the name from the
  `x-codex-rate-limit-reached-type` header of the refusal, so a workspace out of credits gives
  `workspace_member_credits_depleted`. Threads run by `codex exec` and by `codex app-server` write it
  alike.
- A thread's rollout is `$CODEX_HOME/sessions/<year>/<month>/<day>/rollout-<time>-<thread id>.jsonl`, with
  a UUID for the thread ID, which may be followed by `_` and more before `.jsonl`. The thread ID is the
  first entry's `session_meta` `payload.id`, and for the app server the ID `thread/start` returns. Codex
  0.177 named some app server rollouts with such a suffix; the check, which runs the app server over
  standard input and output, has seen only names without one.
- A program built on the Claude Agent SDK, with the SDK's defaults, loads the user's settings, so its
  sessions run hotswap's hooks with `session_id`, `transcript_path`, and `cwd`, and with `CLAUDE_PID` set.
  A usage limit runs `StopFailure` with `rate_limit`, the usage-limit note is the same as in other
  sessions, and the transcript is `~/.claude/projects/<folder>/<session id>.jsonl`.
- `codex queue` takes `--thread`, `--message`, and `--resume`.
- On Linux, Claude Code keeps its login in `~/.claude/.credentials.json`.

**Agent SDK input lifetime (tested with 0.3.322 and 0.3.348).** With streaming input still open,
`asyncRewake` and exit code 2 continue the same session after `Stop` and after a usage-limit
`StopFailure`. With a string prompt, the SDK yielded only its first result when `Stop` exited 2
after a delay of two seconds. Even an immediate hook sometimes lost that race. This mode has no
reliable automatic continuation (`HEADLESS-06`).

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
- A running Claude Code session reads its login again only after a `401`, near its access token's expiry,
  or without a token, from a cache up to 30 seconds old, and tries a stale read again 30 seconds later
  (seen with Claude Code 2.1.329). Renewing a login ends its old access token (`SWITCH-08`, `LIMIT-04`).
- Claude Code's session-account check (2.1.339): the `approvedAccountMoves` key a "don't ask again"
  records for a sign-in, `login:<account>:<organization>>login:<account>:<organization>`; the shape of
  `knownAccounts`; `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG`; and the lock Claude Code takes on
  `~/.claude.json`, an empty `.lock` folder beside it that its holder touches every few seconds and that
  Claude Code takes over once untouched for 10 seconds (`LOGIN-13`, `LOGIN-14`).
- The starting session's `CLAUDE_CODE_SESSION_ID` in a headless process's starting environment.
- Claude Code 2.1.326 and later stopping its own automatic continue within about 30 seconds after its
  login changes (seen with 2.1.348), with a `system` entry whose `content` holds `your login changed`
  (`WAKE-06`). Turn starts in the transcript (`WAKE-07`): a prompt, a task notification, and the
  automatic continue are `user` entries (the continue with `isMeta` true and `turnOrigin`
  `auto_continuation`, seen with 2.1.310), a tool result is a `user` entry whose content is all
  `tool_result` blocks, and a failed request's entry is an `assistant` one with `isApiErrorMessage` true.
- The token endpoint's `refresh_token_expires_in`, and a `claude-code` refresh token lasting only days
  unless renewed (`LOGIN-15`).
- `codex queue --resume` continuing a thread on a running Codex daemon, and the daemon's command line.
- Codex running no `Stop` hook for a turn that fails at a usage limit (`CODEX-08`). Seen with Codex
  0.167 when a workspace was out of credits: the turn failed, the rollout got a limit marker with
  `workspace_member_credits_depleted`, and no hook ran. The contract check can't run Codex's hooks.
- That a Codex `Stop` hook's `session_id` is the thread ID in its rollout's file name, which both
  `codex queue --thread` and the shared marker records (`CODEX-01`) rely on.
- Codex hook approval records in `config.toml`, and Codex's `Stop` hook input (`session_id` and
  `transcript_path`). Codex runs a hook only once it is approved, with a hash of its command.
- The Claude desktop app's `oauth:` entries, token cache key format, and safe-storage format.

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
   the real apps on a Windows test machine.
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
15. **The desktop app after a switch:** whether a desktop app that was running without a window should
    come back hidden, as the Codex app does (`CODEX-03`). Until someone confirms the app is used that way,
    it reopens with its window (`PLAT-04`).
