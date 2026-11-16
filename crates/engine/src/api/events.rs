//! Subscriptions: the clients that follow events, and what each one gets after every step of the loop.
//!
//! A step's events go out together, after the step: first the notices handlers put in the outbox, then
//! what comparing the saved logins with the step before finds, then the settings and each app entry that
//! changed since the subscriber was last sent them. Entries are built from memory and compared whole, so
//! no handler has to announce a change, and a value that changes by time alone goes out from a timer.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use hotswap_core::model::{AccountKey, App, SignedOutReason};
use hotswap_core::output::messages;
use hotswap_core::switching::limit;
use hotswap_protocol::accounts as api;
use hotswap_protocol::event::{Event, EventEnvelope, LimitDecision, SwitchTrigger};
use hotswap_protocol::remote as api_remote;
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_protocol::request::Environment;
use hotswap_protocol::settings::SettingsView;
use jiff::Timestamp;

use super::remote;
use super::{Responder, Unsent};
use crate::accounts::usage::Reads;
use crate::engine::Engine;
use crate::notice::{MoveTrigger, Notice, Trigger};
use crate::ports::Ports;
use crate::timers::Timer;

/// The subscribers, the outbox, and what the saved logins were after the last step.
#[derive(Debug, Default)]
pub(crate) struct Subscriptions {
    subscribers: Vec<Subscriber>,
    /// Subscribers whose snapshot was taken this step. They get events from the next step on, since the
    /// snapshot already shows this one.
    joining: Vec<Subscriber>,
    /// What handlers saw happen this step.
    outbox: Vec<Notice>,
    /// Each saved login's marks after the last step, kept while anyone subscribes.
    marks: Marks,
}

#[derive(Debug)]
struct Subscriber {
    responder: Responder,
    apps: BTreeSet<App>,
    /// The names of the variables set where the client runs the apps, which its entries are judged by.
    set_variables: Vec<String>,
    /// The entries and settings it was last sent.
    entries: BTreeMap<App, api::AppEntry>,
    settings: SettingsView,
    /// The number of its last event.
    seq: u64,
}

/// What the events about saved logins compare, by app and account.
type Marks = BTreeMap<(App, AccountKey), LoginMarks>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LoginMarks {
    signed_out: Option<SignedOutReason>,
    out: bool,
}

/// An event about one app, which only the subscribers of that app get.
struct AppEvent {
    app: App,
    event: Event,
}

impl Subscriber {
    /// Queues the events in order, each numbered. Stops at the first that can't be queued, which ends the
    /// subscription.
    fn send(&mut self, events: impl IntoIterator<Item = Event>, at: Timestamp) -> Result<(), Unsent> {
        for event in events {
            self.seq += 1;
            let envelope = EventEnvelope {
                seq: self.seq,
                at: at.into(),
                event,
            };
            self.responder.offer(DaemonMessage::Event(envelope))?;
        }
        Ok(())
    }
}

impl<P: Ports> Engine<P> {
    /// Answers a subscription with the run ID, the settings, and a snapshot of its apps read without a
    /// refresh, then keeps its responder for the events that follow.
    pub(super) async fn subscribe(
        &mut self,
        apps: BTreeSet<App>,
        environment: Option<Environment>,
        responder: Responder,
    ) {
        let set_variables = environment
            .map(|environment| environment.set_variables)
            .unwrap_or_default();
        let reads = self.list(&apps, false).await;
        let now = self.now();
        let entries = self.entries(&apps, &reads, &set_variables, now);
        let settings = self.settings_view();
        let result = Outcome::Subscribed {
            run_id: self.run_id.clone(),
            settings: settings.clone(),
            accounts: api::Accounts {
                as_of: now.into(),
                apps: entries.values().cloned().collect(),
            },
        };
        if responder.offer(DaemonMessage::Result { result }).is_err() {
            return;
        }
        self.subscriptions.joining.push(Subscriber {
            responder,
            apps,
            set_variables,
            entries,
            settings,
            seq: 0,
        });
    }

    /// Puts what a handler saw happen in the outbox, for the end of the step. Nobody hears it without a
    /// subscriber.
    pub(crate) fn notify(&mut self, notice: Notice) {
        if !self.subscriptions.subscribers.is_empty() {
            self.subscriptions.outbox.push(notice);
        }
    }

