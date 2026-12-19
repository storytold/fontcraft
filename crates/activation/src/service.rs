//! The activation worker: one thread that takes the app's requests in order, checks each font file
//! before it is registered (integrity, then conflicts), asks the user through a [`Decision`] when a
//! file needs one, applies the changes through the [`Journal`], and publishes the state of every
//! face as an [`ActivationState`].
//!
//! The user activates faces; the system registers whole files. A file stays registered while any
//! face in it is wanted, and its other faces show as [`FaceState::Implied`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use craft::font_catalog::Catalog;
use craft_font_library::{Check, FaceFlags, FaceId, FileEntry, FileKey, Issue, ScannedFace, Snapshot, Stamp, Status, Wake, read_file, unpack};

use crate::backend::{FileJob, OsError, OsFonts};
use crate::conflicts::{Answer, Clash, Conflict, Conflicts, Finding, InstalledIndex, Places, choice, classify, version};
use crate::journal::{Applied, Batch, Journal, JournalError, NewFile, ReadOnly, sha256_bytes, sha256_file};
use crate::ledger::{FileState, Ledger, LedgerFile};

/// How long dropping the service waits for the worker; a worker stuck on an unresponsive drive is
/// left behind after that.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// How long [`ActivationService::quit`] waits for every face to be deactivated.
pub const QUIT_WAIT: Duration = Duration::from_secs(5);

/// How often a window without the activation lock reads the ledger's stamp, and tries to take the
/// lock.
const FOLLOW: Duration = Duration::from_secs(2);

/// The last generation published by any activation state in this process.
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

/// What the app asks of the worker. Requests run in the order sent; an activation or deactivation
/// of a face replaces the ones of the same face still waiting right before it.
#[derive(Clone, Debug)]
pub enum Request {
    /// Make these faces active.
    Activate(Vec<FaceId>),
    /// Make these faces inactive; files no wanted face needs any more are unregistered.
    Deactivate(Vec<FaceId>),
    /// Make every face inactive and unregister every file of ours.
    DeactivateAll,
    /// The user's answers to the open [`Decision`].
    Resolve(Answers),
    /// Make every face inactive whose file is in this folder ([`ActivationState::wanted_in`]):
    /// the folder is leaving the library.
    DeactivateFolder(PathBuf),
    /// Bring the system in line with the ledger and the library: finish an interrupted batch,
    /// register what is wanted and not registered (again, where the system lost it), and
    /// unregister what nothing wants or what changed.
    Reconcile,
    /// The library changed: its newest snapshot and status. Files of unavailable folders are
    /// unregistered until they come back; a file that is gone gives way to another copy of its
    /// faces; a file whose content changed is checked again and its faces' intents follow it.
    LibraryChanged(Arc<Snapshot>, Status),
    /// Stop wanting the faces whose files are gone from the library ([`Waiting::Missing`]).
    ForgetMissing,
    /// Try the wanted faces the system refused ([`FaceState::Failed`]) again.
    RetryActivation,
    /// Look at the fonts installed in the system again, for fonts installed or removed since (the
    /// app sends it when its window becomes active): library faces show as
    /// [`FaceState::Installed`] while a copy is installed, and can be activated once it is gone.
    CheckInstalled,
    /// Put the ledger's backup in place of an unusable ledger ([`ReadOnly::Ledger`]); nothing
    /// happens while the journal is read-only for another reason.
    RestoreBackup,
}

/// The answers to a [`Decision`]. A question without an answer takes its default: skip, keep the
/// active face, or the first face of a clash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answers {
    /// The [`Decision::id`] answered. Files added to the decision after it stay open.
    pub decision: u64,
    /// The answers.
    pub answers: Vec<Resolution>,
}

/// The answer to one question of a [`Decision`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// To the finding about `face` in the file at `path`: [`Answer::Skip`] or
    /// [`Answer::ActivateAnyway`] over installed faces, [`Answer::KeepActive`] or
    /// [`Answer::UseThis`] over active ones.
    Finding {
        /// The file.
        path: PathBuf,
        /// The face.
        face: FaceId,
        /// The answer.
        answer: Answer,
    },
    /// To the clash over `postscript`: the face to activate, or `None` for none of them.
    Clash {
        /// The clash's [`Clash::postscript`].
        postscript: String,
        /// One of its faces.
        pick: Option<FaceId>,
    },
}

/// Files of the requested faces that wait for the user: their conflicts, and the damaged files of
/// the same requests, which are not activated whatever the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Changes whenever the questions change.
    pub id: u64,
    /// The questions: findings with a [`Conflict::question`], and clashes within the batch.
    pub conflicts: Conflicts,
    /// Damaged files the requests asked for.
    pub damaged: Vec<DamagedFile>,
    /// The version string of each face the questions name, by file and face, where it has one.
    pub versions: HashMap<(PathBuf, FaceId), String>,
}

impl Decision {
    /// The version string of `face` in the file at `path`, where the questions name it and it has one.
    pub fn version(&self, path: &Path, face: FaceId) -> Option<&str> {
        self.versions.get(&(path.to_path_buf(), face)).map(String::as_str)
    }
}

/// A damaged file some requested faces are in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DamagedFile {
    /// The file.
    pub path: PathBuf,
    /// The requested faces in it.
    pub faces: Vec<FaceId>,
    /// What is wrong.
    pub issues: Vec<Issue>,
}

/// Where a face stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaceState {
    /// Not wanted.
    Inactive,
    /// Waiting in the worker's queue or for a decision.
    Pending,
    /// Wanted and registered.
    Active,
    /// Not wanted, but registered because another face of its file is.
    Implied,
    /// The same face is installed in the system: it can't be activated or deactivated.
    Installed,
    /// Wanted, and its file can't be reached.
    Waiting(Waiting),
    /// Refused or withdrawn by a check.
    Blocked(Blocked),
    /// The system refused.
    Failed(OsError),
    /// This system can't register its file (the reason).
    Unsupported(String),
}

/// Why a wanted face's file can't be reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Its library folder is unavailable.
    Offline,
    /// The file is gone from the library.
    Missing,
}

/// Which check refused a face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// A face of its file would shadow a font the system ships, at this path.
    Conflict(PathBuf),
    /// Its file is damaged.
    Damaged(Vec<Issue>),
}

/// Why the worker takes no requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The journal is read-only.
    ReadOnly(ReadOnly),
    /// The backend can't activate fonts here (the reason).
    Unsupported(String),
}

/// What the worker last published. Faces not listed are [`FaceState::Inactive`].
#[derive(Clone, Debug, Default)]
pub struct ActivationState {
    /// Counts up with each state published in this process.
    pub generation: u64,
    faces: HashMap<FaceId, FaceState>,
    /// The open decision.
    pub decision: Option<Arc<Decision>>,
    /// Why requests are refused; `None` while they are taken.
    pub refused: Option<Refused>,
    /// Why the last request's changes could not be saved.
    pub error: Option<String>,
    /// Faces the last activation asked for that aren't in the library.
    pub not_found: Vec<FaceId>,
    /// The file of each wanted face: the one registered for it, or the one it waits for.
    paths: HashMap<FaceId, PathBuf>,
}

static INACTIVE: FaceState = FaceState::Inactive;

impl ActivationState {
    /// The state of `face`.
    pub fn face(&self, face: FaceId) -> &FaceState {
        self.faces.get(&face).unwrap_or(&INACTIVE)
    }

    /// Every face that isn't inactive.
    pub fn faces(&self) -> impl Iterator<Item = (FaceId, &FaceState)> {
        self.faces.iter().map(|(id, state)| (*id, state))
    }

    /// The wanted faces whose file is in `folder`: what [`Request::DeactivateFolder`] deactivates.
    pub fn wanted_in(&self, folder: &Path) -> Vec<FaceId> {
        in_folder(&self.paths, folder)
    }
}

fn in_folder(paths: &HashMap<FaceId, PathBuf>, folder: &Path) -> Vec<FaceId> {
    let mut faces: Vec<FaceId> = paths.iter().filter(|(_, path)| path.starts_with(folder)).map(|(face, _)| *face).collect();
    faces.sort();
    faces
}

/// What the worker needs.
pub struct Config {
    /// The activation folder (`<data dir>/activation`).
    pub dir: PathBuf,
    /// The backend.
    pub os: Box<dyn OsFonts>,
    /// The system's installed fonts ([`crate::conflicts::system_catalog`]).
    pub catalog: Catalog,
    /// The folders that tell installed fonts' origins apart.
    pub places: Places,
    /// Our folder of links in the user's fonts (Linux), whose files are ours.
    pub link_dir: Option<PathBuf>,
    /// The library now.
    pub snapshot: Arc<Snapshot>,
}

