//! Watching the apps' login files, Codex's rollouts, and the transcripts of sessions whose wakes the
//! engine holds, without polling and without waking for changes elsewhere in the home folder. A file or
//! folder whose folder doesn't exist yet is watched from its nearest existing folder until it appears.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use hotswap_core::model::App;
use hotswap_engine::ports::{PortError, Watcher};
use hotswap_engine::{Event, EventSender};
use notify::event::CreateKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// A login change within this long of a reported one isn't reported again: the engine reads the login a
/// second after the first change, so nothing it would miss is dropped. Rollouts and transcripts written
/// within this long of the first write are reported together, since the apps write a line at a time.
const QUIET: Duration = Duration::from_secs(1);

/// The name of the thread that owns the OS watcher.
const THREAD_NAME: &str = "watch files";

/// All watches share one OS watcher, made with the first: on Linux each is an inotify instance, and a
/// user has few of those (128 by default) for all their programs. The OS watcher can't be changed from
/// inside its own callback, so the callback forwards events to the thread that owns it, which reports
/// them for each watch and moves the watches as folders come and go.
#[derive(Default)]
pub struct FileWatcher {
    router: Mutex<Option<Handle>>,
    /// The transcript watch, which each call replaces.
    transcripts: Mutex<Option<Arc<Paths>>>,
}

/// How the port reaches the thread that owns the OS watcher.
struct Handle {
    sender: mpsc::Sender<Message>,
    /// What each watch is about, so the callback wakes the thread only for events some watch needs.
    concerns: Arc<RwLock<Vec<Arc<Paths>>>>,
}

enum Message {
    Changed(notify::Event),
    /// A new watch, the watch it replaces, and where to send the places it needs that couldn't be watched.
    Start {
        watch: Option<Watch>,
        replaces: Option<Arc<Paths>>,
        reply: mpsc::Sender<Vec<String>>,
    },
    Stop,
}

impl Watcher for FileWatcher {
    fn watch(&self, app: App, files: &[PathBuf], events: EventSender) -> Result<(), PortError> {
        let watch = Watch::new(Paths::files(files), Report::Login(Relay::new(app, events)));
        self.start(Some(watch), None)
    }

    fn watch_rollouts(&self, folder: &Path, events: EventSender) -> Result<(), PortError> {
        let watch = Watch::new(
            Paths::tree(folder),
            Report::Written(Batch::new(events, Event::RolloutsWritten)),
        );
        self.start(Some(watch), None)
    }

    fn watch_transcripts(&self, files: &[PathBuf], events: EventSender) -> Result<(), PortError> {
        let mut current = self.transcripts.lock().unwrap_or_else(PoisonError::into_inner);
        let watch = (!files.is_empty()).then(|| {
            Watch::new(
                Paths::files(files),
                Report::Written(Batch::new(events, Event::TranscriptsWritten)),
            )
        });
        let paths = watch.as_ref().map(|watch| Arc::clone(&watch.paths));
        let result = self.start(watch, current.take());
        *current = paths;
        result
    }
}

impl FileWatcher {
    /// Starts `watch`, in place of the watch `replaces` names, if any.
    fn start(&self, watch: Option<Watch>, replaces: Option<Arc<Paths>>) -> Result<(), PortError> {
        let mut router = self.router.lock().unwrap_or_else(PoisonError::into_inner);
        let handle = match router.take() {
            Some(handle) => handle,
            None => Handle::start()?,
        };
        {
            let mut concerns = handle.concerns.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(old) = &replaces {
                concerns.retain(|paths| !Arc::ptr_eq(paths, old));
            }
            if let Some(watch) = &watch {
                concerns.push(Arc::clone(&watch.paths));
            }
        }
        let (reply, replies) = mpsc::channel();
        let failed = handle
            .sender
            .send(Message::Start { watch, replaces, reply })
            .ok()
            .and_then(|()| replies.recv().ok());
        // The handle of a thread that stopped is dropped, so the next watch starts another.
        let Some(failed) = failed else {
            return Err(start_error(&"the watching thread stopped"));
        };
        *router = Some(handle);
        if failed.is_empty() {
            Ok(())
        } else {
            Err(PortError::new(format!("couldn't watch {}", failed.join("; "))))
        }
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        let router = self.router.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(handle) = router {
            // A thread that already ended has nothing left to stop.
            let _ = handle.sender.send(Message::Stop);
        }
    }
}

