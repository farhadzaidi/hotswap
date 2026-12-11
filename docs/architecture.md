# hotswap: architecture

How hotswap is built. [spec.md](spec.md) says what it does, and requirement IDs below point there.

## Processes

hotswap is one binary with three roles. Other programs, called hosts, reach the daemon the same way
the binary's own clients do, through the API ([API](#api)).

```
  Claude Code, Codex                         you                    hosts (a GUI, an app that
        │ hook: JSON on stdin                 │                     runs its own sessions)
        ▼                                     ▼                            │
  hotswap hook <app> <event>            hotswap <command>                  │   short-lived or
        │                                     │                            │   long-lived
        └──────────── local socket or named pipe: the API ─────────────────┘   length-prefixed JSON
                           │                                                   API version 1
                           ▼
                    hotswap daemon                                 one per user, always running
              ┌──────────────────────────────┐
  file   ───► │ Engine: state + event loop   │ ───► settings.json, state.json, vault/, hotswap.log
  watcher     │   decisions come from core   │
  timers ───► │   effects go through ports   │ ───► adapters: password store, app logins,
              └──────────────────────────────┘      apps, Anthropic and OpenAI, processes, claude
```

- **The daemon** (`hotswap daemon`) runs all the time, started by the background service
  (`DMN-08`). It owns every piece of state and is the only process that writes hotswap's files
  (`DMN-01`). Because it handles one event at a time, nothing needs a lock, and switches are one at
  a time by construction (`SWITCH-06`).
- **A command** (`hotswap list`, `use`, and the rest) parses its arguments, sends one request,
  prints the reply, and exits. The interactive sign-in runs here, because it needs your terminal
  (`SIGNIN-04`). `install`, `uninstall`, and part of `doctor` also run here, because they set up the
  daemon itself. A command sends the names of the variables set in its environment that bear on Claude
  Code's setup, and the daemon judges each app's setup with them (`APP-02`, `API-30`).
- **The hook client** (`hotswap hook <app> <event>`) reads the hook input, sends one
  `session.turn_ended`, and waits for the verdict: exit 0, or a wake on standard error with exit 2
  (`DMN-04`, `API-58`). When the daemon decides to wait, the client simply keeps its connection open.
- **A host** is any other client. It shows accounts and usage, subscribes to events, reports its own
  sessions' turn ends, and drives sign-ins in its own window. It uses only what the CLI and the hook
  client use (`API-01`).

Only the daemon starts an async runtime. Commands and the hook client use blocking standard-library
sockets, or on Windows the named pipe opened as a file, so they start in about a millisecond
(`PERF-01`).

## Crates

```
protocol ◄── core ◄── engine ◄── adapters ◄── hotswap     the binary: wires the engine to the adapters
                        ▲
                        └─────── sandbox                  fakes, fake servers, scenarios (never shipped)
```

An arrow points at what a crate uses. A crate may also use any crate to its left directly; the table
lists which.

| Crate | Depends on | Role |
| --- | --- | --- |
| `crates/protocol` | serde, serde_json, schemars, jiff, thiserror | The API's contract: every message, the framing, the version, the capabilities, and the JSON Schema ([API](#api)). No other workspace crate. |
| `crates/core` | protocol, serde, serde_json, thiserror, jiff, zeroize | The account and usage model, and every rule: account choice, the limit decision, the early switch, wait and wake timing, the usage-limit note, the wake messages, settings validation, and the list's layout, drawn from the API's snapshot. |
| `crates/engine` | core, protocol, tokio, serde, serde_json, thiserror, jiff, sha2 | The daemon's state and event loop. It defines the ports (traits) it needs from the outside world, translates between the API and its handlers, and saves state. |
| `crates/adapters` | core, engine, OS and service libraries | The real implementations of the ports. |
| `crates/sandbox` | protocol, core, engine, tiny_http, and the crates that write the apps' logins | Fake implementations of every port, a fake clock, fake Anthropic and OpenAI servers, the settings that guard a throwaway home, stand-ins for `claude` and `codex`, the scenario tests, and the `sandbox` tool. |
| `crates/hotswap` | protocol, core, engine, adapters, clap, tokio; sandbox in its tests | The binary: argument parsing, the API client, the hook client, the daemon and its connections, and the commands that do more than send one request: `install`, `uninstall`, `doctor`, sign-in, `remote`, and `api endpoint`; and `init`'s shell hooks. |

The crates are split for four reasons:

- **The compiler enforces the layering.** `core` can't do I/O because it has no I/O dependency. The
  engine can't call an OS API, because none is in its manifest. An adapter can't decide anything
  without calling into `core`.
- **OS dependencies stay in one place.** Keychain, DPAPI, SQLite, and HTTP libraries appear only in
  `adapters`, and in the sandbox, which writes the apps' files as the apps do. Inside `adapters`, each OS
  is a module behind `cfg(target_os)`. Large adapters would justify a crate per OS; these are small, so
  modules are enough.
- **Test code never ships.** The sandbox is its own crate, and only the binary's tests depend on it.
- **The contract stands alone.** `protocol` depends on no other crate here, so a change inside hotswap
  can't change the API by accident, and any Rust program can use the contract by itself.

## core

Pure functions over plain data. Time comes in as an argument, and local-time formatting takes the
time zone as an argument too. Nothing here reads a file, the clock, or the network.

The modules every crate uses sit at the top; the rest are grouped by what they decide.

