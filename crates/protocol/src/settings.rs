//! The settings a client may see and change. Where the apps are and the debug endpoints stay private to
//! the daemon.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::App;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsView {
    pub auto_swap: AutoSwapSettings,
    pub debug: DebugSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutoSwapSettings {
    /// For every app that can auto-swap and has no setting of its own.
    pub default: bool,
    /// Each app that can auto-swap.
    pub apps: Vec<AppAutoSwap>,
}

/// One app's auto-swap, as it is in effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppAutoSwap {
    pub app: App,
    pub on: bool,
    /// The app has no setting of its own and follows the default.
    pub follows_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DebugSettings {
    /// Detailed logging.
    pub log: bool,
    pub early_switch: EarlySwitch,
    /// Whether any debug setting other than `log` is set.
    pub overrides: bool,
}

/// When an account counts as nearly out, so a session's turn end moves off it early.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EarlySwitch {
    /// hotswap's own percentage, 90%.
    Default,
    Off,
    Percent {
        percent: u8,
    },
    /// A kind from a newer daemon that this build doesn't know.
    #[serde(other)]
    #[schemars(skip)]
    Other,
}

/// A value for one app's auto-swap, or for the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutoSwapSetting {
    On,
    Off,
    /// Follow the default; for an app only.
    Default,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_early_switch_is_a_union_on_type() {
        assert_eq!(
            serde_json::to_value(EarlySwitch::Percent { percent: 70 }).unwrap(),
            json!({"type": "percent", "percent": 70})
        );
        assert_eq!(
            serde_json::to_value(EarlySwitch::Default).unwrap(),
            json!({"type": "default"})
        );
    }
}
