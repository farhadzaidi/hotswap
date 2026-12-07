//! The command line, `hotswap [app] <command>`, turned into what the binary does.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Parser, Subcommand, ValueEnum};
use hotswap_core::installed::{self, Guarded, Reach};
use hotswap_core::model::{AccountName, App};
use hotswap_core::output::reset::kind_named;
use hotswap_core::remote::attach::Shell;
use hotswap_core::settings::{EARLY_SWITCH_RANGE, SettingsError};
use hotswap_protocol::accounts::ResetKind;
use hotswap_protocol::remote::SessionSelector;
use hotswap_protocol::request::{AccountRef, Environment, Request};
use hotswap_protocol::settings::{AutoSwapSetting, EarlySwitch};
use thiserror::Error;

/// The help. It follows the command table and leaves out the hidden commands and the debug overrides.
pub const HELP: &str = "\
hotswap keeps several logins for Claude Code, the Claude desktop app, and Codex, and switches between them.

Usage: hotswap [app] <command>

  list [--json]                   Saved accounts, usage, and banked resets. --json adds full emails,
                                  login expiry, and the plan.
  <app> use <name>                Switch to <name>.
  <app> next                      Switch to the account with the most room.
  <app> reserve <name> [on|off]   Mark or unmark a reserve account.
  <app> rename <old> <new>        Rename an account.
  <app> remove <name>             Forget a saved login.
  [app] reset <name> [<kind|id>]  Spend a full banked reset on <name>, or the kind (fable, 5-hour,
                                  weekly) or the reset named. claude-code and codex only.
  [app] reset list [<name>]       Each account's banked resets by kind, with its plan.
  <app> login                     Sign in to another account and save it.
  auto [on|off]                   Show or set the auto-swap default.
  <app> auto [on|off|default]     Show or set one app's auto-swap setting.
  debug [on|off]                  Show or set detailed logging.
  install [--no-auto] [--no-service]
                                  Set up the hooks and the background service.
  uninstall [--purge]             Remove the hooks and the service. --purge also deletes saved logins.
  doctor                          Check the setup.
  help                            Show the commands.

Claude Code through the remote account, reachable from the Claude app (no app):

  remote                          Whether remote runs, and the remote and local sessions.
  remote <session>|all            Make sessions remote.
  remote new <folder> [--title <title>]
                                  Start a new remote session in a folder.
  remote off [<session>]          Make sessions local; with no session, every one, and stop the
                                  orchestrator.
  remote attach <session>         Show a background session in this terminal.
  remote setup [<name>] [--folder <dir>] [--mode <mode>] [--title <title>]
                                  Set remote up on a saved account, or change the orchestrator.
  remote remove                   Undo setup.
  init zsh|bash|fish|pwsh         Print the shell hook that shows a moved session in its terminal.

Apps: claude-code, claude-desktop, codex. Without an app, a command acts on every app, and so does all.
hotswap <app> alone lists that app.
";

const APPS: &str = "claude-code, claude-desktop, or codex";

/// What the binary does for its arguments, and the notes it prints first.
#[derive(Debug)]
pub struct Parsed {
    pub action: Action,
    /// The absent apps a command that acts on every app left out, each as its absence line.
    pub notes: Vec<String>,
}

impl From<Action> for Parsed {
    /// An action with nothing to note first.
    fn from(action: Action) -> Self {
        Self {
            action,
            notes: Vec::new(),
        }
    }
}

/// What the binary does for its arguments.
#[derive(Debug)]
pub enum Action {
    /// Prints text that needs no daemon, such as the help.
    Print(String),
    /// Handles a hook event from Claude Code or Codex.
    Hook(Vec<String>),
    /// Runs the daemon in the foreground.
    Daemon,
    /// Sends one request to the daemon and shows its result.
    Send { request: Request, view: View },
    /// Signs in to another account; the app's own sign-in runs in this process.
    SignIn(App),
    /// Sets up the hooks and the background service, in this process.
    Install(InstallOptions),
    /// Removes them, and with `purge` hotswap's files too.
    Uninstall { purge: bool },
    /// Checks the setup.
    Doctor,
    /// Says where the daemon listens, starting it first with `start`.
    Endpoint { start: bool },
    /// A remote command, which prints its own result.
    Remote(RemoteAction),
    /// Prints the shell hook for a shell.
    Init(Shell),
}

/// How a command shows its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    /// The result's own lines.
    Result,
    /// The list, drawn from the snapshot, or the snapshot itself as JSON.
    List { json: bool },
    /// The banked resets in the snapshot, of every account or of the one named.
    ResetList { name: Option<String> },
    /// A spend's lines; a refusal is a report about the account named.
    Reset { name: String },
    /// The auto-swap settings.
    AutoSwap,
    /// Detailed logging and the debug overrides.
    Debug,
}

/// `install`'s flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallOptions {
    /// Turns the auto-swap default off.
    pub no_auto: bool,
    /// Leaves the background service alone, as the sandbox and tests do.
    pub no_service: bool,
}

/// A remote command, as parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteAction {
    Status,
    /// Setup, which may ask a question and run the sign-in in this terminal.
    Setup(Request),
    /// `remote <session>|all`.
    On(Request),
    /// `remote new`, with the folder as given, for its line.
    New {
        request: Request,
        folder: String,
    },
    Off(Request),
    Remove(Request),
    /// `remote attach`, which runs `claude attach` here.
    Attach(Request),
}