| Module | Holds |
| --- | --- |
| `model` | `App`, `Service`, `AccountKey`, `AccountName` (validated, `ACCT-04`), `Account`, `LoginMeta` (expiry, signed-out mark), and `SessionId`, `ThreadId`, and `JobId`, which the API carries as plain strings. Reserve marks live in `settings` (`SET-05`). |
| `settings` | The settings model, defaults, and validation (`SET`). |
| `login` | When a token counts as expired or nears expiry, when a saved copy is overwritten, and whom a login's tokens name. |
| `service` | How the services' answers are judged: rejections, retries, and rate limits. |
| `naming` | Names for new accounts (`ACCT-03`). |
| `time` | Time formatting (`LIST-10`), and overflow-safe time arithmetic. |
| `secret` | `Secret<T>`: no `Debug` or `Display` output, wiped on drop (`SEC-03`). |
| `stop` | How the daemon stops: what each signal asks of it (`on_signal`), and how long each part of a stop may take, within `LIMIT` ([Stopping](#stopping)). |
| `usage` | `Window`, `Usage`, `FableAllowance` (Fable's own weekly allowance, apart from the windows), `UsageReport` (the windows, Fable's allowance, the plan, and the banked resets one read gave), `UsageRead` (limits, rate-limited until, rejected, unknown), `Status` (`USAGE-10`), and a plan's readable name; `usage::cache`: when a reading is reused, and what stands in for one, each with the time the service gave it and its resets; `usage::resets`: the grants a service listed, what they hold as of a moment (kinds, usability, next expiry), and which reset a spend takes, by kind or id (`RESET`). |
| `refusal` | `Refusal`: each request hotswap won't carry out, with its facts ([Errors](#errors)). |
| `contract` | Conversions between core's types and their twins in the API's contract, both ways. A value from a newer daemon or client fails as `Unknown`. |

| Group | Module | Holds |
| --- | --- | --- |
| `switching` | `pick` | The next account (`PICK-01`–`PICK-03`), the early pick (`EARLY-02`), the turn-end check for both apps, and the first account back (`PICK-04`). |
| | `limit` | `LimitInput` → `LimitDecision`: the `LIMIT-03` table, including when to wake and when to wait. |
| | `wait` | Whether to wait, until when, and what to do when the wait ends (`WAIT`). |
| | `codex` | When a Codex thread is due a continuation, whether hotswap continues it itself or leaves it to the client that holds it, which threads stopped and weren't continued since, and when a continuation fires (`CODEX-05`, `API-80`). |
| | `reset` | What a spent reset does to the app's active account: nothing, a switch, or a stay with the reset banked (`RESET-15`). |
| | `retention` | How long each short-lived record is kept. |
| `session` | `hook` | `HookEvent`: the turn ends the hooks report, each hook command's argument, and whether its hook waits for the verdict. Facts about the session a hook ran in: whether it bypasses the saved login, whether it is headless, and which session started it. |
| | `transcript` | Finding an unhandled usage-limit note in a transcript tail, by its `usageLimitNote` tag first and its text otherwise (`LIMIT-02`). |
| | `rollout` | Codex's rollouts: the limit marker in a rollout's tail, of any limit type (`CODEX-01`); whether a marker is recent enough to act on, and the thread a rollout's file name names (`CODEX-08`). |
| `setup` | | `Setup`: the facts that decide an app's setup problem, and the problem itself (`APP-02`). |
| | `hook_files` | hotswap's entries in the apps' hook files, and in the remote config's `settings.json`. |
| `remote` | `setup` | The remote settings and their checks, the mirror, and the remote account ([Remote](#remote)). |
| | `command` | `ClaudeCommand`, the cleared environment of each config, and reading the job ID `claude --bg` prints. |
| | `moves` | Naming sessions, permission flags, the move, stop, and resume commands, the Remote Control record, and each session's result. |
| | `orchestrator` | The orchestrator's job and its hash, how it starts and restarts, and its minute check with the backoff. |
| | `attach` | Terminal keys, how long a queued attach lives, and the shell hook for each shell. |
| `output` | `messages` | The wake messages (`WAKE-04`, `HEADLESS-04`, `CODEX-05`), remote's continue message, the refusals, the log's lines, and the other fixed messages. |
| | `style` | Color on or off (`LIST-09`), the fixed palette, and text that knows its width on screen. |
| | `checklist` | The marked lines that `doctor` and `reset` share (`✓`, `!`, `✗`), columns lined up, and the report a refusal prints: a `✗` headline, rows, and `Next:` with dimmed commands (`RESET-16`). |
| | `remote` | Remote's results as the lines `hotswap remote` prints. |
| | `results` | The API's results as the lines a command prints, its warnings, and a failure to report after them. |
| | `reset` | A spend's checklist lines (`RESET-13`, `RESET-15`), and a refused or failed `reset` as a report. |
| | `list` | The list (`LIST`) and `reset list` (`RESET-17`), drawn from the API's accounts snapshot plus a style (`LIST-12`): `rows` groups the snapshot into sections and rows, `layout` puts each row in columns, `bars` draws a reading, `resets` words the banked resets, and `reset_list` is the resets view. |
| | `doctor` | `doctor`'s checks, from the gathered facts, each app's entry in the snapshot, and remote's status to `✓`, `!`, and `✗` lines. |
| | `install` | What `install` and `uninstall` did, from what they did and found, and the one-time steps left. |

Dependencies between the groups run one way: `output` uses `setup`, `session`, and the top-level
modules, and no other module in `core` uses `output`. Facts that both a rule and a message need, such
as `Setup` and the expiry warning window, live outside `output`. Only `output` and `contract` use
the contract's types: `contract` converts core's twins of them both ways, and `output` turns API results
into text. The rules never see them.

Every rule here gets unit tests, and the account-choice rules get property tests too. The fixtures the
tests share are in `testing`, which only tests compile.

## engine

The loop, the settings commands, the state, the ports, the API's boundary (`api`), and remote sit at the
top. The handlers are in two groups: `accounts` (capturing a login, switching, the commands that change
accounts, reading usage, signing in, and what `accounts.list` and `accounts.verify` report) and
`autoswap` (turn ends and limits, the early switch, waits and wakes, and continuing a Codex thread). A
handler answers with an `Answer` (`answer`), in the engine's own types, which `api` turns into the API's
result.

### State and events

`Engine` owns `State`: accounts, settings, usage readings, failures, handled notes, wakes, waits,
continued threads, the identity cache, and the times of the last switch and the last early check.

Everything that happens reaches the engine as an `Event` on one channel, except a stop, which has a
lane of its own ([Stopping](#stopping)):

- a request from a client, together with the responder its progress, answer, or events go back on;
- a watched login file that changed;
- the rollouts Codex wrote to in the last second.

Timers are not events on the channel. The engine keeps its own queue of timers, and the loop waits
for whichever comes first: the next event or the next timer. That needs no task per timer, and the
fake clock can fire timers in a fixed order. A handler that can't answer yet moves its responder into
a timer, so a session's verdict can be sent hours later.

The loop takes one event at a time. A handler can await I/O through a port, such as a usage read,
but nothing else touches the state meanwhile. That serialization replaces a cross-process lock.

Work that needs many steps over time, such as moving sessions onto the remote config, runs as a
task that the loop polls beside events and timers. The task owns the parked reply, uses the shared
ports, and hands its result back to the loop when it ends.

Anything that waits never holds the loop. That includes the settle time before a wake, the wait until an
account is back, the 10 seconds before a Codex thread continues, and a move's wait for a session to stop
and start again. Each one is a timer, or a separate task that posts an event when it is done. The engine
then checks the state again before it acts, because a switch may have landed meanwhile (`WAKE-02`,
`RC-02`).

### Ports

The engine defines a trait for each thing it needs from outside. Adapters implement each one for
real, and the sandbox implements each one with a fake.

| Port | Does | Real adapter |
| --- | --- | --- |
| `Clock` | The current time, and timers. | tokio's clock |
| `Store` | Loads and saves `settings.json` and `state.json`, and appends to the log. | files in the data folder |
| `Vault` | Gets, puts, and deletes saved logins by app and account key. | encrypted files, with the key in the password store |
| `LoginSlot` (one per app) | Reads the app's active login as named parts, writes a login, lists the files to watch, and reports what the app's files say about its setup. Naming the account from a token's claims or cache key is a rule in `core`. | `claude_code`, `claude_desktop`, `codex` |
| `AppControl` (one per app) | Reports whether the app runs, quits it, opens it, restarts Codex's daemon, continues a Codex thread, and finds the program a person signs in with (`CODEX-06`). | per-OS app control, and `codex` commands |
| `SignInHomes` | Creates, reads, and removes the private folders `codex login` signs in to. | folders in `<data>/sign-in/` |
| `Anthropic` | Profile, usage with the banked resets, spending a reset, and token renewal. | HTTPS |
| `OpenAi` | Usage with the reset credits (two calls when the account holds any), spending a credit, and token renewal. | HTTPS |
| `Processes` | A process's starting environment, whether it is alive, its command name, tty, and parent, how it was started (`Launch`: its command line and start time), finding processes by their command line, and signals that end it. | per-OS |
| `ClaudeSessions` | Claude Code's session status files, background job records, and background process (`daemon.status.json`), in its own config or the remote config. | files under `~/.claude/` and `<state>/claude-remote/` |
| `RemoteConfig` | The remote config's `settings.json`, `.claude.json`, and links; your Claude Code files it mirrors; a conversation's transcript, and appending a line to it; the remote config's own login, and the folder itself. | files under the home folder and the state folder, and the password store |
| `ClaudeCli` | Runs `claude` with the given arguments, folder, and environment, waits for it, and returns what it printed. | a child process |
| `AttachMarkers` | Creates and removes the files the shell hook looks for, one per queued attach. | files in `<state>/attach/` |
| `Watcher` | Reports changes to the watched files as events. All watches share one OS watcher, since Linux allows each user few inotify instances (128 by default) across all their programs; the thread that owns it routes each event to the watches it concerns and moves them as folders come and go. A login watch covers, on macOS, the login files themselves, on Linux their folders, and on Windows their folders and the folders above them, since a removed folder's watch ends there without an event; a missing folder is watched from its nearest existing parent until it appears. A second kind of watch covers a whole folder tree, Codex's rollouts, and reports the files written in it, gathered for a second. | file watching |
| `Transcripts` | Reads the last bytes of a session's transcript, and names the folder Codex writes its rollouts in. | file reads |

A port reports facts, and the engine decides. For example, `LoginSlot::read_active` returns the raw
login, and the engine decides whether it is new, known, or changed (`LOGIN-02`).

### The API boundary

The engine speaks the API through one module, `engine::api` ([API](#api)). The handlers below it take
and return the engine's own types; none of them sees a message. Clients' requests reach the loop
through an `Inbox`, which hands a `daemon.shutdown` to the stop lane; SIGTERM and SIGINT take that same
lane ([Stopping](#stopping)).

### Saving state

- `settings.json` and `state.json` are written atomically after each change (`SEC-07`).
- `state.json` carries a `version`. Loading an older version migrates it, and a newer version than
  the binary knows is refused with a message.
- Short-lived records (failures, wake bursts, the identity cache, handled notes, continued threads)
  expire by the rules in the spec when the state is saved.

## API

The daemon's endpoint is a public, versioned API (spec `API`). The CLI and the hook client are its
first two clients, and hosts are the rest. [api.md](api.md) is the reference for host authors; this
section says how it is built.

```
  CLI            hook client           host (Node, Rust, ...)
   │ blocking      │ blocking             │ any runtime
   └───────────────┴──────────────────────┘
          hello + one request ──►  ◄── hello, progress*, result | error, then events* (subscribe)
                           │
   daemon ─────────────────┼─────────────────────────────────────────────────────────────────
                           ▼
   connection task (one per client): handshake, parse, then forward its responder's messages
                           │ Inbox::request(request, responder): an event, or a stop
                           ▼
   engine::api: resolve account refs, judge setup, dispatch ──► handlers (accounts, autoswap, ...)
                │                                                  │ core rules, ports
                ├── build entries and snapshots from state ◄───────┘
                └── after each step: publish events to subscribers (bounded, never waits)
```

### The contract crate

`crates/protocol` (package `hotswap-protocol`) holds every message and nothing else:

| Module | Holds |
| --- | --- |
| `frame` | The length prefix, the 8 MB limit, `FrameError`, and blocking `read_frame`/`write_frame`; `encode`, `body_length`, and `decode` for the daemon's async side. |
| `hello` | `ClientHello`, `DaemonHello`, `API_VERSION`, and `capabilities()`: every request kind, every event kind, and every feature added later. |
| `request` | `Request`, one variant per request kind, with `Request::KINDS` and `kind()`, and the shared parts: `AccountRef` (`key` or `name`), `Environment`. |
| `reply` | `DaemonMessage`: `hello`, `progress`, `result`, `error`, and `event`; `Progress`; `Outcome` (every result kind, including a session's verdict, `continue` or `done`). |
| `accounts` | `App`, `Service`, and the snapshot: `Accounts`, `AppEntry`, `AccountEntry`, `AccountId` (`{key, name}`), `Usage`, `Window`, `Resets` (with `ResetGroup`, `Reset`, `ResetKind`, `UnusableReason`), `SignedOut`, `SetupProblem`, `ActiveAccount`; the parts of results: `Warning`, `Misfiled`, `SpentReset`. |
| `settings` | `SettingsView` and the values the settings requests take: `AutoSwapSetting`, `EarlySwitch`. |
| `session` | `TurnEnded`, `Session`, `TurnOutcome`, and `DoneReason`, the reason codes of `done`; `SessionRef`, the session `session.hold` names. |
| `sign_in` | `SignInStep` (`run` or `in_app`), `RunCommand`. |
| `remote` | `RemoteStatus` with its `Orchestrator` and `RunningSession`s, `RemoteSettingsView`, `RemoteAccount`, the setup result's parts, `MovedSession` with its `MoveOutcome` and a host's `HostAction`, `Removed`, and `ClaudeCommand`, a `claude` command with its folder and variables. |
| `event` | `EventEnvelope` (`seq`, `at`), `Event`, and `Event::KINDS`. |
| `error` | `ApiError`, `ErrorCode`, and `ErrorDetails`, a union whose `type` is the code it goes with. |
| `time` | `Time`, a timestamp written as RFC 3339 in UTC, with its JSON Schema. |
| `schema` | `api_schema()`: the JSON Schema of both directions, checked in as `api/schema.json`. |

The daemon's connection task is the only code that awaits a socket, so it builds its async reads on
`encode`, `body_length`, and `decode`, and the contract needs no tokio.

The contract has its own types, not core's. Core's types are serialized into `state.json` too, so
sharing them would tie the API to the state format, and a refactor in core could change the API
without anyone deciding to. The engine builds contract values from its own; that translation is the
API's one seam.

Conventions, each enforced by the type definitions:

- Every enum with data is `#[serde(tag = "type", rename_all = "snake_case")]`, so each union is a
  TypeScript discriminated union in a host's generated types (`API-17`). Plain enums are
  `snake_case` strings; `App` keeps `kebab-case`, its command names.
- `Option` fields always serialize, as `null` (`API-19`). Request fields that are optional have
  `#[serde(default)]`.
- No type uses `deny_unknown_fields` (`API-12`). Every enum the CLI reads from the daemon has a
  catch-all variant, `Other`, kept out of the schema, so an older CLI reads a newer daemon's values
  (`API-13`). Enums both sides send, such as `App`, have it too; `engine::api` refuses `Other` in a
  request as `bad_request`. Enums only the daemon reads, such as `TurnOutcome`, don't.
- No type holds a `Secret`, and the crate can't name one: core's secret type is out of its reach.

The schema comes from the types through `schemars`. Client messages are described as the daemon reads
them, so a request's optional fields aren't required; daemon messages as the daemon writes them, so
every field is. Keys are sorted, so the file doesn't depend on whether `serde_json` keeps insertion
order, which `adapters` turns on. A test builds the schema and compares it with the checked-in
`api/schema.json`; it fails when they differ, and `HOTSWAP_WRITE_SCHEMA=1` rewrites the file. A second
test reads each JSON example in `api.md`, labelled by the message it is, as that type, and writes it
back to check nothing in it was unknown (`TEST-07`). Hosts generate their own types from the schema, so
hotswap's toolchain needs no Node.

### Who does what

| Part | Its share of the API |
| --- | --- |
| `protocol` | The messages and their framing. No behavior. |
| `core::output` | Text for results: the list from a snapshot (`LIST-12`), the one-line messages from results. |
| `engine::api` | The boundary: dispatch, account references, the setup judgment, building entries and snapshots, mapping refusals to codes, and publishing events. |
| engine handlers | What each request does, in the engine's own types. |
| binary: `client` | Connecting (and starting the daemon for commands, `CLI-04`), the handshake, the capability check (the request's kind, and each field added later that the request sets, from `Request::needs`), and reading progress until the answer. |
| binary: `output` | Which view a command prints a result in, its colors, and the printing of every command's lines, which fail it after them when they say so. `debug` adds the overrides the API keeps private from `settings.json`, as `doctor` does. |
| binary: `hook` | Hook input to `session.turn_ended`, and the verdict to an exit code (`API-58`). |
| binary: `daemon` | One task per connection: the handshake, parsing, and forwarding (below). |
| binary: `api endpoint` | Discovery for hosts (`API-02`). |

### Connections

The daemon's side, per connection:

1. Accept, and spawn a task.
2. Send `DaemonHello`. Its run ID is the engine's, which names the run by its start time.
3. Read `ClientHello` and the request, within 10 seconds of connecting (`API-07`). Another API version
   gets `unsupported_version`; a request that doesn't parse gets `unknown_request` or `bad_request`.
   Either way the task sends the error and closes. A message that isn't a JSON object closes the
   connection with no answer (`API-03`).
4. Make a responder and hand the request to the engine's `Inbox`: an `Event::Request`, or for
   `daemon.shutdown` a stop.
5. Forward the responder's messages to the socket: progress, then the result or error, after which the
   task closes; after a `subscribed` result, events until the engine drops the responder, which ends the
   subscription and closes the connection; after a `session_held` result, nothing, until the client
   closes the connection or the engine drops the responder. A responder the engine drops without an
   answer, which only its stopping does, gets `shutting_down`: a request still waiting on a timer, or
   one whose step the stop left unfinished.
6. Meanwhile, read the socket. A client sends nothing after its request, so a read that ends, or one
   that returns bytes, means the client is done; the task closes and drops its receiver, which the
   engine sees as a closed responder (`DMN-05`).

`Responder` wraps a bounded channel of 256 messages, and the engine only ever uses `try_send` on it, so
the loop never waits for a client. A unary request never comes near the bound. A subscription that fills
it is ended (`API-47`): the engine drops its responder, and the connection task writes out what was
queued and closes. A client that never reads holds only its own connection and that bounded queue, as a
unary client that never reads its answer does. `Responder::is_closed` is how a parked wake or wait learns
its client went away, and how `publish` drops a subscriber whose connection closed.

The client's side (CLI and hook client) stays blocking. It writes its hello and request together,
then reads the daemon's hello, checks the version and the capabilities its request needs (`API-15`),
then reads messages until the result or error, skipping progress. Since it sends before it reads, the
handshake adds no round trip, and `PERF-01` holds.

On shutdown, the engine sends `daemon_stopping` to each subscriber and drops every responder, a hold's
included, which closes its connection with no message. The connection tasks get a second to drain
(`core::stop::DRAIN`).

### Requests and handlers

| Request | Handler | Spec |
| --- | --- | --- |
| `accounts.list` | `list` (`accounts::listing`): save actives, read usage when `refresh`; then `api` builds the snapshot | `LIST-11`, `API-24`–`API-29` |
| `accounts.use`, `accounts.next` | `use_account`, `next` (`accounts::commands`) | `SWITCH` |
| `accounts.set_reserve`, `accounts.rename`, `accounts.remove` | `reserve`, `rename`, `remove` (`accounts::commands`) | `ACCT` |
| `accounts.reset` | `spend_reset` (`accounts::reset`), then `room_back` (`autoswap::room`); `api` finds the app when the request names none | `RESET`, `API-66` |
| `accounts.verify` | `verify` (`accounts::verify`): each saved `claude-code` login whose unexpired token names another account | `INST-05` |
| `settings.get`, `settings.set_auto_swap`, `settings.set_debug` | the settings commands (`engine::settings`) | `SET` |
| `session.turn_ended` | `turn_ended` (`autoswap::hook`), by outcome and `waits`; `api` first refuses `waits` off for a held session (`waits_if_held`, `api::holds`) | `API-49`–`API-58` |
| `session.hold` | `hold` (`api::holds`): answers `session_held` and keeps the responder; `autoswap::codex` asks `is_held` before it continues a thread itself | `API-79`–`API-81` |
| `sign_in.begin`, `sign_in.finish`, `sign_in.cancel` | `sign_in_begin`, `sign_in_finish` (with `confirm_sign_in` for the Claude apps), `sign_in_cancel` (`accounts::signin`) | `API-59`–`API-65` |
| `events.subscribe` | `subscribe` (`api::events`) | `API-41`–`API-48` |
| `remote.status` | `remote_status` (`engine::remote`) | `REMOTE-10`, `API-68` |
| `remote.setup` | `remote_setup` (`remote::setup`) | `REMOTE-02`–`REMOTE-05`, `API-72` |
| `remote.on`, `remote.off`, `remote.new` | `remote::moves`, as tasks | `REMOTE-12`–`REMOTE-14`, `REMOTE-29`, `API-69`–`API-71` |
| `remote.remove` | `remote_remove` (`remote::remove`), as a task | `REMOTE-33`, `API-73` |
| `remote.attach` | `attach_named`, or `claim_attach` for a queued one (`remote::attach`) | `REMOTE-30`, `REMOTE-31`, `API-74` |
| `daemon.shutdown` | stops the loop, ahead of what is queued ([Stopping](#stopping)) | `API-37` |

`engine::api` resolves an `AccountRef` to an account key before a handler runs: a key must be one of
the app's saved logins, and a name must name an account saved for the app. Handlers then work by key
only, so a rename that lands between two requests can't redirect one.

### One model, two renderings

The snapshot is the only model of accounts and usage outside the engine.

- `engine::api` builds it from state, settings, the readings, and each app's look
  (`accounts::listing::Look`), the facts it kept from its last look: the app's active login, its setup,
  and whether the desktop app's chat is signed out. `accounts.list` and `events.subscribe` look again
  first; events use what the engine last saw. The active login stays current between looks, since
  every read of it and every switch updates the look. So building an entry reads only memory.
- Values that depend on time are computed with core's rules as of `as_of`: status, peak, when an
  account is back, whether a window is out, and a reset window shown at 0% (`API-28`). The renderer and
  hosts apply no rule of their own.
- `hotswap list --json` prints the result. `hotswap list` hands the same result to
  `core::output::list::render`, which groups the two Claude apps into one section by account key, adds
  the notes (`LIST-08`), orders the rows (`LIST-06`), and lays out the lines.
- The reading's provenance comes from the usage cache: `usage::cache::Read` carries the reading's time,
  and its variants map to `fresh`, `recent`, and `stand_in`. A known reading also carries the cache's
  rate limit (`rate_limited_until`), as an unknown one does. The list draws a reading that stands in as
  plain bars (`LIST-17`): the 10 minutes a reading may stand in are the cache's rule (`USAGE-05`,
  `USAGE-06`), applied once in `UsageCache::stand_in`, so a reading older than that reaches the snapshot
  as `unknown`, and the list needs no age of its own. `read_at`, `source`, and a known reading's
  `rate_limited_until` stay in the snapshot for hosts.
- `hotswap reset list` is a second view of the same snapshot (`RESET-17`), not a request of its own: the
  snapshot already carries each kind's counts, reasons, and items, and the plan.
- A test in `core::output::list` guards the one model (`LIST-15`). It walks the API schema for every
  field of `Accounts`, then changes each field of a full sample snapshot in turn (and takes it away) and
  checks whether `list` and `reset list` come out different. A field `list` doesn't draw must be in its
  `HIDDEN` table, with the reason it is left out and whether `reset list` draws it; the test checks that
  claim both ways, and fails on a field that neither view draws without a reason. So a field added to the
  snapshot can't be forgotten, and the table can't go stale.
- Setup is judged in the engine. `LoginSlot::setup` reports the app's facts (the desktop app's path,
  Codex's `config.toml`), and `core::setup` judges them together with the names in the request's
  `environment`. The CLI sends its environment's variable names, not a judgment, so a Codex setup
  problem is judged in the daemon's `CODEX_HOME`, the one it writes.

### Events

`engine::api::events` keeps the subscriptions: each subscriber's responder, its apps, its
`environment`, the entries and settings it was last sent, and its last `seq`.

- **Subscribing.** `events.subscribe` looks at its apps again, as `accounts.list` does without
  `refresh`, answers `subscribed` with the snapshot, and adds the subscriber. It gets events from the
  next step on, since its snapshot already shows this one.
- **Explicit events.** The places in the engine that know why something happened put a `Notice`
  (`engine::notice`, in the engine's own types) into an outbox while they handle it: `switch`
  (`switched`, with its trigger), the confirmation of a Claude app's sign-in to another account
  (`switched`, `sign_in`), the Claude Code limit decision (`limit_hit`), the start of a wait
  (`session_waiting`), and a delivered wake or continued Codex thread (`session_resumed`). Nothing is
  put in the outbox while nobody subscribes.
- **Derived events.** After each step (an event, a batch of timers, or a finished task) and after the
  state is saved, `publish` takes each saved login's marks and compares them with those of the step
  before: a login new to its app is `account_saved`, a new signed-out mark is `signed_out`, and an
  account that was out by its last reading and isn't now is `account_back`. Out is judged by the last
  reading however old (`UsageCache::is_out`), because usage only falls when a window resets: so an
  account comes back at its reset time even when its reading is too old for its entry to show.
- **Entries.** Then, for each subscriber, it builds the entries of its apps with its environment,
  compares each with the one it last sent, and sends `app_changed` for those that differ, after
  `settings_changed` when the settings differ from those it was last sent. Order: the outbox, the
  derived events, the settings, then the entries (`API-45`). Each subscriber numbers its own events
  (`API-44`), and every event of a step carries the step's time.
- **Time.** While anyone subscribes, the engine keeps one timer, `Timer::EntriesChange`, at the next
  moment any entry changes by time alone: a window resets (which is also when an account is back), a
  reading stops being recent or standing in, a rate limit ends (`UsageCache::next_change`), or the
  settle time ends. When it fires, `publish` runs as after any step. With no subscribers there is no
  timer, so `DMN-07` and `PERF-02` hold.
- **Ends.** A subscriber whose connection closed is dropped at the next step; one whose queue is full
  is dropped and logged (`API-47`). On shutdown, `Engine::stop` sends each one `daemon_stopping` and
  drops it.

Building entries reads only memory, and a few accounts make it cheap, so comparing whole entries is
simpler and safer than tracking each change where it is made: no handler can forget to announce one.

### Sessions

`session.turn_ended` carries the facts only the client knows, so the daemon never guesses them:

- **`waits`.** Whether a late answer can still reach the session is about the client, so the client
  says it (`API-58`), and the engine branches on `waits`, not on the app or the event. With `waits` off,
  the engine answers `done` (`handed_off`) at once and follows up itself: for Claude Code, a limit's
  wakes go to `Waiter::Headless` and are left for later turn ends, and a wake already left for the
  session stays; for Codex, the `ContinueThread` timer runs `codex queue`.
- **Waiters.** `Waiter::Client(Responder)` holds a client that waits. A held wake (`HeldWake`) is a
  timer that carries the responder; `park_wake` sends `settling` progress when the wake is later than
  now, and again when a switch moves it. A wait sends `waiting` progress when it starts, with when it
  decides again and when the first account is back (`API-52`). `deliver_wake` answers `continue`, and
  every path that ends without a wake answers `done` with its reason (below). The progress and the
  reasons are the engine's own types in `answer`, which `api` turns into the contract's.
- **Codex with `waits` on.** After `turn_end_check`, when the thread is due a continuation
  (`core::switching::codex`) and the active account has room, the engine records the continued thread
  and answers `continue` with `restart` on, at once. The 10-second pause before `codex queue` is for
  Codex's own daemon, which a host's Codex process isn't. Otherwise it answers `done`. A Codex turn
  reported as `usage_limit` counts as a limit without a marker.
- **Holds.** `session.hold` answers `session_held` and keeps its responder in `api::holds`, beside the
  subscriptions and in memory only, since a hold lasts as long as its connection. The loop learns at once that a
  hold ended: each hold keeps a watch on its connection (`Responder::closed`), which `Holds::closing`
  polls beside events, tasks, and timers, and `end_closed_holds` then drops and logs every hold whose
  client went away (`Responder::is_closed`). Shutdown logs the holds it ends. Before the
  engine continues a Codex thread itself (`plan_continuation`, and the `ContinueThread` timer when it
  fires), `continue_input` asks `is_held`, and `core::switching::codex::continues_itself` leaves a held
  thread to its client. A client's own turn end is judged by `continuation_due`, which ignores the hold.
- **`environment`.** `api` applies `LIMIT-05` with `core::session::hook` on the names it got, and the
  handler answers `done` (`setup_problem`) before it reads or records anything. The hook client still
  checks its own environment first, so a bypassed session costs no connection.
- **`switched`** compares the active account with the one the session failed on. A wake carries that
  account (`FailedOn`) from the limit decision, because a wait can outlast the failure's one-hour
  record; a wake left for a later turn end takes it from the session's latest failure. For Codex, it is
  the account that was active when the turn end arrived.

| Decision | Verdict |
| --- | --- |
| A wake goes out (`LIMIT-03`, `WAIT-02`, `WAKE-05`) | `continue` |
| A Codex thread is due a continuation (`CODEX-05`) | `continue`, `restart` on |
| The turn ended normally; a Codex thread isn't due a continuation | `done`: `nothing_to_do` |
| Auto-swap is off; it is turned off during a wait; a left wake is dropped with it off | `done`: `auto_swap_off` |
| Fewer than two saved logins | `done`: `too_few_accounts` |
| Every account is out past the wait's limit; failed twice with no other account with room; a left wake or a Codex continuation finds the active account without room | `done`: `no_account_with_room` |
| A wait ends with no account back | `done`: `no_account_back` |
| The switch would lose the active login | `done`: `cannot_switch_safely` |
| The switch fails, at the limit or at a wait's end | `done`: `switch_failed` |
| The session was woken in the last 30 seconds (`WAKE-03`) | `done`: `woken_recently` |
| The active account is unknown when the wake or the continuation is due | `done`: `account_unknown` |
| The environment bypasses the saved login (`LIMIT-05`) | `done`: `setup_problem` |
| `waits` is off | `done`: `handed_off`, at once |

The hook client reads the input, builds the request, and maps the verdict to an exit code. It honours `HOTSWAP_HOOKS=off` before it reads anything (`API-57`).

### Sign-in

The engine keeps the open sign-ins in memory (`accounts::signin::SignIns`): each one's ID, app, and Codex
folder, and beside it a timer, `Timer::SignInExpires`, that carries the ID. They aren't saved, since a
restart ends them (`API-63`). An ID is `si-<run id>-<n>`, so one from an earlier run is never taken for a
new one.

| On | What happens |
| --- | --- |
| `sign_in.begin` | Saves the outgoing login, then for Codex makes the folder through `SignInHomes::create` (a private folder under `<data>/sign-in/`, with `config.toml`). The program comes from `AppControl::sign_in_command` (`CODEX-06`). Once that worked, the app's earlier sign-in ends, and the new one opens with its timer 30 minutes out. A begin that is refused changes nothing. |
| `sign_in.finish` | Takes the sign-in out with its timer. Claude Code and the desktop app: `confirm_sign_in`, which may retry from `Timer::ConfirmSignIn`. Codex: `SignInHomes::read_login`, remove the folder, then install and save the login as one switch. |
| `sign_in.cancel` | Takes it out with its timer and removes the folder. |
| The timer fires | The same, as an expiry. |
| `daemon.shutdown` | Every open sign-in ends the same way, so its folder goes now. |
| The daemon starts | `SignInHomes::remove_all`, for folders a daemon that didn't stop cleanly left (`API-64`). |

Every ending goes through one path that takes the sign-in out of `SignIns` with its timer, so a later
`finish` or `cancel` gets `no_such_sign_in`, no stale timer is left to wake the loop, and the folder is
removed once. Each ending but `finish` logs why.

Nothing in a step needs the client's terminal or the daemon's: a `run` step carries the program, its
arguments, and the variables to add, and the program is a full path or a bare name for the client's own
`PATH`. The daemon never waits on the client between requests; the client may take up to the expiry.

**The CLI's `login`** is a client like any other: it sends `begin`, runs a `run` step in its terminal and
waits for it, then sends `finish`; it sends `cancel` when the step fails, can't start, or is a kind it
doesn't know. While the step runs, it outlasts Ctrl-C (`adapters::interrupt`): the program gets the
interrupt and ends, and the command lives on to cancel. For `in_app` it prints what to do in the desktop
app, and the sign-in waits for its expiry, since `list` saves the new login (`SIGNIN-03`).

### Banked resets

A usage read brings back a `UsageReport`: the windows, and the grants of banked resets the service
listed, or `None` when its inventory was missing or malformed (`RESET-03`). The adapters only translate
the answers: `cedar_ember`'s grants, or Codex's credit count and credit list, become `usage::resets::Grant`s
with the service's own facts (type, what it clears, count, start and end, whether usable and why not).
The grants are kept with the reading in the usage cache, so they are saved, reused, and stand in with it,
and the rules run as of the moment asked: `Resets::as_of` drops grants that are paused, empty, not started,
or ended, decides each one's kind and usability, groups the kinds, and finds the next expiry. The snapshot
carries that result (`api::Resets`), so the list and hosts word the same numbers.

`accounts.reset` goes to `accounts::reset::spend_reset`:

1. `api` finds the app when the request names none (`reset_app`), refuses `claude-desktop`, checks the
   setup, and resolves the account. It turns the request's `kind` or `reset_id` into a `Which`; a request
   with neither is `Which::Kind(Full)`, so the full-only default is the API's, not the CLI's (`RESET-09`).
2. The handler reads the account's usage fresh. Only a fresh reading counts: a reused or standing-in one
   may hold a reset already spent elsewhere.
3. `Banked::pick` chooses the reset of that kind or with that id, or says why none can be spent. Nothing
   has been sent yet. A refusal carries the account's resets, so the CLI and hosts can list them.
4. It takes the same login a usage read would (`usage::calling_login`): the active login when it is the
   account's, else the saved one, renewed first. The port sends the one request; no path retries it.
5. On a spend, it logs, drops the account's readings in every app (`UsageCache::forget_reading`, which
   keeps a rate limit), reads this app's usage once more for the answer, and puts `ResetSpent` in the
   outbox. The entry's change goes out as `app_changed` from the usual comparison.
6. Then the engine's one follow-up for a spent reset, `room_back` (`autoswap::room`), runs (`RESET-15`):
   - `switching::reset` decides from the active account's reading whether the app moves to the account,
     and the switch is the ordinary `switch` with the `command` trigger;
   - the app's time of the last spent reset is recorded beside its last switch;
   - every wait of the app's sessions has its `WaitEnd` timer moved to now, so `end_wait` runs as it
     would at the first account's reset time: it reads usage, then wakes or switches and wakes;
   - every Codex thread whose handled limit marker is newer than its last continuation, and which no client
     holds, is planned for a continuation, through the same `plan_continuation` and `ContinueThread` timer
     a switch uses.
     `ContinueInput` takes the spent reset as a moment the active account got room, beside the last
     switch, so `continuation_due` lets each such thread continue once more, and `continue_at` waits for
     a restarted daemon only after a switch.

   The answer counts the waits it ended and the threads it planned. A wake and a continuation still go
   out through their timers, so their checks (the settle time, `WAKE-03`, room on the active account)
   apply unchanged.

   A change of login moves the same timers (`WAIT-06`, `login_changed_for_waits`): every successful
   `switch` of Claude Code moves them to now, and `check_new_login`, after a sign-in or a login the watch
   noticed, to the settle time from now (`wait::recheck_at`). Each `WaitEnd` keeps its own `until`, and an
   `end_wait` that runs before it and finds no account back (`wait::keeps_waiting`) puts the timer back
   at `until`, so deciding early never costs a session its wake.

| Choice | Chosen | Considered, and why not |
| --- | --- | --- |
| Where the inventory lives | In the reading, beside the windows. | A cache of its own: two things to keep in step, and a reading that stands in would stand in without its resets. |
| When grants are judged | As of the snapshot's time, from the saved facts. | At read time: a reading kept for ten minutes would still count a grant that ended meanwhile. |
| Codex's credit list | Part of the inventory: a list that can't be read makes the resets unknown. | Keeping the usage response's count without the list: a count with no ids can't be spent by id, has no expiry to show, and words differently in the list. |
| Codex's account-level usable count | Applied in the rules, and a spend is refused when none applies. | Sending the spend and letting the service refuse it: a refusal that could have come before any request. |
| A grant without an id | The inventory is malformed. | Listing it: Claude Code needs the id to spend it, so it couldn't be spent either. |
| Naming a reset | By its kind or its id; the request carries `kind` or `reset_id`. | By the service's type or the label too: the snapshot names kinds, never the service's types, so a person sees only kinds and ids, and a label isn't unique. |
| What a spend takes by default | A full reset, decided where the request is read: no request spends another kind without naming it. | Any usable reset, as before: a Fable reset clears less and is often the one expiring first, so a bare `reset` would spend the wrong one. The default in the CLI only: a host's request would still spend a Fable reset. |
| Following up a spend | One engine step, `room_back`, that moves the waits' timers to now and plans the stalled threads' continuations. | A wake path of its own, such as a marker file the waiting hooks poll: the wake would skip the checks `end_wait` makes. A record of stalled Codex threads: the handled markers and continued threads already say which stopped and weren't continued. |
| Which Codex threads are stalled | A handled limit marker newer than the thread's last continuation. | Re-reading each rollout's tail to confirm the thread is still stopped: it needs the rollout's path, which no record keeps, for a check `continue_thread`'s wake message already covers ("if nothing was interrupted, end your turn"). |
| `reset list` | A view of `accounts.list`'s snapshot, with `refresh`. | A request of its own: the snapshot carries every count, reason, and item. |
| Refusal reports | The CLI builds them from the error's code and details, through `output::checklist`, which `doctor` shares. | A multi-line message from the daemon: a host shows the message as one line, and colors belong to the terminal. |
| An unknown reason or kind | A reason reads `not_usable_now`; a type the rules don't know is judged by what it clears. | Passing the service's strings through: hosts would need to know the service's vocabulary. |
| A Codex plan with a 5-hour window | Shows both bars, 5-hour first. | Only the weekly bar for Codex: an account out on its 5-hour window would show `OUT` with no full bar. |
| Codex's `plan_type` | Kept with the reading as the service gives it; the snapshot adds a readable name from `usage::plan_name`, and `reset list` shows the name. | Naming it in the adapter: a better name would then need a new reading. Showing the id: it reads like `self_serve_business_prolite`. |
| Fable's allowance in the snapshot | A field of its own beside the windows, `fable`, with its share of the weekly limit. | A window with a `fable` period: hosts read `windows` as what the status and peak come from, and Fable's allowance counts toward neither. |
| Where Fable's allowance is kept | In the reading (`FableAllowance` beside `Usage`), saved and standing in with it. | In `Usage`: every rule that picks an account reads `Usage`, and none may see Fable. |
| Finding Fable's allowance | The Anthropic adapter picks the one `limits` entry and joins its share, as it reads `cedar_ember`. | A rule in `core` over the raw list: the entry's shape is the service's, which the adapters own; what follows from the allowance is core's. |

### Errors

A refusal is `EngineError::Refused(Refusal)`. `Refusal` is an enum in core, one variant per refusal with
its data (the app, the name, the reason, the time the first account is back), and
`core::output::messages` writes its message. `engine::api` maps each variant to its code and details
(`API-39`). Port and login errors stay logged and become `internal` (`API-40`). `state.json` keeps a
signed-out reason as a code; loading a version 1 file turns its three reason strings into codes.

### Discovery

`hotswap api endpoint` uses the binary's `endpoint` module, which knows each OS's address and,
on Windows, checks the pipe's owner. With `--start`, it runs `connect_or_start` first. It prints the
address, whether a daemon answered, whether the owner was checked, and whether the background service is
installed for this home, from the same `BackgroundService::is_installed` that decides how a command starts
the daemon and whether `uninstall` removes the service. A service counts as this home's when the
`HOTSWAP_HOME` its file records, or its lack of one, matches this home's.
Hosts don't compute the address themselves; `api.md` lists the defaults only as a reference.

### Choices and alternatives

| Choice | Chosen | Considered, and why not |
| --- | --- | --- |
| Transport | A local socket or named pipe, length-prefixed JSON. | HTTP or WebSocket on localhost: any local user can reach a TCP port, so it would need a token, and a server dependency. gRPC: a schema compiler and a large runtime. Newline-delimited JSON: easier in a shell, but the length prefix exists, and reading it is a few lines in Node. |
| Envelope | Our own: `hello`, `progress`, `result`, `error`, `event`. | JSON-RPC 2.0: its IDs and batches serve many requests on one connection, which we don't do; it has no hello, progress, or capabilities. |
| Requests per connection | One. | Many requests on one connection with IDs: a host would need cancel messages, because closing could no longer cancel one request, and the daemon would need to interleave answers. A local connection costs microseconds. |
| Versioning | One version number, plus capabilities. | An exact match: every build would break every host. Semantic versions: a minor number says less than a list of what exists. A revision number alone: can't express what one OS or build lacks. |
| Unknown request fields | Ignored; new fields are announced as capabilities. | Refused: safer by default, but then every new field breaks every older daemon, and a host must check capabilities anyway. |
| Unions | Internally tagged with `type`. | Serde's default, `{"Variant": {...}}`: awkward in TypeScript and unreadable in `list --json`. Untagged: ambiguous to read, and to generate types for. |
| Times | RFC 3339 strings in UTC. | Epoch numbers: smaller, but seconds and milliseconds get confused, and `list --json` becomes unreadable. `new Date(text)` reads RFC 3339 directly. |
| Contract types | The contract's own, translated by `engine::api`. | Core's types with schema derives: ties the API to `state.json` and to every refactor. Contract types inside core: same problem, and core would carry the schema dependency. |
| Where the list is drawn | `core::output`, from contract types. | In the binary: moves a tested pure layout out of core for no gain. A separate view model: two models of the same accounts that could disagree. |
| Account references | `key` or `name`. | Key only: the CLI would need a list, which reads usage, before every command. Name only: a rename races a host's request. |
| Event content | The whole app entry on change, plus events that say what happened. | Field-level patches: each field needs patch rules, and hosts must apply them right. A bare "changed, fetch again": a round trip per change, and races between the fetch and the next change. |
| Slow subscribers | End the subscription; the client starts again from a snapshot. | Waiting for it: one stuck GUI would stop auto-swap. An unbounded queue: memory without limit. Coalescing entries: more code for a case that a fresh snapshot covers. Closing the connection at once, without writing what was queued: a second signal beside the channel, for a client that will resubscribe either way. |
| Missed events | No replay. | A resume token and a replay buffer: state comes from the snapshot, and missed events are notices, so replay would be complexity for little. |
| Event filters | By app. | By event kind too: a host filters kinds itself for free, and the daemon would gain a second filter to keep right. |
| Leaving a host's sessions to it | A hold: a connection that stays open while the host runs the session. | A field on `session.turn_ended`: the rollout watch can find a limit before the host's report arrives, so the daemon must know beforehand. A hold kept in `state.json`: a host that crashed would leave its sessions held, while a connection ends with its process. |
| Session verdicts | The request stays open; progress, then the verdict. | An immediate answer and a later callback or event: the daemon would track sessions by ID, a host that crashed would leave waits behind, and the hook client would need a second path. |
| Who runs a sign-in | The client, from a step the daemon gives. | The daemon: it has no terminal or window, and a GUI wants the sign-in in its own pane. The CLI alone: hosts would copy its logic. |
| How the new Codex login arrives | The daemon reads it from a folder it made. | Sent over the API: a secret on the wire. |
| Claude Code's variables | The client sends their names; the daemon judges. | The client judges: every host would copy `APP-02`. Values: the daemon needs only names, and some are secrets. |
| Discovery | `hotswap api endpoint`. | Hosts compute the path: they'd copy `PLAT-01` and the Windows pipe name's hash. A well-known file: one more thing to keep in step. |
| Schema | Generated from the Rust types by `schemars`, checked in. | Written by hand: drifts. TypeScript generated in Rust (`ts-rs`, `specta`): serves only TypeScript hosts, and still needs a schema for others. |

## adapters

```
adapters/src/
  lib.rs               RealPorts: every port, built from an Env and the settings
  env.rs               Env and Folders: the home folder, CODEX_HOME, HOTSWAP_HOME, per-OS folders (PLAT-01),
                       and every path built from them: the apps' files, the log, the remote config
  files.rs, json.rs    atomic writes, private folders and files (SEC-06, SEC-07); the apps' JSON files
  command.rs           running an OS command
  storage/
    store.rs           settings.json, state.json, the log (LOG-03)
    vault.rs           encrypted saved logins; the key in the password store or the folder store (SEC-01)
    password_store/    the Keychain, Credential Manager, or Secret Service; the folder store
  system/
    clock.rs           the system clock and time zone
    processes.rs       Processes
    service/           the daemon's background service: launchd, systemd, the Windows logon task
    attach.rs          the files the shell hook looks for (AttachMarkers, REMOTE-30)
    file_id.rs         Windows: a file's identity and link count, which tell the mirror's hard links (REMOTE-03)
    pipe.rs            Windows: the daemon's named pipe, private to the user (DMN-02)
    detach.rs          Windows: a started daemon keeps no handle of its command's, nor a console of its own
    interrupt.rs       a command outlasting Ctrl-C while a program it started gets it (API-65)
    watch.rs           file watching
    transcripts.rs     session transcripts
  services/
    http.rs            one HTTPS agent: timeouts, the OS trust store, status codes to CallError
    anthropic.rs       profile, usage, token renewal (IDENT-01, USAGE-01, LOGIN-06)
    openai.rs          usage, token renewal, id_token claims (USAGE-02, IDENT-03)
  apps/
    mod.rs             the LoginSlot and AppControl ports, each dispatching to the app's own files and control
    bundle.rs          an app by its configured bundle: running, quitting, opening
    claude_code/       credential store and ~/.claude.json (LOGIN-09, PLAT-02); session files of both configs
                       and background jobs (sessions.rs); the remote config (remote.rs); running claude (cli.rs)
    claude_desktop/    config.json oauth: entries, Cookies (cookies.rs), safe storage (safe_storage.rs); its bundle
    codex/             auth.json, the config.toml check (CODEX-06); codex commands and the daemon (commands.rs);
                       sign-in folders (SignInHomes, API-60)
```

- **Paths** all come from `Env`, which the binary reads from the process once. Tests build their own,
  so no test reads or writes the real home folder.
- **Settings** that the adapters use (app paths, `endpoints`, `file_stores`) are read when
  the ports are built, so changing them takes effect at the next daemon start.
- **Each OS** is a `cfg(target_os)` branch inside the module that needs it. Work an OS can't do yet
  returns a "not supported on this OS yet" error.
- **HTTP** calls block and run on tokio's blocking pool, so the loop awaits them without blocking.
  Base URLs come from settings, so the sandbox can point them at its fake servers (`SET-04`).
- **Saved logins** are a set of named parts: bytes for the Cookies database and `auth.json`, and JSON
  for the rest. That keeps a multi-megabyte cookie database out of JSON and base64.
- **Hooks, the background service, and the socket** are set up by the binary's `install` and daemon.
  The service files and commands are `system::service`, one module per backend, which only the binary
  uses. The binary's `endpoint` module gives both OSes one shape: an address, a blocking client
  connection, and the daemon's listener. On Windows its pipe security lives in `adapters`, where
  `unsafe` may.
- **The background service** is a launchd agent with `KeepAlive`, a systemd user unit with
  `Restart=on-failure`, or a Task Scheduler task that runs at logon on Windows. Each is written by hand,
  because each is a short file or command.
- **Windows notes:**
  - The named pipe is `\\.\pipe\hotswap-<user>`, plus a hash of a moved `HOTSWAP_HOME`. Pipe names are
    shared by every user, so the daemon creates the pipe owned by the user, open to the user alone, and
    closed to other machines, and fails when the name is taken. A client checks the owner before it
    sends anything, and opens the pipe at the identification level, so a pipe made by someone else can
    neither read a request nor act as the user.
  - The logon task is registered with `schtasks /create /xml`, from a UTF-16 definition that hotswap
    also keeps at `~\AppData\Local\hotswap\logon-task.xml`, which marks it as installed. It runs with
    the user's interactive logon, where Credential Manager works, on battery, and with no time limit.
    Its restart setting retries only when the task fails to start, not when the daemon exits with an
    error. Task Scheduler sets no environment, so the daemon gets the user's own variables, and a moved
    `HOTSWAP_HOME` is refused. hotswap is a console program, so the task opens a console window; a
    daemon alone in its console lets it go, and the window closes.
  - Windows hands a new process every handle marked inheritable. Before a command starts the daemon, it
    marks its standard handles as not inheritable, so a caller reading the command's output isn't left
    waiting for the daemon to exit.
  - Claude Code's hooks run the program with `args` and no shell; Codex's hook is a PowerShell command
    (`INST-02`).
  - The desktop app isn't supported (`PLAT-03`).

## The binary

```
hotswap/src/
  main.rs              runs what the command line asks for, and maps errors to exit codes (CLI-02)
  cli.rs               the command line and every parsed type, and the help
  output.rs            the view a result prints in, its colors and time zone, and printing every command's lines
  local.rs             what a command reads from its own machine: settings.json, its variables, PATH, the hooks' paths
  client.rs            the blocking API client: connecting or starting the daemon, the handshake, the capability check
  endpoint/            the socket or named pipe: an address, a client's connection, the daemon's listener
  hook.rs              the hook client (API-58)
  daemon/              the engine on its runtime, one task per connection (connection.rs), and the
                       stop watch, a thread that catches signals and bounds every stop (signals.rs)
  commands/            the commands that do more than send one request and print its result:
                       install.rs (install, uninstall), doctor.rs, sign_in.rs, remote.rs (and init), api_endpoint.rs
```

A command that only sends one request goes from `cli` through `client` to `output`. The commands in
`commands/` ask the person, run an app's sign-in, read the machine, or set up the daemon itself, and still
leave every decision to the daemon or to `core`.

## Remote

`hotswap remote` keeps sessions in the Claude app through a second Claude Code config folder (spec
`REMOTE`). A remote session is a Claude Code background session (`claude --bg`) on that folder; the
orchestrator is one hotswap keeps running. Each part knows only its share:

| Part | Knows |
| --- | --- |
| `core::remote::setup` | The remote settings and their checks (the folder, the mode, the title), the mirror (which entries to link, the remote config's `settings.json` with the remote hooks, the keys copied into its `.claude.json`), the remote account from that file, folder trust, and whether removing the remote config would remove `~/.claude`. |
| `core::remote::command` | `ClaudeCommand` and the cleared environment of each config (`REMOTE-07`), and reading `claude --bg`'s output for the job ID. |
| `core::remote::moves` | Naming sessions, the permission flags of a command line or a job record, every `claude` command a move runs, the continue message, the transcript record that turns Remote Control off, each session's result, and the spacing of the limit's move-back. |
| `core::remote::orchestrator` | The orchestrator: its job text and hash, how it starts and restarts, the minute check (gone, offline, slept, limit reset) with its backoff, and the record that outlives its starts. |
| `core::remote::attach` | Terminal keys, how long a queued attach lives, and the shell hook for each shell. |
| `core::output::remote` and `core::output::checklist` | The checklist lines every remote command prints: `✓`, `!`, `✗`, aligned rows, dim commands, and `Next:` (`REMOTE-34`), shared with `doctor`'s marks. |
| `engine::remote` | The order of each step, the waits, the orchestrator's and Claude Code's background processes' timers, the attach queue, the remote turn ends, and the report. Moves, the orchestrator's restarts, and the revivals of Claude Code's background process run as tasks beside the loop. |
| ports | `ClaudeSessions` (status files, job records, and the background process's `daemon.status.json`, of either config), `ClaudeCli` (runs `claude` with given arguments and environment, and returns what it printed), `RemoteConfig` (the two configs' files and links, transcripts, the remote config's own login and folder), `AttachMarkers` (the files the shell hook looks for), and `Processes` (now with a parent, and finding `claude attach` processes). |

**Background sessions.** A move stops the session and resumes its conversation with `claude --bg
--resume` on the other config. Claude Code runs it under its own per-config background process, with a pty
of its own, so it needs no terminal of the person's, and hotswap never types into one. The input box's
unsent text is the one thing a move loses.

**The orchestrator is a background session the daemon supervises.** The daemon starts it once, records
its job ID from `claude`'s output, and finds it by that job ID and its process's start time. A restart is
`claude --bg --resume <id> <message>` with no flags, which wakes the same session with its saved flags,
so Remote Control and its name survive. The minute check is one engine timer, set only while it should
run; the decision (gone after a backoff, offline for 2 or 15 minutes, slept, limit reset) is a pure
function over its record and what the status file shows. A restart that stops the session first runs as
a task, since stopping waits up to 20 seconds, and resumes only once the process is gone; the minute check
stands aside while one runs. A changed mode or title stops it inside `remote.setup` instead, since setup
answers with the result and `claude stop` ends a session within about a second.

**Claude Code's background process is watched.** Every background session of a config dies about a minute
after that config's background process does. A 15-second engine timer, set only while the orchestrator
should run, reads each config's `daemon.status.json` and runs `claude agents --json` there when its
`supervisorPid` is gone while background sessions run. Every `claude` hotswap runs has the cleared
environment, so whichever command starts the background process, it starts clean.

**The attach queue.** A move queues an attach for each terminal that shows the session before it stops
anything, since the shell draws its prompt the moment the process exits. The engine keeps each entry in
memory, with a timer that ends it, and an `AttachMarkers` file named by the terminal key, which is all the
shell hook checks. A claim (`remote.attach` with `queued`) parks its responder on the entry; the move's
task answers it when it ends, with the attach command or the move's failure. So the hook client waits on
the daemon, never polls, and never attaches before the session runs. Entries aren't saved: a daemon that
restarts removes every marker.

**A pid gets a signal only while it runs the process found there (`REMOTE-21`).** A move reads each
session's `Launch` (its command line and start time) through `Processes` when it chooses the session, and
compares it right before each signal and on each poll. A background session's process is a generic
`claude bg-spare`, so the start time is all that tells it from the next one. The same check covers the
`claude attach` clients a move stops.

**The daemon does the move.** A command that runs inside a session can move that session: the client dies
with it, but the move is the daemon's, so it finishes, and the log and the `remote_moved` event carry the
result. The remote config's limit hooks send `session.turn_ended` with `waits` off and exit, and the
daemon makes the sessions local, including the one whose hook ran.

**Hosts.** A host's sessions aren't Claude Code's terminal sessions, so the daemon can't stop or resume
them. A request names them in `host_sessions`, and each gets `host_action`: the arguments, the variables
to set and remove, and the message, built by the same `core::remote::moves` functions that build the
daemon's own commands.

**`doctor`** splits its remote facts the way it splits the apps': the command reads the remote config's
`settings.json` for the hooks and its own environment for the shell hook, and the daemon, through
`remote.status`, reports the sign-in and the orchestrator.

### Remote's choices and alternatives

| Choice | Chosen | Considered, and why not |
| --- | --- | --- |
| Where a moved session runs | A Claude Code background session on the target config, resumed by the daemon. | Typing a shell line (`cd`, `env -u`, quoting) into the session's own terminal tab through Terminal automation: it needs a terminal adapter per terminal, macOS's Automation permission, and a tab to type into; a background session needs none of them. |
| Bringing a session back on screen | An opt-in shell prompt hook, printed by `hotswap init <shell>`, that runs `hotswap remote attach --queued` when the daemon queued an attach for its terminal. | Typing the command into the tab: hotswap never types into a terminal or edits a shell's startup files; the hook is the direnv and zoxide pattern. |
| Who keeps the orchestrator | The daemon: a background session it starts, finds by job ID, and restarts with engine timers. | A launchd agent running a supervisor that holds an interactive session in a pty, checks it every 10 seconds, and types a message after a limit reset: a background session needs no pty, the daemon already runs at login, and engine timers cost nothing between checks. |
| Identifying the orchestrator | Its job ID and its process's start time. | Its pid from a state file, and its name: a name can repeat, and a generic `claude bg-spare` command line says nothing. |
| Its system prompt | Fixed per conversation, with a hash; a changed job starts a new conversation. | Passing it on every start: Claude Code ignores it on a resume, so a change would never reach a running conversation. |
| Restarting it | `--bg --resume <id> <message>`, no flags, so Claude Code keeps its saved flags. | `--resume <id>` with every flag again: with a job record, that starts a copy. |
| A changed mode or title | Stop, `claude rm` its job record, resume with the new flags: the same conversation. | A restart with the new flags, which starts a copy for the same reason. |
| Claude Code's background process | Watched every 15 seconds while the orchestrator runs, and started again with a clean environment. | Holding the session in a pty instead, which needs the supervisor above. |
| A hub | None. | `claude remote-control` under a second background service, with health checks: its server mode's own session can't be found reliably, and it needs a service file per OS. |
| Polling | Engine timers sized to Claude Code's behavior: a minute for the orchestrator, 15 seconds for the background process, 500 ms while a move waits. | A 10-second loop in a separate process, which runs whether or not anything is due. |
| Inside the orchestrator | The client sends its pid; the daemon walks its parents to the orchestrator's process. | Each command walking its own parents with `ps`: a rule outside the daemon, run in every command. |
| Telling setup's outcomes apart | Error codes with details (`remote_account_needed`, `remote_account_not_reserve`, `wrong_remote_account`, …); the CLI asks `[y/N]` and retries with `confirm_unreserved`. | One process asking and acting in place: the daemon never reads a terminal, so the question is the client's. |
| Undoing a first setup that didn't sign in | The client sends `remote.setup` again with `after_sign_in`, whatever the sign-in did, and the daemon removes the folder. | The command removing the folder itself: only the daemon writes hotswap's files. |
| Moving the limit back | The 2-minute slot is claimed only when sessions move. | Claiming it on every limit: a limit with nothing to move would hold back the next one that has sessions. |
| Windows | Supported: junctions and hard links for the mirror, the shell's pid as the terminal key (past the `hotswap` that runs `claude attach` for the hook), no service. A file an editor replaces instead of rewriting loses its hard link, and the remote config then keeps the old copy as its own; setup names it. | macOS only: the mirror and the terminal keys are the only parts that differ. |

| Choice | Chosen | Considered, and why not |
| --- | --- | --- |
| The attach command shown to people | `hotswap remote attach <session>`. | The raw `CLAUDE_CONFIG_DIR=… claude attach <id>` with every variable to remove: correct, but nobody types it. The API still gives hosts the raw command. |
| How the hook learns of an attach | A file per terminal key in `<state>/attach/`, checked with the shell's own `-e`. | Running `hotswap` at every prompt: a process per prompt. A daemon request per prompt: the same, plus the socket. |
| Terminal key | The tty, as `ps` names it, with `/` as `_`; on Windows the shell's pid. | The shell's pid everywhere: a wrapper between the shell and `claude` would hide it. Windows has no tty. |
| Waiting for the session before attaching | The claim's answer waits on the move's task. | A poll of `claude agents --json` in the shell: a process every 200 ms, and shell code per shell. |
| A queued attach's life | 2 minutes, ended early by a claim or a failed move. | Longer: a tty a new terminal reuses could fire it. |
| Attach clients of a moving session | Found by command line, their terminals queued, then stopped before the session. | Left running: attaching to a stopped session starts it again, which would race the move. |

## sandbox

| Part | What it is |
| --- | --- |
| Fakes | In-memory versions of every port, which a test can script: accounts, usage, logins, running apps, and sessions. |
| Fake clock | Moves time forward on demand, so a six-hour wait runs instantly. |
| Scenario tests | `crates/sandbox/tests/scenarios/`: the real engine with the fakes, one scenario per rule (`TEST-01`). The fake clock drives the engine's loop one step at a time through its public steps. |
| Fake servers | Small HTTP servers for the Anthropic and OpenAI endpoints, over accounts of their own (`services::FakeAccounts`): in memory for the binary's tests, or in a file the live sandbox's commands change. The scenario tests' fakes share a scripted world (`world.rs`) instead. |
| Guards | `guards`: the settings that keep a throwaway home's hotswap off the real machine, which the live sandbox and the binary's end-to-end tests write. |
| Stand-ins | The sandbox binary, run through links named `claude`, `codex`, and `hotswap`: `claude` signs in, plays headless sessions, and plays what remote needs (`TEST-12`); `codex` signs in and plays Codex's daemon; `hotswap` runs the real one, but never `uninstall` or an `install` that sets up the service. On macOS the desktop app is an empty bundle. |
| `sandbox` tool | `up`, `down`, `shell`, `exec <program>`, `run <scenario>`, plus commands to add accounts, set usage, end turns, hit limits, and sign in and out (`TEST-02`). A script's `expect` lines on the log, the list, and the `codex` calls poll for up to 30 seconds. |
| Live tests | `crates/sandbox/tests/live/`: every shipped scenario file, `hotswap remote` end to end, and the Node client, each in a live sandbox of its own. |
| Node client test | `crates/sandbox/tests/live/node_client.rs`: brings a live sandbox up, runs `node docs/examples/node/hotswap.mjs` in it with `sandbox exec`, which gives it the sandbox's `PATH` and `HOTSWAP_HOME`, and checks its output (`TEST-08`). It returns early, saying so, when `node` isn't on `PATH`. |

The live sandbox runs the real `hotswap` binary with these:
- `HOME` and `HOTSWAP_HOME` set to a throwaway folder;
- the `file_stores` and `endpoints` debug settings, so no login reaches the password store and no call
  reaches a real service;
- `install --no-service`, so nothing reaches the service manager;
- app paths pointing at the stand-ins. On macOS the desktop app is an empty bundle, so it is installed
  but never runs, and its name is no real app's, so opening it fails;
- the daemon started directly, not as a service;
- sessions started without a terminal.

Those are the guards in `TEST-03`. They are normal settings, and the file stores are the same code
Linux uses in production, so shipped code has no test-only branches.

The live sandbox runs on macOS and Linux only: its stand-ins are symbolic links to the sandbox binary, and
its Codex daemon is on a Unix socket. On Windows, `crates/hotswap/tests/windows.rs`, with the tests in
`tests/shared`, runs the real binary and daemon in a throwaway profile instead.

## Stopping

A stop is asked by a client's `daemon.shutdown`, by SIGTERM or SIGINT, or on Windows by Ctrl-C, Ctrl-Break,
or the console closing. Whatever the daemon is doing, and however it was started, it ends within
`core::stop::LIMIT` (5 seconds), tells its subscribers, and leaves the next start clean.

**Why a stop has a lane of its own.** The loop handles one event at a time, and a handler can await a
port. A port can wait forever: on macOS, a password-store read from a binary the Keychain doesn't trust
yet shows a prompt and waits for an answer, and a daemon started by an application rather than a terminal
may have nobody who sees that prompt. A stop queued behind such a step would never be read, so the daemon
would ignore SIGTERM and SIGINT and log nothing. So the `Inbox` sends a stop on a channel apart from the
events, and the loop reads it even while a step runs.

**The engine's part** (`engine::stop`, `Engine::run`):
1. The stop arrives, between steps or during one. A client's `daemon.shutdown` is answered `shutting_down`
   at once, and the engine logs `stopping`.
2. The step under way, then the events queued before the stop, get `STEP_GRACE` (2 seconds) between
   them. Nothing new starts: no timers fire, no tasks are followed up.
3. A step still running then is dropped where it waits, and the log says which: `stopping without
   finishing accounts.list, …`. What it changed isn't saved, since it stopped part way; every earlier step
   was saved when it ended. Its client gets `shutting_down`. Work it handed to the blocking pool runs on
   unwatched.
4. Then, as for any stop, every sign-in ends and its folder goes, each subscriber gets `daemon_stopping`,
   and every responder is dropped, a hold's included.

**The binary's part** (`daemon`):
- **The stop watch** (`signals.rs`) is a thread with its own small runtime. It installs the signal handlers
  before the engine loads, so a signal is never missed and never meets the default action, and it works
  whatever the daemon's own thread is doing, even when that thread is blocked. On a signal it logs
  `daemon: received SIGTERM; stopping` and asks the engine to stop. Whether by a signal or by a client, a
  stop starts its `LIMIT`.
- After the loop ends, the connections get `DRAIN` (1 second) to write what is queued; then the daemon
  logs `daemon: stopped` and removes the socket. The runtime then gives work on its blocking pool
  `BACKGROUND` (1 second) and leaves the rest behind, since a read held by a prompt would otherwise keep
  the process alive after everything else has stopped.
- **If the limit passes anyway**, which only a stuck daemon thread can cause, the watch logs what it was
  waiting for (`daemon: didn't stop within 5 seconds, as its loop hadn't stopped; exiting anyway`),
  removes the socket's file, and exits. The OS releases the lock with the process. Its log line gets half a
  second, so a log on a disk that hangs can't hold the exit.
- **The same signal again** while a stop runs exits at once, after a log line.
- **The exit status** is 0 for every stop that was asked, the forced one included, so a service manager
  that restarts the daemon only when it fails (`KeepAlive` with `SuccessfulExit` false, `Restart=on-failure`)
  leaves it stopped.

**SIGHUP** is caught and logged (`daemon: received SIGHUP; it keeps running`), and the daemon carries on.
The daemon serves every client of the home, and SIGHUP only says that the terminal or session it was
started from went away; the default action would end it with no log line and leave its socket behind.

**Windows.** A daemon started in the background has no console (`DETACHED_PROCESS`), so no console event
reaches it, and `daemon.shutdown` is how it stops; the watch still bounds that stop. A named pipe goes with
the process, so there is no file to remove.

**After an unclean death** (SIGKILL, a crash, power loss), the next daemon takes the lock, which the OS
released, and replaces the socket the dead one left, so it starts as usual.

| Choice | Chosen | Considered, and why not |
| --- | --- | --- |
| Where signals are caught | A thread of their own. | The daemon's own runtime, beside the listener: a thread blocked in a handler would then never see the signal. |
| A step that doesn't end | Left after the grace, unsaved. | Waiting for it: a prompt can wait for hours. Cancelling the port's work: blocking work can't be cancelled, and the process's end takes it anyway. |
| Requests queued before a stop | Handled while the grace lasts. | Dropping them at once: a turn end or a login change reported just before a stop would be lost for no reason. |
| SIGHUP | Ignored, with a log line. | Stopping: an application that quits, or a terminal that closes, would end the one daemon every client of the home shares. |
| The lock file | Kept, unlocked. | Removed on the way out: a daemon that opened it just before could hold a lock on a file no longer in the folder, beside a second daemon on a new one. |

## Files

| File | Holds |
| --- | --- |
| `settings.json` | Auto-swap, reserve marks, app paths, debug settings (`SET`). |
| `state.json` | Accounts and their login metadata, usage readings, the last switch and last early check per app, the last active account per app, the identity cache, handled notes, continued threads, handled Codex markers, left wakes, each session's last wake, and remote's record (`RemoteRecord`): the orchestrator's conversation, starts, and checks, and the last move back. No tokens. |
| `vault/<app>/<id>.<part>` | One encrypted file per part of a saved login. `<id>` is a hash of the account key, so file names reveal no identity. |
| `password-store/` | The folder store: password-store items kept as `0600` files, where no OS password store is used (`SET-04`). |
| `hotswap.log`, `hotswap.log.1` | The log (`LOG`). |
| `hotswap.sock` | The daemon's socket, on macOS and Linux. Windows uses a named pipe instead (`PLAT-01`). Removed when the daemon stops, even when it runs out of time; one left by a daemon that was killed is replaced at the next start, by the daemon that holds the lock. |
| `sign-in/<random>/` | A Codex sign-in's private `CODEX_HOME` while it is open: `config.toml`, then the new `auth.json`. Removed when the sign-in ends, including when the daemon stops, and at daemon start (`API-64`). |
| `hotswap.lock` | A lock the running daemon holds, so only one daemon runs per home. The file stays when the daemon stops: what counts is the OS's lock on it, which ends with the process however it ends, so a file left by a killed daemon never blocks the next start. Removing the file would let a daemon that opened it just before lock a file no longer in the folder, beside one that locks a new file. |
| `claude-remote/` | The remote config: a Claude Code config folder of its own, with its sign-in, its links to `~/.claude`, and its mirrored `settings.json` and `.claude.json` (`REMOTE-01`). Claude Code writes in it too. |

**Vault format:**
- **Cipher:** XChaCha20-Poly1305 with a random 24-byte nonce for each write.
- **Additional data:** the app, the account key, and the part's name, so an encrypted file can't be
  moved to another slot.
- **File layout:** a 4-byte magic and version, the nonce, then the ciphertext.
- **Key:** 32 random bytes in the password store, under service `hotswap` and account `vault-key`.
  When `HOTSWAP_HOME` is not the default, the account name also carries a hash of that folder, so two
  homes never share a key.

## Main flows

A host's session follows the same flows as a hook: its `session.turn_ended` reaches the same handlers,
and only the client at the other end differs (`API-50`).

**A Claude Code turn fails at a limit** (`StopFailure`):
1. The hook client reads the input and sends `session.turn_ended` with the outcome `usage_limit`.
2. The engine records the failure, reads usage through `Anthropic` (or reuses a fresh reading), and
   asks `core::switching::limit` for a decision.
3. On a switch, the engine saves the outgoing login (`LoginSlot`, then `Vault`), writes the target
   login, and records the switch time.
4. For a wake, the engine sends `settling` progress and sets a timer for the end of the settle time.
   When it fires, the engine checks the state again and sends the `continue` verdict to the waiting
   client. The hook client prints its message and exits 2; a host sends it to the session.

**A Claude Code turn ends** (`Stop`):
1. The engine looks for an unhandled usage-limit note through `core::session::transcript` and the
   transcript tail. A note is handled as a limit, as above.
2. Otherwise, if the session has no wake left for it, the engine answers "done" at once, then runs
   the early check if it is due, so the hook never waits on a usage read.
3. With a left wake, it runs the early check, then delivers the wake under the usual settle and
   30-second rules.

**A Codex turn ends:**
1. The engine checks the transcript for the limit marker, and checks whether the early check is due.
2. On a switch, `AppControl` quits the Codex app, the login is replaced, and the daemon and app are
   restarted.
3. A timer 10 seconds later continues the thread (`CODEX-05`).

**A Codex turn fails at a limit, which runs no hook** (`CODEX-08`):
1. The rollout watch, one recursive watch on `$CODEX_HOME/sessions`, gathers the files Codex writes for
   a second, then sends them as one `RolloutsWritten` event.
2. For each rollout, the engine reads the tail through `Transcripts`; `core::session::rollout` names the
   thread from the file name, finds the latest marker, and says whether it is recent.
3. A new marker is recorded in the same handled-marker records a turn end uses, so whichever comes first
   handles it. Then the flow above runs from step 1's check, once for every thread in the event; a thread
   a client holds gets no continuation.

**A login file changes:**
1. `Watcher` reports the change.
2. The engine reads the active login through `LoginSlot` and identifies it.
3. It saves a new account or refreshes a known one (`LOGIN-03`). A login that is gone leads to
   `OUT-01` or `OUT-02`.

**Sign-in:**
1. The client sends `sign_in.begin`. The daemon saves the outgoing login and answers with the step;
   for Codex it first makes the sign-in folder.
2. The client runs the step's command itself, in a terminal or its own window.
3. The client sends `sign_in.finish`. The daemon confirms the new login (`claude-code`), or reads it
   from the folder and installs it (`codex`), and removes the folder. When the command fails or is
   interrupted, the client sends `sign_in.cancel` instead; one that sends neither leaves the sign-in to
   expire after 30 minutes.

## Codex limits without a turn end

Codex runs no `Stop` hook for a turn that fails at a usage limit, so the daemon watches the rollouts
(`CODEX-08`). How that is built, and why:

- **A recursive file watch, not a timer.** The rollouts sit in day folders, and a thread keeps writing to
  the folder of the day it started, so no fixed set of files can be watched. Polling the folder on an
  interval would wake the daemon while nothing happens and act up to an interval late, against `DMN-07`.
  One recursive watch costs nothing while Codex is idle: macOS and Windows watch a tree natively, and on
  Linux the watch library adds a watch per folder, a few hundred for years of rollouts.
- **The adapter gathers, the engine decides.** Codex writes a line at a time while it runs, so the watch
  thread collects the written files and sends them once a second after the first write. The engine reads
  only those rollouts' tails. Telling a rollout from another file, finding the marker, and judging its
  age are rules in `core`.
- **A window of two minutes.** The watch reports a rollout whenever Codex writes to it, and the tail can
  hold a limit from long ago: a thread continued the next day, or one that hit a limit while the daemon
  wasn't running. Only a recent marker is acted on. A marker found at a turn end has no window, since the
  turn end itself is new.
- **One record per thread.** Markers in a thread come in order, and both paths act only on a thread's
  latest marker, so keeping the latest handled marker per thread, as turn ends already did, is enough to
  handle each marker once. The marker is keyed by its `timestamp` as Codex wrote it, so both paths name it
  the same way.
- **The same follow-up as a hook with `waits` off.** A watch has no client to answer, so the engine runs
  the limit check and plans each thread's continuation through `codex queue`, with the guards of
  `CODEX-05`. A host that reports its Codex turns may find a limit already handled by the watch: if it
  reports `usage_limit`, it still gets its verdict; if it reports `completed`, the daemon has the thread
  continued by Codex's own daemon instead, unless the host holds the thread.
- **A marker is Codex's structured record.** A marker is a whole JSON line whose
  `payload.rate_limits.rate_limit_reached_type` isn't `null`, with a timestamp. Any limit type counts:
  Codex names new ones, such as `workspace_member_credits_depleted` when a workspace is out of credits.
  A line without a timestamp doesn't count: Codex always writes one, and without it a marker couldn't be
  told from a later one or judged for age.
- **Only the latest turn's marker counts (`CODEX-09`).** `rollout::latest_marker` reads the tail from its
  end and stops at whichever comes first: a marker, or the `task_started` entry that opens a turn. So a
  limit the thread has run past is never a limit, for the `Stop` hook and the watch alike, and neither
  path needs a rule of its own. Reading forward would need a list of markers cleared at each turn start;
  reading backward stops at the first entry that decides.

## Claude Code's usage-limit tags

Claude Code tags each usage-limit note with `usageLimitNote` (`LIMIT-02`), and can take the note's text
from a server-side flag, so matching the text alone could silently miss a note. `core::session::transcript`
reads the tag first: `wrap_up` is a limit, `release` clears earlier notes, and `near_limit` is neither,
since the account still has room. A new `near_limit` note instead makes the turn end's early check run
at once with a fresh read (`EARLY-06`): `core::switching::pick` takes the turn's `UsageSign` (ordinary,
near the limit, or at it) and decides the check and its read, and the engine records the note with the
handled notes so it counts once. An entry with no tag, or one hotswap
doesn't know, falls back to the text, which keeps older Claude Code versions working.

## Errors and logging

- **Typed errors:** each crate has its own error enums, made with `thiserror`. A refusal is a typed
  `Refusal` that the API sends as a code and the message the user sees (`API-38`). Any other error is
  logged with its context, and the client gets `internal` with a short message.
- **The binary's errors:** it maps errors to `hotswap: <message>` and exit code 1 (`CLI-02`). The hook
  client maps every error to exit 0 (`LIMIT-06`).
- **The log:** written by a small logger in the engine, with two levels (normal and debug) and
  rotation at 5 MB (`LOG`). It is small enough not to need a logging framework.

## Performance

Measured on 2026-11-08 on the release build (stripped, thin LTO), in a throwaway sandbox with four Claude
Code and four Codex accounts. macOS is 15.8.1 on an Apple M4 Pro; Linux is Debian in Docker on the same
Mac (aarch64, kernel 7.0). Rust 1.99.1.

| Target | macOS | Linux |
| --- | --- | --- |
| `PERF-01` A no-action `Stop` hook, process start to exit, 300 runs: under 10 ms at p95 | p50 3.5 ms, p95 4.5 ms, max 5.4 ms | p50 0.6 ms, p95 0.8 ms, max 1.0 ms |
| `PERF-02` An idle daemon over 60 s: no CPU, under 15 MB | 0.00 s CPU, 0 context switches, 4.8 MB resident | 0.00 s CPU, 0 context switches, 9.2 MB resident |
| `PERF-03` The release binary: under 10 MB | 6.40 MB | 8.67 MB |
| `PERF-04` `list` reads usage in parallel: about the slowest read | 355–367 ms with 300 ms per read (2,400 ms one after another) | 327–345 ms |

- **How:** a Python script started the hook client and timed it, so the times include its own process
  start. The usage reads went through a proxy that held each one for 300 ms; all eight were in flight at
  once. Each `list` came more than 20 seconds after the one before, so no reading was reused. CPU time
  and context switches were read before and after the idle minute, once the runtime's spare threads had
  exited.
- **With events** (macOS, 2026-11-12, two Claude Code and two Codex accounts, readings older than 10
  minutes): an idle daemon with no subscriber used 0.00 s CPU and made 0 context switches over 60 s; with
  one idle subscriber, 0.00 s CPU and 6 context switches, and no event went out. `top` put its memory at
  7.0 MB without the subscriber and 8.5 MB with it.
- **With the rollout watch** (macOS 15.8.2, 2026-11-13, debug builds of the commit before it and the one
  that adds it, two Claude Code and two Codex accounts, 120 day folders with 360 rollouts): over an
  idle 60 s, both daemons used 0.00 s CPU and made 0 context switches. Then a rollout got a line every
  100 ms for 30 s, as a running Codex writes it: the daemon with the watch used 0.05 s CPU and made
  about 1,000 context switches, from the watch thread waking for each write and the engine reading the
  rollout once a second. Without the watch, nothing.
- **Binary size:** the release profile uses full LTO and one codegen unit. With thin LTO the binary was
  7.77 MB on macOS and 10.90 MB on Linux; `opt-level = "s"` would bring Linux to 8.15 MB.

## Dependencies

New dependencies need the owner's approval. This is the approved list.

| Crate | Used in | Why |
| --- | --- | --- |
| `serde`, `serde_json` | all | settings, state, the API, and the apps' JSON files |
| `schemars` (`derive`) | protocol | the API's JSON Schema, generated from the message types (`TEST-07`) |
| `thiserror` | all | typed errors |
| `zeroize` | core | wiping secrets from memory |
| `jiff` | all | timestamps, and local times and time zones for the list |
| `tokio` (`rt`, `net`, `time`, `sync`, `macros`, `io-util`, `signal`) | engine, daemon | the event loop, the socket or named pipe server, timers |
| `clap` (`derive`) | binary | argument parsing and help |
| `ureq` (rustls, OS trust store) | adapters | HTTPS. It blocks and is much smaller than an async client, and the calls run off the loop. |
| `notify` | adapters | file watching on all three OSes |
| `keyring` | adapters (macOS, Windows) | Credential Manager, and on macOS the desktop app's Keychain item (hotswap's own items and Claude Code's go through `/usr/bin/security`) |
| `keyring-core`, `zbus-secret-service-keyring-store` | adapters (Linux) | the Secret Service, reached directly so a connection that failed at login is tried again rather than kept for the daemon's life |
| `chacha20poly1305`, `getrandom` | adapters | vault encryption, the key, and nonces |
| `sha2` | engine, adapters | token hashes for the identity cache, and vault file names |
| `base64` | adapters | decoding JWT payloads |
| `toml` | adapters | reading Codex's `config.toml` |
| `rusqlite` (`bundled`) | adapters | the desktop app's Cookies: checking `sessionKey`, and removing claude.ai cookies. Windows has no `sqlite3` command. |
| `aes`, `cbc`, `pbkdf2`, `sha1` | adapters | the desktop app's safe storage (`DESK-04`). Small, pure Rust, and built on every OS, so it is tested everywhere. |
| `sysinfo` | adapters | listing processes and reading a process's starting environment on all three OSes |
| `windows-sys` | adapters (Windows) | named-pipe security, and detaching the daemon from its command and console. DPAPI later, for the desktop app. |
| `proptest`, `tempfile` | tests | property tests and temporary folders |
| `tiny_http` | sandbox, adapter tests | the fake servers, and local servers for the HTTP adapters' tests |
| `base64`, `aes`, `cbc`, `pbkdf2`, `sha1`, `rusqlite` | sandbox | the stand-ins write logins as the apps do, including the desktop app's sealed entries and cookies |

Considered and left out:
- `reqwest`: heavier, and the daemon doesn't need async HTTP.
- `tracing`: more than a two-level log needs.
- `anyhow`: typed errors only.
- `service-manager`: the three service files are short enough to write by hand.

## Tooling and conventions

- **Workspace lints:**
  - clippy's pedantic group warns, except `must_use_candidate`;
  - `unwrap_used` and `expect_used` are denied outside tests;
  - the library crates (`protocol`, `core`, `engine`, `adapters`) warn on `unreachable_pub`, so every
    `pub` item is part of the crate's API, and the rest is `pub(crate)` or private;
  - `unsafe_op_in_unsafe_fn` is denied;
  - a folder module's root is its `mod.rs` (`self_named_module_files`);
  - clippy runs with `-D warnings`;
  - `unsafe` appears only in OS adapters, each use with a `SAFETY:` comment.
- **Toolchain and scripts:** [CONTRIBUTING.md](../CONTRIBUTING.md) has the toolchain, the check scripts, the
  test machines, `tools/install.sh`, and signing.
- **Docs:** [CONTRIBUTING.md](../CONTRIBUTING.md) and [testing.md](testing.md) describe working on the code
  as it is. `spec.md` stays until the owner retires it. [api.md](api.md) is the reference for host
  authors, and stays: a test reads its examples (`TEST-07`).
