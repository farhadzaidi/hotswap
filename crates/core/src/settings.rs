//! What `settings.json` holds, its defaults, and its rules.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::{AccountKey, App};
use crate::remote::setup::RemoteSettings;

/// How long after a switch every running Claude Code session uses the new login. Sessions re-read the
/// login at most every 30 seconds.
const SETTLE: SignedDuration = SignedDuration::from_secs(35);

/// The early-switch percentage.
const EARLY_SWITCH_PERCENT: u8 = 90;

/// The least time between two early checks of an app.
const EARLY_CHECK_SPACING: SignedDuration = SignedDuration::from_mins(5);

/// The early-switch percentages a person may choose.
pub const EARLY_SWITCH_RANGE: std::ops::RangeInclusive<u8> = 50..=99;

/// hotswap's settings. Only the daemon writes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The auto-swap default for every app that can auto-swap.
    pub auto_swap: bool,
    /// Apps whose auto-swap differs from the default.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) app_auto_swap: BTreeMap<App, bool>,
    /// Reserve accounts per app, by account key so a rename keeps them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    reserves: BTreeMap<App, BTreeSet<AccountKey>>,
    pub paths: Paths,
    pub debug: DebugSettings,
    /// The orchestrator's folder, mode, and title, once remote is set up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteSettings>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_swap: true,
            app_auto_swap: BTreeMap::new(),
            reserves: BTreeMap::new(),
            paths: Paths::default(),
            debug: DebugSettings::default(),
            remote: None,
        }
    }
}

/// Where the apps and the `codex` binary are. `None` means the default for the OS.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Paths {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_desktop: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_app: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<PathBuf>,
}

/// Detailed logging and the overrides for testing. `help` doesn't mention them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DebugSettings {
    pub log: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub early_switch: Option<EarlySwitch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) settle_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) early_check_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoints: Option<Endpoints>,
    /// Keep every password-store item in files in hotswap's data folder, as on a machine with no password
    /// store: the vault key, and on macOS Claude Code's tokens and the desktop app's safe-storage password.
    pub file_stores: bool,
}

impl DebugSettings {
    /// Whether any override is set; detailed logging alone isn't one.
    pub fn has_overrides(&self) -> bool {
        Self {
            log: self.log,
            ..Self::default()
        } != *self
    }
}

/// How `settings.json` writes an early switch that is off.
const EARLY_SWITCH_OFF: &str = "off";

/// The early-switch override: another percentage, or off. Stored as a number or `"off"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "EarlySwitchRepr", into = "EarlySwitchRepr")]
pub enum EarlySwitch {
    Percent(u8),
    Off,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum EarlySwitchRepr {
    Percent(u8),
    Word(String),
}

impl TryFrom<EarlySwitchRepr> for EarlySwitch {
    type Error = String;

    fn try_from(repr: EarlySwitchRepr) -> Result<Self, Self::Error> {
        match repr {
            EarlySwitchRepr::Percent(percent) => Ok(EarlySwitch::Percent(percent)),
            EarlySwitchRepr::Word(word) if word == EARLY_SWITCH_OFF => Ok(EarlySwitch::Off),
            EarlySwitchRepr::Word(word) => Err(format!("expected a percentage or \"off\", not {word:?}")),
        }
    }
}

impl From<EarlySwitch> for EarlySwitchRepr {
    fn from(early_switch: EarlySwitch) -> Self {
        match early_switch {
            EarlySwitch::Percent(percent) => EarlySwitchRepr::Percent(percent),
            EarlySwitch::Off => EarlySwitchRepr::Word(String::from(EARLY_SWITCH_OFF)),
        }
    }
}

/// Base URLs that replace the four hosts hotswap calls, so tests reach fake servers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Endpoints {
    /// The Anthropic API: profile and usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic: Option<String>,
    /// Anthropic token renewal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_token: Option<String>,
    /// The ChatGPT usage API.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chatgpt: Option<String>,
    /// OpenAI token renewal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openai_token: Option<String>,
}

/// A setting that breaks a rule.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingsError {
    #[error("claude-desktop can't switch on its own, because it has no usage-limit hook")]
    NoAutoSwap(App),
    #[error(
        "debug.early_switch must be from {min} to {max}, or \"off\", not {0}",
        min = EARLY_SWITCH_RANGE.start(),
        max = EARLY_SWITCH_RANGE.end()
    )]
    EarlySwitch(u8),
    #[error("debug.settle_seconds must be from 0 to {max}, not {0}", max = SETTLE.as_secs())]
    Settle(u32),
    #[error("debug.early_check_minutes must be from 0 to {max}, not {0}", max = EARLY_CHECK_SPACING.as_mins())]
    EarlyCheck(u32),
    #[error("debug.endpoints.{service} must start with http:// or https://, not {url}")]
    Endpoint { service: &'static str, url: String },
}

