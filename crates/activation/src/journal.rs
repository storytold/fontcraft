//! The journal protocol over the ledger, so a crash at any point leaves a state [`Journal::settle`]
//! can finish.
//!
//! A batch is written in three steps, one ledger write each: (1) the files to register are listed
//! as `adding` with the artifact they will make, the files to unregister marked `removing`, and the
//! intents changed; (2) the system calls are made; (3) the outcome is written: `active`, or the
//! entry dropped. At start, `settle` checks every `adding` entry against the system and the file's
//! sha256 and keeps it as `active` or undoes it, and undoes every `removing` entry again. Because
//! every system call is idempotent, undoing again is always safe.
//!
//! Nothing is written, and no system call made, while the journal is read-only: when the ledger
//! can't be used, when another process holds the activation lock, or when the folder can't be.

use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use craft_font_library::{FaceId, Stamp};
use serde_json::Map;

use crate::backend::{Artifact, FileJob, OsError, OsFonts};
use crate::ledger::{FileState, Intent, Ledger, LedgerFile, LedgerStore, Unusable};
use crate::lock::ActivationLock;
use crate::unpacked;

/// Why activation can't be changed from this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOnly {
    /// The ledger is unreadable or newer; it is left as it is.
    Ledger(Unusable),
    /// Another process holds the activation lock.
    OtherInstance,
    /// The activation folder can't be created or locked (the reason).
    Folder(String),
}

impl fmt::Display for ReadOnly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ledger(Unusable::Unreadable(why)) => write!(f, "the activation ledger can't be read: {why}"),
            Self::Ledger(Unusable::Newer(v)) => write!(f, "a newer version of the app wrote the activation ledger (version {v})"),
            Self::OtherInstance => f.write_str("another window manages activation"),
            Self::Folder(why) => write!(f, "the activation folder can't be used: {why}"),
        }
    }
}

/// Why a journal operation did not happen.
#[derive(Debug)]
pub enum JournalError {
    /// The journal is read-only; nothing was changed.
    ReadOnly(ReadOnly),
    /// The backup can't replace the ledger: it is unusable too.
    Backup(Unusable),
    /// The ledger could not be written. Before the system calls this means nothing changed;
    /// after them, the in-memory ledger holds the outcome and the next write or `settle` catches
    /// the file up.
    Io(io::Error),
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly(why) => write!(f, "activation is read-only: {why}"),
            Self::Backup(why) => write!(f, "the backup can't be used: {}", ReadOnly::Ledger(why.clone())),
            Self::Io(e) => write!(f, "the activation ledger could not be saved: {e}"),
        }
    }
}

impl std::error::Error for JournalError {}

/// A file to register, with what the ledger records about it.
#[derive(Clone, Debug)]
pub struct NewFile {
    /// What the backend needs.
    pub job: FileJob,
    /// The file's stamp when `job.sha256` was computed.
    pub stamp: Stamp,
    /// Every face in the file.
    pub faces: Vec<FaceId>,
    /// Their PostScript names, in the same order; empty for a face without one.
    pub postscript: Vec<String>,
}

/// The most files unregistered in one call: Windows takes about as long for one as for this many.
const UNREGISTER_WAVE: usize = 256;
/// The most files registered in one call.
const REGISTER_WAVE: usize = 16;

/// How far the system calls of a batch have come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Files are being registered; else unregistered.
    pub activate: bool,
    /// The files the system has answered for.
    pub done: usize,
    /// The files it is asked for.
    pub total: usize,
}

/// The answers of `call` for `items`, asked for at most `wave` at a time; `report` gets how many
/// there are before each call, and of how many.
fn in_waves<T, R>(
    items: &[T],
    wave: usize,
    call: impl Fn(&[T]) -> Vec<Result<R, OsError>>,
    report: &mut dyn FnMut(usize, usize),
) -> Vec<Result<R, OsError>> {
    let mut answers = Vec::with_capacity(items.len());
    for asked in items.chunks(wave) {
        report(answers.len(), items.len());
        let mut given = call(asked);
        given.resize_with(asked.len(), || Err(OsError::Failed("no answer from the system".into())));
        answers.append(&mut given);
    }
    answers
}

