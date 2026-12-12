//! What `install` and `uninstall` print: what each did, in the order it did it, and after `install` the
//! one-time steps left.

use hotswap_protocol::accounts::{ActiveAccount, AppEntry};

use crate::model::App;
use crate::output::messages::{approve_codex_hook, enable_linger};
use crate::output::{absence, app_name};

/// What `install` did and found.
pub struct Installed<'a> {
    /// The hook files it wrote, as shown.
    pub hook_files: Vec<String>,
    /// It installed the background service, rather than leaving it alone.
    pub service: bool,
    /// It turned the auto-swap default off.
    pub auto_swap_off: bool,
    /// Each app's active login, which it saved when it could, and its setup problem.
    pub apps: &'a [AppEntry],
    /// The apps whose command it looked for and didn't find.
    pub commands_not_found: Vec<App>,
    /// The install folder, as shown, when it isn't on `PATH`.
    pub missing_from_path: Option<String>,
    pub codex_hook_approved: bool,
    /// The user whose services stop while they are logged out (Linux lingering off), when it is so.
    pub stops_at_logout: Option<String>,
}

impl Installed<'_> {
    /// The apps hotswap can use here, in display order. The others have nothing to set up or sign in to.
    fn present(&self) -> Vec<App> {
        App::ALL
            .into_iter()
            .filter(|&app| {
                let problem = self
                    .apps
                    .iter()
                    .find(|entry| App::try_from(entry.app).is_ok_and(|known| known == app))
                    .and_then(|entry| entry.setup_problem.as_ref());
                absence(app, problem, !self.commands_not_found.contains(&app)).is_none()
            })
            .collect()
    }
}

/// What `uninstall` did.
pub struct Uninstalled {
    /// The hook files it removed hotswap's hooks from, as shown.
    pub hooks_removed_from: Vec<String>,
    pub service_removed: bool,
    pub daemon: DaemonStop,
    /// It deleted the saved logins, the vault key, and hotswap's folders.
    pub purged: bool,
}

/// What became of the daemon at `uninstall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonStop {
    Stopped,
    NotRunning,
    /// A daemon of another version, which can't be asked to stop.
    OtherVersion,
}

/// `install`'s lines.
pub fn installed(installed: &Installed) -> Vec<String> {
    let mut lines = vec![format!("installed the hooks in {}", installed.hook_files.join(" and "))];
    lines.push(String::from(if installed.service {
        "installed the background service, which runs the daemon"
    } else {
        "left the background service alone (--no-service)"
    }));
    if installed.auto_swap_off {
        lines.push(String::from("auto-swap is off; turn it on with hotswap auto on"));
    }
    let present = installed.present();
    lines.extend(
        installed
            .apps
            .iter()
            .filter(|entry| App::try_from(entry.app).ok().is_none_or(|app| present.contains(&app)))
            .map(|entry| active_login(entry.app, &entry.active)),
    );
    lines.push(String::new());
    lines.push(String::from("Left to do, once:"));
    lines.extend(steps(installed, &present));
    lines
}

/// `uninstall`'s lines.
pub fn uninstalled(uninstalled: &Uninstalled) -> Vec<String> {
    let mut lines = vec![if uninstalled.hooks_removed_from.is_empty() {
        String::from("no hotswap hooks were installed")
    } else {
        format!(
            "removed hotswap's hooks from {}",
            uninstalled.hooks_removed_from.join(" and ")
        )
    }];
    if uninstalled.service_removed {
        lines.push(String::from("removed the background service"));
    }
    match uninstalled.daemon {
        DaemonStop::Stopped => lines.push(String::from("stopped the daemon")),
        DaemonStop::NotRunning => {}
        DaemonStop::OtherVersion => lines.push(String::from(
            "a daemon of another version still runs and can't be asked to stop",
        )),
    }
    if uninstalled.purged {
        lines.push(String::from(
            "deleted the saved logins, the vault key, and hotswap's folders; the apps keep the logins they use now",
        ));
    }
    lines
}

/// What `install` found as an app's active login.
fn active_login(app: hotswap_protocol::accounts::App, active: &ActiveAccount) -> String {
    let app = app_name(app);
    match active {
        ActiveAccount::Saved(account) => format!("{app}: saved {}", account.name),
        ActiveAccount::None => format!("{app}: not logged in"),
        ActiveAccount::Unsaved | ActiveAccount::Other => {
            format!("{app}: couldn't confirm whose the active login is, so it isn't saved")
        }
    }
}