struct Queue {
    requests: VecDeque<Request>,
    /// A request is being handled, or the worker is starting.
    busy: bool,
    stop: bool,
    /// Deactivate every face before stopping.
    deactivate_on_stop: bool,
    /// The installed fonts are being scanned again on a thread of their own, which queues
    /// [`Request::CheckInstalled`] when it ends.
    rescanning: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    /// Signals a new request, the end of one, and stop.
    signal: Condvar,
    state: Mutex<Arc<ActivationState>>,
    /// What deactivating every face on stop did: how many files were unregistered, or why not.
    stopped: Mutex<Option<Result<usize, String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The activation worker, seen from the app. Dropping it stops the worker after the request it is
/// handling; requests still queued are dropped.
pub struct ActivationService {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// Disconnected when the worker's thread ends.
    done: Mutex<Receiver<()>>,
}

impl ActivationService {
    /// Starts the worker, which opens the journal in `config.dir` and finishes any batch a crash
    /// interrupted.
    pub fn start(config: Config, wake: Wake) -> ActivationService {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue { requests: VecDeque::new(), busy: true, stop: false, deactivate_on_stop: false, rescanning: false }),
            signal: Condvar::new(),
            state: Mutex::new(Arc::new(ActivationState::default())),
            stopped: Mutex::new(None),
        });
        let worker_shared = Arc::clone(&shared);
        let (done_send, done) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("font-activation".into())
            .spawn(move || {
                let _done = done_send;
                Worker::new(config, wake, worker_shared).run();
            })
            .map_err(|e| log::error!("can't start font activation: {e}"))
            .ok();
        if thread.is_none() {
            lock(&shared.queue).busy = false;
            let mut state = lock(&shared.state);
            *state = Arc::new(ActivationState {
                generation: next_generation(),
                refused: Some(Refused::Unsupported("font activation could not start".into())),
                ..ActivationState::default()
            });
        }
        ActivationService { shared, thread, done: Mutex::new(done) }
    }

    /// Queues `request`; the faces it changes show [`FaceState::Pending`] at once.
    pub fn send(&self, request: Request) {
        let mut queue = lock(&self.shared.queue);
        let mut state = lock(&self.shared.state);
        let pending: Vec<FaceId> = match &request {
            Request::Activate(faces) | Request::Deactivate(faces) => faces.clone(),
            Request::DeactivateAll => state.faces().filter(|(_, s)| **s != FaceState::Installed).map(|(id, _)| id).collect(),
            Request::DeactivateFolder(folder) => state.wanted_in(folder),
            Request::Resolve(_)
            | Request::Reconcile
            | Request::LibraryChanged(..)
            | Request::ForgetMissing
            | Request::RetryActivation
            | Request::CheckInstalled
            | Request::RestoreBackup => Vec::new(),
        };
        push(&mut queue.requests, request);
        self.shared.signal.notify_all();
        if !pending.is_empty() {
            let mut next = ActivationState::clone(&state);
            next.faces.extend(pending.into_iter().map(|face| (face, FaceState::Pending)));
            next.generation = next_generation();
            *state = Arc::new(next);
        }
    }

    /// The state as last published.
    pub fn state(&self) -> Arc<ActivationState> {
        Arc::clone(&lock(&self.shared.state))
    }

    /// Waits until every queued request is handled and no scan of the installed fonts runs, at most
    /// `timeout`; returns whether it was.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut queue = lock(&self.shared.queue);
        while queue.busy || queue.rescanning || !queue.requests.is_empty() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { return false };
            queue = match self.shared.signal.wait_timeout(queue, left) {
                Ok((queue, _)) => queue,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }

    /// What the app does as it quits: nothing, or with `deactivate_all` (the user's setting) stop
    /// the worker after the request it is handling and deactivate every face, waited for at most
    /// [`QUIT_WAIT`]. Requests still queued are dropped. Returns whether every face is inactive;
    /// `false` (and logs why) when the time ran out or this process can't change activation.
    pub fn quit(&self, deactivate_all: bool) -> bool {
        if !deactivate_all {
            return true;
        }
        {
            let mut queue = lock(&self.shared.queue);
            queue.stop = true;
            queue.deactivate_on_stop = true;
        }
        self.shared.signal.notify_all();
        if self.thread.is_none() {
            log::warn!("fonts could not be deactivated: font activation did not start");
            return false;
        }
        if let Err(RecvTimeoutError::Timeout) = lock(&self.done).recv_timeout(QUIT_WAIT) {
            log::warn!("fonts were still being deactivated after {QUIT_WAIT:?}");
            return false;
        }
        match lock(&self.shared.stopped).take() {
            Some(Ok(_)) => true,
            Some(Err(why)) => {
                log::warn!("fonts could not be deactivated: {why}");
                false
            }
            None => {
                log::warn!("fonts could not be deactivated: font activation stopped first");
                false
            }
        }
    }
}

impl Drop for ActivationService {
    fn drop(&mut self) {
        lock(&self.shared.queue).stop = true;
        self.shared.signal.notify_all();
        let Some(thread) = self.thread.take() else { return };
        // A system call for a file on an unresponsive network drive can block for minutes.
        if let Err(RecvTimeoutError::Timeout) = lock(&self.done).recv_timeout(STOP_WAIT) {
            log::warn!("font activation did not stop within {STOP_WAIT:?}; leaving it behind");
            return;
        }
        if thread.join().is_err() {
            log::error!("font activation's worker failed");
        }
    }
}

/// Deactivates every face of the activation folder `dir` with `os` and returns how many files
/// were unregistered, without a worker or the library: for uninstallers, while the app is closed.
/// Fails without a change when another process manages activation or the ledger can't be used.
pub fn deactivate_everything(dir: impl Into<PathBuf>, os: &dyn OsFonts) -> Result<usize, String> {
    deactivate_journal(&mut Journal::open(dir), os)
}

/// Finishes an interrupted batch in `journal`, then deactivates every face; returns how many files
/// were unregistered. Any file the system would not unregister makes it fail.
fn deactivate_journal(journal: &mut Journal, os: &dyn OsFonts) -> Result<usize, String> {
    if let Some(why) = journal.read_only() {
        return Err(why.to_string());
    }
    let settled = journal.settle(os).map_err(|e| e.to_string())?;
    let ledger = journal.ledger();
    let batch = Batch {
        unwant: ledger.intents.iter().map(|i| i.face).collect(),
        unregister: ledger.files.iter().filter(|f| f.state == FileState::Active).map(|f| f.path.clone()).collect(),
        ..Batch::default()
    };
    let applied = journal.apply(os, batch).map_err(|e| e.to_string())?;
    if applied.changed_system() {
        os.refresh();
    }
    for (artifact, result) in os.prune() {
        if let Err(e) = result {
            log::warn!("{artifact:?} could not be removed: {e}");
        }
    }
    let total = applied.unregistered.len() + settled.failed.len();
    let failed: Vec<String> = settled
        .failed
        .iter()
        .map(|(path, e)| (path, Err(e)))
        .chain(applied.unregistered.iter().map(|(path, r)| (path, r.as_ref().map(|_| ()))))
        .filter_map(|(path, r)| r.err().map(|e| format!("{}: {e}", path.display())))
        .collect();
    match failed.first() {
        None => Ok(total),
        Some(first) => Err(format!("{} of {total} fonts could not be deactivated; {first}", failed.len())),
    }
}

/// Queues `request`. An activation or deactivation takes its faces out of the activations and
/// deactivations waiting right before it, so only the last request for a face runs, and joins the
/// last waiting request when that is of the same kind. A library change replaces one waiting
/// right before it.
fn push(queue: &mut VecDeque<Request>, request: Request) {
    let (faces, activate) = match request {
        Request::Activate(faces) => (faces, true),
        Request::Deactivate(faces) => (faces, false),
        Request::LibraryChanged(snapshot, status) => {
            match queue.back_mut() {
                Some(last @ Request::LibraryChanged(..)) => *last = Request::LibraryChanged(snapshot, status),
                _ => queue.push_back(Request::LibraryChanged(snapshot, status)),
            }
            return;
        }
        other => {
            queue.push_back(other);
            return;
        }
    };
    let new: HashSet<FaceId> = faces.iter().copied().collect();
    for waiting in queue.iter_mut().rev() {
        match waiting {
            Request::Activate(old) | Request::Deactivate(old) => old.retain(|f| !new.contains(f)),
            _ => break,
        }
    }
    queue.retain(|r| !matches!(r, Request::Activate(f) | Request::Deactivate(f) if f.is_empty()));
    match (queue.back_mut(), activate) {
        (Some(Request::Activate(last)), true) | (Some(Request::Deactivate(last)), false) => last.extend(faces),
        _ => queue.push_back(if activate { Request::Activate(faces) } else { Request::Deactivate(faces) }),
    }
}

