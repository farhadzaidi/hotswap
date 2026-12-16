//! The accounts snapshot: each app, its saved accounts, and their usage, as of one moment. Every value
//! that depends on time is already worked out as of then, so a client applies no rule of its own.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::time::Time;

/// A program whose login hotswap manages, named as in hotswap's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum App {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    /// An app from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Who issues an app's accounts. The two Claude apps share theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    /// A service from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Accounts and usage as of `as_of`, the daemon's time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Accounts {
    pub as_of: Time,
    /// One entry per app, in hotswap's order of apps.
    pub apps: Vec<AppEntry>,
}

/// One app: its setup, its active account, and its saved accounts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AppEntry {
    pub app: App,
    pub service: Service,
    /// While set, hotswap doesn't manage the app.
    pub setup_problem: Option<SetupProblem>,
    /// `null` for an app that can't auto-swap.
    pub auto_swap: Option<AutoSwap>,
    pub active: ActiveAccount,
    /// The last switch, by any client or by auto-swap.
    pub last_switch: Option<LastSwitch>,
    /// Until when running sessions may still use the previous login (`claude-code` only).
    pub settling_until: Option<Time>,
    /// The app has a login, but its chat is signed out (`claude-desktop` only).
    pub chat_signed_out: bool,
    /// How many files named like rollouts the daemon couldn't tell the thread of since it started, so
    /// auto-swap at a usage limit may miss those threads (`codex` only).
    #[serde(default)]
    pub threadless_rollouts: u32,
    /// The app's saved accounts, in the order hotswap first saved them.
    pub accounts: Vec<AccountEntry>,
}

/// Why hotswap doesn't manage an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupProblem {
    pub code: SetupProblemCode,
    /// What `hotswap list` shows.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SetupProblemCode {
    /// A variable that makes Claude Code bypass the saved login is set.
    Environment,
    NotInstalled,
    /// The app isn't made for this OS.
    NotAvailable,
    /// Codex keeps its logins in the keyring.
    Keyring,
    /// The app's setup couldn't be read.
    Unreadable,
    /// A code from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// An app's auto-swap setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutoSwap {
    pub on: bool,
    /// The app has no setting of its own and follows the default.
    pub follows_default: bool,
}

/// The login an app uses now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActiveAccount {
    Saved(AccountId),
    /// A login hotswap couldn't confirm, so it isn't saved.
    Unsaved,
    /// The app is signed out.
    None,
    /// A kind from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// An account, by its key and its name now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountId {
    /// Opaque, and unique among one service's accounts. Keep it: a rename changes the name.
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LastSwitch {
    pub at: Time,
    pub to: AccountId,
}

/// One saved account of an app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AccountEntry {
    pub key: String,
    pub name: String,
    pub email: Option<String>,
    /// The app uses this account now.
    pub in_use: bool,
    /// When the login stops working unless it is used.
    pub expires_at: Option<Time>,
    /// Set when the login no longer works; signing in to the account again repairs it.
    pub signed_out: Option<SignedOut>,
    /// Set when the daemon's last renewal of the saved login before it expires failed; it tries again a day
    /// later.
    #[serde(default)]
    pub renewal_failed: Option<RenewalFailed>,
    pub usage: Usage,
}

/// A renewal before expiry that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RenewalFailed {
    pub at: Time,
    /// Why, for people.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignedOut {
    pub at: Time,
    pub reason: SignedOutReason,
    /// What `hotswap list` shows.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignedOutReason {
    /// The service refused the login.
    Rejected,
    /// The login's renewal was refused.
    Expired,
    /// The app logged out of it.
    LoggedOut,
    /// A reason from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// An account's usage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "most accounts have a reading, and a snapshot holds a few; a box would only add an allocation"
)]
pub enum Usage {
    Known(KnownUsage),
    Unknown {
        /// Until when the service asked hotswap not to call.
        rate_limited_until: Option<Time>,
    },
    /// A kind from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// A usage reading, with what follows from it as of the snapshot's time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KnownUsage {
    pub status: Status,
    /// The higher window's percentage.
    pub peak_percent: f64,
    /// For an `out` account, when every full window has reset; `null` when that is unknown.
    pub back_at: Option<Time>,
    /// Only the windows the account's plan has.
    pub windows: Vec<Window>,
    /// Fable's own weekly allowance, which only some accounts have. It counts toward neither the status nor
    /// the peak.
    pub fable: Option<FableUsage>,
    /// The plan the service reports; Codex reports one, Anthropic doesn't.
    pub plan: Option<Plan>,
    /// When the service gave this reading.
    pub read_at: Time,
    pub source: UsageSource,
    /// Until when the service asked hotswap not to call, which keeps a `stand_in` reading standing in.
    pub rate_limited_until: Option<Time>,
    /// The account's banked resets with this reading; `null` when they couldn't be read.
    pub resets: Option<Resets>,
    /// How many resets the account holds when `resets` is `null` only because their list couldn't be read
    /// (Codex's credit count without its credit list); `null` otherwise.
    pub unlisted_resets: Option<u32>,
}

