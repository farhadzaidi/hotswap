//! What `install` and `uninstall` print: what each did, in the order it did it, and after `install` the
//! steps that are still left.

use hotswap_protocol::accounts::{ActiveAccount, AppEntry};

use crate::model::App;
use crate::output::messages::{approve_codex_hook, enable_linger};
use crate::output::{Printout, absence};

/// What `install` did and found.
pub struct Installed<'a> {
    /// The hook files it wrote, as shown.
    pub hook_files: Vec<String>,
    /// The apps whose hook file it changed. A running Claude Code session read its settings when it
    /// started.
    pub hooks_changed: Vec<App>,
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
    /// Codex's `config.toml` holds an approval of hotswap's hook, which may predate the hook it wrote.
    pub codex_hook_approved: bool,
    /// The user whose services stop while they are logged out (Linux lingering off), when it is so.
    pub stops_at_logout: Option<String>,
}

impl Installed<'_> {
    /// The apps hotswap can use here, in display order, with their entries. The others have nothing to set
    /// up or sign in to.
    fn present(&self) -> Vec<(App, &AppEntry)> {
        self.apps
            .iter()
            .filter_map(|entry| Some((App::try_from(entry.app).ok()?, entry)))
            .filter(|(app, entry)| {
                absence(
                    *app,
                    entry.setup_problem.as_ref(),
                    !self.commands_not_found.contains(app),
                )
                .is_none()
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
    /// Where the purge found a link in the vault and left it alone, as shown.
    pub left_alone: Vec<String>,
    /// The OS, as Rust names it, which says how to stop a daemon by hand.
    pub os: &'static str,
    /// What became of the install script's `PATH` line or entry, in order.
    pub path: Vec<PathRemoval>,
    /// What became of the program itself.
    pub program: ProgramRemoval,
}

/// What became of the program itself at `uninstall`. Paths are as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramRemoval {
    /// It is deleted.
    Removed(String),
    /// It goes as soon as this command exits, since Windows can't delete a running program.
    AtExit(String),
    /// It goes the next time Windows starts.
    AtRestart(String),
    /// Homebrew removed it.
    Homebrew,
    /// Homebrew couldn't remove it, for this reason.
    HomebrewFailed(String),
    /// It couldn't be deleted, for `reason`.
    Failed { path: String, reason: String },
    /// It is somewhere hotswap didn't put it, so the person deletes it.
    Elsewhere(String),
}

/// What became of one place the install script put its folder on `PATH`. Paths are as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathRemoval {
    /// The marked line is gone from this startup file.
    Line(String),
    /// This startup file, which held only the line, is gone.
    File(String),
    /// This folder is off the user's `Path` on Windows.
    UserPath(String),
    /// This file or setting couldn't be changed, for `reason`.
    Failed { place: String, reason: String },
}

/// What became of the daemon at `uninstall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonStop {
    Stopped,
    NotRunning,
    /// A daemon of another version, which can't be asked to stop.
    OtherVersion,
}

/// `install`'s lines: what it did, then the steps left, if any, and the optional one.
pub fn installed(installed: &Installed) -> Vec<String> {
    let mut lines = vec![format!("installed the hooks in {}", installed.hook_files.join(" and "))];
    lines.push(String::from(if installed.service {
        "started the background service; hotswap now starts at login"
    } else {
        "left the background service alone (--no-service)"
    }));
    if installed.auto_swap_off {
        lines.push(String::from("auto-swap is off; turn it on with hotswap auto on"));
    }
    let present = installed.present();
    lines.extend(present.iter().map(|(app, entry)| active_login(*app, &entry.active)));
    let steps = steps(installed, &present);
    if !steps.is_empty() {
        lines.push(String::new());
        lines.push(String::from("Left to do:"));
        lines.extend(steps);
    }
    // Without the service, nothing runs while the user is logged out anyway.
    if let Some(user) = installed.stops_at_logout.as_ref().filter(|_| installed.service) {
        lines.push(String::new());
        lines.push(format!(
            "Optional: to keep switching while you're logged out (over SSH, say), run {}",
            enable_linger(user)
        ));
    }
    lines
}

