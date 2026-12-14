# Working in hotswap

hotswap keeps several logins for Claude Code, the Claude desktop app, and Codex, and switches between
them, by hand or on its own when an account nears or hits its usage limit. It's a Rust workspace that
builds one binary, `hotswap`, which plays three roles: the commands you run, a daemon that owns all
state, and the hook client that Claude Code and Codex run at each turn end.

Start with [README.md](README.md) for what it does, and [CONTRIBUTING.md](CONTRIBUTING.md) for setting up,
building, the check scripts, and the test machines. This file adds the rules agents follow. Then read
what you need of:

| Doc | Read it for |
| --- | --- |
| [docs/spec.md](docs/spec.md) | What hotswap does, rule by rule. Requirement IDs such as `SWITCH-06` point here. The spec is the source of truth for behavior: change it with the code. |
| [docs/architecture.md](docs/architecture.md) | How it's built: processes, crates, ports, the event loop, lints, and the approved dependencies. |
| [docs/api.md](docs/api.md) | The daemon's API, which hosts and the binary's own clients use. |
| [docs/testing.md](docs/testing.md) | The test layers, the sandbox, the contract check, and the safety rules every test follows. |

## Safety

hotswap manages real logins, so a mistake here can sign the owner out or switch the account a running
session uses.

- Never touch the owner's real logins:
  - the Keychain, Credential Manager, or Secret Service items;
  - `~/.claude/.credentials.json`, `~/.claude.json`, and `~/.claude/settings.json`;
  - anything under `$CODEX_HOME` (default `~/.codex`);
  - the Claude desktop app's files.
- Never run `hotswap` (any command, the daemon, or `install`) or `tools/install.sh` against the owner's
  real home folder unless the owner asks for that exact thing. To try something, use the sandbox's
  throwaway home or a test machine.
- Never quit, open, or restart the owner's apps, and never type into the owner's terminals.
- Never change the owner's service manager (launchd, systemd, or scheduled tasks) unless the owner asks.
- Never call the real Anthropic or OpenAI endpoints from tests or the sandbox.

## The workspace

```
protocol ◄── core ◄── engine ◄── adapters ◄── hotswap     the binary: wires the engine to the adapters
                        ▲
                        └─────── sandbox                  fakes, fake servers, scenarios (never shipped)
```

CONTRIBUTING.md's "Where things are" says what each crate holds. The rules that keep this layering:

- `crates/core` does no I/O, reads no clock, and has no async code. Every decision lives there.
- The engine owns all runtime state and is the only writer of hotswap's files.
- Adapters implement the ports. They translate and make no decisions.
- The sandbox implements the same ports with fakes. Shipped code has no test-only branches.
- Commands and the hook client stay small and synchronous. Only the daemon runs an async runtime.

## Making a change

1. Find the rule in `docs/spec.md`. A change in behavior updates the spec in the same change.
2. Put the decision in `core`, the state and sequencing in `engine`, and the I/O in an adapter.
3. Test it at the lowest layer that can see it (see "Tests" below).
4. Run the checks for every OS the change touches (see "Checks").
5. Update the docs the change affects: the spec, `docs/api.md` for API changes, the README and the
   download page (`site/`) for anything a user sees.

A few changes have a second place to update:

- **The API.** Regenerate the checked-in schema: `HOTSWAP_WRITE_SCHEMA=1 cargo test -p hotswap-protocol
  --test schema`. Update `docs/api.md`, whose examples are tested, and the example client in
  `docs/examples/node/hotswap.mjs` when a host would use the change.
- **The CLI's help.** The Commands section of the download page, `site/index.html`, lists every command
  `hotswap help` lists, with the same syntax, and nothing else; a test compares them.
- **A new request kind only hosts send.** Add it to the host-only list in `crates/hotswap/src/client.rs`,
  so `doctor` doesn't call an older daemon another version.

## Checks

Every change passes `tools/check.sh`: `cargo fmt --check`, clippy over every target with `-D warnings`, and
every test. CONTRIBUTING.md's "Checks" says what to run on each host, including on Linux (prefer the
container, and fewer test threads when the live tests run out of inotify instances).