/// A file to register for some requested faces.
struct Candidate {
    entry: Arc<FileEntry>,
    /// The requested faces it is registered for.
    wanted: Vec<FaceId>,
    /// Its sha256, when the integrity check already read it.
    sha256: Option<String>,
    /// The [`Decision::id`] that first held it.
    since: Option<u64>,
    /// The file's content changed: each face asked for before, with the face of `wanted` that
    /// stands for it now. The old face stays wanted until the new one is registered.
    moves: Vec<(FaceId, FaceId)>,
    /// It was read again after it changed during its checks.
    rechecked: bool,
}

impl Candidate {
    fn new(entry: Arc<FileEntry>, wanted: Vec<FaceId>) -> Candidate {
        Candidate { entry, wanted, sha256: None, since: None, moves: Vec::new(), rechecked: false }
    }

    /// The faces asked for before the content changed.
    fn old_faces(&self) -> impl Iterator<Item = FaceId> + '_ {
        self.moves.iter().map(|(old, _)| *old)
    }
}

/// Candidates sorted by the conflict check.
#[derive(Default)]
struct Sorted {
    /// Files to register now.
    go: Vec<Candidate>,
    /// Files that wait for the user.
    held: Vec<Candidate>,
    /// The questions about `held`.
    conflicts: Conflicts,
    /// Every finding about `go`, for naming the other font when the system refuses one.
    known: Vec<Finding>,
    /// Requested faces that are installed or blocked.
    unwant: Vec<FaceId>,
}

struct Worker {
    shared: Arc<Shared>,
    wake: Wake,
    os: Box<dyn OsFonts>,
    journal: Journal,
    catalog: Arc<Catalog>,
    index: InstalledIndex,
    /// A batch changed the system's fonts since the last `WM_FONTCHANGE`-style notice ([`OsFonts::refresh`]),
    /// which goes out once the new state is published.
    refresh_due: bool,
    link_dir: Option<PathBuf>,
    snapshot: Arc<Snapshot>,
    status: Status,
    /// The backend's answer to `check_supported`, asked once the journal is writable.
    supported: Option<Result<(), String>>,
    /// What the last attempt for a face found, shown while it is not registered.
    notes: HashMap<FaceId, FaceState>,
    /// Files waiting for the open decision.
    held: Vec<Candidate>,
    decision: Option<Arc<Decision>>,
    damaged: Vec<DamagedFile>,
    last_decision: u64,
    refused: Option<Refused>,
    error: Option<String>,
    /// The records of files unregistered while their folder is unavailable, to register again
    /// without checks when they come back unchanged.
    withdrawn: Vec<LedgerFile>,
    /// The library faces installed in the system.
    installed: HashSet<FaceId>,
    /// The library faces looked up in the installed fonts since they last changed.
    looked_up: HashSet<FaceId>,
    /// Requested faces of the last activation that aren't in the library.
    not_found: Vec<FaceId>,
    /// Wanted faces whose file changed to content a check refused, with that file as it was read:
    /// they are tried again once their face is in the library in another file or version.
    refused_changes: HashMap<FaceId, FileKey>,
    /// The version strings of the open decision.
    versions: HashMap<(PathBuf, FaceId), String>,
}

impl Worker {
    fn new(config: Config, wake: Wake, shared: Arc<Shared>) -> Worker {
        let Config { dir, os, catalog, places, link_dir, snapshot } = config;
        Worker {
            shared,
            wake,
            os,
            journal: Journal::open(dir),
            catalog: Arc::new(catalog),
            index: InstalledIndex::new(places),
            refresh_due: false,
            link_dir,
            snapshot,
            status: Status::default(),
            supported: None,
            notes: HashMap::new(),
            held: Vec::new(),
            decision: None,
            damaged: Vec::new(),
            last_decision: 0,
            refused: None,
            error: None,
            withdrawn: Vec::new(),
            installed: HashSet::new(),
            looked_up: HashSet::new(),
            not_found: Vec::new(),
            refused_changes: HashMap::new(),
            versions: HashMap::new(),
        }
    }

    fn run(mut self) {
        let writable = self.writable();
        if writable {
            self.settle();
        }
        self.publish();
        self.update_installed(true);
        // The restore: on macOS the system forgot every registration at logout; elsewhere this
        // repairs what changed while the app was closed.
        if writable {
            self.sync(true);
            self.prune();
        }
        self.publish();
        self.refresh_system();
        loop {
            let next = {
                let mut queue = lock(&self.shared.queue);
                loop {
                    if queue.stop {
                        break Next::Stop(queue.deactivate_on_stop);
                    }
                    if let Some(request) = queue.requests.pop_front() {
                        queue.busy = true;
                        break Next::Request(request);
                    }
                    queue.busy = false;
                    self.shared.signal.notify_all();
                    if !self.follows_other() {
                        queue = self.shared.signal.wait(queue).unwrap_or_else(PoisonError::into_inner);
                        continue;
                    }
                    let timed_out;
                    (queue, timed_out) = match self.shared.signal.wait_timeout(queue, FOLLOW) {
                        Ok((queue, timeout)) => (queue, timeout.timed_out()),
                        Err(poisoned) => {
                            let (queue, timeout) = poisoned.into_inner();
                            (queue, timeout.timed_out())
                        }
                    };
                    if timed_out && !queue.stop && queue.requests.is_empty() {
                        queue.busy = true;
                        break Next::Follow;
                    }
                }
            };
            match next {
                Next::Stop(deactivate) => {
                    if deactivate {
                        let result = self.deactivate_on_stop();
                        *lock(&self.shared.stopped) = Some(result);
                    }
                    return;
                }
                Next::Follow => {
                    if self.follow() {
                        self.publish();
                        self.refresh_system();
                    }
                }
                Next::Request(request) => {
                    self.handle(request);
                    self.publish();
                    self.refresh_system();
                }
            }
        }
    }

    /// Whether another process holds the activation lock, so this worker only follows its ledger.
    fn follows_other(&self) -> bool {
        matches!(self.journal.read_only(), Some(ReadOnly::OtherInstance))
    }

    /// While another process manages activation: takes the lock over once that process let it go
    /// and brings the system in line, or else reads the ledger again if it changed. Returns
    /// whether anything changed.
    fn follow(&mut self) -> bool {
        if self.journal.take_over() {
            if self.writable() {
                self.settle();
                self.sync(true);
                self.prune();
            }
            return true;
        }
        self.journal.reload_if_changed()
    }

    /// The last step before the worker stops, as the app quits: every face deactivated.
    fn deactivate_on_stop(&mut self) -> Result<usize, String> {
        if !self.writable() {
            return Err(self.refused.as_ref().map_or_else(|| "activation can't be changed".to_owned(), refused_text));
        }
        deactivate_journal(&mut self.journal, &*self.os)
    }

    /// Whether requests may change activation now; sets `refused` either way.
    fn writable(&mut self) -> bool {
        self.journal.reload_if_changed();
        if let Some(why) = self.journal.read_only() {
            self.refused = Some(Refused::ReadOnly(why.clone()));
            return false;
        }
        if self.supported.is_none() {
            self.supported = Some(self.os.check_supported());
        }
        match &self.supported {
            Some(Err(why)) => {
                self.refused = Some(Refused::Unsupported(why.clone()));
                false
            }
            _ => {
                self.refused = None;
                true
            }
        }
    }

    fn handle(&mut self, request: Request) {
        self.error = None;
        match request {
            Request::LibraryChanged(snapshot, status) => {
                self.snapshot = snapshot;
                self.status = status;
                self.update_installed(false);
                if self.writable() {
                    self.sync(false);
                }
            }
            Request::RestoreBackup => self.restore_backup(),
            Request::CheckInstalled => self.update_installed(false),
            _ if !self.writable() => log::info!("activation is refused: {:?}", self.refused),
            Request::Activate(faces) => self.not_found = self.activate(faces, Vec::new()),
            Request::Deactivate(faces) => {
                self.not_found.retain(|f| !faces.contains(f));
                self.deactivate(&faces);
            }
            Request::DeactivateAll => {
                self.not_found.clear();
                self.deactivate_all();
            }
            Request::DeactivateFolder(folder) => {
                let faces = in_folder(&self.wanted_paths(), &folder);
                self.deactivate(&faces);
            }
            Request::Resolve(answers) => self.resolve(answers),
            Request::Reconcile => {
                self.settle();
                self.sync(true);
                self.prune();
            }
            Request::ForgetMissing => self.forget_missing(),
            Request::RetryActivation => {
                self.notes.retain(|_, state| !matches!(state, FaceState::Failed(_)));
                self.sync(false);
            }
        }
    }

