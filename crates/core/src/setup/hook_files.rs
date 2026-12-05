//! hotswap's entries in the apps' hook files. Claude Code's `settings.json` and Codex's `hooks.json` share
//! one shape:
//!
//! ```json
//! {"hooks": {"Stop": [{"matcher": "…", "hooks": [{"type": "command", "command": "…"}]}]}}
//! ```
//!
//! hotswap knows its own entries by their command, so every other hook stays, even one in the same group.
//! Nothing here reads or writes a file: the edits work on the file's parsed JSON.
//!
//! On Windows, Claude Code runs a hook's command in Git Bash when it is installed and in PowerShell
//! otherwise, so no one quoting suits both. Its hooks there name the program with its arguments in
//! `args`, which Claude Code runs without a shell. Codex runs a command in PowerShell there.

use serde_json::{Map, Value};
use thiserror::Error;

use crate::model::App;
use crate::session::hook::HookEvent;

/// How long a Claude Code hook may wait for its answer: as long as the longest wait for an account.
const CLAUDE_CODE_TIMEOUT_SECS: u64 = 6 * 60 * 60;

/// The program name in hotswap's hook commands, on every OS.
const PROGRAM_NAMES: [&str; 2] = ["hotswap", "hotswap.exe"];

/// hotswap's command that the hooks run.
const HOOK_COMMAND: &str = "hook";

/// The key of the file's events, and of each group's list of hooks.
const HOOKS_KEY: &str = "hooks";
/// The key of a group's filter, which narrows the event it runs for.
const MATCHER_KEY: &str = "matcher";
/// A hook's keys: its type, its command, the arguments it runs without a shell, whether it may wake the
/// session, and how long it may run.
const TYPE_KEY: &str = "type";
const COMMAND_KEY: &str = "command";
const ARGS_KEY: &str = "args";
const ASYNC_REWAKE_KEY: &str = "asyncRewake";
const TIMEOUT_KEY: &str = "timeout";

/// The type of a hook that runs a command, the only type hotswap writes.
const COMMAND_TYPE: &str = "command";

/// The events hotswap's hooks run for.
const STOP_EVENT: &str = "Stop";
const STOP_FAILURE_EVENT: &str = "StopFailure";

/// The matcher that narrows a stop failure to a usage limit.
const RATE_LIMIT_MATCHER: &str = "rate_limit";

/// The OS whose apps run the hooks, which decides how a hook names hotswap's program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// macOS and Linux: each app runs a hook's command in a POSIX shell.
    Unix,
    Windows,
}

impl Platform {
    /// The OS this build is for.
    pub const CURRENT: Self = if cfg!(windows) { Self::Windows } else { Self::Unix };
}

/// hotswap's installed binary, as the hooks run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program<'a> {
    path: &'a str,
    platform: Platform,
}

impl<'a> Program<'a> {
    pub const fn new(path: &'a str, platform: Platform) -> Self {
        Self { path, platform }
    }
}

/// How a hook runs hotswap: a shell command, or with `args`, a program run without a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Invocation {
    command: String,
    args: Option<Vec<String>>,
}

/// One hook that `install` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HookSpec {
    /// The event's name in the hook file, such as `StopFailure`.
    event: &'static str,
    /// The event hotswap's hook command reports.
    kind: HookEvent,
    matcher: Option<&'static str>,
    async_rewake: bool,
    timeout_secs: Option<u64>,
}

const CLAUDE_CODE: [HookSpec; 2] = [
    HookSpec {
        event: STOP_FAILURE_EVENT,
        kind: HookEvent::StopFailure,
        matcher: Some(RATE_LIMIT_MATCHER),
        async_rewake: true,
        timeout_secs: Some(CLAUDE_CODE_TIMEOUT_SECS),
    },
    HookSpec {
        event: STOP_EVENT,
        kind: HookEvent::Stop,
        matcher: None,
        async_rewake: true,
        timeout_secs: Some(CLAUDE_CODE_TIMEOUT_SECS),
    },
];

/// Codex's hook client answers at once, so it needs neither a wake nor a long timeout.
const CODEX: [HookSpec; 1] = [HookSpec {
    event: STOP_EVENT,
    kind: HookEvent::Stop,
    matcher: None,
    async_rewake: false,
    timeout_secs: None,
}];

