//! The fonts of documents opened in other apps: which of them are active, in the library or
//! online, and what the setting `document_fonts` does about the rest.
//!
//! [`Library::follow_documents`] runs before each frame, also while the window is minimised.
//! The question it may lead to is a dialog of the window's ([`super::documents_ui`]).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::egui::{Context, UserAttentionType, ViewportCommand};
use craft::font_catalog::Source;
use craft::font_manager::index::{Family, Index, source_label};
use craft_font_activation::FaceState;
use craft_font_documents::{NeededFont, Opened, Sight, Unread, Watcher};
use craft_font_library::FaceId;

use super::Library;
use super::activation::ASK_ABOVE;
use crate::prefs::DocumentFonts;

/// How many families are downloaded for one document without a question.
const DOWNLOAD_ASK_ABOVE: usize = 10;
/// The most documents that wait for the library or for an answer; an older one is dropped.
const MOST_WAITING: usize = 20;

/// Where the opened documents come from.
pub(crate) trait Openings {
    fn next_opened(&self) -> Option<Opened>;
}

impl Openings for Watcher {
    fn next_opened(&self) -> Option<Opened> {
        Watcher::next_opened(self)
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

    /// Downloads `wanted`: for every app when `for_all`, else where the store's setting puts them.
    fn install(&mut self, ctx: &Context, wanted: Vec<Wanted>, for_all: bool);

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

/// What can be done for a document's fonts that aren't active.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Offer {
    pub library: Vec<FromLibrary>,
    pub online: Vec<FromOnline>,
    /// The fonts that are neither in the library nor online.
    pub missing: Vec<String>,
}

impl Offer {
    /// The faces to activate.
    pub fn faces(&self) -> Vec<FaceId> {
        self.library.iter().flat_map(|font| font.faces.iter().copied()).collect()
    }

    /// Whether there is something to do; downloads count while they are `allowed`.
    fn helps(&self, allowed: bool) -> bool {
        !self.library.is_empty() || (allowed && !self.online.is_empty())
    }
}

/// What the Settings window says of the last document whose fonts could not all be found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    Unread(Unread),
    /// The fonts that are nowhere.
    Missing(Vec<String>),
}

/// Starts the watching of opened documents.
type Start = Box<dyn Fn(&Context) -> Option<Box<dyn Openings>>>;

/// What the library keeps for the documents opened in other apps.
pub(crate) struct State {
    start: Start,
    openings: Option<Box<dyn Openings>>,
    /// The watching was started, or can't be.
    tried: bool,
    /// Documents to look at once the library has listed its fonts.
    unseen: VecDeque<Opened>,
    /// Documents to ask about.
    pub(super) asking: VecDeque<Opened>,
    /// The document of the open question.
    pub(super) asked: Option<PathBuf>,
    /// Documents the user answered with Not Now since the app started. Saving a document can look
    /// like opening it, so they are not asked about again.
    pub(super) declined: HashSet<PathBuf>,
    /// Downloads to start, and whether for every app.
    pub(super) downloads: Vec<(Vec<Wanted>, bool)>,
    /// Failed downloads to report.
    pub(super) failed: Vec<NotDownloaded>,
    /// What downloads can do, as read for the last document.
    pub(super) can_download: Downloads,
    /// The last document whose fonts could not all be found, by its file name.
    pub trouble: Option<(String, Trouble)>,
    /// How much can be seen, read as Settings opens.
    pub sight: Option<Sight>,
}

impl Default for State {
    fn default() -> State {
        let start = |ctx: &Context| {
            let wake = ctx.clone();
            Watcher::start(move || wake.request_repaint()).map(|watcher| Box::new(watcher) as Box<dyn Openings>)
        };
        State {
            start: Box::new(start),
            openings: None,
            tried: false,
            unseen: VecDeque::new(),
            asking: VecDeque::new(),
            asked: None,
            declined: HashSet::new(),
            downloads: Vec::new(),
            failed: Vec::new(),
            can_download: Downloads::Off,
            trouble: None,
            sight: None,
        }
    }
}

