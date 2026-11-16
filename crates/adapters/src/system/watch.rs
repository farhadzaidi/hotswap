//! Watching the apps' login files and Codex's rollouts, without polling and without waking for changes
//! elsewhere in the home folder. A file or folder whose folder doesn't exist yet is watched from its
//! nearest existing folder until it appears.

use std::collections::BTreeSet;
use std::fs;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::model::App;
use hotswap_engine::ports::{PortError, Watcher};
use hotswap_engine::{Event, EventSender};
use notify::event::CreateKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// A login change within this long of a reported one isn't reported again: the engine reads the login a
/// second after the first change, so nothing it would miss is dropped. Rollouts written within this long
/// of the first write are reported together, since Codex writes a line at a time while it runs.
const QUIET: Duration = Duration::from_secs(1);

/// Each watch runs on its own thread, which can move the watch as folders come and go: the OS watcher
/// can't be changed from inside its own callback.
#[derive(Default)]
pub struct FileWatcher {
    threads: Mutex<Vec<mpsc::Sender<Message>>>,
}

enum Message {
    Changed(notify::Event),
    Stop,
}

impl Watcher for FileWatcher {
    fn watch(&self, app: App, files: &[PathBuf], events: EventSender) -> Result<(), PortError> {
        self.start(
            &format!("watch {app}"),
            Paths::files(files),
            Report::Login(Relay::new(app, events)),
        )
    }

    fn watch_rollouts(&self, folder: &Path, events: EventSender) -> Result<(), PortError> {
        self.start(
            "watch rollouts",
            Paths::tree(folder),
            Report::Written(Batch::new(events)),
        )
    }
}

impl FileWatcher {
    fn start(&self, name: &str, paths: Paths, report: Report) -> Result<(), PortError> {
        let start_error =
            |error: &dyn std::fmt::Display| PortError::new(format!("couldn't start watching files: {error}"));
        let paths = Arc::new(paths);
        let (sender, receiver) = mpsc::channel();
        let forward = (sender.clone(), Arc::clone(&paths));
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let (sender, paths) = &forward;
            if let Ok(event) = result
                && paths.concern(&event)
            {
                // The thread ends only when the port drops, and then no one needs the event.
                let _ = sender.send(Message::Changed(event));
            }
        })
        .map_err(|error| start_error(&error))?;
        let mut watch = Watch {
            paths,
            watcher,
            watched: BTreeSet::new(),
            report,
        };
        let failed = watch.follow();
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || watch.run(&receiver))
            .map_err(|error| start_error(&error))?;
        self.threads.lock().unwrap_or_else(PoisonError::into_inner).push(sender);
        if failed.is_empty() {
            Ok(())
        } else {
            Err(PortError::new(format!("couldn't watch {}", failed.join("; "))))
        }
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        let threads = self.threads.get_mut().unwrap_or_else(PoisonError::into_inner);
        for thread in threads.iter() {
            // A thread that already ended has nothing left to stop.
            let _ = thread.send(Message::Stop);
        }
    }
}

/// The paths one watch is about, resolved as the OS names them in events: a temporary folder on macOS is
/// under `/private`.
struct Paths {
    scope: Scope,
    /// What to watch. On macOS a folder's watch wakes for its whole subtree and filters afterwards, so a
    /// login file itself is watched there; that watch follows the path, so a file replaced by a rename is
    /// still seen. Elsewhere a watch follows the file's inode and ends when an app renames a new file over
    /// it, so the folder is watched instead. A tree is watched at its own folder, with everything below.
    targets: BTreeSet<PathBuf>,
}

/// What a watch reports.
enum Scope {
    /// A change to any of these files.
    Files(BTreeSet<PathBuf>),
    /// A file written anywhere below this folder.
    Tree(PathBuf),
}

impl Paths {
    fn files(files: &[PathBuf]) -> Self {
        let files: BTreeSet<PathBuf> = files.iter().map(|file| resolve(file)).collect();
        let targets = if cfg!(target_os = "macos") {
            files.clone()
        } else {
            files
                .iter()
                .filter_map(|file| file.parent())
                .map(Path::to_path_buf)
                .collect()
        };
        Self {
            scope: Scope::Files(files),
            targets,
        }
    }

