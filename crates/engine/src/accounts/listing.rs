//! What `accounts.list` gathers: each app's active login, saved first if it is new, its setup, and with a
//! refresh every saved login's usage. The engine keeps what it saw as each app's look, which `api` builds
//! entries from: for the list at once, and for events between lists.

use std::collections::{BTreeMap, BTreeSet};

use hotswap_core::login;
use hotswap_core::model::{AccountKey, App};
use hotswap_core::setup::Setup;
use hotswap_core::usage::cache::Freshness;

use crate::accounts::capture::Active;
use crate::accounts::usage::Reads;
use crate::engine::Engine;
use crate::ports::{LoginSlot, Ports};

/// What the engine saw of an app when it last looked. Its active login is kept current whenever the
/// engine reads or switches it; the rest is as of the last list.
#[derive(Debug)]
pub(crate) struct Look {
    pub(crate) active: Seen,
    pub(crate) setup: Result<Setup, String>,
    /// The desktop app has a login, but its chat is signed out. Always off for the other apps.
    pub(crate) chat_signed_out: bool,
}

/// An app's active login, as an entry shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seen {
    None,
    /// A login hotswap couldn't name, or couldn't read.
    Unsaved,
    Saved(AccountKey),
}

impl Seen {
    pub(crate) fn of(active: &Active) -> Self {
        match active {
            Active::None => Seen::None,
            Active::Unreadable | Active::Unidentified(_) => Seen::Unsaved,
            Active::Known(known) => Seen::Saved(known.key.clone()),
        }
    }

    pub(crate) fn key(&self) -> Option<&AccountKey> {
        match self {
            Seen::Saved(key) => Some(key),
            Seen::None | Seen::Unsaved => None,
        }
    }
}

impl<P: Ports> Engine<P> {
    /// Looks at each listed app again, saving its active login if it is new, and with `refresh` reads every
    /// saved login's usage at once. Returns the readings the refresh took.
    pub(crate) async fn list(&mut self, apps: &BTreeSet<App>, refresh: bool) -> Reads {
        let mut actives = BTreeMap::new();
        for &app in apps {
            // One app's unreadable login shouldn't hide the others.
            let active = self.refresh_active(app).await;
            let look = Look {
                active: Seen::of(&active),
                setup: self.read_setup(app).await,
                chat_signed_out: app == App::ClaudeDesktop && self.chat_signed_out(&active).await,
            };
            self.looks.insert(app, look);
            actives.insert(app, active);
        }
        if !refresh {
            return Reads::new();
        }
        let targets = apps
            .iter()
            .flat_map(|&app| {
                self.state
                    .logins(app)
                    .map(move |(saved, _)| (app, saved.account.key.clone()))
            })
            .collect();
        self.read_usage(targets, &actives, Freshness::Recent).await
    }

    /// Keeps the app's look current with the login it uses now. An app not looked at yet waits for its
    /// first list.
    pub(crate) fn saw_active(&mut self, app: App, active: Seen) {
        if let Some(look) = self.looks.get_mut(&app) {
            look.active = active;
        }
    }

    /// Whether the desktop app's chat is signed out, as its cookies say while it is closed.
    async fn chat_signed_out(&self, active: &Active) -> bool {
        let app = App::ClaudeDesktop;
        let chat_session = match self.ports.login_slot(app).facts().await {
            Ok(facts) => facts.chat_session,
            Err(error) => {
                self.log(&format!("{app}: couldn't read the app's cookies: {error}"));
                None
            }
        };
        let has_login = !matches!(active, Active::None);
        // The list only shows this, so a check that fails reads as closed and changes nothing.
        let open = self.is_open(app).await.unwrap_or_else(|error| {
            self.log(&format!("{app}: {}", self.describe(&error)));
            false
        });
        login::chat_signed_out(has_login, open, chat_session)
    }
}
