//! Every kind of message reads back as it was sent, and a newer side's additions don't stop it being
//! read.
// A helper that fails should fail its test.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use hotswap_protocol::accounts::{
    AccountEntry, AccountId, Accounts, ActiveAccount, AfterReset, App, AppEntry, AutoSwap, FableUsage, KnownUsage,
    LastSwitch, Misfiled, Period, Picked, Plan, RenewalFailed, Reset, ResetGroup, ResetKind, Resets, Service,
    SetupProblem, SetupProblemCode, SignedOut, SignedOutReason, SpentReset, Status, UnusableReason, Usage, UsageSource,
    Warning, WarningCode, Window,
};
use hotswap_protocol::error::{ApiError, ErrorCode, ErrorDetails};
use hotswap_protocol::event::{Event, EventEnvelope, LimitDecision, SwitchTrigger};
use hotswap_protocol::frame::{read_frame, write_frame};
use hotswap_protocol::hello::{API_VERSION, ClientHello, ClientInfo, DaemonHello, DaemonInfo, capabilities};
use hotswap_protocol::reply::{DaemonMessage, Outcome, Progress};
use hotswap_protocol::request::{AccountRef, Environment, Request};
use hotswap_protocol::schema::api_schema;
use hotswap_protocol::session::{DoneReason, RecoveryAction, Session, SessionRef, TurnEnded, TurnOutcome};
use hotswap_protocol::settings::{
    AppAutoSwap, AutoSwapSetting, AutoSwapSettings, DebugSettings, EarlySwitch, SettingsView,
};
use hotswap_protocol::sign_in::{AfterSignedInOut, RunCommand, SignInStep, SignedInOut};
use hotswap_protocol::time::Time;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn at(text: &str) -> Time {
    serde_json::from_value(Value::from(text)).unwrap()
}

fn id(key: &str, name: &str) -> AccountId {
    AccountId {
        key: key.into(),
        name: name.into(),
    }
}

fn environment() -> Environment {
    Environment {
        set_variables: vec!["HOME".into(), "PATH".into()],
    }
}

fn account(usage: Usage) -> AccountEntry {
    AccountEntry {
        key: "user-1/org-1".into(),
        name: "work".into(),
        email: Some("me@work.example".into()),
        in_use: true,
        expires_at: Some(at("2026-12-01T09:00:00Z")),
        signed_out: Some(SignedOut {
            at: at("2026-11-11T22:10:00Z"),
            reason: SignedOutReason::Expired,
            message: "login expired".into(),
        }),
        renewal_failed: Some(RenewalFailed {
            at: at("2026-11-11T21:00:00Z"),
            reason: "server error 503".into(),
        }),
        usage,
    }
}

fn known_usage() -> Usage {
    Usage::Known(KnownUsage {
        status: Status::Out,
        peak_percent: 100.0,
        back_at: Some(at("2026-11-12T16:00:00Z")),
        windows: vec![
            Window {
                period: Period::FiveHour,
                used_percent: 100.0,
                resets_at: Some(at("2026-11-12T16:00:00Z")),
                out: true,
            },
            Window {
                period: Period::Weekly,
                used_percent: 12.5,
                resets_at: None,
                out: false,
            },
        ],
        fable: Some(FableUsage {
            used_percent: 19.0,
            resets_at: Some(at("2026-11-17T08:00:00Z")),
            out: false,
            share_of_weekly_percent: Some(50.0),
        }),
        plan: Some(Plan {
            id: "pro".into(),
            name: Some("Pro".into()),
        }),
        read_at: at("2026-11-12T15:04:04.5Z"),
        source: UsageSource::StandIn,
        rate_limited_until: Some(at("2026-11-12T15:09:04Z")),
        resets: Some(resets()),
        unlisted_resets: None,
    })
}