- Anything that takes more than about ten seconds (builds, test runs, the sandbox, test machines) runs in the
  background, with its output in a file.
- One OS can't compile another's `cfg` code. When you edit code behind `cfg(target_os = ...)` or
  `cfg(windows)`, check it on that OS. If you can't, say so in your report.

## Trying things out

Try changes in the sandbox (CONTRIBUTING.md, "Getting started"): the real binary and daemon in a throwaway
home, with fake servers and stand-ins for the apps. It never touches the real machine. `sandbox help` lists
every command, and `sandbox run <file>` runs a scenario script from `crates/sandbox/scenarios/`.

## Tests

| Layer | Where | Use it for |
| --- | --- | --- |
| Core unit tests | `crates/core` | Every rule, as a pure function. Most behavior is tested here. |
| Engine and adapter tests | `crates/engine`, `crates/adapters` | State and migrations, API errors, file formats, HTTP adapters against local servers. |
| Scenario tests | `crates/sandbox/tests/scenarios/` | The real engine with fakes and a fake clock: one scenario per rule, driven through the API. |
| Binary end-to-end | `crates/hotswap/tests/` | The real binary and daemon in a throwaway machine. |
| Live sandbox | `crates/sandbox/tests/live/`, `crates/sandbox/scenarios/` | Whole flows with stand-ins for the apps. |

- Every test that runs hotswap builds its own `Env`, or a throwaway `HOME`, `HOTSWAP_HOME`, and
  `CODEX_HOME`, uses the folder password store (`file_stores`), and passes `install --no-service`.
- Test names say what they check, in plain words.
- In tests, write expected values as literals (`0o600`, `401`, `"auth.json"`): the point is to check the
  real value.

## Code

- No `unwrap` or `expect` outside tests. Errors are typed with `thiserror`, and user-facing errors carry
  their message.
- Secrets use the secret type. Never log or print them, and never put them in errors or process
  arguments.
- Comments say why, in a line or two. No change narration, no spec IDs, no ticket references, and no tool
  or assistant names.
- New dependencies need the owner's approval. The approved list is in `docs/architecture.md`.
- This is a standalone project. Don't reference other projects' code, names, or history in code, docs,
  or commit messages.

### Names, not magic values

A number or string the program depends on gets a named constant, with a doc comment that says what it is.

- **Shared names live in one place.** File, folder, environment variable, and program names that more
  than one crate uses are in `core::paths`. HTTP statuses are in `core::service::status`. Unix file modes
  are in `adapters::files::mode`. `claude`'s sign-in arguments are in `core::login`. Grep for an existing
  constant before you add one.
- **Same text, different meaning, separate constants.** hotswap's `settings.json` (`SETTINGS_FILE`) and
  Claude Code's (`CLAUDE_SETTINGS_FILE`) are different files.
- **The sandbox spells wire formats on its own.** JSON keys of the services' and apps' formats, and the
  flags `claude` and `codex` accept, are written independently in the fakes, so a typo on the real side
  fails a test. Don't import them from the adapters or the engine. hotswap's own names from
  `core::paths` are fine to share.
- **Leave prose alone.** Error messages, log lines, and help text stay as written; don't build sentences
  out of constants.
- **Derive what you can.** Write `digest.len() * 2`, `size_of::<u32>()`, or `EXE.len()` instead of the
  number they come to.
- **Ranges and limits are named once.** When a message states a limit, format it from the constant, as
  `SettingsError` does.

## Git

- The repository is on GitHub (`farhadzaidi/hotswap`) as the remote `origin`, and `main` is the default
  branch. Don't add or change remotes.
- Commit, push, and open pull requests only when the owner asks. Work on a branch, not on `main`.
- One commit per logical change, with a message that says what changed and why. Never force-push or
  rewrite history that has been pushed.

## Before you finish a change

- The checks pass for every OS the change touches, or your report says which weren't run.
- The spec, the API docs, the README, and the download page match the change.
- Nothing ran against the owner's real logins, apps, or service manager, unless the owner asked for it.
