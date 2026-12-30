//! The fonts of documents the user picks or drops on the window: which of them are active, in the
//! library or online.
//!
//! One document after the other is read in a process of its own ([`craft_font_documents`]) and its
//! fonts are matched on a worker thread; [`super::documents_ui`] moves them on once a pass and
//! asks. [`Library::follow_documents`] hands downloads to the online store.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use craft::egui::Context;
use craft::font_catalog::Source;
use craft::font_manager::Catalog;
use craft::font_manager::index::{Family, FontFile, Index, source_label};
use craft_font_activation::{ActivationState, Blocked, FaceState, OsError, Waiting};
use craft_font_documents::{Kind, NeededFont, Reading, Unread};
use craft_font_library::{FaceId, Snapshot, has_font_extension};

use super::Library;
use crate::remote::details::weight_name;

/// A document being read; dropping it stops the reading.
pub(crate) trait DocumentReading {
    /// The document's fonts, or why they are not known, once there.
    fn poll(&self) -> Option<Result<Vec<NeededFont>, Unread>>;
}

impl DocumentReading for Reading {
    fn poll(&self) -> Option<Result<Vec<NeededFont>, Unread>> {
        Reading::poll(self)
    }
}

/// A document that could not even be begun.
struct Failed;

impl DocumentReading for Failed {
    fn poll(&self) -> Option<Result<Vec<NeededFont>, Unread>> {
        Some(Err(Unread::Stopped))
    }
}

/// A family of the online index, by its source and name: its place in the index may change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub source: String,
    pub family: String,
}

/// A family that was not downloaded, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NotDownloaded {
    pub family: String,
    pub reason: Reason,
}

/// Why a family was not downloaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// Another font with its names is installed.
    InTheWay,
    /// Downloads were turned off after the user was asked.
    Off,
    /// The online index has it no longer.
    Unlisted,
    /// What the store reported.
    Failed(String),
}

/// What downloads for a document can do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Downloads {
    /// The user has font downloads off.
    #[default]
    Off,
    /// The store can't give its fonts to other apps here.
    Unsupported,
    /// Allowed; the user keeps new fonts in the Craft apps unless asked otherwise.
    CraftApps,
    /// Allowed, for every app.
    AllApps,
}

impl Downloads {
    /// Whether the user can be offered a download.
    pub fn offered(self) -> bool {
        matches!(self, Downloads::CraftApps | Downloads::AllApps)
    }
}

/// The online fonts, as far as documents need them.
pub(crate) trait DocumentStore {
    fn downloads(&self) -> Downloads;

    /// Downloads `wanted` for every app.
    fn install(&mut self, ctx: &Context, wanted: Vec<Wanted>);

    /// The downloads asked for with [`DocumentStore::install`] that failed since the last call.
    fn take_failed(&mut self) -> Vec<NotDownloaded>;
}

/// A font of the library to activate for a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FromLibrary {
    pub name: String,
    pub faces: Vec<FaceId>,
}

/// A font to download for a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FromOnline {
    pub wanted: Wanted,
    /// The source's name.
    pub source: String,
    /// The download's size in bytes.
    pub size: u64,
}

/// Why a font can't be activated or downloaded for a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stuck {
    /// The system ships a font of its name.
    InSystem,
    /// Another font of its name is installed, active or about to be.
    InTheWay,
    /// Its file is damaged.
    Damaged,
    /// Its folder is unavailable, or its file gone from there.
    Away,
    /// The system refused it, or can't use its file.
    Refused,
}

impl Stuck {
    /// Why a face in `state` can't be activated now; `None` when it can, or is active.
    fn of(state: &FaceState) -> Option<Stuck> {
        Some(match state {
            FaceState::Blocked(Blocked::Conflict(_)) => Stuck::InSystem,
            FaceState::Failed(OsError::Conflict(_)) => Stuck::InTheWay,
            FaceState::Blocked(Blocked::Damaged(_)) | FaceState::Failed(OsError::Damaged(_)) => Stuck::Damaged,
            FaceState::Waiting(Waiting::Offline | Waiting::Missing) => Stuck::Away,
            FaceState::Failed(_) | FaceState::Unsupported(_) => Stuck::Refused,
            FaceState::Inactive | FaceState::Pending | FaceState::Active | FaceState::Implied | FaceState::Installed => return None,
        })
    }
}

