//! The running library: one worker thread that owns what the scans read, keeps it current as the
//! folders change, and publishes each change as a new [`Snapshot`].
//!
//! A start shows the cached index at once ([`crate::cache`]), then walks the folders and reads only
//! the files that are new or whose [`crate::Stamp`] changed. Each file read is then analyzed
//! ([`scan::analyze_file`]) a slice at a time while nothing else waits, so the traits and automatic
//! tags of new fonts arrive in later snapshots. The UI thread never waits on the
//! worker: [`LibraryService::snapshot`] holds a lock only to clone an `Arc`, and the worker calls
//! the app's [`Wake`] after each publish or change of [`Status`].
//!
//! Besides its folders, the library reads the installed fonts the app lists
//! ([`LibraryService::set_installed`]) the same way, with the same cache, into the same snapshot;
//! its own files are read and analyzed first. [`LibraryService::library_snapshot`] leaves them
//! out, and changes only when the library's own files do.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};

use crate::cache::{self, IndexRef, InstalledFile, PlacedFace};
use crate::face::Origin;
use crate::id::{FaceId, Stamp};
use crate::parallel;
use crate::scan::{self, FileEntry};
use crate::snapshot::{ClassHints, CopyChoices, Grouping, Installed, Replaced, Snapshot};
use crate::watch::{FolderTimes, Hint, Hints, WatchMode};

/// Called from the worker thread when there is something new to read: the app asks for a frame.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The longest a burst of change reports delays a look at the folders.
const MAX_HINT_DELAY: Duration = Duration::from_secs(2);
/// How long a file just read is looked at again on each poll: a copy may still be writing it.
const SETTLING: Duration = Duration::from_secs(5);
/// How often a long scan publishes while only installed fonts are left to analyze: each publish
/// rebuilds the views over every family, and the installed fonts only fill in faces already listed.
const PARTIAL_PUBLISH_INSTALLED: Duration = Duration::from_secs(5);
/// How many times as long as the last publish took passes at least before the next one of a long
/// scan: publishing takes longer the more fonts there are, and so does what the app does with each.
const PARTIAL_PUBLISH_SHARE: u32 = 10;
/// The files each thread reads before a long scan reports and publishes again.
const READ_EACH: usize = 8;
/// The files each thread analyzes before the worker looks at the time again.
const ANALYZE_EACH: usize = 2;
/// How often a long scan reports its progress.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// How long the worker analyzes files before it looks for messages again.
const ANALYZE_SLICE: Duration = Duration::from_millis(50);
/// How long a failed cache write waits before it is tried again.
const SAVE_RETRY: Duration = Duration::from_secs(60);
/// Without the system's change reports, every this many polls each file's stamp is checked, for
/// fonts rewritten in place.
const RESTAMP_EVERY: u32 = 10;
/// How long dropping the service waits for the worker; a worker stuck on an unresponsive drive is
/// left behind after that.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// The last generation published by any library in this process: generations never repeat, so
/// results kept from an earlier library are never taken for the current one's.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// How a [`LibraryService`] runs.
#[derive(Clone, Debug)]
pub struct Options {
    /// The index cache file; `None` keeps no cache.
    pub cache: Option<PathBuf>,
    /// How changes in the folders are heard.
    pub watch: WatchMode,
    /// How often the folders' modification times are checked: 30 s.
    pub poll_every: Duration,
    /// How long change reports must pause before the folders are looked at: 300 ms.
    pub debounce: Duration,
    /// How long after the last change the cache is written: 5 s. It is also written on shutdown.
    pub save_after: Duration,
    /// How often a long scan publishes what it has read and analyzed so far: 1 s, or less often
    /// when a publish takes long. Zero publishes after every batch of files read. While only
    /// installed fonts are left to analyze, it publishes every 5 s instead (or less often when a
    /// publish takes long), whatever this says.
    pub publish_every: Duration,
    /// Categories and main scripts known from elsewhere, applied to every snapshot
    /// ([`Snapshot::apply_hints`]); [`LibraryService::set_class_hints`] replaces them.
    pub hints: Arc<ClassHints>,
    /// Hidden files and folders in the library's folders are read too: off.
    /// [`LibraryService::set_show_hidden`] changes it.
    pub show_hidden: bool,
    /// The user's choices among copies of a face, applied to every snapshot
    /// ([`Snapshot::build_with`]); [`LibraryService::set_copy_choices`] replaces them.
    pub copies: Arc<CopyChoices>,
    /// How faces are put into families, in every snapshot ([`Snapshot::build_with`]):
    /// [`Grouping::Families`]. [`LibraryService::set_grouping`] changes it.
    pub grouping: Grouping,
    /// The app lists the installed files after the start ([`LibraryService::set_installed`]): off.
    /// One of them may hold a face that looks gone from the folders, so replacements are held back
    /// until the first list is read. A library never sent one notes none; its cache keeps the old
    /// faces' places for a later start.
    pub awaits_installed: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            cache: None,
            watch: WatchMode::Events,
            poll_every: Duration::from_secs(30),
            debounce: Duration::from_millis(300),
            save_after: Duration::from_secs(5),
            publish_every: Duration::from_secs(1),
            hints: Arc::default(),
            show_hidden: false,
            copies: Arc::default(),
            grouping: Grouping::Families,
            awaits_installed: false,
        }
    }
}

