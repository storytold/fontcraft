//! The user's font library in the window: the library service and the user's data, what the
//! sidebar has picked, and the changes the sidebar and the body ask for.

pub mod activation;
pub(crate) mod activation_ui;
mod also_in;
mod caches;
mod cards;
pub mod commands;
pub mod compare;
pub mod copies;
pub mod details;
pub(crate) mod duplicates;
pub mod export;
pub mod faces;
mod facts_cache;
mod feature_about;
pub mod features_ui;
pub(crate) mod filters;
#[cfg(test)]
pub(crate) mod flow_tests;
pub mod folders;
mod glyphs;
mod import;
pub mod layout;
pub mod marks_ui;
pub mod preview;
pub mod print;
pub mod reveal;
pub mod samples;
pub mod sidebar;
mod smart_ui;
pub mod sources;
pub mod styles;
#[cfg(debug_assertions)]
mod synthetic;
mod tabs;
pub mod toolbar;
pub mod topbar;
pub mod trash;
mod tray_menu;
pub mod view;

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashSet};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft::behavior::{DisplayOrder as _, Selection};
use craft::egui::Context;
use craft::host::{Host, PickId, PickRequest, Picked};
use craft::i18n::{Collator, Folder, Format};
use craft::settings::{SaveStatus, SharedSettings};
use craft_font_library::{
    ClassHints, Counts, FaceId, FacetCounts, FamilyKey, Grouping, LibraryService, MarkId, MarksError, MarksStore, Options, Origin, QueryEngine,
    Request, Snapshot, Source, Status, View,
};

use craft::ui::dialog::{DialogHost, DialogResult, StandardPrompt};
use craft::ui::patterns::form_dialogs::{AboutInfo, AboutLink, Credits, HostedAbout};
use craft::ui::runtime::env::{Label, RootEnv, WheelSpeed};
use craft::ui::runtime::open;

use crate::prefs::{self, DataPlace, Filters, FolderOrder, LibraryView, Prefs};
use crate::updates::Updates;
use crate::words::LibraryWords;
use folders::FolderNode;

/// The guide to the search box's words and filters, `docs/search.md` in the repository.
pub const SEARCH_GUIDE: &str = "https://github.com/storytold/fontcraft/blob/main/docs/search.md";

/// The purpose the folder picker remembers its last folder under.
const PICK_PURPOSE: &str = "library-folder";
/// The file picker's purpose for font files to import, under which it remembers its folder.
const IMPORT_PURPOSE: &str = "library-import";
/// How often the window looks whether the installed fonts' first scan has ended, at first and
/// after `INSTALLED_QUICK`, when the scan is a long one.
const INSTALLED_WAIT: (Duration, Duration) = (Duration::from_millis(250), Duration::from_secs(1));
const INSTALLED_QUICK: Duration = Duration::from_secs(10);
/// How long the status bar shows Rescan Folders at least, so a rescan that finds nothing new is
/// still seen to happen.
const RESCAN_SHOWN: Duration = Duration::from_millis(700);
/// How often the window looks again whether Rescan Folders ended.
const RESCAN_REPAINT: Duration = Duration::from_millis(100);

/// What the window's body shows: a view of the library, the Fonts panel's catalogue, or the
/// comparison.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// The families of a library view.
    Library(View),
    /// The downloadable collections (Google Fonts, Noto, Craft Fonts) in the Fonts panel; `source`
    /// is the ID of the collection the sidebar picked, when it picked one.
    Catalogue { source: Option<String> },
    /// The comparison of a few families in one text.
    Compare,
}

/// A change the sidebar or the body asks for, carried out by [`Library::act`] after the pass.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Ask for a folder with the folder picker.
    PickFolder,
    /// Ask for the standard folder with the folder picker.
    PickStandardFolder,
    /// Ask whether to remove the library folder, then remove it.
    AskRemove(MarkId),
    /// Put the user data's backup back.
    RestoreBackup,
    /// Start over with empty user data.
    StartOver,
    /// A smart filter change.
    Smart(smart_ui::Ask),
    /// Forget the last problem.
    Dismiss,
    /// Change collections, tags or favourites.
    Marks(marks_ui::Request),
    /// Show the About dialog.
    About,
    /// Put text on the clipboard and say so.
    CopyText(String),
    /// Show a font file in the system's file manager.
    Reveal(PathBuf),
    /// Show the keyboard shortcuts.
    Shortcuts,
    /// Open the search guide in the browser.
    SearchGuide,
    /// Copy CSS rules, or export a collection.
    Export(export::Ask),
    /// Ask whether to move the files of these families to the system's Trash, then move them.
    AskTrash(Vec<FamilyKey>),
    /// Show the details of the family a menu was opened on.
    ShowDetails(FamilyKey),
    /// Ask whether to activate these faces, more than `activation::ASK_ABOVE` of them at once,
    /// then activate them, from the folder's files when they are turned on from one.
    AskActivate(Vec<FaceId>, Option<PathBuf>),
    /// Take in what was dropped on the window or picked: folders are added to the library, font
    /// files copied into the standard folder and, with `mark`, added to that collection or tag.
    Import { paths: Vec<PathBuf>, mark: Option<marks_ui::Mark> },
    /// Take in the font files the system asked the app to open, and show them.
    OpenFonts(Vec<PathBuf>),
    /// Delete these files for good: copies of fonts the library has elsewhere (Settings ›
    /// Duplicates).
    DeleteCopies(Vec<PathBuf>),
    /// Take in what was dropped on a library folder in the sidebar: font files are copied into
    /// `folder` on disk; folders are taken in as [`Action::Import`] takes them.
    ImportInto { paths: Vec<PathBuf>, folder: PathBuf },
    /// Ask for font files to import with the file picker.
    PickImport,
    /// Open the Clean Font Caches dialog.
    CleanCaches,
    /// Put back the files of the last move to the Trash.
    UndoTrash,
    /// Open the Print dialog, or save a sheet as PDF.
    Print(print::Ask),
}