/// The remote config's hooks. The daemon moves sessions back on its own, so the hook client answers at
/// once, with neither a wake nor a long timeout.
const REMOTE: [HookSpec; 2] = [
    HookSpec {
        event: STOP_FAILURE_EVENT,
        kind: HookEvent::RemoteStopFailure,
        matcher: Some(RATE_LIMIT_MATCHER),
        async_rewake: false,
        timeout_secs: None,
    },
    HookSpec {
        event: STOP_EVENT,
        kind: HookEvent::RemoteStop,
        matcher: None,
        async_rewake: false,
        timeout_secs: None,
    },
];

/// The hooks `install` writes for the app. The desktop app has none.
fn specs(app: App) -> &'static [HookSpec] {
    match app {
        App::ClaudeCode => &CLAUDE_CODE,
        App::ClaudeDesktop => &[],
        App::Codex => &CODEX,
    }
}

/// How a hook runs `hook <app> <event>`: in a shell, with the program quoted for it, or on Windows, for
/// Claude Code, as the program and its arguments.
fn invocation(program: Program, app: App, spec: &HookSpec) -> Invocation {
    let shell = |command: String| Invocation { command, args: None };
    match (program.platform, app) {
        (Platform::Unix, _) => shell(format!(
            "{} {HOOK_COMMAND} {app} {}",
            shell_quote(program.path),
            spec.kind.as_arg()
        )),
        (Platform::Windows, App::Codex) => shell(format!(
            "& {} {HOOK_COMMAND} {app} {}",
            powershell_quote(program.path),
            spec.kind.as_arg()
        )),
        (Platform::Windows, App::ClaudeCode | App::ClaudeDesktop) => Invocation {
            command: program.path.to_owned(),
            args: Some(vec![
                HOOK_COMMAND.to_owned(),
                app.to_string(),
                spec.kind.as_arg().to_owned(),
            ]),
        },
    }
}

/// Whether a hook is hotswap's: its program is named `hotswap` and its first argument is `hook`, whether
/// it runs in a shell, however the program's path is quoted, or with `args`.
fn is_hotswap(hook: &Value) -> bool {
    let Some(command) = hook.get(COMMAND_KEY).and_then(Value::as_str) else {
        return false;
    };
    match hook.get(ARGS_KEY) {
        Some(args) => is_hotswap_program(command) && args.get(0).and_then(Value::as_str) == Some(HOOK_COMMAND),
        None => is_hotswap_command(command),
    }
}

/// Whether a shell command runs hotswap's hook: a POSIX command, or PowerShell's `& '<program>' hook`.
fn is_hotswap_command(command: &str) -> bool {
    let Some((program, rest)) = first_word(command) else {
        return false;
    };
    let (program, rest) = match program.as_str() {
        "&" => match first_word(rest) {
            Some(word) => word,
            None => return false,
        },
        _ => (program, rest),
    };
    is_hotswap_program(&program) && rest.split_whitespace().next() == Some(HOOK_COMMAND)
}

fn is_hotswap_program(path: &str) -> bool {
    PROGRAM_NAMES.contains(&path.rsplit(['/', '\\']).next().unwrap_or_default())
}

/// A hook file whose `hooks` don't have the shape hotswap edits. hotswap then leaves the file alone.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0} isn't laid out as hooks are")]
pub struct ShapeError(String);

/// Where an event stands in a hook file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventState {
    /// Exactly one hotswap entry, as `install` writes it.
    Current,
    Missing,
    /// hotswap's entry differs from what `install` writes, or there is more than one.
    Outdated,
}

/// What a hook file holds of hotswap's hooks for one app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCheck {
    /// Each event `install` writes, in order, and where it stands.
    pub(crate) events: Vec<(&'static str, EventState)>,
    /// Other events that hold a hotswap entry, which `install` removes.
    pub(crate) stray: Vec<String>,
}

impl HookCheck {
    pub(crate) fn is_current(&self) -> bool {
        self.stray.is_empty() && self.events.iter().all(|(_, state)| *state == EventState::Current)
    }