/// `uninstall`'s lines, ending with what became of the program; it failed when something it removes is
/// still there.
pub fn uninstalled(uninstalled: &Uninstalled) -> Printout {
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
        DaemonStop::OtherVersion => lines.push(format!(
            "a different hotswap version's daemon is still running; stop it with {}",
            stop_daemon(uninstalled.os)
        )),
    }
    if uninstalled.purged {
        lines.push(String::from(
            "deleted your saved accounts and hotswap's files; each app stays signed in to the account it's using",
        ));
    }
    lines.extend(uninstalled.left_alone.iter().map(|target| {
        format!(
            "left {target} alone, since a link led there; the saved logins in it can't be read now that the key \
             is gone, so delete them yourself if you like"
        )
    }));
    let mut failed = false;
    lines.extend(uninstalled.path.iter().map(|removal| match removal {
        PathRemoval::Line(file) => format!("removed the PATH line from {file}"),
        PathRemoval::File(file) => format!("removed {file}"),
        PathRemoval::UserPath(folder) => format!("took {folder} off your Path"),
        PathRemoval::Failed { place, reason } => {
            failed = true;
            format!("couldn't take hotswap off PATH in {place}: {reason}")
        }
    }));
    lines.push(match &uninstalled.program {
        ProgramRemoval::Removed(path) => format!("removed {path}"),
        ProgramRemoval::AtExit(path) => format!("removed {path}; its last file goes as soon as this command exits"),
        ProgramRemoval::AtRestart(path) => {
            format!("removed {path}; its last file goes the next time Windows starts")
        }
        ProgramRemoval::Homebrew => String::from("removed hotswap with Homebrew"),
        ProgramRemoval::HomebrewFailed(reason) => {
            failed = true;
            format!("Homebrew couldn't remove hotswap ({reason}); run brew uninstall hotswap to finish")
        }
        ProgramRemoval::Failed { path, reason } => {
            failed = true;
            format!("couldn't delete {path} ({reason}); delete it yourself to finish")
        }
        ProgramRemoval::Elsewhere(path) => format!("to remove hotswap itself, delete {path}"),
    });
    Printout { lines, failed }
}

/// The command that stops every hotswap daemon by hand, on the OS Rust names so.
fn stop_daemon(os: &str) -> &'static str {
    match os {
        "windows" => "taskkill /f /im hotswap.exe",
        _ => "pkill -f 'hotswap daemon'",
    }
}

/// What `install` found as an app's active login.
fn active_login(app: App, active: &ActiveAccount) -> String {
    match active {
        ActiveAccount::Saved(account) => format!("{app}: using {}", account.name),
        ActiveAccount::None => format!("{app}: not logged in"),
        ActiveAccount::Unsaved | ActiveAccount::Other => format!(
            "{app}: couldn't tell which account is signed in, so it isn't saved yet; check again with hotswap {app} \
             list"
        ),
    }
}

