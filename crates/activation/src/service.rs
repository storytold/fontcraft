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
use craft_font_library::{Check, FaceFlags, FaceId, FileEntry, Issue, ScannedFace, Snapshot, Stamp, Status, Wake, WebFont, read_file, unpack};

use crate::backend::{FileJob, OsError, OsFonts};
use crate::conflicts::{Answer, Clash, Conflict, Conflicts, Finding, InstalledIndex, Places, choice, classify, generic_choice, version};
use crate::journal::{Applied, Batch, Journal, JournalError, NewFile, Progress, ReadOnly, sha256_bytes, sha256_file};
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
/// of a face replaces the ones of the same face still waiting right before it, except that an
/// activation that names no file leaves a waiting one that does.
#[derive(Clone, Debug)]
pub enum Request {
    /// Make these faces active.
    Activate(Vec<FaceId>),
    /// Make these faces active together, each from the file beside it; one without a file as
    /// [`Request::Activate`] does. A face active from another file changes over once the file asked
    /// for passed its checks, and stays active from the other file when it can't change over: the
    /// file asked for can't be reached or is leaving, a check or the system refuses it, or the other
    /// file stays registered for another face. An inactive face stays inactive when its file is gone
    /// or leaving ([`ActivationState::file_gone`]); when only the file's folder is unavailable, it is
    /// activated from a copy that can be reached or, without one, waits for the folder.
    ActivateFrom(Vec<(FaceId, Option<PathBuf>)>),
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
    /// These files are about to leave their folders, such as for the trash: from now until the next
    /// of these requests, which names every file still leaving, none of them is registered.
    /// [`ActivationState::leaving`] tells when this holds.
    Leaving(Vec<PathBuf>),
}

impl Request {
    /// Whether it changes which fonts are active because the user asked for that. The app sends the
    /// others by itself, to keep up with the library and the system.
    fn by_user(&self) -> bool {
        match self {
            Request::Activate(_)
            | Request::ActivateFrom(_)
            | Request::Deactivate(_)
            | Request::DeactivateAll
            | Request::Resolve(_)
            | Request::DeactivateFolder(_)
            | Request::ForgetMissing
            | Request::RetryActivation
            | Request::RestoreBackup => true,
            Request::Reconcile | Request::LibraryChanged(..) | Request::CheckInstalled | Request::Leaving(_) => false,
        }
    }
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
    /// Why changes could not be saved: those of the user's last request, which stays until their
    /// next one, or else those the worker made by itself, which stays until the next request.
    pub error: Option<String>,
    /// How often the changes of a request of the user's could not be saved, which tells a failure
    /// from an earlier one with the same [`ActivationState::error`].
    pub failures: u64,
    /// Faces the last activation asked for that aren't in the library.
    pub not_found: Vec<FaceId>,
    /// See [`ActivationState::file_gone`].
    file_gone: HashSet<FaceId>,
    /// The file of each wanted face: the one registered for it, or the one it waits for.
    paths: HashMap<FaceId, PathBuf>,
    /// See [`ActivationState::wanted_in`].
    removable: Removable,
    /// The files registered in the system, each with the faces in it.
    registered: HashMap<PathBuf, Vec<FaceId>>,
    /// The worker published this, having read the ledger where it can be read.
    read: bool,
    /// The files of the last [`Request::Leaving`].
    leaving: HashSet<PathBuf>,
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
    /// A face that a changed file waits with, or was refused with, stands for the one it replaced:
    /// the font counts once, and turning the folder off gives up both.
    pub fn wanted_in(&self, folder: &Path) -> Vec<FaceId> {
        self.removable.in_folder(folder)
    }

    /// The file of the wanted `face`: the one registered for it, or the one it waits for; `None`
    /// for a face that isn't wanted.
    pub fn file(&self, face: FaceId) -> Option<&Path> {
        self.paths.get(&face).map(PathBuf::as_path)
    }

    /// Whether `face` was last asked for from a file ([`Request::ActivateFrom`]) that is gone, is
    /// leaving ([`Request::Leaving`]) or no longer holds it, while it wasn't active from another one.
    pub fn file_gone(&self, face: FaceId) -> bool {
        self.file_gone.contains(&face)
    }

    /// The files registered in the system, each with every face in it. The system may be using
    /// each of them; a face in several files can be registered from more than one.
    pub fn registered(&self) -> &HashMap<PathBuf, Vec<FaceId>> {
        &self.registered
    }

    /// Whether [`ActivationState::registered`] is known to name every file we registered: not
    /// before the worker read the ledger, nor while the ledger can't be used or another process
    /// manages activation.
    pub fn knows_registered(&self) -> bool {
        self.read && !matches!(self.refused, Some(Refused::ReadOnly(_)))
    }

    /// Whether the system may be using the file at `path` for us: it is registered, or this
    /// process can't tell ([`ActivationState::knows_registered`]).
    pub fn may_use(&self, path: &Path) -> bool {
        !self.knows_registered() || self.registered.contains_key(path)
    }

    /// The files the worker registers no more, as [`Request::Leaving`] asked.
    pub fn leaving(&self) -> &HashSet<PathBuf> {
        &self.leaving
    }
}

/// The files each face comes from: see [`Worker::known_files`].
type KnownFiles<'a> = HashMap<FaceId, Vec<&'a Path>>;

/// The first of the `known` files of `face` that isn't the one at `path`.
fn other_known_file<'a>(known: &KnownFiles<'a>, face: FaceId, path: &Path) -> Option<&'a Path> {
    known.get(&face)?.iter().copied().find(|file| *file != path)
}

/// The faces that turning off a folder is about ([`Worker::removable_paths`]).
#[derive(Clone, Debug, Default)]
struct Removable {
    /// The file of each.
    paths: HashMap<FaceId, PathBuf>,
    /// Each face a changed file replaced, with the face that stands for it now.
    replaced: HashMap<FaceId, FaceId>,
}

impl Removable {
    /// The faces whose file is in `folder`, but for a replaced face whose new one is among them: the
    /// font counts once, by its new version. Turning the folder off gives up the replaced one too
    /// ([`Worker::stood_for`]).
    fn in_folder(&self, folder: &Path) -> Vec<FaceId> {
        let faces = in_folder(&self.paths, folder);
        let in_it: HashSet<FaceId> = faces.iter().copied().collect();
        faces.into_iter().filter(|face| self.replaced.get(face).is_none_or(|new| !in_it.contains(new))).collect()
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
    /// The installed fonts are being scanned again on a thread of their own.
    rescanning: bool,
    /// Such a scan has ended, and the worker is to read it.
    unread: bool,
    /// [`Journal::changes`] as the last scan of the installed fonts that ended began.
    scanned: u64,
    /// The system's programs are being told that the fonts changed, on a thread of its own.
    telling: bool,
    /// They are to be told, once more if they are being told: the fonts changed since.
    untold: bool,
}

/// The notice to the system's programs that the fonts changed, on a thread of its own: it waits on
/// every window that is slow to answer, and no request waits for it. Dropping it before it is done
/// ends the notice for those that wait for it, however the thread ends.
struct Notice {
    shared: Arc<Shared>,
    done: bool,
}

impl Notice {
    /// Tells the programs until nothing changed since they were last told.
    fn run(mut self, os: &dyn OsFonts) {
        while self.due() {
            os.refresh();
        }
    }

    /// Whether the programs are to be told; ends the notice when not.
    fn due(&mut self) -> bool {
        let mut queue = lock(&self.shared.queue);
        if !std::mem::take(&mut queue.untold) {
            // Under the same lock, so a change made from here on starts a notice of its own.
            queue.telling = false;
            self.done = true;
            self.shared.signal.notify_all();
        }
        queue.telling
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        if !self.done {
            log::warn!("telling the system's programs that the fonts changed failed");
            lock(&self.shared.queue).telling = false;
            self.shared.signal.notify_all();
        }
    }
}

/// A scan of the installed fonts on a thread of its own. Dropping it ends the scan for those that
/// wait for it, however the thread ends.
struct BackgroundScan {
    shared: Arc<Shared>,
    /// [`Journal::changes`] as the scan began.
    began: u64,
    /// The catalog holds the scan.
    done: bool,
}

impl BackgroundScan {
    fn run(mut self, catalog: &Catalog) {
        catalog.rescan();
        self.done = true;
    }
}

impl Drop for BackgroundScan {
    fn drop(&mut self) {
        let mut queue = lock(&self.shared.queue);
        queue.rescanning = false;
        if self.done {
            queue.scanned = self.began;
            queue.unread = true;
        } else {
            log::warn!("a scan of the installed fonts failed; the next check scans again");
        }
        self.shared.signal.notify_all();
    }
}

struct Shared {
    queue: Mutex<Queue>,
    /// Signals a new request, the end of one, and stop.
    signal: Condvar,
    state: Mutex<Arc<ActivationState>>,
    /// How far the system calls of the request being handled have come.
    progress: Mutex<Option<Progress>>,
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
            queue: Mutex::new(Queue {
                requests: VecDeque::new(),
                busy: true,
                stop: false,
                deactivate_on_stop: false,
                rescanning: false,
                unread: false,
                scanned: 0,
                telling: false,
                untold: false,
            }),
            signal: Condvar::new(),
            state: Mutex::new(Arc::new(ActivationState::default())),
            progress: Mutex::new(None),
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
            Request::ActivateFrom(asks) => asks.iter().map(|(face, _)| *face).collect(),
            Request::DeactivateAll => state.faces().filter(|(_, s)| **s != FaceState::Installed).map(|(id, _)| id).collect(),
            Request::DeactivateFolder(folder) => state.wanted_in(folder),
            Request::Resolve(_)
            | Request::Reconcile
            | Request::LibraryChanged(..)
            | Request::ForgetMissing
            | Request::RetryActivation
            | Request::CheckInstalled
            | Request::RestoreBackup
            | Request::Leaving(_) => Vec::new(),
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