/// One batch of changes, written and applied together.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    /// Faces the user now wants active.
    pub want: Vec<FaceId>,
    /// Faces the user no longer wants.
    pub unwant: Vec<FaceId>,
    /// Files to unregister, by path; unregistered before `register` runs.
    pub unregister: Vec<PathBuf>,
    /// Files to register.
    pub register: Vec<NewFile>,
}

/// What a batch did, per file, in the batch's order.
#[derive(Debug, Default)]
pub struct Applied {
    /// The outcome of each `unregister` path; an unlisted path is `Ok`.
    pub unregistered: Vec<(PathBuf, Result<(), OsError>)>,
    /// The outcome of each `register` file; a file already active with the same sha256 is `Ok`
    /// without a system call, and its record takes the faces it lacks.
    pub registered: Vec<(PathBuf, Result<(), OsError>)>,
}

/// What `settle` did.
#[derive(Debug, Default)]
pub struct Settled {
    /// Files found registered and unchanged, now `active`.
    pub kept: Vec<PathBuf>,
    /// Files unregistered and dropped from the ledger.
    pub undone: Vec<PathBuf>,
    /// Files the system would not unregister; their entries stay for the next start.
    pub failed: Vec<(PathBuf, OsError)>,
}

/// The ledger of one activation folder, with the lock that lets this process change it.
#[derive(Debug)]
pub struct Journal {
    store: LedgerStore,
    lock: ActivationLock,
    ledger: Ledger,
    read_only: Option<ReadOnly>,
    /// See [`Journal::knows_ledger`].
    known: bool,
    stamp: Option<Stamp>,
    changes: u64,
    notice_due: bool,
}

impl Journal {
    /// Opens the activation folder `dir` (`<data dir>/activation`), creating it, taking the lock
    /// and reading the ledger. Never fails: problems make the journal read-only.
    pub fn open(dir: impl Into<PathBuf>) -> Journal {
        let store = LedgerStore::new(dir);
        let lock = match std::fs::create_dir_all(store.dir()) {
            Ok(()) => ActivationLock::acquire(store.dir()),
            Err(e) => ActivationLock::Failed(e.to_string()),
        };
        let mut journal =
            Journal { store, lock, ledger: Ledger::default(), read_only: None, known: false, stamp: None, changes: 0, notice_due: false };
        journal.load();
        journal
    }

    /// Reads the ledger. Without the lock the journal is read-only for that reason, whatever the
    /// ledger holds: the process with the lock deals with an unusable ledger.
    fn load(&mut self) {
        self.changes += 1;
        self.stamp = self.store.stamp();
        let loaded = self.store.load();
        let unusable = loaded.as_ref().err().cloned();
        self.known = unusable.is_none();
        if let Ok(ledger) = loaded {
            self.ledger = ledger;
        }
        self.read_only = match (&self.lock, unusable) {
            (ActivationLock::Elsewhere, _) => Some(ReadOnly::OtherInstance),
            (ActivationLock::Failed(why), _) => Some(ReadOnly::Folder(why.clone())),
            (ActivationLock::Held(_) | ActivationLock::Unsupported, Some(why)) => {
                log::warn!("activation is read-only: {}", ReadOnly::Ledger(why.clone()));
                Some(ReadOnly::Ledger(why))
            }
            (ActivationLock::Held(_) | ActivationLock::Unsupported, None) => None,
        };
    }

    /// The ledger as last read or written.
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// Whether the ledger's file could be used when it was last read, whoever holds the lock. While it
    /// could not, [`Journal::ledger`] may lack files of ours, and nothing tells them from other
    /// programs' fonts.
    pub fn knows_ledger(&self) -> bool {
        self.known
    }