/// Something that went wrong, shown as a notice until the user dismisses it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Something dropped or picked was not a folder.
    NotFolders,
    /// A change to the user data failed.
    Change(Why),
    /// A recovery of the user data failed.
    Recovery(Why),
    /// The comparison has no room for the families asked to join it.
    ComparisonFull,
    /// A font file to show in its folder is gone.
    FileMissing(PathBuf),
    /// Fonts were not activated from the copy picked for them.
    CopyUnused(copies::Unused),
}

/// Why a change to the user data failed, for the notice to word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// The data is read-only until the user picks a recovery.
    ReadOnly,
    /// There is no backup.
    NoBackup,
    /// The backup did not load cleanly either.
    BackupUnusable,
    /// The system's message.
    Other(String),
}

/// What a folder picked with the picker becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickFor {
    /// A library folder.
    Library,
    /// The standard folder, added to the library unless it is in it.
    Standard,
    /// Font files to import.
    Import,
}

/// What a drag of library families carries: the faces of the dragged families, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraggedFaces(pub Vec<FaceId>);

/// The library and what the window shows of it.
pub struct Library {
    service: LibraryService,
    marks: MarksStore,
    query: QueryEngine,
    /// Sorts the folders by name, in the interface's language.
    collator: Collator,
    snapshot: Arc<Snapshot>,
    status: Status,
    /// The folder tree, for the generation and folders it was built from.
    tree: (u64, Vec<PathBuf>, FolderListing, Vec<FolderNode>),
    /// What the body shows.
    pub place: Place,
    /// The app's settings, where the layout commands keep what they change.
    settings: SharedSettings<Prefs>,
    /// How the families show: the `library_view` settings, read from `settings` as the library
    /// opens and saved there by [`Library::save_view`].
    pub view: LibraryView,
    /// The search text.
    pub search: String,
    /// The selected families.
    pub(crate) selection: Selection<FamilyKey>,
    /// How many families the body shows and how many of them are selected, for the status bar.
    pub(crate) shown: (usize, usize),
    /// The last frame in which the pointer was over the families, uncovered, for the scroll speed
    /// setting ([`Library::wheel_root`]).
    pub(crate) pointer_over_families: Option<u64>,
    /// How many symbol, maths and emoji families the view hides, for the status bar.
    pub(crate) hidden: usize,
    /// The filters last shown, so a change to them says how many families show.
    pub(crate) announced: Option<Filters>,
    /// The families that can't show the sample text are listed, dimmed.
    pub(crate) show_unfit: bool,
    /// The family the list scrolls to in its next frame.
    pub(crate) reveal: Option<FamilyKey>,
    /// A filter narrows the online fonts, as the panel showing them last said: the Clear Filters command is on.
    pub(crate) online_filtered: bool,
    /// Clear Filters ran among the online fonts, and the panel clears its filters in its next pass.
    pub(crate) clear_online: bool,
    /// The Language choice the sample text and reading direction last followed; `None` before the
    /// first frame, so the saved sample text stays as it was.
    language: Option<String>,
    /// The families the body shows, for the results they were made from.
    families: Option<view::Families>,
    /// The marks of the shown families.
    marks_cache: marks_ui::MarksCache,
    /// The families whose tiles cut their name in the last pass.
    cut_names: Vec<FamilyKey>,
    /// Loads the faces the samples are drawn in.
    pub(crate) faces: faces::FaceLoader,
    /// Each face's axes, features and colour tables, read off the UI thread on first ask.
    pub(crate) facts: facts_cache::FactsCache,
    /// The other collections of the font index that offer each family's fonts, looked up off the
    /// UI thread on first ask.
    pub(crate) also_in: also_in::AlsoInCache,
    #[cfg(debug_assertions)]
    synthetic: synthetic::Synthetic,
    /// The sidebar's state that only its own input changes: its open groups.
    pub(crate) sidebar: sidebar::SidebarState,
    /// What the collections, tags and favourites UI keeps between frames.
    pub(crate) marks_ui: marks_ui::State,
    actions: Vec<Action>,
    /// Repaints the window when an action changed what the views showed this pass.
    repaint: Context,
    pick: Option<(PickId, PickFor)>,
    problem: Option<Problem>,
    /// Whether the window had the focus last frame.
    focused: bool,
    /// When the user last asked for Rescan Folders, while the status bar shows it: until the
    /// rescan ends, and for at least [`RESCAN_SHOWN`], so a quick one is seen too.
    pub(crate) rescan_shown: Option<Instant>,
    /// Whether the start of the rescan the status bar shows was announced.
    pub(crate) rescan_said: bool,
    /// Updates of the app.
    pub(crate) updates: Updates,
    /// Whether the Fonts panel has an install, removal or download queued or running, as the
    /// window last said ([`Library::set_fonts_busy`]).
    fonts_busy: bool,
    /// Whether a screen reader heard that many fonts are being activated, or deactivated.
    pub(crate) underway_said: Option<bool>,
    /// The activation worker and each family's activation summary.
    pub(crate) activation: activation::Activation,
    /// The fonts installed on the system, which the service lists beside the library's.
    installed: activation::InstalledFonts,
    /// The installed files as last listed, the system's included, so a change of `show_system`
    /// sends the list again.
    installed_files: Option<Vec<(PathBuf, Origin)>>,
    /// The system's fonts the user opened, listed also while the others don't show.
    opened_installed: Vec<PathBuf>,
    /// The files of `installed_files` with their links resolved, once something asked.
    installed_real: OnceCell<HashSet<PathBuf>>,
    /// The fonts installed on the system show beside the library's own.
    show_system: bool,
    /// Where each family comes from, by name, and the collections web downloads came from.
    pub(crate) sources: sources::Sources,
    /// What the activation command a context menu ran acts on.
    pub(crate) menu_target: Option<activation::Target>,
    /// What the tray's menu shows of the fonts, and its picks under way.
    tray_menu: tray_menu::State,
    /// What the activation dialogs, notices and settings keep between frames.
    pub(crate) activation_ui: activation_ui::State,
    /// When the details pane shows, and what its tabs keep between frames.
    pub(crate) details: details::State,
    /// What the top bar keeps between frames.
    pub(crate) topbar: topbar::State,
    /// The families compared, and what the comparison's sheet keeps between frames.
    pub(crate) compare: compare::State,
    /// What the details pane's Glyphs tab keeps between frames.
    pub(crate) glyphs: glyphs::Glyphs,
    /// What the window's width left room for.
    room: layout::Room,
    /// Shows font files in the system's file manager.
    revealer: Arc<dyn reveal::Revealer>,
    /// The export running and the last one's outcome.
    pub(crate) exports: export::Exports,
    /// The files on their way to the system's Trash.
    trash: trash::State,
    /// The faces moving to another of their copies.
    copies: copies::State,
    /// Settings › Duplicates: the ticked copies and the deletion under way.
    pub(crate) duplicates: duplicates::State,
    /// The import under way and the note of the last one.
    pub(crate) import: import::State,
    /// Other apps' font caches being cleaned.
    caches: caches::State,
    /// The Print dialog's sheet and the print or save under way.
    pub(crate) printing: print::Printing,
}

