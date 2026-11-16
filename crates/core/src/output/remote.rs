//! What the remote commands print: `hotswap remote`'s status, setup's checklist, one `✓` or `✗` line per
//! session a move touched, and the report of a refused or failed remote request. Every line comes from the
//! shared checklist and its style.

use hotswap_protocol::error::{ApiError, ErrorCode, ErrorDetails, FolderProblem};
use hotswap_protocol::remote::{
    AccountChoice, FolderRemoval, MovedSession, OrchestratorChange, OrchestratorSetUp, OrchestratorState,
    RemoteAccount, RemoteSettingsView, RemoteState, RemoteStatus, Removed, RunningSession,
};

use crate::output::checklist::{self, Mark, Report, Step};
use crate::output::style::{Cell, Color, Style};
use crate::output::{Printout, reserve_mark};
use crate::remote::attach::Shell;
use crate::remote::moves::{display_name, label, short_id};
use crate::remote::setup::PermissionMode;

/// Where a detail line under a marked line starts.
const DETAIL: &str = "    ";

/// Whether the command's shell loaded the shell hook, and which shell it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellHook {
    pub loaded: bool,
    pub shell: Option<Shell>,
}

impl ShellHook {
    /// From the variable the shell hook sets to its shell's name, and the `SHELL` path, which names the
    /// shell to add the hook to when none is loaded.
    pub fn new(hook_variable: Option<&str>, shell_path: Option<&str>) -> Self {
        let hooked = hook_variable.filter(|name| !name.is_empty());
        Self {
            loaded: hooked.is_some(),
            shell: hooked
                .and_then(Shell::parse)
                .or_else(|| shell_path.and_then(Shell::from_path)),
        }
    }
}

/// `<email> (<name> · reserve)`, with the name only for a saved account.
pub(crate) fn account_label(account: &RemoteAccount) -> String {
    match &account.saved {
        None => account.email.clone(),
        Some(saved) => {
            let reserve = if account.reserve { reserve_mark(true) } else { "" };
            format!("{} ({}{reserve})", account.email, saved.name)
        }
    }
}

/// The warning for a saved remote account that isn't a reserve account, which switches still pick.
pub(crate) fn not_reserve(account: &RemoteAccount) -> Option<String> {
    let saved = account.saved.as_ref().filter(|_| !account.reserve)?;
    Some(format!(
        "hotswap switches Claude Code to {name} like any account; make it a reserve account with hotswap \
         claude-code reserve {name}",
        name = saved.name
    ))
}

/// What to add for the shell hook, as `doctor` and the remote commands say it.
pub(crate) fn hook_hint(shell: Option<Shell>) -> String {
    let add = match shell {
        Some(shell) => {
            let (line, file) = shell.startup_line();
            format!("add {line} to {file}")
        }
        None => String::from("add what hotswap init zsh|bash|fish|pwsh prints to your shell's startup file"),
    };
    format!("the shell hook isn't loaded, so a moved session doesn't come back in its terminal by itself; {add}")
}

/// The command a person runs to show a background session.
fn attach_line(session_id: &str) -> String {
    format!("hotswap remote attach {}", short_id(session_id))
}

fn dim(text: &str, style: Style) -> String {
    format!("{DETAIL}{}", style.paint(text, Color::Dim))
}