    /// Replaces an unusable ledger with its backup, then brings the system in line with it.
    fn restore_backup(&mut self) {
        if !matches!(self.journal.read_only(), Some(ReadOnly::Ledger(_))) {
            return;
        }
        if let Err(why) = self.journal.restore_backup() {
            self.error = Some(why.to_string());
        }
        if self.writable() {
            self.settle();
            self.sync(true);
            self.prune();
        }
    }

    /// Activates `faces`, and registers `extra` (files read again) for their wanted faces. Returns
    /// the faces of `faces` that aren't in the library.
    fn activate(&mut self, faces: Vec<FaceId>, extra: Vec<Candidate>) -> Vec<FaceId> {
        self.update_installed(true);
        let ledger = self.journal.ledger();
        let registered = registered_faces(ledger);
        let mut seen = HashSet::new();
        let mut want = Vec::new();
        let mut unwant = Vec::new();
        let mut not_found = Vec::new();
        let mut candidates: Vec<Candidate> = extra;
        for face in faces {
            if !seen.insert(face) {
                continue;
            }
            self.notes.remove(&face);
            if registered.contains(&face) {
                want.push(face);
                continue;
            }
            if self.installed.contains(&face) {
                self.notes.insert(face, FaceState::Installed);
                unwant.push(face);
                continue;
            }
            let entry = match self.usable_copy(face) {
                Reach::File(entry) => entry,
                Reach::NotInLibrary => {
                    log::debug!("face {face} can't be activated: it isn't in the library");
                    not_found.push(face);
                    continue;
                }
                Reach::Unreachable(waiting) => {
                    self.notes.insert(face, FaceState::Waiting(waiting));
                    want.push(face);
                    continue;
                }
            };
            let path = &entry.key.path;
            if let Some(held) = self.held.iter_mut().find(|c| c.entry.key.path == *path) {
                if !held.wanted.contains(&face) {
                    held.wanted.push(face);
                }
                continue;
            }
            match candidates.iter_mut().find(|c| c.entry.key.path == *path) {
                Some(c) => c.wanted.push(face),
                None => candidates.push(Candidate::new(entry, vec![face])),
            }
        }

        let mut checked = Vec::new();
        let mut damaged = Vec::new();
        let mut sound = Vec::new();
        for mut c in candidates {
            match integrity(self.journal.ledger(), &mut c, &mut checked) {
                Ok(Check::Damaged(issues)) => {
                    self.refuse(&c, &FaceState::Blocked(Blocked::Damaged(issues.clone())), &mut unwant);
                    damaged.push(DamagedFile { path: c.entry.key.path.clone(), faces: c.wanted, issues });
                }
                Ok(_) => sound.push(c),
                Err(why) => {
                    log::warn!("{}: {why}", c.entry.key.path.display());
                    self.refuse(&c, &FaceState::Failed(OsError::Failed(why)), &mut unwant);
                }
            }
        }
        if !checked.is_empty()
            && let Err(e) = self.journal.update(|l| checked.into_iter().for_each(|(sha256, check)| l.remember_check(&sha256, check)))
        {
            log::warn!("integrity results could not be kept: {e}");
        }

        let mut sorted = Sorted::default();
        if !sound.is_empty() {
            sound.extend(std::mem::take(&mut self.held));
            sorted = self.sort(sound);
            self.open_decision(std::mem::take(&mut sorted.held), std::mem::take(&mut sorted.conflicts), damaged);
        }
        unwant.extend(sorted.unwant);
        self.apply(sorted.go, want, unwant, Vec::new(), &sorted.known);
        not_found
    }

    /// Notes `state` for the faces of `c`, a file that won't be registered, and unwants them,
    /// except faces a change of its content moved: those stay wanted, refused, until their file
    /// changes again.
    fn refuse(&mut self, c: &Candidate, state: &FaceState, unwant: &mut Vec<FaceId>) {
        let old: HashSet<FaceId> = c.old_faces().collect();
        for &face in &c.wanted {
            self.notes.insert(face, state.clone());
            if !old.contains(&face) {
                unwant.push(face);
            }
        }
        for face in old {
            self.notes.insert(face, state.clone());
            self.refused_changes.insert(face, c.entry.key.clone());
        }
    }

    /// Runs the conflict check over `candidates`: requested faces that are installed or would
    /// shadow a font the system ships leave them, and the rest either go ahead or wait for the user.
    fn sort(&mut self, mut candidates: Vec<Candidate>) -> Sorted {
        let mut sorted = Sorted::default();
        self.update_installed(true);
        let found = classify(candidates.iter().map(|c| &*c.entry), &mut self.index, self.journal.ledger(), self.link_dir.as_deref());

        let mut out: HashSet<PathBuf> = HashSet::new();
        for c in &mut candidates {
            let path = &c.entry.key.path;
            let mut shipped = None;
            for finding in found.faces.iter().filter(|f| f.path == *path) {
                match &finding.conflict {
                    Conflict::Installed(_) if c.wanted.contains(&finding.face) => {
                        c.wanted.retain(|w| *w != finding.face);
                        self.notes.insert(finding.face, FaceState::Installed);
                        sorted.unwant.push(finding.face);
                        // The face is installed now, so the one it stands for needn't stay wanted.
                        sorted.unwant.extend(c.moves.iter().filter(|(_, new)| *new == finding.face).map(|(old, _)| *old));
                        c.moves.retain(|(_, new)| *new != finding.face);
                    }
                    Conflict::OsShipped(other) => shipped = Some(other.path.clone()),
                    _ => {}
                }
            }
            if let Some(other) = shipped {
                self.refuse(c, &FaceState::Blocked(Blocked::Conflict(other)), &mut sorted.unwant);
                c.wanted.clear();
                c.moves.clear();
            }
            if c.wanted.is_empty() {
                out.insert(path.clone());
            }
        }
        candidates.retain(|c| !c.wanted.is_empty());

        let clashes: Vec<Clash> = found
            .clashes
            .into_iter()
            .filter_map(|mut clash| {
                clash.faces.retain(|f| !out.contains(&f.path));
                let paths: HashSet<&Path> = clash.faces.iter().map(|f| f.path.as_path()).collect();
                (paths.len() > 1).then_some(clash)
            })
            .collect();
        let (questions, quiet): (Vec<Finding>, Vec<Finding>) =
            found.faces.into_iter().filter(|f| !out.contains(&f.path)).partition(|f| f.conflict.question().is_some());
        for c in candidates {
            let path = &c.entry.key.path;
            let asks = questions.iter().any(|f| f.path == *path) || clashes.iter().any(|k| k.faces.iter().any(|f| f.path == *path));
            if asks {
                sorted.held.push(c);
            } else {
                sorted.known.extend(quiet.iter().filter(|f| f.path == *path).cloned());
                sorted.go.push(c);
            }
        }
        sorted.conflicts = Conflicts { faces: questions, clashes };
        sorted
    }

    /// Makes `held` the files waiting for the user, with `conflicts` as the questions; closes the
    /// decision when there are none.
    fn open_decision(&mut self, mut held: Vec<Candidate>, conflicts: Conflicts, damaged: Vec<DamagedFile>) {
        if held.is_empty() {
            self.held.clear();
            self.damaged.clear();
            self.versions.clear();
            self.decision = None;
            return;
        }
        self.last_decision += 1;
        let id = self.last_decision;
        for c in &mut held {
            c.since.get_or_insert(id);
        }
        self.versions = self.versions_of(&held, &conflicts);
        self.held = held;
        self.damaged.extend(damaged);
        self.decision = Some(Arc::new(Decision { id, conflicts, damaged: self.damaged.clone(), versions: self.versions.clone() }));
    }