impl Library {
    /// Opens the user's data and starts the library service over its folders; the service wakes
    /// `ctx` when it has something new. `language` decides how search folds text; `settings` are
    /// the app's.
    pub fn new(ctx: &Context, language: &str, settings: SharedSettings<Prefs>) -> Self {
        let place = prefs::data_place();
        let setup = activation::Setup::for_app(&place);
        let (marks, cache, record, imports) = match place {
            DataPlace::Nowhere => (MarksStore::in_memory(), None, None, None),
            DataPlace::At { library, cache, .. } => {
                // Beside the library's own data, in the app's data folder.
                let imports = library.parent().map(|dir| dir.join(import::DEFAULT_FOLDER));
                (MarksStore::open(library.clone()), cache, Some(library.join(trash::RECORD_FILE)), imports)
            }
        };
        let mut opened = Library::with_marks(ctx, language, marks, cache, setup, settings);
        if let Some(file) = record {
            opened.trash.keep_record(file);
        }
        opened.import.default_folder = imports;
        opened
    }

    /// The library over the user data `marks`, its index cached in the folder `cache`, with
    /// activation through `setup` and the app's `settings`.
    pub fn with_marks(
        ctx: &Context,
        language: &str,
        marks: MarksStore,
        cache: Option<PathBuf>,
        setup: activation::Setup,
        settings: SharedSettings<Prefs>,
    ) -> Self {
        let roots = roots_of(&marks);
        let wake = ctx.clone();
        let read = settings.lock().get().library.clone();
        let copies = Arc::new(settings.lock().get().copies.choices());
        let grouping = grouping_of(read.group_families);
        let options = Options { cache, show_hidden: read.show_hidden, copies, grouping, ..Options::default() };
        let service = LibraryService::start(roots, options, Arc::new(move || wake.request_repaint()));
        let snapshot = service.snapshot();
        let installed = setup.installed_fonts();
        let sources = sources::Sources::new(setup.store_dir());
        let wake = ctx.clone();
        // The worker sees the library's own files alone, so it never touches an installed font.
        let activation = activation::Activation::start(setup, service.library_snapshot(), Arc::new(move || wake.request_repaint()));
        let (mut view, compare) = {
            let settings = settings.lock();
            (settings.get().library_view.clone(), compare::State::from_prefs(&settings.get().compare))
        };
        if !read.show_system {
            view.filters.drop_system();
        }
        let faces = faces::FaceLoader::default();
        let wake = ctx.clone();
        let facts = facts_cache::FactsCache::new(faces.clone(), Arc::new(move || wake.request_repaint()));
        let wake = ctx.clone();
        let also_in = also_in::AlsoInCache::new(Arc::new(move || wake.request_repaint()));
        let wake = ctx.clone();
        let glyphs = glyphs::Glyphs::new(faces.clone(), Arc::new(move || wake.request_repaint()));
        Library {
            service,
            marks,
            query: QueryEngine::new(Folder::new(language)),
            collator: Collator::new(language),
            snapshot,
            status: Status::default(),
            tree: (u64::MAX, Vec::new(), (FolderOrder::default(), BTreeMap::new()), Vec::new()),
            place: Place::Library(View::All),
            settings,
            view,
            search: String::new(),
            selection: Selection::default(),
            shown: (0, 0),
            pointer_over_families: None,
            hidden: 0,
            announced: None,
            show_unfit: false,
            reveal: None,
            online_filtered: false,
            clear_online: false,
            language: None,
            families: None,
            marks_cache: marks_ui::MarksCache::default(),
            cut_names: Vec::new(),
            faces,
            facts,
            also_in,
            #[cfg(debug_assertions)]
            synthetic: synthetic::Synthetic::from_env(),
            sidebar: sidebar::SidebarState::new(),
            marks_ui: marks_ui::State::default(),
            actions: Vec::new(),
            repaint: ctx.clone(),
            pick: None,
            problem: None,
            focused: true,
            rescan_shown: None,
            rescan_said: false,
            updates: Updates::default(),
            fonts_busy: false,
            underway_said: None,
            activation,
            installed,
            installed_files: None,
            opened_installed: Vec::new(),
            installed_real: OnceCell::new(),
            show_system: read.show_system,
            sources,
            menu_target: None,
            activation_ui: activation_ui::State::default(),
            tray_menu: tray_menu::State::default(),
            details: details::State::default(),
            topbar: topbar::State::default(),
            compare,
            glyphs,
            room: layout::Room::default(),
            revealer: Arc::new(reveal::SystemRevealer),
            exports: export::Exports::default(),
            trash: trash::State::new(Arc::new(trash::SystemTrash)),
            copies: copies::State::default(),
            duplicates: duplicates::State::default(),
            import: import::State::default(),
            caches: caches::State::default(),
            printing: print::Printing::default(),
        }
    }

    /// Shows font files with `revealer` in place of the system's file manager.
    #[cfg(test)]
    pub(crate) fn set_revealer(&mut self, revealer: Arc<dyn reveal::Revealer>) {
        self.revealer = revealer;
    }