    fn tree(folder: &Path) -> Self {
        let folder = resolve(folder);
        Self {
            targets: BTreeSet::from([folder.clone()]),
            scope: Scope::Tree(folder),
        }
    }

    /// Whether the event is a change to what the watch reports, or to a folder on the way to it. Reading a
    /// file isn't a change, and hotswap reads these files itself.
    fn concern(&self, event: &notify::Event) -> bool {
        !matches!(event.kind, EventKind::Access(_))
            && event
                .paths
                .iter()
                .any(|path| self.reported(path) || self.on_the_way(path))
    }

    fn reported(&self, path: &Path) -> bool {
        match &self.scope {
            Scope::Files(files) => files.contains(path),
            Scope::Tree(folder) => path.starts_with(folder) && path != folder,
        }
    }

    /// Whether the path is a target or one of its folders, so its coming or going moves the watch.
    fn on_the_way(&self, path: &Path) -> bool {
        self.targets.iter().any(|target| target.starts_with(path))
    }

    /// Whether a watched login file exists, as one that appeared before its folder was watched does.
    fn any_file_exists(&self) -> bool {
        match &self.scope {
            Scope::Files(files) => files.iter().any(|file| file.exists()),
            Scope::Tree(_) => false,
        }
    }

    /// Each target where it exists, or else its nearest folder that does. On Windows a watch on a folder
    /// that is removed ends without an event, so the folder above an existing target is watched too, where
    /// the removal shows.
    fn places(&self) -> BTreeSet<PathBuf> {
        let mut places = BTreeSet::new();
        for target in &self.targets {
            let Some(place) = target.ancestors().find(|place| place.exists()) else {
                continue;
            };
            if cfg!(windows)
                && place == target.as_path()
                && let Some(above) = place.parent()
            {
                places.insert(above.to_path_buf());
            }
            places.insert(place.to_path_buf());
        }
        places
    }

    /// How to watch a place: a tree's own folder with everything below it, and any other place by itself.
    fn mode(&self, place: &Path) -> RecursiveMode {
        match &self.scope {
            Scope::Tree(folder) if folder == place => RecursiveMode::Recursive,
            _ => RecursiveMode::NonRecursive,
        }
    }
}

/// One watch, owned by its thread.
struct Watch {
    paths: Arc<Paths>,
    watcher: RecommendedWatcher,
    /// The places watched now.
    watched: BTreeSet<PathBuf>,
    report: Report,
}

impl Watch {
    /// Handles changes until the port drops. While nothing changes and no batch waits, the thread sleeps.
    fn run(mut self, receiver: &mpsc::Receiver<Message>) {
        loop {
            let message = match self.report.due() {
                None => receiver.recv().ok(),
                Some(due) => match receiver.recv_timeout(due.saturating_duration_since(Instant::now())) {
                    Err(RecvTimeoutError::Timeout) => {
                        self.report.flush();
                        continue;
                    }
                    other => other.ok(),
                },
            };
            match message {
                Some(Message::Changed(event)) => self.handle(&event, Instant::now()),
                Some(Message::Stop) | None => return,
            }
        }
    }

    fn handle(&mut self, event: &notify::Event, now: Instant) {
        let mut moved = false;
        if event.paths.iter().any(|path| self.paths.on_the_way(path)) {
            let before = self.watched.clone();
            self.follow();
            moved = self.watched != before;
        }
        let mut reported = event.paths.iter().filter(|path| self.paths.reported(path));
        match &mut self.report {
            Report::Login(relay) => {
                // A login file that appeared before its folder was watched made no event of its own.
                if reported.next().is_some() || (moved && self.paths.any_file_exists()) {
                    relay.report(now);
                }
            }
            Report::Written(batch) if is_write(event.kind) => batch.add(reported.cloned(), now),
            Report::Written(_) => {}
        }
    }