    /// Sends each subscriber this step's events, then sets the timer for the next change by time alone. Runs
    /// after each step, once the state is saved.
    pub(crate) fn publish(&mut self) {
        let outbox = mem::take(&mut self.subscriptions.outbox);
        let mut subscribers = mem::take(&mut self.subscriptions.subscribers);
        let joining = mem::take(&mut self.subscriptions.joining);
        let now = self.now();
        let marks = if subscribers.is_empty() && joining.is_empty() {
            Marks::new()
        } else {
            self.marks(now)
        };
        if !subscribers.is_empty() {
            let happened: Vec<AppEvent> = outbox
                .into_iter()
                .filter_map(|notice| self.notice_event(notice))
                .chain(self.mark_events(&self.subscriptions.marks, &marks))
                .collect();
            let settings = self.settings_view();
            subscribers.retain_mut(|subscriber| self.send_step(subscriber, &happened, &settings, now));
        }
        subscribers.extend(joining);
        self.subscriptions.subscribers = subscribers;
        self.subscriptions.marks = marks;
        self.set_entries_timer(now);
    }

    /// Ends every subscription as the daemon stops, each with `daemon_stopping`.
    pub(crate) fn end_subscriptions(&mut self) {
        let now = self.now();
        let subscriptions = mem::take(&mut self.subscriptions);
        for mut subscriber in subscriptions.subscribers.into_iter().chain(subscriptions.joining) {
            // One that fell behind or left gets nothing more either way.
            let _ = subscriber.send([Event::DaemonStopping], now);
        }
    }

    /// Sends one subscriber the step's events about its apps, the settings if they changed, and each of its
    /// apps' entries that changed. Returns whether its subscription goes on.
    fn send_step(
        &self,
        subscriber: &mut Subscriber,
        happened: &[AppEvent],
        settings: &SettingsView,
        now: Timestamp,
    ) -> bool {
        if subscriber.responder.is_closed() {
            return false;
        }
        let mut events: Vec<Event> = happened
            .iter()
            .filter(|happened| subscriber.apps.contains(&happened.app))
            .map(|happened| happened.event.clone())
            .collect();
        if *settings != subscriber.settings {
            subscriber.settings = settings.clone();
            events.push(Event::SettingsChanged {
                settings: settings.clone(),
            });
        }
        let entries = self.entries(&subscriber.apps, &Reads::new(), &subscriber.set_variables, now);
        for (app, entry) in entries {
            if subscriber.entries.get(&app) != Some(&entry) {
                subscriber.entries.insert(app, entry.clone());
                events.push(Event::AppChanged { entry });
            }
        }
        match subscriber.send(events, now) {
            Ok(()) => true,
            Err(Unsent::Closed) => false,
            Err(Unsent::Full) => {
                self.log("a subscriber fell behind, so its subscription ended");
                false
            }
        }
    }

    /// The event for a notice, about the accounts as they are named now. A notice about an account that is
    /// gone has none.
    fn notice_event(&self, notice: Notice) -> Option<AppEvent> {
        let id = |app, key: &AccountKey| self.account_id(app, key);
        let (app, event) = match notice {
            Notice::Switched { app, from, to, trigger } => (
                app,
                Event::Switched {
                    app: app.into(),
                    from: from.and_then(|from| id(app, &from)),
                    to: id(app, &to)?,
                    trigger: switch_trigger(trigger),
                },
            ),
            Notice::LimitHit {
                app,
                session,
                account,
                decision,
            } => (
                app,
                Event::LimitHit {
                    app: app.into(),
                    session_id: session.into(),
                    account: account.and_then(|account| id(app, &account)),
                    decision: limit_decision(&decision.outcome),
                    reason: decision.reason.to_string(),
                },
            ),
            Notice::SessionWaiting {
                app,
                session,
                until,
                back_at,
            } => (
                app,
                Event::SessionWaiting {
                    app: app.into(),
                    session_id: session.into(),
                    until: until.into(),
                    back_at: back_at.into(),
                },
            ),
            Notice::SessionResumed { app, session, account } => (
                app,
                Event::SessionResumed {
                    app: app.into(),
                    session_id: session.into(),
                    account: id(app, &account)?,
                },
            ),
            Notice::ResetSpent {
                app,
                account,
                id: reset,
                kind,
            } => (
                app,
                Event::ResetSpent {
                    app: app.into(),
                    account: id(app, &account)?,
                    reset: api::SpentReset {
                        id: reset,
                        kind: kind.into(),
                    },
                },
            ),
            Notice::RemoteMoved { sessions } => (
                App::ClaudeCode,
                Event::RemoteMoved {
                    sessions: sessions.iter().map(|moved| self.moved(moved)).collect(),
                },
            ),
            Notice::RemoteMovedBack { trigger, sessions } => (
                App::ClaudeCode,
                Event::RemoteMovedBack {
                    trigger: match trigger {
                        MoveTrigger::Command => api_remote::MoveTrigger::Command,
                        MoveTrigger::UsageLimit => api_remote::MoveTrigger::UsageLimit,
                    },
                    sessions: sessions.iter().map(|moved| self.moved(moved)).collect(),
                },
            ),
            Notice::OrchestratorChanged { state, restart } => (
                App::ClaudeCode,
                Event::OrchestratorChanged {
                    orchestrator: self.orchestrator_view(&state),
                    restart: restart.map(remote::restart_reason),
                },
            ),
        };
        Some(AppEvent { app, event })
    }

