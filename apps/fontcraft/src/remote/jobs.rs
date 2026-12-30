//! Installs, removals, preview downloads and copies to the OS user font folder, run through the Host's jobs, one at a
//! time.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use craft::host::{Host, Wake};

use craft::font_manager::Catalog;
use craft::font_manager::index::{Family, Index};
use craft::font_manager::store::{Conflict, Downloaded, Installer, MadeAvailable, Progress, RemoveRequest, StoreError};

type Task = Box<dyn FnOnce() + Send>;

/// Runs `task` as a job of `host`, or of the Host builder's default jobs without one.
pub fn spawn(host: Option<&Arc<Host>>, name: &str, task: Task) {
    match host {
        Some(host) => host.jobs().spawn(name, task),
        None => craft::host::Jobs::spawn(&*craft::host::default_jobs(), name, task),
    }
}

/// The jobs waiting, and whether a runner is draining them.
#[derive(Default)]
struct Queue {
    tasks: VecDeque<Task>,
    draining: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// What a job does.
#[non_exhaustive]
pub enum Kind {
    /// Installs a family or one of its files.
    Install,
    /// Removes families of the same name from other collections, then installs.
    Replace,
    /// Removes installed files.
    Remove,
    /// Downloads a family for preview only.
    Preview,
    /// Copies to or withdraws from the OS user font folder: a family's switch, or the start-up copy, which has no
    /// family.
    SystemFonts,
}

/// A job that has not ended.
#[non_exhaustive]
pub struct Running {
    /// The job's number, as [`Jobs::start`] returned it.
    pub id: u64,
    /// The family's source; empty for a removal, which goes by the installed files.
    pub source: String,
    /// The family's name.
    pub family: String,
    /// What the job does.
    pub kind: Kind,
    /// One file's index path or store path, when the job is for one style.
    pub file: Option<String>,
    /// An install's choice of the OS user font folder (see [`Request::Install`]).
    pub share: Option<bool>,
    /// The latest report of the installer.
    pub progress: Progress,
}

impl Running {
    /// How far along, when the size is known.
    pub fn fraction(&self) -> Option<f32> {
        (self.progress.total > 0).then(|| (self.progress.done as f32 / self.progress.total as f32).clamp(0.0, 1.0))
    }
}

/// How a job ended well.
#[non_exhaustive]
pub enum Finished {
    /// The family or file is installed, with what copying the family into the OS user font folder did, when it was
    /// copied.
    Installed(Option<Result<MadeAvailable, StoreError>>),
    /// The files are removed.
    Removed,
    /// The preview faces were downloaded.
    Previewed(Vec<Downloaded>),
    /// What a family's switch did: copied it, with the outcome, or withdrew it (`None`).
    Switched(Option<MadeAvailable>),
    /// The families a conflict kept out of the OS user font folder at start.
    SharedAtStart(Vec<(String, Vec<Conflict>)>),
}

enum Msg {
    Progress(u64, Progress),
    Done(u64, Result<Finished, StoreError>),
}

/// What to start.
#[non_exhaustive]
pub enum Request {
    /// A family of the index, by position, and whether to copy it into the OS user font folder (and record that as its
    /// choice); `None` keeps its recorded choice, else takes the default.
    Install(Arc<Index>, usize, Option<bool>),
    /// One file of a family of the index, by its path in the index.
    InstallFile(Arc<Index>, usize, String),
    /// Installed files to remove.
    Remove(RemoveRequest),
    /// Removes these families of other collections whole, then runs the install (an `Install` or `InstallFile`).
    /// Either step's failure is the job's.
    Replace(Vec<RemoveRequest>, Box<Request>),
    /// A family of the index, by position.
    Preview(Arc<Index>, usize),
    /// Records a store family's choice, by name and store files, then copies it into the OS user font folder (`true`)
    /// or withdraws it.
    AvailableToAll(String, Vec<PathBuf>, bool),
    /// Copies the store families whose choice is the OS user font folder and that aren't all there yet: those
    /// installed before installs copied, or whose copy failed.
    ShareAtStart,
}

/// The panel's install, removal and preview jobs.
pub struct Jobs {
    /// Jobs run one at a time in request order: an install and a removal of one family, and the
    /// catalog rescans after them, never overlap.
    queue: Arc<Mutex<Queue>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    next: u64,
    running: BTreeMap<u64, Running>,
    /// Asks the UI for a pass when a job reports or ends.
    wake: Option<Wake>,
}

impl Jobs {
    /// An empty queue.
    pub fn new() -> Jobs {
        let (tx, rx) = channel();
        Jobs { queue: Arc::default(), tx, rx, next: 0, running: BTreeMap::new(), wake: None }
    }