/// `hotswap remote`: whether remote runs, the orchestrator and each remote session, and the local ones.
pub fn status(status: &RemoteStatus, hook: ShellHook, style: Style) -> Vec<String> {
    let (Some(settings), Some(account), false) =
        (&status.settings, &status.account, status.state == RemoteState::NotSetUp)
    else {
        return Report {
            headline: String::from("Remote isn't set up"),
            next: set_up_steps(),
            ..Report::default()
        }
        .marked(Mark::Warn, style);
    };
    let mut lines = vec![heading(
        "REMOTE",
        &format!("reachable from the Claude app · {}", account_label(account)),
        style,
    )];
    lines.push(String::new());
    lines.extend(rows_with_details(remote_rows(status, settings, style)));
    if status.remote.is_empty() {
        lines.push(format!(
            "  {}",
            style.paint(
                "No remote sessions · hotswap remote <session> or hotswap remote new <folder> adds one",
                Color::Dim
            )
        ));
    }
    if !status.local.is_empty() {
        lines.push(String::new());
        lines.push(heading(
            "LOCAL",
            "not reachable from the Claude app · hotswap remote <session> makes one remote",
            style,
        ));
        lines.push(String::new());
        let rows: Vec<(Vec<Cell>, Vec<String>)> = status
            .local
            .iter()
            .map(|session| {
                let background = session.attach.is_some();
                (
                    vec![
                        style.cell().plain("○"),
                        style.cell().plain(session_name(session)),
                        style.cell().paint(short_id(&session.session_id), Color::Dim),
                        style
                            .cell()
                            .paint(if background { "background" } else { "" }, Color::Dim),
                    ],
                    if background {
                        vec![dim(&attach_line(&session.session_id), style)]
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        lines.extend(rows_with_details(rows));
    }
    if !hook.loaded {
        lines.push(String::new());
        lines.push(format!("  {}", style.paint(&hook_hint(hook.shell), Color::Dim)));
    }
    lines
}

/// The orchestrator's row and each remote session's, with their links and attach commands under them.
fn remote_rows(status: &RemoteStatus, settings: &RemoteSettingsView, style: Style) -> Vec<(Vec<Cell>, Vec<String>)> {
    let mut rows: Vec<(Vec<Cell>, Vec<String>)> = Vec::new();
    let orchestrator = &status.orchestrator;
    let (dot, state, color) = match orchestrator.state {
        OrchestratorState::Connected => ("●", "connected", Color::Green),
        OrchestratorState::Connecting => ("○", "connecting", Color::Yellow),
        OrchestratorState::Stopped => ("○", "set up, stopped", Color::Yellow),
        OrchestratorState::Other => ("○", "in an unknown state", Color::Yellow),
    };
    let rest = if orchestrator.state == OrchestratorState::Stopped {
        style
            .cell()
            .paint("hotswap remote <session> starts it again", Color::Dim)
    } else {
        style.cell().plain(&format!("{} · {}", settings.folder, settings.mode))
    };
    rows.push((
        vec![
            style.cell().paint(dot, color),
            style.cell().plain(&settings.title),
            style.cell().paint(state, color),
            rest,
        ],
        orchestrator.link.iter().map(|link| dim(link, style)).collect(),
    ));
    for session in &status.remote {
        let (dot, state, color) = if session.connected {
            ("●", "connected", Color::Green)
        } else {
            ("○", "connecting", Color::Yellow)
        };
        let mut details: Vec<String> = session.link.iter().map(|link| dim(link, style)).collect();
        details.push(dim(&attach_line(&session.session_id), style));
        rows.push((
            vec![
                style.cell().paint(dot, color),
                style.cell().plain(session_name(session)),
                style.cell().paint(state, color),
                style.cell().paint(short_id(&session.session_id), Color::Dim),
            ],
            details,
        ));
    }
    rows
}

fn heading(title: &str, note: &str, style: Style) -> String {
    format!("{title}   {}", style.paint(note, Color::Dim))
}

fn session_name(session: &RunningSession) -> &str {
    display_name(&session.session_id, session.name.as_deref())
}

/// What to run while remote isn't set up.
fn set_up_steps() -> Vec<Step> {
    vec![
        Step::run("hotswap remote setup <name>"),
        Step::act("in the folder the orchestrator should work in"),
    ]
}

/// Rows lined up in columns, two spaces in, each followed by its detail lines.
fn rows_with_details(rows: Vec<(Vec<Cell>, Vec<String>)>) -> Vec<String> {
    let (cells, details): (Vec<Vec<Cell>>, Vec<Vec<String>>) = rows.into_iter().unzip();
    let mut lines = Vec::new();
    for (row, details) in checklist::columns(&cells).into_iter().zip(details) {
        lines.push(format!("  {row}"));
        lines.extend(details);
    }
    lines
}

/// The question setup asks before it signs in to an account that isn't a reserve account.
pub fn not_reserve_question(account: &AccountChoice, style: Style) -> Vec<String> {
    let name = account.name.clone().unwrap_or_default();
    let mut lines = vec![checklist::line(
        Mark::Warn,
        &format!("{name} isn't a reserve account."),
        style,
    )];
    lines.push(String::new());
    lines.extend(
        [
            "A reserve account is one hotswap keeps aside: it switches your Claude Code sessions to it only",
            "when every other account is out. Remote should use a reserve account, so the orchestrator and",
            "your remote sessions don't share usage with your normal work.",
        ]
        .map(|line| format!("{DETAIL}{line}")),
    );
    lines.push(String::new());
    lines.push(format!(
        "{DETAIL}To reserve it:  {}",
        style.paint(&format!("hotswap claude-code reserve {name}"), Color::Dim)
    ));
    lines.push(String::new());
    lines
}

/// The question itself, on the line the answer follows.
pub fn not_reserve_prompt(account: &AccountChoice) -> String {
    format!(
        "  Use {} for remote anyway? [y/N] ",
        account.name.as_deref().unwrap_or("this account")
    )
}

/// What a no to the question prints.
pub const NOTHING_CHANGED: &str = "  Nothing was changed.";

/// What setup says before the browser opens.
pub fn sign_in_prompt(account: &AccountChoice) -> String {
    match (&account.email, &account.name) {
        (Some(email), Some(name)) => format!("Sign in as {email} ({name}) in the browser window that opens."),
        (Some(email), None) => format!("Sign in as {email} in the browser window that opens."),
        (None, _) => String::from("Sign in to the remote account in the browser window that opens."),
    }
}

/// How the sign-in step ended, when it left no login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInEnd {
    /// `claude` couldn't run, and why.
    CouldNotRun(String),
    /// Ctrl-C, or `claude auth login` ended with an error: how it ended.
    Cancelled(String),
    /// It finished, but saved no login.
    NoLogin,
    /// There was no terminal to run it in.
    NoTerminal,
}

/// The report for a sign-in that didn't end signed in.
pub fn sign_in_failed(end: &SignInEnd, account: &AccountChoice, style: Style) -> Vec<String> {
    let retry = set_up_with(account.name.as_deref());
    let (headline, detail) = match end {
        SignInEnd::CouldNotRun(why) => (
            "Sign-in failed, so remote isn't set up",
            format!("claude couldn't run: {why}."),
        ),
        SignInEnd::Cancelled(how) => (
            "Sign-in cancelled, so remote isn't set up",
            format!("claude auth login {how}."),
        ),
        SignInEnd::NoLogin => (
            "The sign-in didn't complete, so remote isn't set up",
            String::from("claude auth login finished, but saved no login for remote."),
        ),
        SignInEnd::NoTerminal => (
            "Remote setup needs a terminal",
            format!(
                "It opens the browser sign-in for {}.",
                account.email.as_deref().unwrap_or("the account")
            ),
        ),
    };
    Report {
        headline: headline.to_owned(),
        rows: text_rows(&[detail], style),
        next: vec![retry],
    }
    .lines(style)
}

/// `hotswap remote setup <name>`, with `<name>` standing in for an account without one.
fn set_up_with(name: Option<&str>) -> Step {
    Step::run(format!("hotswap remote setup {}", name.unwrap_or("<name>")))
}

/// Setup's checklist: the account, a remote config that keeps entries of its own, the orchestrator, and
/// after a first setup, where to open it.
pub fn set_up(
    settings: &RemoteSettingsView,
    kept: &[String],
    account: Option<&RemoteAccount>,
    orchestrator: Option<&OrchestratorSetUp>,
    style: Style,
) -> Vec<String> {
    let mut checks: Vec<(Mark, &str, String)> = Vec::new();
    if let Some(account) = account {
        let unreserved = account.saved.is_some() && !account.reserve;
        let note = if unreserved { ", not a reserve account" } else { "" };
        checks.push((
            if unreserved { Mark::Warn } else { Mark::Pass },
            "Account",
            format!("{}{note}", account_label(account)),
        ));
    }
    if !kept.is_empty() {
        checks.push((
            Mark::Warn,
            "Remote config",
            format!("keeps its own {}, not the ones in ~/.claude", kept.join(", ")),
        ));
    }
    if let Some(orchestrator) = orchestrator {
        let state = match (orchestrator.change, orchestrator.orchestrator.state) {
            (OrchestratorChange::Started, _) => "starting",
            (OrchestratorChange::Restarted, _) => "restarted",
            (_, OrchestratorState::Connected) => "connected",
            _ => "connecting",
        };
        let new = if orchestrator.new_conversation {
            ", new conversation"
        } else {
            ""
        };
        checks.push((
            Mark::Pass,
            "Orchestrator",
            format!(
                "\"{}\" in {}, {} mode · {state}{new}",
                settings.title, settings.folder, settings.mode
            ),
        ));
    }
    let cells: Vec<Vec<Cell>> = checks
        .iter()
        .map(|(_, label, value)| vec![style.cell().plain(label), style.cell().plain(value)])
        .collect();
    let mut lines: Vec<String> = checks
        .iter()
        .zip(checklist::columns(&cells))
        .map(|((mark, ..), row)| checklist::line(*mark, &row, style))
        .collect();
    let first = orchestrator.is_some_and(|orchestrator| {
        orchestrator.change == OrchestratorChange::Started && orchestrator.new_conversation
    });
    if first {
        let email = account.map_or("the remote account", |account| account.email.as_str());
        lines.push(String::new());
        lines.extend(checklist::next_lines(
            &[Step::act(format!(
                "in the Claude app ({email}), open \"{}\" in the Code tab",
                settings.title
            ))],
            style,
        ));
        lines.push(dim(
            "Change folder, mode, or title: hotswap remote setup --folder <dir> --mode <mode> --title <title>",
            style,
        ));
    }
    lines
}

/// One `✓` or `✗` line per session, with its link and its attach command under it; whether any failed.
fn session_lines(sessions: &[MovedSession], folder: Option<&str>, style: Style) -> Printout {
    let mut lines = Vec::new();
    let mut failed = false;
    for session in sessions {
        let ok = session.outcome.succeeded();
        failed |= !ok;
        let who = match folder {
            Some(folder) => format!(
                "{} (in {folder})",
                display_name(&session.session_id, session.name.as_deref())
            ),
            None => label(&session.session_id, session.name.as_deref()),
        };
        let mark = if ok { Mark::Pass } else { Mark::Fail };
        lines.push(checklist::line(mark, &format!("{who}: {}", session.message), style));
        lines.extend(session.link.iter().map(|link| dim(link, style)));
        if session.attach.is_some() && !session.attached {
            lines.push(dim(&attach_line(&session.session_id), style));
        }
    }
    Printout { lines, failed }
}

/// Whether a result shows an attach command a person would run by hand.
fn shows_attach(sessions: &[MovedSession]) -> bool {
    sessions
        .iter()
        .any(|session| session.attach.is_some() && !session.attached)
}

fn hook_lines(sessions: &[MovedSession], hook: ShellHook, style: Style) -> Vec<String> {
    if hook.loaded || !shows_attach(sessions) {
        return Vec::new();
    }
    vec![
        String::new(),
        format!("  {}", style.paint(&hook_hint(hook.shell), Color::Dim)),
    ]
}

/// `hotswap remote <session>`: the orchestrator when it had to start, and each session; whether any failed.
pub fn made_remote(
    sessions: &[MovedSession],
    orchestrator_started: Option<&str>,
    hook: ShellHook,
    style: Style,
) -> Printout {
    let mut lines = Vec::new();
    if let Some(title) = orchestrator_started {
        lines.push(checklist::line(
            Mark::Pass,
            &format!("Started the orchestrator \"{title}\""),
            style,
        ));
    }
    if sessions.is_empty() {
        lines.push(String::from("No local sessions to make remote."));
        return Printout { lines, failed: false };
    }
    let moved = session_lines(sessions, None, style);
    lines.extend(moved.lines);
    lines.extend(hook_lines(sessions, hook, style));
    Printout {
        lines,
        failed: moved.failed,
    }
}

/// `hotswap remote new`: the new session's line, with its link and attach command.
pub fn new_session(sessions: &[MovedSession], folder: &str, hook: ShellHook, style: Style) -> Printout {
    let mut printout = session_lines(sessions, Some(folder), style);
    printout.lines.extend(hook_lines(sessions, hook, style));
    printout
}

/// `hotswap remote off`: each session, then what became of the orchestrator; whether anything failed.
pub fn made_local(
    sessions: &[MovedSession],
    orchestrator: Option<OrchestratorChange>,
    title: &str,
    hook: ShellHook,
    style: Style,
) -> Printout {
    let mut lines = Vec::new();
    let mut failed = false;
    if sessions.is_empty() {
        lines.push(String::from("No remote sessions to make local."));
    } else {
        let moved = session_lines(sessions, None, style);
        lines.extend(moved.lines);
        failed = moved.failed;
    }
    match orchestrator {
        Some(OrchestratorChange::Stopped) => lines.push(checklist::line(
            Mark::Pass,
            &format!("Stopped the orchestrator \"{title}\""),
            style,
        )),
        Some(OrchestratorChange::KeptRunning) => lines.extend(
            Report {
                headline: format!("The orchestrator \"{title}\" keeps running: this command runs inside it"),
                next: vec![
                    Step::run("hotswap remote off"),
                    Step::act("in a terminal on this machine stops it"),
                ],
                ..Report::default()
            }
            .marked(Mark::Warn, style),
        ),
        Some(OrchestratorChange::NotRunning) => lines.push(String::from("The orchestrator wasn't running.")),
        _ => {}
    }
    lines.extend(hook_lines(sessions, hook, style));
    Printout { lines, failed }
}

/// `hotswap remote remove`: each session, then each step of the removal; whether it stopped short.
pub fn removed(removed: &Removed, config: &str, style: Style) -> Printout {
    let mut lines = session_lines(&removed.sessions, None, style).lines;
    let Some(folder) = removed.folder else {
        lines.push(String::new());
        lines.push(format!(
            "  {}",
            style.paint(
                "Nothing else was removed. Make it local or close it, then run hotswap remote remove again.",
                Color::Dim
            )
        ));
        return Printout { lines, failed: true };
    };
    if removed.orchestrator_stopped {
        lines.push(checklist::line(
            Mark::Pass,
            "Stopped the orchestrator and forgot its conversation",
            style,
        ));
    }
    if let Some(account) = &removed.signed_out {
        let who = match (&account.email, &account.name) {
            (Some(email), Some(name)) => format!("{email} ({name})"),
            (Some(email), None) => email.clone(),
            (None, _) => String::from("the remote account"),
        };
        lines.push(checklist::line(
            Mark::Pass,
            &format!("Signed out of {who} and removed its login"),
            style,
        ));
    }
    lines.push(match folder {
        FolderRemoval::Kept => checklist::line(
            Mark::Warn,
            &format!("Kept {config}, which holds your own Claude Code folder"),
            style,
        ),
        _ => checklist::line(Mark::Pass, &format!("Deleted {config}"), style),
    });
    lines.push(String::new());
    lines.push(format!(
        "  {}",
        style.paint(
            "Remote is no longer set up. Set it up again with hotswap remote setup <name>.",
            Color::Dim
        )
    ));
    Printout { lines, failed: false }
}

/// `remote attach` when nothing was queued for it: the daemon's message, marked as failed.
pub fn nothing_queued(message: &str, style: Style) -> String {
    checklist::line(Mark::Fail, message, style)
}

/// A remote command that failed without a refusal, such as one that couldn't reach the daemon.
pub fn failure(message: &str, style: Style) -> Vec<String> {
    Report {
        headline: message.to_owned(),
        ..Report::default()
    }
    .lines(style)
}

/// The report for a refused or failed remote request: the daemon's message as the `✗` headline, the rows the
/// error's details hold, and what to do next.
pub fn refusal(error: &ApiError, style: Style) -> Vec<String> {
    Report {
        headline: error.message.clone(),
        rows: refusal_rows(error.details.as_ref(), style),
        next: refusal_steps(error),
    }
    .lines(style)
}

fn refusal_rows(details: Option<&ErrorDetails>, style: Style) -> Vec<Vec<Cell>> {
    match details {
        Some(ErrorDetails::NoSuchSession { running }) if running.is_empty() => {
            text_rows(&["No Claude Code sessions are running."], style)
        }
        Some(
            ErrorDetails::NoSuchSession { running: sessions } | ErrorDetails::AmbiguousSession { matches: sessions },
        ) => text_rows(sessions, style),
        Some(ErrorDetails::FolderRefused {
            why: FolderProblem::Untrusted,
            ..
        }) => text_rows(
            &["A session there would wait on Claude Code's trust prompt, where nobody sees it."],
            style,
        ),
        Some(ErrorDetails::RemoteAccountNeeded { accounts, .. }) => accounts
            .iter()
            .map(|account| {
                vec![
                    style.cell().plain(account.name.as_deref().unwrap_or("")),
                    style.cell().plain(account.email.as_deref().unwrap_or("")),
                    style.cell().plain(if account.reserve { "reserve" } else { "" }),
                ]
            })
            .collect(),
        Some(ErrorDetails::RemoteOtherAccount { signed_in, asked }) => {
            account_rows(&[("signed in", signed_in), ("asked for", asked)], style)
        }
        Some(ErrorDetails::WrongRemoteAccount { expected, got }) => {
            account_rows(&[("expected", expected), ("got", got)], style)
        }
        _ => Vec::new(),
    }
}

fn refusal_steps(error: &ApiError) -> Vec<Step> {
    match (error.code, &error.details) {
        (ErrorCode::RemoteNotSetUp, _) => set_up_steps(),
        (ErrorCode::AmbiguousSession, _) => vec![Step::act("use more of the ID")],
        (ErrorCode::OrchestratorSession, _) => vec![
            Step::run("hotswap remote off"),
            Step::act("in a terminal stops it and makes every session local"),
        ],
        (ErrorCode::InsideOrchestrator, _) => vec![
            Step::run("hotswap remote remove"),
            Step::act("in a terminal on this machine"),
        ],
        (ErrorCode::FolderRefused, Some(ErrorDetails::FolderRefused { why, .. })) => match why {
            FolderProblem::Home => vec![Step::act("run setup in a project folder, or pass --folder <dir>")],
            FolderProblem::Untrusted => vec![
                Step::act("run claude there once and trust the folder"),
                Step::act("then run the command again"),
            ],
            FolderProblem::NotGiven => vec![Step::run("hotswap remote setup --folder <dir>")],
            FolderProblem::NotAFolder | FolderProblem::Other => Vec::new(),
        },
        (ErrorCode::RemoteProjectsFolder, _) => {
            vec![Step::act("move it away, then run"), Step::run("hotswap remote setup")]
        }
        // A remote request's only setting is the orchestrator's mode.
        (ErrorCode::InvalidSetting, _) => vec![Step::act(format!(
            "pass --mode with one of {}",
            PermissionMode::ALL.map(PermissionMode::as_str).join(", ")
        ))],
        (ErrorCode::RemoteAccountNeeded, Some(ErrorDetails::RemoteAccountNeeded { accounts, .. })) => {
            account_steps(accounts)
        }
        (ErrorCode::RemoteAccountNotReserve, Some(ErrorDetails::RemoteAccountNotReserve { account })) => account
            .name
            .iter()
            .map(|name| Step::run(format!("hotswap claude-code reserve {name}")))
            .collect(),
        (ErrorCode::RemoteOtherAccount, Some(ErrorDetails::RemoteOtherAccount { asked, .. })) => {
            vec![Step::run("hotswap remote remove"), set_up_with(asked.name.as_deref())]
        }
        (ErrorCode::WrongRemoteAccount, Some(ErrorDetails::WrongRemoteAccount { expected, .. })) => vec![
            Step::act(format!(
                "switch claude.ai in your browser to {}",
                expected.email.as_deref().unwrap_or("the expected account")
            )),
            set_up_with(expected.name.as_deref()),
        ],
        (ErrorCode::RemoteSignInIncomplete, _) => vec![set_up_with(None)],
        (ErrorCode::RemoteDidNotStop, _) => vec![Step::run("hotswap remote remove")],
        _ => Vec::new(),
    }
}

/// Setup without a saved account: how to save one, or how to name one, with an example on a reserve account
/// when there is one.
fn account_steps(accounts: &[AccountChoice]) -> Vec<Step> {
    if accounts.is_empty() {
        return vec![Step::run("hotswap claude-code login")];
    }
    let example = accounts
        .iter()
        .filter(|account| account.reserve)
        .find_map(|account| account.name.as_deref());
    let mut steps = vec![set_up_with(None)];
    steps.extend(example.map(|name| set_up_with(Some(name))));
    steps
}

/// Lines as rows of one cell each.
fn text_rows(lines: &[impl AsRef<str>], style: Style) -> Vec<Vec<Cell>> {
    lines
        .iter()
        .map(|line| vec![style.cell().plain(line.as_ref())])
        .collect()
}

/// Accounts as rows: a label, the name, and the email.
fn account_rows(accounts: &[(&str, &AccountChoice)], style: Style) -> Vec<Vec<Cell>> {
    accounts
        .iter()
        .map(|(label, account)| {
            vec![
                style.cell().plain(label),
                style.cell().plain(account.name.as_deref().unwrap_or("")),
                style.cell().plain(account.email.as_deref().unwrap_or("")),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::remote::{MoveOutcome, Orchestrator};

    use super::*;
    use crate::testing::api::remote_account;

    const ID: &str = "0f3c9a21-5b7e-4c1d-9e2f-7a8b6c5d4e3f";

    fn settings() -> RemoteSettingsView {
        RemoteSettingsView {
            folder: "/src/orchestrator".into(),
            mode: "acceptEdits".into(),
            title: "Remote orchestrator".into(),
        }
    }

    fn running(id: &str, name: &str, connected: bool, background: bool) -> RunningSession {
        RunningSession {
            session_id: id.into(),
            name: Some(name.into()),
            cwd: None,
            job_id: background.then(|| short_id(id).to_owned()),
            connected,
            link: connected.then(|| "https://claude.ai/code/session_02".into()),
            attach: background.then(|| hotswap_protocol::remote::ClaudeCommand {
                program: "claude".into(),
                args: vec!["attach".into(), short_id(id).into()],
                cwd: None,
                set_env: std::collections::BTreeMap::new(),
                unset_env: vec![],
            }),
        }
    }

    fn status(state: OrchestratorState) -> RemoteStatus {
        RemoteStatus {
            settings: Some(settings()),
            config: "/data/claude-remote".into(),
            account: Some(remote_account(true)),
            state: RemoteState::Running,
            orchestrator: Orchestrator {
                state,
                link: (state == OrchestratorState::Connected).then(|| "https://claude.ai/code/session_01".into()),
                job_id: Some("aaaaaaaa".into()),
                last_restart: None,
            },
            remote: vec![running(ID, "fix login", true, true)],
            local: vec![
                running("5e6f7a8b-0000", "refactor", false, false),
                running("9a8b7c6d-0000", "tests", false, true),
            ],
        }
    }

    const HOOKED: ShellHook = ShellHook {
        loaded: true,
        shell: Some(Shell::Zsh),
    };

    #[test]
    fn the_status_lists_the_orchestrator_and_each_session_with_its_link_and_attach_command() {
        assert_eq!(
            super::status(&status(OrchestratorState::Connected), HOOKED, Style::Plain),
            [
                "REMOTE   reachable from the Claude app · phone@home.example (phone · reserve)",
                "",
                "  ●   Remote orchestrator   connected   /src/orchestrator · acceptEdits",
                "    https://claude.ai/code/session_01",
                "  ●   fix login             connected   0f3c9a21",
                "    https://claude.ai/code/session_02",
                "    hotswap remote attach 0f3c9a21",
                "",
                "LOCAL   not reachable from the Claude app · hotswap remote <session> makes one remote",
                "",
                "  ○   refactor   5e6f7a8b",
                "  ○   tests      9a8b7c6d   background",
                "    hotswap remote attach 9a8b7c6d",
            ]
        );
    }

    #[test]
    fn a_stopped_remote_says_how_to_start_it_and_a_missing_hook_how_to_add_it() {
        let mut stopped = status(OrchestratorState::Stopped);
        stopped.remote.clear();
        stopped.local.clear();
        let lines = super::status(
            &stopped,
            ShellHook {
                loaded: false,
                shell: Some(Shell::Bash),
            },
            Style::Plain,
        );
        assert_eq!(
            lines[2],
            "  ○   Remote orchestrator   set up, stopped   hotswap remote <session> starts it again"
        );
        assert_eq!(
            lines[3],
            "  No remote sessions · hotswap remote <session> or hotswap remote new <folder> adds one"
        );
        assert!(
            lines
                .last()
                .unwrap()
                .ends_with("add eval \"$(hotswap init bash)\" to ~/.bashrc")
        );
    }

    #[test]
    fn before_setup_the_status_says_how_to_set_up() {
        let mut none = status(OrchestratorState::Stopped);
        none.settings = None;
        none.state = RemoteState::NotSetUp;
        assert_eq!(
            super::status(&none, HOOKED, Style::Plain),
            [
                "  ! Remote isn't set up",
                "",
                "    Next:  hotswap remote setup <name>",
                "           in the folder the orchestrator should work in",
            ]
        );
    }

    fn moved(outcome: MoveOutcome, message: &str, attached: bool) -> MovedSession {
        MovedSession {
            session_id: ID.into(),
            name: Some("fix login".into()),
            outcome,
            message: message.into(),
            link: (outcome == MoveOutcome::Remote).then(|| "https://claude.ai/code/session_02".into()),
            attach: running(ID, "fix login", true, true).attach,
            attached,
            host_action: None,
        }
    }

    #[test]
    fn a_move_prints_one_line_per_session_with_its_link_and_attach_command() {
        let Printout { lines, failed } = made_remote(
            &[moved(MoveOutcome::Remote, "now remote", false)],
            Some("Remote orchestrator"),
            ShellHook {
                loaded: false,
                shell: Some(Shell::Zsh),
            },
            Style::Plain,
        );
        assert!(!failed);
        assert_eq!(
            lines,
            [
                "  ✓ Started the orchestrator \"Remote orchestrator\"",
                "  ✓ fix login (0f3c9a21): now remote",
                "    https://claude.ai/code/session_02",
                "    hotswap remote attach 0f3c9a21",
                "",
                "  the shell hook isn't loaded, so a moved session doesn't come back in its terminal by itself; add \
                 eval \"$(hotswap init zsh)\" to ~/.zshrc",
            ]
        );
        let Printout { lines, failed } = made_remote(
            &[moved(MoveOutcome::Skipped, "skipped: it did not stop", false)],
            None,
            HOOKED,
            Style::Plain,
        );
        assert!(failed);
        assert_eq!(lines[0], "  ✗ fix login (0f3c9a21): skipped: it did not stop");
    }

    #[test]
    fn a_session_its_terminal_claimed_shows_no_attach_command() {
        let Printout { lines, .. } = made_remote(
            &[moved(MoveOutcome::Remote, "now remote", true)],
            None,
            HOOKED,
            Style::Plain,
        );
        assert_eq!(
            lines,
            [
                "  ✓ fix login (0f3c9a21): now remote",
                "    https://claude.ai/code/session_02"
            ]
        );
    }

    #[test]
    fn making_every_session_local_says_what_became_of_the_orchestrator() {
        let Printout { lines, .. } = made_local(
            &[],
            Some(OrchestratorChange::Stopped),
            "Remote orchestrator",
            HOOKED,
            Style::Plain,
        );
        assert_eq!(
            lines,
            [
                "No remote sessions to make local.",
                "  ✓ Stopped the orchestrator \"Remote orchestrator\""
            ]
        );
        let Printout { lines, .. } = made_local(
            &[],
            Some(OrchestratorChange::KeptRunning),
            "Remote orchestrator",
            HOOKED,
            Style::Plain,
        );
        assert_eq!(
            lines[1],
            "  ! The orchestrator \"Remote orchestrator\" keeps running: this command runs inside it"
        );
    }

    fn choice(name: &str, email: &str, reserve: bool) -> AccountChoice {
        AccountChoice {
            name: Some(name.into()),
            email: Some(email.into()),
            reserve,
        }
    }

    #[test]
    fn a_missing_account_lists_the_saved_ones_with_an_example_on_a_reserve_account() {
        let error = ApiError {
            code: ErrorCode::RemoteAccountNeeded,
            message: String::from("Remote isn't set up yet. Pick the account it should use:"),
            details: Some(ErrorDetails::RemoteAccountNeeded {
                given: None,
                accounts: vec![choice("work", "w@x.com", false), choice("phone", "p@x.com", true)],
            }),
        };
        assert_eq!(
            refusal(&error, Style::Plain),
            [
                "  ✗ Remote isn't set up yet. Pick the account it should use:",
                "",
                "      work    w@x.com",
                "      phone   p@x.com   reserve",
                "",
                "    Next:  hotswap remote setup <name>",
                "           hotswap remote setup phone",
            ]
        );
    }

    #[test]
    fn the_wrong_account_shows_both_and_what_to_do() {
        let error = ApiError {
            code: ErrorCode::WrongRemoteAccount,
            message: String::from("Signed in as the wrong account, so hotswap signed it out and started nothing"),
            details: Some(ErrorDetails::WrongRemoteAccount {
                expected: Box::new(choice("phone", "p@x.com", true)),
                got: Box::new(AccountChoice {
                    name: None,
                    email: Some("me@work.com".into()),
                    reserve: false,
                }),
            }),
        };
        let lines = refusal(&error, Style::Color);
        assert_eq!(
            lines[0],
            "  \u{1b}[38;5;203m✗\u{1b}[0m \u{1b}[38;5;203mSigned in as the wrong account, so hotswap signed it out and \
             started nothing\u{1b}[0m"
        );
        assert!(lines.iter().any(|line| line.contains("expected   phone   p@x.com")));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("switch claude.ai in your browser to p@x.com"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("\u{1b}[38;5;245mhotswap remote setup phone\u{1b}[0m"))
        );
        assert!(!lines.iter().any(|line| line.contains('`')));
    }

    #[test]
    fn setup_shows_the_account_and_the_orchestrator_and_after_a_first_setup_where_to_open_it() {
        let orchestrator = OrchestratorSetUp {
            change: OrchestratorChange::Started,
            new_conversation: true,
            orchestrator: Orchestrator {
                state: OrchestratorState::Connecting,
                link: None,
                job_id: Some("aaaaaaaa".into()),
                last_restart: None,
            },
        };
        let lines = set_up(
            &settings(),
            &["skills".into()],
            Some(&remote_account(false)),
            Some(&orchestrator),
            Style::Plain,
        );
        assert_eq!(
            lines,
            [
                "  ! Account         phone@home.example (phone), not a reserve account",
                "  ! Remote config   keeps its own skills, not the ones in ~/.claude",
                "  ✓ Orchestrator    \"Remote orchestrator\" in /src/orchestrator, acceptEdits mode · starting, new \
                 conversation",
                "",
                "    Next:  in the Claude app (phone@home.example), open \"Remote orchestrator\" in the Code tab",
                "    Change folder, mode, or title: hotswap remote setup --folder <dir> --mode <mode> --title <title>",
            ]
        );
        let again = OrchestratorSetUp {
            change: OrchestratorChange::Running,
            new_conversation: false,
            ..orchestrator
        };
        assert_eq!(
            set_up(
                &settings(),
                &[],
                Some(&remote_account(true)),
                Some(&again),
                Style::Plain
            ),
            [
                "  ✓ Account        phone@home.example (phone · reserve)",
                "  ✓ Orchestrator   \"Remote orchestrator\" in /src/orchestrator, acceptEdits mode · connecting",
            ]
        );
    }

    fn refused(code: ErrorCode, message: &str, details: Option<ErrorDetails>) -> Vec<String> {
        refusal(
            &ApiError {
                code,
                message: message.into(),
                details,
            },
            Style::Plain,
        )
    }

    #[test]
    fn a_refusal_keeps_the_whole_message_as_its_headline_and_says_what_to_do_next() {
        assert_eq!(
            refused(
                ErrorCode::RemoteProjectsFolder,
                "/data/claude-remote/projects is a folder of its own, so the remote config can't share your \
                 conversations",
                None
            ),
            [
                "  ✗ /data/claude-remote/projects is a folder of its own, so the remote config can't share your \
                 conversations",
                "",
                "    Next:  move it away, then run",
                "           hotswap remote setup",
            ]
        );
        assert_eq!(
            refused(ErrorCode::InvalidSetting, "yolo isn't a permission mode", None)[2],
            "    Next:  pass --mode with one of acceptEdits, auto, bypassPermissions, default, dontAsk, plan"
        );
        assert_eq!(
            refused(
                ErrorCode::RemoteSignInIncomplete,
                "The sign-in didn't complete, so remote isn't set up",
                None
            )[2],
            "    Next:  hotswap remote setup <name>"
        );
    }

    #[test]
    fn a_refusal_this_build_has_no_steps_for_is_its_message() {
        assert_eq!(
            refused(ErrorCode::Other, "Try later. Or not.", Some(ErrorDetails::Other)),
            ["  ✗ Try later. Or not."]
        );
        assert_eq!(
            refused(
                ErrorCode::FolderRefused,
                "That folder can't be used",
                Some(ErrorDetails::FolderRefused {
                    folder: "/x".into(),
                    why: FolderProblem::Other
                })
            ),
            ["  ✗ That folder can't be used"]
        );
    }

    #[test]
    fn without_a_reserve_account_setup_gives_no_example() {
        let lines = refused(
            ErrorCode::RemoteAccountNeeded,
            "No saved claude-code account is named x. Pick one of these:",
            Some(ErrorDetails::RemoteAccountNeeded {
                given: Some("x".into()),
                accounts: vec![choice("work", "w@x.com", false)],
            }),
        );
        assert_eq!(lines.last().unwrap(), "    Next:  hotswap remote setup <name>");
        let none = refused(
            ErrorCode::RemoteAccountNeeded,
            "No saved claude-code accounts yet",
            Some(ErrorDetails::RemoteAccountNeeded {
                given: None,
                accounts: vec![],
            }),
        );
        assert_eq!(
            none,
            [
                "  ✗ No saved claude-code accounts yet",
                "",
                "    Next:  hotswap claude-code login"
            ]
        );
    }

    #[test]
    fn an_orchestrator_in_a_state_this_build_does_not_know_says_so() {
        let lines = super::status(&status(OrchestratorState::Other), HOOKED, Style::Plain);
        assert!(lines[2].contains("in an unknown state"), "{}", lines[2]);
    }

    #[test]
    fn a_moved_session_without_a_name_shows_its_short_id_once() {
        let unnamed = MovedSession {
            name: None,
            ..moved(MoveOutcome::Local, "now local", true)
        };
        let Printout { lines, .. } = made_local(&[unnamed], None, "Remote orchestrator", HOOKED, Style::Plain);
        assert_eq!(lines, ["  ✓ 0f3c9a21: now local"]);
    }

    #[test]
    fn the_shell_hook_names_its_own_shell_and_else_the_login_shell() {
        assert_eq!(
            ShellHook::new(Some("fish"), Some("/bin/zsh")),
            ShellHook {
                loaded: true,
                shell: Some(Shell::Fish)
            }
        );
        assert_eq!(
            ShellHook::new(Some(""), Some("/usr/bin/bash")),
            ShellHook {
                loaded: false,
                shell: Some(Shell::Bash)
            }
        );
        assert_eq!(
            ShellHook::new(None, None),
            ShellHook {
                loaded: false,
                shell: None
            }
        );
    }
}