    /// The file `Show in Folder` opens for the family `key`: the one the place shown names for it
    /// ([`copies::shown_file`]), the face its sample is drawn in counting first.
    pub(crate) fn reveal_target(&self, key: &FamilyKey) -> Option<PathBuf> {
        let snapshot = &self.snapshot;
        let family = snapshot.family(key)?;
        let sample = snapshot.sample_face(family).or_else(|| snapshot.faces_of(family).first())?;
        let mut faces = vec![sample];
        faces.extend(snapshot.faces_of(family).iter().filter(|face| face.id != sample.id));
        let (file, _) = copies::shown_file(snapshot, self.activation.state(), &faces, self.shown_folder())?;
        Some(file.key.path.clone())
    }

    /// The collections of the index fonts are downloaded from, in its order.
    pub fn set_collections(&mut self, collections: Arc<[sources::Collection]>) {
        self.sources.set_collections(collections);
    }

    /// The font index of every source loaded, in which the details pane looks up the other
    /// collections that offer a family's fonts.
    pub fn set_index(&mut self, index: Option<Arc<craft::font_manager::index::Index>>) {
        self.also_in.set_index(index);
    }

    /// The categories and main scripts the font index gives its families; they replace what the
    /// files say.
    pub fn set_class_hints(&mut self, hints: Arc<ClassHints>) {
        self.service.set_class_hints(hints);
    }

    /// Works out the source names of the families shown, once per snapshot.
    pub(crate) fn refresh_sources(&mut self, words: &LibraryWords) {
        self.sources.set_folder_names(&self.settings.lock().get().folders.names);
        self.sources.refresh(&self.snapshot, words);
    }

    /// Names the library folder at `path` `name` in the settings, so it shows by that name; an
    /// empty name gives it its own label back.
    pub(crate) fn rename_folder(&mut self, path: &Path, name: &str) {
        let name = name.trim();
        let mut settings = self.settings.lock();
        let keep = !name.is_empty();
        if settings.get().folders.names.get(path).map(String::as_str) == keep.then_some(name) {
            return;
        }
        settings.update(|prefs| {
            if keep {
                prefs.folders.names.insert(path.to_path_buf(), name.to_owned());
            } else {
                prefs.folders.names.remove(path);
            }
        });
    }

    /// Saves how the families show in the settings, when it changed. Call once per frame after the
    /// window shows.
    pub fn save_view(&self) {
        let mut settings = self.settings.lock();
        if settings.get().library_view != self.view {
            let view = self.view.clone();
            settings.update(|prefs| prefs.library_view = view);
        }
    }

    /// Which side panes and filter column the user shows beside the families, room or not; while
    /// comparing, the details pane shows the comparison. Nothing shows over the families, and the
    /// details pane shows beside them.
    pub fn panes_shown(&self) -> layout::Shown {
        let comparing = self.comparing();
        layout::Shown {
            sidebar: self.settings.lock().get().sidebar.shown,
            sidebar_over: false,
            filters: self.view.filter_column && matches!(self.place, Place::Library(_)),
            filters_over: false,
            details: comparing || self.details_family().is_some(),
            comparing,
            widened: false,
        }
    }

    /// The selected family the details pane is about: the selection's lead, or its last family.
    pub(crate) fn selection_lead(&self) -> Option<FamilyKey> {
        let lead = self.selection.lead.as_ref().filter(|key| self.selection.contains(key));
        lead.or_else(|| self.selection.items.last()).cloned()
    }

    /// The family the details pane is about in the place shown: the selection's lead in a library
    /// place, the lead member in the comparison.
    pub(crate) fn shown_lead(&self) -> Option<FamilyKey> {
        match self.place {
            Place::Library(_) => self.selection_lead(),
            Place::Compare => self.compare.lead(),
            Place::Catalogue { .. } => None,
        }
    }

    /// The family the details pane shows: the place's lead, while its pane is open on it
    /// ([`details::State`]).
    pub(crate) fn details_family(&self) -> Option<FamilyKey> {
        self.shown_lead().filter(|key| self.details.open_on(&self.place, key))
    }

    /// Reads what the service published since the last frame and moves the user's marks of
    /// faces whose files changed. Call once per frame before the window shows; `focused` is
    /// whether the window has the focus, and its return looks at the folders and the installed
    /// fonts again.
    pub fn sync(&mut self, focused: bool) {
        if focused && !self.focused {
            self.rescan();
            self.trash.look_again();
        }
        self.focused = focused;
        // Applied every frame (a repeat moves nothing) and confirmed once the move is saved, so a
        // failed save or a quit before it loses no replacement.
        let pending = self.service.pending_replaced();
        if !pending.is_empty() && self.marks.read_only().is_none() {
            let applied = pending.iter().all(|r| self.marks.apply_replaced(r.old, r.new).is_ok());
            if applied && !self.marks.has_unsaved_changes() {
                self.service.ack_replaced(&pending);
            }
        }
        let roots = roots_of(&self.marks);
        if let Some(files) = self.installed.changed(&roots) {
            self.service.set_installed(self.shown_installed(&files));
            self.installed_files = Some(files);
            self.installed_real = OnceCell::new();
        } else if !self.installed.ready() {
            // Nothing wakes the window when the catalog's first scan ends.
            let wait = if self.installed.since().elapsed() < INSTALLED_QUICK { INSTALLED_WAIT.0 } else { INSTALLED_WAIT.1 };
            self.repaint.request_repaint_after(wait);
        }
        let library = self.service.library_snapshot();
        let before = Arc::clone(&self.snapshot);
        self.snapshot = self.service.snapshot();
        #[cfg(debug_assertions)]
        {
            self.snapshot = self.synthetic.widen(&self.snapshot);
        }
        self.duplicates.follow(&before, &self.snapshot);
        if before.grouping != self.snapshot.grouping {
            self.regroup(&before);
        }
        import::keep_listed(self);
        if before.generation != self.snapshot.generation || before.grouping != self.snapshot.grouping {
            self.name_comparison();
        }
        self.status = self.service.status();
        if self.activation.sync(&library, &self.status, &self.snapshot) {
            self.query.set_activation(Arc::clone(self.activation.index()));
        }
        copies::follow(self);
        self.activation.settle_batch(|face| self.copies.moving(face));
        // The folders are listed in the order the settings ask for, a library folder by the name
        // the user gave it.
        let shown = {
            let prefs = self.settings.lock();
            (prefs.get().sidebar.folder_order, prefs.get().folders.names.clone())
        };
        if self.tree.0 != self.snapshot.generation || self.tree.1 != roots || self.tree.2 != shown {
            let nodes = folders::folder_tree(&roots, &self.snapshot, shown.0, &shown.1, &self.collator);
            self.tree = (self.snapshot.generation, roots, shown, nodes);
        }
        self.follow_language();
        sidebar::follow_sections(self);
        // The status bar reads these counts before the families under it count them.
        match self.place {
            Place::Library(_) => {
                let families = self.families();
                self.shown = (families.len(), self.selection.items.len());
                self.hidden = self.facet_counts().hidden as usize;
            }
            Place::Compare => {
                self.shown = (self.compare.members().len(), self.compare.selection.items.len());
                self.hidden = 0;
            }
            Place::Catalogue { .. } => {}
        }
        compare::follow_place(self);
    }