    /// The version strings of the faces `conflicts` names: from the files of `held` as read, from
    /// the open decision, or read from the other files.
    fn versions_of(&self, held: &[Candidate], conflicts: &Conflicts) -> HashMap<(PathBuf, FaceId), String> {
        let mut named: Vec<(&Path, FaceId)> = Vec::new();
        for f in &conflicts.faces {
            named.push((&f.path, f.face));
            match &f.conflict {
                Conflict::Installed(other) | Conflict::OsShipped(other) => named.extend(other.face.map(|face| (other.path.as_path(), face))),
                Conflict::WithInstalled { others, .. } => named.extend(others.iter().filter_map(|o| o.face.map(|face| (o.path.as_path(), face)))),
                Conflict::WithActive(active) => named.extend(active.iter().filter_map(|a| a.face.map(|face| (a.path.as_path(), face)))),
            }
        }
        named.extend(conflicts.clashes.iter().flat_map(|k| k.faces.iter().map(|f| (f.path.as_path(), f.face))));
        let mut versions = HashMap::new();
        for (path, face) in named {
            let key = (path.to_path_buf(), face);
            if versions.contains_key(&key) {
                continue;
            }
            let found = match held.iter().find(|c| c.entry.key.path == path) {
                Some(c) => c.entry.faces.iter().find(|f| f.id == face).and_then(|f| f.version.clone()),
                None => self.versions.get(&key).cloned().or_else(|| version(path, face)),
            };
            if let Some(found) = found {
                versions.insert(key, found);
            }
        }
        versions
    }

    /// Sorts files that waited for the user again, with any still waiting, after the questions
    /// about them changed.
    fn hold_again(&mut self, mut held: Vec<Candidate>) {
        held.append(&mut self.held);
        let mut sorted = self.sort(held);
        self.open_decision(std::mem::take(&mut sorted.held), std::mem::take(&mut sorted.conflicts), Vec::new());
        self.apply(sorted.go, Vec::new(), sorted.unwant, Vec::new(), &sorted.known);
    }

