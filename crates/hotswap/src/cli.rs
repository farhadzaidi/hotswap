//! The command line, `hotswap [app] <command>`, turned into what the binary does.

use std::ffi::OsString;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Parser, Subcommand, ValueEnum};
use hotswap_core::installed::{self, Guarded, Reach};
use hotswap_core::model::{AccountName, App, InvalidName};
use hotswap_core::output::reset::kind_named;
use hotswap_core::settings::{EARLY_SWITCH_RANGE, SettingsError};
use hotswap_protocol::accounts::ResetKind;
use hotswap_protocol::request::{AccountRef, Environment, Request};
use hotswap_protocol::settings::{AutoSwapSetting, EarlySwitch};
use thiserror::Error;

/// The help. It follows the command table and leaves out the hidden commands and the debug overrides.
pub const HELP: &str = "\
hotswap keeps several accounts for Claude Code, the Claude desktop app, and Codex, and switches between them.

Usage: hotswap [app] <command>

  list [--json]                   Show your saved accounts, their usage, and banked resets.
  <app> use <name>                Switch to <name>.
  <app> next                      Switch to the account with the most room.
  <app> rename <old> <new>        Rename an account.
  <app> remove <name>             Remove a saved account.
  [app] reset <name> [<kind|id>]  Spend one of <name>'s banked resets: a full one, or the kind
                                  (5-hour, weekly, fable) or id given.
  [app] reset list [<name>]       Show each account's banked resets.
  <app> login                     Sign in to another account and save it.
  auto [on|off]                   Show or set auto-swap: switching on its own near a usage limit.
  <app> auto [on|off|default]     The same for one app; default follows the setting above.
  debug [on|off]                  Show or set detailed logging.
  install [--no-auto]             Set up the hooks and the background service. --no-auto starts
                                  with auto-swap off.
  uninstall [--purge]             Remove hotswap and everything it set up. --purge also deletes
                                  your saved accounts.
  doctor                          Check the setup.
  help                            Show the commands.
  --version                       Show hotswap's version.

Apps: claude-code, claude-desktop, codex. Without an app, a command acts on every app.
hotswap <app> alone lists that app.
";

const APPS: &str = "claude-code, claude-desktop, or codex";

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
) -> Result<Action, Refused>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    match Args::try_parse_from(args) {
        Ok(args) => args.action(environment, absence),
        // Help and the version are what was asked for, not errors.
        Err(error) if matches!(error.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            Ok(Action::Print(error.render().to_string()))
        }
        Err(error) => Err(UsageError(describe(&error)).into()),
    }
}

#[derive(Parser)]
#[command(
    name = "hotswap",
    // `--version` and `-V` print `hotswap <version>`, which the install scripts and the formula read.
    version,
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
    /// Rename an account.
    Rename {
        #[arg(value_name = "old")]
        old: AccountName,
        #[arg(value_name = "new")]
        new: AccountName,
    },
    /// Remove a saved account.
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
    /// Remove hotswap and everything it set up.
    Uninstall {
        /// Also delete the saved accounts and hotswap's files.
        #[arg(long)]
        purge: bool,
    },
    /// Check the setup.
    Doctor,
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
            Command::List { .. } | Command::Rename { .. } | Command::Remove { .. } | Command::Auto { .. } => {
                Reach::Records
            }
            // A hook runs from its app, so the app is there.
            Command::Debug { .. }
            | Command::Install { .. }
            | Command::Uninstall { .. }
            | Command::Doctor
            | Command::Help
            | Command::Daemon
            | Command::Hook { .. }
            | Command::Api { .. } => Reach::NoApp,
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
    fn action(self, environment: &Environment, absence: &dyn Fn(App) -> Option<String>) -> Result<Action, Refused> {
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
            return Ok(match self.app {
                Some(_) => snapshot(View::List { json: false }),
                None => Action::Print(HELP.to_owned()),
            });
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
                let app = reset_app(app, guard)?;
                Ok(reset(app, &name, what, environment())?)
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
        Ok(action)
    }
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

