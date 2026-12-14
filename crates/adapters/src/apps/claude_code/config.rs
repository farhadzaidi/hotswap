//! Writing Claude Code's `~/.claude.json`, which Claude Code and its running sessions write too. hotswap
//! writes it as Claude Code does: under Claude Code's own lock, from the file as it is just before the
//! write, keeping its mode, and never over a file that changed meanwhile or isn't a JSON object.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use hotswap_engine::ports::{ClaudeConfig, ConfigChange, ConfigUpdate, PortError};
use thiserror::Error;

use crate::blocking;
use crate::files::{self, Stamp};
use crate::json::{self, Object};

/// How long hotswap waits for another holder of Claude Code's lock, the age at which a lock nobody touches
/// counts as left behind, and how often a held lock is looked at again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LockTiming {
    wait: Duration,
    stale: Duration,
    poll: Duration,
}

/// Claude Code's own timing: a process touches the lock it holds every few seconds, and takes over a
/// lock left untouched for 10 seconds.
pub(crate) const CLAUDE_CODE_LOCK: LockTiming = LockTiming {
    wait: Duration::from_secs(5),
    stale: Duration::from_secs(10),
    poll: Duration::from_millis(50),
};

/// How many times a write is tried, and the pause before the next try, which gives a program that was
/// writing the file time to finish.
const TRIES: u32 = 2;
const RETRY_PAUSE: Duration = Duration::from_millis(100);

/// What Claude Code adds to the file's path to name its lock folder.
const LOCK_SUFFIX: &str = ".lock";

/// What a write does when the file is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IfMissing {
    Leave,
    /// Starts from an empty object.
    Create,
}