fn resets() -> Resets {
    Resets {
        count: 4,
        usable_count: 1,
        kinds: vec![
            ResetGroup {
                kind: ResetKind::Full,
                count: 1,
                usable_count: 1,
                reasons: vec![],
                usable_at: None,
            },
            ResetGroup {
                kind: ResetKind::Fable,
                count: 3,
                usable_count: 0,
                reasons: vec![UnusableReason::Cooldown, UnusableReason::BlockedWeekly],
                usable_at: Some(at("2026-12-08T09:00:00Z")),
            },
        ],
        next_expires_at: Some(at("2026-12-10T22:00:00Z")),
        items: vec![
            Reset {
                id: "g_full".into(),
                kind: ResetKind::Full,
                label: None,
                clears: vec!["five_hour".into(), "seven_day".into()],
                count: 1,
                expires_at: None,
                usable: Some(true),
                reason: None,
            },
            Reset {
                id: "g_fable".into(),
                kind: ResetKind::Fable,
                label: Some("Fable".into()),
                clears: vec!["seven_day_overage_included".into()],
                count: 3,
                expires_at: Some(at("2026-12-10T22:00:00Z")),
                usable: Some(false),
                reason: Some(UnusableReason::NeedsLimit),
            },
            Reset {
                id: "c1".into(),
                kind: ResetKind::Weekly,
                label: None,
                clears: vec![],
                count: 1,
                expires_at: None,
                usable: None,
                reason: Some(UnusableReason::NotUsableNow),
            },
        ],
    }
}

fn spent() -> SpentReset {
    SpentReset {
        id: "g_full".into(),
        kind: ResetKind::FiveHour,
    }
}

fn usages() -> Vec<Usage> {
    vec![
        known_usage(),
        Usage::Unknown {
            rate_limited_until: Some(at("2026-11-12T15:10:00Z")),
        },
    ]
}

fn actives() -> Vec<ActiveAccount> {
    vec![
        ActiveAccount::Saved(id("user-1/org-1", "work")),
        ActiveAccount::Unsaved,
        ActiveAccount::None,
    ]
}

fn app_entry(active: ActiveAccount) -> AppEntry {
    AppEntry {
        app: App::ClaudeCode,
        service: Service::Anthropic,
        setup_problem: Some(SetupProblem {
            code: SetupProblemCode::Environment,
            message: "ANTHROPIC_API_KEY is set, so Claude Code bypasses the saved login".into(),
        }),
        auto_swap: Some(AutoSwap {
            on: true,
            follows_default: true,
        }),
        active,
        last_switch: Some(LastSwitch {
            at: at("2026-11-12T15:03:50Z"),
            to: id("user-1/org-1", "work"),
        }),
        settling_until: Some(at("2026-11-12T15:04:25Z")),
        chat_signed_out: false,
        threadless_rollouts: 0,
        accounts: usages().into_iter().map(account).collect(),
    }
}

fn accounts() -> Accounts {
    Accounts {
        as_of: at("2026-11-12T15:04:05Z"),
        apps: actives().into_iter().map(app_entry).collect(),
    }
}

fn early_switches() -> Vec<EarlySwitch> {
    vec![
        EarlySwitch::Default,
        EarlySwitch::Off,
        EarlySwitch::Percent { percent: 70 },
    ]
}

fn settings(early_switch: EarlySwitch) -> SettingsView {
    SettingsView {
        auto_swap: AutoSwapSettings {
            default: true,
            apps: vec![AppAutoSwap {
                app: App::Codex,
                on: false,
                follows_default: false,
            }],
        },
        debug: DebugSettings {
            log: true,
            early_switch,
            overrides: true,
        },
    }
}

fn warnings() -> Vec<Warning> {
    vec![Warning {
        code: WarningCode::ReopenFailed,
        message: "claude-desktop: couldn't reopen the Claude app. Open it yourself.".into(),
    }]
}