    /// Why this process can't change activation; `None` when it can.
    pub fn read_only(&self) -> Option<&ReadOnly> {
        self.read_only.as_ref()
    }

    /// Counts up whenever our registrations in the system may have changed: with each batch that
    /// calls the system, and each time the ledger is read, as another process may have written it.
    /// A list of the system's fonts taken at a lower count may hold files of ours the ledger no
    /// longer names.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Whether a batch called the system since this was last asked, or [`Journal::settle`] finished
    /// one, so its programs are to be told that the fonts changed ([`OsFonts::refresh`]). It holds
    /// for a batch whose outcome could not be saved too, and not for one that needed no system call.
    pub fn take_notice_due(&mut self) -> bool {
        std::mem::take(&mut self.notice_due)
    }

    /// Reads the ledger again if its file changed since the last read or write (another window
    /// wrote it, or the user replaced it); returns whether it did.
    pub fn reload_if_changed(&mut self) -> bool {
        if self.store.stamp() == self.stamp {
            return false;
        }
        self.load();
        true
    }

    /// Takes the activation lock if another process held it and has let it go, and reads the
    /// ledger again; returns whether it did.
    pub fn take_over(&mut self) -> bool {
        if !matches!(self.lock, ActivationLock::Elsewhere) {
            return false;
        }
        let lock = ActivationLock::acquire(self.store.dir());
        if !lock.held() {
            return false;
        }
        self.lock = lock;
        self.load();
        true
    }

    /// Replaces an unusable ledger with its backup (the unusable one is set aside), and becomes
    /// writable. Only the process that holds the lock may.
    pub fn restore_backup(&mut self) -> Result<(), JournalError> {
        if !self.lock.held() {
            return Err(JournalError::ReadOnly(self.read_only.clone().unwrap_or(ReadOnly::OtherInstance)));
        }
        self.store.restore_backup().map_err(JournalError::Backup)?;
        self.load();
        Ok(())
    }

    fn writable(&self) -> Result<(), JournalError> {
        match &self.read_only {
            Some(why) => Err(JournalError::ReadOnly(why.clone())),
            None => Ok(()),
        }
    }

    fn save(&mut self) -> Result<(), JournalError> {
        let saved = self.store.save(&self.ledger);
        self.stamp = self.store.stamp();
        saved.map_err(JournalError::Io)
    }

    /// Changes intents, integrity results, choices, or the stamp and faces of a file whose content
    /// is unchanged, in one write. File entries come and go only through [`Journal::apply`] and
    /// [`Journal::settle`].
    pub fn update(&mut self, change: impl FnOnce(&mut Ledger)) -> Result<(), JournalError> {
        self.writable()?;
        let before = self.ledger.clone();
        change(&mut self.ledger);
        self.save().inspect_err(|_| self.ledger = before)
    }

    /// Applies a batch with the journal protocol: one ledger write before the system calls and one
    /// after. The caller tells the system's programs ([`OsFonts::refresh`]) when that is due
    /// ([`Journal::take_notice_due`]), whatever this returns, once its own state is up to date.
    pub fn apply(&mut self, os: &dyn OsFonts, batch: Batch) -> Result<Applied, JournalError> {
        self.apply_reporting(os, batch, &mut |_| {})
    }

