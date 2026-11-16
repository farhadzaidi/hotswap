//! The live tests: the real binary and daemon in a sandbox the `sandbox` tool brings up. One module per
//! area, and what they share: building the `hotswap` the tool runs, the tool itself, and tearing a sandbox
//! down however a test ends.
#![cfg(unix)]
// A setup step that fails should fail its test.
#![allow(clippy::unwrap_used)]

mod node_client;
mod remote;
mod scenario_files;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

const SANDBOX: &str = env!("CARGO_BIN_EXE_sandbox");

/// The `sandbox` tool, working on the sandbox at `root`.
fn sandbox(root: &Path) -> Command {
    let mut command = Command::new(SANDBOX);
    command.arg("--dir").arg(root);
    command
}

/// A folder for a test's sandbox. The daemon's socket lives inside it, so its path must stay short.
fn sandbox_root(name: &str) -> PathBuf {
    PathBuf::from(format!("/tmp/hs-test-{}-{name}", std::process::id()))
}

/// The sandbox runs the `hotswap` built beside it, which this package doesn't build by itself.
fn build_hotswap() {
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        let profile = Path::new(SANDBOX)
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .map_or("dev", |name| if name == "debug" { "dev" } else { name });
        let status = Command::new(env!("CARGO"))
            .args([
                "build",
                "--quiet",
                "--package",
                "hotswap",
                "--bin",
                "hotswap",
                "--profile",
                profile,
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap();
        assert!(status.success(), "building hotswap failed");
    });
}

/// Stops and removes the sandbox when the test ends, however it ends.
struct Teardown(PathBuf);

impl Drop for Teardown {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = sandbox(&self.0).args(["down", "--rm"]).output();
        }
    }
}

/// Checks that the sandbox at `root` is gone, and left no process behind.
fn assert_nothing_left(root: &Path) {
    let left = Command::new("pgrep")
        .args(["-fl", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        left.stdout.is_empty(),
        "processes left behind:\n{}",
        String::from_utf8_lossy(&left.stdout)
    );
    assert!(!root.exists(), "the sandbox folder was left behind");
}