/// Arguments that make no command, with the one-line message that says why.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct UsageError(String);

/// Why the arguments run nothing.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refused {
    #[error(transparent)]
    Usage(#[from] UsageError),
    /// The command acts on the live login of an app that isn't installed here: each absent app's line.
    #[error("{}", .0.join("\n"))]
    NotInstalled(Vec<String>),
}

/// Reads the arguments, the first being the program's name. `environment` is where the command runs the
/// apps, which the requests that depend on it carry. `absence` gives an app's absence line where the command
/// runs, or `None` when the app is here; only a command that needs its app installed asks it.
///
/// # Errors
///
/// Returns an error when the arguments make no command, or the command needs an app that isn't installed.
pub fn parse<I, T>(
    args: I,
    environment: &Environment,
    absence: &dyn Fn(App) -> Option<String>,
) -> Result<Parsed, Refused>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    match Args::try_parse_from(args) {
        Ok(args) => args.action(environment, absence),
        Err(error) if error.kind() == ErrorKind::DisplayHelp => Ok(Action::Print(error.render().to_string()).into()),
        Err(error) => Err(UsageError(describe(&error)).into()),
    }
}

#[derive(Parser)]
#[command(
    name = "hotswap",
    override_help = HELP,
    disable_help_subcommand = true,
    // An app comes first, and a command after it is still a command, not a second positional.
    subcommand_precedence_over_arg = true
)]
struct Args {
    #[arg(value_name = "APP")]
    app: Option<AppArg>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, ValueEnum)]
enum AppArg {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    All,
}

