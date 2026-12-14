//! The names of the files, folders, environment variables, and programs that more than one crate uses:
//! hotswap's own, and the apps' that hotswap reads, writes, and runs.

/// The variable that moves both of hotswap's folders to one folder.
pub const HOTSWAP_HOME_VAR: &str = "HOTSWAP_HOME";
/// hotswap's settings, in its config folder.
pub const SETTINGS_FILE: &str = "settings.json";
/// hotswap's runtime state, in its data folder.
pub const STATE_FILE: &str = "state.json";
/// The daemon's log, in hotswap's data folder.
pub const LOG_FILE: &str = "hotswap.log";
/// The daemon's socket, in the runtime folder or else hotswap's data folder.
pub const SOCKET_FILE: &str = "hotswap.sock";
/// The daemon's lock, in hotswap's data folder, held while it runs.
pub const LOCK_FILE: &str = "hotswap.lock";

/// The variable that lists the folders programs are found in.
pub const PATH_VAR: &str = "PATH";

/// The variable that moves Codex's folder.
pub const CODEX_HOME_VAR: &str = "CODEX_HOME";
/// Codex's folder in the home folder, where `CODEX_HOME` doesn't move it.
pub const CODEX_FOLDER: &str = ".codex";
/// Codex's command, which `PATH` finds it by.
pub const CODEX_PROGRAM: &str = "codex";
/// Codex's login, in its folder.
pub const CODEX_AUTH_FILE: &str = "auth.json";

/// Claude Code's command, which `PATH` finds it by.
pub const CLAUDE_PROGRAM: &str = "claude";
/// Claude Code's folder in the home folder.
pub const CLAUDE_FOLDER: &str = ".claude";
/// Claude Code's account and preferences file: beside its folder in the home folder, and inside a config
/// folder that `CLAUDE_CONFIG_DIR` names.
pub const CLAUDE_JSON_FILE: &str = ".claude.json";
/// Claude Code's settings, which hold its hooks, in its folder.
pub const CLAUDE_SETTINGS_FILE: &str = "settings.json";
/// Claude Code's login on Linux and Windows, in its folder.
pub const CLAUDE_CREDENTIALS_FILE: &str = ".credentials.json";
