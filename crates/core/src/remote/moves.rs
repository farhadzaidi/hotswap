//! Making sessions remote or local: naming them, the permission flags they keep, every `claude` command a
//! move runs, the transcript record that turns Remote Control off, and each session's result.

use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};

use super::command::{
    BACKGROUND_FLAG, ClaudeCommand, Config, NAME_FLAG, PERMISSION_MODE_FLAG, REMOTE_CONTROL_FLAG, RESUME_FLAG,
    SIGN_OUT_ARGS,
};
use super::setup::PermissionMode;
use crate::login::CLAUDE_SIGN_IN_ARGS;
use crate::model::{JobId, SessionId};
use crate::refusal::RemoteRefusal;
use crate::time::shift;

/// How long a stopped process gets to exit, after a request to stop and again after each signal.
pub const EXIT_WAIT: SignedDuration = SignedDuration::from_secs(10);

/// How long a resumed or new session gets to start, and on the remote config to connect.
pub const START_WAIT: SignedDuration = SignedDuration::from_secs(60);

/// How often a move reads the status files while it waits.
pub const POLL: SignedDuration = SignedDuration::from_millis(500);

/// The least time between two move-backs for the remote account's limit.
const MOVE_BACK_SPACING: SignedDuration = SignedDuration::from_mins(2);

/// The flags that carry a session's permissions into its resumed run.
const PERMISSION_FLAGS: [&str; 2] = ["--dangerously-skip-permissions", "--allow-dangerously-skip-permissions"];

/// The message a session moved to the other config continues with.
pub const CONTINUE_MESSAGE: &str = "[hotswap] hotswap stopped this session to move it to another account. \
     Continue what you were doing. If you had background work running, check whether it finished, and \
     restart it if needed.";

/// The first message of a session `remote new` starts.
const NEW_MESSAGE: &str = "[hotswap] hotswap started this session for the Claude app. Reply only: ready.";

/// What a session goes by: its name, or else its short ID.
pub fn display_name<'a>(id: &'a str, name: Option<&'a str>) -> &'a str {
    given_name(name).unwrap_or_else(|| short_id(id))
}

/// A session's line: `<name> (<short id>)`, or the short ID alone for a session without a name.
pub fn label(id: &str, name: Option<&str>) -> String {
    let short = short_id(id);
    match given_name(name) {
        Some(name) => format!("{name} ({short})"),
        None => short.to_owned(),
    }
}

/// A session's name, where an empty one counts as none.
fn given_name(name: Option<&str>) -> Option<&str> {
    name.filter(|name| !name.is_empty())
}

/// How many characters of a session ID make its short form, which is also its background job ID.
const SHORT_ID_CHARS: usize = 8;

/// The start of a session ID, which is also its background job ID.
pub fn short_id(id: &str) -> &str {
    id.char_indices().nth(SHORT_ID_CHARS).map_or(id, |(at, _)| &id[..at])
}

/// The background job a session runs as when its status file names none: Claude Code names the job by the
/// start of the session's ID.
pub fn job_of(session: &SessionId) -> JobId {
    JobId::from(short_id(session.as_str()))
}

/// Which sessions a command names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    All,
    /// A Claude Code session name, or the start of a session ID.
    Named(String),
}

/// The positions of the sessions a selection names among `sessions`, each an ID and a name: every one for
/// `All`; for a name, those with that name, else those whose ID starts with it.
///
/// # Errors
///
/// Refuses a name that matches no session, or several.
pub fn select(sessions: &[(&str, Option<&str>)], selection: &Selection) -> Result<Vec<usize>, RemoteRefusal> {
    let Selection::Named(name) = selection else {
        return Ok((0..sessions.len()).collect());
    };
    let named: Vec<usize> = (0..sessions.len())
        .filter(|&at| sessions[at].1 == Some(name.as_str()))
        .collect();
    let found = if named.is_empty() {
        (0..sessions.len())
            .filter(|&at| !name.is_empty() && sessions[at].0.starts_with(name.as_str()))
            .collect()
    } else {
        named
    };
    let lines = |at: &[usize]| at.iter().map(|&at| label(sessions[at].0, sessions[at].1)).collect();
    match found.len() {
        1 => Ok(found),
        0 => Err(RemoteRefusal::NoSuchSession {
            name: name.clone(),
            running: lines(&(0..sessions.len()).collect::<Vec<_>>()),
        }),
        _ => Err(RemoteRefusal::AmbiguousSession {
            name: name.clone(),
            matches: lines(&found),
        }),
    }
}