/// What the worker is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Fonts being read; `None` while idle.
    pub progress: Option<Progress>,
    /// The folders that are missing or can't be read, in the library's order. Their fonts stay in
    /// the library, as last read, until they come back.
    pub unavailable: Vec<PathBuf>,
}

/// How far a scan has read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Files read.
    pub done: usize,
    /// Files to read in this scan.
    pub total: usize,
}

enum Message {
    Roots(Vec<PathBuf>),
    Installed(Vec<(PathBuf, Origin)>),
    Rescan,
    Hint(Hint),
    ClassHints(Arc<ClassHints>),
    ShowHidden(bool),
    Copies(Arc<CopyChoices>),
    Grouping(Grouping),
    /// The app confirmed some replacements: the cache is behind.
    Acked,
    Stop,
}

#[derive(Default)]
struct Shared {
    snapshot: Mutex<Arc<Snapshot>>,
    /// `snapshot` without the installed fonts.
    library: Mutex<Arc<Snapshot>>,
    /// Replacements found and not yet confirmed by the app ([`LibraryService::ack_replaced`]).
    replaced: Mutex<Vec<Replaced>>,
    status: Mutex<Status>,
    /// Rescans asked for ([`LibraryService::rescan`]) and rescans the worker finished, counted
    /// since the start: a rescan runs while the second is behind.
    rescans_asked: AtomicU64,
    rescans_done: AtomicU64,
    stop: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The library's worker, seen from the app. Dropping it stops the worker and writes the cache.
pub struct LibraryService {
    send: Sender<Message>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// Disconnected when the worker's thread ends.
    done: Mutex<Receiver<()>>,
}

impl LibraryService {
    /// Starts the worker over the folders `roots`, in the user's order.
    pub fn start(roots: Vec<PathBuf>, options: Options, wake: Wake) -> LibraryService {
        let (send, receive) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let worker_shared = Arc::clone(&shared);
        let hint_send = send.clone();
        let (done_send, done) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("font-library".into())
            .spawn(move || {
                let _done = done_send;
                let hints = Hints::new(options.watch, move |hint| {
                    let _ = hint_send.send(Message::Hint(hint));
                });
                Worker::new(roots, options, wake, worker_shared, hints).run(&receive);
            })
            .map_err(|e| log::error!("can't start the font library: {e}"))
            .ok();
        LibraryService { send, shared, thread, done: Mutex::new(done) }
    }

    /// The library's folders from now on, in the user's order. Fonts under folders no longer
    /// listed leave the library.
    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        let _ = self.send.send(Message::Roots(roots));
    }

    /// The installed font files from now on, each with where it came from: the library reads
    /// them besides its folders' (a file in one of them stays the library's) and shows them in
    /// [`LibraryService::snapshot`], never in [`LibraryService::library_snapshot`]. Each call
    /// looks at every file listed, reads those that are new or changed and drops the ones no
    /// longer listed; send it when the installed fonts change.
    pub fn set_installed(&self, files: Vec<(PathBuf, Origin)>) {
        let _ = self.send.send(Message::Installed(files));
    }

    /// The categories and main scripts known from elsewhere from now on ([`Options::hints`]).
    /// Different hints publish a new snapshot.
    pub fn set_class_hints(&self, hints: Arc<ClassHints>) {
        let _ = self.send.send(Message::ClassHints(hints));
    }

    /// Whether hidden files and folders are read from now on ([`Options::show_hidden`]). A change
    /// walks every folder again: hidden fonts join the library, or leave it.
    pub fn set_show_hidden(&self, show: bool) {
        let _ = self.send.send(Message::ShowHidden(show));
    }

    /// The choices among copies from now on ([`Options::copies`]). Different choices publish a
    /// new snapshot.
    pub fn set_copy_choices(&self, choices: Arc<CopyChoices>) {
        let _ = self.send.send(Message::Copies(choices));
    }

    /// How faces are put into families from now on ([`Options::grouping`]). A change publishes a
    /// new snapshot.
    pub fn set_grouping(&self, grouping: Grouping) {
        let _ = self.send.send(Message::Grouping(grouping));
    }

