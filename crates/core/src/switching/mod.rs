//! When and where to switch: the account choice, the limit decision, waiting for an account to come back,
//! continuing a Codex thread, what a spent reset or a new login that is out changes, and how long the
//! records behind those decisions are kept.

pub mod codex;
pub mod limit;
pub mod new_login;
pub mod pick;
pub mod reset;
pub mod retention;
pub mod wait;

use serde::{Deserialize, Serialize};

use crate::model::App;

/// How a switch brings back an app it quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopen {
    /// With its window, as the app opens by itself.
    Shown,
    /// In the background and without a window, as it was running in the menu bar.
    Hidden,
}

impl Reopen {
    /// Whether a switch asks if the app shows a window before quitting it. Only the Codex app keeps running in
    /// the menu bar after its window closes, and comes back there; whether the desktop app needs the same is
    /// unconfirmed, so it always reopens with its window.
    pub fn depends_on_window(app: App) -> bool {
        app == App::Codex
    }

    /// How to bring back `app`, which was running: hidden when it showed no window on screen, and with its
    /// window when it showed one or that couldn't be told (`None`).
    pub fn after(app: App, shows_window: Option<bool>) -> Self {
        if Self::depends_on_window(app) && shows_window == Some(false) {
            Reopen::Hidden
        } else {
            Reopen::Shown
        }
    }
}

/// A step that brings back what a switch stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Restore {
    Reopen,
    RestartDaemon,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_codex_app_that_showed_no_window_comes_back_hidden() {
        assert_eq!(Reopen::after(App::Codex, Some(false)), Reopen::Hidden);
        assert_eq!(Reopen::after(App::Codex, Some(true)), Reopen::Shown);
        assert_eq!(Reopen::after(App::Codex, None), Reopen::Shown);
        assert_eq!(Reopen::after(App::ClaudeDesktop, Some(false)), Reopen::Shown);
        assert!(!Reopen::depends_on_window(App::ClaudeDesktop));
    }
}
