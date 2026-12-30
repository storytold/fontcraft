//! The operating-system side of activation: what a backend does with a font file, and what it
//! leaves behind for the ledger to record.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ledger::path_text;

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
mod linux;
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
pub use linux::Linux;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacOs;

mod windows;
pub use windows::Windows;

/// One font file to register: what every backend needs to know about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileJob {
    /// The file, in place in the library.
    pub path: PathBuf,
    /// The file's sha256, lowercase hex.
    pub sha256: String,
    /// The full names of the faces in the file, in file order (Windows names its registry value
    /// after them).
    pub full_names: Vec<String>,
}

/// What registering a file left in the system, so it can be checked and undone exactly.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Artifact {
    /// Linux: a symbolic link of ours, in our folder of the user's fonts, to the file.
    Link {
        /// The link.
        #[serde(with = "path_text")]
        link: PathBuf,
        /// Where it points.
        #[serde(with = "path_text")]
        target: PathBuf,
    },
    /// Windows: a per-user font value in the registry naming the file, which is also loaded into
    /// the session.
    Registry {
        /// The value's name.
        value: String,
        /// The file it names.
        #[serde(with = "path_text")]
        path: PathBuf,
    },
    /// macOS: the file registered for the login session.
    Session {
        /// The file.
        #[serde(with = "path_text")]
        url: PathBuf,
    },
}

impl Artifact {
    /// The font file the registration names.
    pub fn file(&self) -> &Path {
        match self {
            Artifact::Link { target, .. } => target,
            Artifact::Registry { path, .. } => path,
            Artifact::Session { url } => url,
        }
    }
}

/// Why the system did not do what was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsError {
    /// Another font holds the place: a registry value naming another file, or a font with the
    /// same name the system refuses to load twice. The other font's file, when the system names
    /// it.
    Conflict(Option<PathBuf>),
    /// The system read the file and refused it as broken.
    Damaged(String),
    /// This system or configuration can't do it.
    Unsupported(String),
    /// Any other failure, as the system put it.
    Failed(String),
}

impl fmt::Display for OsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(Some(path)) => write!(f, "another font is in its place: {}", path.display()),
            Self::Conflict(None) => f.write_str("another font with the same name is already registered"),
            Self::Damaged(why) => write!(f, "the system refused the file: {why}"),
            Self::Unsupported(why) => f.write_str(why),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for OsError {}

/// Makes whole font files available to every app of the user and takes them away again.
///
/// Every call is idempotent: registering a file that is already registered is a no-op (or a
/// refresh), and unregistering an artifact that is not registered, or no longer ours, succeeds
/// without touching anything. A failed `register` leaves nothing registered for that job.
/// Results come back in the order of the input. [`OsFonts::refresh`] may run while another call does.
pub trait OsFonts: Send + Sync {
    /// The artifact `register` makes for `job`, worked out without changing the system, so the
    /// ledger can name it before the call.
    fn artifact(&self, job: &FileJob) -> Result<Artifact, OsError>;
    /// Registers each file; `Ok` holds the same artifact [`OsFonts::artifact`] gave.
    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>>;
    /// Removes each artifact; `Ok` means it is no longer registered as ours.
    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>>;
    /// Whether the artifact is in place and still means what it was made for.
    fn is_registered(&self, artifact: &Artifact) -> bool;
    /// Tells running apps that the fonts changed; called once after the changes, one batch or more.
    fn refresh(&self);
    /// Whether activation works on this system, or why not.
    fn check_supported(&self) -> Result<(), String>;
    /// Removes what registrations of ours left behind that no longer works and no ledger entry
    /// may name (Linux: links whose file is gone), through the checks `unregister` makes.
    fn prune(&self) -> Vec<(Artifact, Result<(), OsError>)> {
        Vec::new()
    }
}

/// The backend of the system this process runs on.
pub fn for_this_system() -> Box<dyn OsFonts> {
    #[cfg(windows)]
    let os: Box<dyn OsFonts> = Box::new(Windows::new());
    #[cfg(target_os = "macos")]
    let os: Box<dyn OsFonts> = Box::new(MacOs::new());
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
    let os: Box<dyn OsFonts> = Box::new(Linux::from_process());
    #[cfg(not(any(windows, unix)))]
    let os: Box<dyn OsFonts> = Box::new(Disabled);
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let os: Box<dyn OsFonts> = Box::new(Disabled);
    os
}

/// A backend shared with the code that made it (a test that inspects a [`crate::Fake`]).
impl<T: OsFonts + ?Sized> OsFonts for std::sync::Arc<T> {
    fn artifact(&self, job: &FileJob) -> Result<Artifact, OsError> {
        (**self).artifact(job)
    }

    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>> {
        (**self).register(jobs)
    }

    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>> {
        (**self).unregister(artifacts)
    }

    fn is_registered(&self, artifact: &Artifact) -> bool {
        (**self).is_registered(artifact)
    }

    fn refresh(&self) {
        (**self).refresh();
    }

    fn check_supported(&self) -> Result<(), String> {
        (**self).check_supported()
    }

    fn prune(&self) -> Vec<(Artifact, Result<(), OsError>)> {
        (**self).prune()
    }
}

/// The backend for a configuration that must not change the system (memory-only settings): it
/// registers nothing and says so.
#[derive(Clone, Copy, Debug, Default)]
pub struct Disabled;

/// What [`Disabled`] answers.
const DISABLED: &str = "activation is off in this configuration";

impl OsFonts for Disabled {
    fn artifact(&self, job: &FileJob) -> Result<Artifact, OsError> {
        Unavailable::new(DISABLED).artifact(job)
    }

    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>> {
        Unavailable::new(DISABLED).register(jobs)
    }

    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>> {
        Unavailable::new(DISABLED).unregister(artifacts)
    }

    fn is_registered(&self, _artifact: &Artifact) -> bool {
        false
    }

    fn refresh(&self) {}

    fn check_supported(&self) -> Result<(), String> {
        Err(DISABLED.into())
    }
}

/// [`Disabled`] with the reason it is off, for a configuration whose activation is off for a cause
/// the user can act on: it answers `reason` where `Disabled` says the configuration has it off.
#[derive(Clone, Debug)]
pub struct Unavailable {
    reason: String,
}

impl Unavailable {
    /// A backend that registers nothing and says `reason` why.
    pub fn new(reason: impl Into<String>) -> Self {
        Unavailable { reason: reason.into() }
    }
}

impl OsFonts for Unavailable {
    fn artifact(&self, _job: &FileJob) -> Result<Artifact, OsError> {
        Err(OsError::Unsupported(self.reason.clone()))
    }

    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>> {
        jobs.iter().map(|_| Err(OsError::Unsupported(self.reason.clone()))).collect()
    }

    // An error, not `Ok`, so a ledger opened with this backend keeps every entry.
    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>> {
        artifacts.iter().map(|_| Err(OsError::Unsupported(self.reason.clone()))).collect()
    }

    fn is_registered(&self, _artifact: &Artifact) -> bool {
        false
    }

    fn refresh(&self) {}

    fn check_supported(&self) -> Result<(), String> {
        Err(self.reason.clone())
    }
}
