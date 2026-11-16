//! The settings that keep a throwaway home's hotswap away from the real machine. The live sandbox writes
//! them, and so do the binary's end-to-end tests on every OS.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The desktop app's stand-in under `apps`: at most an empty bundle, so the app can be installed but never
/// runs. Its name is no real app's, so opening it fails without reaching one.
pub fn desktop_stand_in(apps: &Path) -> PathBuf {
    apps.join("Claude Stand-in.app")
}

/// Settings that keep password-store items in files, send every service call to the fake servers at
/// `services_url`, and point the apps' paths under `apps`, where no real app is. `codex` is the `codex`
/// command hotswap runs.
pub fn guarded_settings(apps: &Path, codex: &Path, services_url: &str) -> Value {
    let url = services_url;
    json!({
        "paths": {
            "claude_desktop": desktop_stand_in(apps),
            "codex_app": apps.join("ChatGPT.app"),
            "codex": codex,
        },
        "debug": {
            "file_stores": true,
            "endpoints": {"anthropic": url, "anthropic_token": url, "chatgpt": url, "openai_token": url},
        },
    })
}