/// What can be done for a document's fonts that aren't active.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Offer {
    pub library: Vec<FromLibrary>,
    pub online: Vec<FromOnline>,
    /// The fonts that are there but can't be used.
    pub stuck: Vec<(String, Stuck)>,
    /// The fonts that are neither in the library nor online.
    pub missing: Vec<String>,
    /// All of these, as the document names them.
    pub fonts: Vec<NeededFont>,
}

impl Offer {
    /// The faces to activate.
    pub fn faces(&self) -> Vec<FaceId> {
        self.library.iter().flat_map(|font| font.faces.iter().copied()).collect()
    }

    /// Whether there is something to do; downloads count while they are `allowed`.
    pub fn helps(&self, allowed: bool) -> bool {
        !self.library.is_empty() || (allowed && !self.online.is_empty())
    }
}

/// A document's fonts, matched.
pub(super) struct Matched {
    /// The document names no fonts.
    pub none: bool,
    /// For the fonts the user hasn't answered about.
    pub offer: Offer,
    /// The user has answered about some that still aren't active.
    pub answered: bool,
}

/// How far the document at hand is.
pub(super) enum Step {
    Reading(Box<dyn DocumentReading>),
    /// Its fonts are known; the library may still be listing its own.
    Read(Vec<NeededFont>),
    Matching(Receiver<Matched>),
}

/// The document at hand.
pub(super) struct Current {
    pub path: PathBuf,
    pub step: Step,
    pub since: Instant,
}

/// What came of the last documents, for the notice over the view.
#[derive(Default)]
pub(super) struct Outcome {
    pub lines: Vec<String>,
    /// Something went wrong or is missing.
    pub trouble: bool,
    /// Documents that were not asked about, as the user has answered about their fonts.
    pub answered: Vec<PathBuf>,
}

/// Begins to read a document.
type Read = Box<dyn Fn(&Context, PathBuf) -> Box<dyn DocumentReading>>;

/// What the library keeps for documents whose fonts the user wants.
pub(crate) struct State {
    read: Read,
    /// Documents to read after the one at hand.
    pub(super) todo: VecDeque<PathBuf>,
    pub(super) current: Option<Current>,
    /// The document of the open question, and the fonts it lists.
    pub(super) asked: Option<(PathBuf, Vec<NeededFont>)>,
    /// The fonts of each document the user has answered about since the app started, whatever the
    /// answer was.
    pub(super) answered: HashMap<PathBuf, HashSet<NeededFont>>,
    pub(super) outcome: Outcome,
    /// Downloads to start.
    pub(super) downloads: Vec<Wanted>,
    /// Failed downloads to report.
    pub(super) failed: Vec<NotDownloaded>,
    /// What downloads can do, as last read.
    pub(super) can_download: Downloads,
    /// The app is quitting: nothing new is begun or asked.
    pub quitting: bool,
}

impl Default for State {
    fn default() -> State {
        let read = |ctx: &Context, path: PathBuf| -> Box<dyn DocumentReading> {
            let wake = ctx.clone();
            match std::env::current_exe() {
                Ok(program) => Box::new(Reading::start(program, path, move || wake.request_repaint())),
                Err(e) => {
                    log::warn!("the app's own program can't be found: {e}");
                    Box::new(Failed)
                }
            }
        };
        State {
            read: Box::new(read),
            todo: VecDeque::new(),
            current: None,
            asked: None,
            answered: HashMap::new(),
            outcome: Outcome::default(),
            downloads: Vec::new(),
            failed: Vec::new(),
            can_download: Downloads::Off,
            quitting: false,
        }
    }
}

