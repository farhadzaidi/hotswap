//! Why a request got no result, as the API's error: a code to react to, the message the CLI prints, and
//! the facts behind the codes that have them.

use std::fmt::Display;

use hotswap_core::model::App;
use hotswap_core::output::messages;
use hotswap_core::refusal::{Refusal, RemoteRefusal};
use hotswap_core::remote::setup::{FolderProblem, RemoteAccount};
use hotswap_core::settings::SettingsError;
use hotswap_core::usage::resets::Which;
use hotswap_protocol::error::{self as api_error, ApiError, ErrorCode, ErrorDetails};
use hotswap_protocol::remote::AccountChoice;

use super::snapshot::{api_resets, setup_problem_value};
use crate::engine::{Engine, EngineError};
use crate::ports::Ports;

/// Why a request got no result: the request itself was wrong, or the engine refused or failed it.
#[derive(Debug)]
pub(crate) enum Rejection {
    /// A field is malformed, or names something this daemon doesn't know.
    BadRequest {
        field: &'static str,
        message: String,
    },
    Engine(EngineError),
}

impl Rejection {
    pub(super) fn bad_request(field: &'static str, problem: &(impl Display + ?Sized)) -> Self {
        Rejection::BadRequest {
            field,
            message: messages::bad_request(&format!("{field}: {problem}")),
        }
    }
}

impl From<EngineError> for Rejection {
    fn from(error: EngineError) -> Self {
        Rejection::Engine(error)
    }
}

impl From<Refusal> for Rejection {
    fn from(refusal: Refusal) -> Self {
        Rejection::Engine(refusal.into())
    }
}

impl<P: Ports> Engine<P> {
    /// The API's error for a rejection. A failure inside hotswap is logged with its cause, and the client
    /// gets `internal` with a message that points to the log.
    pub(super) fn api_error(&self, rejection: Rejection) -> ApiError {
        match rejection {
            Rejection::BadRequest { field, message } => ApiError {
                code: ErrorCode::BadRequest,
                message,
                details: Some(ErrorDetails::BadRequest {
                    field: field.to_owned(),
                }),
            },
            Rejection::Engine(EngineError::Refused(refusal)) => {
                let (code, details) = code(&refusal);
                ApiError {
                    code,
                    message: self.refusal_message(&refusal),
                    details,
                }
            }
            Rejection::Engine(EngineError::Failed(failure)) => {
                self.log(&failure.to_string());
                ApiError {
                    code: ErrorCode::Internal,
                    message: messages::failed(failure.what()),
                    details: None,
                }
            }
        }
    }
}