    /// [`Journal::apply`], telling `report` how far the system calls have come.
    pub fn apply_reporting(&mut self, os: &dyn OsFonts, batch: Batch, report: &mut dyn FnMut(Progress)) -> Result<Applied, JournalError> {
        self.writable()?;
        let before = self.ledger.clone();
        let mut applied = Applied::default();

        // Step 1: plan and write.
        let mut removing = Vec::new();
        for path in batch.unregister {
            match self.ledger.files.iter_mut().find(|f| f.path == path && f.state == FileState::Active) {
                Some(entry) => {
                    entry.state = FileState::Removing;
                    removing.push((path, entry.artifact.clone()));
                }
                None => applied.unregistered.push((path, Ok(()))),
            }
        }
        let mut adding = Vec::new();
        for new in batch.register {
            let path = new.job.path.clone();
            let listed = self.ledger.files.iter_mut().find(|f| f.path == path && f.state != FileState::Removing);
            if let Some(entry) = listed {
                let done = entry.state == FileState::Active && entry.sha256 == new.job.sha256;
                if done && entry.lacks(&new.faces) {
                    (entry.faces, entry.postscript) = (new.faces, new.postscript);
                }
                let outcome = if done { Ok(()) } else { Err(OsError::Failed("the ledger already lists this file; unregister it first".into())) };
                applied.registered.push((path, outcome));
                continue;
            }
            // A web font is registered as the plain font it holds; the ledger names the web font.
            let job = match unpacked::os_job(self.store.dir(), &new.job) {
                Ok(job) => job,
                Err(e) => {
                    applied.registered.push((path, Err(e)));
                    continue;
                }
            };
            match os.artifact(&job) {
                Ok(artifact) => {
                    self.ledger.files.push(LedgerFile {
                        path: path.clone(),
                        sha256: new.job.sha256.clone(),
                        stamp: new.stamp,
                        faces: new.faces,
                        postscript: new.postscript,
                        state: FileState::Adding,
                        artifact,
                        extra: Map::new(),
                    });
                    adding.push((path, job));
                }
                Err(e) => {
                    unpacked::discard(self.store.dir(), &job.path, &self.ledger);
                    applied.registered.push((path, Err(e)));
                }
            }
        }
        let unwant: HashSet<FaceId> = batch.unwant.into_iter().collect();
        self.ledger.intents.retain(|i| !unwant.contains(&i.face));
        let since = now();
        for face in batch.want {
            if !self.ledger.wants(face) {
                self.ledger.intents.push(Intent { face, since, extra: Map::new() });
            }
        }
        if let Err(e) = self.save() {
            self.ledger = before;
            for (_, job) in &adding {
                unpacked::discard(self.store.dir(), &job.path, &self.ledger);
            }
            return Err(e);
        }
        if removing.is_empty() && adding.is_empty() {
            return Ok(applied);
        }

        // Step 2: the system calls.
        self.changes += 1;
        self.notice_due = true;
        let artifacts: Vec<Artifact> = removing.iter().map(|(_, a)| a.clone()).collect();
        let unregistered = in_waves(&artifacts, UNREGISTER_WAVE, |wave| os.unregister(wave), &mut |done, total| {
            report(Progress { activate: false, done, total });
        });
        let jobs: Vec<FileJob> = adding.iter().map(|(_, job)| job.clone()).collect();
        let registered = in_waves(&jobs, REGISTER_WAVE, |wave| os.register(wave), &mut |done, total| {
            report(Progress { activate: true, done, total });
        });

        // Step 3: the outcome.
        let mut gone = Vec::new();
        for ((path, artifact), outcome) in removing.into_iter().zip(unregistered) {
            let at = self.ledger.files.iter().position(|f| f.path == path && f.state == FileState::Removing);
            match (&outcome, at) {
                (Ok(()), Some(at)) => {
                    self.ledger.files.remove(at);
                    gone.push(artifact.file().to_path_buf());
                }
                (Err(_), Some(at)) => {
                    if let Some(entry) = self.ledger.files.get_mut(at) {
                        entry.state = FileState::Active;
                    }
                }
                (_, None) => {}
            }
            applied.unregistered.push((path, outcome));
        }
        for ((path, job), outcome) in adding.into_iter().zip(registered) {
            let at = self.ledger.files.iter().position(|f| f.path == path && f.state == FileState::Adding);
            match (outcome, at) {
                (Ok(artifact), Some(at)) => {
                    if let Some(entry) = self.ledger.files.get_mut(at) {
                        entry.state = FileState::Active;
                        entry.artifact = artifact;
                    }
                    applied.registered.push((path, Ok(())));
                }
                (Err(e), Some(at)) => {
                    self.ledger.files.remove(at);
                    gone.push(job.path);
                    applied.registered.push((path, Err(e)));
                }
                (outcome, None) => applied.registered.push((path, outcome.map(|_| ()))),
            }
        }
        for file in &gone {
            unpacked::discard(self.store.dir(), file, &self.ledger);
        }
        self.save().map(|()| applied)
    }