/// Fable's own weekly allowance. Once its reset time has passed, it shows 0% and no reset time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FableUsage {
    /// How much of Fable's own allowance is used, not of the whole weekly limit.
    pub used_percent: f64,
    pub resets_at: Option<Time>,
    /// The allowance is used up.
    pub out: bool,
    /// How much of the whole weekly limit the allowance is, in percent; `null` when the service doesn't say.
    pub share_of_weekly_percent: Option<f64>,
}

/// An account's plan at its service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// The service's own id for it, such as `pro`.
    pub id: String,
    /// The short name to show a person, such as `Pro`, or `null` when the id has none: no client shows the
    /// service's id to a person.
    pub name: Option<String>,
}

/// An account's banked resets, as of the snapshot's time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Resets {
    /// How many the account holds.
    pub count: u32,
    /// How many of them can be used now.
    pub usable_count: u32,
    /// Each kind held, in the order full, five-hour, weekly, Fable.
    pub kinds: Vec<ResetGroup>,
    /// The earliest end of any reset held.
    pub next_expires_at: Option<Time>,
    /// Each grant of resets, in the service's order.
    pub items: Vec<Reset>,
}

/// The resets of one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResetGroup {
    pub kind: ResetKind,
    pub count: u32,
    pub usable_count: u32,
    /// Why the others can't be used now.
    pub reasons: Vec<UnusableReason>,
    /// When the resets the weekly window holds (`blocked_weekly`) become usable: the weekly window's reset
    /// time, when that is known and ahead.
    pub usable_at: Option<Time>,
}

/// One grant of resets: a Codex credit is a grant of one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reset {
    /// What `accounts.reset` names it by.
    pub id: String,
    pub kind: ResetKind,
    pub label: Option<String>,
    /// The service's names for the windows it clears, such as `five_hour` and `seven_day`.
    pub clears: Vec<String>,
    pub count: u32,
    pub expires_at: Option<Time>,
    /// Whether it can be used now; `null` when the service says so only for the account (Codex).
    pub usable: Option<bool>,
    /// Why it can't be used now.
    pub reason: Option<UnusableReason>,
}

/// What a reset clears, as Claude Code names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResetKind {
    /// Every window.
    Full,
    FiveHour,
    Weekly,
    /// Gives back weekly usage.
    Fable,
    /// A kind from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Why a reset can't be used now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnusableReason {
    /// Another reset was spent moments ago.
    Cooldown,
    /// The weekly window is full.
    BlockedWeekly,
    /// It is held until the account reaches a limit.
    NeedsLimit,
    /// Codex counts fewer credits as applying now than the account holds, and doesn't say why. It only
    /// informs: a spend is still sent, and Codex's answer decides.
    NotApplicable,
    /// Any other reason, or none given.
    NotUsableNow,
    /// A reason from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// The reset a spend took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SpentReset {
    pub id: String,
    pub kind: ResetKind,
}