/// A refusal's code, and the facts that go with it.
fn code(refusal: &Refusal) -> (ErrorCode, Option<ErrorDetails>) {
    match refusal {
        Refusal::SetupProblem { app, problem } => (
            ErrorCode::SetupProblem,
            Some(ErrorDetails::SetupProblem {
                app: (*app).into(),
                problem: setup_problem_value(problem),
            }),
        ),
        Refusal::NoSuchAccount { .. } | Refusal::NoSuchKey { .. } | Refusal::NoMatchingAccount { .. } => {
            (ErrorCode::NoSuchAccount, None)
        }
        Refusal::NameTaken { .. } | Refusal::ReservedName { .. } => (ErrorCode::NameTaken, None),
        Refusal::SignedOut { reason, email, .. } => (
            ErrorCode::SignedOut,
            Some(ErrorDetails::SignedOut {
                reason: (*reason).into(),
                email: email.clone(),
            }),
        ),
        Refusal::ActiveLogin { .. } => (ErrorCode::ActiveLogin, None),
        Refusal::TooFewAccounts => (ErrorCode::TooFewAccounts, None),
        Refusal::NoAccountWithRoom {
            any_signed_out,
            first_back,
            ..
        } => (
            ErrorCode::NoAccountWithRoom,
            Some(ErrorDetails::NoAccountWithRoom {
                first_back_at: first_back.map(Into::into),
                any_signed_out: *any_signed_out,
            }),
        ),
        Refusal::AppDidNotQuit { .. } => (ErrorCode::AppDidNotQuit, None),
        Refusal::CannotSaveLogin { .. } => (ErrorCode::CannotSaveLogin, None),
        Refusal::AccountUnconfirmed { .. } => (ErrorCode::AccountUnconfirmed, None),
        Refusal::ApiKeyLogin => (ErrorCode::ApiKeyLogin, None),
        Refusal::NoCodexLogin => (ErrorCode::SignInFailed, None),
        Refusal::NoSuchSignIn => (ErrorCode::NoSuchSignIn, None),
        Refusal::Setting(SettingsError::NoAutoSwap(_)) | Refusal::DesktopResets | Refusal::DesktopSessions => {
            (ErrorCode::NotSupported, None)
        }
        Refusal::Setting(_) => (ErrorCode::InvalidSetting, None),
        Refusal::AmbiguousAccount { .. } => (
            ErrorCode::AmbiguousAccount,
            Some(ErrorDetails::AmbiguousAccount {
                apps: [App::ClaudeCode, App::Codex].map(Into::into).to_vec(),
            }),
        ),
        Refusal::ResetsUnknown { .. } => (ErrorCode::ResetsUnknown, None),
        Refusal::NoResets { .. } => (ErrorCode::NoResets, None),
        Refusal::NoSuchReset { asked, banked, .. } => (
            ErrorCode::NoSuchReset,
            Some(ErrorDetails::NoSuchReset {
                kind: match asked {
                    Which::Kind(kind) => Some((*kind).into()),
                    Which::Id(_) => None,
                },
                reset_id: match asked {
                    Which::Id(id) => Some(id.clone()),
                    Which::Kind(_) => None,
                },
                resets: Box::new(api_resets(banked)),
            }),
        ),
        Refusal::ResetNotUsable { blockers, banked, .. } => (
            ErrorCode::ResetNotUsable,
            Some(ErrorDetails::ResetNotUsable {
                reasons: blockers.iter().map(|&blocker| blocker.into()).collect(),
                resets: Some(Box::new(api_resets(banked))),
            }),
        ),
        Refusal::ResetRefused { answer, reason, .. } => (
            ErrorCode::ResetRefused,
            Some(ErrorDetails::ResetRefused {
                answer: answer.clone(),
                reason: reason.clone(),
            }),
        ),
        Refusal::ResetFailed { .. } => (ErrorCode::ResetFailed, None),
        Refusal::Remote(refusal) => remote_code(refusal),
    }
}

fn remote_code(refusal: &RemoteRefusal) -> (ErrorCode, Option<ErrorDetails>) {
    let unsaved = |account: &RemoteAccount| AccountChoice {
        name: None,
        email: Some(account.email.clone()),
        reserve: false,
    };
    match refusal {
        RemoteRefusal::NotSetUp { .. } => (ErrorCode::RemoteNotSetUp, None),
        RemoteRefusal::NoSuchSession { running, .. } => (
            ErrorCode::NoSuchSession,
            Some(ErrorDetails::NoSuchSession {
                running: running.clone(),
            }),
        ),
        RemoteRefusal::AmbiguousSession { matches, .. } => (
            ErrorCode::AmbiguousSession,
            Some(ErrorDetails::AmbiguousSession {
                matches: matches.clone(),
            }),
        ),
        RemoteRefusal::OrchestratorSession { .. } => (ErrorCode::OrchestratorSession, None),
        RemoteRefusal::InsideOrchestrator => (ErrorCode::InsideOrchestrator, None),
        RemoteRefusal::FolderRefused { folder, why } => (
            ErrorCode::FolderRefused,
            Some(ErrorDetails::FolderRefused {
                folder: folder.display().to_string(),
                why: match why {
                    FolderProblem::Home => api_error::FolderProblem::Home,
                    FolderProblem::Untrusted => api_error::FolderProblem::Untrusted,
                    FolderProblem::NotGiven => api_error::FolderProblem::NotGiven,
                    FolderProblem::NotAFolder => api_error::FolderProblem::NotAFolder,
                },
            }),
        ),
        RemoteRefusal::ProjectsFolder { .. } => (ErrorCode::RemoteProjectsFolder, None),
        RemoteRefusal::PermissionMode { .. } => (ErrorCode::InvalidSetting, None),
        RemoteRefusal::AccountNeeded { given, accounts } => (
            ErrorCode::RemoteAccountNeeded,
            Some(ErrorDetails::RemoteAccountNeeded {
                given: given.clone(),
                accounts: accounts.iter().map(super::remote::choice).collect(),
            }),
        ),
        RemoteRefusal::NotReserve { account } => (
            ErrorCode::RemoteAccountNotReserve,
            Some(ErrorDetails::RemoteAccountNotReserve {
                account: super::remote::choice(account),
            }),
        ),
        RemoteRefusal::OtherAccount { signed_in, asked } => (
            ErrorCode::RemoteOtherAccount,
            Some(ErrorDetails::RemoteOtherAccount {
                signed_in: Box::new(unsaved(signed_in)),
                asked: Box::new(super::remote::choice(asked)),
            }),
        ),
        RemoteRefusal::WrongAccount { expected, got } => (
            ErrorCode::WrongRemoteAccount,
            Some(ErrorDetails::WrongRemoteAccount {
                expected: Box::new(super::remote::choice(expected)),
                got: Box::new(unsaved(got)),
            }),
        ),
        RemoteRefusal::SignInIncomplete => (ErrorCode::RemoteSignInIncomplete, None),
        RemoteRefusal::DidNotStop { .. } => (ErrorCode::RemoteDidNotStop, None),
    }
}