    /// Finishes whatever a crash interrupted: an `adding` file that is registered and still has
    /// its sha256 becomes `active`, any other is unregistered and dropped; a `removing` file is
    /// unregistered again and dropped. Run it at start, before anything else changes activation. The
    /// caller tells the system's programs as after [`Journal::apply`].
    pub fn settle(&mut self, os: &dyn OsFonts) -> Result<Settled, JournalError> {
        self.writable()?;
        let settled = self.settle_files(os);
        unpacked::prune(self.store.dir(), &self.ledger);
        settled
    }

    fn settle_files(&mut self, os: &dyn OsFonts) -> Result<Settled, JournalError> {
        let mut settled = Settled::default();
        let removing: Vec<&Artifact> = self.ledger.files.iter().filter(|f| f.state == FileState::Removing).map(|f| &f.artifact).collect();
        let active: Vec<&Artifact> = self.ledger.files.iter().filter(|f| f.state == FileState::Active).map(|f| &f.artifact).collect();
        let mut keep = Vec::new();
        let mut undo = Vec::new();
        let mut drop = Vec::new();
        for (i, f) in self.ledger.files.iter().enumerate() {
            match f.state {
                FileState::Active => {}
                FileState::Removing => undo.push(i),
                // An artifact a `removing` entry undoes now would be gone right after the check.
                FileState::Adding
                    if !removing.contains(&&f.artifact) && os.is_registered(&f.artifact) && sha256_file(&f.path).as_ref() == Some(&f.sha256) =>
                {
                    keep.push(i)
                }
                // Another entry still holds this artifact: drop the entry, leave the system alone.
                FileState::Adding if active.contains(&&f.artifact) => drop.push(i),
                FileState::Adding => undo.push(i),
            }
        }
        if keep.is_empty() && undo.is_empty() && drop.is_empty() {
            return Ok(settled);
        }
        let artifacts: Vec<Artifact> = undo.iter().filter_map(|&i| self.ledger.files.get(i)).map(|f| f.artifact.clone()).collect();
        let results = if artifacts.is_empty() {
            Vec::new()
        } else {
            self.changes += 1;
            os.unregister(&artifacts)
        };
        self.notice_due = true;
        for &i in &keep {
            if let Some(f) = self.ledger.files.get_mut(i) {
                f.state = FileState::Active;
                settled.kept.push(f.path.clone());
            }
        }
        let mut gone = drop;
        for (n, &i) in undo.iter().enumerate() {
            let Some(f) = self.ledger.files.get(i) else { continue };
            match results.get(n).cloned().unwrap_or_else(|| Err(OsError::Failed("no answer from the system".into()))) {
                Ok(()) => {
                    gone.push(i);
                    settled.undone.push(f.path.clone());
                }
                Err(e) => settled.failed.push((f.path.clone(), e)),
            }
        }
        let mut i = 0;
        self.ledger.files.retain(|_| {
            i += 1;
            !gone.contains(&(i - 1))
        });
        self.save().map(|()| settled)
    }
}

/// The sha256 of the file at `path`, read in pieces, as lowercase hex; `None` when it can't be
/// read.
pub fn sha256_file(path: &Path) -> Option<String> {
    use std::io::Read;

    use sha2::{Digest, Sha256};
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(buf.get(..n)?),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(hex(&hasher.finalize()))
}

/// The sha256 of `data`, as lowercase hex.
pub fn sha256_bytes(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