impl State {
    /// Reads documents with `read` in place of a second process.
    #[cfg(test)]
    pub(super) fn set_read(&mut self, read: Read) {
        self.read = read;
    }

    /// Whether a document is being read or matched, or waits for that.
    pub(super) fn busy(&self) -> bool {
        self.current.is_some() || !self.todo.is_empty()
    }

    /// Begins the next document.
    pub(super) fn begin_next(&mut self, ctx: &Context) {
        if let Some(path) = self.todo.pop_front() {
            let step = Step::Reading((self.read)(ctx, path.clone()));
            self.current = Some(Current { path, step, since: Instant::now() });
        }
    }

    /// Ends the document at hand and forgets those that wait.
    pub(crate) fn stop(&mut self) {
        self.todo.clear();
        self.current = None;
    }
}

/// Whether `path` is a document to look for fonts in, not a font to import.
pub(super) fn is_document(path: &Path) -> bool {
    !has_font_extension(path) && Kind::of(path).is_some()
}

/// The file name of `path`, to show.
pub(super) fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

impl Library {
    /// Looks for the fonts of the documents at `paths`, one after the other.
    pub(crate) fn open_documents(&mut self, paths: Vec<PathBuf>) {
        let state = &mut self.documents;
        if !state.busy() {
            state.outcome = Outcome::default();
        }
        for path in paths {
            let known = state.current.as_ref().is_some_and(|current| current.path == path) || state.todo.contains(&path);
            if !known {
                state.todo.push_back(path);
            }
        }
        self.repaint.request_repaint();
    }

    /// Hands the downloads the user agreed to over to `store`, and takes in those that failed.
    pub(crate) fn follow_documents(&mut self, ctx: &Context, store: &mut dyn DocumentStore) {
        let wanted = std::mem::take(&mut self.documents.downloads);
        if !wanted.is_empty() {
            store.install(ctx, wanted);
        }
        self.documents.failed.extend(store.take_failed());
        if self.documents.busy() {
            self.documents.can_download = store.downloads();
        }
    }

    /// The fonts of the library, the system and the online index as they are now, to match a
    /// document's with on another thread.
    pub(super) fn matcher(&self) -> Matcher {
        Matcher {
            snapshot: Arc::clone(&self.snapshot),
            state: self.activation.state_arc(),
            catalog: self.installed.catalog(),
            listed: self.installed_files.iter().flatten().map(|(path, _)| path.clone()).collect(),
            index: self.also_in.index().cloned(),
        }
    }
}

/// See [`Library::matcher`].
pub(super) struct Matcher {
    snapshot: Arc<Snapshot>,
    state: Arc<ActivationState>,
    catalog: Arc<Catalog>,
    /// The files of the fonts installed on the system.
    listed: HashSet<PathBuf>,
    index: Option<Arc<Index>>,
}

impl Matcher {
    /// Matches a document's `fonts`, those the user has `answered` about apart.
    pub fn matched(&self, fonts: Vec<NeededFont>, answered: &HashSet<NeededFont>) -> Matched {
        let none = fonts.is_empty();
        let (old, new): (Vec<NeededFont>, Vec<NeededFont>) = fonts.into_iter().partition(|font| answered.contains(font));
        let answered = !old.is_empty() && !self.offer(&old).fonts.is_empty();
        Matched { none, offer: self.offer(&new), answered }
    }