/// The permission flags among a session's arguments, as given: `--dangerously-skip-permissions`,
/// `--allow-dangerously-skip-permissions`, and `--permission-mode <mode>` or `=<mode>`. Each argument is
/// whole, so a prompt that quotes a flag is never taken for one.
pub fn permission_flags(args: &[String]) -> Vec<String> {
    let mut flags = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if PERMISSION_FLAGS.contains(&arg.as_str()) {
            flags.push(arg.clone());
        } else if arg == PERMISSION_MODE_FLAG {
            if let Some(mode) = args.next() {
                flags.extend([arg.clone(), mode.clone()]);
            }
        } else if let Some(mode) = arg
            .strip_prefix(PERMISSION_MODE_FLAG)
            .and_then(|rest| rest.strip_prefix('='))
        {
            flags.extend([PERMISSION_MODE_FLAG.to_owned(), mode.to_owned()]);
        }
    }
    flags
}

/// What a move needs to know of one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moving<'a> {
    pub id: &'a SessionId,
    pub name: Option<&'a str>,
    pub folder: Option<&'a Path>,
    /// Its permission flags (`permission_flags`).
    pub flags: &'a [String],
}

impl Moving<'_> {
    /// The name it runs under: its own, or its short ID. Claude Code would name it after its first prompt
    /// otherwise.
    fn name(&self) -> &str {
        display_name(self.id.as_str(), self.name)
    }
}

/// The arguments that resume a session on `to` and send the continue message: on the remote config with
/// Remote Control under its name, on your own without. Both names are the same text, since Claude Code
/// keeps only `--name` for the session's later starts.
fn resume_args(to: Config, session: Moving, message: &str) -> Vec<String> {
    let name = session.name();
    let mut args = vec![RESUME_FLAG.to_owned(), session.id.to_string()];
    if to == Config::Remote {
        args.extend([REMOTE_CONTROL_FLAG.to_owned(), name.to_owned()]);
    }
    args.extend([NAME_FLAG.to_owned(), name.to_owned()]);
    args.extend(session.flags.iter().cloned());
    args.push(message.to_owned());
    args
}

/// The command that resumes a session on `to` as a background session, with the continue message.
pub fn resume_command(to: Config, remote: &Path, session: Moving) -> ClaudeCommand {
    let mut args = vec![BACKGROUND_FLAG.to_owned()];
    args.extend(resume_args(to, session, CONTINUE_MESSAGE));
    ClaudeCommand::on(to, remote, args, session.folder.map(Path::to_path_buf))
}

/// The command a host runs to resume its own session on `to`, in the foreground, its own way.
pub fn host_command(to: Config, remote: &Path, session: Moving) -> ClaudeCommand {
    ClaudeCommand::on(
        to,
        remote,
        resume_args(to, session, CONTINUE_MESSAGE),
        session.folder.map(Path::to_path_buf),
    )
}

/// The command that starts a new remote session in `folder`, named `title`, in `mode`.
pub fn new_session_command(remote: &Path, folder: &Path, title: &str, mode: PermissionMode) -> ClaudeCommand {
    let args = [
        BACKGROUND_FLAG,
        REMOTE_CONTROL_FLAG,
        title,
        NAME_FLAG,
        title,
        PERMISSION_MODE_FLAG,
        mode.as_str(),
        NEW_MESSAGE,
    ];
    ClaudeCommand::on(
        Config::Remote,
        remote,
        ClaudeCommand::words(&args),
        Some(folder.to_path_buf()),
    )
}