#[cfg(test)]
mod tests {
    use hotswap_core::model::{AccountKey, AccountName, App, SignedOutReason};
    use hotswap_core::setup::SetupProblem;
    use hotswap_core::usage::resets::{Blocker, Grant, Kind, Resets};
    use hotswap_protocol::accounts as api;
    use jiff::Timestamp;

    use super::*;

    fn name() -> AccountName {
        AccountName::new("work").unwrap()
    }

    #[test]
    fn each_refusal_has_its_code() {
        let app = App::Codex;
        for (refusal, expected) in [
            (Refusal::NoSuchAccount { app, name: name() }, ErrorCode::NoSuchAccount),
            (
                Refusal::NoSuchKey {
                    app,
                    key: AccountKey::new("u", "w"),
                },
                ErrorCode::NoSuchAccount,
            ),
            (Refusal::NameTaken { name: name() }, ErrorCode::NameTaken),
            (
                Refusal::ReservedName {
                    name: AccountName::new("list").unwrap(),
                },
                ErrorCode::NameTaken,
            ),
            (Refusal::ActiveLogin { app, name: name() }, ErrorCode::ActiveLogin),
            (Refusal::TooFewAccounts, ErrorCode::TooFewAccounts),
            (Refusal::AppDidNotQuit { app }, ErrorCode::AppDidNotQuit),
            (Refusal::CannotSaveLogin { app }, ErrorCode::CannotSaveLogin),
            (Refusal::AccountUnconfirmed { app }, ErrorCode::AccountUnconfirmed),
            (Refusal::ApiKeyLogin, ErrorCode::ApiKeyLogin),
            (Refusal::NoCodexLogin, ErrorCode::SignInFailed),
            (Refusal::NoSuchSignIn, ErrorCode::NoSuchSignIn),
            (
                Refusal::Setting(SettingsError::NoAutoSwap(App::ClaudeDesktop)),
                ErrorCode::NotSupported,
            ),
            (
                Refusal::Setting(SettingsError::EarlySwitch(40)),
                ErrorCode::InvalidSetting,
            ),
            (Refusal::DesktopResets, ErrorCode::NotSupported),
            (Refusal::DesktopSessions, ErrorCode::NotSupported),
            (
                Refusal::NoMatchingAccount { account: "work".into() },
                ErrorCode::NoSuchAccount,
            ),
            (Refusal::ResetsUnknown { name: name() }, ErrorCode::ResetsUnknown),
            (Refusal::NoResets { name: name() }, ErrorCode::NoResets),
            (
                Refusal::ResetFailed {
                    name: name(),
                    failure: hotswap_core::service::SpendFailure::Unsure,
                },
                ErrorCode::ResetFailed,
            ),
        ] {
            assert_eq!(code(&refusal), (expected, None), "{refusal:?}");
        }
    }

