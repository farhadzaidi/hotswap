//! Each app's setup, judged by the daemon from what the app's files say and from the names of the
//! variables set where the client runs the app.

use hotswap_core::model::{App, Service};
use hotswap_core::setup::Setup;
use hotswap_protocol::accounts::{self as api, ActiveAccount, SetupProblem, SetupProblemCode};
use hotswap_protocol::error::{ErrorCode, ErrorDetails};
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::{Environment, Request};
use hotswap_sandbox::{Scenario, by_name, environment, key};

use crate::refusal;

const CODE: App = App::ClaudeCode;

fn use_work(environment: Option<Environment>) -> Request {
    Request::AccountsUse {
        app: CODE.into(),
        account: by_name("work"),
        environment,
    }
}

/// Every request that changes the app's accounts or logins, for the account `work`.
fn changing_requests(app: App) -> Vec<Request> {
    let app = api::App::from(app);
    vec![
        Request::AccountsUse {
            app,
            account: by_name("work"),
            environment: None,
        },
        Request::AccountsNext { app, environment: None },
        Request::AccountsSetReserve {
            app,
            account: by_name("work"),
            on: true,
            environment: None,
        },
        Request::AccountsRename {
            app,
            account: by_name("work"),
            new_name: String::from("job"),
            environment: None,
        },
        Request::AccountsRemove {
            app,
            account: by_name("work"),
            environment: None,
        },
        Request::SignInBegin { app, environment: None },
    ]
}

fn problem(code: SetupProblemCode, message: &str) -> SetupProblem {
    SetupProblem {
        code,
        message: message.to_owned(),
    }
}

#[tokio::test]
async fn claude_code_requests_are_refused_when_the_client_names_an_override_variable() {
    let mut s = Scenario::two(CODE).await;

    let refused = s.request(use_work(environment(&["HOME", "ANTHROPIC_API_KEY"]))).await;

    assert_eq!(
        refused.as_ref().err().map(|error| (error.code, error.details.clone())),
        Some((
            ErrorCode::SetupProblem,
            Some(ErrorDetails::SetupProblem {
                app: api::App::ClaudeCode,
                problem: problem(
                    SetupProblemCode::Environment,
                    "ANTHROPIC_API_KEY is set, so Claude Code bypasses the saved login"
                ),
            })
        ))
    );
    assert_eq!(
        refusal(refused),
        "claude-code: ANTHROPIC_API_KEY is set, so Claude Code bypasses the saved login. hotswap won't manage it \
         until that's fixed."
    );
    assert_eq!(s.world.active_handle(CODE).as_deref(), Some("personal"));
    let switched = s.request(use_work(environment(&["HOME", "PATH"]))).await;
    assert!(matches!(switched, Ok(Outcome::Switched { .. })), "{switched:?}");
}

#[tokio::test]
async fn every_request_that_changes_an_app_is_refused_while_its_files_have_a_problem() {
    let mut s = Scenario::two(App::Codex).await;
    s.world.set_setup(
        App::Codex,
        Ok(Setup::Codex {
            credentials_store: Some("keyring".into()),
        }),
    );
    let state = s.engine().state().clone();
    let actions = s.world.actions();

    for request in changing_requests(App::Codex) {
        assert_eq!(
            refusal(s.request(request).await),
            "codex: CODEX_HOME stores logins in the keyring. hotswap won't manage it until that's fixed."
        );
    }

    assert_eq!(s.engine().state(), &state);
    assert_eq!(s.world.actions(), actions);
    assert!(
        !s.engine()
            .settings()
            .is_reserve(App::Codex, &key(Service::OpenAi, "work"))
    );
    assert_eq!(s.world.sign_in_homes().len(), 0);
}