impl State {
    /// Watches with `start` in place of the system.
    #[cfg(test)]
    pub(super) fn set_start(&mut self, start: Start) {
        self.start = start;
    }

    /// Stops watching and forgets every document.
    fn stop(&mut self) {
        self.openings = None;
        self.tried = false;
        self.unseen.clear();
        self.asking.clear();
        self.trouble = None;
    }
}

/// The file name of `path`, to show.
pub(super) fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

impl Library {
    /// Starts and stops the watching as the setting says, looks at the documents opened since the
    /// last call, and activates or queues a question for what they need. It works while the window
    /// is minimised, when nothing else brings the library up to date.
    pub(crate) fn follow_documents(&mut self, ctx: &Context, store: &mut dyn DocumentStore) {
        for (wanted, for_all) in std::mem::take(&mut self.documents.downloads) {
            store.install(ctx, wanted, for_all);
        }
        self.documents.failed.extend(store.take_failed());
        let mode = self.settings.lock().get().activation.document_fonts;
        if mode == DocumentFonts::Off {
            if self.documents.tried {
                self.documents.stop();
            }
            return;
        }
        if !std::mem::replace(&mut self.documents.tried, true) {
            self.documents.openings = (self.documents.start)(ctx);
        }
        while let Some(opened) = self.documents.openings.as_ref().and_then(|openings| openings.next_opened()) {
            queue(&mut self.documents.unseen, opened);
        }
        if self.documents.unseen.is_empty() {
            return;
        }
        self.sync(self.focused);
        // What the library reads wakes the window when it is done.
        if !self.knows_installed() || self.status.progress.is_some() || self.activation.state().refused.is_some() {
            return;
        }
        self.documents.can_download = store.downloads();
        for opened in std::mem::take(&mut self.documents.unseen) {
            self.look_at(ctx, opened, mode);
        }
    }