    /// Sets what the job threads call when a report or a result is ready, so the UI runs a pass: `make` runs once, on
    /// the first call. Jobs started before it ran have no wake.
    pub fn wake_with(&mut self, make: impl FnOnce() -> Wake) {
        if self.wake.is_none() {
            self.wake = Some(make());
        }
    }

    /// The wake the job threads call; does nothing before [`Jobs::wake_with`] ran.
    pub fn waker(&self) -> Wake {
        self.wake.clone().unwrap_or_else(Wake::none)
    }

    /// The job running for `family` of `source` (any source when empty), if any.
    pub fn of(&self, source: &str, family: &str) -> Option<&Running> {
        self.running.values().find(|r| r.family.eq_ignore_ascii_case(family) && (source.is_empty() || r.source.is_empty() || r.source == source))
    }

    /// Whether a job is queued or running. It reads the queue and not [`Jobs::unfinished`], which
    /// keeps a finished job until the panel has shown its result.
    pub fn busy(&self) -> bool {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.draining || !queue.tasks.is_empty()
    }

    /// The jobs that have not ended, queued ones included.
    pub fn unfinished(&self) -> impl Iterator<Item = &Running> {
        self.running.values()
    }

    /// Runs `request` through `installer`, then rescans `catalog` after an install, removal or replacement. An install also records
    /// the family's choice and copies it into the OS user font folder when that is the choice. Returns the job's number; `None`
    /// for a family the index lacks.
    pub fn start(&mut self, host: Option<&Arc<Host>>, installer: Arc<dyn Installer>, catalog: Arc<Catalog>, request: Request) -> Option<u64> {
        let id = self.next;
        self.next += 1;
        let (source, family, kind, file, total, share) = describe(&request)?;
        self.running.insert(id, Running { id, source, family, kind, file, share, progress: Progress::new(0, total) });
        let tx = self.tx.clone();
        let wake = self.waker();
        let task: Task = Box::new(move || {
            let mut progress = |p: Progress| {
                let _ = tx.send(Msg::Progress(id, p));
                wake.wake();
            };
            let replacing = matches!(request, Request::Replace(..));
            let result = match request {
                Request::Install(..) | Request::InstallFile(..) => install(installer.as_ref(), request, &mut progress),
                Request::Replace(removals, then) => {
                    removals.iter().try_for_each(|removal| installer.remove(removal)).and_then(|()| install(installer.as_ref(), *then, &mut progress))
                }
                Request::Remove(r) => installer.remove(&r).map(|()| Finished::Removed),
                Request::Preview(index, i) => {
                    family_at(&index, i).and_then(|f| installer.download(&index, &f, &mut progress)).map(Finished::Previewed)
                }
                Request::AvailableToAll(name, files, on) => installer.set_available_to_all_choice(&name, &files, on).and_then(|()| {
                    if on { installer.make_available(&name, &files).map(Some) } else { installer.withdraw(&name, &files).map(|_| None) }
                        .map(Finished::Switched)
                }),
                Request::ShareAtStart => share_at_start(installer.as_ref()).map(Finished::SharedAtStart),
            };
            // A replacement whose install failed may have removed the other family.
            if replacing || matches!(result, Ok(Finished::Installed(_) | Finished::Removed)) {
                catalog.rescan();
            }
            let _ = tx.send(Msg::Done(id, result));
            wake.wake();
        });
        let start_runner = {
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.tasks.push_back(task);
            !std::mem::replace(&mut queue.draining, true)
        };
        if start_runner {
            let queue = Arc::clone(&self.queue);
            spawn(
                host,
                "font-jobs",
                Box::new(move || {
                    loop {
                        let next = {
                            let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
                            let next = queue.tasks.pop_front();
                            queue.draining = next.is_some();
                            next
                        };
                        match next {
                            Some(task) => task(),
                            None => break,
                        }
                    }
                }),
            );
        }
        Some(id)
    }

