//! Signing in: the outgoing login saved first, the client's step, saving the new login, and how a sign-in
//! ends: finished, cancelled, expired, replaced by the app's next one, or with the daemon.

use std::collections::BTreeMap;
use std::path::PathBuf;

use hotswap_core::model::{App, Service};
use hotswap_engine::login::part;
use hotswap_engine::ports::LoginParts;
use hotswap_protocol::accounts::{self as api, Warning};
use hotswap_protocol::error::ErrorCode;
use hotswap_protocol::reply::Outcome;
use hotswap_protocol::request::Request;
use hotswap_protocol::sign_in::{RunCommand, SignInStep};
use hotswap_sandbox::{Action, CODEX_PROGRAM, Reply, Scenario, World};
use jiff::SignedDuration;

use crate::{idle, refusal};

/// How long a sign-in has to be finished.
const LIFETIME: SignedDuration = SignedDuration::from_mins(30);

/// Starts a sign-in, and returns its ID, the client's step, and what reopening the app couldn't bring
/// back. It ends by itself half an hour later.
async fn begin(s: &mut Scenario, app: App) -> (String, SignInStep, Vec<Warning>) {
    let now = s.world.now();
    match s.start_sign_in(app).await {
        Ok(Outcome::SignInStarted {
            sign_in,
            app: started,
            expires_at,
            step,
            warnings,
        }) => {
            assert_eq!(started, api::App::from(app));
            assert_eq!(expires_at, (now + LIFETIME).into());
            (sign_in, step, warnings)
        }
        other => panic!("expected a sign-in, got {other:?}"),
    }
}

/// Starts a Codex sign-in, and returns its ID and the folder its `codex login` runs in.
async fn start_codex_sign_in(s: &mut Scenario) -> (String, PathBuf) {
    match begin(s, App::Codex).await {
        (
            sign_in,
            SignInStep::Run(RunCommand {
                program,
                args,
                mut add_env,
            }),
            _,
        ) => {
            assert_eq!(program, CODEX_PROGRAM);
            assert_eq!(args, ["login"]);
            let Some(home) = add_env.remove("CODEX_HOME") else {
                panic!("the command runs in no sign-in folder");
            };
            assert!(add_env.is_empty(), "{add_env:?}");
            (sign_in, PathBuf::from(home))
        }
        other => panic!("expected the command to run, got {other:?}"),
    }
}

fn no_such_sign_in(reply: Reply) {
    let Err(error) = reply else {
        panic!("expected a refusal, got {reply:?}");
    };
    assert_eq!(error.code, ErrorCode::NoSuchSignIn);
    assert_eq!(error.message, "the sign-in ended before it finished; start it again");
}

/// The name of the account a finished sign-in saved, and whether it is new.
fn signed_in(reply: Reply) -> (String, bool) {
    match reply {
        Ok(Outcome::SignedIn {
            account, new_account, ..
        }) => (account.name, new_account),
        other => panic!("expected a saved account, got {other:?}"),
    }
}

#[tokio::test]
async fn claude_code_sign_in_saves_the_outgoing_login_then_the_new_account() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    s.world.renew_active(App::ClaudeCode);
    let (sign_in, step, _) = begin(&mut s, App::ClaudeCode).await;
    assert_eq!(
        step,
        SignInStep::Run(RunCommand {
            program: String::from("claude"),
            args: vec!["auth".into(), "login".into()],
            add_env: BTreeMap::new(),
        })
    );
    let saved = s.world.saved_login(App::ClaudeCode, "work").unwrap();
    assert!(World::same_tokens(
        App::ClaudeCode,
        &saved,
        &s.world.active_login(App::ClaudeCode).unwrap()
    ));

    s.world.add_account(Service::Anthropic, "personal");
    s.world.sign_in(App::ClaudeCode, "personal");
    let reply = s.finish_sign_in(&sign_in).await;
    assert!(
        matches!(reply, Ok(Outcome::SignedIn { ref account, new_account: true, .. }) if account.name == "personal" && account.in_use),
        "{reply:?}"
    );
    no_such_sign_in(s.finish_sign_in(&sign_in).await);
}

#[tokio::test]
async fn signing_in_to_a_saved_account_again_replaces_its_login_and_clears_its_mark() {
    let mut s = Scenario::two(App::ClaudeCode).await;
    s.world.revoke(Service::Anthropic, "work");
    s.list(None).await;
    let (sign_in, ..) = begin(&mut s, App::ClaudeCode).await;
    s.world.sign_in(App::ClaudeCode, "work");
    let reply = s.finish_sign_in(&sign_in).await;
    assert!(
        matches!(reply, Ok(Outcome::SignedIn { ref account, new_account: false, .. }) if account.name == "work"),
        "{reply:?}"
    );
    let work = &s.engine().state().accounts[0];
    assert!(work.logins[&App::ClaudeCode].meta.signed_out.is_none());
}