    /// Does for the fonts of `opened` what `mode` says.
    fn look_at(&mut self, ctx: &Context, opened: Opened, mode: DocumentFonts) {
        let fonts = match &opened.fonts {
            Ok(fonts) => fonts,
            Err(why) => {
                self.documents.trouble = Some((file_name(&opened.path), Trouble::Unread(why.clone())));
                return;
            }
        };
        let offer = self.offer_for(fonts);
        if !offer.missing.is_empty() {
            self.documents.trouble = Some((file_name(&opened.path), Trouble::Missing(offer.missing.clone())));
        }
        // Without a question the user's own choice of who gets new fonts holds, and a font kept in
        // the Craft apps would not help the document's app.
        let allowed = match mode {
            DocumentFonts::WithoutAsking => self.documents.can_download == Downloads::AllApps,
            _ => self.documents.can_download.offered(),
        };
        if !offer.helps(allowed) {
            return;
        }
        let faces = offer.faces();
        // As when the user turns on many fonts at once, a document with very many is asked about.
        let many = faces.len() > ASK_ABOVE || (allowed && offer.online.len() > DOWNLOAD_ASK_ABOVE);
        if mode == DocumentFonts::WithoutAsking && !many {
            self.activate_confirmed(faces, None);
            if allowed && !offer.online.is_empty() {
                self.documents.downloads.push((offer.online.into_iter().map(|font| font.wanted).collect(), false));
                ctx.request_repaint();
            }
            return;
        }
        if self.documents.declined.contains(&opened.path) {
            return;
        }
        queue(&mut self.documents.asking, opened);
        ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(UserAttentionType::Informational));
        ctx.request_repaint();
    }

    /// The offer for the next document to ask about, with its path. A document whose fonts became
    /// active meanwhile is passed over.
    pub(super) fn next_offer(&mut self) -> Option<(PathBuf, Offer)> {
        while let Some(opened) = self.documents.asking.pop_front() {
            let offer = self.offer_for(opened.fonts.as_deref().unwrap_or_default());
            if offer.helps(self.documents.can_download.offered()) && !self.documents.declined.contains(&opened.path) {
                return Some((opened.path, offer));
            }
        }
        None
    }

    /// What can be done for those of `fonts` that no app can use now. A font counts as there when
    /// it is installed or active; else the library's comes before one to download.
    pub(super) fn offer_for(&self, fonts: &[NeededFont]) -> Offer {
        let installed = self.installed_names();
        let library = self.library_names();
        let index = self.also_in.index();
        let mut offer = Offer::default();
        let mut offered = HashSet::new();
        for font in fonts {
            let names = |exact: bool| if exact { font.postscript.as_deref() } else { font.family.as_deref() };
            // The style the document names decides; its family stands in where no font has that name.
            let mut done = false;
            for exact in [true, false] {
                let Some(name) = names(exact).map(folded) else { continue };
                let there = installed.iter().any(|have| have.is(&name, exact));
                let matching: Vec<&Named<FaceId>> = library.iter().filter(|have| have.is(&name, exact)).collect();
                let on = |have: &&Named<FaceId>| {
                    matches!(
                        self.activation.state().face(have.value),
                        FaceState::Active | FaceState::Implied | FaceState::Installed | FaceState::Pending
                    )
                };
                if there || matching.iter().any(on) {
                    done = true;
                    break;
                }
                // One that waits for its folder, is blocked or failed would only fail again.
                let off = |have: &&Named<FaceId>| *self.activation.state().face(have.value) == FaceState::Inactive;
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
            if done {
                continue;
            }
            match index.and_then(|index| Some((index, online(index, font)?))) {
                Some((index, family)) => {
                    let wanted = Wanted { source: family.source.clone(), family: family.family.clone() };
                    if !offer.online.iter().any(|have| have.wanted == wanted) {
                        offer.online.push(FromOnline { wanted, source: source_label(index, family).0.to_owned(), size: family.size() });
                    }
                }
                None => offer.missing.push(font.name().to_owned()),
            }
        }
        offer
    }

    /// The names of the fonts every app on the computer sees. The files activation put in place are
    /// not among them, nor are those the font store keeps for the Craft apps.
    fn installed_names(&self) -> Vec<Named<()>> {
        let listed: HashSet<&Path> = self.installed_files.iter().flatten().map(|(path, _)| path.as_path()).collect();
        let faces = self.installed.faces();
        let faces = faces.iter().filter(|face| face.source != Source::Store && face.path.as_ref().is_none_or(|path| listed.contains(path.as_path())));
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

/// `opened` at the end of `queue`, in place of the same document's earlier entry.
fn queue(queue: &mut VecDeque<Opened>, opened: Opened) {
    queue.retain(|have| have.path != opened.path);
    if queue.len() >= MOST_WAITING {
        queue.pop_front();
    }
    queue.push_back(opened);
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

/// The family of `index` that has `font`; of several sources, the index's first.
fn online<'a>(index: &'a Index, font: &NeededFont) -> Option<&'a Family> {
    if let Some(name) = font.postscript.as_deref() {
        let has = |family: &&Family| family.files.iter().any(|file| file.postscript.iter().any(|have| have.eq_ignore_ascii_case(name)));
        if let Some(found) = index.families().iter().find(has) {
            return Some(found);
        }
    }
    let name = folded(font.family.as_deref()?);
    if let Some(found) = index.families().iter().find(|family| folded(&family.family) == name) {
        return Some(found);
    }
    index.families().iter().find(|family| {
        let own = folded(&family.family);
        let styles = family.files.iter().flat_map(|file| std::iter::once(&file.style).chain(file.instances.iter().map(|instance| &instance.name)));
        name.starts_with(&own) && styles.map(|style| folded(style)).any(|style| style_families(&own, &style).contains(&name))
    })
}

/// `wanted` by their places in `index`; those it no longer lists are left out.
pub(crate) fn places(index: &Arc<Index>, wanted: &[Wanted]) -> BTreeMap<usize, Wanted> {
    let at = |want: &Wanted| index.families().iter().position(|family| family.source == want.source && family.family == want.family);
    wanted.iter().filter_map(|want| Some((at(want)?, want.clone()))).collect()
}