fn requests() -> Vec<Request> {
    let by_key = || AccountRef::Key("user-1/org-1".into());
    let mut requests = vec![
        Request::AccountsList {
            apps: Some(vec![App::ClaudeCode, App::Codex]),
            refresh: true,
            environment: Some(environment()),
        },
        Request::AccountsUse {
            app: App::ClaudeCode,
            account: by_key(),
            environment: Some(environment()),
        },
        Request::AccountsNext {
            app: App::Codex,
            environment: None,
        },
        Request::AccountsRename {
            app: App::ClaudeCode,
            account: by_key(),
            new_name: "home".into(),
            environment: None,
        },
        Request::AccountsRemove {
            app: App::Codex,
            account: AccountRef::Name("old".into()),
            environment: None,
        },
        Request::AccountsReset {
            app: None,
            account: AccountRef::Name("work".into()),
            kind: None,
            reset_id: Some("g_full".into()),
            environment: Some(environment()),
        },
        Request::AccountsReset {
            app: Some(App::Codex),
            account: by_key(),
            kind: Some(ResetKind::Fable),
            reset_id: None,
            environment: None,
        },
        Request::AccountsVerify,
        Request::SettingsGet,
        Request::SettingsSetAutoSwap {
            app: None,
            value: AutoSwapSetting::Off,
        },
        Request::SessionTurnEnded(TurnEnded {
            app: App::ClaudeCode,
            session: Session {
                id: "0f3c9a21".into(),
                transcript_path: Some("/src/app/0f3c9a21.jsonl".into()),
                cwd: Some("/src/app".into()),
            },
            outcome: TurnOutcome::UsageLimit,
            waits: false,
            app_pid: Some(4242),
            environment: Some(environment()),
        }),
        Request::SessionHold {
            app: App::Codex,
            session: SessionRef {
                id: "0199a213-81c0-7800-8aa1-bbab2a035a53".into(),
            },
        },
        Request::SessionRecovery {
            app: App::Codex,
            session: Session {
                id: "0199a213-81c0-7800-8aa1-bbab2a035a53".into(),
                transcript_path: Some("/src/app/rollout.jsonl".into()),
                cwd: None,
            },
            turn_id: "turn-1".into(),
            claim: "claim-1".into(),
            action: RecoveryAction::Limit,
            environment: Some(environment()),
        },
        Request::SignInBegin {
            app: App::Codex,
            environment: Some(environment()),
        },
        Request::SignInFinish { sign_in: "si-1".into() },
        Request::SignInCancel { sign_in: "si-1".into() },
        Request::EventsSubscribe {
            apps: None,
            environment: None,
        },
        Request::DaemonShutdown,
    ];
    requests.extend(
        early_switches()
            .into_iter()
            .map(|early_switch| Request::SettingsSetDebug {
                log: Some(false),
                early_switch: Some(early_switch),
            }),
    );
    requests
}

fn outcomes() -> Vec<Outcome> {
    let mut outcomes = vec![
        Outcome::Accounts { accounts: accounts() },
        Outcome::Switched {
            app: App::ClaudeCode,
            from: Some(id("user-2/org-1", "personal")),
            account: account(known_usage()),
            picked: Some(Picked::MostRoom),
            sessions_stay: true,
            warnings: warnings(),
        },
        Outcome::AlreadyOn {
            app: App::ClaudeCode,
            account: account(known_usage()),
        },
        Outcome::Renamed {
            app: App::ClaudeCode,
            old_name: "personal".into(),
            account: account(known_usage()),
        },
        Outcome::Removed {
            app: App::Codex,
            account: id("user-3/acct-1", "old"),
        },
        Outcome::Verified {
            misfiled: vec![Misfiled {
                app: App::ClaudeCode,
                account: id("user-1/org-1", "work"),
            }],
        },
        Outcome::Continue {
            message: "[hotswap] Continue.".into(),
            account: id("user-2/org-1", "personal"),
            switched: true,
            restart: false,
        },
        Outcome::Done {
            reason: DoneReason::HandedOff,
        },
        Outcome::SessionHeld {
            app: App::Codex,
            session_id: "0199a213-81c0-7800-8aa1-bbab2a035a53".into(),
        },
        Outcome::SignedIn {
            app: App::Codex,
            account: account(known_usage()),
            new_account: true,
            warnings: vec![],
            out: None,
        },
        Outcome::SignInUnconfirmed { app: App::ClaudeCode },
        Outcome::SignInCancelled,
        Outcome::Subscribed {
            run_id: "7f3a9c0e".into(),
            settings: settings(EarlySwitch::Default),
            accounts: accounts(),
        },
        Outcome::ShuttingDown,
    ];
    outcomes.extend(early_switches().into_iter().map(|early_switch| Outcome::Settings {
        settings: settings(early_switch),
    }));
    outcomes.extend(signed_in_outs().into_iter().map(|then| Outcome::SignedIn {
        app: App::ClaudeCode,
        account: account(known_usage()),
        new_account: false,
        warnings: vec![],
        out: Some(SignedInOut {
            back_at: Some(at("2026-11-12T20:40:00Z")),
            then,
            message: "claude-code: work is out until 3:40 PM, so hotswap switched to personal".into(),
        }),
    }));
    outcomes.extend(sign_in_steps().into_iter().map(|step| Outcome::SignInStarted {
        sign_in: "si-1".into(),
        app: App::Codex,
        expires_at: at("2026-11-12T15:34:05Z"),
        step,
        warnings: warnings(),
    }));
    outcomes.extend(spent_resets());
    outcomes
}