    /// Each saved login's marks now: whether it is signed out, and whether its last reading has it out.
    fn marks(&self, now: Timestamp) -> Marks {
        self.state
            .accounts
            .iter()
            .flat_map(|saved| {
                saved.logins.iter().map(|(&app, login)| {
                    let marks = LoginMarks {
                        signed_out: login.meta.signed_out.as_ref().map(|mark| mark.reason),
                        out: login.usage.is_out(now),
                    };
                    ((app, saved.account.key.clone()), marks)
                })
            })
            .collect()
    }

    /// What changed about the saved logins since the step before: a login new to its app, a new signed-out
    /// mark, and an account that was out and has room again.
    fn mark_events(&self, before: &Marks, after: &Marks) -> Vec<AppEvent> {
        let mut events = Vec::new();
        for ((app, key), now) in after {
            let Some(account) = self.account_id(*app, key) else {
                continue;
            };
            let app = *app;
            let event = |event| AppEvent { app, event };
            let Some(was) = before.get(&(app, key.clone())) else {
                events.push(event(Event::AccountSaved {
                    app: app.into(),
                    account,
                }));
                continue;
            };
            if let (None, Some(reason)) = (was.signed_out, now.signed_out) {
                events.push(event(Event::SignedOut {
                    app: app.into(),
                    account: account.clone(),
                    reason: reason.into(),
                    message: messages::signed_out_note(reason).to_owned(),
                }));
            }
            if was.out && !now.out {
                events.push(event(Event::AccountBack {
                    app: app.into(),
                    account,
                }));
            }
        }
        events
    }

    /// Keeps one timer, while anyone subscribes, at the next moment an entry changes by time alone: a
    /// reading ages, a rate limit or a settle time ends, or a window resets. Without subscribers there is
    /// none, so an idle daemon sleeps.
    fn set_entries_timer(&mut self, now: Timestamp) {
        self.timers.take(|timer| matches!(timer, Timer::EntriesChange));
        if self.subscriptions.subscribers.is_empty() {
            return;
        }
        let usage = self
            .state
            .accounts
            .iter()
            .flat_map(|saved| saved.logins.values())
            .filter_map(|login| login.usage.next_change(now));
        let settled = App::ALL.into_iter().filter_map(|app| self.settling_until(app, now));
        if let Some(at) = usage.chain(settled).min() {
            self.timers.add(at, Timer::EntriesChange);
        }
    }
}

fn switch_trigger(trigger: Trigger) -> SwitchTrigger {
    match trigger {
        Trigger::Command => SwitchTrigger::Command,
        Trigger::SignIn => SwitchTrigger::SignIn,
        Trigger::UsageLimit => SwitchTrigger::UsageLimit,
        Trigger::EarlySwitch => SwitchTrigger::EarlySwitch,
        Trigger::AccountBack => SwitchTrigger::AccountBack,
    }
}

fn limit_decision(outcome: &limit::Outcome) -> LimitDecision {
    match outcome {
        limit::Outcome::Stay { .. } => LimitDecision::Stay,
        limit::Outcome::Switch { .. } => LimitDecision::Switch,
        limit::Outcome::Wait { .. } => LimitDecision::Wait,
    }
}