/// `claude stop <job>`: stops a background session and keeps its job record and conversation.
pub fn stop_command(config: Config, remote: &Path, job: &JobId) -> ClaudeCommand {
    ClaudeCommand::on(config, remote, ClaudeCommand::words(&["stop", job.as_str()]), None)
}

/// `claude rm <job>`: removes a stopped session's job record, so a resume with flags keeps its ID and no
/// saved Remote Control session comes back. The conversation stays.
pub fn remove_job_command(config: Config, remote: &Path, job: &JobId) -> ClaudeCommand {
    ClaudeCommand::on(config, remote, ClaudeCommand::words(&["rm", job.as_str()]), None)
}

/// `claude attach <job>`: shows a background session in the terminal that runs it.
pub fn attach_command(config: Config, remote: &Path, job: &JobId) -> ClaudeCommand {
    ClaudeCommand::on(config, remote, ClaudeCommand::words(&["attach", job.as_str()]), None)
}

/// `claude agents --json`: lists the config's background sessions. Any `claude` command starts the config's
/// background process when it is gone, and this one changes nothing.
pub fn agents_command(config: Config, remote: &Path) -> ClaudeCommand {
    ClaudeCommand::on(config, remote, ClaudeCommand::words(&["agents", "--json"]), None)
}

/// `claude auth login --email <email>` on the remote config, which fills the email in on the login page.
pub fn login_command(remote: &Path, email: Option<&str>) -> ClaudeCommand {
    let mut args = ClaudeCommand::words(&CLAUDE_SIGN_IN_ARGS);
    if let Some(email) = email {
        args.extend(["--email".to_owned(), email.to_owned()]);
    }
    ClaudeCommand::on(Config::Remote, remote, args, None)
}

/// `claude auth logout` on the remote config.
pub fn logout_command(remote: &Path) -> ClaudeCommand {
    ClaudeCommand::on(Config::Remote, remote, ClaudeCommand::words(&SIGN_OUT_ARGS), None)
}

/// The transcript line `/remote-control` → "Disconnect this session" writes. Claude Code reconnects a
/// resumed session to the connection its transcript records last, so after this line it starts with
/// Remote Control off, once no job record names a connection either.
pub fn remote_control_off_record(id: &str) -> String {
    serde_json::json!({"type": "bridge-session", "sessionId": id, "bridgeSessionId": "", "lastSequenceNum": 0})
        .to_string()
}

/// Whether the remote account's limit may move sessions back now: at most once in two minutes.
pub fn move_back_due(last: Option<Timestamp>, now: Timestamp) -> bool {
    last.is_none_or(|last| now >= shift(last, MOVE_BACK_SPACING))
}

/// How moving one session went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    /// It runs on the remote config with Remote Control.
    Remote,
    /// It runs on your own config.
    Local,
    Skipped(MoveSkip),
    /// It runs on the remote config, but Remote Control didn't connect in time.
    NotConnected,
    /// It stopped, but didn't start again.
    NotStarted,
    /// It stopped, but `claude` couldn't be run to start it again.
    CouldNotRun,
    /// It is a host's session; the host moves it.
    Host,
}

/// Why a session wasn't moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveSkip {
    /// It waits on a prompt, whose question stopping it would lose.
    Waiting,
    /// It has no conversation yet, which Claude Code can't resume in the background.
    NoConversation,
    /// Its process didn't exit.
    DidNotStop,
}

impl MoveOutcome {
    /// Whether the session ended up where it was asked to go, or with its host.
    pub fn succeeded(self) -> bool {
        matches!(self, Self::Remote | Self::Local | Self::Host)
    }