#[tokio::test]
async fn a_sign_in_that_cant_be_confirmed_is_tried_six_times_half_a_second_apart() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let (sign_in, ..) = begin(&mut s, App::ClaudeCode).await;
    s.world.add_account(Service::Anthropic, "personal");
    s.world.sign_in(App::ClaudeCode, "personal");
    s.world.revoke(Service::Anthropic, "personal");
    let before = s.world.now();
    let reply = s.finish_sign_in(&sign_in).await;
    assert!(
        matches!(reply, Ok(Outcome::SignInUnconfirmed { app }) if app == api::App::from(App::ClaudeCode)),
        "{reply:?}"
    );
    assert_eq!(s.world.now().duration_since(before), SignedDuration::from_millis(2500));
}

#[tokio::test]
async fn codex_sign_in_saves_whatever_is_active_installs_the_new_login_and_saves_it() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    s.world.renew_active(App::Codex);
    let outgoing = s.world.active_login(App::Codex).unwrap();
    s.world.add_account(Service::OpenAi, "personal");

    let (sign_in, home) = start_codex_sign_in(&mut s).await;
    assert_eq!(s.world.sign_in_homes(), [home.as_path()]);
    s.world.codex_signs_in_at(&home, "personal");
    let reply = s.finish_sign_in(&sign_in).await;

    assert!(
        matches!(reply, Ok(Outcome::SignedIn { ref account, new_account: true, .. }) if account.name == "personal"),
        "{reply:?}"
    );
    assert!(World::same_tokens(
        App::Codex,
        &s.world.saved_login(App::Codex, "work").unwrap(),
        &outgoing
    ));
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("personal"));
    assert!(s.world.saved_login(App::Codex, "personal").is_some());
    assert!(s.world.actions().contains(&Action::RestartDaemon));
    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn codex_sign_in_refuses_an_api_key_login_and_changes_nothing() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (sign_in, home) = start_codex_sign_in(&mut s).await;
    let actions = s.world.actions();
    let mut api_key = LoginParts::new();
    api_key.insert(
        part::AUTH,
        br#"{"auth_mode": "apikey", "OPENAI_API_KEY": "sk-test", "tokens": null}"#.to_vec(),
    );
    s.world.leave_in_sign_in_home(&home, api_key);

    let reply = s.finish_sign_in(&sign_in).await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::ApiKeyLogin)
    );
    assert_eq!(
        refusal(reply),
        "codex: signed in with an API key; hotswap only switches ChatGPT accounts"
    );
    assert_eq!(s.world.actions(), actions);
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("work"));
    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_codex_sign_in_whose_account_cant_be_confirmed_installs_nothing() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (sign_in, home) = start_codex_sign_in(&mut s).await;
    let actions = s.world.actions();
    // The service never issued this ID token, so it says nothing about whose login this is.
    let mut stranger = LoginParts::new();
    stranger.insert(
        part::AUTH,
        br#"{"auth_mode": "chatgpt", "tokens": {"id_token": "id-unknown", "access_token": "a", "refresh_token": "r"}}"#
            .to_vec(),
    );
    s.world.leave_in_sign_in_home(&home, stranger);

    let reply = s.finish_sign_in(&sign_in).await;

    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::AccountUnconfirmed)
    );
    assert_eq!(
        refusal(reply),
        "codex: the sign-in worked, but hotswap can't tell which account it is yet; check again in a moment with hotswap codex list"
    );
    assert_eq!(s.world.actions(), actions);
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("work"));
    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_codex_sign_in_that_left_no_login_says_so() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (sign_in, _) = start_codex_sign_in(&mut s).await;
    let reply = s.finish_sign_in(&sign_in).await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::SignInFailed)
    );
    assert_eq!(
        refusal(reply),
        "codex login finished without signing in; try again with hotswap codex login"
    );
    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn desktop_sign_in_saves_and_clears_the_login_then_opens_the_app() {
    let mut s = Scenario::with_accounts(App::ClaudeDesktop, &["work"]).await;
    s.world.open_app(App::ClaudeDesktop);
    let (_, step, warnings) = begin(&mut s, App::ClaudeDesktop).await;
    assert_eq!(step, SignInStep::InApp);
    assert_eq!(warnings, []);
    assert_eq!(
        s.world.actions(),
        [
            Action::Quit(App::ClaudeDesktop),
            Action::ClearedLogin(App::ClaudeDesktop),
            Action::Open(App::ClaudeDesktop),
        ]
    );
    assert!(s.world.active_login(App::ClaudeDesktop).is_none());

    s.world.add_account(Service::Anthropic, "personal");
    s.world.sign_in(App::ClaudeDesktop, "personal");
    s.list(None).await;
    let names: Vec<String> = s
        .engine()
        .state()
        .accounts
        .iter()
        .map(|saved| saved.account.name.to_string())
        .collect();
    assert_eq!(names, ["work", "personal"]);
}