    pub(crate) fn missing(&self) -> Vec<&'static str> {
        self.with_state(EventState::Missing).collect()
    }

    /// Outdated events, then the stray ones.
    pub(crate) fn outdated(&self) -> Vec<String> {
        self.with_state(EventState::Outdated)
            .map(str::to_owned)
            .chain(self.stray.iter().cloned())
            .collect()
    }

    fn with_state(&self, wanted: EventState) -> impl Iterator<Item = &'static str> {
        self.events
            .iter()
            .filter(move |(_, state)| *state == wanted)
            .map(|(event, _)| *event)
    }
}

/// Where the app's hooks stand in the file's JSON, with `program` as the installed binary.
///
/// # Errors
///
/// Returns an error when the file's hooks don't have the expected shape.
pub fn check(root: &Map<String, Value>, app: App, program: Program) -> Result<HookCheck, ShapeError> {
    check_specs(root, app, specs(app), program)
}

/// Where the remote config's hooks stand in its `settings.json`, as [`check`] says for an app.
///
/// # Errors
///
/// Returns an error when the file's hooks don't have the expected shape.
pub fn check_remote(root: &Map<String, Value>, program: Program) -> Result<HookCheck, ShapeError> {
    check_specs(root, App::ClaudeCode, &REMOTE, program)
}

fn check_specs(
    root: &Map<String, Value>,
    app: App,
    specs: &'static [HookSpec],
    program: Program,
) -> Result<HookCheck, ShapeError> {
    let empty = Map::new();
    let hooks = hooks(root)?.unwrap_or(&empty);
    let mut events = Vec::new();
    for spec in specs {
        events.push((spec.event, event_state(hooks, spec, &invocation(program, app, spec))?));
    }
    let mut stray = Vec::new();
    for (event, groups) in hooks {
        if !specs.iter().any(|spec| spec.event == event) && !entries(groups, event)?.is_empty() {
            stray.push(event.clone());
        }
    }
    Ok(HookCheck { events, stray })
}

/// Writes the app's hooks into the file's JSON. Each event already current stays as it is; any other
/// hotswap entry is removed and a new group added. Returns whether anything changed.
///
/// # Errors
///
/// Returns an error, and changes nothing, when the file's hooks don't have the expected shape.
pub fn install(root: &mut Map<String, Value>, app: App, program: Program) -> Result<bool, ShapeError> {
    install_specs(root, app, specs(app), program)
}

/// Writes the remote config's hooks into its `settings.json`, as [`install`] does for an app.
///
/// # Errors
///
/// Returns an error, and changes nothing, when the file's hooks don't have the expected shape.
pub fn install_remote(root: &mut Map<String, Value>, program: Program) -> Result<bool, ShapeError> {
    install_specs(root, App::ClaudeCode, &REMOTE, program)
}

fn install_specs(
    root: &mut Map<String, Value>,
    app: App,
    specs: &'static [HookSpec],
    program: Program,
) -> Result<bool, ShapeError> {
    let check = check_specs(root, app, specs, program)?;
    if check.is_current() {
        return Ok(false);
    }
    let hooks = root
        .entry(HOOKS_KEY)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| ShapeError(String::from(HOOKS_KEY)))?;
    let replaced: Vec<&str> = check
        .events
        .iter()
        .filter(|(_, state)| *state != EventState::Current)
        .map(|(event, _)| *event)
        .collect();
    strip(hooks, |event| {
        check.stray.iter().any(|stray| stray == event) || replaced.contains(&event)
    });
    for spec in specs.iter().filter(|spec| replaced.contains(&spec.event)) {
        let groups = hooks.entry(spec.event).or_insert_with(|| Value::Array(Vec::new()));
        if let Some(groups) = groups.as_array_mut() {
            groups.push(group(spec, invocation(program, app, spec)));
        }
    }
    Ok(true)
}

/// Removes every hotswap entry from the file's JSON. Groups, events, and the `hooks` key left empty by
/// that go too; everything else stays. Returns whether anything changed.
///
/// # Errors
///
/// Returns an error, and changes nothing, when the file's hooks don't have the expected shape.
pub fn remove(root: &mut Map<String, Value>) -> Result<bool, ShapeError> {
    let Some(hooks) = hooks(root)? else {
        return Ok(false);
    };
    for (event, groups) in hooks {
        entries(groups, event)?;
    }
    let Some(hooks) = root.get_mut(HOOKS_KEY).and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    if !strip(hooks, |_| true) {
        return Ok(false);
    }
    if hooks.is_empty() {
        root.retain(|key, _| key != HOOKS_KEY);
    }
    Ok(true)
}