/// A spend, with each thing the app's active account can do after it.
fn spent_resets() -> Vec<Outcome> {
    vec![
        Outcome::ResetSpent {
            app: App::ClaudeCode,
            account: account(known_usage()),
            reset: spent(),
            cleared: vec!["five_hour".into()],
            windows_reset: Some(2),
            active: AfterReset::Switched {
                from: Some(id("user-2/org-1", "home")),
                to: id("user-3/org-1", "spare"),
                active_out: true,
                warnings: warnings(),
            },
            waits_ended: 2,
            threads_continuing: 1,
        },
        codex_spent(AfterReset::AutoSwapOff {
            on: Some(id("user-2/org-1", "home")),
        }),
        codex_spent(AfterReset::Banked {
            on: Some(id("user-2/org-1", "home")),
        }),
        codex_spent(AfterReset::AlreadyOn),
        codex_spent(AfterReset::StayedOut {
            on: Some(id("user-2/org-1", "home")),
        }),
        codex_spent(AfterReset::SwitchFailed {
            on: None,
            to: id("user-3/org-1", "spare"),
            message: "The Codex app did not quit.".into(),
        }),
    ]
}

/// A Codex spend after which the app did `active`, and nothing carried on.
fn codex_spent(active: AfterReset) -> Outcome {
    Outcome::ResetSpent {
        app: App::Codex,
        account: account(known_usage()),
        reset: spent(),
        cleared: vec![],
        windows_reset: None,
        active,
        waits_ended: 0,
        threads_continuing: 0,
    }
}

fn signed_in_outs() -> Vec<AfterSignedInOut> {
    vec![
        AfterSignedInOut::Switched {
            to: id("user-2/org-1", "personal"),
        },
        AfterSignedInOut::AutoSwapOff,
        AfterSignedInOut::NoAccountWithRoom,
        AfterSignedInOut::SwitchFailed {
            message: "The Codex app did not quit. Quit it yourself and try again.".into(),
        },
    ]
}

fn sign_in_steps() -> Vec<SignInStep> {
    vec![
        SignInStep::Run(RunCommand {
            program: "codex".into(),
            args: vec!["login".into()],
            add_env: BTreeMap::from([("CODEX_HOME".into(), "/data/sign-in/si-1".into())]),
        }),
        SignInStep::InApp,
    ]
}

fn progress() -> Vec<Progress> {
    vec![
        Progress::Settling {
            until: at("2026-11-12T15:04:40Z"),
        },
        Progress::Waiting {
            until: at("2026-11-12T16:01:00Z"),
            back_at: at("2026-11-12T16:00:00Z"),
        },
    ]
}