#[tokio::test]
async fn a_desktop_sign_in_is_finished_once_the_person_signed_in_in_the_app() {
    let mut s = Scenario::with_accounts(App::ClaudeDesktop, &["work"]).await;
    let (sign_in, ..) = begin(&mut s, App::ClaudeDesktop).await;
    s.world.add_account(Service::Anthropic, "personal");
    s.world.sign_in(App::ClaudeDesktop, "personal");

    let reply = s.finish_sign_in(&sign_in).await;

    assert_eq!(signed_in(reply), (String::from("personal"), true));
    no_such_sign_in(s.finish_sign_in(&sign_in).await);
}

#[tokio::test]
async fn desktop_sign_in_refuses_to_clear_a_login_it_cannot_save() {
    let mut s = Scenario::new();
    s.world.add_account(Service::Anthropic, "work");
    s.world.sign_in(App::ClaudeDesktop, "work");
    s.world.set_unreachable(Service::Anthropic, true);
    let reply = s.start_sign_in(App::ClaudeDesktop).await;
    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::CannotSaveLogin)
    );
    assert_eq!(
        refusal(reply),
        "claude-desktop: couldn't save the current login, so nothing changed"
    );
    assert!(s.world.active_login(App::ClaudeDesktop).is_some());
}

#[tokio::test]
async fn desktop_sign_in_refuses_to_clear_a_login_whose_tokens_it_cannot_read() {
    let mut s = Scenario::new();
    // Tokens in a shape hotswap doesn't know, as a newer app might write them.
    let mut login = LoginParts::new();
    login.insert(
        part::OAUTH,
        br#"{"acct:uuid-work|desktop:org-work:user:profile": {"value": "t"}}"#.to_vec(),
    );
    login.insert(part::COOKIES, b"cookies".to_vec());
    s.world.set_active_login(App::ClaudeDesktop, login.clone());

    let reply = s.start_sign_in(App::ClaudeDesktop).await;

    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::CannotSaveLogin)
    );
    assert!(s.world.active_login(App::ClaudeDesktop).unwrap().same_as(&login));
    assert!(!s.world.actions().contains(&Action::ClearedLogin(App::ClaudeDesktop)));
}

#[tokio::test]
async fn desktop_sign_in_keeps_the_saved_login_when_the_active_token_is_blank() {
    let app = App::ClaudeDesktop;
    let mut s = Scenario::with_accounts(app, &["work"]).await;
    let saved = s.world.saved_login(app, "work").unwrap();
    let mut active = saved.clone();
    active.insert(
        part::OAUTH,
        br#"{"acct:uuid-work|desktop:org-work:user:profile": {"token": ""}}"#.to_vec(),
    );
    s.world.set_active_login(app, active.clone());

    let error = s.start_sign_in(app).await.unwrap_err();

    assert_eq!(error.code, ErrorCode::CannotSaveLogin);
    assert!(s.world.active_login(app).unwrap().same_as(&active));
    assert!(s.world.saved_login(app, "work").unwrap().same_as(&saved));
}

#[tokio::test]
async fn desktop_sign_in_that_cannot_tell_whether_the_app_runs_clears_nothing() {
    let mut s = Scenario::with_accounts(App::ClaudeDesktop, &["work"]).await;
    s.world.open_app(App::ClaudeDesktop);
    s.world.fail_running_checks(App::ClaudeDesktop);

    let reply = s.start_sign_in(App::ClaudeDesktop).await;

    assert_eq!(
        reply.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::Internal)
    );
    assert!(s.world.active_login(App::ClaudeDesktop).is_some());
    assert!(!s.world.actions().contains(&Action::ClearedLogin(App::ClaudeDesktop)));
}