    /// Looks at every file now, for changes the system may not have reported (the app calls it
    /// when its window becomes active).
    pub fn rescan(&self) {
        // Counted before the send, so the worker that takes the message counts it as asked; a
        // worker that has ended takes none, and the count is taken back.
        self.shared.rescans_asked.fetch_add(1, Ordering::Relaxed);
        if self.send.send(Message::Rescan).is_err() {
            self.shared.rescans_asked.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Whether a [`LibraryService::rescan`] asked for is still looking through the folders, or
    /// reading the files that changed. The worker wakes the app when the last one ends.
    pub fn rescanning(&self) -> bool {
        self.shared.rescans_done.load(Ordering::Relaxed) < self.shared.rescans_asked.load(Ordering::Relaxed)
    }

    /// The library as last published, with the installed fonts.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&lock(&self.shared.snapshot))
    }

    /// The library as last published, without the installed fonts
    /// ([`Snapshot::library_only`]) and without [`Options::hints`]. It is published again, under a new generation, only when the
    /// library's own files or folders change.
    pub fn library_snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&lock(&self.shared.library))
    }

    /// The faces replaced in place that the app has not confirmed yet, oldest first: move the
    /// user's marks from each `old` to its `new`, in this order, then confirm them with
    /// [`LibraryService::ack_replaced`] once the marks are saved. They are kept in the cache
    /// until then, so a replacement survives a failed save or a quit.
    pub fn pending_replaced(&self) -> Vec<Replaced> {
        lock(&self.shared.replaced).clone()
    }

    /// Confirms that `applied` are moved in the user's marks and saved; they are no longer
    /// pending.
    pub fn ack_replaced(&self, applied: &[Replaced]) {
        let mut pending = lock(&self.shared.replaced);
        let before = pending.len();
        pending.retain(|r| !applied.contains(r));
        if pending.len() != before {
            drop(pending);
            let _ = self.send.send(Message::Acked);
        }
    }

    /// What the worker is doing now.
    pub fn status(&self) -> Status {
        lock(&self.shared.status).clone()
    }
}

impl Drop for LibraryService {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        let _ = self.send.send(Message::Stop);
        let Some(thread) = self.thread.take() else { return };
        // A look at a folder on an unresponsive network drive can block in the system for minutes.
        let waited = lock(&self.done).recv_timeout(STOP_WAIT);
        if let Err(RecvTimeoutError::Timeout) = waited {
            log::warn!("the font library's worker did not stop within {STOP_WAIT:?}; leaving it behind");
            return;
        }
        if thread.join().is_err() {
            log::error!("the font library's worker failed");
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
    wake: Wake,
    options: Options,
    hints: Hints,
    roots: Vec<PathBuf>,
    /// The roots' real paths, for change reports that name them so (macOS).
    real_roots: Vec<Option<PathBuf>>,
    /// The files read: the library's and the installed ones.
    files: HashMap<PathBuf, Arc<FileEntry>>,
    /// The installed files as the app listed them.
    installed_list: Vec<InstalledFile>,
    /// Those of them not in a root: the files of `files` that are not the library's.
    installed: Arc<Installed>,
    /// The library snapshot last published.
    library: Arc<Snapshot>,
    first_seen: HashMap<FaceId, u32>,
    /// The last face seen at each place, by file, as `(index, PostScript name, id)`. Kept when a
    /// file goes or reads as no font for a while (a slow copy over it, a delete then a copy), so
    /// the face that comes back there is still found to replace the old one.
    placed: HashMap<PathBuf, Vec<(u32, Option<String>, FaceId)>>,
    /// The pending replacements as the cache last stored them.
    saved_replaced: Vec<Replaced>,
    polls: u32,
    folders: HashMap<PathBuf, FolderTimes>,
    unavailable: HashSet<PathBuf>,
    /// Files read lately, and when: polls look at them again until they stop changing.
    settling: HashMap<PathBuf, Instant>,
    /// Outdated files that couldn't be read, each logged once.
    unread: HashSet<PathBuf>,
    /// Library files read but not yet analyzed, in the order read.
    to_analyze: VecDeque<PathBuf>,
    /// The same for installed files: analyzed once the library's are.
    to_analyze_installed: VecDeque<PathBuf>,
    published_at: Instant,
    /// How long the last publish took.
    publish_took: Duration,
    /// `files` or `roots` changed since the last publish.
    changed: bool,
    published: bool,
    /// Files may still be unread: from the start until they are looked at with no installed list
    /// awaited ([`Options::awaits_installed`]), and while a scan reads, until it is through.
    reading: bool,
    /// The cache is behind `files` and `first_seen`.
    dirty: bool,
    save_at: Option<Instant>,
    hinted: HashSet<PathBuf>,
    hint_at: Option<Instant>,
    hint_first: Option<Instant>,
    next_poll: Instant,
}

impl Worker {
    fn new(roots: Vec<PathBuf>, options: Options, wake: Wake, shared: Arc<Shared>, hints: Hints) -> Worker {
        let next_poll = Instant::now() + options.poll_every;
        let mut worker = Worker {
            shared,
            wake,
            options,
            hints,
            roots: Vec::new(),
            real_roots: Vec::new(),
            files: HashMap::new(),
            installed_list: Vec::new(),
            installed: Arc::default(),
            library: Arc::default(),
            first_seen: HashMap::new(),
            placed: HashMap::new(),
            saved_replaced: Vec::new(),
            polls: 0,
            folders: HashMap::new(),
            unavailable: HashSet::new(),
            settling: HashMap::new(),
            unread: HashSet::new(),
            to_analyze: VecDeque::new(),
            to_analyze_installed: VecDeque::new(),
            published_at: Instant::now(),
            publish_took: Duration::ZERO,
            changed: false,
            published: false,
            reading: true,
            dirty: false,
            save_at: None,
            hinted: HashSet::new(),
            hint_at: None,
            hint_first: None,
            next_poll,
        };
        worker.adopt_roots(roots);
        worker
    }