    /// How far the system calls of the request being handled have come; `None` when there are
    /// none under way. The state shows the result once it is `None` again.
    pub fn progress(&self) -> Option<Progress> {
        *lock(&self.shared.progress)
    }

    /// Reads [`ActivationService::state`] from another thread.
    pub fn state_reader(&self) -> impl Fn() -> Arc<ActivationState> + Send + Sync + use<> {
        let shared = Arc::clone(&self.shared);
        move || Arc::clone(&lock(&shared.state))
    }

    /// Whether the worker runs: `false` when it could not start or has failed, so no request is
    /// handled any more.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }

    /// Whether the worker has something to do, which stopping it would drop or cut short: a request
    /// that waits or is being handled, and, while it runs, a pass of its own that reads the
    /// installed fonts or follows another instance's changes, which is short.
    pub fn working(&self) -> bool {
        let queue = lock(&self.shared.queue);
        self.is_running() && (queue.busy || !queue.requests.is_empty())
    }

    /// Waits until every queued request is handled and no scan of the installed fonts runs or waits
    /// to be read, and the system's programs are told, at most `timeout`; returns whether it was.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut queue = lock(&self.shared.queue);
        while queue.busy || queue.rescanning || queue.unread || queue.telling || !queue.requests.is_empty() {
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
    let settled = match journal.settle(os) {
        Ok(settled) => settled,
        Err(e) => {
            tell_programs(journal, os);
            return Err(e.to_string());
        }
    };
    let ledger = journal.ledger();
    let batch = Batch {
        unwant: ledger.intents.iter().map(|i| i.face).collect(),
        unregister: ledger.files.iter().filter(|f| f.state == FileState::Active).map(|f| f.path.clone()).collect(),
        ..Batch::default()
    };
    let applied = journal.apply(os, batch);
    tell_programs(journal, os);
    let applied = applied.map_err(|e| e.to_string())?;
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

/// Tells the system's programs that the fonts changed, when that is due.
fn tell_programs(journal: &mut Journal, os: &dyn OsFonts) {
    if journal.take_notice_due() {
        os.refresh();
    }
}

/// Queues `request`. An activation or deactivation takes its faces out of the activations and
/// deactivations waiting right before it, so only the last request for a face runs, and joins the
/// last waiting request when that is of the same kind. An activation that names no file for a face
/// leaves it to a waiting one that does: the user asked for that file. A library change replaces
/// one waiting right before it.
fn push(queue: &mut VecDeque<Request>, mut request: Request) {
    match &mut request {
        Request::Activate(faces) => {
            let named = waiting_by_file(queue);
            faces.retain(|face| !named.contains(face));
        }
        Request::ActivateFrom(asks) => {
            let named = waiting_by_file(queue);
            asks.retain(|(face, file)| file.is_some() || !named.contains(face));
        }
        Request::Deactivate(_) => {}
        Request::LibraryChanged(..) => {
            match queue.back_mut() {
                Some(last @ Request::LibraryChanged(..)) => *last = request,
                _ => queue.push_back(request),
            }
            return;
        }
        _ => {
            queue.push_back(request);
            return;
        }
    }
    let new: HashSet<FaceId> = match &request {
        Request::ActivateFrom(asks) => asks.iter().map(|(face, _)| *face).collect(),
        Request::Activate(faces) | Request::Deactivate(faces) => faces.iter().copied().collect(),
        _ => HashSet::new(),
    };
    if new.is_empty() {
        return;
    }
    for waiting in queue.iter_mut().rev() {
        match waiting {
            Request::Activate(old) | Request::Deactivate(old) => old.retain(|f| !new.contains(f)),
            Request::ActivateFrom(old) => old.retain(|(f, _)| !new.contains(f)),
            _ => break,
        }
    }
    queue.retain(|r| match r {
        Request::Activate(faces) | Request::Deactivate(faces) => !faces.is_empty(),
        Request::ActivateFrom(asks) => !asks.is_empty(),
        _ => true,
    });
    match (queue.back_mut(), request) {
        (Some(Request::Activate(last)), Request::Activate(faces)) | (Some(Request::Deactivate(last)), Request::Deactivate(faces)) => {
            last.extend(faces);
        }
        (Some(Request::ActivateFrom(last)), Request::ActivateFrom(asks)) => last.extend(asks),
        (_, request) => queue.push_back(request),
    }
}

/// Whether the requests waiting in `queue` deactivate every one of `asked`, the faces being
/// activated: the activation is given up then, as nothing of it would stay.
fn given_up(queue: &VecDeque<Request>, asked: &HashSet<FaceId>) -> bool {
    if asked.is_empty() {
        return false;
    }
    let mut off: HashSet<FaceId> = HashSet::new();
    for request in queue {
        match request {
            Request::DeactivateAll => return true,
            Request::Deactivate(faces) => off.extend(faces),
            _ => {}
        }
    }
    asked.is_subset(&off)
}

/// The faces the activations waiting at the end of `queue` ask for from a file they name.
fn waiting_by_file(queue: &VecDeque<Request>) -> HashSet<FaceId> {
    let mut named = HashSet::new();
    for waiting in queue.iter().rev() {
        match waiting {
            Request::ActivateFrom(asks) => named.extend(asks.iter().filter(|(_, file)| file.is_some()).map(|(face, _)| *face)),
            Request::Activate(_) | Request::Deactivate(_) => {}
            _ => break,
        }
    }
    named
}

/// A file whose changed content a check refused, for one wanted face.
struct RefusedChange {
    /// The file as it was refused or, once it changed again, as the library last listed it with a
    /// face that goes with this one.
    entry: Arc<FileEntry>,
    /// The face that stands for the wanted one now.
    face: FaceId,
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
    /// The user asked for this file, so it takes the place of the files its wanted faces are active
    /// from, which stay registered until it is.
    replaces: bool,
    /// The active files the user picked it over: they give way to it, and the faces only they hold
    /// are given up.
    over: Vec<PathBuf>,
}

impl Candidate {
    fn new(entry: Arc<FileEntry>, wanted: Vec<FaceId>) -> Candidate {
        Candidate { entry, wanted, sha256: None, since: None, moves: Vec::new(), rechecked: false, replaces: false, over: Vec::new() }
    }

    /// One whose content changed, for the new faces of `moves`: two old ones can have the same.
    fn moved(entry: Arc<FileEntry>, moves: Vec<(FaceId, FaceId)>) -> Candidate {
        let mut wanted = Vec::new();
        for (_, new) in &moves {
            if !wanted.contains(new) {
                wanted.push(*new);
            }
        }
        Candidate { moves, ..Candidate::new(entry, wanted) }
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
    os: Arc<dyn OsFonts>,
    journal: Journal,
    catalog: Arc<Catalog>,
    index: InstalledIndex,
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
    /// The request being handled is the user's ([`Request::by_user`]).
    by_user: bool,
    /// Why the changes of the user's last request could not be saved.
    error: Option<String>,
    /// Why changes the user didn't ask for could not be saved, until the next request.
    upkeep_error: Option<String>,
    /// See [`ActivationState::failures`].
    failures: u64,
    /// The records of files unregistered while their folder is unavailable, to register again
    /// without checks when they come back unchanged.
    withdrawn: Vec<LedgerFile>,
    /// Wanted faces that wait for a file in an unavailable folder they were asked for from: a
    /// record of `withdrawn` that another wanted face keeps doesn't stand for them, so they have
    /// no part in a change of that file's content.
    apart: HashSet<FaceId>,
    /// The library faces installed in the system.
    installed: HashSet<FaceId>,
    /// The library faces looked up in the installed fonts since they, or the ledger, last changed.
    looked_up: HashSet<FaceId>,
    /// [`Journal::changes`] as faces were last looked up.
    looked_at: u64,
    /// Requested faces of the last activation that aren't in the library.
    not_found: Vec<FaceId>,
    /// See [`ActivationState::file_gone`].
    file_gone: HashSet<FaceId>,
    /// Wanted faces whose file changed to content a check refused: they are tried again once
    /// their face is in the library in another file or version.
    refused_changes: HashMap<FaceId, RefusedChange>,
    /// The version strings of the open decision.
    versions: HashMap<(PathBuf, FaceId), String>,
    /// The faces of the activation being handled, while it can still be given up ([`given_up`]).
    asked: HashSet<FaceId>,
    /// The files of the last [`Request::Leaving`].
    leaving: HashSet<PathBuf>,
}

impl Worker {
    fn new(config: Config, wake: Wake, shared: Arc<Shared>) -> Worker {
        let Config { dir, os, catalog, places, link_dir, snapshot } = config;
        Worker {
            shared,
            wake,
            os: Arc::from(os),
            journal: Journal::open(dir),
            catalog: Arc::new(catalog),
            index: InstalledIndex::new(places),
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
            by_user: false,
            error: None,
            upkeep_error: None,
            failures: 0,
            withdrawn: Vec::new(),
            apart: HashSet::new(),
            installed: HashSet::new(),
            looked_up: HashSet::new(),
            looked_at: 0,
            not_found: Vec::new(),
            file_gone: HashSet::new(),
            refused_changes: HashMap::new(),
            versions: HashMap::new(),
            asked: HashSet::new(),
            leaving: HashSet::new(),
        }
    }

    fn run(mut self) {
        let writable = self.writable();
        if writable {
            self.settle();
        }
        self.publish();
        self.check_installed_now();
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
                    if std::mem::take(&mut queue.unread) {
                        queue.busy = true;
                        break Next::Scanned;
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
                    if timed_out && !queue.stop && !queue.unread && queue.requests.is_empty() {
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
                    self.wait_for_notice();
                    return;
                }
                Next::Follow => {
                    if self.follow() {
                        self.publish();
                        self.refresh_system();
                    }
                }
                // Read, and not checked for fonts changed since: a folder that keeps changing would
                // have one scan follow the other.
                Next::Scanned => {
                    self.read_installed();
                    self.publish();
                    self.refresh_system();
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
        let known = self.journal.knows_ledger();
        if self.journal.take_over() {
            if self.writable() {
                self.settle();
                self.sync(true);
                self.prune();
            }
        } else if !self.journal.reload_if_changed() {
            return false;
        }
        if !known {
            // No face was looked up without the ledger.
            self.check_installed();
        }
        true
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
        self.by_user = request.by_user();
        if self.by_user {
            self.error = None;
        }
        self.upkeep_error = None;
        match request {
            Request::LibraryChanged(snapshot, status) => {
                self.snapshot = snapshot;
                self.status = status;
                self.check_installed();
                if self.writable() {
                    self.sync(false);
                }
            }
            Request::RestoreBackup => self.restore_backup(),
            Request::CheckInstalled => self.check_installed(),
            Request::Leaving(files) => self.leaving = files.into_iter().collect(),
            _ if !self.writable() => log::info!("activation is refused: {:?}", self.refused),
            Request::Activate(faces) => self.activate_asked(faces.into_iter().map(|face| (face, None)).collect()),
            Request::ActivateFrom(asks) => self.activate_asked(asks),
            Request::Deactivate(faces) => {
                self.not_found.retain(|f| !faces.contains(f));
                self.file_gone.retain(|f| !faces.contains(f));
                self.deactivate(&faces);
            }
            Request::DeactivateAll => {
                self.not_found.clear();
                self.file_gone.clear();
                self.deactivate_all();
            }
            Request::DeactivateFolder(folder) => {
                let faces = self.removable_paths().in_folder(&folder);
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
        self.by_user = false;
    }

    /// Notes that changes could not be saved, and why.
    fn fail(&mut self, why: String) {
        if self.by_user {
            self.failures += 1;
            self.error = Some(why);
        } else {
            self.upkeep_error = Some(why);
        }
    }

    /// Replaces an unusable ledger with its backup, then brings the system in line with it.
    fn restore_backup(&mut self) {
        if !matches!(self.journal.read_only(), Some(ReadOnly::Ledger(_))) {
            return;
        }
        if let Err(why) = self.journal.restore_backup() {
            self.fail(why.to_string());
        }
        if self.writable() {
            self.settle();
            // As at start: no face was looked up without the ledger.
            self.check_installed_now();
            self.sync(true);
            self.prune();
        }
    }

    /// Activates the faces the user asked for, unless they are deactivated again before the system is
    /// changed ([`given_up`]).
    fn activate_asked(&mut self, asks: Vec<(FaceId, Option<PathBuf>)>) {
        self.asked = asks.iter().map(|(face, _)| *face).collect();
        self.not_found = self.activate(asks, Vec::new());
        self.asked.clear();
    }

    /// Whether the activation being handled is to be given up ([`given_up`]).
    fn gives_up(&self) -> bool {
        given_up(&lock(&self.shared.queue).requests, &self.asked)
    }

    /// Activates the faces of `asks`, each from the file it names or, without one, from its first
    /// usable copy, and registers `extra` (files read again) for their wanted faces. Returns the
    /// faces asked for that aren't in the library. Nothing is done when it is given up while a scan of
    /// the installed fonts runs ([`Worker::wait_for_scan`]) or while the files are read.
    fn activate(&mut self, asks: Vec<(FaceId, Option<PathBuf>)>, extra: Vec<Candidate>) -> Vec<FaceId> {
        if !self.check_installed_now() {
            return Vec::new();
        }
        let ledger = self.journal.ledger();
        let registered = registered_faces(ledger);
        let mut seen = HashSet::new();
        let mut want = Vec::new();
        let mut unwant = Vec::new();
        let mut not_found = Vec::new();
        let mut candidates: Vec<Candidate> = extra;
        let mut unasked = false;
        let mut gone = Vec::new();
        // Files asked for that are registered already.
        let mut there: Vec<Candidate> = Vec::new();
        for (face, file) in asks {
            if !seen.insert(face) {
                continue;
            }
            self.notes.remove(&face);
            self.file_gone.remove(&face);
            self.apart.remove(&face);
            let active = registered.contains(&face);
            if file.is_some() {
                // The file named now is the one the user wants, not one that waits for an answer.
                for c in self.held.iter_mut().filter(|c| Some(&c.entry.key.path) != file.as_ref()) {
                    let before = c.wanted.len();
                    c.wanted.retain(|w| *w != face);
                    unasked |= c.wanted.len() != before;
                    unwant.extend(c.moves.iter().filter(|(old, new)| *new == face && *old != face).map(|(old, _)| *old));
                    c.moves.retain(|(_, new)| *new != face);
                }
            }
            if active {
                want.push(face);
                let Some(path) = &file else { continue };
                let from: Vec<&LedgerFile> = ledger.files.iter().filter(|f| f.state == FileState::Active && f.faces.contains(&face)).collect();
                if let Some(f) = from.iter().find(|f| f.path == *path) {
                    // It is active from another file too, as this one is registered for another face:
                    // that one gives way, if this one is still what was registered.
                    if from.len() > 1
                        && let Reach::File(entry) = self.asked_file(face, path)
                        && entry.key.stamp == f.stamp
                    {
                        match there.iter_mut().find(|c| c.entry.key.path == *path) {
                            Some(c) => c.wanted.push(face),
                            None => there.push(Candidate { replaces: true, sha256: Some(f.sha256.clone()), ..Candidate::new(entry, vec![face]) }),
                        }
                    }
                    continue;
                }
            } else if self.installed.contains(&face) {
                self.notes.insert(face, FaceState::Installed);
                unwant.push(face);
                continue;
            }
            let mut away = false;
            let reach = match &file {
                Some(path) => match self.asked_file(face, path) {
                    Reach::File(entry) => Reach::File(entry),
                    // The file isn't gone: the face is active from a copy that can be reached, as any
                    // wanted face is, or waits.
                    Reach::Unreachable(Waiting::Offline) if !active => {
                        away = true;
                        match self.usable_copy(face) {
                            Reach::File(entry) => Reach::File(entry),
                            Reach::Unreachable(_) | Reach::NotInLibrary => Reach::Unreachable(Waiting::Offline),
                        }
                    }
                    Reach::Unreachable(_) | Reach::NotInLibrary => {
                        log::info!("face {face} can't be activated from {}: the file can't be reached or is leaving", path.display());
                        if !active {
                            gone.push(face);
                        }
                        continue;
                    }
                },
                None if self.held.iter().any(|c| c.wanted.contains(&face)) => continue,
                None => self.usable_copy(face),
            };
            if away {
                // A request for an unavailable file replaces the earlier one: the face is no longer
                // tied to the records of the other files that are unavailable, which would give it a
                // part in their change. A record is dropped unless another wanted face needs it.
                let mut kept = false;
                self.withdrawn.retain(|f| {
                    if !f.faces.contains(&face) || Some(&f.path) == file.as_ref() {
                        return true;
                    }
                    let needed = f.faces.iter().any(|x| *x != face && ledger.wants(*x));
                    kept |= needed;
                    needed
                });
                if kept {
                    self.apart.insert(face);
                }
            }
            let entry = match reach {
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
            let named = file.as_ref() == Some(path);
            if let Some(held) = self.held.iter_mut().find(|c| c.entry.key.path == *path) {
                if !held.wanted.contains(&face) {
                    held.wanted.push(face);
                }
                held.replaces |= named;
                continue;
            }
            match candidates.iter_mut().find(|c| c.entry.key.path == *path) {
                Some(c) => {
                    c.wanted.push(face);
                    c.replaces |= named;
                }
                None => candidates.push(Candidate { replaces: named, ..Candidate::new(entry, vec![face]) }),
            }
        }

        self.note_gone(gone);

        let mut checked = Vec::new();
        let mut damaged = Vec::new();
        let mut sound = Vec::new();
        for mut c in candidates {
            // Reading a file takes long on a slow drive. A decision whose files changed above has to
            // be brought up to date below.
            if !unasked && self.gives_up() {
                return Vec::new();
            }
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

        if !unasked && self.gives_up() {
            return Vec::new();
        }
        // From here on the files that wait for an answer change too, so the request is finished.
        self.asked.clear();
        let mut sorted = Sorted::default();
        if !sound.is_empty() || unasked {
            sound.extend(std::mem::take(&mut self.held).into_iter().filter(|c| !c.wanted.is_empty()));
            sorted = self.sort(sound);
            self.open_decision(std::mem::take(&mut sorted.held), std::mem::take(&mut sorted.conflicts), damaged);
        }
        unwant.extend(sorted.unwant);
        // Checked, and asked about, as they were registered.
        sorted.go.extend(there);
        self.apply(sorted.go, want, unwant, Vec::new(), &sorted.known);
        not_found
    }

    /// Notes that the file each of `faces`, which aren't active, was asked for from is gone. One
    /// wanted since before stays wanted, and waits for a file.
    fn note_gone(&mut self, faces: Vec<FaceId>) {
        for face in faces {
            if self.journal.ledger().wants(face) {
                self.notes.insert(face, FaceState::Waiting(Waiting::Missing));
            }
            self.file_gone.insert(face);
        }
    }

    /// Notes `state` for the faces of `c`, a file that won't be registered, and unwants them,
    /// except faces active from another file, which stay as they are, and faces a change of its
    /// content moved: those stay wanted, refused, until their file changes again.
    fn refuse(&mut self, c: &Candidate, state: &FaceState, unwant: &mut Vec<FaceId>) {
        let old: HashMap<FaceId, FaceId> = c.moves.iter().copied().collect();
        let registered = registered_faces(self.journal.ledger());
        for face in c.wanted.iter().copied().filter(|face| !registered.contains(face)) {
            self.notes.insert(face, state.clone());
            if !old.contains_key(&face) {
                unwant.push(face);
            }
        }
        for (face, new) in old {
            self.notes.insert(face, state.clone());
            self.refused_changes.insert(face, RefusedChange { entry: Arc::clone(&c.entry), face: new });
        }
    }

    /// Runs the conflict check over `candidates`: requested faces that are installed or would
    /// shadow a font the system ships leave them, and the rest either go ahead or wait for the user.
    /// Every candidate is dropped when every face is to be deactivated while a scan of the installed
    /// fonts runs ([`Worker::wait_for_scan`]).
    fn sort(&mut self, mut candidates: Vec<Candidate>) -> Sorted {
        let mut sorted = Sorted::default();
        if !self.check_installed_now() {
            return sorted;
        }
        let registered = registered_faces(self.journal.ledger());
        let found = classify(candidates.iter().map(|c| &*c.entry), &mut self.index, self.journal.ledger(), self.link_dir.as_deref());

        let mut out: HashSet<PathBuf> = HashSet::new();
        for c in &mut candidates {
            let path = &c.entry.key.path;
            let mut shipped = None;
            for finding in found.faces.iter().filter(|f| f.path == *path) {
                match &finding.conflict {
                    Conflict::Installed(_) if c.wanted.contains(&finding.face) => {
                        c.wanted.retain(|w| *w != finding.face);
                        // One active from another file stays so.
                        if !registered.contains(&finding.face) {
                            self.notes.insert(finding.face, FaceState::Installed);
                            sorted.unwant.push(finding.face);
                        }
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
    /// about them changed. What the request did before shows first, as the check may scan the
    /// installed fonts.
    fn hold_again(&mut self, mut held: Vec<Candidate>) {
        self.held.append(&mut held);
        self.publish();
        let held = std::mem::take(&mut self.held);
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
        let mut unwant = Vec::new();
        let registered = registered_faces(self.journal.ledger());
        for c in eligible {
            let path = &c.entry.key.path;
            // A file that is leaving is not registered, so picking it counts for nothing.
            let mut ok = !self.leaving.contains(path);
            let mut file_choices = Vec::new();
            let mut over = Vec::new();
            let findings: Vec<&Finding> = decision.conflicts.faces.iter().filter(|f| f.path == *path).collect();
            for &f in &findings {
                match (&f.conflict, answer(f)) {
                    (Conflict::WithInstalled { others, generic, .. }, Some(Answer::ActivateAnyway)) => {
                        file_choices.extend(others.iter().filter_map(|other| choice(f.face, other)));
                        file_choices.extend(generic.as_deref().map(|name| generic_choice(f.face, name)));
                    }
                    (Conflict::WithActive(active), Some(Answer::UseThis)) => over.extend(active.iter().map(|a| a.path.clone())),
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
                go.push(Candidate { over, ..c });
            } else {
                unwant.extend(c.old_faces());
                // A face active from another file stays so.
                unwant.extend(c.wanted.into_iter().filter(|face| !registered.contains(face)));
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
        self.apply(go, Vec::new(), unwant, Vec::new(), &known);
        if !rest.is_empty() {
            self.hold_again(rest);
        }
    }

    fn deactivate(&mut self, faces: &[FaceId]) {
        let faces: HashSet<FaceId> = faces.iter().copied().collect();
        let faces: HashSet<FaceId> = self.stood_for(&faces).into_iter().chain(faces).collect();
        self.notes.retain(|face, state| !faces.contains(face) || *state == FaceState::Installed);
        let mut held_changed = false;
        for c in &mut self.held {
            let before = c.wanted.len();
            let gone: HashSet<FaceId> = c.moves.iter().filter(|(old, _)| faces.contains(old)).map(|(_, new)| *new).collect();
            c.moves.retain(|(old, new)| !faces.contains(old) && !faces.contains(new));
            // Another face asked for can have the same new one.
            c.wanted.retain(|w| !faces.contains(w) && (!gone.contains(w) || c.moves.iter().any(|(_, new)| new == w)));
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

    /// The wanted faces that those of `faces` replaced in a changed file: they would come back with
    /// the file's earlier content.
    fn stood_for(&self, faces: &HashSet<FaceId>) -> Vec<FaceId> {
        self.replaced_faces(&self.known_files()).filter(|(_, new, _)| faces.contains(new)).map(|(old, ..)| old).collect()
    }

    /// Whether `face` is on from another one of the `known` files than the one at `path`, or waits
    /// for one or for an unavailable folder.
    fn on_from_another(&self, known: &KnownFiles<'_>, face: FaceId, path: &Path) -> bool {
        self.waits_offline(face) || other_known_file(known, face, path).is_some()
    }

    fn waits_offline(&self, face: FaceId) -> bool {
        self.notes.get(&face) == Some(&FaceState::Waiting(Waiting::Offline))
    }

    /// The other file that `face` is on from, or waits for: see [`Worker::on_from_another`].
    fn other_file(&self, known: &KnownFiles<'_>, face: FaceId, path: &Path) -> Option<PathBuf> {
        let other = other_known_file(known, face, path).map(Path::to_path_buf);
        other.or_else(|| self.preferred_file(face).filter(|_| self.waits_offline(face)))
    }

    fn preferred_file(&self, face: FaceId) -> Option<PathBuf> {
        let record = self.snapshot.face(face)?;
        self.snapshot.preferred(record).map(|(entry, _)| entry.key.path.clone())
    }

    /// Those of [`Worker::changed_faces`] whose earlier face isn't on from another file.
    fn replaced_faces<'a>(&'a self, known: &KnownFiles<'a>) -> impl Iterator<Item = (FaceId, FaceId, &'a Path)> {
        self.changed_faces().filter(|(old, _, path)| !self.on_from_another(known, *old, path))
    }

    /// Each wanted face whose file changed and waits or was refused, with the face now in its
    /// place and the file.
    fn changed_faces(&self) -> impl Iterator<Item = (FaceId, FaceId, &Path)> {
        let held = self.held.iter().flat_map(|c| c.moves.iter().map(|&(old, new)| (old, new, c.entry.key.path.as_path())));
        // A refused change is kept until the next look at its file, also once the face is off.
        let refused = self.refused_changes.iter().filter(|(old, _)| self.journal.ledger().wants(**old));
        held.chain(refused.map(|(&old, refused)| (old, refused.face, refused.entry.key.path.as_path())))
    }

    fn deactivate_all(&mut self) {
        self.notes.retain(|_, state| *state == FaceState::Installed);
        self.withdrawn.clear();
        self.apart.clear();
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
    /// The record of an unchanged file takes the faces the library lists in it that it lacks: the
    /// system has the whole file. Then every wanted face that isn't registered is activated, except
    /// those that wait for the user or that a check or the system refused.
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
        let mut relist: Vec<NewFile> = Vec::new();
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
            // An entry read from the content the record names tells which faces that has.
            let unchanged = match &fate {
                Fate::Keep => Some(f.stamp),
                Fate::Restamp(stamp) => Some(*stamp),
                _ => None,
            };
            if let Some(entry) = listed.get(f.path.as_path())
                && Some(entry.key.stamp) == unchanged
                && entry.faces.len() > f.faces.len()
            {
                let now = new_file(entry, f.sha256.clone());
                if f.lacks(&now.faces) {
                    relist.push(now);
                }
            }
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
                // Its faces look for another copy.
                Fate::Changed(_) if self.leaving.contains(path) => {}
                Fate::Changed(entry) => {
                    // A face asked for from another unavailable file has no part in this change.
                    let moves: Vec<(FaceId, FaceId)> =
                        moved(f, &entry).into_iter().filter(|(old, _)| wanted.contains(old) && !self.apart.contains(old)).collect();
                    if !moves.is_empty() {
                        changed.push(Candidate::moved(entry, moves));
                    }
                }
            }
        }
        // A changed file is unregistered below, and activated again after a check against the
        // installed fonts; stopping between the two would lose track of its faces.
        if !changed.is_empty() && !self.wait_for_scan() {
            return;
        }
        self.withdrawn = withdrawn;
        let withdrawn = &self.withdrawn;
        self.apart.retain(|face| wanted.contains(face) && withdrawn.iter().any(|f| f.faces.contains(face)));

        if !(restamp.is_empty() && relist.is_empty())
            && let Err(e) = self.journal.update(|l| {
                for (path, stamp) in restamp {
                    if let Some(f) = l.files.iter_mut().find(|f| f.path == path && f.state == FileState::Active) {
                        f.stamp = stamp;
                    }
                }
                for now in relist {
                    if let Some(f) = l.files.iter_mut().find(|f| f.path == now.job.path && f.state == FileState::Active) {
                        (f.faces, f.postscript) = (now.faces, now.postscript);
                    }
                }
            })
        {
            log::warn!("{e}");
        }
        self.write(batch, &wanted_by, &[]);

        let ledger = self.journal.ledger();
        let registered = registered_faces(ledger);
        // A face whose changed file is back waits for that file's checks now, not for its folder.
        let replaced: HashSet<FaceId> = changed.iter().flat_map(Candidate::old_faces).collect();
        let waits = |face: &FaceId| ledger.wants(*face) && !registered.contains(face) && !replaced.contains(face);
        self.notes.retain(|face, state| !matches!(state, FaceState::Waiting(_)) || waits(face));
        let snapshot = &self.snapshot;
        let notes = &mut self.notes;
        self.refused_changes.retain(|face, refused| {
            if !ledger.wants(*face) || registered.contains(face) {
                return false;
            }
            let now = snapshot.face(*face).and_then(|record| snapshot.preferred(record)).map(|(entry, _)| &entry.key);
            let again = now.is_some_and(|key| *key != refused.entry.key);
            if again {
                notes.remove(face);
            } else if let Some(entry) = snapshot.files.iter().find(|e| e.key.path == refused.entry.key.path)
                && let Some(new) = held_in(entry, &refused.entry, refused.face)
            {
                // The file may have changed once more since it was refused.
                *refused = RefusedChange { entry: Arc::clone(entry), face: new };
            }
            !again
        });
        let held: HashSet<FaceId> = self.held.iter().flat_map(|c| c.wanted.iter().chain(c.moves.iter().map(|(old, _)| old)).copied()).collect();
        let checking: HashSet<FaceId> = changed.iter().flat_map(|c: &Candidate| c.wanted.iter().copied().chain(c.old_faces())).collect();
        let retry = |face: &FaceId| matches!(self.notes.get(face), None | Some(FaceState::Waiting(_)));
        let missing: Vec<FaceId> = ledger
            .intents
            .iter()
            .map(|i| i.face)
            .filter(|f| !registered.contains(f) && !held.contains(f) && !checking.contains(f) && retry(f))
            .collect();
        // A face whose file can't be reached is only noted: activating it would wait for a scan of
        // the installed fonts, at every change of the library.
        let mut todo = Vec::new();
        for face in missing {
            match self.usable_copy(face) {
                _ if self.installed.contains(&face) => todo.push((face, None)),
                Reach::File(_) => todo.push((face, None)),
                Reach::NotInLibrary => {
                    self.notes.remove(&face);
                }
                Reach::Unreachable(waiting) => {
                    self.notes.insert(face, FaceState::Waiting(waiting));
                }
            }
        }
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
        // A registration that names a file which is not there (an unpacked web font in a folder
        // that was moved or removed) loads nothing, whatever the system lists. A file that can't be
        // checked is taken as there.
        let file_gone = || matches!(f.artifact.file().try_exists(), Ok(false));
        if !registered || (thorough && !(self.os.is_registered(&f.artifact) && !file_gone())) {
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

    /// Finds the library faces that are installed, for a request that doesn't depend on it: with
    /// the last scan while that holds, and with a new one, on a thread of its own, when the
    /// installed fonts changed since. The request waits for no scan, and a deactivation queued after
    /// it shows before one ends.
    fn check_installed(&mut self) {
        self.read_installed();
        let running = lock(&self.shared.queue).rescanning;
        if !running && self.catalog.installed_fonts_changed() {
            self.rescan_in_background();
        }
    }

    /// Finds the library faces that are installed now, for activation, which checks against them:
    /// waits for a scan under way, and for a new one when the last one no longer holds. Returns
    /// `false`, with nothing done, when the wait is given up ([`Worker::wait_for_scan`]).
    fn check_installed_now(&mut self) -> bool {
        if !self.wait_for_scan() {
            return false;
        }
        if !self.scan_holds() || self.catalog.installed_fonts_changed() {
            self.rescan_in_background();
            if !self.wait_for_scan() {
                return false;
            }
            // It is read right here.
            lock(&self.shared.queue).unread = false;
        }
        self.read_installed();
        true
    }

    /// Finds the library faces that are installed by the last scan, looking up only faces not
    /// looked up since the installed fonts or our registrations last changed. Every refresh of the
    /// index goes through here: a change it reports, or one of [`Journal::changes`], is what clears
    /// the faces found installed before.
    ///
    /// The scan lists the files we registered too, which the ledger tells from the installed ones.
    /// So the ledger is read first: another window lists a file in it before it registers the file.
    /// Nothing is looked up while the ledger can't be used ([`Journal::knows_ledger`]).
    /// A scan that doesn't hold ([`Worker::scan_holds`]) is not read, and a new one is started,
    /// whose end asks for this again.
    fn read_installed(&mut self) {
        self.writable();
        let snapshot = Arc::clone(&self.snapshot);
        self.installed.retain(|id| snapshot.face(*id).is_some());
        self.looked_up.retain(|id| snapshot.face(*id).is_some());
        if !self.journal.knows_ledger() {
            return;
        }
        if !self.scan_holds() {
            self.rescan_in_background();
            return;
        }
        let relisted = self.index.refresh(&self.catalog);
        if relisted || self.looked_at != self.journal.changes() {
            self.looked_at = self.journal.changes();
            self.installed.clear();
            self.looked_up.clear();
            // A face a conflict check found installed is looked up again with the others.
            self.notes.retain(|_, state| *state != FaceState::Installed);
        }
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

    /// Whether the last scan of the installed fonts can be used: none runs, and none of our files
    /// was registered or unregistered since it began. A scan lists the files that were registered
    /// as it began, and one we unregistered since would pass for an installed font.
    fn scan_holds(&self) -> bool {
        let queue = lock(&self.shared.queue);
        !queue.rescanning && queue.scanned == self.journal.changes()
    }

    /// Waits until no scan runs. Returns `false` when what waits for it is given up first: the
    /// activation's faces are deactivated again ([`given_up`]), or every face is, as the
    /// app quits: a scan can hang on a drive or a font service that doesn't answer. A worker that is
    /// only to stop finishes its request; [`STOP_WAIT`] limits how long the app waits for that.
    fn wait_for_scan(&self) -> bool {
        let mut queue = lock(&self.shared.queue);
        while queue.rescanning {
            if queue.deactivate_on_stop || given_up(&queue.requests, &self.asked) {
                return false;
            }
            queue = self.shared.signal.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
        true
    }

    fn scan(&self) {
        self.catalog.rescan();
        lock(&self.shared.queue).scanned = self.journal.changes();
    }

    /// Scans the installed fonts again on a thread of their own, unless a scan runs; its end has
    /// the worker read it. A scan reads every installed font's file stamps and asks the font
    /// service: seconds on a system with thousands of fonts.
    fn rescan_in_background(&self) {
        {
            let mut queue = lock(&self.shared.queue);
            if queue.rescanning {
                return;
            }
            queue.rescanning = true;
        }
        let scan = BackgroundScan { shared: Arc::clone(&self.shared), began: self.journal.changes(), done: false };
        let catalog = Arc::clone(&self.catalog);
        let spawned = std::thread::Builder::new().name("activation-rescan".into()).spawn(move || scan.run(&catalog));
        // Without a thread the scan was dropped, which ended it.
        if let Err(e) = spawned {
            log::warn!("the installed fonts are scanned in the request: no thread for it ({e})");
            self.scan();
            lock(&self.shared.queue).unread = true;
        }
    }

    /// Tells the system's programs that the fonts changed, once a batch changed them: after the
    /// new state is published, and on a thread of its own ([`Notice`]).
    fn refresh_system(&mut self) {
        if !self.journal.take_notice_due() {
            return;
        }
        {
            let mut queue = lock(&self.shared.queue);
            queue.untold = true;
            if queue.telling {
                return;
            }
            queue.telling = true;
        }
        let notice = Notice { shared: Arc::clone(&self.shared), done: false };
        let os = Arc::clone(&self.os);
        // Without a thread the notice was dropped, which ended it.
        if let Err(e) = std::thread::Builder::new().name("activation-notice".into()).spawn(move || notice.run(&*os)) {
            log::warn!("the system's programs are told by the worker: no thread for it ({e})");
            lock(&self.shared.queue).untold = false;
            self.os.refresh();
        }
    }

    /// Waits until the system's programs are told, before the worker stops: the notice would end
    /// with the app.
    fn wait_for_notice(&self) {
        let mut queue = lock(&self.shared.queue);
        while queue.telling {
            queue = self.shared.signal.wait(queue).unwrap_or_else(PoisonError::into_inner);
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

    /// The file to register for `face`: its first copy that is reachable, still holds it and is
    /// not leaving. A face whose every copy is leaving is as good as gone from the library.
    fn usable_copy(&self, face: FaceId) -> Reach {
        let Some(record) = self.snapshot.face(face) else { return Reach::NotInLibrary };
        let mut offline = false;
        let mut staying = false;
        for entry in self.snapshot.copies(record).iter().filter_map(|copy| self.snapshot.files.get(copy.file as usize)) {
            let path = &entry.key.path;
            if self.leaving.contains(path) {
                continue;
            }
            staying = true;
            if self.offline(path) {
                offline = true;
                continue;
            }
            match Stamp::at(path) {
                Some(stamp) => {
                    if let Some(entry) = as_it_is(path, stamp, Some(entry), face) {
                        return Reach::File(entry);
                    }
                }
                None => offline |= self.root_gone(path),
            }
        }
        if !staying {
            return Reach::NotInLibrary;
        }
        Reach::Unreachable(if offline { Waiting::Offline } else { Waiting::Missing })
    }

    /// The file at `path`, asked for `face`: offline while its folder is unavailable, and missing
    /// when it is leaving, gone or doesn't hold the face.
    fn asked_file(&self, face: FaceId, path: &Path) -> Reach {
        if self.leaving.contains(path) {
            return Reach::Unreachable(Waiting::Missing);
        }
        if self.offline(path) {
            return Reach::Unreachable(Waiting::Offline);
        }
        let Some(stamp) = Stamp::at(path) else {
            return Reach::Unreachable(if self.root_gone(path) { Waiting::Offline } else { Waiting::Missing });
        };
        let copies = self.snapshot.face(face).map(|record| self.snapshot.copies(record).iter().chain(self.snapshot.hidden_copies(record)));
        let listed = copies.into_iter().flatten().filter_map(|copy| self.snapshot.files.get(copy.file as usize)).find(|e| e.key.path == path);
        as_it_is(path, stamp, listed, face).map_or(Reach::Unreachable(Waiting::Missing), Reach::File)
    }

    /// Writes one batch: registers `go` for their wanted faces, wants `want`, unwants `unwant`
    /// and unregisters `unregister`. `known` names the other font when the system reports a
    /// conflict without one.
    ///
    /// A file is registered only as it was checked: one whose stamp changed since is read again and
    /// goes through the checks once more. A file that is leaving is not registered. A file registered
    /// for faces its content change moved takes the intents of the faces they stand for.
    ///
    /// An active file gives way to another ([`Candidate::replaces`], [`Candidate::over`]) only in a
    /// batch that registers the other one, or while that is registered already. When the system
    /// refuses the other one, the file is registered again and its faces stay wanted
    /// ([`Worker::put_back`]).
    fn apply(&mut self, go: Vec<Candidate>, mut want: Vec<FaceId>, mut unwant: Vec<FaceId>, mut unregister: Vec<PathBuf>, known: &[Finding]) {
        let mut register = Vec::new();
        let mut wanted_by: HashMap<PathBuf, Vec<FaceId>> = HashMap::new();
        let mut replacing: HashSet<PathBuf> = HashSet::new();
        let mut over: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        let mut changed = Vec::new();
        for c in go {
            let path = &c.entry.key.path;
            if self.leaving.contains(path) {
                continue;
            }
            let as_checked = || Stamp::at(path) == Some(c.entry.key.stamp);
            if !as_checked() {
                changed.push(c);
                continue;
            }
            let Some(sha256) = c.sha256.clone().or_else(|| sha256_file(path)) else {
                let registered = registered_faces(self.journal.ledger());
                for face in c.wanted.iter().copied().filter(|face| !registered.contains(face)) {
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
            if c.replaces {
                replacing.insert(path.clone());
            }
            if !c.over.is_empty() {
                over.insert(path.clone(), c.over);
            }
            wanted_by.insert(path.clone(), c.wanted);
        }
        let ledger = self.journal.ledger();
        let needed = |face: FaceId| want.contains(&face) || (ledger.wants(face) && !unwant.contains(&face));
        let (gave_way, given_up) = make_way(ledger, &mut register, &wanted_by, &replacing, &over, needed);
        unwant.extend(given_up);
        unregister.extend(gave_way.iter().map(|g| g.file.path.clone()));
        self.write(Batch { want, unwant, unregister, register }, &wanted_by, known);
        self.put_back(gave_way);
        if !changed.is_empty() {
            self.check_again(changed);
        }
    }

    /// Takes back what files gave way for when the system refused the files that were to take their
    /// place: the faces that were wanted from each are wanted, and it is registered again, as it was,
    /// where one of them is left without a file. One that is leaving, or that changed, stays out, and
    /// its faces wait. A file stays given up once one of the files the user picked over it is
    /// registered.
    fn put_back(&mut self, gave_way: Vec<GaveWay>) {
        let ledger = self.journal.ledger();
        let registered = registered_faces(ledger);
        let mut batch = Batch::default();
        let mut wanted_by: HashMap<PathBuf, Vec<FaceId>> = HashMap::new();
        for GaveWay { file, faces, picked } in gave_way {
            if ledger.files.iter().any(|f| f.state == FileState::Active && picked.contains(&f.path)) {
                continue;
            }
            batch.want.extend(faces.iter().copied());
            let left: Vec<FaceId> = faces.into_iter().filter(|face| !registered.contains(face)).collect();
            if let Some(&first) = left.first()
                && let Reach::File(entry) = self.asked_file(first, &file.path)
                && entry.key.stamp == file.stamp
            {
                batch.register.push(new_file(&entry, file.sha256));
                wanted_by.insert(file.path, left);
            }
        }
        self.write(batch, &wanted_by, &[]);
        let registered = registered_faces(self.journal.ledger());
        for face in wanted_by.values().flatten().copied().filter(|face| registered.contains(face)) {
            self.notes.remove(&face);
        }
    }

    /// Reads the files of `changed`, whose content changed after their checks, and activates their
    /// faces again: a face the new content still holds ([`pairs`]) is checked in it, any other is
    /// looked up anew. A file the user asked for by name is used only for the faces asked for.
    fn check_again(&mut self, changed: Vec<Candidate>) {
        let mut fresh = Vec::new();
        let mut lost = Vec::new();
        for c in changed {
            let path = &c.entry.key.path;
            log::info!("{} changed while it was checked; checking it again", path.display());
            // Each face with the face it was asked as; two can have been asked as one.
            let mut asked = c.moves.clone();
            asked.extend(c.wanted.iter().filter(|face| !c.moves.iter().any(|(_, new)| new == *face)).map(|&face| (face, face)));
            let entry = if c.rechecked { None } else { read_file(path) };
            if c.replaces && !c.rechecked {
                let (held, gone): (Vec<FaceId>, Vec<FaceId>) =
                    c.wanted.iter().copied().partition(|face| entry.as_ref().is_some_and(|e| e.faces.iter().any(|f| f.id == *face)));
                let registered = registered_faces(self.journal.ledger());
                let gone: Vec<FaceId> = gone.into_iter().filter(|face| !registered.contains(face)).collect();
                if self.offline(path) || self.root_gone(path) {
                    self.notes.extend(gone.iter().map(|face| (*face, FaceState::Waiting(Waiting::Offline))));
                    self.write(Batch { want: gone, ..Batch::default() }, &HashMap::new(), &[]);
                } else {
                    self.note_gone(gone);
                }
                if let Some(entry) = entry.filter(|_| !held.is_empty()) {
                    fresh.push(Candidate { replaces: true, rechecked: true, ..Candidate::new(Arc::new(entry), held) });
                }
                continue;
            }
            let Some(entry) = entry else {
                if c.rechecked {
                    let registered = registered_faces(self.journal.ledger());
                    for &(old, face) in asked.iter().filter(|(_, face)| !registered.contains(face)) {
                        let state = FaceState::Failed(OsError::Failed("the file keeps changing".into()));
                        self.notes.insert(old, state.clone());
                        self.notes.insert(face, state);
                    }
                } else {
                    lost.extend(asked.iter().map(|(old, _)| *old));
                }
                continue;
            };
            let held = pairs(&named(&c.entry), &named(&entry));
            let mut moves = Vec::new();
            for (old, face) in asked {
                match held.iter().find(|(was, _)| *was == face) {
                    Some((_, now)) => moves.push((old, *now)),
                    None => lost.push(old),
                }
            }
            if !moves.is_empty() {
                fresh.push(Candidate { rechecked: true, ..Candidate::moved(Arc::new(entry), moves) });
            }
        }
        self.activate(lost.into_iter().map(|face| (face, None)).collect(), fresh);
    }

    /// Writes `batch`; `wanted_by` names the wanted faces of each file it registers.
    fn write(&mut self, mut batch: Batch, wanted_by: &HashMap<PathBuf, Vec<FaceId>>, known: &[Finding]) {
        let ledger = self.journal.ledger();
        batch.want.retain(|&f| !ledger.wants(f) || batch.unwant.contains(&f));
        batch.unwant.retain(|&f| ledger.wants(f));
        batch.register.retain(|new| !self.leaving.contains(&new.job.path));
        if batch.want.is_empty() && batch.unwant.is_empty() && batch.unregister.is_empty() && batch.register.is_empty() {
            return;
        }
        let (shared, wake) = (&self.shared, &self.wake);
        let mut report = |progress| {
            *lock(&shared.progress) = Some(progress);
            wake();
        };
        match self.journal.apply_reporting(&*self.os, batch, &mut report) {
            Ok(applied) => self.outcome(applied, wanted_by, known),
            Err(JournalError::ReadOnly(why)) => self.refused = Some(Refused::ReadOnly(why)),
            Err(e) => {
                log::error!("{e}");
                self.fail(e.to_string());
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
                Request::ActivateFrom(asks) => pending.extend(asks.iter().map(|(face, _)| *face)),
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
            error: self.error.as_ref().or(self.upkeep_error.as_ref()).cloned(),
            failures: self.failures,
            not_found: self.not_found.clone(),
            file_gone: self.file_gone.clone(),
            paths: self.wanted_paths(),
            removable: self.removable_paths(),
            registered: self.journal.ledger().files.iter().map(|f| (f.path.clone(), f.faces.clone())).collect(),
            read: true,
            leaving: self.leaving.clone(),
        });
        *lock(&self.shared.progress) = None;
        drop(queue);
        (self.wake)();
    }

    /// The files each face is registered from, was before its folder became unavailable, or waits
    /// for an answer about, in this order.
    fn known_files(&self) -> KnownFiles<'_> {
        let active = self.journal.ledger().files.iter().filter(|f| f.state == FileState::Active);
        let on = active.map(|f| (f.path.as_path(), &f.faces, false)).chain(self.withdrawn.iter().map(|f| (f.path.as_path(), &f.faces, true)));
        let mut files = KnownFiles::new();
        for (path, faces, withdrawn) in on.chain(self.held.iter().map(|c| (c.entry.key.path.as_path(), &c.wanted, false))) {
            // A face asked for from another unavailable file isn't tied to the one it was in.
            for &face in faces.iter().filter(|face| !(withdrawn && self.apart.contains(face))) {
                files.entry(face).or_default().push(path);
            }
        }
        files
    }

    /// The file of each face that turning off a folder is about: that of each wanted face, and in
    /// place of a face that a changed file replaced, that of its new one.
    fn removable_paths(&self) -> Removable {
        let (known, mut paths) = (self.known_files(), self.wanted_paths());
        // A face that is on from another file is that file's, not the changed one's.
        for (old, new, path) in self.changed_faces() {
            if let Some(file) = self.other_file(&known, old, path) {
                paths.insert(old, file);
            } else if !self.on_from_another(&known, old, path) && !self.on_from_another(&known, new, path) {
                paths.remove(&old);
            }
        }
        for (_, new, path) in self.changed_faces().filter(|(_, new, path)| !self.on_from_another(&known, *new, path)) {
            paths.insert(new, path.to_path_buf());
        }
        // Turning off the new face of each gives it up too ([`Worker::stood_for`]).
        let replaced = self.replaced_faces(&known).map(|(old, new, _)| (old, new)).collect();
        Removable { paths, replaced }
    }

    /// The file of each wanted face: the known one, the changed one that waits or was refused, or
    /// its preferred copy.
    fn wanted_paths(&self) -> HashMap<FaceId, PathBuf> {
        let ledger = self.journal.ledger();
        let known = self.known_files();
        let mut files: HashMap<FaceId, &Path> = known.iter().filter_map(|(face, paths)| Some((*face, *paths.first()?))).collect();
        files.extend(self.replaced_faces(&known).map(|(old, _, path)| (old, path)));
        ledger
            .intents
            .iter()
            .filter_map(|i| {
                let path = files.get(&i.face).map(|p| p.to_path_buf()).or_else(|| self.preferred_file(i.face))?;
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
            let paths = self.removable_paths();
            pending.extend(folders.iter().flat_map(|folder| paths.in_folder(folder)));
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
    /// offline, or it waits to be registered again. The earlier face of a changed file that waits for
    /// an answer isn't in the library, but its file is: it waits for the answer.
    fn waiting(&self, face: FaceId) -> FaceState {
        let Some(record) = self.snapshot.face(face) else {
            let replaced = self.held.iter().any(|c| c.moves.iter().any(|(old, _)| *old == face));
            return if replaced { FaceState::Pending } else { FaceState::Waiting(Waiting::Missing) };
        };
        let offline = self.snapshot.preferred(record).is_some_and(|(entry, _)| self.offline(&entry.key.path));
        if offline { FaceState::Waiting(Waiting::Offline) } else { FaceState::Pending }
    }
}

/// The file at `path`, whose stamp is `stamp`, when it holds `face`: `listed`, the library's entry
/// for it, or as read now when it changed since.
fn as_it_is(path: &Path, stamp: Stamp, listed: Option<&Arc<FileEntry>>, face: FaceId) -> Option<Arc<FileEntry>> {
    match listed {
        Some(entry) if entry.key.stamp == stamp => Some(Arc::clone(entry)),
        _ => read_file(path).filter(|entry| entry.faces.iter().any(|f| f.id == face)).map(Arc::new),
    }
}

/// What the worker does next.
enum Next {
    /// Handle this request.
    Request(Request),
    /// Read a scan of the installed fonts that ended.
    Scanned,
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

/// An active file unregistered for others to take its place.
struct GaveWay {
    file: LedgerFile,
    /// Its faces the user wanted active.
    faces: Vec<FaceId>,
    /// The files the user picked over it; none where files with the same faces replace it.
    picked: Vec<PathBuf>,
}

/// The active files that give way to those of `register`, and the faces given up with them.
///
/// A file gives way to one the user picked over it (`over`, by the file picked), and its faces that
/// neither a file to register nor another active one holds are given up. A file gives way to those
/// that are `replacing` when it holds a face `wanted_by` one of them, and no other face `needed`
/// active that isn't in a file to register. A replacing file all of whose wanted faces stay in a
/// file that can't give way leaves `register`. A file of `register` that is active already stays.
fn make_way(
    ledger: &Ledger,
    register: &mut Vec<NewFile>,
    wanted_by: &HashMap<PathBuf, Vec<FaceId>>,
    replacing: &HashSet<PathBuf>,
    over: &HashMap<PathBuf, Vec<PathBuf>>,
    needed: impl Fn(FaceId) -> bool,
) -> (Vec<GaveWay>, Vec<FaceId>) {
    let asked = |new: &NewFile| wanted_by.get(&new.job.path).filter(|_| replacing.contains(&new.job.path));
    loop {
        let moving: HashSet<FaceId> = register.iter().filter_map(asked).flatten().copied().collect();
        let coming: HashSet<FaceId> = register.iter().flat_map(|new| new.faces.iter().copied()).collect();
        let to_register: HashSet<&Path> = register.iter().map(|new| new.job.path.as_path()).collect();
        let mut pickers: HashMap<&Path, Vec<PathBuf>> = HashMap::new();
        for (picked, files) in over.iter().filter(|(picked, _)| to_register.contains(picked.as_path())) {
            for file in files {
                pickers.entry(file).or_default().push(picked.clone());
            }
        }
        let active = ledger.files.iter().filter(|f| f.state == FileState::Active && !to_register.contains(f.path.as_path()));
        let (given_up, others): (Vec<&LedgerFile>, Vec<&LedgerFile>) = active.partition(|f| pickers.contains_key(f.path.as_path()));
        let gives_way = |f: &LedgerFile| f.faces.iter().any(|x| moving.contains(x)) && f.faces.iter().all(|x| coming.contains(x) || !needed(*x));
        let (replaced, staying): (Vec<&LedgerFile>, Vec<&LedgerFile>) = others.into_iter().partition(|f| gives_way(f));
        let kept: HashSet<FaceId> = staying.iter().flat_map(|f| f.faces.iter().copied()).collect();
        let before = register.len();
        register.retain(|new| asked(new).is_none_or(|faces| faces.iter().any(|face| !kept.contains(face))));
        if register.len() != before {
            continue;
        }
        let lost = given_up.iter().flat_map(|f| f.faces.iter().copied()).filter(|x| !coming.contains(x) && !kept.contains(x)).collect();
        let gave_way = given_up
            .into_iter()
            .chain(replaced)
            .map(|f| GaveWay {
                file: f.clone(),
                faces: f.faces.iter().copied().filter(|x| needed(*x)).collect(),
                picked: pickers.remove(f.path.as_path()).unwrap_or_default(),
            })
            .collect();
        return (gave_way, lost);
    }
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

/// The faces of `record` that `entry`, its file with new content, still holds ([`pairs`]).
fn moved(record: &LedgerFile, entry: &FileEntry) -> Vec<(FaceId, FaceId)> {
    let old: Vec<(FaceId, &str)> = record.faces.iter().copied().zip(record.postscript.iter().map(String::as_str)).collect();
    pairs(&old, &named(entry))
}

/// The face of `now` that `face` of `was`, an earlier version of the file, goes with ([`pairs`]).
fn held_in(now: &FileEntry, was: &FileEntry, face: FaceId) -> Option<FaceId> {
    pairs(&named(was), &named(now)).into_iter().find(|(old, _)| *old == face).map(|(_, new)| new)
}

/// The faces of `entry` with their PostScript names, empty for a face without one.
fn named(entry: &FileEntry) -> Vec<(FaceId, &str)> {
    entry.faces.iter().map(|face| (face.id, face.postscript_name.as_deref().unwrap_or_default())).collect()
}

/// The faces `old` of a file's content that its new content, with the faces `new`, still holds, as
/// their old and new ids. A face that is still there goes with itself. Any other goes with one
/// that has its PostScript name, wherever that is in the file: a list can have faces the other lacks.
/// Few files have a name more than once. Its faces that aren't still there go together like this:
///
/// - With as many new faces of the name as old ones, in their order.
/// - Otherwise with the one at their place, then in order.
/// - An old one with a name that is left over goes with the face at its place, which then stands for
///   more than one.
///
/// A face left over that gained or lost its PostScript name goes with the one at its place.
fn pairs<'a>(old: &[(FaceId, &'a str)], new: &[(FaceId, &'a str)]) -> Vec<(FaceId, FaceId)> {
    let ids = |faces: &[(FaceId, &str)]| faces.iter().map(|(face, _)| *face).collect::<HashSet<FaceId>>();
    let (before, now) = (ids(old), ids(new));
    let mut by_name: HashMap<&str, (Vec<Placed>, Vec<Placed>)> = HashMap::new();
    for (at, &(face, name)) in old.iter().enumerate() {
        by_name.entry(name).or_default().0.push((at, face));
    }
    for (at, &(face, name)) in new.iter().enumerate() {
        by_name.entry(name).or_default().1.push((at, face));
    }
    let mut found: Vec<(Placed, FaceId)> = Vec::new();
    // Those left over, by place, and whether each has a name.
    let (mut lost, mut added) = (Vec::new(), HashMap::new());
    for (name, (mut old, mut new)) in by_name {
        let (as_many, unnamed) = (old.len() == new.len(), name.is_empty());
        let places: HashMap<usize, FaceId> = new.iter().copied().collect();
        found.extend(old.iter().filter(|(_, face)| now.contains(face)).map(|&(at, face)| ((at, face), face)));
        old.retain(|(_, face)| !now.contains(face));
        new.retain(|(_, face)| !before.contains(face));
        if !as_many {
            let mut left: HashMap<usize, FaceId> = new.drain(..).collect();
            old.retain(|&(at, face)| match left.remove(&at) {
                Some(to) => {
                    found.push(((at, face), to));
                    false
                }
                None => true,
            });
            new.extend(left);
            new.sort_unstable();
        }
        let mut new = new.into_iter();
        for (at, face) in old {
            let shared = || places.get(&at).copied().filter(|_| !unnamed);
            match new.next().map(|(_, to)| to).or_else(shared) {
                Some(to) => found.push(((at, face), to)),
                None => lost.push(((at, face), unnamed)),
            }
        }
        added.extend(new.map(|(at, face)| (at, (face, unnamed))));
    }
    for (face, unnamed) in lost {
        if let Some((to, _)) = added.get(&face.0).filter(|(_, now)| *now != unnamed) {
            found.push((face, *to));
        }
    }
    found.sort_unstable();
    found.into_iter().map(|((_, old), new)| (old, new)).collect()
}

/// A face with its place in its file.
type Placed = (usize, FaceId);

/// The integrity of a candidate's file: the library's result for it as read, else the ledger's
/// for its sha256, else checked now and added to `checked`. The ledger's results are of the plain
/// font a web font holds, so [`Check::for_web_font`] is applied to them too.
fn integrity(ledger: &Ledger, c: &mut Candidate, checked: &mut Vec<(String, Check)>) -> Result<Check, String> {
    if let Some(check) = &c.entry.check {
        return Ok(check.clone());
    }
    let data = craft_font_library::read_font_file(&c.entry.key.path).map_err(|e| format!("the file can't be read: {e}"))?;
    let sha256 = sha256_bytes(&data);
    let web = WebFont::of(&data).is_some();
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
    Ok(if web { check.for_web_font() } else { check })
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

/// The face's full name as the system shows it.
fn full_name(face: &ScannedFace) -> String {
    craft_font_library::full_name(&face.family, &face.style)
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

    /// The faces called `names`, with the ids from `from` on.
    fn faces(names: &[&'static str], from: u128) -> Vec<(FaceId, &'static str)> {
        (from..).map(FaceId).zip(names.iter().copied()).collect()
    }

    /// The places of the old faces and of the new ones they go with, by their PostScript names.
    #[test]
    fn faces_go_with_those_of_the_new_content_that_have_their_names() {
        type Case = (&'static [&'static str], &'static [&'static str], &'static [(u128, u128)]);
        let cases: [Case; 17] = [
            (&["A"], &["", "A"], &[(0, 1)]),
            (&["A", "B"], &["A", "", "B"], &[(0, 0), (1, 2)]),
            (&["A"], &["A", ""], &[(0, 0)]),
            (&["A", "A"], &["", "A", "A"], &[(0, 1), (1, 2)]),
            (&["A", "A"], &["A"], &[(0, 0)]),
            (&["A", "A"], &["B", "A"], &[(1, 1)]),
            (&["A", "B", "A"], &["C", "B", "A"], &[(1, 1), (2, 2)]),
            (&["", ""], &["", ""], &[(0, 0), (1, 1)]),
            (&["", ""], &["", "", ""], &[(0, 0), (1, 1)]),
            (&["", "", ""], &["", ""], &[(0, 0), (1, 1)]),
            (&["", ""], &["", "A"], &[(0, 0), (1, 1)]),
            (&["A"], &[""], &[(0, 0)]),
            (&["", "A"], &["B", "", "A"], &[(0, 1), (1, 2)]),
            (&["", "A"], &["A"], &[(1, 0)]),
            (&["A", "B", "C"], &["A", "C"], &[(0, 0), (2, 1)]),
            (&["A", "B"], &["B", "A"], &[(0, 1), (1, 0)]),
            (&["A"], &["B"], &[]),
        ];
        for (old, new, expected) in cases {
            let found: Vec<(u128, u128)> = pairs(&faces(old, 0), &faces(new, 100)).into_iter().map(|(old, new)| (old.0, new.0 - 100)).collect();
            assert_eq!(found, expected, "{old:?} to {new:?}");
        }
    }

    /// New content that still has some of the old faces themselves, by id.
    #[test]
    fn a_face_that_is_still_in_the_file_goes_with_itself() {
        type Faces = &'static [(u128, &'static str)];
        type Case = (Faces, Faces, &'static [(u128, u128)]);
        let cases: [Case; 9] = [
            (&[(1, "A"), (2, "A")], &[(3, "A"), (1, "A"), (2, "A")], &[(1, 1), (2, 2)]),
            (&[(1, "A"), (2, "A")], &[(2, "A"), (1, "A")], &[(1, 1), (2, 2)]),
            (&[(1, ""), (2, "")], &[(3, ""), (1, ""), (2, "")], &[(1, 1), (2, 2)]),
            (&[(1, ""), (2, ""), (3, "")], &[(2, ""), (3, "")], &[(2, 2), (3, 3)]),
            // With fewer faces, one that is still there can stand for one at its place too.
            (&[(1, "A"), (2, "A")], &[(3, "B"), (1, "A")], &[(1, 1), (2, 1)]),
            (&[(1, "A"), (2, "A"), (3, "A")], &[(2, "A"), (3, "A")], &[(1, 2), (2, 2), (3, 3)]),
            (&[(1, "X"), (2, "A"), (3, "A"), (4, "A")], &[(2, "A"), (3, "A")], &[(2, 2), (3, 3)]),
            (&[(1, "A"), (2, "A"), (3, "A")], &[(2, "A"), (4, "A")], &[(1, 4), (2, 2)]),
            (&[(1, "A"), (2, "A"), (3, "A")], &[(4, "A"), (1, "A")], &[(1, 1), (2, 4)]),
        ];
        for (old, new, expected) in cases {
            let faces = |faces: Faces| faces.iter().map(|&(id, name)| (FaceId(id), name)).collect::<Vec<_>>();
            let found: Vec<(u128, u128)> = pairs(&faces(old), &faces(new)).into_iter().map(|(old, new)| (old.0, new.0)).collect();
            assert_eq!(found, expected, "{old:?} to {new:?}");
        }
    }

    /// Over new content with up to four of six faces, in any order: an old face it still has goes with
    /// itself and no other, a named one with a face of its name at its place is never lost, and a new
    /// one is left over only when its name has more faces than before.
    #[test]
    fn faces_go_together_when_the_new_content_has_some_of_the_old_ones() {
        let mut contents: Vec<Vec<u128>> = vec![Vec::new()];
        let mut from = 0;
        for _ in 0..4 {
            let longer: Vec<Vec<u128>> = contents[from..]
                .iter()
                .flat_map(|list| (0..6).filter(move |id| !list.contains(id)).map(move |id| list.iter().copied().chain([id]).collect()))
                .collect();
            from = contents.len();
            contents.extend(longer);
        }
        // Bit by bit, whether each face is called A or has no name.
        for names in 0..1 << 6 {
            let named = |id: u128| (names >> id) & 1 == 1;
            let list = |ids: &[u128]| ids.iter().map(|&id| (FaceId(id), if named(id) { "A" } else { "" })).collect::<Vec<_>>();
            let old = [0, 1, 2, 3];
            for new in &contents {
                let found = pairs(&list(&old), &list(new));
                for (at, &face) in old.iter().enumerate() {
                    let to: Vec<u128> = found.iter().filter(|(old, _)| old.0 == face).map(|(_, new)| new.0).collect();
                    if new.contains(&face) {
                        assert_eq!(to, [face], "{new:?}, names {names:b}");
                    } else if named(face) && new.get(at).is_some_and(|&id| named(id)) {
                        assert_eq!(to.len(), 1, "{new:?}, names {names:b}");
                    }
                }
                let count = |ids: &[u128]| ids.iter().filter(|&&id| named(id)).count();
                if count(new) <= count(&old) {
                    let left = new.iter().find(|&&id| named(id) && !found.iter().any(|(_, to)| to.0 == id));
                    assert_eq!(left, None, "{new:?}, names {names:b}");
                }
            }
        }
    }

    /// Over all lists of one to four faces: a named face with one of its name at its place in the new
    /// content is never lost, and no face goes from one name to another or to a face that is taken.
    #[test]
    fn a_named_face_at_the_same_place_is_never_lost() {
        let mut lists: Vec<Vec<&'static str>> = vec![Vec::new()];
        for from in [0, 1, 5, 21] {
            let longer: Vec<Vec<&'static str>> =
                lists[from..].iter().flat_map(|list| ["", "A", "B", "C"].map(|name| list.iter().copied().chain([name]).collect())).collect();
            lists.extend(longer);
        }
        lists.remove(0);
        assert_eq!(lists.len(), 4 + 16 + 64 + 256);
        // Which name is which makes no difference, so the old names first come in the order A, B, C.
        let place = |list: &[&str], name: &str| list.iter().position(|n| *n == name).unwrap_or(list.len());
        for old in lists.iter().filter(|list| place(list, "A") <= place(list, "B") && place(list, "B") <= place(list, "C")) {
            for new in &lists {
                let mut taken = HashSet::new();
                let mut kept = HashSet::new();
                for (from, to) in pairs(&faces(old, 0), &faces(new, 100)) {
                    let (from, to) = (from.0 as usize, (to.0 - 100) as usize);
                    assert!(old[from] == new[to] || old[from].is_empty() || new[to].is_empty(), "{old:?} to {new:?}");
                    assert!(taken.insert(to) && kept.insert(from), "{old:?} to {new:?}");
                }
                for (at, (was, now)) in old.iter().zip(new).enumerate() {
                    assert!(was.is_empty() || was != now || kept.contains(&at), "{old:?} to {new:?}");
                }
            }
        }
    }

    /// What one more request makes of a waiting activation from a file.
    #[test]
    fn a_waiting_activation_from_a_file_gives_way_only_to_another_file_or_a_deactivation() {
        type Asks = Vec<(u128, Option<&'static str>)>;
        let file = |path: &str| Some(PathBuf::from(path));
        let first = || Request::ActivateFrom(vec![(FaceId(1), file("b")), (FaceId(2), None)]);
        let cases: [(Request, Asks); 5] = [
            (Request::Activate(vec![FaceId(1)]), vec![(1, Some("b")), (2, None)]),
            (Request::ActivateFrom(vec![(FaceId(1), None), (FaceId(3), None)]), vec![(1, Some("b")), (2, None), (3, None)]),
            (Request::ActivateFrom(vec![(FaceId(1), file("c"))]), vec![(2, None), (1, Some("c"))]),
            (Request::ActivateFrom(vec![(FaceId(2), file("c"))]), vec![(1, Some("b")), (2, Some("c"))]),
            (Request::Deactivate(vec![FaceId(1)]), vec![(2, None)]),
        ];
        for (request, left) in cases {
            let what = format!("{request:?}");
            let mut queue = VecDeque::new();
            push(&mut queue, first());
            push(&mut queue, request);
            let asks: Asks = queue
                .iter()
                .filter_map(|r| match r {
                    Request::ActivateFrom(asks) => Some(asks),
                    _ => None,
                })
                .flatten()
                .map(|(face, path)| (face.0, path.as_deref().map(|path| if path == Path::new("b") { "b" } else { "c" })))
                .collect();
            assert_eq!(asks, left, "after {what}");
        }
    }
}