#[tokio::test]
async fn a_cancelled_codex_sign_in_removes_its_folder_and_cant_be_finished() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (sign_in, home) = start_codex_sign_in(&mut s).await;
    s.world.codex_signs_in_at(&home, "work");

    assert_eq!(s.cancel_sign_in(&sign_in).await, Ok(Outcome::SignInCancelled));

    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
    assert!(s.logged_line(&format!("codex: sign-in {sign_in} ended: it was cancelled")));
    no_such_sign_in(s.finish_sign_in(&sign_in).await);
    no_such_sign_in(s.cancel_sign_in(&sign_in).await);
}

#[tokio::test]
async fn a_sign_in_of_any_app_can_be_cancelled_and_leaves_nothing_waiting() {
    for app in App::ALL {
        let mut s = Scenario::with_accounts(app, &["work"]).await;
        let (sign_in, ..) = begin(&mut s, app).await;
        assert!(s.engine().next_timer().is_some(), "{app}: the sign-in expires");

        assert_eq!(s.cancel_sign_in(&sign_in).await, Ok(Outcome::SignInCancelled), "{app}");

        assert_eq!(s.engine().next_timer(), None, "{app}");
        no_such_sign_in(s.finish_sign_in(&sign_in).await);
    }
}

#[tokio::test]
async fn a_sign_in_not_finished_within_30_minutes_ends_and_removes_its_folder() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    s.world.add_account(Service::OpenAi, "personal");
    let (sign_in, home) = start_codex_sign_in(&mut s).await;
    s.world.codex_signs_in_at(&home, "personal");

    s.advance(LIFETIME - SignedDuration::from_secs(1)).await;
    assert_eq!(s.world.sign_in_homes(), [home.as_path()]);
    s.advance(SignedDuration::from_secs(1)).await;

    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
    assert!(s.logged_line(&format!("codex: sign-in {sign_in} ended: it wasn't finished in time")));
    no_such_sign_in(s.finish_sign_in(&sign_in).await);
    no_such_sign_in(s.cancel_sign_in(&sign_in).await);
    assert_eq!(s.world.active_handle(App::Codex).as_deref(), Some("work"));
}

#[tokio::test]
async fn an_expired_claude_code_sign_in_cant_be_finished() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let (sign_in, ..) = begin(&mut s, App::ClaudeCode).await;
    s.advance(LIFETIME).await;
    no_such_sign_in(s.finish_sign_in(&sign_in).await);
}

#[tokio::test]
async fn a_sign_in_finished_in_time_leaves_no_expiry_behind() {
    let mut s = Scenario::with_accounts(App::ClaudeCode, &["work"]).await;
    let (sign_in, ..) = begin(&mut s, App::ClaudeCode).await;
    s.advance(LIFETIME - SignedDuration::from_secs(1)).await;
    s.world.add_account(Service::Anthropic, "personal");
    s.world.sign_in(App::ClaudeCode, "personal");

    assert_eq!(
        signed_in(s.finish_sign_in(&sign_in).await),
        (String::from("personal"), true)
    );

    assert!(idle(&s));
}

#[tokio::test]
async fn a_new_codex_sign_in_ends_the_one_before() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (first, first_home) = start_codex_sign_in(&mut s).await;
    let (second, second_home) = start_codex_sign_in(&mut s).await;
    assert_ne!(first, second);
    assert_ne!(first_home, second_home);
    assert_eq!(s.world.sign_in_homes(), [second_home.as_path()]);
    assert!(s.logged_line(&format!("codex: sign-in {first} ended: another one began")));
    no_such_sign_in(s.finish_sign_in(&first).await);
}

#[tokio::test]
async fn a_sign_in_that_replaces_another_has_its_own_half_hour() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    s.world.add_account(Service::OpenAi, "personal");
    start_codex_sign_in(&mut s).await;
    s.advance(SignedDuration::from_mins(20)).await;
    let (second, home) = start_codex_sign_in(&mut s).await;

    // Past the first one's expiry, and within the second one's.
    s.advance(SignedDuration::from_mins(15)).await;
    s.world.codex_signs_in_at(&home, "personal");

    assert_eq!(
        signed_in(s.finish_sign_in(&second).await),
        (String::from("personal"), true)
    );
}

#[tokio::test]
async fn a_refused_sign_in_leaves_the_one_before_under_way() {
    let mut s = Scenario::with_accounts(App::ClaudeDesktop, &["work"]).await;
    let (first, ..) = begin(&mut s, App::ClaudeDesktop).await;
    // The first sign-in opened the app, which now won't quit for the second one.
    s.world.refuse_quit(App::ClaudeDesktop);
    let refused = s.start_sign_in(App::ClaudeDesktop).await;
    assert_eq!(
        refused.as_ref().map_err(|error| error.code).err(),
        Some(ErrorCode::AppDidNotQuit)
    );

    s.world.add_account(Service::Anthropic, "personal");
    s.world.sign_in(App::ClaudeDesktop, "personal");
    assert_eq!(
        signed_in(s.finish_sign_in(&first).await),
        (String::from("personal"), true)
    );
}