impl Settings {
    /// Checks every rule, such as after loading the file.
    ///
    /// # Errors
    ///
    /// Returns the first rule the settings break.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if let Some(&app) = self.app_auto_swap.keys().find(|app| !app.auto_swaps()) {
            return Err(SettingsError::NoAutoSwap(app));
        }
        let debug = &self.debug;
        if let Some(EarlySwitch::Percent(percent)) = debug.early_switch
            && !EARLY_SWITCH_RANGE.contains(&percent)
        {
            return Err(SettingsError::EarlySwitch(percent));
        }
        if let Some(seconds) = debug.settle_seconds.filter(|&s| i64::from(s) > SETTLE.as_secs()) {
            return Err(SettingsError::Settle(seconds));
        }
        if let Some(minutes) = debug
            .early_check_minutes
            .filter(|&m| i64::from(m) > EARLY_CHECK_SPACING.as_mins())
        {
            return Err(SettingsError::EarlyCheck(minutes));
        }
        if let Some(endpoints) = &debug.endpoints {
            for (service, url) in [
                ("anthropic", &endpoints.anthropic),
                ("anthropic_token", &endpoints.anthropic_token),
                ("chatgpt", &endpoints.chatgpt),
                ("openai_token", &endpoints.openai_token),
            ] {
                if let Some(url) = url.as_ref().filter(|url| !is_http_url(url)) {
                    return Err(SettingsError::Endpoint {
                        service,
                        url: url.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Whether `app` auto-swaps: its own setting, else the default. The desktop app never does.
    pub fn auto_swap(&self, app: App) -> bool {
        app.auto_swaps() && self.app_auto_swap.get(&app).copied().unwrap_or(self.auto_swap)
    }

    /// The app's own auto-swap setting, or `None` when it follows the default.
    pub fn own_auto_swap(&self, app: App) -> Option<bool> {
        self.app_auto_swap.get(&app).copied()
    }

    /// Sets one app's auto-swap, or with `None` returns it to the default.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoAutoSwap`] for the desktop app, which can't switch on its own.
    pub fn set_auto_swap(&mut self, app: App, on: Option<bool>) -> Result<(), SettingsError> {
        if !app.auto_swaps() {
            return Err(SettingsError::NoAutoSwap(app));
        }
        match on {
            Some(on) => self.app_auto_swap.insert(app, on),
            None => self.app_auto_swap.remove(&app),
        };
        Ok(())
    }

    pub fn is_reserve(&self, app: App, account: &AccountKey) -> bool {
        self.reserves.get(&app).is_some_and(|keys| keys.contains(account))
    }

    pub fn set_reserve(&mut self, app: App, account: &AccountKey, reserve: bool) {
        if reserve {
            self.reserves.entry(app).or_default().insert(account.clone());
        } else if let Some(keys) = self.reserves.get_mut(&app) {
            keys.remove(account);
            if keys.is_empty() {
                self.reserves.remove(&app);
            }
        }
    }

    /// The early-switch percentage, or `None` when the early switch is off.
    pub fn early_switch(&self) -> Option<u8> {
        match self.debug.early_switch {
            None => Some(EARLY_SWITCH_PERCENT),
            Some(EarlySwitch::Percent(percent)) => Some(percent),
            Some(EarlySwitch::Off) => None,
        }
    }

    pub fn settle(&self) -> SignedDuration {
        self.debug
            .settle_seconds
            .map_or(SETTLE, |seconds| SignedDuration::from_secs(seconds.into()))
    }

    pub fn early_check_spacing(&self) -> SignedDuration {
        self.debug
            .early_check_minutes
            .map_or(EARLY_CHECK_SPACING, |minutes| SignedDuration::from_mins(minutes.into()))
    }
}

fn is_http_url(url: &str) -> bool {
    ["http://", "https://"]
        .iter()
        .any(|scheme| url.len() > scheme.len() && url.starts_with(scheme))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> AccountKey {
        AccountKey::new(name, "org")
    }

    fn parse(json: &str) -> Settings {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn defaults_have_auto_swap_on_and_no_overrides() {
        let settings = Settings::default();
        assert!(settings.auto_swap(App::ClaudeCode));
        assert!(settings.auto_swap(App::Codex));
        assert_eq!(settings.early_switch(), Some(90));
        assert_eq!(settings.settle(), SignedDuration::from_secs(35));
        assert_eq!(settings.early_check_spacing(), SignedDuration::from_mins(5));
        assert!(!settings.debug.has_overrides());
        assert_eq!(settings.validate(), Ok(()));
    }

    #[test]
    fn an_empty_file_loads_as_the_defaults() {
        assert_eq!(parse("{}"), Settings::default());
    }

    #[test]
    fn an_app_setting_overrides_the_default_until_reset() {
        let mut settings = Settings {
            auto_swap: false,
            ..Settings::default()
        };
        settings.set_auto_swap(App::Codex, Some(true)).unwrap();
        assert!(settings.auto_swap(App::Codex));
        assert!(!settings.auto_swap(App::ClaudeCode));
        settings.set_auto_swap(App::Codex, None).unwrap();
        assert!(!settings.auto_swap(App::Codex));
    }

    #[test]
    fn the_desktop_app_never_auto_swaps() {
        let mut settings = Settings::default();
        assert!(!settings.auto_swap(App::ClaudeDesktop));
        assert_eq!(
            settings.set_auto_swap(App::ClaudeDesktop, Some(true)),
            Err(SettingsError::NoAutoSwap(App::ClaudeDesktop))
        );
        let loaded = parse(r#"{"app_auto_swap":{"claude-desktop":true}}"#);
        assert_eq!(loaded.validate(), Err(SettingsError::NoAutoSwap(App::ClaudeDesktop)));
    }

    #[test]
    fn reserve_marks_belong_to_one_app_and_account() {
        let mut settings = Settings::default();
        settings.set_reserve(App::ClaudeCode, &key("a"), true);
        assert!(settings.is_reserve(App::ClaudeCode, &key("a")));
        assert!(!settings.is_reserve(App::ClaudeDesktop, &key("a")));
        settings.set_reserve(App::ClaudeCode, &key("a"), false);
        assert!(!settings.is_reserve(App::ClaudeCode, &key("a")));
        assert!(settings.reserves.is_empty());
    }

    #[test]
    fn the_early_switch_can_move_or_turn_off() {
        let settings = parse(r#"{"debug":{"early_switch":75}}"#);
        assert_eq!(settings.early_switch(), Some(75));
        assert!(settings.debug.has_overrides());
        let settings = parse(r#"{"debug":{"early_switch":"off"}}"#);
        assert_eq!(settings.early_switch(), None);
    }

    #[test]
    fn the_early_switch_must_be_from_fifty_to_ninety_nine() {
        for (percent, ok) in [(49, false), (50, true), (99, true), (100, false)] {
            let settings = parse(&format!(r#"{{"debug":{{"early_switch":{percent}}}}}"#));
            assert_eq!(settings.validate().is_ok(), ok, "{percent}");
        }
        assert!(serde_json::from_str::<Settings>(r#"{"debug":{"early_switch":"on"}}"#).is_err());
    }

    #[test]
    fn test_timings_can_only_be_shorter() {
        let settings = parse(r#"{"debug":{"settle_seconds":2,"early_check_minutes":0}}"#);
        assert_eq!(settings.validate(), Ok(()));
        assert_eq!(settings.settle(), SignedDuration::from_secs(2));
        assert_eq!(settings.early_check_spacing(), SignedDuration::ZERO);
        let settings = parse(r#"{"debug":{"settle_seconds":36}}"#);
        assert_eq!(settings.validate(), Err(SettingsError::Settle(36)));
        let settings = parse(r#"{"debug":{"early_check_minutes":6}}"#);
        assert_eq!(settings.validate(), Err(SettingsError::EarlyCheck(6)));
    }

    #[test]
    fn endpoints_must_be_http_urls() {
        let settings = parse(r#"{"debug":{"endpoints":{"anthropic":"http://127.0.0.1:9000"}}}"#);
        assert_eq!(settings.validate(), Ok(()));
        let settings = parse(r#"{"debug":{"endpoints":{"chatgpt":"chatgpt.com"}}}"#);
        assert_eq!(
            settings.validate().unwrap_err().to_string(),
            "debug.endpoints.chatgpt must start with http:// or https://, not chatgpt.com"
        );
    }

    #[test]
    fn settings_survive_a_save_and_load() {
        let mut settings = Settings::default();
        settings.set_reserve(App::Codex, &key("a"), true);
        settings.set_auto_swap(App::ClaudeCode, Some(false)).unwrap();
        settings.debug.early_switch = Some(EarlySwitch::Off);
        settings.paths.codex = Some(PathBuf::from("/opt/codex"));
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
    }
}