    /// Saves the user data once its changes pause; returns when to call again.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        let tick = self.marks.tick(now);
        if let SaveStatus::Failed(e) = &tick.status {
            log::warn!("library data not saved: {e}");
        }
        tick.next_deadline
    }

    /// Looks through the library's folders and at the installed fonts again now; the status bar
    /// shows the reading of what changed.
    pub(crate) fn rescan(&mut self) {
        self.service.rescan();
        self.activation.request(craft_font_activation::Request::CheckInstalled);
    }

    /// Rescan Folders: [`Library::rescan`], shown in the status bar until it ends.
    pub(crate) fn rescan_folders(&mut self) {
        if self.rescan_shown.is_none() {
            self.rescan_said = false;
        }
        self.rescan_shown = Some(Instant::now());
        self.rescan();
    }

    /// Whether the status bar shows that Rescan Folders runs. The window is repainted until it
    /// ends, as the worker wakes it only when it is done.
    pub(crate) fn rescan_running(&self) -> bool {
        let Some(asked) = self.rescan_shown else { return false };
        let running = self.service.rescanning() || asked.elapsed() < RESCAN_SHOWN;
        if running {
            self.repaint.request_repaint_after(RESCAN_REPAINT);
        }
        running
    }

    /// Saves the user data now.
    pub fn flush(&mut self) {
        if let Err(e) = self.marks.flush() {
            log::warn!("library data not saved: {e}");
        }
    }

    /// Asks for `action` after this pass.
    pub fn ask(&mut self, action: Action) {
        self.actions.push(action);
    }

    /// Says whether the Fonts panel has an install, removal or download queued or running, which
    /// the library does not see itself.
    pub(crate) fn set_fonts_busy(&mut self, busy: bool) {
        self.fonts_busy = busy;
    }

    /// Whether something is under way that closing the app would cut short, so an update waits for it.
    pub(crate) fn working(&self) -> bool {
        let reading = self.service.rescanning() || self.service.status().progress.is_some();
        let files = self.exports.busy() || self.printing.busy() || self.import.busy(reading) || self.trash.busy();
        // An import that ends late in a pass leaves its follow-up actions for the next one.
        let queued = !self.actions.is_empty();
        queued || files || self.duplicates.busy() || self.caches.busy() || self.activation.working() || self.fonts_busy
    }

    /// Carries out what the sidebar and the body asked for this pass, with the Host's file
    /// service and the window's dialogs, and reads the answers of earlier asks.
    pub fn act(&mut self, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format) {
        if let Some((id, purpose)) = self.pick
            && let Some(picked) = host.files().take_answer(id)
        {
            self.pick = None;
            match picked {
                Picked::Paths(paths) if purpose == PickFor::Library => self.add_folders(paths),
                Picked::Paths(paths) if purpose == PickFor::Import => self.ask(Action::Import { paths, mark: None }),
                Picked::Paths(paths) => {
                    if let Some(path) = paths.into_iter().next() {
                        self.choose_standard_folder(path);
                    }
                    import::folder_chosen(self);
                }
                Picked::Cancelled => {
                    if purpose == PickFor::Standard {
                        import::folder_chosen(self);
                    }
                }
                other => log::warn!("folder picker: {other:?}"),
            }
        }
        import::pump(self, host, dialogs, words, cancel, format);
        let _ = dialogs.take::<HostedAbout>();
        crate::shortcuts::take(dialogs);
        if let Some(DialogResult::Ok(mut answer)) = dialogs.take::<StandardPrompt>() {
            sidebar::take_remove_answer(self, &mut answer);
            smart_ui::take_delete_answer(self, &mut answer);
            trash::take_answer(self, &mut answer);
            activation_ui::take_many_answer(self, &mut answer);
        }
        trash::pump(self, dialogs, words, format);
        duplicates::pump(self, words, format);
        caches::pump(self, dialogs, words, format);
        smart_ui::pump(self, dialogs);
        marks_ui::pump(self, dialogs, words);
        activation_ui::pump(self, dialogs, words);
        compare::say(self, words, format);
        export::pump(self, host, words, format);
        print::pump(self, host, dialogs, words);
        let actions = std::mem::take(&mut self.actions);
        if !actions.is_empty() {
            self.repaint.request_repaint();
        }
        for action in actions {
            match action {
                Action::PickFolder | Action::PickStandardFolder => {
                    if self.pick.is_none() {
                        let (purpose, title) = match action {
                            Action::PickFolder => (PickFor::Library, &words.pick_folder),
                            _ => (PickFor::Standard, &words.pick_standard_folder),
                        };
                        let request = PickRequest::folder(PICK_PURPOSE).title(title.as_str());
                        self.pick = Some((host.files().pick(request), purpose));
                    }
                }
                Action::AskRemove(id) => sidebar::ask_remove(self, dialogs, words, cancel, format, id),
                Action::RestoreBackup => self.recover(MarksStore::restore_backup),
                Action::StartOver => self.recover(MarksStore::start_over),
                Action::Smart(ask) => smart_ui::carry_out(self, dialogs, words, cancel, ask),
                Action::Dismiss => self.problem = None,
                Action::Marks(request) => marks_ui::run(self, dialogs, words, cancel, format, request),
                Action::About => {
                    let info = AboutInfo::new(crate::NAME, words.about_blurb.clone(), env!("CARGO_PKG_VERSION"))
                        .links([AboutLink::new(words.search_guide.clone(), SEARCH_GUIDE)]);
                    // An About dialog that is open already stays as it is.
                    let _ = dialogs.open_unless_open(HostedAbout::new(info, Credits::new(Vec::new(), Vec::new(), 0)).open_links(true));
                }
                Action::CopyText(text) => glyphs::copy(&self.repaint, words, &text),
                Action::Reveal(path) if path.is_file() => self.revealer.reveal(&path),
                Action::Reveal(path) => self.problem = Some(Problem::FileMissing(path)),
                Action::Shortcuts => crate::shortcuts::open(&self.repaint, dialogs, words),
                Action::SearchGuide => open::request_open(&self.repaint, open::OpenRequest::url(SEARCH_GUIDE, true)),
                Action::Export(ask) => export::carry_out(self, host, words, ask),
                Action::AskTrash(keys) => trash::ask(self, dialogs, words, cancel, format, &keys),
                Action::ShowDetails(key) => self.open_details_of(key),
                // The tray's menu can ask again while a question is open.
                Action::AskActivate(..) if dialogs.is_open::<StandardPrompt>() => {}
                Action::AskActivate(faces, folder) => activation_ui::ask_many(self, dialogs, words, cancel, format, faces, folder),
                Action::Import { paths, mark } => import::begin(self, words, format, paths, mark, None),
                Action::OpenFonts(paths) => import::open(self, words, format, paths),
                Action::ImportInto { paths, folder } => import::begin(self, words, format, paths, None, Some(folder)),
                Action::Print(ask) => print::carry_out(self, host, dialogs, words, ask),
                Action::PickImport => {
                    if self.pick.is_none() {
                        let request = PickRequest::open_many(IMPORT_PURPOSE)
                            .title(words.import_pick_title.as_str())
                            .filter(words.import_filter.as_str(), craft_font_library::FONT_EXTENSIONS);
                        self.pick = Some((host.files().pick(request), PickFor::Import));
                    }
                }
                Action::CleanCaches => caches::open(self, dialogs),
                Action::DeleteCopies(paths) => self.delete_copies(paths, words),
                Action::UndoTrash => trash::undo(self, dialogs, words, format),
            }
        }
        // Again, so a batch asked for in this pass starts in it.
        import::pump(self, host, dialogs, words, cancel, format);
        // Last, so an update that closes the app sees the work this pass started.
        let about_shows = self.activation_ui.settings.shows_about();
        let can_close = !self.working();
        self.updates.pump(&self.repaint, dialogs, about_shows, can_close);
    }

    /// Adds the folders among `paths` to the library, at the end of its order.
    fn add_folders(&mut self, paths: Vec<PathBuf>) {
        let mut added = false;
        for path in paths {
            if !path.is_dir() {
                self.problem = Some(Problem::NotFolders);
                continue;
            }
            match self.marks.add_folder(path) {
                Ok(_) => added = true,
                Err(e) => self.problem = Some(Problem::Change(describe(&e))),
            }
        }
        if added {
            self.service.set_roots(roots_of(&self.marks));
            self.sidebar.reveal(sidebar::Head::Folders);
        }
    }

    /// Shows All Fonts in place of a view that is `gone`, also as the place the comparison returns to.
    fn leave_views(&mut self, gone: impl Fn(&View) -> bool) {
        for place in std::iter::once(&mut self.place).chain(&mut self.compare.before) {
            if matches!(place, Place::Library(view) if gone(view)) {
                *place = Place::Library(View::All);
            }
        }
    }

    /// Removes the library folder `id`; its fonts leave the library and are turned off, the user's
    /// marks stay. A font on its way to a file there stays on from another one.
    pub(crate) fn remove_folder(&mut self, id: MarkId) {
        let path = self.marks.data().folders.iter().find(|f| f.id == id).map(|f| f.path.clone());
        match self.marks.remove_folder(id) {
            Ok(()) => {
                if let Some(path) = &path {
                    let (off, diverted) = self.off_with_folder(path);
                    self.copies.call_off(|face, copy| off.contains(&face) || copy.is_some_and(|copy| copy.starts_with(path)));
                    // The fonts active from the folder once the worker comes to this, then those on their
                    // way to it that have no other file to go to.
                    self.activation.request(craft_font_activation::Request::DeactivateFolder(path.clone()));
                    self.activation.request(craft_font_activation::Request::Deactivate(off.into_iter().collect()));
                    self.activate_each(diverted);
                    let id = prefs::source_id(&Source::Folder(path.clone()));
                    self.view.filters.sources.retain(|source| *source != id);
                    self.leave_views(|view| matches!(view, View::Folder(shown) if shown.starts_with(path)));
                }
                if self.standard_folder().is_some_and(|standard| !self.in_library(&standard)) {
                    self.set_standard_folder(None);
                }
                self.service.set_roots(roots_of(&self.marks));
            }
            Err(e) => self.problem = Some(Problem::Change(describe(&e))),
        }
    }

    /// Whether `path` is a library folder or in one.
    fn in_library(&self, path: &Path) -> bool {
        self.marks.data().folders.iter().any(|f| path.starts_with(&f.path))
    }

    /// The folder imported fonts are copied into, when one is chosen.
    pub(crate) fn standard_folder(&self) -> Option<PathBuf> {
        self.settings.lock().get().library.standard_folder.clone()
    }

    /// Where imported fonts go: the standard folder when one is chosen, else the app's own import
    /// folder in its data folder, which is made at the first import.
    pub(crate) fn import_folder(&self) -> Option<PathBuf> {
        self.standard_folder().or_else(|| self.import.default_folder.clone())
    }

    /// The import folder, made and in the library, ready for fonts to be copied in; `None` when
    /// there is none, or it can't be made (the problem says why).
    fn ready_import_folder(&mut self) -> Option<PathBuf> {
        if let Some(standard) = self.standard_folder() {
            return Some(standard);
        }
        let folder = self.import.default_folder.clone()?;
        if let Err(e) = std::fs::create_dir_all(&folder) {
            self.problem = Some(Problem::Change(Why::Other(e.to_string())));
            return None;
        }
        if !self.in_library(&folder) {
            self.add_folders(vec![folder.clone()]);
        }
        self.in_library(&folder).then_some(folder)
    }

    /// Makes `folder` the standard folder; `None` leaves none.
    pub(crate) fn set_standard_folder(&mut self, folder: Option<PathBuf>) {
        let mut settings = self.settings.lock();
        if settings.get().library.standard_folder != folder {
            settings.update(|prefs| prefs.library.standard_folder = folder);
        }
    }

    /// Makes the picked `folder` the standard folder, adding it to the library first unless it is
    /// in it, so the fonts copied there show.
    fn choose_standard_folder(&mut self, folder: PathBuf) {
        if !self.in_library(&folder) {
            self.add_folders(vec![folder.clone()]);
            if !self.in_library(&folder) {
                return;
            }
        }
        self.set_standard_folder(Some(folder));
    }

    /// Whether hidden files and folders are read from the library's folders: saved, then every
    /// folder is walked again.
    pub(crate) fn set_show_hidden(&mut self, show: bool) {
        let mut settings = self.settings.lock();
        if settings.get().library.show_hidden != show {
            settings.update(|prefs| prefs.library.show_hidden = show);
        }
        self.service.set_show_hidden(show);
    }

    /// Whether the styles of a family are one entry in the list, or each style its own: saved,
    /// then the library is published again with its faces grouped so.
    pub(crate) fn set_group_families(&mut self, group: bool) {
        let mut settings = self.settings.lock();
        if settings.get().library.group_families != group {
            settings.update(|prefs| prefs.library.group_families = group);
            // Saved now, which reads what another window saved: the new grouping changes the keys of the
            // comparison's members in the settings.
            if let Err(e) = settings.flush() {
                log::warn!("settings not saved: {e}");
            }
        }
        self.service.set_grouping(grouping_of(group));
    }

    /// Moves the selection, the family the details pane is closed on or held back for, and the
    /// comparison onto the entries of a snapshot grouped otherwise than `before`: each key to the
    /// entry that holds the face it showed.
    fn regroup(&mut self, before: &Snapshot) {
        let after = Arc::clone(&self.snapshot);
        let map = |key: &FamilyKey| regrouped(before, &after, key, None).map_or_else(|| key.clone(), |(key, _)| key);
        let mut items: Vec<FamilyKey> = Vec::new();
        for key in self.selection.items.iter().map(map) {
            if !items.contains(&key) {
                items.push(key);
            }
        }
        self.selection = Selection::new(items, self.selection.lead.as_ref().map(map), self.selection.anchor.as_ref().map(map));
        self.details.closed_library = self.details.closed_library.as_ref().map(map);
        if let Some((held, _)) = &mut self.details.held {
            *held = map(held);
        }
        self.regroup_comparison(before);
    }

    /// Whether the fonts installed on the system show beside the library's own: saved, then the
    /// installed files are listed to the service again.
    pub(crate) fn set_show_system(&mut self, show: bool) {
        let mut settings = self.settings.lock();
        if settings.get().library.show_system != show {
            settings.update(|prefs| prefs.library.show_system = show);
        }
        drop(settings);
        if self.show_system == show {
            return;
        }
        self.show_system = show;
        if !show {
            self.view.filters.drop_system();
        }
        self.list_shown_installed();
    }

    fn list_shown_installed(&self) {
        if let Some(files) = &self.installed_files {
            self.service.set_installed(self.shown_installed(files));
        }
    }

    /// `root` with the scroll speed setting on its wheel speed while the pointer rests over the
    /// families, for the frame about to start. The wheel service reads the wheel as the frame's
    /// input brings it, so the speed is set before the frame, from where the pointer was in the
    /// last one.
    pub(crate) fn wheel_root(&self, ctx: &Context, root: RootEnv) -> RootEnv {
        let factor = self.view.scroll_speed.factor();
        let over = self.pointer_over_families.is_some_and(|frame| frame + 1 >= ctx.cumulative_frame_nr());
        if factor == 1.0 || !over {
            return root;
        }
        let speed = root.wheel;
        root.wheel_speed(WheelSpeed::new(speed.line * factor, speed.point * factor))
    }

    /// Whether the fonts installed on the system have been listed.
    pub(crate) fn knows_installed(&self) -> bool {
        self.installed_files.is_some()
    }

    /// Whether the file at `path` is one of the fonts installed on the system, itself or through a
    /// link, in a library folder or not.
    pub(crate) fn is_installed(&self, path: &Path) -> bool {
        let Some(files) = &self.installed_files else { return false };
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let installed = self.installed_real.get_or_init(|| files.iter().map(|(path, _)| real(path)).collect());
        installed.contains(&real(path))
    }

    /// The installed `files` the library lists: the system's only while they show.
    fn shown_installed(&self, files: &[(PathBuf, Origin)]) -> Vec<(PathBuf, Origin)> {
        let shown = |(path, origin): &&(PathBuf, Origin)| self.show_system || *origin != Origin::System || self.opened_installed.contains(path);
        files.iter().filter(shown).cloned().collect()
    }

    /// Lists those of the `opened` files that are installed on the system, also while the
    /// system's fonts don't show.
    fn list_installed(&mut self, opened: Vec<PathBuf>) {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let opened: Vec<PathBuf> = opened.iter().filter(|path| self.is_installed(path)).map(|path| real(path)).collect();
        let Some(files) = self.installed_files.as_ref().filter(|_| !self.show_system && !opened.is_empty()) else { return };
        let found: Vec<PathBuf> = files.iter().map(|(path, _)| path).filter(|path| opened.contains(&real(path))).cloned().collect();
        self.opened_installed.extend(found);
        self.list_shown_installed();
    }

    fn recover(&mut self, recovery: fn(&mut MarksStore) -> Result<(), MarksError>) {
        match recovery(&mut self.marks) {
            Ok(()) => {
                self.problem = None;
                self.service.set_roots(roots_of(&self.marks));
            }
            Err(e) => self.problem = Some(Problem::Recovery(describe(&e))),
        }
    }

    /// What the app does as it quits: with `deactivate_all`, every font is deactivated first.
    /// Returns whether every font is inactive, or `true` without `deactivate_all`.
    pub fn quit(&self, deactivate_all: bool) -> bool {
        let done = self.activation.quit(deactivate_all);
        if !done {
            log::error!("not every font could be deactivated as the app quit");
        }
        done
    }

    /// The user data.
    pub fn marks(&self) -> &MarksStore {
        &self.marks
    }

    /// What the service is doing.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The last problem, until dismissed.
    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }

    /// The sidebar's counts for the current snapshot and user data.
    pub fn query_counts(&mut self) -> Counts {
        self.query.counts(&self.snapshot, &self.marks).clone()
    }

    /// The families the body lists: those of the picked view that the search finds, in the chosen
    /// order. The query engine keeps its last answer, and the list is made again only when the
    /// answer changes.
    pub(crate) fn families(&mut self) -> view::Families {
        let request = self.request();
        let results = self.query.results(&self.snapshot, &self.marks, &request);
        match &self.families {
            Some(families) if families.holds(&results) => families.clone(),
            _ => {
                let families = view::Families::new(Arc::clone(&self.snapshot), results);
                // Only shown families stay selected, so what acts on or counts the selection agrees with the list.
                let shown = |key: &FamilyKey| families.index_of(key).is_some();
                self.selection.items.retain(shown);
                self.selection.lead.take_if(|key| !shown(key));
                self.selection.anchor.take_if(|key| !shown(key));
                self.families = Some(families.clone());
                families
            }
        }
    }

    /// What the body asks the query engine for: the picked view, the search, the order, the
    /// filters and the hiding. A folder source that is no longer a library folder is left out.
    fn request(&self) -> Request {
        let view = match &self.place {
            Place::Library(view) => view.clone(),
            Place::Catalogue { .. } | Place::Compare => View::All,
        };
        let shown = &self.view;
        let filters = &shown.filters;
        let roots = &self.marks.data().folders;
        let mut sources = filters.sources();
        sources.retain(|source| !matches!(source, Source::Folder(path) if !roots.iter().any(|f| f.path == *path)));
        Request {
            view,
            query: self.search.clone(),
            sort: shown.sort.into(),
            sources,
            standing: filters.status.into(),
            categories: filters.categories(),
            script: filters.language.clone(),
            properties: filters.properties.clone(),
            looks: filters.looks.clone(),
            show_non_text: shown.show_non_text,
            text: shown.sample.clone(),
            own_text: samples::own_scripts(&shown.sample, samples::Pick::of(shown)),
            every_char: filters.every_char,
            show_unfit: self.show_unfit,
        }
    }

    /// Sorts the folders, and folds the letters of names and searches, as the language `code` does.
    pub(crate) fn set_language(&mut self, code: &str) {
        self.collator = Collator::new(code);
        // No snapshot has this generation, so the next pass lists the folders again.
        self.tree.0 = u64::MAX;
        self.query = QueryEngine::new(Folder::new(code));
        self.query.set_activation(Arc::clone(self.activation.index()));
    }

    /// Sets the sample text and the reading direction from a Language choice that changed since
    /// the last frame, wherever it changed: the filter column, a chip or Clear.
    fn follow_language(&mut self) {
        let language = self.view.filters.language.trim().to_owned();
        let seen = self.language.replace(language.clone());
        if seen.is_none_or(|seen| seen == language) {
            return;
        }
        (self.view.sample, self.view.rtl) = samples::for_language(&language, &self.view.sample);
    }

    /// How many families each filter choice would show, and how many the view hides.
    pub(crate) fn facet_counts(&mut self) -> &FacetCounts {
        let request = self.request();
        self.query.facet_counts(&self.snapshot, &self.marks, &request)
    }

    /// Clears every filter.
    pub(crate) fn clear_filters(&mut self) {
        self.view.filters = Filters::default();
    }

    /// Whether the first-run notice shows: it was never closed, and the library has no folder.
    /// A library with a folder ends the first run for good.
    pub(crate) fn first_run(&mut self) -> bool {
        if self.settings.lock().get().first_run.done {
            return false;
        }
        if !self.marks.data().folders.is_empty() {
            self.finish_first_run();
            return false;
        }
        true
    }

    /// Ends the first run: its notice never shows again.
    pub(crate) fn finish_first_run(&mut self) {
        let mut settings = self.settings.lock();
        if !settings.get().first_run.done {
            settings.update(|prefs| prefs.first_run.done = true);
        }
    }

    /// The folder tree of the library folders.
    pub fn folder_tree(&self) -> &[FolderNode] {
        &self.tree.3
    }
}

