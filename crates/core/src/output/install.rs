//! What `install` and `uninstall` print: what each did, in the order it did it, and after `install` the
//! one-time steps left.

use hotswap_protocol::accounts::{ActiveAccount, AppEntry};

use crate::output::app_name;
use crate::output::messages::approve_codex_hook;

/// What `install` did and found.
pub struct Installed<'a> {
    /// The hook files it wrote, as shown.
    pub hook_files: Vec<String>,
    /// It installed the background service, rather than leaving it alone.
    pub service: bool,
    /// It turned the auto-swap default off.
    pub auto_swap_off: bool,
    /// Each app's active login, which it saved when it could.
    pub apps: &'a [AppEntry],
    /// The install folder, as shown, when it isn't on `PATH`.
    pub missing_from_path: Option<String>,
    pub codex_hook_approved: bool,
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
    lines.extend(
        installed
            .apps
            .iter()
            .map(|entry| active_login(entry.app, &entry.active)),
    );
    lines.push(String::new());
    lines.push(String::from("Left to do, once:"));
    lines.extend(steps(
        installed.missing_from_path.as_deref(),
        installed.codex_hook_approved,
    ));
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

/// The one-time steps left after `install`, in order. `missing_from_path` is the install folder when it
/// isn't on `PATH`.
fn steps(missing_from_path: Option<&str>, codex_hook_approved: bool) -> Vec<String> {
    let mut steps = Vec::new();
    if let Some(folder) = missing_from_path {
        steps.push(format!("Add {folder} to PATH."));
    }
    if !codex_hook_approved {
        steps.push(format!(
            "Codex runs a hook only once you approve it; {}.",
            approve_codex_hook()
        ));
    }
    steps.push(String::from("Start a new Claude Code session, so it loads the hooks."));
    steps.push(String::from(
        "Sign in to each of your accounts once: hotswap claude-code login, hotswap claude-desktop login, hotswap codex login.",
    ));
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

    #[test]
    fn install_lists_only_the_steps_left_in_order() {
        let all = steps(Some("~/.local/bin"), false);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0], "  1. Add ~/.local/bin to PATH.");
        assert!(all[1].starts_with("  2. Codex runs a hook only once you approve it"));
        assert!(all[2].starts_with("  3. Start a new Claude Code session"));
        assert!(all[3].starts_with("  4. Sign in to each of your accounts once"));
        let left = steps(None, true);
        assert_eq!(left.len(), 2);
        assert!(left[0].starts_with("  1. Start a new Claude Code session"));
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
            missing_from_path: None,
            codex_hook_approved: true,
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