    fn run(mut self, receive: &Receiver<Message>) {
        self.start_from_cache();
        let all = self.roots.clone();
        self.refresh(&all);
        loop {
            let analyze = self.analyzing().then(Instant::now);
            let deadline = [analyze, self.hint_at, self.save_at, Some(self.next_poll)].into_iter().flatten().min().unwrap_or(self.next_poll);
            match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Message::Roots(roots)) => self.set_roots(roots),
                Ok(Message::Installed(files)) => self.set_installed(files),
                Ok(Message::Rescan) => {
                    // A walk that started after this rescan was asked for has done it already. One
                    // asked for while this walk runs is done by its own message, after this one.
                    let asked = self.shared.rescans_asked.load(Ordering::Relaxed);
                    if self.shared.rescans_done.load(Ordering::Relaxed) < asked {
                        let all = self.roots.clone();
                        self.refresh(&all);
                        self.shared.rescans_done.store(asked, Ordering::Relaxed);
                        (self.wake)();
                    }
                }
                Ok(Message::Hint(hint)) => self.hint(hint),
                Ok(Message::ClassHints(hints)) => {
                    if *hints != *self.options.hints {
                        self.options.hints = hints;
                        self.changed = true;
                        if self.published {
                            self.publish();
                        }
                    }
                }
                Ok(Message::ShowHidden(show)) => {
                    if show != self.options.show_hidden {
                        self.options.show_hidden = show;
                        let all = self.roots.clone();
                        self.refresh(&all);
                    }
                }
                Ok(Message::Copies(choices)) => {
                    if *choices != *self.options.copies {
                        self.options.copies = choices;
                        self.changed = true;
                        if self.published {
                            self.publish();
                        }
                    }
                }
                Ok(Message::Grouping(grouping)) => {
                    if grouping != self.options.grouping {
                        self.options.grouping = grouping;
                        self.changed = true;
                        if self.published {
                            self.publish();
                        }
                    }
                }
                Ok(Message::Acked) => self.cache_behind(),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.stopping() {
                break;
            }
            let now = Instant::now();
            if self.hint_at.is_some_and(|at| at <= now) {
                self.hint_at = None;
                self.hint_first = None;
                let hinted = std::mem::take(&mut self.hinted);
                let which: Vec<PathBuf> = self.roots.iter().filter(|r| hinted.contains(*r)).cloned().collect();
                self.refresh(&which);
            }
            if self.next_poll <= now {
                self.poll();
                self.next_poll = Instant::now() + self.options.poll_every;
            }
            if self.save_at.is_some_and(|at| at <= Instant::now()) {
                self.save();
            }
            self.analyze_some();
        }
        self.save();
    }

    /// Analyzes the files waiting for it, for one slice of time; publishes what it found now and
    /// then, and when the last one is done.
    fn analyze_some(&mut self) {
        if !self.analyzing() {
            return;
        }
        let (start, stop) = (Instant::now(), self.stop_check());
        while start.elapsed() < ANALYZE_SLICE && self.analyzing() {
            let mut entries = Vec::new();
            while entries.len() < parallel::threads() * ANALYZE_EACH {
                let Some(path) = self.to_analyze.pop_front().or_else(|| self.to_analyze_installed.pop_front()) else { break };
                entries.extend(self.files.get(&path).filter(|e| !e.analyzed).cloned());
            }
            let Some(analyzed) = parallel::map(&entries, &stop, |entry| scan::analyze_file(entry)) else { return };
            // A file that changed since it was read is read again, and queued again, by the
            // report or poll that sees the change.
            for entry in analyzed.into_iter().flatten() {
                self.files.insert(entry.key.path.clone(), Arc::new(entry));
                self.changed = true;
                self.cache_behind();
            }
        }
        let every = if self.to_analyze.is_empty() { PARTIAL_PUBLISH_INSTALLED } else { self.options.publish_every };
        if !self.analyzing() || self.published_at.elapsed() >= self.publish_pause(every) {
            self.publish();
        }
    }