    /// Takes the progress reports, and returns the jobs that ended.
    pub fn poll(&mut self) -> Vec<(Running, Result<Finished, StoreError>)> {
        let mut done = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Progress(id, p) => {
                    if let Some(job) = self.running.get_mut(&id) {
                        job.progress = p;
                    }
                }
                Msg::Done(id, result) => {
                    if let Some(job) = self.running.remove(&id) {
                        done.push((job, result));
                    }
                }
            }
        }
        done
    }
}

/// What a job's [`Running`] says of `request`: its family's source and name, what it does, the one file it is for,
/// the bytes it downloads and an install's choice of the OS user font folder. `None` for a family the index lacks.
type Described = (String, String, Kind, Option<String>, u64, Option<bool>);

fn describe(request: &Request) -> Option<Described> {
    Some(match request {
        Request::Install(index, i, share) => {
            let f = index.families().get(*i)?;
            (f.source.clone(), f.family.clone(), Kind::Install, None, f.size(), *share)
        }
        Request::Preview(index, i) => {
            let f = index.families().get(*i)?;
            (f.source.clone(), f.family.clone(), Kind::Preview, None, f.size(), None)
        }
        Request::InstallFile(index, i, path) => {
            let f = index.families().get(*i)?;
            let size = f.files.iter().find(|x| &x.path == path).map_or(0, |x| x.size);
            (f.source.clone(), f.family.clone(), Kind::Install, Some(path.clone()), size, None)
        }
        Request::Replace(_, then) => {
            let (source, family, _, file, total, share) = describe(then)?;
            (source, family, Kind::Replace, file, total, share)
        }
        Request::Remove(r) => {
            let file = if r.whole { None } else { r.files.first().map(|p| p.display().to_string()) };
            (String::new(), r.family.clone(), Kind::Remove, file, 0, None)
        }
        Request::AvailableToAll(family, ..) => (String::new(), family.clone(), Kind::SystemFonts, None, 0, None),
        Request::ShareAtStart => (String::new(), String::new(), Kind::SystemFonts, None, 0, None),
    })
}

fn family_at(index: &Index, i: usize) -> Result<Family, StoreError> {
    index.families().get(i).cloned().ok_or_else(|| StoreError::new("no such family"))
}

/// Runs an `Install` or `InstallFile` request: installs, records the family's choice and copies it into the OS user
/// font folder when that is the choice.
fn install(installer: &dyn Installer, request: Request, progress: &mut dyn FnMut(Progress)) -> Result<Finished, StoreError> {
    let copy = |name: &str, share: Option<bool>| {
        if !installer.available_to_all_supported() {
            return Ok(Finished::Installed(None));
        }
        let share = share.unwrap_or_else(|| installer.shares(name, &[]));
        installer.set_available_to_all_choice(name, &[], share)?;
        Ok(Finished::Installed(share.then(|| installer.make_available(name, &[]))))
    };
    match request {
        Request::Install(index, i, share) => {
            family_at(&index, i).and_then(|f| installer.install(&index, &f, progress).and_then(|()| copy(&f.family, share)))
        }
        Request::InstallFile(index, i, path) => {
            family_at(&index, i).and_then(|f| installer.install_file(&index, &f, &path, progress).and_then(|()| copy(&f.family, None)))
        }
        _ => Err(StoreError::new("not an install")),
    }
}

/// The work of [`Request::ShareAtStart`]: returns the families a conflict refused.
fn share_at_start(installer: &dyn Installer) -> Result<Vec<(String, Vec<Conflict>)>, StoreError> {
    let mut refused = Vec::new();
    for (family, files) in installer.store_families() {
        let there = installer.is_available_to_all(&family, &files) && installer.not_yet_available(&family, &files).is_empty();
        if there || !installer.shares(&family, &files) {
            continue;
        }
        if let MadeAvailable::Refused(conflicts) = installer.make_available(&family, &files)? {
            refused.push((family, conflicts));
        }
    }
    Ok(refused)
}