/// The app `reset` acts on. Without an app the daemon picks
/// among the apps that spend resets, so an absent one is left out here, and the one left is named so the
/// daemon can't pick the absent one.
fn reset_app(app: Option<App>, guard: impl Fn(&[App]) -> Result<Guarded, Refused>) -> Result<Option<App>, Refused> {
    let spenders: Vec<App> = App::ALL.into_iter().filter(|app| app.spends_resets()).collect();
    let guarded = guard(app.as_ref().map_or(spenders.as_slice(), std::slice::from_ref))?;
    let app = match (app, guarded.apps.as_slice()) {
        (None, [only]) if !guarded.skipped.is_empty() => Some(*only),
        (app, _) => app,
    };
    Ok(app)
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
    AccountName::new(name).map_err(|error| UsageError(error.to_string()))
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

/// The name a parse error found invalid, as the name's own check said it.
fn invalid_name(error: &clap::Error) -> Option<&InvalidName> {
    std::error::Error::source(error)?.downcast_ref::<InvalidName>()
}

/// The help's usage for the command a parse error is about, as `usage: hotswap <app> rename <old> <new>`.
fn usage_of(error: &clap::Error) -> Option<String> {
    let Some(ContextValue::StyledStr(usage)) = error.get(ContextKind::Usage) else {
        return None;
    };
    // clap's usage names the command after the program and any app; the help has the full form.
    let usage = usage.to_string();
    let command = usage
        .split_whitespace()
        .skip_while(|word| *word != "hotswap")
        .skip(1)
        .find(|word| !word.starts_with(['[', '<']))?;
    HELP.lines()
        .map(|line| line.trim_start().split("  ").next().unwrap_or_default())
        .find(|form| {
            let bare = form
                .strip_prefix("<app> ")
                .or_else(|| form.strip_prefix("[app] "))
                .unwrap_or(form);
            bare.split_whitespace().next() == Some(command)
        })
        .map(|form| format!("usage: hotswap {form}"))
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
        ErrorKind::UnknownArgument => match context(ContextKind::InvalidArg) {
            Some(option) if option.starts_with('-') => format!("unknown option {option}; run hotswap help"),
            word => unknown(word),
        },
        ErrorKind::InvalidValue if context(ContextKind::InvalidArg) == Some("[APP]") => {
            unknown(context(ContextKind::InvalidValue))
        }
        // A bad name says what a name may hold, which is all there is to fix.
        ErrorKind::ValueValidation if let Some(invalid) = invalid_name(error) => invalid.to_string(),
        ErrorKind::MissingRequiredArgument if let Some(usage) = usage_of(error) => usage,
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
        parse(args(line), &Environment::default(), &installed).unwrap()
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
    fn version_needs_no_daemon_and_names_the_crate_version() {
        for line in ["--version", "-V", "codex --version"] {
            assert!(
                matches!(action(line), Action::Print(text) if text == concat!("hotswap ", env!("CARGO_PKG_VERSION"), "\n")),
                "{line:?}"
            );
        }
    }

    /// The text of an HTML fragment: its tags dropped and its entities decoded.
    fn html_text(html: &str) -> String {
        let mut text = String::new();
        let mut in_tag = false;
        for c in html.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&#x27;", "'")
            .replace("&quot;", "\"")
            .replace("&amp;", "&")
    }

    #[test]
    fn the_sites_commands_section_lists_exactly_the_commands_in_the_help() {
        let page = include_str!("../../../site/index.html");
        let start = page.find(r#"id="commands""#).expect("the page has a Commands section");
        let section = &page[start..];
        let section = &section[..section.find("</main>").expect("the section ends the page's main part")];

        // A command's row starts two spaces in; its description's later lines start further in.
        let mut in_help: Vec<String> = HELP
            .lines()
            .filter_map(|line| line.strip_prefix("  "))
            .filter(|row| !row.starts_with(' '))
            .map(|row| format!("hotswap {}", row.split("  ").next().unwrap_or_default()))
            .collect();
        // Every <dt>, with or without attributes; no other tag's name starts with dt.
        let mut on_site: Vec<String> = section
            .split("<dt")
            .skip(1)
            .map(|entry| {
                let entry = &entry[entry.find('>').expect("each <dt> tag is closed") + 1..];
                html_text(&entry[..entry.find("</dt>").expect("each <dt> is closed")])
            })
            .collect();
        in_help.sort();
        on_site.sort();
        // The first and last rows, so a parse that finds nothing can't pass.
        assert!(in_help.contains(&String::from("hotswap list [--json]")), "{in_help:?}");
        assert!(in_help.contains(&String::from("hotswap --version")), "{in_help:?}");
        assert_eq!(
            on_site, in_help,
            "site/index.html's Commands section and the help list different commands"
        );

        let apps = HELP.lines().find_map(|line| line.strip_prefix("Apps: ")).unwrap();
        let apps = &apps[..apps.find('.').unwrap()];
        for app in apps.split(", ") {
            assert!(section.contains(&format!("<code>{app}</code>")), "{app}");
        }
    }

    #[test]
    fn the_help_has_one_line_per_command_and_hides_the_internal_ones() {
        for command in [
            "list [--json]",
            "<app> use <name>",
            "<app> next",
            "<app> rename <old> <new>",
            "<app> remove <name>",
            "[app] reset <name> [<kind|id>]",
            "[app] reset list [<name>]",
            "<app> login",
            "auto [on|off]",
            "<app> auto [on|off|default]",
            "debug [on|off]",
            "install [--no-auto]",
            "uninstall [--purge]",
            "doctor",
            "help",
            "--version",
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
        // The sandbox's flag and the app list's alias work, but nobody needs to read about them.
        assert!(!HELP.contains("--no-service"));
        assert!(!HELP.contains(" all"));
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
            "claude-desktop has no auto-swap; switch it by hand with hotswap claude-desktop next"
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
            "claude-code rename work job",
            "claude-code remove work",
            "reset work",
        ] {
            let Ok(Action::Send { request, .. }) = parse(args(line), &environment, &installed) else {
                panic!("expected a request for {line:?}");
            };
            let carried = match request {
                Request::AccountsList { environment, .. }
                | Request::AccountsUse { environment, .. }
                | Request::AccountsNext { environment, .. }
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
        assert_eq!(error("reset"), "usage: hotswap [app] reset <name> [<kind|id>]");
        assert_eq!(
            error("reset bad/name"),
            "bad/name isn't a valid account name: use only letters, digits, '.', '_', and '-'"
        );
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
        assert_eq!(
            error("reset list bad/name"),
            "bad/name isn't a valid account name: use only letters, digits, '.', '_', and '-'"
        );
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
            "help",
            "daemon",
            "hook codex stop",
            "api endpoint",
        ] {
            assert_eq!(command(line).reach(), Reach::NoApp, "{line}");
        }
    }

    fn parsed(line: &str, absence: &dyn Fn(App) -> Option<String>) -> Result<Action, Refused> {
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
            "codex rename work job",
            "codex remove work",
            "codex reset list",
            "codex auto off",
            "codex",
            "codex list",
        ] {
            assert!(
                matches!(parsed(line, &without_codex), Ok(Action::Send { .. })),
                "{line}"
            );
        }
    }

    #[test]
    fn reset_without_an_app_leaves_out_an_absent_one_and_names_the_one_left() {
        // The absent app goes unmentioned: the command didn't ask about it.
        assert!(matches!(
            parsed("reset work", &without_codex).unwrap(),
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
        assert!(matches!(
            parse(args("reset work"), &Environment::default(), &without_desktop).unwrap(),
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
        assert_eq!(error("list --bogus"), "unknown option --bogus; run hotswap help");
    }

    #[test]
    fn a_missing_argument_shows_the_commands_usage_and_a_bad_name_what_a_name_may_hold() {
        assert_eq!(error("codex use"), "usage: hotswap <app> use <name>");
        assert_eq!(error("codex rename a"), "usage: hotswap <app> rename <old> <new>");
        assert_eq!(
            error("codex use bad/name"),
            "bad/name isn't a valid account name: use only letters, digits, '.', '_', and '-'"
        );
    }

    #[test]
    fn other_parse_errors_are_one_line_that_says_to_run_help() {
        for line in ["codex use a b", "codex auto maybe"] {
            let message = error(line);
            assert!(!message.contains('\n'), "{line:?}: {message:?}");
            assert!(message.ends_with("; run hotswap help"), "{line:?}: {message:?}");
        }
    }
}