/// Why the file wasn't written. Each message is about "it", the file, which the caller names.
#[derive(Debug, Error)]
pub(crate) enum ConfigError {
    #[error("couldn't take Claude Code's lock on it within {} seconds", .0.as_secs())]
    Locked(Duration),
    #[error("{0}")]
    Unparsable(String),
    #[error("another program changed it while hotswap wrote it")]
    Raced,
    #[error("another program wrote over the change")]
    Overwritten,
    #[error("couldn't write the change as JSON: {0}")]
    Unwritable(serde_json::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Applies `change` to the JSON object in `path`, holding Claude Code's lock on it. A try that finds the
/// file unparsable or changed under it, or whose write another program overwrote, is tried once more; a
/// lock that can't be taken isn't, since waiting again would hold up a switch twice as long.
pub(crate) fn update(
    path: &Path,
    change: &dyn Fn(&Object) -> Object,
    if_missing: IfMissing,
    timing: LockTiming,
) -> Result<ConfigUpdate, ConfigError> {
    // A file that will be left missing needs no lock, and may have no folder to put one in.
    if if_missing == IfMissing::Leave && Stamp::of(path)?.is_none() {
        return Ok(ConfigUpdate::Missing);
    }
    let mut failure = ConfigError::Raced;
    for attempt in 0..TRIES {
        if attempt > 0 {
            thread::sleep(RETRY_PAUSE);
        }
        let tried = {
            let _lock = Lock::take(path, timing)?;
            try_once(path, change, if_missing)
        };
        failure = match tried {
            Ok(ConfigUpdate::Updated) => {
                // A Claude Code process that saves its own copy right after can undo the change.
                match read(path) {
                    Ok(Some((config, _))) if change(&config) == config => return Ok(ConfigUpdate::Updated),
                    _ => ConfigError::Overwritten,
                }
            }
            Ok(unwritten) => return Ok(unwritten),
            Err(error @ (ConfigError::Unparsable(_) | ConfigError::Raced)) => error,
            Err(error) => return Err(error),
        };
    }
    Err(failure)
}

/// One try, under the lock: read, change, and write when the change changes something and the file is
/// still as it was read.
fn try_once(
    path: &Path,
    change: &dyn Fn(&Object) -> Object,
    if_missing: IfMissing,
) -> Result<ConfigUpdate, ConfigError> {
    let (config, stamp) = match read(path)? {
        Some((config, stamp)) => (config, Some(stamp)),
        None if if_missing == IfMissing::Create => (Object::new(), None),
        None => return Ok(ConfigUpdate::Missing),
    };
    let changed = change(&config);
    if changed == config {
        return Ok(ConfigUpdate::Unchanged);
    }
    let bytes = json::to_pretty_bytes(&changed).map_err(ConfigError::Unwritable)?;
    if files::write_atomic_unless_changed(path, &bytes, stamp.as_ref())? {
        Ok(ConfigUpdate::Updated)
    } else {
        Err(ConfigError::Raced)
    }
}

/// The file's JSON object and its stamp, taken before it was read, or `None` when it is missing.
fn read(path: &Path) -> Result<Option<(Object, Stamp)>, ConfigError> {
    let Some(stamp) = Stamp::of(path)? else {
        return Ok(None);
    };
    let Some(bytes) = files::read_optional(path)? else {
        return Ok(None);
    };
    let config = json::parse_object(&bytes, "it").map_err(|error| ConfigError::Unparsable(error.to_string()))?;
    Ok(Some((config, stamp)))
}

/// Claude Code's lock on its config: an empty folder named after the file's path as given, a link's own
/// path included, so a Claude Code process that wants the file waits while hotswap holds it. Removed when
/// dropped.
struct Lock {
    path: PathBuf,
}

impl Lock {
    fn take(file: &Path, timing: LockTiming) -> Result<Self, ConfigError> {
        let mut name = file.as_os_str().to_owned();
        name.push(LOCK_SUFFIX);
        let path = PathBuf::from(name);
        let deadline = Instant::now() + timing.wait;
        loop {
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            let touched = match fs::metadata(&path).and_then(|meta| meta.modified()) {
                Ok(at) => at,
                // Released between the two looks, so it is free now.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let idle = SystemTime::now().duration_since(touched).unwrap_or_default();
            if idle > timing.stale && fs::remove_dir(&path).is_ok() {
                continue;
            }
            if Instant::now() >= deadline {
                return Err(ConfigError::Locked(timing.wait));
            }
            thread::sleep(timing.poll);
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // A lock that can't be removed is left for Claude Code to take over once it goes stale.
        let _ = fs::remove_dir(&self.path);
    }
}

/// Claude Code's `~/.claude.json`, as the engine changes it.
pub struct ClaudeConfigFile {
    path: PathBuf,
}

impl ClaudeConfigFile {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl ClaudeConfig for ClaudeConfigFile {
    async fn update(&self, change: ConfigChange) -> Result<ConfigUpdate, PortError> {
        let path = self.path.clone();
        blocking(move || {
            update(&path, &*change, IfMissing::Leave, CLAUDE_CODE_LOCK)
                .map_err(|error| PortError::new(error.to_string()))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Short timing, so a test waits for a lock in milliseconds rather than seconds.
    const QUICK: LockTiming = LockTiming {
        wait: Duration::from_millis(200),
        stale: Duration::from_millis(400),
        poll: Duration::from_millis(10),
    };

    fn set_a(config: &Object) -> Object {
        let mut config = config.clone();
        config.insert("a".into(), json!(1));
        config
    }

    fn config_file(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join(".claude.json");
        fs::write(&path, contents).unwrap();
        path
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn lock_folder(path: &Path) -> PathBuf {
        path.with_file_name(".claude.json.lock")
    }

    #[test]
    fn a_change_is_written_keeping_every_other_key_and_the_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), r#"{"keep": true}"#);
        let updated = update(&path, &set_a, IfMissing::Leave, QUICK).unwrap();
        assert_eq!(updated, ConfigUpdate::Updated);
        assert_eq!(read_json(&path), json!({"keep": true, "a": 1}));
        assert!(!lock_folder(&path).exists());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temporary file is left"
        );
    }

    #[test]
    fn a_change_that_changes_nothing_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), r#"{"a":1}"#);
        assert_eq!(
            update(&path, &set_a, IfMissing::Leave, QUICK).unwrap(),
            ConfigUpdate::Unchanged
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"a":1}"#);
    }

    #[test]
    fn a_missing_file_is_left_missing_unless_asked_to_create_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude.json");
        assert_eq!(
            update(&path, &set_a, IfMissing::Leave, QUICK).unwrap(),
            ConfigUpdate::Missing
        );
        assert!(!path.exists());
        assert_eq!(
            update(&path, &set_a, IfMissing::Create, QUICK).unwrap(),
            ConfigUpdate::Updated
        );
        assert_eq!(read_json(&path), json!({"a": 1}));
    }

    #[test]
    fn a_file_that_isnt_a_json_object_is_never_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), r#"{"keep": tr"#);
        let error = update(&path, &set_a, IfMissing::Create, QUICK).unwrap_err();
        assert_eq!(error.to_string(), "it isn't a JSON object (line 1, column 11)");
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"keep": tr"#);
        assert!(!lock_folder(&path).exists());
    }

    #[test]
    fn a_lock_another_process_holds_and_touches_fails_the_write_without_touching_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), "{}");
        fs::create_dir(lock_folder(&path)).unwrap();
        // A lock this new must not count as stale, however long a busy machine holds this test back.
        let held = LockTiming {
            stale: Duration::from_secs(120),
            ..QUICK
        };
        let started = Instant::now();
        let error = update(&path, &set_a, IfMissing::Leave, held).unwrap_err();
        assert!(matches!(error, ConfigError::Locked(_)), "{error}");
        assert!(started.elapsed() >= held.wait);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        assert!(lock_folder(&path).is_dir(), "another holder's lock stays");
    }

    #[test]
    fn a_lock_released_while_hotswap_waits_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), "{}");
        let lock = lock_folder(&path);
        fs::create_dir(&lock).unwrap();
        let holder = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            fs::remove_dir(&lock).unwrap();
        });
        // Only the release ends the wait: a busy machine can hold the holder back for longer than a short
        // limit, and the lock must not count as stale meanwhile.
        let patient = LockTiming {
            wait: Duration::from_secs(60),
            stale: Duration::from_secs(120),
            poll: Duration::from_millis(10),
        };
        assert_eq!(
            update(&path, &set_a, IfMissing::Leave, patient).unwrap(),
            ConfigUpdate::Updated
        );
        holder.join().unwrap();
        assert_eq!(read_json(&path), json!({"a": 1}));
    }

    #[test]
    fn a_lock_nobody_touched_for_the_stale_time_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), "{}");
        fs::create_dir(lock_folder(&path)).unwrap();
        let timing = LockTiming {
            wait: Duration::from_secs(5),
            stale: Duration::from_millis(100),
            poll: Duration::from_millis(10),
        };
        thread::sleep(Duration::from_millis(150));
        assert_eq!(
            update(&path, &set_a, IfMissing::Leave, timing).unwrap(),
            ConfigUpdate::Updated
        );
        assert!(!lock_folder(&path).exists());
    }

    #[test]
    fn a_file_another_program_changes_while_hotswap_writes_keeps_that_program_s_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), "{}");
        let other = path.clone();
        // The change runs between hotswap's read and its rename, as another program's write would.
        let racing = move |config: &Object| {
            fs::write(&other, r#"{"other": "write"}"#).unwrap();
            set_a(config)
        };
        let error = update(&path, &racing, IfMissing::Leave, QUICK).unwrap_err();
        assert!(matches!(error, ConfigError::Raced), "{error}");
        assert_eq!(read_json(&path), json!({"other": "write"}));
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temporary file is left"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_file_keeps_its_mode_and_a_link_stays_a_link_with_the_lock_beside_the_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles/claude.json");
        fs::create_dir(dir.path().join("dotfiles")).unwrap();
        fs::write(&real, "{}").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join(".claude.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // The lock is named after the link, as Claude Code names it, so a lock beside the target is no one's.
        fs::create_dir(dir.path().join("dotfiles/claude.json.lock")).unwrap();

        assert_eq!(
            update(&link, &set_a, IfMissing::Leave, QUICK).unwrap(),
            ConfigUpdate::Updated
        );

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(read_json(&real), json!({"a": 1}));
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640);
    }

    #[tokio::test]
    async fn the_port_applies_the_engine_s_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = config_file(dir.path(), "{}");
        let port = ClaudeConfigFile::new(path.clone());
        let updated = port.update(Box::new(set_a)).await.unwrap();
        assert_eq!(updated, ConfigUpdate::Updated);
        assert_eq!(read_json(&path), json!({"a": 1}));
    }
}
