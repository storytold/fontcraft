#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! Font activation: making fonts of the user's library available to every app of the user, and
//! undoing it. This crate holds the ledger of what is activated, the operating-system backends
//! and the recovery that settles the ledger and the system after a crash. It has no UI.

pub mod backend;
pub mod conflicts;
pub mod fake;
pub mod journal;
pub mod ledger;
pub mod lock;
pub mod service;
pub mod unpacked;

pub use backend::{Artifact, Disabled, FileJob, OsError, OsFonts, Unavailable, for_this_system};
pub use fake::Fake;
pub use journal::{Applied, Batch, Journal, JournalError, NewFile, Progress, ReadOnly, Settled, sha256_bytes, sha256_file};
pub use ledger::{FileState, Intent, Ledger, LedgerFile, LedgerStore, Unusable};
pub use lock::ActivationLock;
pub use service::{
    ActivationService, ActivationState, Answers, Blocked, Config, DamagedFile, Decision, FaceState, QUIT_WAIT, Refused, Request, Resolution, Waiting,
    deactivate_everything,
};

/// The activation folder's name in the app's local data folder
/// (`craft_settings::paths::data_dir(<settings id>)`).
pub const FOLDER: &str = "activation";