    /// The result in words, with what to run when hotswap couldn't finish: the text after the session's
    /// label.
    pub fn text(self, id: &str) -> String {
        match self {
            Self::Remote => String::from("now remote"),
            Self::Local => String::from("now local"),
            Self::Skipped(MoveSkip::Waiting) => {
                String::from("skipped: it is waiting for an answer; answer it, then try again")
            }
            Self::Skipped(MoveSkip::NoConversation) => {
                String::from("skipped: it has no conversation to resume yet; send it a message first")
            }
            Self::Skipped(MoveSkip::DidNotStop) => String::from("skipped: it did not stop"),
            Self::NotConnected => String::from("now remote, but Remote Control did not connect"),
            Self::NotStarted => {
                format!("stopped, but it did not start again; run claude --resume {id} to continue it")
            }
            Self::CouldNotRun => {
                format!("stopped, but hotswap couldn't run claude to move it; run claude --resume {id} to continue it")
            }
            Self::Host => String::from("your app moves it"),
        }
    }
}

/// A host's own session, which the daemon never stops or starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSession {
    pub id: SessionId,
    pub name: Option<String>,
    pub folder: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;

    const ID: &str = "0f3c9a21-5b7e-4c1d-9e2f-7a8b6c5d4e3f";

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn a_session_is_named_by_its_name_or_the_start_of_its_id() {
        let sessions = [
            (ID, Some("fix login")),
            ("aa11bb22-0000", None),
            ("aa11cc33-0000", Some("x")),
        ];
        assert_eq!(select(&sessions, &Selection::Named("fix login".into())), Ok(vec![0]));
        assert_eq!(select(&sessions, &Selection::Named("aa11b".into())), Ok(vec![1]));
        assert_eq!(select(&sessions, &Selection::All), Ok(vec![0, 1, 2]));
        assert_eq!(
            select(&sessions, &Selection::Named("aa11".into())),
            Err(RemoteRefusal::AmbiguousSession {
                name: "aa11".into(),
                matches: vec!["aa11bb22".into(), "x (aa11cc33)".into()]
            })
        );
        assert_eq!(
            select(&sessions[..1], &Selection::Named("zz".into())),
            Err(RemoteRefusal::NoSuchSession {
                name: "zz".into(),
                running: vec!["fix login (0f3c9a21)".into()]
            })
        );
    }

    #[test]
    fn a_name_wins_over_an_id_that_starts_with_it() {
        let sessions = [("abc-1", None), ("x-2", Some("abc"))];
        assert_eq!(select(&sessions, &Selection::Named("abc".into())), Ok(vec![1]));
    }

    #[test]
    fn permission_flags_are_read_as_whole_arguments() {
        let given = args(&[
            "--dangerously-skip-permissions",
            "--model",
            "opus",
            "--permission-mode",
            "plan",
            "please use --allow-dangerously-skip-permissions",
        ]);
        assert_eq!(
            permission_flags(&given),
            ["--dangerously-skip-permissions", "--permission-mode", "plan"]
        );
        assert_eq!(
            permission_flags(&args(&["--permission-mode=acceptEdits"])),
            ["--permission-mode", "acceptEdits"]
        );
        let saved = args(&["--remote-control", "--name", "fix", "--permission-mode", "auto"]);
        assert_eq!(permission_flags(&saved), ["--permission-mode", "auto"]);
    }

    /// `ID`, as a session's.
    static SESSION: LazyLock<SessionId> = LazyLock::new(|| SessionId::from(ID));

    fn moving(flags: &[String]) -> Moving<'_> {
        Moving {
            id: &SESSION,
            name: Some("fix login"),
            folder: Some(Path::new("/src/app")),
            flags,
        }
    }

    #[test]
    fn a_session_made_remote_resumes_in_the_background_with_remote_control_under_its_name() {
        let flags = args(&["--permission-mode", "plan"]);
        let command = resume_command(Config::Remote, Path::new("/r"), moving(&flags));
        assert_eq!(
            command.args[..10],
            [
                "--bg",
                "--resume",
                ID,
                "--remote-control",
                "fix login",
                "--name",
                "fix login",
                "--permission-mode",
                "plan",
                CONTINUE_MESSAGE
            ]
        );
        assert_eq!(command.folder.as_deref(), Some(Path::new("/src/app")));
        assert_eq!(command.set, [("CLAUDE_CONFIG_DIR".to_owned(), "/r".to_owned())]);
    }

    #[test]
    fn a_session_made_local_resumes_on_your_config_without_remote_control() {
        let command = resume_command(Config::Yours, Path::new("/r"), moving(&[]));
        assert_eq!(
            command.args,
            ["--bg", "--resume", ID, "--name", "fix login", CONTINUE_MESSAGE]
        );
        assert!(command.unset.contains(&"CLAUDE_CONFIG_DIR".to_owned()));
        let unnamed = Moving {
            name: None,
            ..moving(&[])
        };
        assert_eq!(
            resume_command(Config::Yours, Path::new("/r"), unnamed).args[4],
            "0f3c9a21"
        );
    }

    #[test]
    fn a_host_resumes_its_session_in_the_foreground() {
        let command = host_command(Config::Remote, Path::new("/r"), moving(&[]));
        assert_eq!(command.args[..2], ["--resume", ID]);
        assert!(!command.args.contains(&"--bg".to_owned()));
    }

    #[test]
    fn a_new_session_names_itself_twice_and_takes_the_mode() {
        let command = new_session_command(Path::new("/r"), Path::new("/src/new"), "new", PermissionMode::Plan);
        assert_eq!(
            command.args,
            [
                "--bg",
                "--remote-control",
                "new",
                "--name",
                "new",
                "--permission-mode",
                "plan",
                NEW_MESSAGE
            ]
        );
        assert_eq!(command.folder.as_deref(), Some(Path::new("/src/new")));
    }

    #[test]
    fn the_job_commands_run_on_the_config_they_name() {
        assert_eq!(
            stop_command(Config::Remote, Path::new("/r"), &"0f3c9a21".into()).args,
            ["stop", "0f3c9a21"]
        );
        assert_eq!(
            remove_job_command(Config::Yours, Path::new("/r"), &"0f3c9a21".into()).args,
            ["rm", "0f3c9a21"]
        );
        assert_eq!(
            attach_command(Config::Remote, Path::new("/r"), &"0f3c9a21".into()).args,
            ["attach", "0f3c9a21"]
        );
        assert_eq!(
            agents_command(Config::Remote, Path::new("/r")).args,
            ["agents", "--json"]
        );
        assert_eq!(
            login_command(Path::new("/r"), Some("p@x")).args,
            ["auth", "login", "--email", "p@x"]
        );
        assert_eq!(logout_command(Path::new("/r")).args, ["auth", "logout"]);
    }

    #[test]
    fn the_record_clears_the_connection() {
        let line: serde_json::Value = serde_json::from_str(&remote_control_off_record(ID)).unwrap();
        assert_eq!(
            line,
            serde_json::json!({"type": "bridge-session", "sessionId": ID, "bridgeSessionId": "", "lastSequenceNum": 0})
        );
    }

    #[test]
    fn the_limit_moves_sessions_back_at_most_once_in_two_minutes() {
        let at = |s| Timestamp::UNIX_EPOCH + SignedDuration::from_secs(s);
        assert!(move_back_due(None, at(0)));
        assert!(!move_back_due(Some(at(0)), at(119)));
        assert!(move_back_due(Some(at(0)), at(120)));
    }

    #[test]
    fn each_result_says_what_happened_and_what_to_run() {
        assert_eq!(MoveOutcome::Remote.text(ID), "now remote");
        assert_eq!(MoveOutcome::Local.text(ID), "now local");
        assert_eq!(
            MoveOutcome::NotStarted.text(ID),
            format!("stopped, but it did not start again; run claude --resume {ID} to continue it")
        );
        assert!(MoveOutcome::Host.succeeded());
        assert!(!MoveOutcome::NotConnected.succeeded());
    }

    #[test]
    fn a_session_without_a_name_goes_by_its_short_id_once() {
        assert_eq!(label(ID, Some("fix login")), "fix login (0f3c9a21)");
        assert_eq!(label(ID, None), "0f3c9a21");
        assert_eq!(label(ID, Some("")), "0f3c9a21");
        assert_eq!(display_name(ID, Some("")), "0f3c9a21");
    }
}
