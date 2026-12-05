//! The `claude` commands remote runs: which config each runs on, with the environment that keeps a new
//! `claude` from taking itself for a child session, and what `claude --bg` prints.

use std::path::{Path, PathBuf};

use crate::model::JobId;
use crate::session::hook::{APP_PID_VAR, ENTRYPOINT_VAR, SESSION_ID_VAR};

/// The variables a Claude Code session passes to the processes it starts. A `claude` started with them
/// takes itself for a child session: it stops saving its transcript, and resume breaks.
const SESSION_VARIABLES: [&str; 11] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    SESSION_ID_VAR,
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    ENTRYPOINT_VAR,
    "CLAUDE_CODE_EXECPATH",
    APP_PID_VAR,
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_EFFORT",
];

/// The variable that points Claude Code at a config folder.
pub const CONFIG_VARIABLE: &str = "CLAUDE_CONFIG_DIR";

/// The program every command runs.
pub const PROGRAM: &str = "claude";

/// `claude`'s arguments that sign a config in, and that sign it out.
pub const SIGN_IN_ARGS: [&str; 2] = ["auth", "login"];
pub const SIGN_OUT_ARGS: [&str; 2] = ["auth", "logout"];

/// Runs the session in the background, as a job of the config's background process.
pub(super) const BACKGROUND_FLAG: &str = "--bg";
/// Resumes the conversation whose ID follows.
pub(super) const RESUME_FLAG: &str = "--resume";
/// Turns Remote Control on, under the name that follows.
pub(super) const REMOTE_CONTROL_FLAG: &str = "--remote-control";
/// Names the session.
pub(super) const NAME_FLAG: &str = "--name";
/// Sets the session's permission mode.
pub(super) const PERMISSION_MODE_FLAG: &str = "--permission-mode";

/// Which Claude Code config folder a command, a session, or a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Config {
    /// Claude Code's own, `~/.claude`, which switches write.
    Yours,
    /// The remote config.
    Remote,
}

/// A `claude` command: its arguments, the folder it runs in, and its environment. The daemon runs it, or
/// hands it to a client that runs it itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeCommand {
    pub args: Vec<String>,
    pub folder: Option<PathBuf>,
    pub set: Vec<(String, String)>,
    pub unset: Vec<String>,
}

impl ClaudeCommand {
    /// A command on `config`, whose folder is `remote` for the remote config: the session variables
    /// removed, and `CLAUDE_CONFIG_DIR` set to the remote config, or removed for your own.
    pub fn on(config: Config, remote: &Path, args: Vec<String>, folder: Option<PathBuf>) -> Self {
        let sessions = SESSION_VARIABLES.iter().map(|name| (*name).to_owned());
        match config {
            Config::Remote => Self {
                args,
                folder,
                set: vec![(CONFIG_VARIABLE.to_owned(), remote.display().to_string())],
                unset: sessions.collect(),
            },
            Config::Yours => Self {
                args,
                folder,
                set: Vec::new(),
                unset: std::iter::once(CONFIG_VARIABLE.to_owned()).chain(sessions).collect(),
            },
        }
    }

    /// The command's words as given, without the environment.
    pub fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }
}

/// The background job ID in what `claude --bg` printed: `backgrounded · <job ID>` and maybe a name.
pub fn job_from_output(output: &str) -> Option<JobId> {
    output.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("backgrounded")?;
        let id = rest.trim_start_matches([' ', '·']).split([' ', '·']).next()?;
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit())).then(|| JobId::from(id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_command_sets_the_config_and_one_on_yours_removes_it() {
        let remote = ClaudeCommand::on(Config::Remote, Path::new("/r"), vec!["stop".into()], None);
        assert_eq!(remote.set, [("CLAUDE_CONFIG_DIR".to_owned(), "/r".to_owned())]);
        assert!(remote.unset.contains(&"CLAUDECODE".to_owned()));
        assert!(!remote.unset.contains(&"CLAUDE_CONFIG_DIR".to_owned()));
        let yours = ClaudeCommand::on(Config::Yours, Path::new("/r"), vec![], Some(PathBuf::from("/src")));
        assert_eq!(yours.set, Vec::new());
        assert_eq!(yours.unset[0], "CLAUDE_CONFIG_DIR");
        assert_eq!(yours.unset.len(), 12);
        assert_eq!(yours.folder.as_deref(), Some(Path::new("/src")));
    }

    #[test]
    fn the_job_id_is_read_from_what_claude_printed() {
        let printed =
            "Starting background service…\nbackgrounded · 1e9fe7fb · bgspike-rc\n  claude agents   list sessions\n";
        assert_eq!(job_from_output(printed), Some(JobId::from("1e9fe7fb")));
        assert_eq!(
            job_from_output("backgrounded · 89548cce\n"),
            Some(JobId::from("89548cce"))
        );
        assert_eq!(
            job_from_output("note: woke session 1e9fe7fb with its saved options\n"),
            None
        );
        assert_eq!(job_from_output(""), None);
    }
}