fn start_error(error: &dyn std::fmt::Display) -> PortError {
    PortError::new(format!("couldn't start watching files: {error}"))
}

impl Handle {
    /// Makes the OS watcher and starts the thread that owns it.
    fn start() -> Result<Self, PortError> {
        let concerns: Arc<RwLock<Vec<Arc<Paths>>>> = Arc::default();
        let (sender, receiver) = mpsc::channel();
        let forward = (sender.clone(), Arc::clone(&concerns));
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let (sender, concerns) = &forward;
            if let Ok(event) = result
                && concerns
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .any(|paths| paths.concern(&event))
            {
                // The thread ends only when the port drops, and then no one needs the event.
                let _ = sender.send(Message::Changed(event));
            }
        })
        .map_err(|error| start_error(&error))?;
        let router = Router {
            watcher,
            watches: Vec::new(),
            watched: BTreeMap::new(),
        };
        thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || router.run(&receiver))
            .map_err(|error| start_error(&error))?;
        Ok(Self { sender, concerns })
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
    /// A change to any of these files, by their resolved paths, each with the path the watch named it by.
    Files(BTreeMap<PathBuf, PathBuf>),
    /// A file written anywhere below this folder.
    Tree(PathBuf),
}

impl Paths {
    fn files(files: &[PathBuf]) -> Self {
        let files: BTreeMap<PathBuf, PathBuf> = files.iter().map(|file| (resolve(file), file.clone())).collect();
        let targets = if cfg!(target_os = "macos") {
            files.keys().cloned().collect()
        } else {
            files
                .keys()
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
            Scope::Files(files) => files.contains_key(path),
            Scope::Tree(folder) => path.starts_with(folder) && path != folder,
        }
    }

    /// Whether the watch reports the file of this name, as [`Paths::named`] gives it.
    fn reports_named(&self, path: &Path) -> bool {
        match &self.scope {
            Scope::Files(files) => files.values().any(|named| named == path),
            Scope::Tree(_) => self.reported(path),
        }
    }

    /// A reported path as the watch named it, so the engine can match it with what it asked for.
    fn named(&self, path: &Path) -> PathBuf {
        match &self.scope {
            Scope::Files(files) => files.get(path).cloned().unwrap_or_else(|| path.to_path_buf()),
            Scope::Tree(_) => path.to_path_buf(),
        }
    }

    /// Whether the path is a target or one of its folders, so its coming or going moves the watch.
    fn on_the_way(&self, path: &Path) -> bool {
        self.targets.iter().any(|target| target.starts_with(path))
    }

    /// Whether a watched login file exists, as one that appeared before its folder was watched does.
    fn any_file_exists(&self) -> bool {
        match &self.scope {
            Scope::Files(files) => files.keys().any(|file| file.exists()),
            Scope::Tree(_) => false,
        }
    }

