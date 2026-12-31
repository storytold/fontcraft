#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! The user's font library: the folders it watches, scanning them, font identity, the user's own
//! data about fonts, and queries over all of it. This crate has no UI.

pub mod activity;
pub mod cache;
pub mod check;
pub mod coverage;
pub mod face;
pub mod facts;
mod feature_samples;
pub mod id;
mod naming;
mod parallel;
pub mod scan;
pub mod service;
pub mod snapshot;
pub mod style_names;
pub mod traits;
mod unnamed;
pub mod watch;
pub mod webfont;

pub mod marks;
pub mod query;

pub use activity::{ActivationIndex, FaceActivity, FamilyActivity};
pub use check::{Check, Issue, check};
pub use coverage::Coverage;
pub use face::{FaceCopy, FaceFlags, FaceRecord, FamilyKey, Origin, Origins, ScannedFace, full_name};
pub use facts::{ColourFacts, FaceFacts, Feature, Heights};
pub use id::{FaceId, FileKey, Stamp};
pub use marks::{MarkId, MarksError, MarksIndex, MarksStore};
pub use naming::{plain_copy, takes_full_name};
pub use query::{
    ACTIVATION, Counts, FacetCounts, LookCounts, LookRange, Problem, Property, QueryEngine, RECENT_DAYS, Request, Results, SearchProblem,
    SidebarItem, Sort, Source, Standing, View, Warning,
};
pub use scan::{FONT_EXTENSIONS, FileEntry, Found, analyze_file, has_font_extension, read_file, scan, walk};
pub use service::{LibraryService, Options, Progress, Status, Wake};
pub use snapshot::{ClassHints, CopyChoices, Family, Grouping, Installed, Replaced, Snapshot};
pub use traits::{Category, Class, Look, Measure, Traits, analyze, family_category, family_look, family_primary_script, family_tags, tag_names};
pub use watch::WatchMode;
pub use webfont::{MAX_FONT_FILE, WebFont, font_bytes, plain_extension, read_font_file, unpack};