    /// What can be done for those of `fonts` that no app can use now. A font counts as there when
    /// it is installed or active; else the library's comes before one to download.
    pub fn offer(&self, fonts: &[NeededFont]) -> Offer {
        let installed = self.installed_names();
        let library = self.library_names();
        let index = self.index.as_deref();
        let mut offer = Offer::default();
        let mut offered = HashSet::new();
        // Each family to download, with the names the document asks for it by.
        let mut downloads: Vec<(FromOnline, Vec<String>)> = Vec::new();
        let on = |have: &Named<FaceId>| {
            let state = self.state.face(have.value);
            matches!(state, FaceState::Active | FaceState::Implied | FaceState::Installed | FaceState::Pending)
        };
        for font in fonts {
            let names = |exact: bool| if exact { font.postscript.as_deref() } else { font.family.as_deref() };
            let found = index.and_then(|index| Some((index, online(index, font)?)));
            // The style the document names decides; its family stands in where no font has that name.
            let mut done = false;
            let mut there = false;
            let mut stuck = None;
            for exact in [true, false] {
                if !exact
                    && let Some((_, family)) = found
                    && has_style(family, font)
                {
                    break;
                }
                let Some(name) = names(exact).map(folded) else { continue };
                let matching: Vec<&Named<FaceId>> = library.iter().filter(|have| have.is(&name, exact)).collect();
                if installed.iter().any(|have| have.is(&name, exact)) || matching.iter().copied().any(&on) {
                    there = true;
                    break;
                }
                // One that waits for its folder, is blocked or failed would only fail again.
                let off = |have: &&Named<FaceId>| *self.state.face(have.value) == FaceState::Inactive;
                stuck = stuck.or_else(|| matching.iter().find_map(|have| Stuck::of(self.state.face(have.value))));
                let faces: Vec<FaceId> = matching.into_iter().filter(off).map(|have| have.value).filter(|face| offered.insert(*face)).collect();
                if !faces.is_empty() {
                    offer.library.push(FromLibrary { name: font.name().to_owned(), faces });
                    done = true;
                    break;
                }
                if library.iter().any(|have| have.is(&name, exact) && offered.contains(&have.value)) {
                    done = true;
                    break;
                }
            }
            if there {
                continue;
            }
            offer.fonts.push(font.clone());
            if done {
                continue;
            }
            // Where another font holds the name, a download would be held back too.
            if let Some(why) = stuck.filter(|why| matches!(why, Stuck::InSystem | Stuck::InTheWay) || found.is_none()) {
                offer.stuck.push((font.name().to_owned(), why));
                continue;
            }
            match found {
                Some((index, family)) => {
                    let wanted = Wanted { source: family.source.clone(), family: family.family.clone() };
                    let name = font.postscript.as_deref().filter(|_| has_style(family, font)).unwrap_or(font.name()).to_owned();
                    if let Some((_, names)) = downloads.iter_mut().find(|(have, _)| have.wanted == wanted) {
                        names.push(name);
                        continue;
                    }
                    let online = FromOnline { wanted, source: source_label(index, family).0.to_owned(), size: family.size() };
                    downloads.push((online, vec![name]));
                }
                None => offer.missing.push(font.name().to_owned()),
            }
        }
        // A family can't be downloaded beside one of its name that is installed, active or about to be.
        for (online, names) in downloads {
            let name = folded(&online.wanted.family);
            let mut same = library.iter().filter(|have| have.is(&name, false));
            if installed.iter().any(|have| have.is(&name, false)) || same.any(|have| on(have) || offered.contains(&have.value)) {
                offer.stuck.extend(names.into_iter().map(|name| (name, Stuck::InTheWay)));
            } else {
                offer.online.push(online);
            }
        }
        offer
    }

    /// The names of the fonts every app on the computer sees. The files activation put in place are
    /// not among them, nor are those the font store keeps for the Craft apps.
    fn installed_names(&self) -> Vec<Named<()>> {
        let faces = self.catalog.scanned_faces();
        let faces = faces.iter().filter(|face| face.source != Source::Store && face.path.as_ref().is_none_or(|path| self.listed.contains(path)));
        faces
            .map(|face| {
                let families = std::iter::once(&face.family).chain(&face.legacy_family).chain(face.localized_families.iter().map(|name| &name.name));
                Named::new((), families.map(String::as_str), &face.style, face.postscript_name.as_deref())
            })
            .collect()
    }