fn events() -> Vec<Event> {
    vec![
        Event::AppChanged {
            entry: app_entry(ActiveAccount::None),
        },
        Event::SettingsChanged {
            settings: settings(EarlySwitch::Off),
        },
        Event::Switched {
            app: App::ClaudeCode,
            from: None,
            to: id("user-1/org-1", "work"),
            trigger: SwitchTrigger::UsageLimit,
        },
        Event::AccountSaved {
            app: App::Codex,
            account: id("user-3/acct-1", "side"),
        },
        Event::SignedOut {
            app: App::ClaudeCode,
            account: id("user-1/org-1", "work"),
            reason: SignedOutReason::Rejected,
            message: "signed out".into(),
        },
        Event::AccountBack {
            app: App::ClaudeCode,
            account: id("user-1/org-1", "work"),
        },
        Event::LimitHit {
            app: App::ClaudeCode,
            session_id: "s1".into(),
            account: Some(id("user-1/org-1", "work")),
            decision: LimitDecision::Wait,
            reason: "every account is out".into(),
        },
        Event::SessionWaiting {
            app: App::ClaudeCode,
            session_id: "s1".into(),
            until: at("2026-11-12T16:01:00Z"),
            back_at: at("2026-11-12T16:00:00Z"),
        },
        Event::SessionResumed {
            app: App::Codex,
            session_id: "t1".into(),
            account: id("user-3/acct-1", "side"),
        },
        Event::ResetSpent {
            app: App::ClaudeCode,
            account: id("user-1/org-1", "work"),
            reset: spent(),
        },
        Event::DaemonStopping,
    ]
}

fn errors() -> Vec<ApiError> {
    let error = |code, details| ApiError {
        code,
        message: "refused".into(),
        details,
    };
    vec![
        error(ErrorCode::TooFewAccounts, None),
        error(
            ErrorCode::BadRequest,
            Some(ErrorDetails::BadRequest {
                field: "new_name".into(),
            }),
        ),
        error(
            ErrorCode::UnsupportedVersion,
            Some(ErrorDetails::UnsupportedVersion { api_version: 1 }),
        ),
        error(
            ErrorCode::SetupProblem,
            Some(ErrorDetails::SetupProblem {
                app: App::Codex,
                problem: SetupProblem {
                    code: SetupProblemCode::Keyring,
                    message: "CODEX_HOME stores logins in the keyring".into(),
                },
            }),
        ),
        error(
            ErrorCode::SignedOut,
            Some(ErrorDetails::SignedOut {
                reason: SignedOutReason::LoggedOut,
                email: None,
            }),
        ),
        error(
            ErrorCode::NoAccountWithRoom,
            Some(ErrorDetails::NoAccountWithRoom {
                first_back_at: Some(at("2026-11-12T16:00:00Z")),
                any_signed_out: true,
            }),
        ),
        error(
            ErrorCode::AmbiguousAccount,
            Some(ErrorDetails::AmbiguousAccount {
                apps: vec![App::ClaudeCode, App::Codex],
            }),
        ),
        error(
            ErrorCode::ResetNotUsable,
            Some(ErrorDetails::ResetNotUsable {
                reasons: vec![UnusableReason::Cooldown],
                resets: Some(Box::new(resets())),
            }),
        ),
        error(
            ErrorCode::NoSuchReset,
            Some(ErrorDetails::NoSuchReset {
                kind: Some(ResetKind::Full),
                reset_id: None,
                resets: Box::new(resets()),
            }),
        ),
        error(
            ErrorCode::ResetRefused,
            Some(ErrorDetails::ResetRefused {
                answer: "not_limited".into(),
                reason: Some("not_limited".into()),
            }),
        ),
        error(ErrorCode::ResetsUnknown, None),
        error(ErrorCode::NoResets, None),
        error(ErrorCode::NoSuchReset, None),
        error(ErrorCode::ResetFailed, None),
    ]
}

fn daemon_messages() -> Vec<DaemonMessage> {
    let hello = DaemonMessage::Hello(DaemonHello {
        api_version: API_VERSION,
        daemon: DaemonInfo {
            version: "0.2.0".into(),
            run_id: "7f3a9c0e".into(),
        },
        capabilities: capabilities(),
    });
    let progress = progress()
        .into_iter()
        .map(|progress| DaemonMessage::Progress { progress });
    let results = outcomes().into_iter().map(|result| DaemonMessage::Result { result });
    let errors = errors().into_iter().map(|error| DaemonMessage::Error { error });
    let events = events().into_iter().zip(1..).map(|(event, seq)| {
        DaemonMessage::Event(EventEnvelope {
            seq,
            at: at("2026-11-12T15:20:11Z"),
            event,
        })
    });
    [hello]
        .into_iter()
        .chain(progress)
        .chain(results)
        .chain(errors)
        .chain(events)
        .collect()
}