/// Whether Claude Code's settings turn every hook off.
pub fn all_disabled(root: &Map<String, Value>) -> bool {
    root.get("disableAllHooks").and_then(Value::as_bool) == Some(true)
}

/// Whether Codex has approved the `Stop` hook in `hooks_file`, from the keys of `[hooks.state]` in its
/// `config.toml`. A key names the hook file, then the event, then the hook's place.
pub fn codex_approved<'a>(approvals: impl IntoIterator<Item = &'a str>, hooks_file: &str) -> bool {
    approvals.into_iter().any(|key| {
        key.strip_prefix(hooks_file)
            .and_then(|rest| rest.strip_prefix(':'))
            .and_then(|rest| rest.split(':').next())
            .is_some_and(|event| event.eq_ignore_ascii_case(STOP_EVENT))
    })
}

/// The `hooks` object, or `None` when the file has none.
fn hooks(root: &Map<String, Value>) -> Result<Option<&Map<String, Value>>, ShapeError> {
    root.get(HOOKS_KEY)
        .map(|hooks| hooks.as_object().ok_or_else(|| ShapeError(String::from(HOOKS_KEY))))
        .transpose()
}

/// One hotswap entry: its group, and the hook itself.
type Entry<'a> = (&'a Map<String, Value>, &'a Value);

/// hotswap's entries in one event, checking the event's shape on the way.
fn entries<'a>(groups: &'a Value, event: &str) -> Result<Vec<Entry<'a>>, ShapeError> {
    let shape = |at: String| ShapeError(format!("hooks.{event}{at}"));
    let groups = groups.as_array().ok_or_else(|| shape(String::new()))?;
    let mut found = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        let group = group.as_object().ok_or_else(|| shape(format!("[{g}]")))?;
        let Some(list) = group.get(HOOKS_KEY) else {
            continue;
        };
        let list = list.as_array().ok_or_else(|| shape(format!("[{g}].hooks")))?;
        for (h, hook) in list.iter().enumerate() {
            hook.as_object().ok_or_else(|| shape(format!("[{g}].hooks[{h}]")))?;
            if is_hotswap(hook) {
                found.push((group, hook));
            }
        }
    }
    Ok(found)
}

fn event_state(hooks: &Map<String, Value>, spec: &HookSpec, wanted: &Invocation) -> Result<EventState, ShapeError> {
    let Some(groups) = hooks.get(spec.event) else {
        return Ok(EventState::Missing);
    };
    Ok(match entries(groups, spec.event)?.as_slice() {
        [] => EventState::Missing,
        [(group, hook)] if is_current(group, hook, spec, wanted) => EventState::Current,
        _ => EventState::Outdated,
    })
}

fn is_current(group: &Map<String, Value>, hook: &Value, spec: &HookSpec, wanted: &Invocation) -> bool {
    let matcher = group.get(MATCHER_KEY).and_then(Value::as_str).filter(|m| !m.is_empty());
    hook[TYPE_KEY] == COMMAND_TYPE
        && hook[COMMAND_KEY] == wanted.command.as_str()
        && hook.get(ARGS_KEY) == wanted.args.as_deref().map(Value::from).as_ref()
        && matcher == spec.matcher
        && hook.get(ASYNC_REWAKE_KEY).and_then(Value::as_bool).unwrap_or(false) == spec.async_rewake
        && hook.get(TIMEOUT_KEY).and_then(Value::as_u64) == spec.timeout_secs
}

/// Removes hotswap's entries from the events `chosen` picks, dropping the groups and events that leaves
/// empty. Returns whether anything was removed. The shape has been checked already.
fn strip(hooks: &mut Map<String, Value>, chosen: impl Fn(&str) -> bool) -> bool {
    let mut removed_any = false;
    hooks.retain(|event, groups| {
        let Some(groups) = groups.as_array_mut().filter(|_| chosen(event)) else {
            return true;
        };
        let mut removed = false;
        groups.retain_mut(|group| {
            let Some(list) = group.get_mut(HOOKS_KEY).and_then(Value::as_array_mut) else {
                return true;
            };
            let before = list.len();
            list.retain(|hook| !is_hotswap(hook));
            if list.len() == before {
                return true;
            }
            removed = true;
            !list.is_empty()
        });
        removed_any |= removed;
        !(removed && groups.is_empty())
    });
    removed_any
}