    fn analyzing(&self) -> bool {
        !self.to_analyze.is_empty() || !self.to_analyze_installed.is_empty()
    }

    /// Queues the file at `path` for analysis, after the library's files when it is installed.
    fn queue_analysis(&mut self, path: PathBuf) {
        if self.installed.contains_key(&path) {
            self.to_analyze_installed.push_back(path);
        } else {
            self.to_analyze.push_back(path);
        }
    }

    fn stopping(&self) -> bool {
        self.shared.stop.load(Ordering::Relaxed)
    }

    /// [`Worker::stopping`] for the threads that read files.
    fn stop_check(&self) -> impl Fn() -> bool + Sync + use<> {
        let shared = Arc::clone(&self.shared);
        move || shared.stop.load(Ordering::Relaxed)
    }

    /// Publishes the cached index before anything is read; a missing or unusable cache is written
    /// anew after the first scan.
    fn start_from_cache(&mut self) {
        let Some(path) = self.options.cache.clone() else { return };
        let Some(index) = cache::load(&path) else {
            self.cache_behind();
            return;
        };
        self.first_seen = index.first_seen;
        self.installed_list = index.installed;
        self.adopt_installed();
        for face in index.placed {
            if self.keeps(&face.path) {
                self.placed.entry(face.path).or_default().push((face.index, face.postscript_name, face.id));
            }
        }
        self.saved_replaced.clone_from(&index.replaced);
        *lock(&self.shared.replaced) = index.replaced;
        for entry in index.files {
            if self.keeps(&entry.key.path) {
                if !entry.analyzed {
                    self.queue_analysis(entry.key.path.clone());
                }
                self.files.insert(entry.key.path.clone(), Arc::new(entry));
            }
        }
        if !self.files.is_empty() {
            self.changed = true;
            self.publish();
        }
    }

    fn in_roots(&self, path: &Path) -> bool {
        self.roots.iter().any(|r| path.starts_with(r))
    }

    /// Whether the file at `path` is one to keep: in a root, or installed.
    fn keeps(&self, path: &Path) -> bool {
        self.in_roots(path) || self.installed.contains_key(path)
    }

    /// Takes the installed files not in a root from `installed_list`.
    fn adopt_installed(&mut self) {
        let installed: Installed = self.installed_list.iter().filter(|f| !self.in_roots(&f.path)).map(|f| (f.path.clone(), f.origin)).collect();
        self.installed = Arc::new(installed);
    }

    /// Drops the files and places neither in a root nor installed.
    fn drop_unkept(&mut self) {
        let (files, placed) = (self.files.len(), self.placed.len());
        let (roots, installed) = (&self.roots, &self.installed);
        let keeps = |path: &PathBuf| roots.iter().any(|r| path.starts_with(r)) || installed.contains_key(path);
        self.files.retain(|path, _| keeps(path));
        self.placed.retain(|path, _| keeps(path));
        if self.files.len() != files {
            self.changed = true;
        }
        if self.files.len() != files || self.placed.len() != placed {
            self.cache_behind();
        }
    }

    fn set_installed(&mut self, files: Vec<(PathBuf, Origin)>) {
        let list: Vec<InstalledFile> = files.into_iter().map(|(path, origin)| InstalledFile { path, origin }).collect();
        if list != self.installed_list {
            self.installed_list = list;
            let before = Arc::clone(&self.installed);
            self.adopt_installed();
            if *before != *self.installed {
                self.changed = true;
            }
            self.cache_behind();
            self.drop_unkept();
        }
        // The list is here: the look at its files ends the wait.
        self.options.awaits_installed = false;
        // The same list still asks for a look: a file may have changed in place.
        let mut paths: Vec<PathBuf> = self.installed.keys().cloned().collect();
        paths.sort();
        self.recheck(paths);
    }

    fn adopt_roots(&mut self, roots: Vec<PathBuf>) {
        self.real_roots = roots.iter().map(|r| std::fs::canonicalize(r).ok()).collect();
        self.roots = roots;
        self.hints.watch(&self.roots);
    }

    fn set_roots(&mut self, roots: Vec<PathBuf>) {
        if roots == self.roots {
            return;
        }
        self.adopt_roots(roots);
        self.adopt_installed();
        self.drop_unkept();
        let roots = self.roots.clone();
        self.unavailable.retain(|r| roots.contains(r));
        self.folders.retain(|r, _| roots.contains(r));
        self.hinted.clear();
        // The order of the folders decides each face's preferred copy.
        self.changed = true;
        // An installed file that was in a removed folder is read as an installed one.
        let mut missing: Vec<PathBuf> = self.installed.keys().filter(|p| !self.files.contains_key(*p)).cloned().collect();
        if !missing.is_empty() {
            missing.sort();
            self.recheck(missing);
        }
        self.refresh(&roots);
    }