fn client_hello() -> ClientHello {
    ClientHello {
        api_version: API_VERSION,
        client: ClientInfo {
            name: "example-app".into(),
            version: "1.2.0".into(),
        },
    }
}

fn through_a_frame<T: Serialize + DeserializeOwned>(message: &T) -> T {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, message).unwrap();
    read_frame(&mut Cursor::new(bytes)).unwrap()
}

fn json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn every_client_message_reads_back_as_sent() {
    assert_eq!(through_a_frame(&client_hello()), client_hello());
    for request in requests() {
        assert_eq!(through_a_frame(&request), request);
        assert_eq!(json(&request)["type"], request.kind());
    }
}

#[test]
fn every_daemon_message_reads_back_as_sent() {
    for message in daemon_messages() {
        assert_eq!(through_a_frame(&message), message);
    }
}

#[test]
fn the_samples_cover_every_variant_of_every_union() {
    let samples: BTreeMap<&str, Vec<Value>> = BTreeMap::from([
        ("Request", requests().iter().map(json).collect()),
        ("DaemonMessage", daemon_messages().iter().map(json).collect()),
        ("Outcome", outcomes().iter().map(json).collect()),
        ("Progress", progress().iter().map(json).collect()),
        ("Event", events().iter().map(json).collect()),
        (
            "ErrorDetails",
            errors()
                .iter()
                .filter_map(|error| error.details.as_ref())
                .map(json)
                .collect(),
        ),
        ("ActiveAccount", actives().iter().map(json).collect()),
        (
            "AfterReset",
            outcomes()
                .iter()
                .filter_map(|outcome| match outcome {
                    Outcome::ResetSpent { active, .. } => Some(json(active)),
                    _ => None,
                })
                .collect(),
        ),
        ("Usage", usages().iter().map(json).collect()),
        ("EarlySwitch", early_switches().iter().map(json).collect()),
        ("SignInStep", sign_in_steps().iter().map(json).collect()),
        ("AfterSignedInOut", signed_in_outs().iter().map(json).collect()),
    ]);
    let unions = common::tagged_unions(&api_schema());
    assert_eq!(
        unions.keys().map(String::as_str).collect::<Vec<_>>(),
        samples.keys().copied().collect::<Vec<_>>(),
        "every union in the schema has samples here"
    );
    for (name, values) in samples {
        let kinds: BTreeSet<String> = values
            .iter()
            .map(|value| value["type"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(kinds, unions[name], "the samples of {name}");
    }
}

/// Adds a field to every object, as a newer daemon or client might. `add_env` is a map of variables, not
/// an object with fields, so it is left alone.
fn with_added_fields(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let value = if key == "add_env" {
                        value
                    } else {
                        with_added_fields(value)
                    };
                    (key, value)
                })
                .chain([("added_later".to_owned(), Value::from(true))])
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(with_added_fields).collect()),
        other => other,
    }
}

#[test]
fn fields_added_later_are_ignored_everywhere() {
    for request in requests() {
        let read: Request = serde_json::from_value(with_added_fields(json(&request))).unwrap();
        assert_eq!(read, request);
    }
    for message in daemon_messages() {
        let read: DaemonMessage = serde_json::from_value(with_added_fields(json(&message))).unwrap();
        assert_eq!(read, message);
    }
}

#[test]
fn every_option_is_written_even_when_empty() {
    let switched = DaemonMessage::Result {
        result: Outcome::Switched {
            app: App::Codex,
            from: None,
            account: AccountEntry {
                email: None,
                expires_at: None,
                signed_out: None,
                renewal_failed: None,
                ..account(Usage::Unknown {
                    rate_limited_until: None,
                })
            },
            picked: None,
            sessions_stay: false,
            warnings: vec![],
        },
    };
    let written = json(&switched);
    for field in [
        "/result/from",
        "/result/picked",
        "/result/account/email",
        "/result/account/expires_at",
        "/result/account/signed_out",
        "/result/account/renewal_failed",
        "/result/account/usage/rate_limited_until",
    ] {
        assert_eq!(written.pointer(field), Some(&Value::Null), "{field}");
    }
}