impl AppArg {
    fn app(self) -> Option<App> {
        match self {
            AppArg::ClaudeCode => Some(App::ClaudeCode),
            AppArg::ClaudeDesktop => Some(App::ClaudeDesktop),
            AppArg::Codex => Some(App::Codex),
            AppArg::All => None,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Saved accounts and usage.
    List {
        /// Print the API's accounts snapshot.
        #[arg(long)]
        json: bool,
    },
    /// Switch to an account.
    Use {
        #[arg(value_name = "name")]
        name: AccountName,
    },
    /// Switch to the account with the most room.
    Next,
    /// Mark or unmark a reserve account.
    Reserve {
        #[arg(value_name = "name")]
        name: AccountName,
        #[arg(value_name = "on|off")]
        state: Option<OnOff>,
    },
    /// Rename an account.
    Rename {
        #[arg(value_name = "old")]
        old: AccountName,
        #[arg(value_name = "new")]
        new: AccountName,
    },
    /// Forget a saved login.
    Remove {
        #[arg(value_name = "name")]
        name: AccountName,
    },
    /// Spend one of an account's banked resets, or list them with `list`.
    Reset {
        /// An account's name, or `list`, which no account can be named.
        #[arg(value_name = "name|list")]
        name: String,
        /// A kind or a reset's id; after `list`, an account's name.
        #[arg(value_name = "kind|id|name")]
        what: Option<String>,
    },
    /// Sign in to another account and save it.
    Login,
    /// Show or set auto-swap.
    Auto {
        #[arg(value_name = "on|off|default")]
        state: Option<AutoState>,
    },
    /// Show or set detailed logging.
    Debug {
        #[arg(value_name = "on|off")]
        log: Option<OnOff>,
        #[command(subcommand)]
        set: Option<DebugSet>,
    },
    /// Set up the hooks and the background service.
    Install {
        /// Turn the auto-swap default off.
        #[arg(long)]
        no_auto: bool,
        /// Leave the background service alone.
        #[arg(long)]
        no_service: bool,
    },
    /// Remove the hooks and the background service.
    Uninstall {
        /// Also delete the saved logins, the vault key, and hotswap's folders.
        #[arg(long)]
        purge: bool,
    },
    /// Check the setup.
    Doctor,
    /// Keep Claude Code sessions in the Claude app through the remote account.
    #[command(args_conflicts_with_subcommands = true)]
    Remote {
        #[command(subcommand)]
        command: Option<RemoteCommand>,
        /// A local session to make remote, or all.
        #[arg(value_name = "session|all")]
        session: Option<String>,
    },
    /// Print the shell hook.
    Init {
        #[arg(value_name = "zsh|bash|fish|pwsh")]
        shell: ShellArg,
    },
    /// Show the commands.
    Help,
    #[command(hide = true)]
    Daemon,
    #[command(hide = true)]
    Hook {
        // Whatever follows reaches the hook client, which must never fail on its arguments.
        #[arg(num_args = 0.., trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// For programs that use the daemon's API.
    #[command(hide = true)]
    Api {
        #[command(subcommand)]
        command: ApiCommand,
    },
}

impl Command {
    /// What the command acts on in its app, which decides whether it runs while the app is absent. This is
    /// the one place that says which commands need their app installed.
    fn reach(&self) -> Reach {
        match self {
            Command::Reset { name, .. } if name == RESET_LIST => Reach::Records,
            Command::Use { .. } | Command::Next | Command::Login | Command::Reset { .. } => Reach::LiveLogin,
            Command::List { .. }
            | Command::Reserve { .. }
            | Command::Rename { .. }
            | Command::Remove { .. }
            | Command::Auto { .. } => Reach::Records,
            // `remote` takes only claude-code, and acts through the remote account's own config, not Claude
            // Code's live login; a hook runs from its app, so the app is there.
            Command::Debug { .. }
            | Command::Install { .. }
            | Command::Uninstall { .. }
            | Command::Doctor
            | Command::Remote { .. }
            | Command::Init { .. }
            | Command::Help
            | Command::Daemon
            | Command::Hook { .. }
            | Command::Api { .. } => Reach::NoApp,
        }
    }
}

#[derive(Subcommand)]
enum RemoteCommand {
    /// Set remote up on a saved account, or change the orchestrator's folder, mode, or title.
    Setup {
        #[arg(value_name = "name")]
        name: Option<String>,
        #[arg(long, value_name = "dir")]
        folder: Option<PathBuf>,
        #[arg(long, value_name = "mode")]
        mode: Option<String>,
        #[arg(long, value_name = "title")]
        title: Option<String>,
    },
    /// Start a new remote session in a folder.
    New {
        #[arg(value_name = "folder")]
        folder: PathBuf,
        #[arg(long, value_name = "title")]
        title: Option<String>,
    },
    /// Make sessions local.
    Off {
        #[arg(value_name = "session")]
        session: Option<String>,
    },
    /// Show a background session in this terminal.
    Attach {
        #[arg(value_name = "session", required_unless_present = "queued")]
        session: Option<String>,
        /// The attach queued for this terminal, as the shell hook asks for it.
        #[arg(long, hide = true, value_name = "key", conflicts_with = "session")]
        queued: Option<String>,
    },
    /// Undo setup.
    Remove,
}

#[derive(Clone, Copy, ValueEnum)]
enum ShellArg {
    Zsh,
    Bash,
    Fish,
    Pwsh,
}

impl ShellArg {
    fn shell(self) -> Shell {
        match self {
            ShellArg::Zsh => Shell::Zsh,
            ShellArg::Bash => Shell::Bash,
            ShellArg::Fish => Shell::Fish,
            ShellArg::Pwsh => Shell::Pwsh,
        }
    }
}

#[derive(Subcommand)]
enum ApiCommand {
    /// Where the daemon listens.
    Endpoint {
        /// Start the daemon first if none answers.
        #[arg(long)]
        start: bool,
    },
}

#[derive(Subcommand)]
enum DebugSet {
    #[command(hide = true)]
    Early {
        #[arg(value_name = "50-99|off|default", value_parser = early_value)]
        value: EarlyValue,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

impl OnOff {
    fn is_on(self) -> bool {
        matches!(self, OnOff::On)
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum AutoState {
    On,
    Off,
    Default,
}

impl AutoState {
    fn setting(self) -> AutoSwapSetting {
        match self {
            AutoState::On => AutoSwapSetting::On,
            AutoState::Off => AutoSwapSetting::Off,
            AutoState::Default => AutoSwapSetting::Default,
        }
    }
}

/// The early-switch override.
#[derive(Debug, Clone, Copy)]
struct EarlyValue(EarlySwitch);

fn early_value(value: &str) -> Result<EarlyValue, String> {
    match value {
        "off" => Ok(EarlyValue(EarlySwitch::Off)),
        "default" => Ok(EarlyValue(EarlySwitch::Default)),
        _ => value
            .parse()
            .ok()
            .filter(|percent| EARLY_SWITCH_RANGE.contains(percent))
            .map(|percent| EarlyValue(EarlySwitch::Percent { percent }))
            .ok_or_else(|| {
                format!(
                    "expected {} to {}, off, or default",
                    EARLY_SWITCH_RANGE.start(),
                    EARLY_SWITCH_RANGE.end()
                )
            }),
    }
}

impl Args {
    fn action(self, environment: &Environment, absence: &dyn Fn(App) -> Option<String>) -> Result<Parsed, Refused> {
        let app = self.app.and_then(AppArg::app);
        let environment = || Some(environment.clone());
        let send = |request| {
            Ok(Action::Send {
                request,
                view: View::Result,
            })
        };
        let snapshot = |view| Action::Send {
            request: snapshot(app, environment()),
            view,
        };
        let Some(command) = self.command else {
            return Ok(Parsed::from(match self.app {
                Some(_) => snapshot(View::List { json: false }),
                None => Action::Print(HELP.to_owned()),
            }));
        };
        // The app a command acts on is resolved here, through one guard, before anything reaches the daemon,
        // so each command that needs its app installed (`reach`) refuses, or leaves out, an absent one alike.
        let reach = command.reach();
        let guard = |apps: &[App]| installed::guard(reach, apps, absence).map_err(Refused::NotInstalled);
        let needs_app = |command: &str| -> Result<App, Refused> {
            let app = app.ok_or_else(|| app_usage(command))?;
            guard(&[app])?;
            Ok(app)
        };
        let no_app = |command: &str| match app {
            Some(_) => Err(UsageError(format!("{command} takes no app; run hotswap {command}"))),
            None => Ok(()),
        };
        let account = |name: AccountName| AccountRef::Name(name.to_string());
        let action = match command {
            Command::List { json } => Ok(snapshot(View::List { json })),
            Command::Use { name } => send(Request::AccountsUse {
                app: needs_app("use <name>")?.into(),
                account: account(name),
                environment: environment(),
            }),
            Command::Next => send(Request::AccountsNext {
                app: needs_app("next")?.into(),
                environment: environment(),
            }),
            Command::Reserve { name, state } => send(Request::AccountsSetReserve {
                app: needs_app("reserve <name> [on|off]")?.into(),
                account: account(name),
                on: state.is_none_or(OnOff::is_on),
                environment: environment(),
            }),
            Command::Rename { old, new } => send(Request::AccountsRename {
                app: needs_app("rename <old> <new>")?.into(),
                account: account(old),
                new_name: new.to_string(),
                environment: environment(),
            }),
            Command::Remove { name } => send(Request::AccountsRemove {
                app: needs_app("remove <name>")?.into(),
                account: account(name),
                environment: environment(),
            }),
            Command::Reset { name, what } => {
                let (app, notes) = reset_app(app, guard)?;
                let action = reset(app, &name, what, environment())?;
                return Ok(Parsed { action, notes });
            }
            Command::Login => Ok(Action::SignIn(needs_app("login")?)),
            Command::Auto { state } => auto(app, state),
            Command::Debug { log, set } => {
                no_app("debug")?;
                Ok(debug(log, set))
            }
            Command::Install { no_auto, no_service } => {
                no_app("install")?;
                Ok(Action::Install(InstallOptions { no_auto, no_service }))
            }
            Command::Uninstall { purge } => {
                no_app("uninstall")?;
                Ok(Action::Uninstall { purge })
            }
            Command::Doctor => {
                no_app("doctor")?;
                Ok(Action::Doctor)
            }
            Command::Remote { command, session } => remote(app, command, session),
            Command::Init { shell } => {
                no_app("init")?;
                Ok(Action::Init(shell.shell()))
            }
            Command::Help => Ok(Action::Print(HELP.to_owned())),
            Command::Daemon => {
                no_app("daemon")?;
                Ok(Action::Daemon)
            }
            Command::Hook { args } => Ok(Action::Hook(args)),
            Command::Api {
                command: ApiCommand::Endpoint { start },
            } => {
                no_app("api endpoint")?;
                Ok(Action::Endpoint { start })
            }
        }?;
        Ok(action.into())
    }
}

/// `path` from `cwd`, without `.` and `..`: Claude Code keys a trusted folder by its plain path, so `remote new
/// .` must name the folder itself.
fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for component in cwd.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            component => plain.push(component),
        }
    }
    plain
}

/// `remote` and its commands, which take only `claude-code` as their app. Folders are made absolute here,
/// from the folder the command runs in.
fn remote(app: Option<App>, command: Option<RemoteCommand>, session: Option<String>) -> Result<Action, UsageError> {
    if app.is_some_and(|app| app != App::ClaudeCode) {
        return Err(UsageError(String::from("remote works only with claude-code")));
    }
    let selector = |session: String| match session.as_str() {
        "all" => SessionSelector::All,
        _ => SessionSelector::Named { name: session },
    };
    let cwd = std::env::current_dir().ok();
    let absolute = |path: PathBuf| cwd.as_ref().map_or_else(|| path.clone(), |cwd| absolute(cwd, &path));
    let caller_pid = Some(std::process::id());
    let action = match (command, session) {
        (None, None) => RemoteAction::Status,
        (None, Some(session)) => RemoteAction::On(Request::RemoteOn {
            sessions: Some(selector(session)),
            host_sessions: Vec::new(),
        }),
        (
            Some(RemoteCommand::Setup {
                name,
                folder,
                mode,
                title,
            }),
            _,
        ) => RemoteAction::Setup(Request::RemoteSetup {
            account: name,
            folder: folder.map(|folder| absolute(folder).display().to_string()),
            mode,
            title,
            cwd: cwd.as_ref().map(|cwd| cwd.display().to_string()),
            confirm_unreserved: false,
            after_sign_in: false,
        }),
        (Some(RemoteCommand::New { folder, title }), _) => {
            let shown = folder.display().to_string();
            RemoteAction::New {
                request: Request::RemoteNew {
                    folder: absolute(folder).display().to_string(),
                    title,
                },
                folder: shown,
            }
        }
        (Some(RemoteCommand::Off { session }), _) => RemoteAction::Off(Request::RemoteOff {
            stop: session.is_none(),
            sessions: Some(session.map_or(SessionSelector::All, selector)),
            host_sessions: Vec::new(),
            caller_pid,
        }),
        (Some(RemoteCommand::Attach { session, queued }), _) => {
            RemoteAction::Attach(Request::RemoteAttach { session, queued })
        }
        (Some(RemoteCommand::Remove), _) => RemoteAction::Remove(Request::RemoteRemove { caller_pid }),
    };
    Ok(Action::Remote(action))
}

/// The word after `reset` that shows the resets instead of spending one.
const RESET_LIST: &str = "list";

/// The snapshot `list` and `reset list` draw, with usage read fresh.
fn snapshot(app: Option<App>, environment: Option<Environment>) -> Request {
    Request::AccountsList {
        apps: app.map(|app| vec![app.into()]),
        refresh: true,
        environment,
    }
}

/// `reset`: spends one of an account's resets, or with `list`, which is no account's name, shows them.
/// Without an app, the daemon finds the one the account is saved for.
fn reset(
    app: Option<App>,
    name: &str,
    what: Option<String>,
    environment: Option<Environment>,
) -> Result<Action, UsageError> {
    if name == RESET_LIST {
        let name = what.map(|name| account_name(&name)).transpose()?;
        return Ok(Action::Send {
            request: snapshot(app, environment),
            view: View::ResetList {
                name: name.map(|name| name.to_string()),
            },
        });
    }
    let name = account_name(name)?;
    let (kind, reset_id) = reset_named(what);
    Ok(Action::Send {
        request: Request::AccountsReset {
            app: app.map(Into::into),
            account: AccountRef::Name(name.to_string()),
            kind,
            reset_id,
            environment,
        },
        view: View::Reset { name: name.to_string() },
    })
}

/// The app `reset` acts on, and the absent apps the guard left out, as notes. Without an app the daemon picks
/// among the apps that spend resets, so an absent one is left out here, and the one left is named so the
/// daemon can't pick the absent one.
fn reset_app(
    app: Option<App>,
    guard: impl Fn(&[App]) -> Result<Guarded, Refused>,
) -> Result<(Option<App>, Vec<String>), Refused> {
    let spenders: Vec<App> = App::ALL.into_iter().filter(|app| app.spends_resets()).collect();
    let guarded = guard(app.as_ref().map_or(spenders.as_slice(), std::slice::from_ref))?;
    let app = match (app, guarded.apps.as_slice()) {
        (None, [only]) if !guarded.skipped.is_empty() => Some(*only),
        (app, _) => app,
    };
    Ok((app, guarded.skipped))
}

/// What `reset` spends: the kind named, else the reset with that id, else a full reset. The request always
/// names it, so the daemon never chooses another kind.
fn reset_named(what: Option<String>) -> (Option<ResetKind>, Option<String>) {
    match what {
        None => (Some(ResetKind::Full), None),
        Some(what) => match kind_named(&what) {
            Some(kind) => (Some(kind), None),
            None => (None, Some(what)),
        },
    }
}

/// A name a command was given, checked as a name.
fn account_name(name: &str) -> Result<AccountName, UsageError> {
    AccountName::new(name).map_err(|error| UsageError(format!("{error}; run hotswap help")))
}

/// A command's usage, for one that needs an app.
fn app_usage(usage: &str) -> UsageError {
    UsageError(format!("usage: hotswap <app> {usage}, where <app> is {APPS}"))
}

/// `auto`: shows the settings, or sets the default or one app's setting. Only an app can follow the
/// default.
fn auto(app: Option<App>, state: Option<AutoState>) -> Result<Action, UsageError> {
    let request = match (app, state) {
        // Only showing needs this check here; setting it, the daemon refuses as for any client.
        (Some(app), None) if !app.auto_swaps() => {
            return Err(UsageError(SettingsError::NoAutoSwap(app).to_string()));
        }
        (_, None) => Request::SettingsGet,
        (None, Some(AutoState::Default)) => return Err(app_usage("auto [on|off|default]")),
        (app, Some(state)) => Request::SettingsSetAutoSwap {
            app: app.map(Into::into),
            value: state.setting(),
        },
    };
    Ok(Action::Send {
        request,
        view: View::AutoSwap,
    })
}

/// `debug`: shows the debug settings, or sets detailed logging or the early-switch override.
fn debug(log: Option<OnOff>, set: Option<DebugSet>) -> Action {
    let request = match (set, log) {
        (Some(DebugSet::Early { value }), _) => Request::SettingsSetDebug {
            log: None,
            early_switch: Some(value.0),
        },
        (None, Some(log)) => Request::SettingsSetDebug {
            log: Some(log.is_on()),
            early_switch: None,
        },
        (None, None) => Request::SettingsGet,
    };
    Action::Send {
        request,
        view: View::Debug,
    }
}

/// One line for a parse error. A word that is neither an app nor a command says to run `hotswap help`.
fn describe(error: &clap::Error) -> String {
    let context = |kind| match error.get(kind) {
        Some(ContextValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let unknown = |word: Option<&str>| format!("unknown command {}; run hotswap help", word.unwrap_or_default());
    match error.kind() {
        ErrorKind::InvalidSubcommand => unknown(context(ContextKind::InvalidSubcommand)),
        ErrorKind::UnknownArgument if context(ContextKind::InvalidArg).is_some_and(|word| !word.starts_with('-')) => {
            unknown(context(ContextKind::InvalidArg))
        }
        ErrorKind::InvalidValue if context(ContextKind::InvalidArg) == Some("[APP]") => {
            unknown(context(ContextKind::InvalidValue))
        }
        _ => {
            // clap's first paragraph says what is wrong; the rest is usage, which `hotswap help` has.
            let rendered = error.render().to_string();
            let first = rendered.split("\n\n").next().unwrap_or_default();
            let message = first.strip_prefix("error: ").unwrap_or(first);
            format!(
                "{}; run hotswap help",
                message.split_whitespace().collect::<Vec<_>>().join(" ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::accounts as api;

    use super::*;

    fn args(line: &str) -> impl Iterator<Item = &str> {
        std::iter::once("hotswap").chain(line.split_whitespace())
    }

    /// Every app is installed.
    fn installed(_: App) -> Option<String> {
        None
    }

    /// Codex isn't installed; the other apps are.
    fn without_codex(app: App) -> Option<String> {
        (app == App::Codex).then(|| String::from("codex isn't installed"))
    }

    fn action(line: &str) -> Action {
        parse(args(line), &Environment::default(), &installed).unwrap().action
    }

    fn error(line: &str) -> String {
        parse(args(line), &Environment::default(), &installed)
            .unwrap_err()
            .to_string()
    }

    fn sent(line: &str) -> (Request, View) {
        match action(line) {
            Action::Send { request, view } => (request, view),
            other => panic!("expected a request for {line:?}, got {other:?}"),
        }
    }

    fn request(line: &str) -> Request {
        sent(line).0
    }

    fn name(name: &str) -> AccountRef {
        AccountRef::Name(name.into())
    }

    #[test]
    fn a_folder_argument_loses_its_dots() {
        let cwd = Path::new("/u/work");
        assert_eq!(absolute(cwd, Path::new(".")), PathBuf::from("/u/work"));
        assert_eq!(absolute(cwd, Path::new("../x/./y")), PathBuf::from("/u/x/y"));
        assert_eq!(absolute(cwd, Path::new("/abs")), PathBuf::from("/abs"));
    }

    #[test]
    fn an_app_comes_before_its_command() {
        assert!(matches!(
            request("codex use work"),
            Request::AccountsUse { app: api::App::Codex, account, .. } if account == name("work")
        ));
        assert!(matches!(
            request("claude-code next"),
            Request::AccountsNext {
                app: api::App::ClaudeCode,
                ..
            }
        ));
        assert!(matches!(
            request("claude-desktop rename a b"),
            Request::AccountsRename { app: api::App::ClaudeDesktop, account, new_name, .. }
                if account == name("a") && new_name == "b"
        ));
        assert!(matches!(
            request("codex remove old"),
            Request::AccountsRemove { app: api::App::Codex, account, .. } if account == name("old")
        ));
    }

    #[test]
    fn list_reads_usage_for_an_optional_app_and_shows_it_as_asked() {
        assert_eq!(
            sent("list"),
            (
                Request::AccountsList {
                    apps: None,
                    refresh: true,
                    environment: Some(Environment::default()),
                },
                View::List { json: false }
            )
        );
        assert_eq!(sent("list --json").1, View::List { json: true });
        assert!(matches!(
            request("codex list --json"),
            Request::AccountsList { apps: Some(apps), refresh: true, .. } if apps == [api::App::Codex]
        ));
    }

    #[test]
    fn list_has_no_verbose_view() {
        for line in ["list -v", "list --verbose", "codex list -v"] {
            assert!(error(line).ends_with("; run hotswap help"), "{line}");
        }
    }

    #[test]
    fn an_app_alone_lists_it_and_all_means_every_app() {
        assert!(matches!(
            sent("claude-code"),
            (
                Request::AccountsList { apps: Some(apps), .. },
                View::List { json: false }
            ) if apps == [api::App::ClaudeCode]
        ));
        assert!(matches!(request("all"), Request::AccountsList { apps: None, .. }));
        assert!(matches!(request("all list"), Request::AccountsList { apps: None, .. }));
    }

    #[test]
    fn help_needs_no_daemon_and_nothing_at_all_shows_it_too() {
        for line in ["help", "", "--help", "-h", "codex help"] {
            assert!(matches!(action(line), Action::Print(text) if text == HELP), "{line:?}");
        }
    }

    #[test]
    fn the_readme_shows_the_help_word_for_word() {
        let readme = include_str!("../../../README.md");
        let commands = &readme[readme.find("## Commands").unwrap()..];
        let block = &commands[commands.find("```\n").unwrap() + 4..];
        let block = &block[..block.find("```").unwrap()];
        assert_eq!(block, HELP);
    }

    #[test]
    fn the_help_has_one_line_per_command_and_hides_the_internal_ones() {
        for command in [
            "list [--json]",
            "<app> use <name>",
            "<app> next",
            "<app> reserve <name> [on|off]",
            "<app> rename <old> <new>",
            "<app> remove <name>",
            "[app] reset <name> [<kind|id>]",
            "[app] reset list [<name>]",
            "<app> login",
            "auto [on|off]",
            "<app> auto [on|off|default]",
            "debug [on|off]",
            "install [--no-auto] [--no-service]",
            "uninstall [--purge]",
            "doctor",
            "help",
        ] {
            assert_eq!(
                HELP.lines()
                    .filter(|line| line.trim_start().starts_with(command))
                    .count(),
                1,
                "{command}"
            );
        }
        for hidden in ["daemon", "hook", "debug early", "api"] {
            assert!(
                !HELP.lines().any(|line| line.trim_start().starts_with(hidden)),
                "{hidden}"
            );
        }
    }

    #[test]
    fn reserve_turns_on_unless_told_off() {
        assert!(matches!(
            request("codex reserve spare"),
            Request::AccountsSetReserve { on: true, .. }
        ));
        assert!(matches!(
            request("codex reserve spare on"),
            Request::AccountsSetReserve { on: true, .. }
        ));
        assert!(matches!(
            request("codex reserve spare off"),
            Request::AccountsSetReserve { on: false, .. }
        ));
    }

    #[test]
    fn auto_without_an_app_sets_the_default_and_with_one_sets_that_app() {
        assert_eq!(sent("auto"), (Request::SettingsGet, View::AutoSwap));
        assert_eq!(
            request("auto off"),
            Request::SettingsSetAutoSwap {
                app: None,
                value: AutoSwapSetting::Off
            }
        );
        assert_eq!(
            request("all auto on"),
            Request::SettingsSetAutoSwap {
                app: None,
                value: AutoSwapSetting::On
            }
        );
        assert_eq!(
            sent("codex auto default"),
            (
                Request::SettingsSetAutoSwap {
                    app: Some(api::App::Codex),
                    value: AutoSwapSetting::Default
                },
                View::AutoSwap
            )
        );
        assert_eq!(request("claude-code auto"), Request::SettingsGet);
        assert!(error("auto default").starts_with("usage: hotswap <app> auto [on|off|default],"));
    }

    #[test]
    fn showing_the_desktop_apps_auto_swap_is_refused() {
        assert_eq!(
            error("claude-desktop auto"),
            "claude-desktop can't switch on its own, because it has no usage-limit hook"
        );
        assert_eq!(
            request("claude-desktop auto off"),
            Request::SettingsSetAutoSwap {
                app: Some(api::App::ClaudeDesktop),
                value: AutoSwapSetting::Off
            }
        );
    }

    #[test]
    fn debug_sets_logging_and_the_hidden_early_switch() {
        assert_eq!(sent("debug"), (Request::SettingsGet, View::Debug));
        assert_eq!(
            sent("debug on"),
            (
                Request::SettingsSetDebug {
                    log: Some(true),
                    early_switch: None
                },
                View::Debug
            )
        );
        for (line, early_switch) in [
            ("debug early 70", EarlySwitch::Percent { percent: 70 }),
            ("debug early off", EarlySwitch::Off),
            ("debug early default", EarlySwitch::Default),
        ] {
            assert_eq!(
                request(line),
                Request::SettingsSetDebug {
                    log: None,
                    early_switch: Some(early_switch)
                },
                "{line}"
            );
        }
        assert!(error("debug early 40").contains("expected 50 to 99, off, or default"));
        assert_eq!(error("codex debug"), "debug takes no app; run hotswap debug");
    }

    #[test]
    fn requests_that_depend_on_where_the_apps_run_carry_the_environment() {
        let environment = Environment {
            set_variables: vec!["ANTHROPIC_API_KEY".into()],
        };
        for line in [
            "list",
            "claude-code",
            "claude-code use work",
            "claude-code next",
            "claude-code reserve work",
            "claude-code rename work job",
            "claude-code remove work",
            "reset work",
        ] {
            let Ok(Parsed {
                action: Action::Send { request, .. },
                ..
            }) = parse(args(line), &environment, &installed)
            else {
                panic!("expected a request for {line:?}");
            };
            let carried = match request {
                Request::AccountsList { environment, .. }
                | Request::AccountsUse { environment, .. }
                | Request::AccountsNext { environment, .. }
                | Request::AccountsSetReserve { environment, .. }
                | Request::AccountsRename { environment, .. }
                | Request::AccountsRemove { environment, .. }
                | Request::AccountsReset { environment, .. } => environment,
                other => panic!("{line:?}: {other:?}"),
            };
            assert_eq!(carried.as_ref(), Some(&environment), "{line:?}");
        }
    }

    #[test]
    fn reset_asks_for_a_full_reset_unless_it_names_a_kind_or_an_id() {
        assert_eq!(
            sent("reset work"),
            (
                Request::AccountsReset {
                    app: None,
                    account: name("work"),
                    kind: Some(api::ResetKind::Full),
                    reset_id: None,
                    environment: Some(Environment::default()),
                },
                View::Reset { name: "work".into() }
            )
        );
        for (line, kind) in [
            ("reset work fable", api::ResetKind::Fable),
            ("reset work Fable", api::ResetKind::Fable),
            ("reset work 5-hour", api::ResetKind::FiveHour),
            ("reset work weekly", api::ResetKind::Weekly),
            ("reset work full", api::ResetKind::Full),
        ] {
            assert!(
                matches!(request(line), Request::AccountsReset { kind: Some(asked), reset_id: None, .. } if asked == kind),
                "{line}"
            );
        }
        assert!(matches!(
            request("codex reset work c1"),
            Request::AccountsReset { app: Some(api::App::Codex), kind: None, reset_id: Some(id), .. } if id == "c1"
        ));
        assert!(matches!(
            request("all reset work"),
            Request::AccountsReset { app: None, .. }
        ));
        assert!(error("reset").ends_with("; run hotswap help"));
        assert!(error("reset bad/name").ends_with("; run hotswap help"));
    }

    #[test]
    fn reset_list_shows_the_snapshots_resets_of_every_account_or_one() {
        assert_eq!(
            sent("reset list"),
            (
                Request::AccountsList {
                    apps: None,
                    refresh: true,
                    environment: Some(Environment::default()),
                },
                View::ResetList { name: None }
            )
        );
        assert!(matches!(
            sent("codex reset list work"),
            (Request::AccountsList { apps: Some(apps), .. }, View::ResetList { name: Some(name) })
                if apps == [api::App::Codex] && name == "work"
        ));
        assert!(error("reset list bad/name").ends_with("; run hotswap help"));
    }

    #[test]
    fn login_signs_in_from_this_process() {
        assert!(matches!(action("codex login"), Action::SignIn(App::Codex)));
    }

    /// The command a line parses to.
    fn command(line: &str) -> Command {
        Args::try_parse_from(args(line)).unwrap().command.unwrap()
    }

    #[test]
    fn only_commands_on_the_apps_live_login_need_the_app_installed() {
        for line in [
            "codex use work",
            "codex next",
            "codex reset work",
            "reset work fable",
            "codex login",
        ] {
            assert_eq!(command(line).reach(), Reach::LiveLogin, "{line}");
        }
        for line in [
            "list",
            "codex reserve work",
            "codex rename work job",
            "codex remove work",
            "codex reset list",
            "reset list work",
            "codex auto off",
            "auto",
        ] {
            assert_eq!(command(line).reach(), Reach::Records, "{line}");
        }
        for line in [
            "debug",
            "install",
            "uninstall",
            "doctor",
            "remote",
            "claude-code remote off",
            "init zsh",
            "help",
            "daemon",
            "hook codex stop",
            "api endpoint",
        ] {
            assert_eq!(command(line).reach(), Reach::NoApp, "{line}");
        }
    }

    fn parsed(line: &str, absence: &dyn Fn(App) -> Option<String>) -> Result<Parsed, Refused> {
        parse(args(line), &Environment::default(), absence)
    }

    #[test]
    fn a_command_on_an_absent_apps_live_login_is_refused_before_it_sends_anything() {
        for line in ["codex use work", "codex next", "codex reset work", "codex login"] {
            assert_eq!(
                parsed(line, &without_codex).unwrap_err(),
                Refused::NotInstalled(vec![String::from("codex isn't installed")]),
                "{line}"
            );
        }
        assert!(parsed("claude-code use work", &without_codex).is_ok());
    }

    #[test]
    fn a_command_on_an_absent_apps_records_runs() {
        for line in [
            "codex reserve work",
            "codex rename work job",
            "codex remove work",
            "codex reset list",
            "codex auto off",
            "codex",
            "codex list",
        ] {
            let parsed = parsed(line, &without_codex).unwrap();
            assert!(matches!(parsed.action, Action::Send { .. }), "{line}");
            assert!(parsed.notes.is_empty(), "{line}");
        }
    }

    #[test]
    fn reset_without_an_app_leaves_out_an_absent_one_and_names_the_one_left() {
        let parsed = parsed("reset work", &without_codex).unwrap();
        assert_eq!(parsed.notes, ["codex isn't installed"]);
        assert!(matches!(
            parsed.action,
            Action::Send {
                request: Request::AccountsReset {
                    app: Some(api::App::ClaudeCode),
                    ..
                },
                ..
            }
        ));

        let neither = |app: App| Some(format!("{app} isn't installed"));
        assert_eq!(
            parse(args("reset work"), &Environment::default(), &neither).unwrap_err(),
            Refused::NotInstalled(vec![
                String::from("claude-code isn't installed"),
                String::from("codex isn't installed"),
            ])
        );
        // The desktop app spends no resets, so its absence changes nothing here.
        let without_desktop = |app: App| (app == App::ClaudeDesktop).then(|| String::from("not here"));
        let parsed = parse(args("reset work"), &Environment::default(), &without_desktop).unwrap();
        assert_eq!(parsed.notes, Vec::<String>::new());
        assert!(matches!(
            parsed.action,
            Action::Send {
                request: Request::AccountsReset { app: None, .. },
                ..
            }
        ));
    }

    #[test]
    fn install_uninstall_and_doctor_take_their_flags_and_no_app() {
        assert!(matches!(
            action("install"),
            Action::Install(InstallOptions {
                no_auto: false,
                no_service: false
            })
        ));
        assert!(matches!(
            action("install --no-auto --no-service"),
            Action::Install(InstallOptions {
                no_auto: true,
                no_service: true
            })
        ));
        assert!(matches!(action("uninstall"), Action::Uninstall { purge: false }));
        assert!(matches!(action("uninstall --purge"), Action::Uninstall { purge: true }));
        assert!(matches!(action("doctor"), Action::Doctor));
        assert_eq!(error("codex doctor"), "doctor takes no app; run hotswap doctor");
    }

    #[test]
    fn the_hidden_commands_parse() {
        assert!(matches!(action("daemon"), Action::Daemon));
        assert!(matches!(
            action("hook claude-code Stop --odd"),
            Action::Hook(args) if args == ["claude-code", "Stop", "--odd"]
        ));
        assert!(matches!(action("hook"), Action::Hook(args) if args.is_empty()));
        assert!(matches!(action("api endpoint"), Action::Endpoint { start: false }));
        assert!(matches!(
            action("api endpoint --start"),
            Action::Endpoint { start: true }
        ));
    }

    #[test]
    fn a_command_that_needs_an_app_says_so_and_names_the_apps() {
        assert_eq!(
            error("use work"),
            "usage: hotswap <app> use <name>, where <app> is claude-code, claude-desktop, or codex"
        );
        assert!(error("all next").starts_with("usage: hotswap <app> next,"));
        assert!(error("login").starts_with("usage: hotswap <app> login,"));
    }

    #[test]
    fn an_unknown_word_says_to_run_help() {
        assert_eq!(error("frobnicate"), "unknown command frobnicate; run hotswap help");
        assert_eq!(
            error("codex frobnicate"),
            "unknown command frobnicate; run hotswap help"
        );
        assert_eq!(
            error("list --bogus"),
            "unexpected argument '--bogus' found; run hotswap help"
        );
    }

    #[test]
    fn other_parse_errors_are_one_line() {
        for line in [
            "codex use",
            "codex use a b",
            "codex rename a",
            "codex use bad/name",
            "codex reserve a maybe",
        ] {
            let message = error(line);
            assert!(!message.contains('\n'), "{line:?}: {message:?}");
            assert!(message.ends_with("; run hotswap help"), "{line:?}: {message:?}");
        }
    }
}