/// The steps left after `install`, in order, for the `present` apps only: only what isn't done yet.
fn steps(installed: &Installed<'_>, present: &[(App, &AppEntry)]) -> Vec<String> {
    let has = |wanted: App| present.iter().any(|(app, _)| *app == wanted);
    let mut steps = Vec::new();
    if let Some(folder) = &installed.missing_from_path {
        steps.push(format!("Add {folder} to PATH."));
    }
    // Codex approves a hook's exact command, so a hook `install` just changed needs approving again.
    let codex_approved = installed.codex_hook_approved && !installed.hooks_changed.contains(&App::Codex);
    if !codex_approved && has(App::Codex) {
        steps.push(format!("Approve hotswap's hook in Codex: {}.", approve_codex_hook()));
    }
    // A session that is already running has the hooks unless they just changed.
    if installed.hooks_changed.contains(&App::ClaudeCode) && has(App::ClaudeCode) {
        steps.push(String::from("Start a new Claude Code session, so it loads the hooks."));
    }
    let logins: Vec<String> = present
        .iter()
        .filter(|(_, entry)| entry.accounts.len() < 2)
        .map(|(app, _)| format!("hotswap {app} login"))
        .collect();
    if !logins.is_empty() {
        steps.push(format!(
            "Add each account you want to switch between: {}",
            logins.join(", ")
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
    use hotswap_protocol::accounts::{self as api, AccountEntry, AccountId, Usage};

    use super::*;
    use crate::testing::api::entry;

    fn id(name: &str) -> AccountId {
        AccountId {
            key: format!("key-{name}"),
            name: name.to_owned(),
        }
    }

    fn account(name: &str) -> AccountEntry {
        AccountEntry {
            key: format!("key-{name}"),
            name: name.to_owned(),
            email: None,
            in_use: false,
            expires_at: None,
            signed_out: None,
            renewal_failed: None,
            usage: Usage::Unknown {
                rate_limited_until: None,
            },
        }
    }

    #[test]
    fn install_says_what_it_found_as_each_active_login() {
        assert_eq!(
            active_login(App::Codex, &ActiveAccount::Unsaved),
            "codex: couldn't tell which account is signed in, so it isn't saved yet; check again with hotswap \
             codex list"
        );
        assert_eq!(
            active_login(App::ClaudeCode, &ActiveAccount::Saved(id("work"))),
            "claude-code: using work"
        );
        assert_eq!(active_login(App::Codex, &ActiveAccount::None), "codex: not logged in");
    }

    /// Each app's entry, with this setup problem for the desktop app, nobody signed in, and nothing saved.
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

    /// A first install with these apps: the hooks just written, and Codex's hook not approved yet.
    fn first_install(apps: &[AppEntry], commands_not_found: Vec<App>) -> Installed<'_> {
        Installed {
            hook_files: vec![],
            hooks_changed: App::ALL.to_vec(),
            service: true,
            auto_swap_off: false,
            apps,
            commands_not_found,
            missing_from_path: None,
            codex_hook_approved: false,
            stops_at_logout: None,
        }
    }

    /// What `install` printed after its first line.
    fn after_hooks(installed: &Installed<'_>) -> Vec<String> {
        super::installed(installed)[1..].to_vec()
    }

    #[test]
    fn a_first_install_lists_every_step_in_order() {
        let apps = apps(None);
        let installed = Installed {
            missing_from_path: Some(String::from("~/.local/bin")),
            ..first_install(&apps, vec![])
        };
        assert_eq!(
            after_hooks(&installed),
            [
                "started the background service; hotswap now starts at login",
                "claude-code: not logged in",
                "claude-desktop: not logged in",
                "codex: not logged in",
                "",
                "Left to do:",
                "  1. Add ~/.local/bin to PATH.",
                "  2. Approve hotswap's hook in Codex: start codex and accept the prompt, or type /hooks.",
                "  3. Start a new Claude Code session, so it loads the hooks.",
                "  4. Add each account you want to switch between: hotswap claude-code login, hotswap claude-desktop \
                 login, hotswap codex login",
            ]
        );
    }

    #[test]
    fn a_reinstall_with_everything_done_lists_nothing_left() {
        let mut apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        apps[0].active = ActiveAccount::Saved(id("work"));
        apps[0].accounts = vec![account("work"), account("home")];
        apps[2].active = ActiveAccount::Saved(id("main"));
        apps[2].accounts = vec![account("main"), account("spare")];
        let installed = Installed {
            hooks_changed: vec![],
            codex_hook_approved: true,
            ..first_install(&apps, vec![])
        };
        assert_eq!(
            after_hooks(&installed),
            [
                "started the background service; hotswap now starts at login",
                "claude-code: using work",
                "codex: using main",
            ]
        );
    }

    #[test]
    fn only_apps_with_fewer_than_two_accounts_are_asked_for_more() {
        let mut apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        apps[0].accounts = vec![account("work"), account("home")];
        apps[2].accounts = vec![account("main")];
        let installed = Installed {
            hooks_changed: vec![],
            codex_hook_approved: true,
            ..first_install(&apps, vec![])
        };
        assert_eq!(
            after_hooks(&installed)[3..],
            [
                "",
                "Left to do:",
                "  1. Add each account you want to switch between: hotswap codex login",
            ]
        );
    }

    #[test]
    fn a_codex_hook_install_just_changed_needs_approving_again_whatever_codex_approved_before() {
        let mut apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        for app in [0, 2] {
            apps[app].accounts = vec![account("work"), account("home")];
        }
        let moved = Installed {
            hooks_changed: vec![App::Codex],
            codex_hook_approved: true,
            ..first_install(&apps, vec![])
        };
        assert_eq!(
            after_hooks(&moved)[3..],
            [
                "",
                "Left to do:",
                "  1. Approve hotswap's hook in Codex: start codex and accept the prompt, or type /hooks.",
            ]
        );
    }

    #[test]
    fn install_leaves_out_a_desktop_app_this_os_lacks_or_an_app_without_its_command() {
        let apps = apps(Some((api::SetupProblemCode::NotAvailable, "not available on this OS")));
        assert_eq!(
            after_hooks(&first_install(&apps, vec![App::Codex])),
            [
                "started the background service; hotswap now starts at login",
                "claude-code: not logged in",
                "",
                "Left to do:",
                "  1. Start a new Claude Code session, so it loads the hooks.",
                "  2. Add each account you want to switch between: hotswap claude-code login",
            ]
        );
        assert_eq!(
            after_hooks(&first_install(&apps, vec![App::ClaudeCode])),
            [
                "started the background service; hotswap now starts at login",
                "codex: not logged in",
                "",
                "Left to do:",
                "  1. Approve hotswap's hook in Codex: start codex and accept the prompt, or type /hooks.",
                "  2. Add each account you want to switch between: hotswap codex login",
            ]
        );
    }

    #[test]
    fn install_leaves_out_a_desktop_app_that_is_not_where_the_settings_say() {
        let apps = apps(Some((
            api::SetupProblemCode::NotInstalled,
            "not installed at /Applications/Claude.app",
        )));
        let lines = after_hooks(&first_install(&apps, vec![]));
        assert!(!lines.iter().any(|line| line.contains("claude-desktop")), "{lines:?}");
    }

    #[test]
    fn install_keeps_an_app_whose_setup_problem_can_be_fixed() {
        let mut apps = apps(None);
        apps[2].setup_problem = Some(api::SetupProblem {
            code: api::SetupProblemCode::Keyring,
            message: String::from("Codex keeps its login in the system keyring"),
        });
        assert!(
            after_hooks(&first_install(&apps, vec![]))
                .last()
                .is_some_and(|line| line.ends_with("hotswap codex login"))
        );
    }

    #[test]
    fn install_says_what_it_did_and_without_the_service_offers_no_linger() {
        let apps = [entry(api::App::Codex, vec![])];
        let lines = installed(&Installed {
            hook_files: vec![
                String::from("~/.claude/settings.json"),
                String::from("~/.codex/hooks.json"),
            ],
            service: false,
            auto_swap_off: true,
            codex_hook_approved: true,
            stops_at_logout: Some(String::from("tester")),
            ..first_install(&apps, vec![])
        });
        assert_eq!(
            lines[..4],
            [
                "installed the hooks in ~/.claude/settings.json and ~/.codex/hooks.json",
                "left the background service alone (--no-service)",
                "auto-swap is off; turn it on with hotswap auto on",
                "codex: couldn't tell which account is signed in, so it isn't saved yet; check again with hotswap \
                 codex list",
            ]
        );
        assert!(
            !lines.iter().any(|line| line.contains("enable-linger")),
            "no service, nothing to keep running: {lines:?}"
        );
    }

    #[test]
    fn keeping_the_service_running_while_logged_out_is_an_optional_note_after_the_steps() {
        let apps = apps(None);
        let lines = installed(&Installed {
            stops_at_logout: Some(String::from("tester")),
            ..first_install(&apps, vec![])
        });
        assert_eq!(
            lines[lines.len() - 2..],
            [
                "",
                "Optional: to keep switching while you're logged out (over SSH, say), run sudo loginctl \
                 enable-linger tester",
            ]
        );
    }

    #[test]
    fn uninstall_says_what_it_removed_and_whether_the_daemon_stopped() {
        let nothing = Uninstalled {
            hooks_removed_from: vec![],
            service_removed: false,
            daemon: DaemonStop::NotRunning,
            purged: false,
            left_alone: vec![],
            os: "linux",
            path: vec![],
            program: ProgramRemoval::Elsewhere(String::from("/opt/hotswap")),
        };
        assert_eq!(
            uninstalled(&nothing),
            Printout {
                lines: vec![
                    String::from("no hotswap hooks were installed"),
                    String::from("to remove hotswap itself, delete /opt/hotswap"),
                ],
                failed: false,
            }
        );
        let all = Uninstalled {
            hooks_removed_from: vec![String::from("a"), String::from("b")],
            service_removed: true,
            daemon: DaemonStop::OtherVersion,
            purged: true,
            left_alone: vec![String::from("~/Dropbox/vault")],
            os: "linux",
            path: vec![PathRemoval::Line(String::from("~/.bashrc"))],
            program: ProgramRemoval::Removed(String::from("~/.local/bin/hotswap")),
        };
        assert_eq!(
            uninstalled(&all).lines,
            [
                "removed hotswap's hooks from a and b",
                "removed the background service",
                "a different hotswap version's daemon is still running; stop it with pkill -f 'hotswap daemon'",
                "deleted your saved accounts and hotswap's files; each app stays signed in to the account it's using",
                "left ~/Dropbox/vault alone, since a link led there; the saved logins in it can't be read now that \
                 the key is gone, so delete them yourself if you like",
                "removed the PATH line from ~/.bashrc",
                "removed ~/.local/bin/hotswap",
            ]
        );
        assert!(!uninstalled(&all).failed);
        let windows = Uninstalled { os: "windows", ..all };
        assert!(uninstalled(&windows).lines[2].ends_with("stop it with taskkill /f /im hotswap.exe"));
    }

    fn removing(program: ProgramRemoval, path: Vec<PathRemoval>) -> Printout {
        uninstalled(&Uninstalled {
            hooks_removed_from: vec![String::from("a")],
            service_removed: false,
            daemon: DaemonStop::Stopped,
            purged: false,
            left_alone: vec![],
            os: "windows",
            path,
            program,
        })
    }

    #[test]
    fn uninstall_ends_with_how_the_program_itself_went_or_what_removes_it() {
        let last = |printout: Printout| (printout.lines.last().cloned().unwrap_or_default(), printout.failed);
        assert_eq!(
            last(removing(ProgramRemoval::Homebrew, vec![])),
            (String::from("removed hotswap with Homebrew"), false)
        );
        assert_eq!(
            last(removing(ProgramRemoval::Elsewhere(String::from("/x/hotswap")), vec![])),
            (String::from("to remove hotswap itself, delete /x/hotswap"), false)
        );
        assert_eq!(
            last(removing(
                ProgramRemoval::AtExit(String::from(r"C:\P\hotswap")),
                vec![PathRemoval::UserPath(String::from(r"C:\P\hotswap"))]
            )),
            (
                String::from(r"removed C:\P\hotswap; its last file goes as soon as this command exits"),
                false
            )
        );
        assert_eq!(
            removing(
                ProgramRemoval::AtExit(String::from("p")),
                vec![PathRemoval::UserPath(String::from(r"C:\P\hotswap"))]
            )
            .lines[2],
            r"took C:\P\hotswap off your Path"
        );
        assert_eq!(
            last(removing(ProgramRemoval::AtRestart(String::from("p")), vec![])),
            (
                String::from("removed p; its last file goes the next time Windows starts"),
                false
            )
        );
    }

    #[test]
    fn uninstall_fails_when_the_program_or_its_path_line_is_still_there() {
        let homebrew = removing(ProgramRemoval::HomebrewFailed(String::from("exit status 1")), vec![]);
        assert!(homebrew.failed);
        assert_eq!(
            homebrew.lines.last().map(String::as_str),
            Some("Homebrew couldn't remove hotswap (exit status 1); run brew uninstall hotswap to finish")
        );
        let file = removing(
            ProgramRemoval::Failed {
                path: String::from("~/.local/bin/hotswap"),
                reason: String::from("permission denied"),
            },
            vec![],
        );
        assert!(file.failed);
        assert_eq!(
            file.lines.last().map(String::as_str),
            Some("couldn't delete ~/.local/bin/hotswap (permission denied); delete it yourself to finish")
        );
        let path = removing(
            ProgramRemoval::Removed(String::from("p")),
            vec![
                PathRemoval::File(String::from("~/.config/fish/conf.d/hotswap.fish")),
                PathRemoval::Failed {
                    place: String::from("~/.zshrc"),
                    reason: String::from("permission denied"),
                },
            ],
        );
        assert!(path.failed);
        assert_eq!(
            path.lines[2..4],
            [
                "removed ~/.config/fish/conf.d/hotswap.fish",
                "couldn't take hotswap off PATH in ~/.zshrc: permission denied",
            ]
        );
    }
}
