//! Whether a command runs while its app is absent (`output::Absence`): what the command acts on in the app,
//! and the guard that refuses an absent app, or leaves it out of a command that acts on every app.

use crate::model::App;

/// What a command acts on in its app, which decides whether it runs while the app is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The app's live login: switching it, signing in to it, or spending a banked reset, which may switch
    /// it. An absent app has no live login to act on, so the command refuses it, or leaves it out.
    LiveLogin,
    /// Only hotswap's own records of the app, or what it shows of them. Those outlive the app, so a saved
    /// login can still be renamed or removed once the app is uninstalled, and the list says an absent app's
    /// line itself.
    Records,
    /// No one app: hotswap's own setup, and the hidden commands. Those that report on each app say
    /// an absent app's line themselves.
    NoApp,
}

impl Reach {
    /// Whether the command needs its app installed here.
    pub const fn needs_the_app(self) -> bool {
        matches!(self, Reach::LiveLogin)
    }
}

/// The apps a command acts on once the guard lets it through, and the absent apps it left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guarded {
    pub apps: Vec<App>,
    /// Each absent app left out, as its absence line. The command goes on without a word about them: it
    /// didn't ask about those apps.
    pub skipped: Vec<String>,
}

/// The guard: a command that acts on the live login of `apps` runs only on those that are here. `absence`
/// gives an app's absence line, or `None` when the app is here. Only a command that needs its app asks it,
/// so the others look nothing up.
///
/// # Errors
///
/// Returns each absent app's line when none of `apps` is here: the one app the command named, or every app
/// it could act on.
pub fn guard(reach: Reach, apps: &[App], absence: impl Fn(App) -> Option<String>) -> Result<Guarded, Vec<String>> {
    if !reach.needs_the_app() {
        return Ok(Guarded {
            apps: apps.to_vec(),
            skipped: Vec::new(),
        });
    }
    let (mut here, mut skipped) = (Vec::new(), Vec::new());
    for &app in apps {
        match absence(app) {
            Some(line) => skipped.push(line),
            None => here.push(app),
        }
    }
    if here.is_empty() && !skipped.is_empty() {
        return Err(skipped);
    }
    Ok(Guarded { apps: here, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codex is absent; the other apps are here.
    fn without_codex(app: App) -> Option<String> {
        (app == App::Codex).then(|| String::from("codex isn't installed"))
    }

    #[test]
    fn only_a_command_on_the_live_login_needs_its_app() {
        assert!(Reach::LiveLogin.needs_the_app());
        assert!(!Reach::Records.needs_the_app());
        assert!(!Reach::NoApp.needs_the_app());
    }

    #[test]
    fn a_command_on_the_live_login_of_an_absent_app_is_refused_with_its_line() {
        assert_eq!(
            guard(Reach::LiveLogin, &[App::Codex], without_codex),
            Err(vec![String::from("codex isn't installed")])
        );
        assert_eq!(
            guard(Reach::LiveLogin, &[App::ClaudeCode], without_codex),
            Ok(Guarded {
                apps: vec![App::ClaudeCode],
                skipped: vec![],
            })
        );
    }

    #[test]
    fn a_command_on_records_runs_for_an_absent_app_without_looking_it_up() {
        for reach in [Reach::Records, Reach::NoApp] {
            let guarded = guard(reach, &[App::Codex], |_| -> Option<String> {
                panic!("looked up an app for a command that doesn't need it")
            });
            assert_eq!(
                guarded,
                Ok(Guarded {
                    apps: vec![App::Codex],
                    skipped: vec![],
                })
            );
        }
    }

    #[test]
    fn a_command_on_every_app_leaves_out_an_absent_one_and_notes_it() {
        assert_eq!(
            guard(Reach::LiveLogin, &[App::ClaudeCode, App::Codex], without_codex),
            Ok(Guarded {
                apps: vec![App::ClaudeCode],
                skipped: vec![String::from("codex isn't installed")],
            })
        );
    }

    #[test]
    fn a_command_on_every_app_with_none_here_is_refused_with_every_line() {
        let absent = |app: App| Some(format!("{app} isn't installed"));
        assert_eq!(
            guard(Reach::LiveLogin, &[App::ClaudeCode, App::Codex], absent),
            Err(vec![
                String::from("claude-code isn't installed"),
                String::from("codex isn't installed"),
            ])
        );
    }
}