    /// Watches each target's place, and stops watching places no longer needed. It looks again after
    /// each change, because a folder made just before its parent's watch began made no event. Returns
    /// the places that couldn't be watched; a later change tries them again.
    fn follow(&mut self) -> Vec<String> {
        let mut places = self.paths.places();
        loop {
            let mut failed = Vec::new();
            for place in places.difference(&self.watched).cloned().collect::<Vec<_>>() {
                match self.watcher.watch(&place, self.paths.mode(&place)) {
                    Ok(()) => {
                        self.watched.insert(place);
                    }
                    Err(error) => failed.push(format!("{}: {error}", place.display())),
                }
            }
            for place in self.watched.difference(&places).cloned().collect::<Vec<_>>() {
                // The watch on a folder that was removed has already ended.
                let _ = self.watcher.unwatch(&place);
                self.watched.remove(&place);
            }
            let now = self.paths.places();
            if now == places {
                return failed;
            }
            places = now;
        }
    }
}

/// Whether the event wrote to a file, rather than removing it or making a folder.
fn is_write(kind: EventKind) -> bool {
    !matches!(
        kind,
        EventKind::Remove(_) | EventKind::Create(CreateKind::Folder) | EventKind::Access(_)
    )
}

/// How a watch tells the engine.
enum Report {
    Login(Relay),
    Written(Batch),
}

impl Report {
    /// When the changes gathered so far go out, if any wait.
    fn due(&self) -> Option<Instant> {
        match self {
            Report::Login(_) => None,
            Report::Written(batch) => batch.due(),
        }
    }

    fn flush(&mut self) {
        if let Report::Written(batch) = self {
            batch.flush();
        }
    }
}

/// Reports that a login changed, once per quiet period.
struct Relay {
    app: App,
    events: EventSender,
    last_sent: Option<Instant>,
}

impl Relay {
    fn new(app: App, events: EventSender) -> Self {
        Self {
            app,
            events,
            last_sent: None,
        }
    }

    fn report(&mut self, now: Instant) {
        if self.last_sent.is_some_and(|at| now.duration_since(at) < QUIET) {
            return;
        }
        self.last_sent = Some(now);
        // A closed channel means the engine stopped, and no one needs the event.
        let _ = self.events.send(Event::LoginChanged(self.app));
    }
}

/// Gathers the files written in a quiet period from the first write, then reports them together.
struct Batch {
    events: EventSender,
    files: BTreeSet<PathBuf>,
    since: Option<Instant>,
}

impl Batch {
    fn new(events: EventSender) -> Self {
        Self {
            events,
            files: BTreeSet::new(),
            since: None,
        }
    }

    fn add(&mut self, files: impl IntoIterator<Item = PathBuf>, now: Instant) {
        for file in files {
            self.since.get_or_insert(now);
            self.files.insert(file);
        }
    }

    fn due(&self) -> Option<Instant> {
        self.since.and_then(|since| since.checked_add(QUIET))
    }

    fn flush(&mut self) {
        self.since = None;
        let files = mem::take(&mut self.files);
        if !files.is_empty() {
            // A closed channel means the engine stopped, and no one needs the event.
            let _ = self.events.send(Event::RolloutsWritten(files.into_iter().collect()));
        }
    }
}