#[tokio::test]
async fn an_absent_apps_records_still_change_but_its_live_login_is_refused() {
    const DESKTOP: App = App::ClaudeDesktop;
    let mut s = Scenario::two(DESKTOP).await;
    s.world.set_setup(
        DESKTOP,
        Ok(Setup::ClaudeDesktop {
            path: Some("/Applications/Claude.app".into()),
            installed: false,
        }),
    );
    let absent = "claude-desktop: not installed at /Applications/Claude.app";

    let records = |request: &Request| {
        matches!(
            request,
            Request::AccountsSetReserve { .. } | Request::AccountsRename { .. } | Request::AccountsRemove { .. }
        )
    };
    for request in changing_requests(DESKTOP)
        .into_iter()
        .filter(|request| !records(request))
    {
        assert_eq!(refusal(s.request(request).await), absent);
    }

    let app = DESKTOP.into();
    for request in [
        Request::AccountsSetReserve {
            app,
            account: by_name("work"),
            on: true,
            environment: None,
        },
        Request::AccountsRename {
            app,
            account: by_name("work"),
            new_name: String::from("job"),
            environment: None,
        },
        Request::AccountsRemove {
            app,
            account: by_name("job"),
            environment: None,
        },
    ] {
        let reply = s.request(request).await;
        assert!(reply.is_ok(), "{reply:?}");
    }
    // `personal` was the active login, which the uninstalled app no longer uses, so it can go too.
    let remove_active = s
        .request(Request::AccountsRemove {
            app,
            account: by_name("personal"),
            environment: None,
        })
        .await;
    assert!(
        matches!(remove_active, Ok(Outcome::Removed { .. })),
        "{remove_active:?}"
    );
    assert!(
        s.engine()
            .state()
            .accounts
            .iter()
            .all(|saved| !saved.logins.contains_key(&DESKTOP))
    );
    assert_eq!(s.world.sign_in_homes().len(), 0);
}

#[tokio::test]
async fn a_setup_that_cant_be_read_is_a_problem_with_the_reason() {
    let mut s = Scenario::two(App::Codex).await;
    s.world
        .set_setup(App::Codex, Err(String::from("Codex's config.toml isn't valid TOML")));

    let refused = s.next(App::Codex).await;

    assert_eq!(
        refusal(refused),
        "codex: Codex's config.toml isn't valid TOML. hotswap won't manage it until that's fixed."
    );
}

#[tokio::test]
async fn each_apps_entry_carries_its_setup_problem_as_the_client_runs_it() {
    let mut s = Scenario::new();
    s.world.set_setup(
        App::ClaudeDesktop,
        Ok(Setup::ClaudeDesktop {
            path: Some("/Applications/Claude.app".into()),
            installed: false,
        }),
    );
    s.world.set_setup(
        App::Codex,
        Ok(Setup::Codex {
            credentials_store: Some("keyring".into()),
        }),
    );
    let list = Request::AccountsList {
        apps: None,
        refresh: true,
        environment: environment(&["CLAUDE_CONFIG_DIR"]),
    };

    let Ok(Outcome::Accounts { accounts }) = s.request(list).await else {
        panic!("expected the accounts");
    };

    let problems: Vec<(api::App, Option<SetupProblem>)> = accounts
        .apps
        .into_iter()
        .map(|entry| (entry.app, entry.setup_problem))
        .collect();
    assert_eq!(
        problems,
        [
            (
                api::App::ClaudeCode,
                Some(problem(
                    SetupProblemCode::Environment,
                    "CLAUDE_CONFIG_DIR is set, so Claude Code bypasses the saved login"
                ))
            ),
            (
                api::App::ClaudeDesktop,
                Some(problem(
                    SetupProblemCode::NotInstalled,
                    "not installed at /Applications/Claude.app"
                ))
            ),
            (
                api::App::Codex,
                Some(problem(
                    SetupProblemCode::Keyring,
                    "CODEX_HOME stores logins in the keyring"
                ))
            ),
        ]
    );
}

#[tokio::test]
async fn without_an_environment_no_claude_code_variable_counts_as_set() {
    let mut s = Scenario::new();
    let accounts = s.list(Some(CODE)).await;
    assert_eq!(accounts.apps[0].setup_problem, None);
    assert_eq!(accounts.apps[0].active, ActiveAccount::None);
}