    /// The names of the library's fonts.
    fn library_names(&self) -> Vec<Named<FaceId>> {
        let faces = self.snapshot.faces.iter().filter(|face| face.in_library());
        faces
            .filter_map(|record| {
                let (_, face) = self.snapshot.preferred(record)?;
                let families = std::iter::once(&face.family).chain(&face.localized_families).map(String::as_str);
                Some(Named::new(record.id, families, &face.style, face.postscript_name.as_deref()))
            })
            .collect()
    }
}

/// A font's names, folded to compare.
struct Named<T> {
    value: T,
    /// The names a document may give the font's family.
    families: Vec<String>,
    postscript: Option<String>,
}

impl<T> Named<T> {
    fn new<'a>(value: T, families: impl Iterator<Item = &'a str>, style: &str, postscript: Option<&str>) -> Named<T> {
        let mut names = Vec::new();
        for family in families.map(folded) {
            names.extend(style_families(&family, &folded(style)));
            names.push(family);
        }
        Named { value, families: names, postscript: postscript.map(folded) }
    }

    /// Whether `name` is the font's PostScript name (`exact`), or one of its family's.
    fn is(&self, name: &str, exact: bool) -> bool {
        if exact { self.postscript.as_deref() == Some(name) } else { self.families.iter().any(|family| family == name) }
    }
}

/// The names of families of their own that `style` of `family` goes by: Windows' apps list a
/// family's styles in fours, so "Sans Light" is a family with the styles Regular and Italic.
fn style_families(family: &str, style: &str) -> Vec<String> {
    let mut names = Vec::new();
    if !style.is_empty() {
        names.push(format!("{family} {style}"));
        for ending in [" bold italic", " italic", " oblique", " bold"] {
            if let Some(weight) = style.strip_suffix(ending) {
                names.push(format!("{family} {weight}"));
            }
        }
    }
    names
}

fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Whether `family` has the very style `font` names.
fn has_style(family: &Family, font: &NeededFont) -> bool {
    let has = |name: &str| family.files.iter().any(|file| file.postscript.iter().any(|have| have.eq_ignore_ascii_case(name)));
    font.postscript.as_deref().is_some_and(has)
}

/// The names of a file's styles: its named instances', and what its weight and slant are called.
fn styles_of(file: &FontFile) -> Vec<String> {
    let weight = weight_name(file.weight);
    let own = match (file.is_italic(), weight) {
        (true, "Regular") => "Italic".to_owned(),
        (true, weight) => format!("{weight} Italic"),
        (false, weight) => weight.to_owned(),
    };
    std::iter::once(own).chain(file.instances.iter().map(|instance| instance.name.clone())).collect()
}

/// The family of `index` that has `font`; of several sources, the index's first.
fn online<'a>(index: &'a Index, font: &NeededFont) -> Option<&'a Family> {
    if let Some(found) = index.families().iter().find(|family| has_style(family, font)) {
        return Some(found);
    }
    let name = folded(font.family.as_deref()?);
    if let Some(found) = index.families().iter().find(|family| folded(&family.family) == name) {
        return Some(found);
    }
    index.families().iter().find(|family| {
        let own = folded(&family.family);
        // "ExtraLight" is also written "Extra Light".
        let joined = |name: &str| name.replace(' ', "");
        let is_name = |style: String| style_families(&own, &folded(&style)).iter().any(|have| joined(have) == joined(&name));
        name.starts_with(&own) && family.files.iter().flat_map(styles_of).any(is_name)
    })
}

/// `wanted` by their places in `index`; those it no longer lists are left out.
pub(crate) fn places(index: &Arc<Index>, wanted: &[Wanted]) -> BTreeMap<usize, Wanted> {
    let at = |want: &Wanted| index.families().iter().position(|family| family.source == want.source && family.family == want.family);
    wanted.iter().filter_map(|want| Some((at(want)?, want.clone()))).collect()
}