/// The path with its existing part resolved.
fn resolve(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|place| {
            let real = fs::canonicalize(place).ok()?;
            let rest = path.strip_prefix(place).ok()?;
            Some(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use notify::event::{AccessKind, ModifyKind, RemoveKind};

    use super::*;

    /// An event as the OS reports it for a watch on a resolved path.
    fn event(kind: EventKind, path: &str) -> notify::Event {
        notify::Event::new(kind).add_path(resolve(Path::new(path)))
    }

    #[test]
    fn a_change_is_reported_once_per_quiet_period() {
        let (sender, mut events) = hotswap_engine::channel();
        let mut relay = Relay::new(App::Codex, sender);
        let start = Instant::now();
        relay.report(start);
        relay.report(start + Duration::from_millis(500));
        relay.report(start + Duration::from_millis(1500));
        assert!(matches!(events.try_recv(), Ok(Event::LoginChanged(App::Codex))));
        assert!(matches!(events.try_recv(), Ok(Event::LoginChanged(App::Codex))));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn files_written_in_a_quiet_period_are_reported_together() {
        let (sender, mut events) = hotswap_engine::channel();
        let mut batch = Batch::new(sender);
        let start = Instant::now();
        let (a, b) = (PathBuf::from("/s/a.jsonl"), PathBuf::from("/s/b.jsonl"));
        assert_eq!(batch.due(), None);

        batch.add([a.clone()], start);
        batch.add([b.clone(), a.clone()], start + Duration::from_millis(500));
        assert_eq!(batch.due(), Some(start + QUIET));
        batch.flush();

        assert!(matches!(events.try_recv(), Ok(Event::RolloutsWritten(files)) if files == [a, b]));
        assert_eq!(batch.due(), None);
        batch.flush();
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn only_changes_to_a_login_file_or_a_folder_on_its_way_concern_the_watch() {
        let paths = Paths::files(&[PathBuf::from("/nowhere/codex/auth.json")]);
        let concern = |kind, path| paths.concern(&event(kind, path));
        let modify = EventKind::Modify(ModifyKind::Any);
        assert!(concern(modify, "/nowhere/codex/auth.json"));
        assert!(concern(EventKind::Create(CreateKind::Folder), "/nowhere/codex"));
        assert!(!concern(
            EventKind::Create(CreateKind::File),
            "/nowhere/codex/other.json"
        ));
        assert!(!concern(EventKind::Create(CreateKind::Folder), "/nowhere/elsewhere"));
        assert!(!concern(EventKind::Access(AccessKind::Any), "/nowhere/codex/auth.json"));
    }

    #[test]
    fn only_files_below_the_rollouts_folder_or_folders_on_its_way_concern_the_rollout_watch() {
        let paths = Paths::tree(Path::new("/nowhere/codex/sessions"));
        let concern = |kind, path| paths.concern(&event(kind, path));
        let modify = EventKind::Modify(ModifyKind::Any);
        assert!(concern(modify, "/nowhere/codex/sessions/2026/11/13/rollout-1.jsonl"));
        assert!(concern(EventKind::Create(CreateKind::Folder), "/nowhere/codex"));
        assert!(!concern(modify, "/nowhere/codex/auth.json"));
        assert!(!concern(
            EventKind::Access(AccessKind::Any),
            "/nowhere/codex/sessions/2026/11/13/rollout-1.jsonl"
        ));
        assert_eq!(
            paths.mode(&resolve(Path::new("/nowhere/codex/sessions"))),
            RecursiveMode::Recursive
        );
        assert_eq!(
            paths.mode(&resolve(Path::new("/nowhere/codex"))),
            RecursiveMode::NonRecursive
        );
    }

    #[test]
    fn removing_a_file_or_making_a_folder_writes_nothing() {
        assert!(is_write(EventKind::Modify(ModifyKind::Any)));
        assert!(is_write(EventKind::Create(CreateKind::File)));
        assert!(!is_write(EventKind::Remove(RemoveKind::File)));
        assert!(!is_write(EventKind::Create(CreateKind::Folder)));
    }

    #[test]
    fn a_missing_file_is_watched_from_its_nearest_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::files(&[dir.path().join("a/b/auth.json")]);
        assert_eq!(paths.places(), BTreeSet::from([resolve(dir.path())]));
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        let mut places = BTreeSet::from([resolve(&dir.path().join("a/b"))]);
        if cfg!(windows) {
            places.insert(resolve(&dir.path().join("a")));
        }
        assert_eq!(paths.places(), places);
    }

    /// Waits for the engine to hear that the app's login changed.
    async fn changed(events: &mut hotswap_engine::EventReceiver) -> bool {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await;
        matches!(event, Ok(Some(Event::LoginChanged(_))))
    }

    /// Waits for the engine to hear that `file` was written. Other writes may come first.
    async fn written(events: &mut hotswap_engine::EventReceiver, file: &Path) -> bool {
        let file = resolve(file);
        let heard = async {
            while let Some(event) = events.recv().await {
                if matches!(&event, Event::RolloutsWritten(files) if files.contains(&file)) {
                    return true;
                }
            }
            false
        };
        matches!(tokio::time::timeout(Duration::from_secs(10), heard).await, Ok(true))
    }

    /// Gives the OS a moment to start delivering events for a new watch.
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    /// Appends a line, as Codex writes its rollouts.
    fn append(file: &Path, line: &str) {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new().create(true).append(true).open(file).unwrap();
        writeln!(file, "{line}").unwrap();
    }

    #[tokio::test]
    async fn replacing_a_watched_file_reaches_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("auth.json");
        fs::write(&file, b"{}").unwrap();
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher.watch(App::Codex, std::slice::from_ref(&file), sender).unwrap();
        settle().await;

        crate::files::write_atomic(&file, b"{\"new\":1}", crate::files::Owner::Private).unwrap();

        assert!(changed(&mut events).await);
    }

    #[tokio::test]
    async fn a_login_folder_made_after_the_watch_started_is_watched() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/.credentials.json");
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher
            .watch(App::ClaudeCode, std::slice::from_ref(&file), sender)
            .unwrap();
        settle().await;

        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        settle().await;
        crate::files::write_atomic(&file, b"{}", crate::files::Owner::Private).unwrap();

        assert!(changed(&mut events).await);
    }

    #[tokio::test]
    async fn a_login_folder_removed_and_made_again_is_watched_again() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(".codex");
        let file = folder.join("auth.json");
        fs::create_dir(&folder).unwrap();
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher.watch(App::Codex, std::slice::from_ref(&file), sender).unwrap();
        settle().await;

        fs::remove_dir(&folder).unwrap();
        settle().await;
        fs::create_dir(&folder).unwrap();
        settle().await;
        crate::files::write_atomic(&file, b"{}", crate::files::Owner::Private).unwrap();

        assert!(changed(&mut events).await);
    }

    #[tokio::test]
    async fn rollouts_written_in_nested_day_folders_reach_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        let yesterday = sessions.join("2026/11/12");
        fs::create_dir_all(&yesterday).unwrap();
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher.watch_rollouts(&sessions, sender).unwrap();
        settle().await;

        let older = yesterday.join("rollout-a.jsonl");
        append(&older, "{}");
        assert!(written(&mut events, &older).await);

        let today = sessions.join("2026/11/13");
        fs::create_dir_all(&today).unwrap();
        settle().await;
        let newer = today.join("rollout-b.jsonl");
        append(&newer, "{}");
        assert!(written(&mut events, &newer).await);
    }

    #[tokio::test]
    async fn a_burst_of_writes_reaches_the_engine_as_one_report() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        let day = sessions.join("2026/11/13");
        fs::create_dir_all(&day).unwrap();
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher.watch_rollouts(&sessions, sender).unwrap();
        settle().await;

        let rollout = day.join("rollout-a.jsonl");
        for _ in 0..20 {
            append(&rollout, "{}");
        }

        assert!(written(&mut events, &rollout).await);
        tokio::time::sleep(QUIET * 2).await;
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_rollouts_folder_made_after_the_watch_started_is_watched() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join(".codex/sessions");
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher.watch_rollouts(&sessions, sender).unwrap();
        settle().await;

        let day = sessions.join("2026/11/13");
        fs::create_dir_all(&day).unwrap();
        settle().await;
        let rollout = day.join("rollout-a.jsonl");
        // The watch moves onto the new folder only once it hears the folder made, and a write before the
        // move makes no event. Codex writes a rollout a line at a time, so a later line is heard.
        let heard = async {
            loop {
                append(&rollout, "{}");
                let wait = tokio::time::timeout(QUIET * 2, written(&mut events, &rollout));
                if matches!(wait.await, Ok(true)) {
                    return;
                }
            }
        };

        assert!(tokio::time::timeout(Duration::from_secs(10), heard).await.is_ok());
    }
}
