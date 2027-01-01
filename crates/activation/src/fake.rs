//! A backend that changes nothing outside itself, for tests: it keeps the set of registered
//! artifacts in memory, records every call, fails files on request and can stop mid-batch the
//! way a crash would.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::backend::{Artifact, FileJob, OsError, OsFonts};

/// One call into a [`Fake`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// [`OsFonts::artifact`] for this file.
    Artifact(PathBuf),
    /// [`OsFonts::register`] with these files.
    Register(Vec<PathBuf>),
    /// [`OsFonts::unregister`] with these artifacts.
    Unregister(Vec<Artifact>),
    /// [`OsFonts::is_registered`].
    IsRegistered(Artifact),
    /// [`OsFonts::refresh`].
    Refresh,
    /// [`OsFonts::check_supported`].
    CheckSupported,
}

/// Called with the registered set at the moment of a simulated crash.
type CrashHook = Box<dyn FnOnce(&BTreeSet<Artifact>) + Send>;

#[derive(Default)]
struct State {
    registered: BTreeSet<Artifact>,
    calls: Vec<Call>,
    failing: HashMap<PathBuf, OsError>,
    changes: usize,
    crash: Option<(usize, CrashHook)>,
    crashed: bool,
}

impl State {
    /// Whether the crash point is reached now, after `self.changes` changes; runs the hook once.
    fn crash_now(&mut self) -> bool {
        if !self.crashed && self.crash.as_ref().is_some_and(|(after, _)| *after == self.changes) {
            self.crashed = true;
            if let Some((_, hook)) = self.crash.take() {
                hook(&self.registered);
            }
        }
        self.crashed
    }
}

/// The test backend. Its artifact for a file is [`Artifact::Session`] with the file's path.
#[derive(Default)]
pub struct Fake {
    state: Mutex<State>,
    /// Held while the system answers no register or unregister; see [`Fake::hold`].
    gate: Mutex<()>,
}

/// What a dead [`Fake`] answers.
const CRASHED: &str = "the process crashed";

impl Fake {
    /// A system with these artifacts already registered (by someone else, or by an earlier run).
    pub fn with_registered(registered: impl IntoIterator<Item = Artifact>) -> Fake {
        let fake = Fake::default();
        fake.state().registered = registered.into_iter().collect();
        fake
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes every register and unregister of the file at `path` fail with `error`.
    pub fn fail(&self, path: impl Into<PathBuf>, error: OsError) {
        self.state().failing.insert(path.into(), error);
    }

    /// Lets registering or unregistering the file at `path` work again after [`Fake::fail`].
    pub fn work_again(&self, path: &Path) {
        self.state().failing.remove(path);
    }

    /// Simulates a crash once `changes` more files have been registered or unregistered (`0`: at
    /// the next register or unregister call). At that point `hook` gets the registered set, which is
    /// what the system holds after the crash; from then on the fake changes nothing and fails
    /// every register and unregister.
    pub fn crash_after(&self, changes: usize, hook: impl FnOnce(&BTreeSet<Artifact>) + Send + 'static) {
        let mut s = self.state();
        s.crash = Some((s.changes + changes, Box::new(hook)));
    }

    /// Has every register and unregister wait until the guard is dropped, as a slow system does.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the simulated crash happened.
    pub fn crashed(&self) -> bool {
        self.state().crashed
    }

    /// The artifacts registered now.
    pub fn registered(&self) -> BTreeSet<Artifact> {
        self.state().registered.clone()
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    fn artifact_of(path: &Path) -> Artifact {
        Artifact::Session { url: path.to_path_buf() }
    }
}

impl OsFonts for Fake {
    fn artifact(&self, job: &FileJob) -> Result<Artifact, OsError> {
        self.state().calls.push(Call::Artifact(job.path.clone()));
        Ok(Fake::artifact_of(&job.path))
    }

    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>> {
        let _answers = self.hold();
        let mut s = self.state();
        s.calls.push(Call::Register(jobs.iter().map(|j| j.path.clone()).collect()));
        jobs.iter()
            .map(|job| {
                if s.crash_now() {
                    return Err(OsError::Failed(CRASHED.into()));
                }
                if let Some(e) = s.failing.get(&job.path) {
                    return Err(e.clone());
                }
                let artifact = Fake::artifact_of(&job.path);
                s.registered.insert(artifact.clone());
                s.changes += 1;
                s.crash_now();
                Ok(artifact)
            })
            .collect()
    }

    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>> {
        let _answers = self.hold();
        let mut s = self.state();
        s.calls.push(Call::Unregister(artifacts.to_vec()));
        artifacts
            .iter()
            .map(|artifact| {
                if s.crash_now() {
                    return Err(OsError::Failed(CRASHED.into()));
                }
                if let Some(e) = s.failing.get(artifact.file()) {
                    return Err(e.clone());
                }
                s.registered.remove(artifact);
                s.changes += 1;
                s.crash_now();
                Ok(())
            })
            .collect()
    }

    fn is_registered(&self, artifact: &Artifact) -> bool {
        let mut s = self.state();
        s.calls.push(Call::IsRegistered(artifact.clone()));
        s.registered.contains(artifact)
    }

    fn refresh(&self) {
        self.state().calls.push(Call::Refresh);
    }

    fn check_supported(&self) -> Result<(), String> {
        self.state().calls.push(Call::CheckSupported);
        Ok(())
    }
}