    /// The files the watch reports that exist now, as the watch names them: for a tree, every file below it.
    fn existing_files(&self) -> Vec<PathBuf> {
        match &self.scope {
            Scope::Files(files) => files
                .iter()
                .filter(|(file, _)| file.is_file())
                .map(|(_, named)| named.clone())
                .collect(),
            Scope::Tree(folder) => {
                let mut found = Vec::new();
                let mut folders = vec![folder.clone()];
                while let Some(folder) = folders.pop() {
                    // A folder removed meanwhile has nothing left to report.
                    let Ok(entries) = std::fs::read_dir(&folder) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        match entry.file_type() {
                            Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                            Ok(kind) if kind.is_file() => found.push(entry.path()),
                            _ => {}
                        }
                    }
                }
                found
            }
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

/// The OS watcher and every watch, owned by one thread.
struct Router {
    watcher: RecommendedWatcher,
    watches: Vec<Watch>,
    /// The places the OS watches now, and how.
    watched: BTreeMap<PathBuf, RecursiveMode>,
}

/// A place the OS couldn't watch, how it was to be watched, and why it couldn't.
type Failure = (PathBuf, RecursiveMode, String);

impl Router {
    /// Handles changes until the port drops. While nothing changes and no batch waits, the thread sleeps.
    fn run(mut self, receiver: &mpsc::Receiver<Message>) {
        loop {
            let now = Instant::now();
            for watch in &mut self.watches {
                watch.report.flush_due(now);
            }
            let due = self.watches.iter().filter_map(|watch| watch.report.due()).min();
            let message = match due {
                None => receiver.recv().ok(),
                Some(due) => match receiver.recv_timeout(due.saturating_duration_since(now)) {
                    Err(RecvTimeoutError::Timeout) => continue,
                    other => other.ok(),
                },
            };
            match message {
                Some(Message::Changed(event)) => self.handle(&event, Instant::now()),
                Some(Message::Start { watch, replaces, reply }) => {
                    // The port waits for the reply, unless it has gone, and then no one needs it.
                    let _ = reply.send(self.start(watch, replaces.as_ref()));
                }
                Some(Message::Stop) | None => return,
            }
        }
    }

    /// Places the new watch in place of the one `replaces` names, and returns the places it needs that
    /// couldn't be watched. Writes the old watch gathered but hasn't reported yet go to the new one when it
    /// reports those files too, so a change of watched files loses none.
    fn start(&mut self, watch: Option<Watch>, replaces: Option<&Arc<Paths>>) -> Vec<String> {
        let old = replaces.and_then(|old| {
            let at = self.watches.iter().position(|watch| Arc::ptr_eq(&watch.paths, old))?;
            Some(self.watches.remove(at))
        });
        let Some(mut watch) = watch else {
            self.follow();
            return Vec::new();
        };
        if let (
            Some(Watch {
                report: Report::Written(old),
                ..
            }),
            Report::Written(new),
        ) = (old, &mut watch.report)
        {
            new.take_pending(old, |file| watch.paths.reports_named(file));
        }
        self.watches.push(watch);
        let failed = self.follow();
        let Some(places) = self.watches.last().map(|watch| watch.paths.places()) else {
            return Vec::new();
        };
        failed
            .into_iter()
            .filter(|(failed, mode, _)| places.iter().any(|place| covers(failed, *mode, place)))
            .map(|(failed, _, error)| format!("{}: {error}", failed.display()))
            .collect()
    }

    fn handle(&mut self, event: &notify::Event, now: Instant) {
        let on_the_way = event
            .paths
            .iter()
            .any(|path| self.watches.iter().any(|watch| watch.paths.on_the_way(path)));
        let before: Vec<BTreeSet<PathBuf>> = self.watches.iter().map(|watch| watch.watched.clone()).collect();
        if on_the_way {
            self.follow();
        }
        for (watch, before) in self.watches.iter_mut().zip(before) {
            let moved = watch.watched != before;
            // Another watch's event can move this one; its own event about the move then finds nothing
            // moved, so a login file already in the new place is checked for now.
            if moved || watch.paths.concern(event) {
                watch.handle(event, moved, now);
            }
        }
    }

    /// Watches each place some watch needs, and stops watching places none needs, so a place two watches
    /// share stays watched while either needs it. It looks again after each change, because a folder made
    /// just before its parent's watch began made no event. Returns the places that couldn't be watched;
    /// a later change tries them again.
    fn follow(&mut self) -> Vec<Failure> {
        let mut wanted = needed(&self.watches);
        loop {
            // Unwatching a tree also ends the watches below it, so places are dropped before any are added.
            for (place, mode) in self.watched.clone() {
                if wanted.get(&place) != Some(&mode) {
                    // The watch on a folder that was removed has already ended.
                    let _ = self.watcher.unwatch(&place);
                    self.watched.remove(&place);
                }
            }
            let mut failed = Vec::new();
            for (place, &mode) in &wanted {
                if self.watched.contains_key(place) {
                    continue;
                }
                match self.watcher.watch(place, mode) {
                    Ok(()) => {
                        self.watched.insert(place.clone(), mode);
                    }
                    Err(error) => failed.push((place.clone(), mode, error.to_string())),
                }
            }
            let now = needed(&self.watches);
            if now == wanted {
                for watch in &mut self.watches {
                    watch.watched = watch
                        .paths
                        .places()
                        .into_iter()
                        .filter(|place| self.watched.iter().any(|(watched, mode)| covers(watched, *mode, place)))
                        .collect();
                }
                return failed;
            }
            wanted = now;
        }
    }
}

/// The places the watches need together, and how. A place any watch needs with everything below it is
/// watched that way, and a place below such a tree needs no watch of its own: on Linux a second watch
/// there would stop the tree's watch following new folders below it.
fn needed(watches: &[Watch]) -> BTreeMap<PathBuf, RecursiveMode> {
    let mut wanted = BTreeMap::new();
    for paths in watches.iter().map(|watch| &watch.paths) {
        for place in paths.places() {
            let mode = paths.mode(&place);
            let entry = wanted.entry(place).or_insert(mode);
            if mode == RecursiveMode::Recursive {
                *entry = mode;
            }
        }
    }
    let trees: Vec<PathBuf> = wanted
        .iter()
        .filter(|(_, mode)| **mode == RecursiveMode::Recursive)
        .map(|(tree, _)| tree.clone())
        .collect();
    wanted.retain(|place, _| {
        !trees
            .iter()
            .any(|tree| tree != place && covers(tree, RecursiveMode::Recursive, place))
    });
    wanted
}

/// Whether a watch on `watched` sees changes at `place`.
fn covers(watched: &Path, mode: RecursiveMode, place: &Path) -> bool {
    watched == place || (mode == RecursiveMode::Recursive && place.starts_with(watched))
}

/// One watch: what it is about, and how it reports.
struct Watch {
    paths: Arc<Paths>,
    /// The places it needs that the OS watches now.
    watched: BTreeSet<PathBuf>,
    report: Report,
}

impl Watch {
    fn new(paths: Paths, report: Report) -> Self {
        Self {
            paths: Arc::new(paths),
            watched: BTreeSet::new(),
            report,
        }
    }

    /// Reports an event that concerns the watch. `moved` says whether the places watched for it changed.
    fn handle(&mut self, event: &notify::Event, moved: bool, now: Instant) {
        let mut reported = event.paths.iter().filter(|path| self.paths.reported(path));
        match &mut self.report {
            Report::Login(relay) => {
                // A login file that appeared before its folder was watched made no event of its own.
                if reported.next().is_some() || (moved && self.paths.any_file_exists()) {
                    relay.report(now);
                }
            }
            Report::Written(batch) => {
                let written: Vec<PathBuf> = if is_write(event.kind) {
                    reported.map(|path| self.paths.named(path)).collect()
                } else {
                    Vec::new()
                };
                batch.add(written, now);
                // A file written in a new place before its watch began there made no event of its own, and
                // may be all that is written, as a rollout that ends at a limit. The new watch is already on,
                // so a write after this look is heard.
                if moved {
                    batch.add(self.paths.existing_files(), now);
                }
            }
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

    /// Sends the changes gathered so far, if they are due.
    fn flush_due(&mut self, now: Instant) {
        if let Report::Written(batch) = self
            && batch.due().is_some_and(|due| due <= now)
        {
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
    /// The event that reports the files.
    event: fn(Vec<PathBuf>) -> Event,
    files: BTreeSet<PathBuf>,
    since: Option<Instant>,
}

impl Batch {
    fn new(events: EventSender, event: fn(Vec<PathBuf>) -> Event) -> Self {
        Self {
            events,
            event,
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

    /// Takes over the files `old` gathered and hasn't reported, those `keep` passes, with when they began.
    fn take_pending(&mut self, old: Batch, keep: impl Fn(&Path) -> bool) {
        let files: Vec<PathBuf> = old.files.into_iter().filter(|file| keep(file)).collect();
        if let (Some(since), false) = (old.since, files.is_empty()) {
            self.since = Some(self.since.map_or(since, |mine| mine.min(since)));
            self.files.extend(files);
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
            let _ = self.events.send((self.event)(files.into_iter().collect()));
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
        let mut batch = Batch::new(sender, Event::RolloutsWritten);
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

    #[test]
    fn a_place_below_a_watched_tree_has_no_watch_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        fs::create_dir_all(sessions.join("2026")).unwrap();
        let (sender, _events) = hotswap_engine::channel();
        let watches = [
            Watch::new(
                Paths::tree(&sessions),
                Report::Written(Batch::new(sender.clone(), Event::RolloutsWritten)),
            ),
            Watch::new(
                Paths::files(&[sessions.join("2026/auth.json")]),
                Report::Login(Relay::new(App::Codex, sender)),
            ),
        ];
        let mut places = BTreeMap::from([(resolve(&sessions), RecursiveMode::Recursive)]);
        if cfg!(windows) {
            places.insert(resolve(dir.path()), RecursiveMode::NonRecursive);
        }
        assert_eq!(needed(&watches), places);
    }

    /// How many inotify instances in this process watch any of these folders. Other tests watch their own
    /// folders at the same time, so an instance is told apart by the folders it watches.
    #[cfg(target_os = "linux")]
    fn inotify_instances_watching(folders: &[&Path]) -> usize {
        use std::os::unix::fs::MetadataExt as _;
        let inodes: Vec<String> = folders
            .iter()
            .map(|folder| format!("ino:{:x}", fs::metadata(folder).unwrap().ino()))
            .collect();
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(Result::ok)
            .filter(|fd| fs::read_link(fd.path()).is_ok_and(|link| link == Path::new("anon_inode:inotify")))
            // A test may close its instance while this one reads.
            .filter_map(|fd| fs::read_to_string(Path::new("/proc/self/fdinfo").join(fd.file_name())).ok())
            .filter(|info| {
                info.lines()
                    .filter(|line| line.starts_with("inotify "))
                    .flat_map(str::split_whitespace)
                    .any(|word| inodes.iter().any(|inode| inode == word))
            })
            .count()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn several_watches_share_one_os_watcher() {
        let (codex, claude, sessions) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (sender, _events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher
            .watch(App::Codex, &[codex.path().join("auth.json")], sender.clone())
            .unwrap();
        watcher
            .watch(
                App::ClaudeCode,
                &[claude.path().join(".credentials.json")],
                sender.clone(),
            )
            .unwrap();
        watcher.watch_rollouts(sessions.path(), sender).unwrap();

        let folders = [codex.path(), claude.path(), sessions.path()];
        assert_eq!(inotify_instances_watching(&folders), 1);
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
    async fn two_watches_on_one_folder_both_report() {
        let dir = tempfile::tempdir().unwrap();
        let (codex, claude) = (dir.path().join("auth.json"), dir.path().join(".credentials.json"));
        let (codex_sender, mut codex_events) = hotswap_engine::channel();
        let (claude_sender, mut claude_events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher
            .watch(App::Codex, std::slice::from_ref(&codex), codex_sender)
            .unwrap();
        watcher
            .watch(App::ClaudeCode, std::slice::from_ref(&claude), claude_sender)
            .unwrap();
        settle().await;

        crate::files::write_atomic(&codex, b"{}", crate::files::Owner::Private).unwrap();
        crate::files::write_atomic(&claude, b"{}", crate::files::Owner::Private).unwrap();

        assert!(changed(&mut codex_events).await);
        assert!(changed(&mut claude_events).await);
    }

    #[tokio::test]
    async fn a_folder_one_watch_leaves_stays_watched_for_another() {
        let dir = tempfile::tempdir().unwrap();
        let codex_folder = dir.path().join(".codex");
        let claude = dir.path().join(".claude.json");
        let (codex_sender, _codex_events) = hotswap_engine::channel();
        let (claude_sender, mut claude_events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        // Both watch the home folder until Codex's folder appears, and then Codex's watch moves into it.
        watcher
            .watch(App::Codex, &[codex_folder.join("auth.json")], codex_sender)
            .unwrap();
        watcher
            .watch(App::ClaudeCode, std::slice::from_ref(&claude), claude_sender)
            .unwrap();
        settle().await;

        fs::create_dir(&codex_folder).unwrap();
        settle().await;
        crate::files::write_atomic(&claude, b"{}", crate::files::Owner::Private).unwrap();

        assert!(changed(&mut claude_events).await);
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
        let rollout = day.join("rollout-a.jsonl");
        // Written once, right after its folders, before the watch can have moved onto them, as a turn that
        // ends at a limit writes its rollout and nothing after.
        append(&rollout, "{}");

        assert!(written(&mut events, &rollout).await);
    }

    /// The next transcripts the engine hears were written, within a few seconds.
    async fn transcripts_written(events: &mut hotswap_engine::EventReceiver) -> Option<Vec<PathBuf>> {
        let heard = async {
            while let Some(event) = events.recv().await {
                if let Event::TranscriptsWritten(files) = event {
                    return Some(files);
                }
            }
            None
        };
        tokio::time::timeout(Duration::from_secs(5), heard).await.ok().flatten()
    }

    #[tokio::test]
    async fn a_watched_transcript_is_reported_by_the_path_the_engine_named() {
        let dir = tempfile::tempdir().unwrap();
        let (held, other) = (dir.path().join("held.jsonl"), dir.path().join("other.jsonl"));
        append(&held, "{}");
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher.watch_transcripts(std::slice::from_ref(&held), sender).unwrap();
        settle().await;

        append(&other, "{}");
        append(&held, "{}");

        assert_eq!(transcripts_written(&mut events).await, Some(vec![held]));
    }

    #[tokio::test]
    async fn a_new_set_of_transcripts_replaces_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first.jsonl"), dir.path().join("second.jsonl"));
        append(&first, "{}");
        append(&second, "{}");
        let (sender, mut events) = hotswap_engine::channel();
        let watcher = FileWatcher::default();
        watcher
            .watch_transcripts(std::slice::from_ref(&first), sender.clone())
            .unwrap();
        watcher
            .watch_transcripts(std::slice::from_ref(&second), sender.clone())
            .unwrap();
        settle().await;

        append(&first, "{}");
        append(&second, "{}");
        assert_eq!(transcripts_written(&mut events).await, Some(vec![second.clone()]));

        watcher.watch_transcripts(&[], sender).unwrap();
        settle().await;
        append(&second, "{}");
        assert_eq!(transcripts_written(&mut events).await, None);
    }

    #[test]
    fn a_replacing_batch_takes_over_the_writes_not_reported_yet_that_it_still_reports() {
        let (sender, _events) = hotswap_engine::channel();
        let start = Instant::now();
        let (kept, dropped) = (PathBuf::from("/t/kept.jsonl"), PathBuf::from("/t/dropped.jsonl"));
        let mut old = Batch::new(sender.clone(), Event::TranscriptsWritten);
        old.add([kept.clone(), dropped.clone()], start);
        let mut new = Batch::new(sender, Event::TranscriptsWritten);

        new.take_pending(old, |file| file == kept);

        assert_eq!(new.files, BTreeSet::from([kept]));
        assert_eq!(new.due(), Some(start + QUIET));
    }
}