    fn resolve(&mut self, answers: Answers) {
        let Some(decision) = self.decision.clone() else { return };
        let (eligible, rest): (Vec<Candidate>, Vec<Candidate>) =
            std::mem::take(&mut self.held).into_iter().partition(|c| c.since.is_some_and(|since| since <= answers.decision));
        if eligible.is_empty() {
            self.held = rest;
            return;
        }
        let answer = |f: &Finding| {
            answers
                .answers
                .iter()
                .find_map(|r| match r {
                    Resolution::Finding { path, face, answer } if *path == f.path && *face == f.face => Some(answer.clone()),
                    _ => None,
                })
                .or_else(|| f.conflict.question())
        };
        let pick = |k: &Clash| {
            answers
                .answers
                .iter()
                .find_map(|r| match r {
                    Resolution::Clash { postscript, pick: None } if postscript.eq_ignore_ascii_case(&k.postscript) => Some(None),
                    Resolution::Clash { postscript, pick: Some(pick) }
                        if postscript.eq_ignore_ascii_case(&k.postscript) && k.faces.iter().any(|f| f.face == *pick) =>
                    {
                        Some(Some(*pick))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| k.faces.first().map(|f| f.face))
        };

        let mut go = Vec::new();
        let mut known = Vec::new();
        let mut choices = Vec::new();
        let mut unregister: Vec<PathBuf> = Vec::new();
        let mut unwant = Vec::new();
        for c in eligible {
            let path = &c.entry.key.path;
            let mut ok = true;
            let mut file_choices = Vec::new();
            let mut give_way = Vec::new();
            let findings: Vec<&Finding> = decision.conflicts.faces.iter().filter(|f| f.path == *path).collect();
            for &f in &findings {
                match (&f.conflict, answer(f)) {
                    (Conflict::WithInstalled { others, .. }, Some(Answer::ActivateAnyway)) => {
                        file_choices.extend(others.iter().filter_map(|other| choice(f.face, other)));
                    }
                    (Conflict::WithActive(active), Some(Answer::UseThis)) => give_way.extend(active.iter().map(|a| a.path.clone())),
                    _ => ok = false,
                }
            }
            for clash in decision.conflicts.clashes.iter().filter(|k| k.faces.iter().any(|f| f.path == *path)) {
                let picked = pick(clash);
                ok &= clash.faces.iter().any(|f| Some(f.face) == picked && f.path == *path);
            }
            if ok {
                known.extend(findings.into_iter().cloned());
                choices.extend(file_choices);
                unregister.extend(give_way);
                go.push(c);
            } else {
                unwant.extend(c.old_faces());
                unwant.extend(c.wanted);
            }
        }
        unregister.sort();
        unregister.dedup();
        let ledger = self.journal.ledger();
        for path in &unregister {
            if let Some(file) = ledger.file(path) {
                unwant.extend(file.faces.iter().copied().filter(|&f| ledger.wants(f)));
            }
        }
        if !choices.is_empty()
            && let Err(e) = self.journal.update(|l| {
                for c in choices {
                    if !l.choices.contains(&c) {
                        l.choices.push(c);
                    }
                }
            })
        {
            log::warn!("the choice to activate anyway could not be kept: {e}");
        }

        self.open_decision(Vec::new(), Conflicts::default(), Vec::new());
        self.apply(go, Vec::new(), unwant, unregister, &known);
        if !rest.is_empty() {
            self.hold_again(rest);
        }
    }

    fn deactivate(&mut self, faces: &[FaceId]) {
        let faces: HashSet<FaceId> = faces.iter().copied().collect();
        self.notes.retain(|face, state| !faces.contains(face) || *state == FaceState::Installed);
        let mut held_changed = false;
        for c in &mut self.held {
            let before = c.wanted.len();
            let gone: HashSet<FaceId> = c.moves.iter().filter(|(old, _)| faces.contains(old)).map(|(_, new)| *new).collect();
            c.moves.retain(|(old, new)| !faces.contains(old) && !faces.contains(new));
            c.wanted.retain(|w| !faces.contains(w) && !gone.contains(w));
            held_changed |= c.wanted.len() != before;
        }

        let ledger = self.journal.ledger();
        let unwant: Vec<FaceId> = ledger.intents.iter().map(|i| i.face).filter(|f| faces.contains(f)).collect();
        let still: HashSet<FaceId> = ledger.intents.iter().map(|i| i.face).filter(|f| !faces.contains(f)).collect();
        let unregister: Vec<PathBuf> = ledger
            .files
            .iter()
            .filter(|f| f.state == FileState::Active && f.faces.iter().any(|x| faces.contains(x)) && !f.faces.iter().any(|x| still.contains(x)))
            .map(|f| f.path.clone())
            .collect();
        self.apply(Vec::new(), Vec::new(), unwant, unregister, &[]);

        if held_changed {
            let mut held = std::mem::take(&mut self.held);
            held.retain(|c| !c.wanted.is_empty());
            if held.is_empty() {
                self.open_decision(Vec::new(), Conflicts::default(), Vec::new());
            } else {
                self.hold_again(held);
            }
        }
    }

    fn deactivate_all(&mut self) {
        self.notes.retain(|_, state| *state == FaceState::Installed);
        self.withdrawn.clear();
        self.open_decision(Vec::new(), Conflicts::default(), Vec::new());
        let ledger = self.journal.ledger();
        let unwant = ledger.intents.iter().map(|i| i.face).collect();
        let unregister = ledger.files.iter().filter(|f| f.state == FileState::Active).map(|f| f.path.clone()).collect();
        self.apply(Vec::new(), Vec::new(), unwant, unregister, &[]);
    }

    fn settle(&mut self) {
        if let Err(e) = self.journal.settle(&*self.os) {
            log::error!("activation could not finish an interrupted batch: {e}");
        }
    }

    /// Removes what our registrations left behind that the ledger can't name.
    fn prune(&self) {
        for (artifact, result) in self.os.prune() {
            if let Err(e) = result {
                log::warn!("{artifact:?} could not be removed: {e}");
            }
        }
    }

    /// Brings the registered files in line with the intents and the library. Every registered
    /// file must be wanted, reachable and unchanged: a file no intent wants is unregistered; one
    /// in an unavailable folder is unregistered and remembered; one that is gone is unregistered
    /// and its faces look for another copy; one whose content changed is unregistered, and its
    /// faces' intents move to the faces it holds now, which are checked and registered again.
    /// A remembered file whose folder is back is registered again when its content is unchanged.
    /// Then every wanted face that isn't registered is activated, except those that wait for the
    /// user or that a check or the system refused.
    ///
    /// `thorough` (at start, and on [`Request::Reconcile`]): every file's stamp is read, and
    /// the system asked whether it still holds each registration. Otherwise the library's
    /// snapshot tells which files changed.
    fn sync(&mut self, thorough: bool) {
        let ledger = self.journal.ledger();
        let wanted: HashSet<FaceId> = ledger.intents.iter().map(|i| i.face).collect();
        let active: Vec<&LedgerFile> = ledger.files.iter().filter(|f| f.state == FileState::Active).collect();
        let provided: HashSet<FaceId> = active.iter().flat_map(|f| f.faces.iter().copied()).collect();
        let listed: HashMap<&Path, &Arc<FileEntry>> = self.snapshot.files.iter().map(|e| (e.key.path.as_path(), e)).collect();

        let mut batch = Batch::default();
        let mut wanted_by: HashMap<PathBuf, Vec<FaceId>> = HashMap::new();
        let mut restamp: Vec<(PathBuf, Stamp)> = Vec::new();
        let mut withdrawn = Vec::new();
        let mut changed = Vec::new();
        let records = active.iter().map(|f| (*f, true)).chain(self.withdrawn.iter().map(|f| (f, false)));
        for (f, registered) in records {
            let needed = |x: &FaceId| wanted.contains(x) && (registered || !provided.contains(x));
            let fate = if !f.faces.iter().any(needed) {
                Fate::Unwanted
            } else if self.offline(&f.path) {
                Fate::Offline
            } else {
                self.examine(f, registered, thorough, listed.get(f.path.as_path()).copied())
            };
            let path = &f.path;
            if registered && !matches!(fate, Fate::Keep | Fate::Restamp(_)) {
                batch.unregister.push(path.clone());
            }
            match fate {
                Fate::Keep => {}
                Fate::Restamp(stamp) => restamp.push((path.clone(), stamp)),
                Fate::Offline => withdrawn.push(f.clone()),
                Fate::Unwanted | Fate::Gone => {}
                Fate::Lost(new) => {
                    wanted_by.insert(path.clone(), f.faces.iter().copied().filter(|x| wanted.contains(x)).collect());
                    batch.register.push(new);
                }
                Fate::Changed(entry) => {
                    let moves: Vec<(FaceId, FaceId)> = moved(f, &entry).into_iter().filter(|(old, _)| wanted.contains(old)).collect();
                    if !moves.is_empty() {
                        let faces = moves.iter().map(|(_, new)| *new).collect();
                        changed.push(Candidate { moves, ..Candidate::new(entry, faces) });
                    }
                }
            }
        }
        self.withdrawn = withdrawn;

        if !restamp.is_empty()
            && let Err(e) = self.journal.update(|l| {
                for (path, stamp) in restamp {
                    if let Some(f) = l.files.iter_mut().find(|f| f.path == path && f.state == FileState::Active) {
                        f.stamp = stamp;
                    }
                }
            })
        {
            log::warn!("{e}");
        }
        self.write(batch, &wanted_by, &[]);

        let ledger = self.journal.ledger();
        let registered = registered_faces(ledger);
        self.notes.retain(|face, state| !matches!(state, FaceState::Waiting(_)) || (ledger.wants(*face) && !registered.contains(face)));
        let snapshot = &self.snapshot;
        let notes = &mut self.notes;
        self.refused_changes.retain(|face, refused| {
            if !ledger.wants(*face) || registered.contains(face) {
                return false;
            }
            let now = snapshot.face(*face).and_then(|record| snapshot.preferred(record)).map(|(entry, _)| &entry.key);
            let again = now.is_some_and(|key| key != refused);
            if again {
                notes.remove(face);
            }
            !again
        });
        let held: HashSet<FaceId> = self.held.iter().flat_map(|c| c.wanted.iter().chain(c.moves.iter().map(|(old, _)| old)).copied()).collect();
        let checking: HashSet<FaceId> = changed.iter().flat_map(|c: &Candidate| c.wanted.iter().copied().chain(c.old_faces())).collect();
        let retry = |face: &FaceId| matches!(self.notes.get(face), None | Some(FaceState::Waiting(_)));
        let todo: Vec<FaceId> = ledger
            .intents
            .iter()
            .map(|i| i.face)
            .filter(|f| !registered.contains(f) && !held.contains(f) && !checking.contains(f) && retry(f))
            .collect();
        if !todo.is_empty() || !changed.is_empty() {
            self.activate(todo, changed);
        }
    }

    /// What became of a file of ours (`registered`, or withdrawn while its folder was away) whose
    /// folder is available. `listed`: the library's entry for its path.
    fn examine(&self, f: &LedgerFile, registered: bool, thorough: bool, listed: Option<&Arc<FileEntry>>) -> Fate {
        let stamp = match listed {
            Some(e) if !thorough && e.key.stamp == f.stamp => Some(f.stamp),
            Some(_) => Stamp::at(&f.path),
            // A file outside every library folder has left the library; one inside may not have
            // been read yet.
            None if !thorough && !self.snapshot.roots.iter().any(|root| f.path.starts_with(root)) => None,
            None => Stamp::at(&f.path),
        };
        let Some(stamp) = stamp else { return if self.root_gone(&f.path) { Fate::Offline } else { Fate::Gone } };
        let entry = || match listed {
            Some(e) if e.key.stamp == stamp => Some(Arc::clone(e)),
            _ => read_file(&f.path).map(Arc::new),
        };
        if stamp != f.stamp {
            match sha256_file(&f.path) {
                None => return Fate::Gone,
                Some(sha256) if sha256 != f.sha256 => return entry().map_or(Fate::Gone, Fate::Changed),
                Some(_) => {}
            }
        }
        if !registered || (thorough && !self.os.is_registered(&f.artifact)) {
            return entry().map_or(Fate::Gone, |e| Fate::Lost(new_file(&e, f.sha256.clone())));
        }
        if stamp == f.stamp { Fate::Keep } else { Fate::Restamp(stamp) }
    }

    /// Stops wanting the faces whose files are gone.
    fn forget_missing(&mut self) {
        let states = self.face_states(&HashSet::new(), false, &[]);
        let missing: Vec<FaceId> = states.into_iter().filter(|(_, s)| *s == FaceState::Waiting(Waiting::Missing)).map(|(f, _)| f).collect();
        for face in &missing {
            self.notes.remove(face);
        }
        self.write(Batch { unwant: missing, ..Batch::default() }, &HashMap::new(), &[]);
    }

    /// Finds the library faces that are installed in the system, looking up only faces not looked
    /// up since the installed fonts last changed. Every refresh of the index goes through here:
    /// a change it reports is what clears the faces found installed before.
    ///
    /// The installed fonts are scanned again first when they changed: here when `now`, as
    /// activation checks against them, else on a thread of their own
    /// ([`Worker::rescan_in_background`]), so the request, and a deactivation queued after it,
    /// waits for no scan.
    fn update_installed(&mut self, now: bool) {
        if now {
            self.catalog.rescan_if_changed();
        } else {
            self.rescan_in_background();
        }
        if self.index.refresh(&self.catalog) {
            self.installed.clear();
            self.looked_up.clear();
            // A face a conflict check found installed is looked up again with the others.
            self.notes.retain(|_, state| *state != FaceState::Installed);
        }
        let snapshot = Arc::clone(&self.snapshot);
        self.installed.retain(|id| snapshot.face(*id).is_some());
        self.looked_up.retain(|id| snapshot.face(*id).is_some());
        let new: Vec<(&str, FaceId)> = snapshot
            .faces
            .iter()
            .filter(|r| !self.looked_up.contains(&r.id))
            .filter_map(|r| snapshot.preferred(r).map(|(_, face)| (face.postscript_name.as_deref().unwrap_or_default(), r.id)))
            .collect();
        self.looked_up.extend(new.iter().map(|(_, id)| *id));
        let found = self.index.installed(new, self.journal.ledger(), self.link_dir.as_deref());
        self.installed.extend(found);
    }

    /// Scans the installed fonts again on a thread of their own when they changed, and queues
    /// [`Request::CheckInstalled`] when the scan ends, which reads it. A scan reads every installed
    /// font's file stamps and asks the font service: seconds on a system with thousands of fonts,
    /// and on Windows every activation and deactivation counts as a change, as it edits the
    /// registry's font list the check compares.
    fn rescan_in_background(&self) {
        // The first scan runs where the index is first refreshed.
        if !self.catalog.is_ready() || !self.catalog.installed_fonts_changed() {
            return;
        }
        {
            let mut queue = lock(&self.shared.queue);
            if queue.rescanning {
                return;
            }
            queue.rescanning = true;
        }
        let (catalog, shared) = (Arc::clone(&self.catalog), Arc::clone(&self.shared));
        let spawned = std::thread::Builder::new().name("activation-rescan".into()).spawn(move || {
            catalog.rescan();
            let mut queue = lock(&shared.queue);
            queue.rescanning = false;
            push(&mut queue.requests, Request::CheckInstalled);
            shared.signal.notify_all();
        });
        if let Err(e) = spawned {
            log::warn!("the installed fonts are scanned in the request: no thread for it ({e})");
            lock(&self.shared.queue).rescanning = false;
            self.catalog.rescan();
        }
    }

    /// Tells the system's programs that the fonts changed, once a batch changed them: after the
    /// new state is published, as the notice waits on every window that is slow to answer.
    fn refresh_system(&mut self) {
        if std::mem::take(&mut self.refresh_due) {
            self.os.refresh();
        }
    }

    fn offline(&self, path: &Path) -> bool {
        self.status.unavailable.iter().any(|root| path.starts_with(root))
    }

    /// Whether the library folder of a file that can't be found is gone too: it is unavailable,
    /// though the library may not have said so yet (at start).
    fn root_gone(&self, path: &Path) -> bool {
        self.snapshot.roots.iter().any(|root| path.starts_with(root) && !root.is_dir())
    }

    /// The file to register for `face`: its first copy that is reachable and still holds it.
    fn usable_copy(&self, face: FaceId) -> Reach {
        let Some(record) = self.snapshot.face(face) else { return Reach::NotInLibrary };
        let mut offline = false;
        for copy in self.snapshot.copies(record) {
            let Some(entry) = self.snapshot.files.get(copy.file as usize) else { continue };
            let path = &entry.key.path;
            if self.offline(path) {
                offline = true;
                continue;
            }
            match Stamp::at(path) {
                Some(stamp) if stamp == entry.key.stamp => return Reach::File(Arc::clone(entry)),
                Some(_) => {
                    if let Some(fresh) = read_file(path).filter(|e| e.faces.iter().any(|f| f.id == face)) {
                        return Reach::File(Arc::new(fresh));
                    }
                }
                None => offline |= self.root_gone(path),
            }
        }
        Reach::Unreachable(if offline { Waiting::Offline } else { Waiting::Missing })
    }

    /// Writes one batch: registers `go` for their wanted faces, wants `want`, unwants `unwant`
    /// and unregisters `unregister`. `known` names the other font when the system reports a
    /// conflict without one.
    ///
    /// A file is registered only as it was checked: one whose stamp changed since is read again
    /// and goes through the checks once more. A file registered for faces its content change
    /// moved takes the intents of the faces they stand for.
    fn apply(&mut self, go: Vec<Candidate>, mut want: Vec<FaceId>, mut unwant: Vec<FaceId>, unregister: Vec<PathBuf>, known: &[Finding]) {
        let mut register = Vec::new();
        let mut wanted_by: HashMap<PathBuf, Vec<FaceId>> = HashMap::new();
        let mut changed = Vec::new();
        for c in go {
            let path = &c.entry.key.path;
            let as_checked = || Stamp::at(path) == Some(c.entry.key.stamp);
            if !as_checked() {
                changed.push(c);
                continue;
            }
            let Some(sha256) = c.sha256.clone().or_else(|| sha256_file(path)) else {
                for &face in &c.wanted {
                    self.notes.insert(face, FaceState::Failed(OsError::Failed("the file can't be read".into())));
                }
                continue;
            };
            if !as_checked() {
                changed.push(c);
                continue;
            }
            register.push(new_file(&c.entry, sha256));
            want.extend(c.wanted.iter().copied());
            for (old, _) in c.moves.iter().filter(|(old, new)| old != new) {
                self.notes.remove(old);
                unwant.push(*old);
            }
            wanted_by.insert(path.clone(), c.wanted);
        }
        self.write(Batch { want, unwant, unregister, register }, &wanted_by, known);
        if !changed.is_empty() {
            self.check_again(changed);
        }
    }

    /// Reads the files of `changed`, whose content changed after their checks, and activates their
    /// faces again: a face the new content still holds (at the same place, with the same
    /// PostScript name) is checked in it, any other is looked up anew.
    fn check_again(&mut self, changed: Vec<Candidate>) {
        let mut fresh = Vec::new();
        let mut lost = Vec::new();
        for c in changed {
            let path = &c.entry.key.path;
            log::info!("{} changed while it was checked; checking it again", path.display());
            // Each face with the face it was asked as.
            let asked: Vec<(FaceId, FaceId)> =
                c.wanted.iter().map(|&face| (c.moves.iter().find(|(_, new)| *new == face).map_or(face, |(old, _)| *old), face)).collect();
            let entry = if c.rechecked { None } else { read_file(path) };
            let Some(entry) = entry else {
                if c.rechecked {
                    for &(old, face) in &asked {
                        let state = FaceState::Failed(OsError::Failed("the file keeps changing".into()));
                        self.notes.insert(old, state.clone());
                        self.notes.insert(face, state);
                    }
                } else {
                    lost.extend(asked.iter().map(|(old, _)| *old));
                }
                continue;
            };
            let mut moves = Vec::new();
            for (old, face) in asked {
                let was = c.entry.faces.iter().find(|f| f.id == face);
                let now = was.and_then(|was| entry.faces.iter().find(|f| f.index == was.index && f.postscript_name == was.postscript_name));
                match now {
                    Some(now) => moves.push((old, now.id)),
                    None => lost.push(old),
                }
            }
            if !moves.is_empty() {
                let wanted = moves.iter().map(|(_, new)| *new).collect();
                fresh.push(Candidate { moves, rechecked: true, ..Candidate::new(Arc::new(entry), wanted) });
            }
        }
        self.activate(lost, fresh);
    }

    /// Writes `batch`; `wanted_by` names the wanted faces of each file it registers.
    fn write(&mut self, mut batch: Batch, wanted_by: &HashMap<PathBuf, Vec<FaceId>>, known: &[Finding]) {
        let ledger = self.journal.ledger();
        batch.want.retain(|&f| !ledger.wants(f) || batch.unwant.contains(&f));
        batch.unwant.retain(|&f| ledger.wants(f));
        if batch.want.is_empty() && batch.unwant.is_empty() && batch.unregister.is_empty() && batch.register.is_empty() {
            return;
        }
        match self.journal.apply(&*self.os, batch) {
            Ok(applied) => {
                self.refresh_due |= applied.changed_system();
                self.outcome(applied, wanted_by, known);
            }
            Err(JournalError::ReadOnly(why)) => self.refused = Some(Refused::ReadOnly(why)),
            Err(e) => {
                log::error!("{e}");
                self.error = Some(e.to_string());
            }
        }
    }

    /// Notes what the system refused in a batch.
    fn outcome(&mut self, applied: Applied, wanted_by: &HashMap<PathBuf, Vec<FaceId>>, known: &[Finding]) {
        let mut unsupported = Vec::new();
        for (path, result) in applied.registered {
            let Err(error) = result else { continue };
            let faces = wanted_by.get(&path).map(Vec::as_slice).unwrap_or_default();
            let state = match error {
                OsError::Unsupported(why) => {
                    unsupported.extend(faces.iter().copied());
                    FaceState::Unsupported(why)
                }
                OsError::Conflict(None) => FaceState::Failed(OsError::Conflict(other_font(known, &path))),
                error => FaceState::Failed(error),
            };
            for &face in faces {
                self.notes.insert(face, state.clone());
            }
        }
        for (path, result) in applied.unregistered {
            let Err(error) = result else { continue };
            if let Some(file) = self.journal.ledger().file(&path) {
                for &face in &file.faces {
                    self.notes.insert(face, FaceState::Failed(error.clone()));
                }
            }
        }
        if !unsupported.is_empty()
            && let Err(e) = self.journal.update(|l| l.intents.retain(|i| !unsupported.contains(&i.face)))
        {
            log::warn!("{e}");
        }
    }

    fn publish(&self) {
        let queue = lock(&self.shared.queue);
        let mut pending: HashSet<FaceId> = self.held.iter().flat_map(|c| c.wanted.iter().copied()).collect();
        let mut all = false;
        let mut folders = Vec::new();
        for request in &queue.requests {
            match request {
                Request::Activate(faces) | Request::Deactivate(faces) => pending.extend(faces.iter().copied()),
                Request::DeactivateAll => all = true,
                Request::DeactivateFolder(folder) => folders.push(folder.as_path()),
                _ => {}
            }
        }
        let faces = self.face_states(&pending, all, &folders);
        *lock(&self.shared.state) = Arc::new(ActivationState {
            generation: next_generation(),
            faces,
            decision: self.decision.clone(),
            refused: self.refused.clone(),
            error: self.error.clone(),
            not_found: self.not_found.clone(),
            paths: self.wanted_paths(),
        });
        drop(queue);
        (self.wake)();
    }

    /// The file of each wanted face: the registered one, the remembered one of an unavailable
    /// folder, or its preferred copy.
    fn wanted_paths(&self) -> HashMap<FaceId, PathBuf> {
        let ledger = self.journal.ledger();
        let mut files: HashMap<FaceId, &Path> = HashMap::new();
        for f in ledger.files.iter().filter(|f| f.state == FileState::Active).chain(&self.withdrawn) {
            for &face in &f.faces {
                files.entry(face).or_insert(&f.path);
            }
        }
        ledger
            .intents
            .iter()
            .filter_map(|i| {
                let path = files.get(&i.face).map(|p| p.to_path_buf()).or_else(|| {
                    let record = self.snapshot.face(i.face)?;
                    self.snapshot.preferred(record).map(|(entry, _)| entry.key.path.clone())
                })?;
                Some((i.face, path))
            })
            .collect()
    }

    /// Every face's state, from the ledger, the notes and what is waiting (`all`: a deactivation
    /// of every face; `folders`: deactivations of the faces in these folders).
    fn face_states(&self, pending: &HashSet<FaceId>, all: bool, folders: &[&Path]) -> HashMap<FaceId, FaceState> {
        let ledger = self.journal.ledger();
        let wanted: HashSet<FaceId> = ledger.intents.iter().map(|i| i.face).collect();
        let registered = registered_faces(ledger);
        let mut pending = pending.clone();
        if !folders.is_empty() {
            let paths = self.wanted_paths();
            pending.extend(folders.iter().flat_map(|folder| in_folder(&paths, folder)));
        }
        let ids: HashSet<FaceId> =
            wanted.iter().chain(&registered).chain(self.notes.keys()).chain(&pending).chain(&self.installed).copied().collect();
        let mut states = HashMap::with_capacity(ids.len());
        for id in ids {
            let (wants, has) = (wanted.contains(&id), registered.contains(&id));
            let note = self.notes.get(&id);
            let state = if pending.contains(&id) || (all && (wants || has)) {
                FaceState::Pending
            } else if note == Some(&FaceState::Installed) || self.installed.contains(&id) {
                FaceState::Installed
            } else if wants && has {
                FaceState::Active
            } else if wants {
                note.cloned().unwrap_or_else(|| self.waiting(id))
            } else if has {
                match note {
                    Some(failed @ FaceState::Failed(_)) => failed.clone(),
                    _ => FaceState::Implied,
                }
            } else {
                note.cloned().unwrap_or(FaceState::Inactive)
            };
            if state != FaceState::Inactive {
                states.insert(id, state);
            }
        }
        states
    }

    /// The state of a wanted face that is not registered and has no note: its file is gone or
    /// offline, or it waits to be registered again.
    fn waiting(&self, face: FaceId) -> FaceState {
        let Some(record) = self.snapshot.face(face) else { return FaceState::Waiting(Waiting::Missing) };
        let offline = self.snapshot.preferred(record).is_some_and(|(entry, _)| self.offline(&entry.key.path));
        if offline { FaceState::Waiting(Waiting::Offline) } else { FaceState::Pending }
    }
}

/// What the worker does next.
enum Next {
    /// Handle this request.
    Request(Request),
    /// Follow the process that manages activation.
    Follow,
    /// Stop; deactivate every face first when `true`.
    Stop(bool),
}

fn refused_text(refused: &Refused) -> String {
    match refused {
        Refused::ReadOnly(why) => why.to_string(),
        Refused::Unsupported(why) => why.clone(),
    }
}

/// The faces in files registered now.
fn registered_faces(ledger: &Ledger) -> HashSet<FaceId> {
    ledger.files.iter().filter(|f| f.state == FileState::Active).flat_map(|f| f.faces.iter().copied()).collect()
}

/// What a file of ours became, as [`Worker::sync`] finds it.
enum Fate {
    /// Unchanged.
    Keep,
    /// Unchanged content with a new stamp.
    Restamp(Stamp),
    /// No intent needs it.
    Unwanted,
    /// Its folder is unavailable.
    Offline,
    /// Gone from the library.
    Gone,
    /// Unchanged, and not registered in the system: register it again as this.
    Lost(NewFile),
    /// Its content changed; the file as read now.
    Changed(Arc<FileEntry>),
}

/// The file a face can be registered from.
enum Reach {
    /// This one.
    File(Arc<FileEntry>),
    /// None of its copies can be reached now.
    Unreachable(Waiting),
    /// It isn't in the library.
    NotInLibrary,
}

/// The faces of `record` that `entry`, its file with new content, still holds (at the same place
/// in the file, with the same PostScript name), as their old and new ids.
fn moved(record: &LedgerFile, entry: &FileEntry) -> Vec<(FaceId, FaceId)> {
    record
        .faces
        .iter()
        .zip(&record.postscript)
        .zip(&entry.faces)
        .filter(|((_, name), new)| new.postscript_name.as_deref().unwrap_or_default() == name.as_str())
        .map(|((old, _), new)| (*old, new.id))
        .collect()
}

/// The integrity of a candidate's file: the library's result for it as read, else the ledger's
/// for its sha256, else checked now and added to `checked`.
fn integrity(ledger: &Ledger, c: &mut Candidate, checked: &mut Vec<(String, Check)>) -> Result<Check, String> {
    if let Some(check) = &c.entry.check {
        return Ok(check.clone());
    }
    let data = std::fs::read(&c.entry.key.path).map_err(|e| format!("the file can't be read: {e}"))?;
    let sha256 = sha256_bytes(&data);
    let cached = ledger.check(&sha256).or_else(|| checked.iter().find(|(s, _)| *s == sha256).map(|(_, check)| check)).cloned();
    let check = match cached {
        Some(check) => check,
        None => {
            // A web font is checked as the plain font it holds; one that can't be unpacked is damaged.
            let check = unpack(data).map_or_else(|_| Check::Damaged(vec![Issue::Unreadable]), |font| craft_font_library::check(&font));
            checked.push((sha256.clone(), check.clone()));
            check
        }
    };
    c.sha256 = Some(sha256);
    Ok(check)
}

/// What the journal records about a file to register.
fn new_file(entry: &FileEntry, sha256: String) -> NewFile {
    NewFile {
        job: FileJob {
            path: entry.key.path.clone(),
            sha256,
            full_names: entry.faces.iter().filter(|f| !f.flags.contains(FaceFlags::INSTANCE)).map(full_name).collect(),
        },
        stamp: entry.key.stamp,
        faces: entry.faces.iter().map(|f| f.id).collect(),
        postscript: entry.faces.iter().map(|f| f.postscript_name.clone().unwrap_or_default()).collect(),
    }
}

/// The face's full name as the system shows it: the family, with the style unless it is regular.
fn full_name(face: &ScannedFace) -> String {
    let style = face.style.trim();
    if style.is_empty() || style.eq_ignore_ascii_case("regular") { face.family.clone() } else { format!("{} {style}", face.family) }
}

/// The other font a finding about the file at `path` names.
fn other_font(known: &[Finding], path: &Path) -> Option<PathBuf> {
    known.iter().filter(|f| f.path == path).find_map(|f| match &f.conflict {
        Conflict::Installed(other) | Conflict::OsShipped(other) => Some(other.path.clone()),
        Conflict::WithInstalled { others, .. } => others.first().map(|o| o.path.clone()),
        Conflict::WithActive(active) => active.first().map(|a| a.path.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(queue: &VecDeque<Request>) -> Vec<(bool, Vec<u128>)> {
        queue
            .iter()
            .map(|r| match r {
                Request::Activate(f) => (true, f.iter().map(|f| f.0).collect()),
                Request::Deactivate(f) => (false, f.iter().map(|f| f.0).collect()),
                _ => panic!("unexpected request"),
            })
            .collect()
    }

    #[test]
    fn toggles_of_one_face_collapse_to_the_last_and_stop_at_other_requests() {
        let mut queue = VecDeque::new();
        push(&mut queue, Request::Activate(vec![FaceId(1), FaceId(2)]));
        push(&mut queue, Request::Deactivate(vec![FaceId(1)]));
        push(&mut queue, Request::Activate(vec![FaceId(1)]));
        assert_eq!(kinds(&queue), vec![(true, vec![2, 1])]);

        push(&mut queue, Request::Deactivate(vec![FaceId(2)]));
        assert_eq!(kinds(&queue), vec![(true, vec![1]), (false, vec![2])]);

        queue.push_back(Request::Reconcile);
        push(&mut queue, Request::Activate(vec![FaceId(2)]));
        assert_eq!(queue.len(), 4, "a request in between keeps the earlier toggle");
    }
}