#[tokio::test]
async fn sign_ins_of_different_apps_run_side_by_side() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    s.world.add_account(Service::Anthropic, "work");
    s.sign_in(App::ClaudeCode, "work").await;
    let (codex, _) = start_codex_sign_in(&mut s).await;
    let (claude_code, ..) = begin(&mut s, App::ClaudeCode).await;

    assert_eq!(s.cancel_sign_in(&codex).await, Ok(Outcome::SignInCancelled));
    assert_eq!(s.cancel_sign_in(&claude_code).await, Ok(Outcome::SignInCancelled));
}

#[tokio::test]
async fn a_daemon_that_stops_ends_its_sign_ins_and_removes_their_folders() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (sign_in, _) = start_codex_sign_in(&mut s).await;

    assert_eq!(s.request(Request::DaemonShutdown).await, Ok(Outcome::ShuttingDown));

    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
    assert!(s.logged_line(&format!("codex: sign-in {sign_in} ended: the daemon stopped")));
}

#[tokio::test]
async fn a_restart_ends_a_codex_sign_in_and_removes_its_folder() {
    let mut s = Scenario::with_accounts(App::Codex, &["work"]).await;
    let (sign_in, _) = start_codex_sign_in(&mut s).await;

    // The engine stops without a shutdown, as when the daemon is killed, and a new one starts.
    let mut s = s.restart();

    assert_eq!(s.world.sign_in_homes(), Vec::<PathBuf>::new());
    no_such_sign_in(s.finish_sign_in(&sign_in).await);
}

#[tokio::test]
async fn no_login_crosses_the_wire_in_any_sign_in() {
    let mut s = Scenario::new();
    for (service, app) in [
        (Service::Anthropic, App::ClaudeCode),
        (Service::Anthropic, App::ClaudeDesktop),
        (Service::OpenAi, App::Codex),
    ] {
        s.world.add_account(service, "work");
        s.world.add_account(service, "personal");
        s.sign_in(app, "work").await;
    }
    let mut wire = Vec::new();
    let mut ask = async |s: &mut Scenario, request: Request| {
        wire.push(serde_json::to_string(&request).unwrap());
        let reply = s.request(request).await;
        wire.push(match &reply {
            Ok(outcome) => serde_json::to_string(outcome).unwrap(),
            Err(error) => serde_json::to_string(error).unwrap(),
        });
        reply
    };
    let begin = |app: App| Request::SignInBegin {
        app: app.into(),
        environment: None,
    };
    let started = |reply: Reply| match reply {
        Ok(Outcome::SignInStarted { sign_in, step, .. }) => (sign_in, step),
        other => panic!("expected a sign-in, got {other:?}"),
    };
    let finish = |sign_in: &str| Request::SignInFinish {
        sign_in: sign_in.to_owned(),
    };

    // Codex: finished, cancelled after the command ran, and expired.
    for ending in ["finish", "cancel", "expire"] {
        let (sign_in, step) = started(ask(&mut s, begin(App::Codex)).await);
        let SignInStep::Run(command) = step else {
            panic!("expected the command to run, got {step:?}");
        };
        s.world
            .codex_signs_in_at(&PathBuf::from(&command.add_env["CODEX_HOME"]), "personal");
        match ending {
            "finish" => {}
            "cancel" => {
                ask(
                    &mut s,
                    Request::SignInCancel {
                        sign_in: sign_in.clone(),
                    },
                )
                .await
                .unwrap();
            }
            _ => s.advance(LIFETIME).await,
        }
        let reply = ask(&mut s, finish(&sign_in)).await;
        match ending {
            "finish" => assert_eq!(signed_in(reply), (String::from("personal"), true)),
            _ => no_such_sign_in(reply),
        }
    }
    // The Claude apps, each signing in to personal.
    for app in [App::ClaudeCode, App::ClaudeDesktop] {
        let (sign_in, _) = started(ask(&mut s, begin(app)).await);
        s.world.sign_in(app, "personal");
        ask(&mut s, finish(&sign_in)).await.unwrap();
    }

    let secrets = s.world.issued_secrets();
    assert!(secrets.iter().any(|secret| secret.starts_with("refresh-personal")));
    for message in &wire {
        for secret in &secrets {
            assert!(!message.contains(secret.as_str()), "{secret} in {message}");
        }
        assert!(!message.contains("auth_mode"), "{message}");
    }
}