/// The one-time steps left after `install`, in order, for the `present` apps only. `missing_from_path`
/// is the install folder when it isn't on `PATH`.
fn steps(installed: &Installed<'_>, present: &[App]) -> Vec<String> {
    let mut steps = Vec::new();
    if let Some(folder) = &installed.missing_from_path {
        steps.push(format!("Add {folder} to PATH."));
    }
    if !installed.codex_hook_approved && present.contains(&App::Codex) {
        steps.push(format!(
            "Codex runs a hook only once you approve it; {}.",
            approve_codex_hook()
        ));
    }
    if present.contains(&App::ClaudeCode) {
        steps.push(String::from("Start a new Claude Code session, so it loads the hooks."));
    }
    if !present.is_empty() {
        let logins: Vec<String> = present.iter().map(|app| format!("hotswap {app} login")).collect();
        steps.push(format!("Sign in to each of your accounts once: {}.", logins.join(", ")));
    }
    // Without the service, nothing runs while the user is logged out anyway.
    if let Some(user) = installed.stops_at_logout.as_ref().filter(|_| installed.service) {
        steps.push(format!(
            "Have root run {}, so the background service keeps switching while you are logged out.",
            enable_linger(user)
        ));
    }
    steps
        .into_iter()
        .enumerate()
        .map(|(i, step)| format!("  {}. {step}", i + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use hotswap_protocol::accounts::{self as api, AccountId};

    use super::*;
    use crate::testing::api::entry;

    fn id(name: &str) -> AccountId {
        AccountId {
            key: format!("key-{name}"),
            name: name.to_owned(),
        }
    }

    #[test]
    fn install_says_what_it_found_as_each_active_login() {
        let entry: AppEntry = entry(api::App::Codex, vec![]);
        assert_eq!(
            active_login(entry.app, &entry.active),
            "codex: couldn't confirm whose the active login is, so it isn't saved"
        );
        assert_eq!(
            active_login(api::App::ClaudeCode, &ActiveAccount::Saved(id("work"))),
            "claude-code: saved work"
        );
        assert_eq!(
            active_login(api::App::Codex, &ActiveAccount::None),
            "codex: not logged in"
        );
    }

    /// An install that found the folder missing from `PATH` or not, and Codex's hook approved or not.
    fn installing(missing_from_path: Option<&str>, codex_hook_approved: bool) -> Installed<'static> {
        Installed {
            hook_files: vec![],
            service: true,
            auto_swap_off: false,
            apps: &[],
            commands_not_found: vec![],
            missing_from_path: missing_from_path.map(str::to_owned),
            codex_hook_approved,
            stops_at_logout: None,
        }
    }

    #[test]
    fn install_lists_only_the_steps_left_in_order() {
        let all = steps(&installing(Some("~/.local/bin"), false), &App::ALL);
        assert_eq!(
            all,
            [
                "  1. Add ~/.local/bin to PATH.",
                "  2. Codex runs a hook only once you approve it; approve it: run codex in a terminal and trust it, \
                 or use /hooks there.",
                "  3. Start a new Claude Code session, so it loads the hooks.",
                "  4. Sign in to each of your accounts once: hotswap claude-code login, hotswap claude-desktop login, \
                 hotswap codex login.",
            ]
        );
        let left = steps(&installing(None, true), &App::ALL);
        assert_eq!(left.len(), 2);
        assert!(left[0].starts_with("  1. Start a new Claude Code session"));
    }

    /// Each app's entry, with this setup problem for the desktop app.
    fn apps(desktop: Option<(api::SetupProblemCode, &str)>) -> Vec<AppEntry> {
        let mut apps = vec![
            entry(api::App::ClaudeCode, vec![]),
            entry(api::App::ClaudeDesktop, vec![]),
            entry(api::App::Codex, vec![]),
        ];
        apps[1].setup_problem = desktop.map(|(code, message)| api::SetupProblem {
            code,
            message: message.to_owned(),
        });
        for app in &mut apps {
            app.active = ActiveAccount::None;
        }
        apps
    }

    /// What is left after `install` with these apps, and Codex's hook not approved yet.
    fn left(apps: &[AppEntry], commands_not_found: Vec<App>) -> Vec<String> {
        let lines = installed(&Installed {
            hook_files: vec![],
            service: true,
            auto_swap_off: false,
            apps,
            commands_not_found,
            missing_from_path: None,
            codex_hook_approved: false,
            stops_at_logout: None,
        });
        lines[1..].to_vec()
    }

    #[test]
    fn install_leaves_out_a_desktop_app_this_os_lacks() {
        let apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        assert_eq!(
            left(&apps, vec![]),
            [
                "installed the background service, which runs the daemon",
                "claude-code: not logged in",
                "codex: not logged in",
                "",
                "Left to do, once:",
                "  1. Codex runs a hook only once you approve it; approve it: run codex in a terminal and trust it, \
                 or use /hooks there.",
                "  2. Start a new Claude Code session, so it loads the hooks.",
                "  3. Sign in to each of your accounts once: hotswap claude-code login, hotswap codex login.",
            ]
        );
    }

    #[test]
    fn install_leaves_out_codex_when_its_command_is_not_installed() {
        let apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        assert_eq!(
            left(&apps, vec![App::Codex]),
            [
                "installed the background service, which runs the daemon",
                "claude-code: not logged in",
                "",
                "Left to do, once:",
                "  1. Start a new Claude Code session, so it loads the hooks.",
                "  2. Sign in to each of your accounts once: hotswap claude-code login.",
            ]
        );
    }

    #[test]
    fn install_leaves_out_claude_code_when_its_command_is_not_installed() {
        let apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        assert_eq!(
            left(&apps, vec![App::ClaudeCode]),
            [
                "installed the background service, which runs the daemon",
                "codex: not logged in",
                "",
                "Left to do, once:",
                "  1. Codex runs a hook only once you approve it; approve it: run codex in a terminal and trust it, \
                 or use /hooks there.",
                "  2. Sign in to each of your accounts once: hotswap codex login.",
            ]
        );
    }

    #[test]
    fn install_leaves_out_a_desktop_app_that_is_not_where_the_settings_say() {
        let apps = apps(Some((
            api::SetupProblemCode::NotInstalled,
            "not installed at /Applications/Claude.app",
        )));
        let left = left(&apps, vec![]);
        assert!(!left.iter().any(|line| line.contains("claude-desktop")), "{left:?}");
    }

    #[test]
    fn install_keeps_an_app_whose_setup_problem_can_be_fixed() {
        let mut apps = apps(None);
        apps[2].setup_problem = Some(api::SetupProblem {
            code: api::SetupProblemCode::Keyring,
            message: String::from("CODEX_HOME stores logins in the keyring"),
        });
        assert_eq!(
            left(&apps, vec![]).last().map(String::as_str),
            Some(
                "  3. Sign in to each of your accounts once: hotswap claude-code login, hotswap claude-desktop login, \
                 hotswap codex login."
            )
        );
    }

    #[test]
    fn install_says_what_it_did_then_what_is_left() {
        let apps = [entry(api::App::Codex, vec![])];
        let lines = installed(&Installed {
            hook_files: vec![
                String::from("~/.claude/settings.json"),
                String::from("~/.codex/hooks.json"),
            ],
            service: false,
            auto_swap_off: true,
            apps: &apps,
            commands_not_found: vec![],
            missing_from_path: None,
            codex_hook_approved: true,
            stops_at_logout: Some(String::from("syed")),
        });
        assert_eq!(
            lines[..5],
            [
                "installed the hooks in ~/.claude/settings.json and ~/.codex/hooks.json",
                "left the background service alone (--no-service)",
                "auto-swap is off; turn it on with hotswap auto on",
                "codex: couldn't confirm whose the active login is, so it isn't saved",
                "",
            ]
        );
        assert_eq!(lines[5], "Left to do, once:");
        assert!(
            !lines.iter().any(|line| line.contains("enable-linger")),
            "no service, nothing to keep running: {lines:?}"
        );
    }

    #[test]
    fn install_says_how_to_keep_the_service_running_while_the_user_is_logged_out() {
        let installed = Installed {
            stops_at_logout: Some(String::from("syed")),
            ..installing(None, true)
        };
        assert_eq!(
            steps(&installed, &[]).last().map(String::as_str),
            Some(
                "  1. Have root run loginctl enable-linger syed, so the background service keeps switching while \
                 you are logged out."
            )
        );
    }

    #[test]
    fn uninstall_says_what_it_removed_and_whether_the_daemon_stopped() {
        let nothing = Uninstalled {
            hooks_removed_from: vec![],
            service_removed: false,
            daemon: DaemonStop::NotRunning,
            purged: false,
        };
        assert_eq!(uninstalled(&nothing), ["no hotswap hooks were installed"]);
        let all = Uninstalled {
            hooks_removed_from: vec![String::from("a"), String::from("b")],
            service_removed: true,
            daemon: DaemonStop::OtherVersion,
            purged: true,
        };
        assert_eq!(
            uninstalled(&all),
            [
                "removed hotswap's hooks from a and b",
                "removed the background service",
                "a daemon of another version still runs and can't be asked to stop",
                "deleted the saved logins, the vault key, and hotswap's folders; the apps keep the logins they use now",
            ]
        );
    }
}