fn group(spec: &HookSpec, invocation: Invocation) -> Value {
    let mut hook = Map::new();
    hook.insert(TYPE_KEY.into(), COMMAND_TYPE.into());
    hook.insert(COMMAND_KEY.into(), invocation.command.into());
    if let Some(args) = invocation.args {
        hook.insert(ARGS_KEY.into(), args.into());
    }
    if spec.async_rewake {
        hook.insert(ASYNC_REWAKE_KEY.into(), true.into());
    }
    if let Some(timeout) = spec.timeout_secs {
        hook.insert(TIMEOUT_KEY.into(), timeout.into());
    }
    let mut group = Map::new();
    if let Some(matcher) = spec.matcher {
        group.insert(MATCHER_KEY.into(), matcher.into());
    }
    group.insert(HOOKS_KEY.into(), Value::Array(vec![Value::Object(hook)]));
    Value::Object(group)
}

/// The word as a POSIX shell reads it: bare when it holds only characters a shell leaves alone, else in
/// single quotes.
fn shell_quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The word as a PowerShell string literal: in single quotes, each of which, in any of the forms
/// PowerShell reads as one, is doubled.
fn powershell_quote(word: &str) -> String {
    let mut quoted = String::from("'");
    for c in word.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// The command's first word with the shell's quoting undone, and the rest of the command. `None` when
/// the command is empty or a quote is left open.
fn first_word(command: &str) -> Option<(String, &str)> {
    let command = command.trim_start();
    let mut word = String::new();
    let mut chars = command.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            c if c.is_whitespace() => return Some((word, &command[at..])),
            '\'' => loop {
                match chars.next()?.1 {
                    '\'' => break,
                    c => word.push(c),
                }
            },
            '"' => loop {
                match chars.next()?.1 {
                    '"' => break,
                    '\\' => {
                        let c = chars.next()?.1;
                        // Inside double quotes a backslash escapes only these; before anything else it stays.
                        if !matches!(c, '"' | '\\' | '$' | '`') {
                            word.push('\\');
                        }
                        word.push(c);
                    }
                    c => word.push(c),
                }
            },
            '\\' => word.push(chars.next()?.1),
            c => word.push(c),
        }
    }
    (!word.is_empty()).then_some((word, ""))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const PROGRAM: Program = Program::new("/Users/u/.local/bin/hotswap", Platform::Unix);

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            other => panic!("not an object: {other}"),
        }
    }

    fn claude_hooks() -> Value {
        json!({
            "StopFailure": [{"matcher": "rate_limit", "hooks": [{
                "type": "command",
                "command": "/Users/u/.local/bin/hotswap hook claude-code stop-failure",
                "asyncRewake": true,
                "timeout": 21600,
            }]}],
            "Stop": [{"hooks": [{
                "type": "command",
                "command": "/Users/u/.local/bin/hotswap hook claude-code stop",
                "asyncRewake": true,
                "timeout": 21600,
            }]}],
        })
    }

    fn other_hook(command: &str) -> Value {
        json!({"type": "command", "command": command})
    }

    #[test]
    fn install_writes_both_claude_code_hooks_into_an_empty_file() {
        let mut root = Map::new();
        assert!(install(&mut root, App::ClaudeCode, PROGRAM).unwrap());
        assert_eq!(Value::Object(root), json!({"hooks": claude_hooks()}));
    }

    #[test]
    fn install_writes_one_plain_stop_hook_for_codex() {
        let mut root = Map::new();
        install(&mut root, App::Codex, PROGRAM).unwrap();
        assert_eq!(
            Value::Object(root),
            json!({"hooks": {"Stop": [{"hooks": [{
                "type": "command",
                "command": "/Users/u/.local/bin/hotswap hook codex stop",
            }]}]}})
        );
    }

    #[test]
    fn install_keeps_other_settings_and_other_hooks() {
        let mut root = object(json!({
            "model": "opus",
            "hooks": {
                "Stop": [{"hooks": [other_hook("say done")]}],
                "PreToolUse": [{"matcher": "Bash", "hooks": [other_hook("lint")]}],
            },
        }));
        install(&mut root, App::ClaudeCode, PROGRAM).unwrap();
        assert_eq!(root["model"], "opus");
        assert_eq!(
            root["hooks"]["PreToolUse"],
            json!([{"matcher": "Bash", "hooks": [other_hook("lint")]}])
        );
        assert_eq!(root["hooks"]["Stop"][0], json!({"hooks": [other_hook("say done")]}));
        assert_eq!(root["hooks"]["Stop"][1], claude_hooks()["Stop"][0]);
        assert!(check(&root, App::ClaudeCode, PROGRAM).unwrap().is_current());
    }

    #[test]
    fn installing_again_changes_nothing() {
        let mut root = Map::new();
        install(&mut root, App::ClaudeCode, PROGRAM).unwrap();
        let once = root.clone();
        assert!(!install(&mut root, App::ClaudeCode, PROGRAM).unwrap());
        assert_eq!(root, once);
    }

    #[test]
    fn install_replaces_an_older_entry_and_splits_it_from_other_commands_in_its_group() {
        let mut root = object(json!({"hooks": {"Stop": [{"hooks": [
            other_hook("say done"),
            {"type": "command", "command": "'/old place/hotswap' hook claude-code stop", "timeout": 60},
        ]}]}}));
        install(&mut root, App::ClaudeCode, PROGRAM).unwrap();
        assert_eq!(
            root["hooks"]["Stop"],
            json!([{"hooks": [other_hook("say done")]}, claude_hooks()["Stop"][0]])
        );
    }

    #[test]
    fn install_leaves_a_current_event_in_place_and_fixes_the_other() {
        let mut root = object(json!({"hooks": {
            "Stop": [claude_hooks()["Stop"][0].clone(), {"hooks": [other_hook("later")]}],
        }}));
        install(&mut root, App::ClaudeCode, PROGRAM).unwrap();
        assert_eq!(root["hooks"]["Stop"][0], claude_hooks()["Stop"][0]);
        assert_eq!(root["hooks"]["Stop"][1], json!({"hooks": [other_hook("later")]}));
        assert_eq!(root["hooks"]["StopFailure"], claude_hooks()["StopFailure"]);
    }

    #[test]
    fn install_removes_hotswap_entries_from_events_it_does_not_use() {
        let mut root = object(json!({"hooks": {
            "Notification": [{"hooks": [other_hook("hotswap hook claude-code notify")]}],
        }}));
        install(&mut root, App::ClaudeCode, PROGRAM).unwrap();
        assert!(root["hooks"].get("Notification").is_none());
    }

    #[test]
    fn a_file_whose_hooks_have_another_shape_is_refused_and_left_alone() {
        for hooks in [
            json!([]),
            json!({"Stop": {}}),
            json!({"Stop": [1]}),
            json!({"Stop": [{"hooks": "x"}]}),
        ] {
            let mut root = object(json!({ "hooks": hooks }));
            let before = root.clone();
            assert!(install(&mut root, App::ClaudeCode, PROGRAM).is_err(), "{hooks}");
            assert!(remove(&mut root).is_err(), "{hooks}");
            assert_eq!(root, before);
        }
        let error = install(
            &mut object(json!({"hooks": {"Stop": [{"hooks": [2]}]}})),
            App::Codex,
            PROGRAM,
        );
        assert_eq!(
            error.unwrap_err().to_string(),
            "hooks.Stop[0].hooks[0] isn't laid out as hooks are"
        );
    }

    #[test]
    fn remove_takes_only_hotswap_entries_and_drops_what_it_empties() {
        let mut root = object(json!({
            "model": "opus",
            "hooks": {
                "Stop": [
                    {"hooks": [other_hook("say done"), other_hook("\"/a b/hotswap\" hook claude-code stop")]},
                    {"hooks": [other_hook("hotswap hook claude-code stop")]},
                ],
                "StopFailure": claude_hooks()["StopFailure"].clone(),
                "PreToolUse": [{"hooks": []}],
            },
        }));
        assert!(remove(&mut root).unwrap());
        assert_eq!(
            Value::Object(root),
            json!({
                "model": "opus",
                "hooks": {
                    "Stop": [{"hooks": [other_hook("say done")]}],
                    "PreToolUse": [{"hooks": []}],
                },
            })
        );
    }

    #[test]
    fn remove_drops_the_hooks_key_once_nothing_is_left() {
        let mut root = object(json!({"model": "opus", "hooks": claude_hooks()}));
        assert!(remove(&mut root).unwrap());
        assert_eq!(Value::Object(root.clone()), json!({"model": "opus"}));
        assert!(!remove(&mut root).unwrap());
    }

    #[test]
    fn hotswap_commands_are_known_however_the_path_is_quoted() {
        for command in [
            "/Users/u/.local/bin/hotswap hook claude-code stop",
            "'/Users/u/my bin/hotswap' hook claude-code stop",
            "\"/Users/u/my bin/hotswap\" hook codex stop",
            "/Users/u/my\\ bin/hotswap hook codex stop",
            "'/Users/o'\\''brien/hotswap' hook claude-code stop-failure",
            "hotswap hook claude-code stop",
            "C:/Users/u/hotswap.exe hook codex stop",
        ] {
            assert!(is_hotswap_command(command), "{command}");
        }
        for command in [
            "",
            "say done",
            "/usr/bin/hotswapper hook claude-code stop",
            "/bin/hotswap list",
            "echo /bin/hotswap hook",
            "'/bin/hotswap hook claude-code stop",
        ] {
            assert!(!is_hotswap_command(command), "{command}");
        }
    }

    #[test]
    fn the_program_is_quoted_only_when_a_shell_needs_it() {
        assert_eq!(
            shell_quote("/Users/u/.local/bin/hotswap"),
            "/Users/u/.local/bin/hotswap"
        );
        assert_eq!(shell_quote("/Users/my name/hotswap"), "'/Users/my name/hotswap'");
        assert_eq!(shell_quote("/Users/o'brien/hotswap"), r"'/Users/o'\''brien/hotswap'");
        assert_eq!(shell_quote("/a/$HOME/hotswap"), "'/a/$HOME/hotswap'");
        let spec = &specs(App::Codex)[0];
        let quoted = invocation(Program::new("/Users/o'brien/hotswap", Platform::Unix), App::Codex, spec).command;
        assert!(is_hotswap_command(&quoted));
        assert_eq!(first_word(&quoted).unwrap().0, "/Users/o'brien/hotswap");
    }

    const WINDOWS: Program = Program::new(
        r"C:\Users\Jo O'Neil\AppData\Local\Programs\hotswap\hotswap.exe",
        Platform::Windows,
    );

    #[test]
    fn on_windows_claude_code_runs_the_program_with_its_arguments_and_no_shell() {
        let mut root = Map::new();
        install(&mut root, App::ClaudeCode, WINDOWS).unwrap();
        assert_eq!(
            root["hooks"]["Stop"],
            json!([{"hooks": [{
                "type": "command",
                "command": r"C:\Users\Jo O'Neil\AppData\Local\Programs\hotswap\hotswap.exe",
                "args": ["hook", "claude-code", "stop"],
                "asyncRewake": true,
                "timeout": 21600,
            }]}])
        );
        assert!(check(&root, App::ClaudeCode, WINDOWS).unwrap().is_current());
        assert_eq!(
            check(&root, App::ClaudeCode, PROGRAM).unwrap().outdated(),
            ["StopFailure", "Stop"]
        );

        root["hooks"]["Stop"][0]["hooks"][0]["args"] = json!(["hook", "claude-code", "stop-failure"]);
        assert_eq!(check(&root, App::ClaudeCode, WINDOWS).unwrap().outdated(), ["Stop"]);
        assert!(remove(&mut root).unwrap());
        assert_eq!(Value::Object(root), json!({}));
    }

    #[test]
    fn on_windows_codex_runs_the_program_in_powershell() {
        let mut root = Map::new();
        install(&mut root, App::Codex, WINDOWS).unwrap();
        let command = r"& 'C:\Users\Jo O''Neil\AppData\Local\Programs\hotswap\hotswap.exe' hook codex stop";
        assert_eq!(
            root["hooks"]["Stop"],
            json!([{"hooks": [{"type": "command", "command": command}]}])
        );
        assert!(check(&root, App::Codex, WINDOWS).unwrap().is_current());
        assert!(remove(&mut root).unwrap());
    }

    #[test]
    fn powershell_quoting_doubles_every_kind_of_single_quote() {
        assert_eq!(powershell_quote(r"C:\a b\x.exe"), r"'C:\a b\x.exe'");
        assert_eq!(powershell_quote("it's"), "'it''s'");
        assert_eq!(powershell_quote("O\u{2019}Neil $x `y"), "'O\u{2019}\u{2019}Neil $x `y'");
    }

    #[test]
    fn hotswap_hooks_are_known_in_their_windows_forms_too() {
        for hook in [
            json!({"command": r"C:\x\hotswap.exe", "args": ["hook", "codex", "stop"]}),
            json!({"command": "& 'C:\\a b\\hotswap.exe' hook codex stop"}),
            json!({"command": "& 'C:\\o''brien\\hotswap.exe' hook claude-code stop"}),
        ] {
            assert!(is_hotswap(&hook), "{hook}");
        }
        for hook in [
            json!({"command": r"C:\x\hotswap.exe", "args": ["list"]}),
            json!({"command": r"C:\x\other.exe", "args": ["hook"]}),
            json!({"command": "&"}),
            json!({"command": "& 'C:\\x\\hotswap.exe' list"}),
            json!({"args": ["hook"]}),
        ] {
            assert!(!is_hotswap(&hook), "{hook}");
        }
    }

    #[test]
    fn check_names_missing_and_outdated_events() {
        let root = object(json!({"hooks": {"Stop": [{"hooks": [{
            "type": "command",
            "command": "/Users/u/.local/bin/hotswap hook claude-code stop",
            "asyncRewake": true,
            "timeout": 600,
        }]}]}}));
        let check = check(&root, App::ClaudeCode, PROGRAM).unwrap();
        assert!(!check.is_current());
        assert_eq!(check.missing(), ["StopFailure"]);
        assert_eq!(check.outdated(), ["Stop"]);
    }

    #[test]
    fn a_hook_is_current_only_with_the_same_command_matcher_wake_and_timeout() {
        let current = object(json!({"hooks": claude_hooks()}));
        assert!(check(&current, App::ClaudeCode, PROGRAM).unwrap().is_current());
        let changes = [
            ("/StopFailure/0/matcher", json!("*")),
            ("/StopFailure/0/hooks/0/asyncRewake", json!(false)),
            ("/StopFailure/0/hooks/0/timeout", json!(60)),
            (
                "/StopFailure/0/hooks/0/command",
                json!("/elsewhere/hotswap hook claude-code stop-failure"),
            ),
        ];
        for (pointer, value) in changes {
            let mut hooks = claude_hooks();
            *hooks.pointer_mut(pointer).unwrap() = value;
            let check = check(&object(json!({ "hooks": hooks })), App::ClaudeCode, PROGRAM).unwrap();
            assert_eq!(check.outdated(), ["StopFailure"], "{pointer}");
        }
    }

    #[test]
    fn two_hotswap_entries_for_one_event_are_outdated() {
        let mut hooks = claude_hooks();
        let second = hooks["Stop"][0].clone();
        hooks["Stop"].as_array_mut().unwrap().push(second);
        let check = check(&object(json!({ "hooks": hooks })), App::ClaudeCode, PROGRAM).unwrap();
        assert_eq!(check.outdated(), ["Stop"]);
    }

    #[test]
    fn disable_all_hooks_is_read_from_the_top_level() {
        assert!(all_disabled(&object(json!({"disableAllHooks": true}))));
        assert!(!all_disabled(&object(json!({"disableAllHooks": false}))));
        assert!(!all_disabled(&Map::new()));
    }

    #[test]
    fn codex_approval_is_a_hooks_state_key_for_the_file_and_the_stop_event() {
        let file = "/Users/u/.codex/hooks.json";
        assert!(codex_approved(["/Users/u/.codex/hooks.json:stop:0:0"], file));
        assert!(!codex_approved(["/Users/u/.codex/hooks.json:pre_tool_use:0:0"], file));
        assert!(!codex_approved(["/elsewhere/hooks.json:stop:0:0"], file));
        assert!(!codex_approved(["/Users/u/.codex/hooks.json.bak:stop:0:0"], file));
        assert!(!codex_approved([], file));
    }
}