/// How the folders are listed: their order, and the names the user gave library folders.
type FolderListing = (FolderOrder, BTreeMap<PathBuf, String>);

/// The library folders in the user's order.
fn roots_of(marks: &MarksStore) -> Vec<PathBuf> {
    marks.data().folders.iter().map(|f| f.path.clone()).collect()
}

/// Why `e` happened, for the notice.
fn describe(e: &MarksError) -> Why {
    match e {
        MarksError::ReadOnly => Why::ReadOnly,
        MarksError::NoBackup => Why::NoBackup,
        MarksError::BackupUnusable => Why::BackupUnusable,
        other => Why::Other(other.to_string()),
    }
}

/// The snapshot's grouping for the `[library]` setting `group_families`.
fn grouping_of(group_families: bool) -> Grouping {
    if group_families { Grouping::Families } else { Grouping::Styles }
}

/// The entry of `after` that holds the face the entry `key` of `before` shows (its style named
/// `style`, else its sample face), with that face's style in its font; `None` when `before` has no such entry
/// or `after` lacks the face.
fn regrouped(before: &Snapshot, after: &Snapshot, key: &FamilyKey, style: Option<&str>) -> Option<(FamilyKey, Arc<str>)> {
    let family = before.family(key)?;
    let face = style.and_then(|style| before.styled(family, style)).or_else(|| before.sample_face(family))?;
    let moved = after.face(face.id)?;
    Some((after.family_of(moved)?.key.clone(), Arc::from(after.style_in_font(moved))))
}