    fn hint(&mut self, hint: Hint) {
        match hint {
            Hint::Anywhere => self.hinted.extend(self.roots.iter().cloned()),
            Hint::Paths(paths) => {
                for path in paths {
                    let mut matched = false;
                    for (root, real) in self.roots.iter().zip(&self.real_roots) {
                        if path.starts_with(root) || real.as_ref().is_some_and(|real| path.starts_with(real)) {
                            self.hinted.insert(root.clone());
                            matched = true;
                        }
                    }
                    if !matched {
                        self.hinted.extend(self.roots.iter().cloned());
                    }
                }
            }
        }
        let now = Instant::now();
        let first = *self.hint_first.get_or_insert(now);
        self.hint_at = Some((now + self.options.debounce).min(first + MAX_HINT_DELAY));
    }

    /// Looks for the changes no report told of: folders whose contents changed, folders that went
    /// or came back, and files a copy may still be writing.
    fn poll(&mut self) {
        let stop = || self.stopping();
        let mut stale = Vec::new();
        for root in &self.roots {
            if stop() {
                return;
            }
            let was_there = !self.unavailable.contains(root);
            let there = root.is_dir();
            if was_there != there || (there && self.folders.get(root).is_none_or(|t| t.changed(&stop))) {
                stale.push(root.clone());
            }
        }
        let now = Instant::now();
        self.settling.retain(|_, at| now.duration_since(*at) < SETTLING);
        self.refresh(&stale);
        self.polls = self.polls.wrapping_add(1);
        // A rewrite in place changes no folder's time; only the system's reports tell of it.
        let restamp = !self.hints.watching() && self.polls.is_multiple_of(RESTAMP_EVERY);
        let (unavailable, installed) = (&self.unavailable, &self.installed);
        let look = |p: &&PathBuf| !stale.iter().chain(unavailable).any(|r| p.starts_with(r));
        // Installed files are looked at again when the app lists them again.
        let again: Vec<PathBuf> = if restamp {
            self.files.keys().filter(|p| !installed.contains_key(*p)).filter(look).cloned().collect()
        } else {
            self.settling.keys().filter(look).cloned().collect()
        };
        self.recheck(again);
    }

    /// Walks `which` of the roots and reads every file there that is new or changed; drops the
    /// files that went. A root that is missing keeps its files.
    fn refresh(&mut self, which: &[PathBuf]) {
        if which.is_empty() {
            self.publish();
            return;
        }
        let Some(found) = scan::walk_until(which, self.options.show_hidden, &|| self.stopping()) else { return };
        let gone: HashSet<&PathBuf> = found.unavailable.iter().collect();
        for root in which {
            if gone.contains(root) {
                if self.unavailable.insert(root.clone()) {
                    log::info!("{}: not available; keeping its fonts", root.display());
                }
                self.folders.remove(root);
            } else {
                self.unavailable.remove(root);
                let dirs: Vec<PathBuf> = found.dirs.iter().filter(|d| first_root(d, which) == Some(root)).cloned().collect();
                self.folders.insert(root.clone(), FolderTimes::of(&dirs));
            }
        }
        self.hints.watch(&self.roots);
        let progress = lock(&self.shared.status).progress;
        self.set_progress(progress);

        let walked: Vec<&PathBuf> = which.iter().filter(|r| !gone.contains(r)).collect();
        let listed: HashSet<&PathBuf> = found.files.iter().collect();
        let arrived = found.files.iter().any(|path| !self.files.contains_key(path));
        let unavailable = &self.unavailable;
        let before = self.files.len();
        self.files.retain(|path, _| {
            !walked.iter().any(|r| path.starts_with(r)) || unavailable.iter().any(|r| path.starts_with(r)) || listed.contains(path)
        });
        if self.files.len() != before {
            self.changed = true;
            self.cache_behind();
            // Files that went leave the list now, before the look at each file that stayed. When
            // files arrived too, a font may have moved or been renamed: it leaves with the files
            // read, so it is not published as gone and back.
            if !arrived {
                self.publish();
            }
        }
        self.recheck(found.files);
    }

    /// Reads those of `paths` whose stamp differs from the one read; drops those that went.
    fn recheck(&mut self, paths: Vec<PathBuf>) {
        let (mut to_read, stop) = (Vec::new(), self.stop_check());
        let Some(stamps) = parallel::map(&paths, &stop, |path| Stamp::at(path)) else { return };
        for (path, stamp) in paths.into_iter().zip(stamps) {
            match stamp {
                Some(stamp) if self.files.get(&path).is_some_and(|e| e.key.stamp == stamp) => {}
                Some(_) => to_read.push(path),
                None => {
                    if self.files.remove(&path).is_some() {
                        self.changed = true;
                        self.cache_behind();
                    }
                }
            }
        }
        if !self.read(&to_read) {
            return;
        }
        // An installed file still to be listed may hold a face that looks gone.
        let was_reading = std::mem::replace(&mut self.reading, self.options.awaits_installed);
        // The last publish may show every file already, but not yet what they replaced.
        if was_reading && !self.reading && self.published && !self.changed {
            let shown = Arc::clone(&lock(&self.shared.snapshot));
            if self.note_replaced(&shown) {
                (self.wake)();
            }
        } else {
            self.publish();
        }
    }