    #[test]
    fn refusals_with_facts_carry_them_in_their_details() {
        let setup = Refusal::SetupProblem {
            app: App::Codex,
            problem: SetupProblem::Keyring,
        };
        assert_eq!(
            code(&setup),
            (
                ErrorCode::SetupProblem,
                Some(ErrorDetails::SetupProblem {
                    app: api::App::Codex,
                    problem: api::SetupProblem {
                        code: api::SetupProblemCode::Keyring,
                        message: String::from("CODEX_HOME stores logins in the keyring"),
                    },
                })
            )
        );
        let signed_out = Refusal::SignedOut {
            app: App::Codex,
            name: name(),
            reason: SignedOutReason::Expired,
            email: Some("w@x.com".into()),
        };
        assert_eq!(
            code(&signed_out).1,
            Some(ErrorDetails::SignedOut {
                reason: api::SignedOutReason::Expired,
                email: Some("w@x.com".into()),
            })
        );
        let back: Timestamp = "2026-11-12T16:00:00Z".parse().unwrap();
        let no_room = Refusal::NoAccountWithRoom {
            app: App::Codex,
            any_signed_out: true,
            first_back: Some(back),
        };
        assert_eq!(
            code(&no_room).1,
            Some(ErrorDetails::NoAccountWithRoom {
                first_back_at: Some(back.into()),
                any_signed_out: true,
            })
        );
        let ambiguous = Refusal::AmbiguousAccount { account: "work".into() };
        assert_eq!(
            code(&ambiguous),
            (
                ErrorCode::AmbiguousAccount,
                Some(ErrorDetails::AmbiguousAccount {
                    apps: vec![api::App::ClaudeCode, api::App::Codex],
                })
            )
        );
        let refused = Refusal::ResetRefused {
            name: name(),
            answer: "nothing_to_reset".into(),
            reason: None,
        };
        assert_eq!(
            code(&refused),
            (
                ErrorCode::ResetRefused,
                Some(ErrorDetails::ResetRefused {
                    answer: "nothing_to_reset".into(),
                    reason: None,
                })
            )
        );
    }

    #[test]
    fn a_refusal_of_the_reset_asked_for_carries_what_was_asked_and_the_accounts_resets() {
        let banked = Resets {
            grants: vec![Grant {
                id: "g1".into(),
                gives_back_weekly: true,
                count: 2,
                usable_now: Some(true),
                ..Grant::default()
            }],
            usable_count: None,
        }
        .as_of(Timestamp::UNIX_EPOCH);
        let fable_only = api::Resets {
            count: 2,
            usable_count: 2,
            kinds: vec![api::ResetGroup {
                kind: api::ResetKind::Fable,
                count: 2,
                usable_count: 2,
                reasons: vec![],
            }],
            next_expires_at: None,
            items: vec![api::Reset {
                id: "g1".into(),
                kind: api::ResetKind::Fable,
                label: None,
                clears: vec![],
                count: 2,
                expires_at: None,
                usable: Some(true),
                reason: None,
            }],
        };
        let no_full = Refusal::NoSuchReset {
            name: name(),
            asked: Which::Kind(Kind::Full),
            banked: Box::new(banked.clone()),
        };
        assert_eq!(
            code(&no_full),
            (
                ErrorCode::NoSuchReset,
                Some(ErrorDetails::NoSuchReset {
                    kind: Some(api::ResetKind::Full),
                    reset_id: None,
                    resets: Box::new(fable_only.clone()),
                })
            )
        );
        let not_usable = Refusal::ResetNotUsable {
            name: name(),
            asked: Which::Id("g1".into()),
            blockers: vec![Blocker::Cooldown, Blocker::Other],
            banked: Box::new(banked),
        };
        assert_eq!(
            code(&not_usable).1,
            Some(ErrorDetails::ResetNotUsable {
                reasons: vec![api::UnusableReason::Cooldown, api::UnusableReason::NotUsableNow],
                resets: Some(Box::new(fable_only)),
            })
        );
    }
}