/// What the app's active account did after a spend, as when an account comes back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AfterReset {
    /// The app's auto-swap is off, so nothing followed the spend: no switch, and no session or thread
    /// carries on.
    AutoSwapOff {
        /// The active account; `null` when the app has no saved login active.
        on: Option<AccountId>,
    },
    /// The app uses the account already, and it has room.
    AlreadyOn,
    /// The active account was out, or near its limit, so the app switched to the account hotswap chose,
    /// which need not be the one the reset was spent on.
    Switched {
        /// The account the app used; `null` when hotswap couldn't name it.
        from: Option<AccountId>,
        to: AccountId,
        /// Whether the account the app left was out; otherwise it was at the early-switch percentage.
        active_out: bool,
        /// What the switch stopped and couldn't bring back.
        warnings: Vec<Warning>,
    },
    /// The active account has room, or its usage is unknown, so the app stays on it, and the account the
    /// reset was spent on is ready when needed.
    Banked {
        /// The active account; `null` when the app has no saved login active.
        on: Option<AccountId>,
    },
    /// The active account is out, and no other account has room, so the app stays on it.
    StayedOut {
        /// The active account; `null` when hotswap couldn't name it.
        on: Option<AccountId>,
    },
    /// The switch failed.
    SwitchFailed {
        /// The active account, which the app still uses; `null` when hotswap couldn't name it.
        on: Option<AccountId>,
        /// The account the switch was to.
        to: AccountId,
        /// Why, for people.
        message: String,
    },
    /// A kind from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ready,
    /// The peak is 80% or more.
    Low,
    /// A window is full.
    Out,
    /// A status from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Where a reading came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// Read for this request.
    Fresh,
    /// Reused, because it is under 20 seconds old.
    Recent,
    /// The last reading, standing in while the service won't give one.
    StandIn,
    /// A source from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// One usage-limit period. A window whose reset time has passed shows 0% and no reset time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Window {
    pub period: Period,
    /// Can pass 100.
    pub used_percent: f64,
    pub resets_at: Option<Time>,
    /// The window is full.
    pub out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    FiveHour,
    Weekly,
    /// A period from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// Why `accounts.next` chose the account it switched to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Picked {
    /// The lowest peak usage, counting the other Claude app's account as fuller.
    MostRoom,
    /// No other account had room.
    OnlyOneWithRoom,
    /// A near tie on room, won by the weekly window that resets first.
    WeeklyResetsFirst,
    /// No account's usage was known, so the next in saved order.
    NextInLine,
    /// A reason from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// What a switch stopped and couldn't bring back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Warning {
    pub code: WarningCode,
    /// What to do about it.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WarningCode {
    /// The app was open and didn't reopen.
    ReopenFailed,
    /// Codex's background daemon didn't restart.
    RestartDaemonFailed,
    /// A code from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// A saved login whose token belongs to another account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Misfiled {
    pub app: App,
    pub account: AccountId,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn apps_are_written_as_their_command_names() {
        for (app, name) in [
            (App::ClaudeCode, "claude-code"),
            (App::ClaudeDesktop, "claude-desktop"),
            (App::Codex, "codex"),
        ] {
            assert_eq!(serde_json::to_value(app).unwrap(), name);
            assert_eq!(serde_json::from_value::<App>(json!(name)).unwrap(), app);
        }
        assert_eq!(serde_json::to_value(Service::OpenAi).unwrap(), "openai");
    }

    #[test]
    fn values_this_build_does_not_know_are_read_as_other() {
        assert_eq!(serde_json::from_value::<App>(json!("gemini")).unwrap(), App::Other);
        assert_eq!(
            serde_json::from_value::<Status>(json!("throttled")).unwrap(),
            Status::Other
        );
        assert_eq!(
            serde_json::from_value::<ActiveAccount>(json!({"type": "shared", "owner": "x"})).unwrap(),
            ActiveAccount::Other
        );
        assert_eq!(
            serde_json::from_value::<Usage>(json!({"type": "estimated", "percent": 3})).unwrap(),
            Usage::Other
        );
        assert_eq!(
            serde_json::from_value::<Picked>(json!("cheapest")).unwrap(),
            Picked::Other
        );
    }

    #[test]
    fn an_active_saved_account_carries_its_key_and_name() {
        let active = ActiveAccount::Saved(AccountId {
            key: "user-1/org-1".into(),
            name: "work".into(),
        });
        assert_eq!(
            serde_json::to_value(&active).unwrap(),
            json!({"type": "saved", "key": "user-1/org-1", "name": "work"})
        );
    }
}