    /// Reads `paths`; returns whether it got through them all before the service stopped.
    fn read(&mut self, paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return true;
        }
        self.reading = true;
        let total = paths.len();
        self.set_progress(Some(Progress { done: 0, total }));
        let (mut reported, mut published) = (Instant::now(), Instant::now());
        let (mut done, stop) = (0, self.stop_check());
        for some in paths.chunks(parallel::threads() * READ_EACH) {
            // An entry marked outdated whose file didn't change: while that can't be opened, or its
            // first byte can't be read, the entry stays, and the next look at the file tries again.
            let files = &self.files;
            let keeps = |path: &Path| {
                let marked = |entry: &Arc<FileEntry>| Stamp::at(path).is_some_and(|now| now.outdated() == entry.key.stamp);
                files.get(path).is_some_and(marked) && !readable(path)
            };
            let read =
                parallel::map(
                    some,
                    &stop,
                    |path| if keeps(path) { FileRead::Kept } else { scan::read_file(path).map_or(FileRead::Gone, FileRead::Fonts) },
                );
            let Some(read) = read else { return false };
            for (path, read) in some.iter().zip(read) {
                match read {
                    FileRead::Kept => {
                        if self.unread.insert(path.clone()) {
                            log::warn!("{}: can't be read now; keeping its fonts as last read", path.display());
                        }
                        continue;
                    }
                    FileRead::Fonts(entry) => {
                        if !entry.analyzed {
                            self.queue_analysis(path.clone());
                        }
                        self.files.insert(path.clone(), Arc::new(entry));
                        self.settling.insert(path.clone(), Instant::now());
                    }
                    FileRead::Gone => {
                        self.files.remove(path);
                    }
                }
                self.changed = true;
                self.cache_behind();
            }
            done += some.len();
            if published.elapsed() >= self.publish_pause(self.options.publish_every) {
                self.publish();
                published = Instant::now();
            }
            if reported.elapsed() >= PROGRESS_EVERY {
                self.set_progress(Some(Progress { done, total }));
                reported = Instant::now();
            }
        }
        self.set_progress(None);
        true
    }

    /// How long a long scan waits after a publish before the next: `least`, or longer when a
    /// publish takes long itself; no wait when `least` is zero.
    fn publish_pause(&self, least: Duration) -> Duration {
        if least.is_zero() { least } else { least.max(self.publish_took * PARTIAL_PUBLISH_SHARE) }
    }

    /// Publishes a new snapshot when something changed, or when none was published yet.
    fn publish(&mut self) {
        if self.published && !self.changed {
            return;
        }
        let start = Instant::now();
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let mut snapshot = Snapshot::build_with(
            generation,
            &self.roots,
            Arc::clone(&self.installed),
            self.files.values().cloned(),
            Arc::clone(&self.options.copies),
            self.options.grouping,
        );
        snapshot.apply_hints(&self.options.hints);
        let today = day_of(SystemTime::now()).unwrap_or(0);
        let mut added = false;
        let days: Vec<u32> = snapshot
            .faces
            .iter()
            .map(|face| {
                *self.first_seen.entry(face.id).or_insert_with(|| {
                    added = true;
                    let created = snapshot.preferred(face).and_then(|(file, _)| std::fs::metadata(&file.key.path).ok()?.created().ok());
                    created.and_then(day_of).unwrap_or(today).min(today)
                })
            })
            .collect();
        if added {
            self.cache_behind();
        }
        for (face, day) in snapshot.faces.iter_mut().zip(days) {
            face.added_day = day;
        }
        self.note_replaced(&snapshot);
        // The library alone is published again only when its own files or folders changed, so
        // changes to the installed fonts don't reach what reads it.
        let mut own = (0u32..).zip(&snapshot.files).filter(|(i, _)| snapshot.file_origin(*i).is_none()).map(|(_, f)| f);
        let same = self.published
            && self.library.roots == snapshot.roots
            && self.library.choices == snapshot.choices
            && self.library.grouping == snapshot.grouping
            && self.library.files.len() == own.clone().count()
            && self.library.files.iter().all(|f| own.next().is_some_and(|o| Arc::ptr_eq(f, o)));
        if !same {
            self.library = Arc::new(snapshot.library_only(GENERATION.fetch_add(1, Ordering::Relaxed) + 1));
            *lock(&self.shared.library) = Arc::clone(&self.library);
        }
        *lock(&self.shared.snapshot) = Arc::new(snapshot);
        self.changed = false;
        self.published = true;
        self.published_at = Instant::now();
        self.publish_took = start.elapsed();
        // The status is set before the wake, so the frame it brings reads both.
        let progress = lock(&self.shared.status).progress;
        self.set_status(progress, false);
        (self.wake)();
    }

    fn set_progress(&self, progress: Option<Progress>) {
        self.set_status(progress, true);
    }

    fn set_status(&self, progress: Option<Progress>, wake: bool) {
        let status = Status { progress, unavailable: self.roots.iter().filter(|r| self.unavailable.contains(*r)).cloned().collect() };
        let mut held = lock(&self.shared.status);
        if *held != status {
            *held = status;
            drop(held);
            if wake {
                (self.wake)();
            }
        }
    }

    /// Adds the faces replaced since the last time to those the app has yet to hear of; returns
    /// whether there were any.
    fn note_replaced(&mut self, snapshot: &Snapshot) -> bool {
        let replaced = self.note_placed(snapshot);
        if replaced.is_empty() {
            return false;
        }
        let mut pending = lock(&self.shared.replaced);
        for r in replaced {
            if !pending.contains(&r) {
                pending.push(r);
            }
        }
        drop(pending);
        self.cache_behind();
        true
    }

    /// Records the face at each place in `snapshot`; returns those that took the place of another
    /// face that is no longer in the library (while another copy holds it, marks stay on it). While
    /// files are still unread, one may hold the old face: its place is looked at again afterwards.
    fn note_placed(&mut self, snapshot: &Snapshot) -> Vec<Replaced> {
        let mut replaced = Vec::new();
        let mut changed = false;
        for entry in &snapshot.files {
            if entry.faces.is_empty() {
                continue;
            }
            let path = &entry.key.path;
            if !self.placed.contains_key(path) {
                self.placed.insert(path.clone(), Vec::new());
            }
            let Some(slots) = self.placed.get_mut(path) else { continue };
            for face in &entry.faces {
                let name = face.postscript_name.as_deref();
                match slots.iter_mut().find(|(index, n, _)| *index == face.index && n.as_deref() == name) {
                    Some((_, _, id)) if *id == face.id || self.reading => {}
                    Some((_, _, id)) => {
                        let old = std::mem::replace(id, face.id);
                        if snapshot.face(old).is_none() {
                            replaced.push(Replaced { old, new: face.id });
                        }
                        changed = true;
                    }
                    None => {
                        slots.push((face.index, face.postscript_name.clone(), face.id));
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.cache_behind();
        }
        replaced.sort();
        replaced.dedup();
        replaced
    }

    /// Notes that the cache needs writing, once changes have paused.
    fn cache_behind(&mut self) {
        if self.options.cache.is_some() {
            self.dirty = true;
            self.save_at = Some(Instant::now() + self.options.save_after);
        }
    }

    /// Writes the cache; a failed write is tried again later.
    fn save(&mut self) {
        self.save_at = None;
        let Some(path) = &self.options.cache else { return };
        let replaced = lock(&self.shared.replaced).clone();
        if !self.dirty && replaced == self.saved_replaced {
            return;
        }
        let mut files: Vec<&FileEntry> = self.files.values().map(|e| &**e).collect();
        files.sort_by(|a, b| a.key.path.cmp(&b.key.path));
        let placed: Vec<PlacedFace> = self
            .placed
            .iter()
            .flat_map(|(path, slots)| {
                slots.iter().map(|(index, name, id)| PlacedFace { path: path.clone(), index: *index, postscript_name: name.clone(), id: *id })
            })
            .collect();
        let index = IndexRef { files: &files, installed: &self.installed_list, first_seen: &self.first_seen, placed: &placed, replaced: &replaced };
        match cache::write_parts(path, &index) {
            Ok(()) => {
                self.dirty = false;
                self.saved_replaced = replaced;
            }
            Err(e) => {
                log::warn!("{}: can't write the library's index: {e}", path.display());
                self.save_at = Some(Instant::now() + SAVE_RETRY);
            }
        }
    }
}

/// What reading a file came to.
enum FileRead {
    /// It can't be read now, and its entry stays.
    Kept,
    Fonts(FileEntry),
    /// It has no entry: it went, or is no font file.
    Gone,
}

/// Whether the file at `path` can be opened now and its first byte read, or is empty or gone.
fn readable(path: &Path) -> bool {
    match File::open(path).and_then(|mut file| file.read(&mut [0])) {
        Ok(_) => true,
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

/// The first of `which` that holds `path`.
fn first_root<'a>(path: &Path, which: &'a [PathBuf]) -> Option<&'a PathBuf> {
    which.iter().find(|r| path.starts_with(r))
}

/// The day of `time`, in days since 1970-01-01 (UTC).
pub(crate) fn day_of(time: SystemTime) -> Option<u32> {
    let date = DateTime::<Utc>::from(time).date_naive();
    u32::try_from(date.signed_duration_since(DateTime::UNIX_EPOCH.date_naive()).num_days()).ok()
}
