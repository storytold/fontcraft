//! Importing fonts: font files dropped on the window or picked with Import Fonts… are copied into
//! the import folder (the standard folder, else the app's own folder in its data folder), where
//! the library's folder watcher finds them; files dropped on a library folder in the sidebar are
//! copied into that folder. Folders dropped on the window are added to the library where they
//! are, or their fonts copied into the import folder, as Settings › Import says. Fonts the
//! library already has are handled as the settings say, or asked about once for the whole batch.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use craft::behavior::Selection;
use craft::egui::{Context, Ui};
use craft::host::Host;
use craft::i18n::{DateTime, Format, TimeZone};
use craft::theme::variant::Tone;
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, Gap, Politeness, Props as _, Show as _, ShowContainer as _, announce};
use craft::ui::dialog::{Dialog, DialogHost, DialogId, DialogResult, DialogStack, PromptChoice, StackDialog, StandardPrompt, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::words::CommonWords;
use craft::ui::sections::{DialogRole, FooterButton};
use craft_font_library::{FaceId, FamilyKey, ScannedFace, Snapshot, Stamp, View, has_font_extension, read_file};

use super::marks_ui::{Edit, Mark, Request};
use super::{Action, Library, Place, trash};
use crate::prefs::{Filters, FolderImport, InLibrary, SamePlace};
use crate::scrolls;
use crate::words::LibraryWords;

/// The name of the app's own import folder, in its data folder, used while no standard folder
/// is chosen.
pub(crate) const DEFAULT_FOLDER: &str = "Imported fonts";
/// The key of the dialog that asks about fonts already in the library.
const DIALOG_KEY: &str = "import-clashes";
/// The ending of a copy being written; the library's walk skips such files.
pub(super) const STAGING: &str = ".craft_tmp";

/// The imports under way and the note of the last one.
#[derive(Default)]
pub struct State {
    /// The app's own import folder, used while no standard folder is chosen; `None` where the
    /// app keeps no data.
    pub(crate) default_folder: Option<PathBuf>,
    /// Batches waiting their turn, oldest first.
    queued: VecDeque<Batch>,
    /// The batch waiting for a standard folder to be chosen.
    waiting: Option<Batch>,
    /// The prompt that asks for a standard folder.
    prompt: Option<DialogId>,
    /// The check or the copy running in the background.
    running: Option<Receiver<Done>>,
    /// The checked batch whose fonts already in the library the dialog asks about.
    asking: Option<Plan>,
    /// What the last import did, until the user dismisses it.
    note: Option<Note>,
    /// Imported faces to activate once the library has read them.
    activate: Vec<FaceId>,
    /// Opened faces to show once the library has read them.
    show: Vec<FaceId>,
    /// The library's files with the faces in `show` that were opened, copied or used for them.
    show_from: Vec<PathBuf>,
    /// The opened fonts shown last, while the list is as they were shown in.
    shown: Option<Shown>,
    /// A look at the folders was asked for, for the opened fonts waiting in `queued`.
    looking: bool,
    /// When the last import that asked for an activation ended.
    ended: Option<Instant>,
}

/// Opened fonts the list was set to show, and how.
struct Shown {
    faces: Vec<FaceId>,
    place: Place,
    selection: Selection<FamilyKey>,
    filters: Filters,
}

/// How long an import counts as under way for the fonts it is to activate while the library reads
/// nothing. The library sees new files after a moment, and never one that is gone again by then.
const ACTIVATES_WITHIN: Duration = Duration::from_secs(10);

impl State {
    /// Whether an import is not over: its files, or the fonts it is to activate, are still waited
    /// for. `reading` is whether the library reads files.
    pub(super) fn busy(&self, reading: bool) -> bool {
        let activates = !self.activate.is_empty() && (reading || self.ended.is_some_and(|ended| ended.elapsed() < ACTIVATES_WITHIN));
        !self.idle() || !self.queued.is_empty() || activates
    }

    /// Whether nothing is under way or waiting for an answer.
    fn idle(&self) -> bool {
        self.waiting.is_none() && self.prompt.is_none() && self.running.is_none() && self.asking.is_none()
    }
}

/// Font files and folders to import together, and the collection or tag they go in.
#[derive(Clone, Debug)]
struct Batch {
    files: Vec<PathBuf>,
    /// Folders whose fonts are copied, read off the UI thread.
    folders: Vec<PathBuf>,
    /// The copied folders keep their subfolders, under a folder of their name.
    keep_structure: bool,
    mark: Option<Mark>,
    /// Dropped files that are no fonts, for the note.
    ignored: usize,
    /// The folder on disk the fonts go into instead of the import folder.
    into: Option<PathBuf>,
    /// The system asked the app to open them: they are shown once imported.
    opened: bool,
}

/// A font file being imported, the subfolder of the target folder it goes in, and the ids of
/// its faces.
#[derive(Clone, Debug)]
struct Incoming {
    src: PathBuf,
    sub: PathBuf,
    faces: Vec<FaceId>,
}

/// A font file being imported that the library already has.
#[derive(Clone, Debug)]
struct Clash {
    incoming: Incoming,
    /// The file already there: the very file being imported, a copy of the same font, or a file
    /// of the same name in the target folder.
    existing: PathBuf,
    /// `existing` as the import found it.
    stamp: Option<Stamp>,
    /// The faces of `existing` that match.
    existing_faces: Vec<FaceId>,
    /// The library reads the font from the very file being imported.
    same_place: bool,
    /// `existing` is the same font: a copy, or the same PostScript name (an older or newer
    /// version). False for a file that only shares its name with the incoming one.
    same_font: bool,
}

impl Clash {
    /// Whether Replace may write over `existing`: a file of the same font, inside the import
    /// folder.
    fn replaceable(&self, import_folder: Option<&Path>) -> bool {
        !self.same_place && self.same_font && import_folder.is_some_and(|folder| self.existing.starts_with(folder))
    }

    /// Whether `answer` puts a new file in the folder.
    fn adds_file(&self, answer: Answer) -> bool {
        match answer.other {
            _ if self.same_place => answer.same == SamePlace::Copy,
            InLibrary::Duplicate => true,
            InLibrary::Replace => !self.same_font,
            InLibrary::Skip | InLibrary::UseExisting => false,
        }
    }

    /// Whether `existing` is the file the import found there, and was answered about.
    fn unchanged(&self) -> bool {
        self.stamp.zip(Stamp::at(&self.existing)).is_some_and(|(found, now)| trash::unreplaced(found, now))
    }
}

/// A batch after its files were read.
#[derive(Clone, Debug)]
struct Plan {
    folder: PathBuf,
    /// The import folder (the standard folder, else the app's own), the only place Replace may
    /// write in; it differs from `folder` for a drop onto a library folder.
    import_folder: Option<PathBuf>,
    /// What was asked for, to start again with when a folder has to be chosen first.
    batch: Batch,
    fresh: Vec<Incoming>,
    clashes: Vec<Clash>,
    unreadable: usize,
}

impl Plan {
    /// Replace is offered when some font already there elsewhere can be replaced: it is the same
    /// font, in the import folder. The import never writes over a file outside that folder,
    /// whatever folder the fonts are dropped on, nor over a different font of the same name.
    fn can_replace(&self) -> bool {
        self.clashes.iter().any(|clash| clash.replaceable(self.import_folder.as_deref()))
    }

    /// Whether `answer` puts a new file in the folder.
    fn adds_files(&self, answer: Answer) -> bool {
        !self.fresh.is_empty() || self.clashes.iter().any(|clash| clash.adds_file(answer))
    }

    /// Takes out the files `answer` puts in the folder, as a batch of their own, and leaves the
    /// fonts the library has. Without any, it is the whole batch, to start again.
    fn take_new(&mut self, answer: Answer) -> Batch {
        let (new, known): (Vec<Clash>, Vec<Clash>) = std::mem::take(&mut self.clashes).into_iter().partition(|clash| clash.adds_file(answer));
        self.clashes = known;
        if self.clashes.is_empty() {
            return self.batch.clone();
        }
        let incoming = std::mem::take(&mut self.fresh).into_iter().chain(new.into_iter().map(|clash| clash.incoming));
        Batch { files: incoming.map(|incoming| incoming.src).collect(), ignored: 0, ..self.batch.clone() }
    }
}

/// What to do with the fonts the library already has: those it reads from the very file
/// imported, and those it has elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    same: SamePlace,
    other: InLibrary,
}

/// What the background work hands back.
enum Done {
    Checked(Plan),
    Copied(Report),
}

/// What an import did.
#[derive(Debug, Default)]
struct Report {
    folder: PathBuf,
    mark: Option<Mark>,
    copied: usize,
    skipped: usize,
    existing: usize,
    unreadable: usize,
    ignored: usize,
    /// Each file that couldn't be copied, with the system's message.
    failed: Vec<(PathBuf, String)>,
    /// The target folder is gone, so nothing was copied.
    missing: bool,
    /// A file was written over in place, which a folder's time may not show.
    replaced: bool,
    /// A font the library already reads is to be read again.
    reread: bool,
    /// The faces imported or used from the library, for the collection or tag.
    faces: Vec<FaceId>,
    /// The faces already in the library that the user chose to use, to select.
    select: Vec<FaceId>,
    /// The library's files the fonts are in now: those opened, copied or used.
    files: Vec<PathBuf>,
    opened: bool,
}

/// The note of the last import.
struct Note {
    tone: Tone,
    text: String,
    lines: Vec<String>,
}

/// Takes in `paths` dropped on the window or picked: folders are added to the library or their
/// fonts copied, as the settings say; font files are queued for import into `into`, else the
/// import folder, and, with `mark`, into that collection or tag; other files are left out, and
/// the note says so.
pub(super) fn begin(library: &mut Library, words: &LibraryWords, format: &Format, paths: Vec<PathBuf>, mark: Option<Mark>, into: Option<PathBuf>) {
    let mode = library.settings.lock().get().import.folders;
    let (mut folders, files): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|path| path.is_dir());
    if mode == FolderImport::InPlace && !folders.is_empty() {
        library.add_folders(std::mem::take(&mut folders));
    }
    let (fonts, others): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|path| has_font_extension(path));
    if fonts.is_empty() && folders.is_empty() {
        if !others.is_empty() {
            let report = Report { ignored: others.len(), ..Report::default() };
            say(library, words, format, &report);
        }
        return;
    }
    let keep_structure = mode == FolderImport::CopyKeepingStructure;
    if let Some(mark) = mark {
        super::marks_ui::keep(library, mark);
    }
    library.import.queued.push_back(Batch { files: fonts, folders, keep_structure, mark, ignored: others.len(), into, opened: false });
}

/// Takes in the font files the system asked the app to open, as if dropped on the window, and
/// shows them.
pub(super) fn open(library: &mut Library, words: &LibraryWords, format: &Format, paths: Vec<PathBuf>) {
    let waiting = library.import.queued.len();
    let files = paths.into_iter().filter(|path| !path.is_dir()).collect();
    begin(library, words, format, files, None, None);
    for batch in library.import.queued.range_mut(waiting..) {
        batch.opened = true;
    }
}

/// The next batch to import; the others don't wait for opened fonts that can't go yet.
fn next_batch(library: &mut Library) -> Option<Batch> {
    let ready = looked_for_opened(library);
    let at = library.import.queued.iter().position(|batch| ready || !batch.opened)?;
    library.import.queued.remove(at)
}

/// Whether the folders and the installed fonts were read since the waiting fonts were opened, asking
/// for it first. Without it a font the library has would be copied again as the app starts.
fn looked_for_opened(library: &mut Library) -> bool {
    if !library.import.queued.iter().any(|batch| batch.opened) || library.installed_files.is_none() {
        return false;
    }
    if !library.import.looking {
        let opened = library.import.queued.iter().filter(|batch| batch.opened).flat_map(|batch| batch.files.iter().cloned()).collect();
        library.list_installed(opened);
        library.rescan();
    }
    library.import.looking = library.service.rescanning();
    !library.import.looking
}

/// Once a pass, before the window's other prompts are read: takes the answers to the import's
/// prompt and dialog, the background work's results, activates imported faces the library has
/// read, and starts the next batch when nothing is under way.
pub(super) fn pump(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format) {
    if let Some(id) = library.import.prompt
        && let Some(result) = dialogs.take_by_id::<StandardPrompt>(id)
    {
        library.import.prompt = None;
        match result {
            DialogResult::Ok(answer) if answer.choice == PromptChoice::Proceed => library.ask(Action::PickStandardFolder),
            _ => library.import.waiting = None,
        }
    }
    let mut answered = None;
    if let Some(running) = &library.import.running {
        match running.try_recv() {
            Ok(Done::Checked(plan)) => {
                library.import.running = None;
                let prefs = library.settings.lock().get().import.clone();
                // Opening the very file the library reads copies nothing and asks nothing.
                let same = if plan.batch.opened { SamePlace::UseExisting } else { prefs.same_place };
                let answer = Answer { same, other: prefs.in_library };
                let ask_same = !plan.batch.opened && !prefs.same_place_silent && plan.clashes.iter().any(|clash| clash.same_place);
                let ask_other = !prefs.in_library_silent && plan.clashes.iter().any(|clash| !clash.same_place);
                if ask_same || ask_other {
                    dialogs.open(ClashDialog::new(&plan, words, format, answer, (ask_same, ask_other)));
                    library.import.asking = Some(plan);
                } else {
                    answered = Some((plan, answer));
                }
            }
            Ok(Done::Copied(report)) => {
                library.import.running = None;
                finish(library, words, format, report);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => library.import.running = None,
        }
    }
    if library.import.asking.is_some()
        && let Some(result) = dialogs.take::<ClashDialog>()
        && let Some(plan) = library.import.asking.take()
        && let DialogResult::Ok(answer) = result
    {
        answered = Some((plan, answer));
    }
    if let Some((mut plan, answer)) = answered {
        // Opened fonts were checked without the import folder: those the library has need none.
        let no_folder = plan.batch.opened && plan.adds_files(answer) && library.ready_import_folder().is_none();
        if no_folder {
            ask_for_folder(library, dialogs, words, cancel, plan.take_new(answer));
        }
        if !no_folder || !plan.clashes.is_empty() {
            copy(library, host, plan, answer);
        }
    }
    activate_read(library);
    show_read(library);
    if library.import.idle()
        && let Some(batch) = next_batch(library)
    {
        let folder = match &batch.into {
            Some(folder) => Some(folder.clone()),
            None if batch.opened => Some(library.import_folder().unwrap_or_default()),
            None => library.ready_import_folder(),
        };
        match folder {
            Some(folder) => {
                let import_folder = library.import_folder();
                check(library, host, batch, folder, import_folder);
            }
            None => ask_for_folder(library, dialogs, words, cancel, batch),
        }
    }
}

/// Asks for a standard folder for `batch`, which waits for it.
fn ask_for_folder(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, batch: Batch) {
    if library.import.default_folder.is_some() {
        // The app's own folder couldn't be made; the problem says why.
        return;
    }
    let prompt = StandardPrompt::custom(words.import_folder_question.clone())
        .title(words.import_folder_title.clone())
        .paragraph(words.import_folder_note.clone())
        .button(PromptChoice::Proceed, words.import_choose_folder.clone())
        .button(PromptChoice::Cancel, cancel.clone());
    library.import.prompt = Some(dialogs.open(prompt));
    library.import.waiting = Some(batch);
}

/// Activates the imported faces the library has read by now; the others wait.
fn activate_read(library: &mut Library) {
    if library.import.activate.is_empty() {
        return;
    }
    let snapshot = Arc::clone(&library.snapshot);
    let (read, waiting): (Vec<FaceId>, Vec<FaceId>) = library.import.activate.drain(..).partition(|id| snapshot.face(*id).is_some());
    library.import.activate = waiting;
    if !read.is_empty() {
        library.activate_each(read.into_iter().map(|face| (face, None)).collect());
    }
}

/// Shows the opened faces once the library has looked for them all: selected and scrolled to, in
/// the folder they are in. Those it leaves out, such as hidden or private fonts, are given up.
fn show_read(library: &mut Library) {
    let looking = library.service.rescanning();
    let latest = library.service.snapshot();
    let read = |id: &FaceId| library.snapshot.face(*id).is_some();
    let awaited = |id: &FaceId| !read(id) && (looking || latest.face(*id).is_some());
    let lists = |snapshot: &Snapshot, path: &PathBuf| snapshot.files.iter().any(|file| file.key.path == *path);
    let awaited_file = |path: &PathBuf| !lists(&library.snapshot, path) && (looking || lists(&latest, path));
    if library.import.show.iter().any(awaited) || library.import.show_from.iter().any(awaited_file) {
        return;
    }
    let faces: Vec<FaceId> = std::mem::take(&mut library.import.show).into_iter().filter(read).collect();
    let files = std::mem::take(&mut library.import.show_from);
    if faces.is_empty() {
        return;
    }
    library.search.clear();
    library.clear_filters();
    library.show_unfit = true;
    let view = folder_of_all(library, &faces, &files).map_or(View::All, View::Folder);
    if view.can_hide_non_text() && !library.view.show_non_text {
        library.view.filters.categories = categories_with_hidden(library, &faces);
    }
    library.place = Place::Library(view);
    select(library, &faces);
    library.reveal = library.selection.lead.clone();
    let (place, selection, filters) = (library.place.clone(), library.selection.clone(), library.view.filters.clone());
    library.import.shown = Some(Shown { faces, place, selection, filters });
}

/// Keeps opened fonts listed when they turn out to be symbol, maths or emoji fonts, until the user
/// changes the list. Runs before the list is read again: that deselects what it leaves out.
pub(super) fn keep_listed(library: &mut Library) {
    let Some(shown) = library.import.shown.take() else { return };
    let as_shown = library.place == shown.place && library.selection == shown.selection && library.view.filters == shown.filters;
    if !as_shown || !matches!(&shown.place, Place::Library(view) if view.can_hide_non_text()) || library.view.show_non_text {
        return;
    }
    let categories = categories_with_hidden(library, &shown.faces);
    if categories != shown.filters.categories {
        library.view.filters.categories = categories;
        library.reveal = library.selection.lead.clone();
    }
    library.import.shown = Some(Shown { filters: library.view.filters.clone(), ..shown });
}

/// Puts the list as it shows the opened fonts before their characters are read: all taken for text.
#[cfg(test)]
pub(super) fn show_as_text(library: &mut Library) {
    library.view.filters.categories.clear();
    let shown = library.import.shown.as_mut().expect("opened fonts show");
    shown.filters = library.view.filters.clone();
}

/// The category filter that lists every family of `faces` where symbol, maths and emoji fonts are
/// left out; none when all of them are text fonts.
fn categories_with_hidden(library: &Library, faces: &[FaceId]) -> Vec<String> {
    let snapshot = &library.snapshot;
    let families = faces.iter().filter_map(|id| snapshot.face(*id)).filter_map(|face| snapshot.family_of(face));
    let categories: BTreeSet<_> = families.map(|family| (family.category.is_text(), family.category.id())).collect();
    if categories.iter().all(|(text, _)| *text) {
        return Vec::new();
    }
    categories.into_iter().map(|(_, id)| id.to_owned()).collect()
}

/// The folder of the library that holds a file of each of `faces`; one with one of `first` before others.
fn folder_of_all(library: &Library, faces: &[FaceId], first: &[PathBuf]) -> Option<PathBuf> {
    let snapshot = &library.snapshot;
    let folders = |id: &FaceId| -> Vec<PathBuf> {
        let copies = snapshot.face(*id).map(|face| snapshot.copies(face)).unwrap_or_default();
        let files = copies.iter().filter_map(|&copy| snapshot.scanned(copy)).map(|(file, _)| file.key.path.as_path());
        files.filter(|path| library.in_library(path)).filter_map(Path::parent).map(Path::to_path_buf).collect()
    };
    let mut found = folders(faces.first()?);
    found.retain(|folder| faces.iter().all(|id| folders(id).contains(folder)));
    let at = found.iter().position(|folder| first.iter().any(|file| file.parent() == Some(folder))).unwrap_or_default();
    found.into_iter().nth(at)
}

/// Selects the families of `faces` that the library has.
fn select(library: &mut Library, faces: &[FaceId]) {
    let mut keys: Vec<FamilyKey> = Vec::new();
    for id in faces {
        if let Some(family) = library.snapshot.face(*id).and_then(|face| library.snapshot.family_of(face))
            && !keys.contains(&family.key)
        {
            keys.push(family.key.clone());
        }
    }
    if let Some(lead) = keys.first().cloned() {
        if !matches!(library.place, Place::Library(_)) {
            library.place = Place::Library(View::All);
        }
        library.selection = Selection::new(keys, Some(lead.clone()), Some(lead));
    }
}

/// After the folder picker for the standard folder answered: the batch that waited for it goes
/// first when a folder was chosen, and is dropped when none was.
pub(super) fn folder_chosen(library: &mut Library) {
    if let Some(batch) = library.import.waiting.take()
        && library.standard_folder().is_some()
    {
        library.import.queued.push_front(batch);
    }
}

/// Reads the batch's files off the UI thread and finds the fonts the library already has.
fn check(library: &mut Library, host: &Host, batch: Batch, folder: PathBuf, import_folder: Option<PathBuf>) {
    // The service's: a look that has just ended is not in the library's own yet.
    let snapshot = library.service.snapshot();
    let (send, receive) = channel();
    let wake = library.repaint.clone();
    host.jobs().spawn(
        "font-import",
        Box::new(move || {
            let _ = send.send(Done::Checked(plan(&snapshot, batch, folder, import_folder)));
            wake.request_repaint();
        }),
    );
    library.import.running = Some(receive);
}

/// Copies the plan's files off the UI thread, doing `answer` with those the library has.
fn copy(library: &mut Library, host: &Host, plan: Plan, answer: Answer) {
    let (send, receive) = channel();
    let wake = library.repaint.clone();
    host.jobs().spawn(
        "font-import",
        Box::new(move || {
            let _ = send.send(Done::Copied(carry_out(plan, answer)));
            wake.request_repaint();
        }),
    );
    library.import.running = Some(receive);
}

/// The font files in `folder` and its subfolders, each with the subfolder of the target it goes
/// in: none, or with `keep_structure` the folder's own name and the subfolders under it. Hidden
/// files and folders are left out. A directory is read once, however many symlinks lead to it, so
/// a link to an ancestor is no loop; a file reached twice is listed once.
fn fonts_in(folder: &Path, keep_structure: bool) -> Vec<(PathBuf, PathBuf)> {
    let base = match (keep_structure, folder.file_name()) {
        (true, Some(name)) => PathBuf::from(name),
        _ => PathBuf::new(),
    };
    let mut found = Vec::new();
    let mut seen_dirs = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut open = vec![(folder.to_path_buf(), base)];
    while let Some((dir, sub)) = open.pop() {
        if !seen_dirs.insert(dir.canonicalize().unwrap_or_else(|_| dir.clone())) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let Some(name) = path.file_name() else { continue };
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            if path.is_dir() {
                let sub = if keep_structure { sub.join(name) } else { PathBuf::new() };
                open.push((path, sub));
            } else if has_font_extension(&path) && seen_files.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
                found.push((path, sub.clone()));
            }
        }
    }
    found
}

/// The batch's files read and sorted: new to the library, already in it, or unreadable.
fn plan(snapshot: &Snapshot, batch: Batch, folder: PathBuf, import_folder: Option<PathBuf>) -> Plan {
    let mut plan = Plan { folder, import_folder, fresh: Vec::new(), clashes: Vec::new(), unreadable: 0, batch };
    let batch = &plan.batch;
    let mut files: Vec<(PathBuf, PathBuf)> = batch.files.iter().cloned().map(|file| (file, PathBuf::new())).collect();
    for dropped in &batch.folders {
        files.extend(fonts_in(dropped, batch.keep_structure));
    }
    for (src, sub) in files {
        let Some(entry) = read_file(&src).filter(|entry| !entry.faces.is_empty()) else {
            plan.unreadable += 1;
            continue;
        };
        let incoming = Incoming { faces: entry.faces.iter().map(|face| face.id).collect(), src, sub };
        if let Some((existing, existing_faces)) = read_from(snapshot, &incoming.src, &incoming.faces) {
            plan.clashes.push(Clash { incoming, stamp: Stamp::at(&existing), existing, existing_faces, same_place: true, same_font: true });
            continue;
        }
        let target = incoming.src.file_name().map(|name| plan.folder.join(&incoming.sub).join(name)).filter(|target| target.is_absolute());
        match existing(snapshot, &entry.faces, &plan.folder, target.as_deref()) {
            Some((existing, existing_faces, same_font)) => {
                plan.clashes.push(Clash { incoming, stamp: Stamp::at(&existing), existing, existing_faces, same_place: false, same_font })
            }
            None => plan.fresh.push(incoming),
        }
    }
    plan
}

/// The library's file `src` and its faces, when the library reads that very file. Looks among the
/// files of that name and those with `faces`: resolving the links of every file would be slow.
fn read_from(snapshot: &Snapshot, src: &Path, faces: &[FaceId]) -> Option<(PathBuf, Vec<FaceId>)> {
    let canonical = src.canonicalize().ok();
    let same_name = |path: &Path| path.file_name() == src.file_name() || path.file_name() == canonical.as_deref().and_then(Path::file_name);
    let named = snapshot.files.iter().map(|file| &file.key.path).filter(|path| same_name(path));
    let copies = faces.iter().filter_map(|id| snapshot.face(*id)).flat_map(|face| snapshot.copies(face));
    let copies = copies.filter_map(|&copy| snapshot.scanned(copy)).map(|(file, _)| &file.key.path);
    let path = named.chain(copies).find(|path| *path == src || same_file(path, src))?;
    let file = snapshot.files.iter().find(|file| file.key.path == *path)?;
    Some((file.key.path.clone(), file.faces.iter().map(|face| face.id).collect()))
}

/// The file the library already has of `faces`, and its matching faces: a copy of the same face
/// (the library's identity by content), a face of the same PostScript name and version, or the
/// file `target` of the same name in the target folder. A copy in `folder` comes first. The flag
/// says whether the file is the same font; a file found by its name only is, when it has a face
/// of a PostScript name of `faces` (another version), else it is a different font.
fn existing(snapshot: &Snapshot, faces: &[ScannedFace], folder: &Path, target: Option<&Path>) -> Option<(PathBuf, Vec<FaceId>, bool)> {
    let mut found: Vec<(&Path, FaceId)> = Vec::new();
    for face in faces {
        if let Some(record) = snapshot.face(face.id) {
            found.extend(
                snapshot.copies(record).iter().filter_map(|&copy| snapshot.scanned(copy)).map(|(file, _)| (file.key.path.as_path(), face.id)),
            );
        } else if let (Some(name), Some(version)) = (&face.postscript_name, &face.version) {
            for file in &snapshot.files {
                let same = |other: &&ScannedFace| other.postscript_name.as_ref() == Some(name) && other.version.as_ref() == Some(version);
                found.extend(file.faces.iter().filter(same).map(|other| (file.key.path.as_path(), other.id)));
            }
        }
    }
    let path = match found.iter().find(|(path, _)| path.starts_with(folder)).or(found.first()) {
        Some((path, _)) => path.to_path_buf(),
        None => {
            let target = target.filter(|target| target.exists())?;
            let ids = snapshot.files.iter().find(|file| file.key.path == target).map(|file| file.faces.iter().map(|face| face.id).collect());
            let same_font = read_file(target).is_some_and(|entry| {
                entry
                    .faces
                    .iter()
                    .any(|other| other.postscript_name.is_some() && faces.iter().any(|face| face.postscript_name == other.postscript_name))
            });
            return Some((target.to_path_buf(), ids.unwrap_or_default(), same_font));
        }
    };
    let mut ids: Vec<FaceId> = found.iter().filter(|(at, _)| *at == path).map(|(_, id)| *id).collect();
    ids.dedup();
    Some((path, ids, true))
}

/// Copies the new files into the plan's folder and does `answer` with the clashes.
fn carry_out(plan: Plan, answer: Answer) -> Report {
    let mut report = Report {
        folder: plan.folder.clone(),
        mark: plan.batch.mark,
        unreadable: plan.unreadable,
        ignored: plan.batch.ignored,
        opened: plan.batch.opened,
        ..Report::default()
    };
    let folder = &plan.folder;
    let there = folder.is_dir();
    let import_folder = plan.import_folder.clone();
    let keep = |report: &mut Report, incoming: Incoming| {
        if !there {
            report.missing = true;
            return;
        }
        let into = folder.join(&incoming.sub);
        match std::fs::create_dir_all(&into)
            .and_then(|()| copy_file(&incoming.src, &into.join(incoming.src.file_name().unwrap_or_default()), || false))
        {
            Ok(copied) => {
                report.copied += 1;
                report.files.push(copied);
                report.faces.extend(incoming.faces);
            }
            Err(e) => report.failed.push((incoming.src, e.to_string())),
        }
    };
    for incoming in plan.fresh {
        keep(&mut report, incoming);
    }
    for clash in plan.clashes {
        if clash.same_place {
            match answer.same {
                SamePlace::Skip => skip(&mut report, clash),
                SamePlace::Copy => keep(&mut report, clash.incoming),
                SamePlace::UseExisting => use_existing(&mut report, clash),
                SamePlace::ReadAgain => {
                    report.reread = true;
                    use_existing(&mut report, clash);
                }
            }
            continue;
        }
        match answer.other {
            InLibrary::Skip => skip(&mut report, clash),
            InLibrary::Duplicate => keep(&mut report, clash.incoming),
            InLibrary::UseExisting => use_existing(&mut report, clash),
            InLibrary::Replace if !clash.same_font => keep(&mut report, clash.incoming),
            InLibrary::Replace if !clash.replaceable(import_folder.as_deref()) || same_file(&clash.incoming.src, &clash.existing) => {
                use_existing(&mut report, clash);
            }
            InLibrary::Replace => match copy_file(&clash.incoming.src, &clash.existing, || clash.unchanged()) {
                Ok(copied) => {
                    report.copied += 1;
                    report.replaced |= copied == clash.existing;
                    report.files.push(copied);
                    report.faces.extend(clash.incoming.faces);
                }
                Err(e) => report.failed.push((clash.incoming.src, e.to_string())),
            },
        }
    }
    report
}

fn use_existing(report: &mut Report, clash: Clash) {
    report.existing += 1;
    report.files.push(clash.existing);
    report.faces.extend(&clash.existing_faces);
    report.select.extend(clash.existing_faces);
}

/// Leaves the incoming font out. An opened one is still shown, from the file the library has.
fn skip(report: &mut Report, clash: Clash) {
    report.skipped += 1;
    if report.opened {
        report.files.push(clash.existing);
        report.select.extend(clash.existing_faces);
    }
}

/// Whether `a` and `b` are the same file.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Copies `src` to `target` through a staging file beside it, so the library never reads half a
/// font: in place of the file there if `replace` says so once the copy is whole, else beside it,
/// under the first free of the names with " 2", " 3" and so on after the stem. Returns where the
/// copy is: at `target` only when it replaced the file or the name was free.
fn copy_file(src: &Path, target: &Path, replace: impl FnOnce() -> bool) -> std::io::Result<PathBuf> {
    let mut staging = target.as_os_str().to_owned();
    // Named for the process: opening a font can start a second FontCraft, copying the same name.
    staging.push(format!(".{}{STAGING}", std::process::id()));
    let staging = PathBuf::from(staging);
    let result = std::fs::copy(src, &staging).and_then(|_| {
        if replace() {
            return std::fs::rename(&staging, target).map(|()| target.to_path_buf());
        }
        trash::place_new(&staging, target)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

/// The day of a moment as `YYYY-MM-DD`, read on the clock the moment was made on.
fn day_stamp(at: DateTime) -> String {
    format!("{:04}-{:02}-{:02}", at.date.year, at.date.month, at.date.day)
}

/// Takes in the result of a copy: the collection or tag gets the fonts, so does the day's import
/// collection when the settings ask for one, the fonts are queued for activation when the
/// settings say so, the fonts the user chose to use from the library are selected, opened fonts
/// are queued to be shown, and the note says what happened.
fn finish(library: &mut Library, words: &LibraryWords, format: &Format, report: Report) {
    if report.replaced || report.reread || (report.opened && report.copied > 0) {
        library.service.rescan();
    }
    let prefs = library.settings.lock().get().import.clone();
    if let Some(mark) = report.mark
        && !report.faces.is_empty()
    {
        library.ask(Action::Marks(Request::Edit(Edit::Add(mark, report.faces.clone()))));
    }
    if prefs.new_collection && !report.faces.is_empty() {
        let today = day_stamp(DateTime::from_system(std::time::SystemTime::now(), TimeZone::Local));
        let name = words.import_collection_name.fill(&[("date", &today)]).to_string();
        if let Some(id) = day_collection(library, &name) {
            library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(id), report.faces.clone()))));
        }
    }
    if prefs.activate {
        library.import.activate.extend(report.faces.iter().copied());
        library.import.ended = Some(Instant::now());
        // An update that waits for this import asks again then, also when nothing else wakes the app.
        library.repaint.request_repaint_after(ACTIVATES_WITHIN);
    }
    if report.opened {
        library.import.show.extend(report.faces.iter().chain(&report.select).copied());
        library.import.show_from.extend(report.files.iter().cloned());
        show_read(library);
    } else {
        select(library, &report.select);
    }
    let quiet = !prefs.report && !report.missing && report.failed.is_empty() && report.unreadable == 0;
    if quiet {
        library.import.note = None;
        announce(&library.repaint, spoken(&note_of(words, format, &report)), Politeness::Polite);
    } else {
        say(library, words, format, &report);
    }
}

/// The collection named `name`, made when there is none: the day's import collection.
fn day_collection(library: &mut Library, name: &str) -> Option<craft_font_library::MarkId> {
    if let Some(found) = library.marks.data().collections.iter().find(|collection| collection.name == name) {
        return Some(found.id);
    }
    let colour = super::marks_ui::next_colour(&library.settings, library.marks.data().collections.len());
    match library.marks.create_collection(name, colour) {
        Ok(id) => Some(id),
        Err(e) => {
            library.problem = Some(super::Problem::Change(super::describe(&e)));
            None
        }
    }
}

/// The note of `report`.
fn note_of(words: &LibraryWords, format: &Format, report: &Report) -> Note {
    let count = |n: usize| (n as u64, format.integer(n as u64));
    let mut lines = Vec::new();
    for (n, word) in [
        (report.skipped, &words.import_skipped),
        (report.existing, &words.import_existing),
        (report.unreadable, &words.import_unreadable),
        (report.ignored, &words.import_ignored),
    ] {
        if n > 0 {
            let (n, shown) = count(n);
            lines.push(word.text(n, &shown));
        }
    }
    for (file, error) in &report.failed {
        let name = file.file_name().map_or_else(|| file.display().to_string(), |name| name.to_string_lossy().into_owned());
        lines.push(words.import_failed.fill(&[("file", &name), ("error", error)]).to_string());
    }
    let (tone, text) = if report.missing {
        let folder = report.folder.display().to_string();
        (Tone::Warn, words.import_folder_missing.fill(&[("folder", &folder)]).to_string())
    } else if report.copied > 0 {
        let (n, shown) = count(report.copied);
        let folder = report.folder.file_name().map_or_else(|| report.folder.display().to_string(), |name| name.to_string_lossy().into_owned());
        let tone = if report.failed.is_empty() { Tone::Good } else { Tone::Warn };
        (tone, craft::i18n::fmt(&words.import_done.text(n, &shown), &[("folder", &folder)]))
    } else if report.existing > 0 || report.skipped > 0 || (report.failed.is_empty() && report.unreadable == 0 && report.ignored > 0) {
        // Nothing went wrong: the first line says what happened instead.
        (Tone::Info, lines.remove(0))
    } else {
        (Tone::Warn, words.import_none.as_str().to_owned())
    };
    Note { tone, text, lines }
}

/// The note read out as one sentence after another.
fn spoken(note: &Note) -> String {
    std::iter::once(note.text.as_str()).chain(note.lines.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

/// Sets the note of `report` and reads it out.
fn say(library: &mut Library, words: &LibraryWords, format: &Format, report: &Report) {
    let note = note_of(words, format, report);
    announce(&library.repaint, spoken(&note), Politeness::Polite);
    library.import.note = Some(note);
    library.repaint.request_repaint();
}

/// The note of the last import over the view, until dismissed.
pub(super) fn notice(ui: &mut Ui, library: &mut Library) {
    let Some(note) = &library.import.note else { return };
    let out = Notice::new(note.tone, note.text.clone()).layout(NoticeLayout::Bar).lines(note.lines.clone()).dismiss().show(ui);
    if out.dismissed {
        library.import.note = None;
    }
}

/// The dialog that asks once for the whole batch what to do with the fonts the library already
/// has: those it reads from the very files imported, and those it has elsewhere.
pub struct ClashDialog {
    /// The text and lines about the fonts from the same place, when it asks about them.
    same: Option<(String, Vec<String>)>,
    /// The text and lines about the fonts the library has elsewhere, when it asks about them.
    other: Option<(String, Vec<String>)>,
    replace: bool,
    /// Some font from the same place lies outside the target folder, so it can be copied in.
    copy: bool,
    answer: Answer,
    open: bool,
}

impl ClashDialog {
    /// Asks about the plan's clashes, the settings' `answer` chosen; `ask` says which kinds it
    /// asks about, from the same place and elsewhere.
    fn new(plan: &Plan, words: &LibraryWords, format: &Format, answer: Answer, ask: (bool, bool)) -> ClashDialog {
        let part = |same_place: bool| {
            let clashes: Vec<&Clash> = plan.clashes.iter().filter(|clash| clash.same_place == same_place).collect();
            let n = clashes.len() as u64;
            let lines = clashes
                .iter()
                .map(|clash| {
                    let src = &clash.incoming.src;
                    let file = src.file_name().map_or_else(|| src.display().to_string(), |name| name.to_string_lossy().into_owned());
                    words.import_clash_line.fill(&[("file", &file), ("existing", &clash.existing.display().to_string())]).to_string()
                })
                .collect();
            let text = if same_place { &words.import_same_text } else { &words.import_clash_text };
            (text.text(n, &format.integer(n)), lines)
        };
        ClashDialog {
            same: ask.0.then(|| part(true)),
            other: ask.1.then(|| part(false)),
            replace: plan.can_replace(),
            copy: plan.clashes.iter().any(|clash| clash.same_place && !clash.incoming.src.starts_with(&plan.folder)),
            answer,
            open: true,
        }
    }

    fn body(&mut self, ui: &mut Ui, words: &LibraryWords) {
        let (same, other, replace, copy) = (&self.same, &self.other, self.replace, self.copy);
        let answer = &mut self.answer;
        scrolls::nested(ui, Stack::new().fill(), Gap::Row, |ui| {
            if let Some((text, lines)) = same {
                Text::new(text.clone()).show(ui);
                for line in lines {
                    Text::new(line.clone()).show(ui);
                }
                if !copy && answer.same == SamePlace::Copy {
                    answer.same = SamePlace::UseExisting;
                }
                RadioGroup::new(words.import_same_choice.clone(), Bind::bound(&mut answer.same)).show(ui, |ui, _| {
                    Stack::new().gap(Gap::None).show(ui, |ui, _| {
                        Radio::new(SamePlace::UseExisting).label(words.import_use_existing.clone()).show(ui);
                        Radio::new(SamePlace::ReadAgain).label(words.import_read_again.clone()).show(ui);
                        if copy {
                            Radio::new(SamePlace::Copy).label(words.import_copy_here.clone()).show(ui);
                        }
                        Radio::new(SamePlace::Skip).label(words.import_skip.clone()).show(ui);
                    });
                });
            }
            if let Some((text, lines)) = other {
                Text::new(text.clone()).show(ui);
                for line in lines {
                    Text::new(line.clone()).show(ui);
                }
                if !replace && answer.other == InLibrary::Replace {
                    answer.other = InLibrary::UseExisting;
                }
                RadioGroup::new(words.import_clash_choice.clone(), Bind::bound(&mut answer.other)).show(ui, |ui, _| {
                    Stack::new().gap(Gap::None).show(ui, |ui, _| {
                        Radio::new(InLibrary::Duplicate).label(words.import_keep_both.clone()).show(ui);
                        Radio::new(InLibrary::UseExisting).label(words.import_use_existing.clone()).show(ui);
                        if replace {
                            Radio::new(InLibrary::Replace).label(words.import_replace.clone()).show(ui);
                        }
                        Radio::new(InLibrary::Skip).label(words.import_skip.clone()).show(ui);
                    });
                });
            }
        });
    }
}

impl StackDialog for ClashDialog {
    type Result = Answer;

    fn id(&self) -> DialogId {
        dialog_id(DIALOG_KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(DIALOG_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<Answer>> {
        let env = Env::of(ui);
        let words = env.words::<LibraryWords>().clone();
        let cancel = env.words::<CommonWords>().cancel.clone();
        let mut open = self.open;
        let shown = Dialog::new(words.import_clash_title.clone())
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([FooterButton::new(words.import_go.clone(), DialogRole::Accept), FooterButton::new(cancel, DialogRole::Cancel)])
            .show(ui, |ui, _| self.body(ui, &words));
        self.open = open;
        shown.output.closed.map(|_| match shown.output.picked {
            Some(0) => DialogResult::Ok(self.answer),
            _ => DialogResult::Cancel,
        })
    }

    fn confirm(&mut self, _: &Context) -> Option<Answer> {
        Some(self.answer)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::fonts_in;

    #[test]
    fn a_symlink_to_an_ancestor_is_not_walked_again_and_a_linked_font_folder_is_imported() {
        let root = super::super::flow_tests::temp_folder("import-loop");
        let dir = root.0.join("fonts");
        let other = root.0.join("elsewhere");
        std::fs::create_dir_all(&dir).expect("made");
        std::fs::create_dir_all(&other).expect("made");
        std::fs::write(dir.join("A.ttf"), b"a").expect("written");
        std::fs::write(other.join("B.otf"), b"b").expect("written");
        std::os::unix::fs::symlink(&dir, dir.join("loop")).expect("linked");
        std::os::unix::fs::symlink(&other, dir.join("linked")).expect("linked");

        for keep in [false, true] {
            let found = fonts_in(&dir, keep);
            let names: Vec<_> = found.iter().filter_map(|(path, _)| path.file_name()).collect();
            assert_eq!(found.len(), 2, "each font once (keep {keep}): {found:?}");
            assert!(names.contains(&std::ffi::OsStr::new("A.ttf")) && names.contains(&std::ffi::OsStr::new("B.otf")), "{names:?}");
            assert!(
                found.iter().all(|(path, sub)| !path.starts_with(dir.join("loop")) && !sub.starts_with("loop")),
                "the loop is skipped: {found:?}"
            );
        }
    }
}

#[cfg(test)]
mod copy_tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::{STAGING, copy_file};
    use crate::library::flow_tests::temp_folder;

    /// The names of the files in `folder`, each with what it holds.
    fn files(folder: &Path) -> BTreeMap<String, String> {
        let entries = std::fs::read_dir(folder).expect("the folder is there").flatten();
        entries.map(|entry| (entry.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(entry.path()).expect("a file"))).collect()
    }

    #[test]
    fn a_file_that_takes_the_name_while_the_font_is_copied_is_replaced_only_when_asked() {
        // What the other file holds, whether to replace it, and what the folder holds then.
        let cases = [
            (None, false, vec![("a.ttf", "new")]),
            (Some("old"), false, vec![("a.ttf", "old"), ("a 2.ttf", "new")]),
            (Some("new"), false, vec![("a.ttf", "new"), ("a 2.ttf", "new")]),
            (Some("old"), true, vec![("a.ttf", "new")]),
        ];
        for (other, replace, holds) in cases {
            let (from, to) = (temp_folder("import-name-from"), temp_folder("import-name-to"));
            let (src, target) = (from.0.join("a.ttf"), to.0.join("a.ttf"));
            std::fs::write(&src, "new").expect("the font is written");
            // Asked once the copy is whole, before it takes a name.
            let arrives = || {
                if let Some(other) = other {
                    std::fs::write(&target, other).expect("another file takes the name");
                }
                replace
            };
            let copied = copy_file(&src, &target, arrives).expect("the font is copied");
            assert_eq!(std::fs::read_to_string(&copied).expect("read"), "new", "{other:?}: the path returned is the copy");
            let holds: BTreeMap<String, String> = holds.into_iter().map(|(name, text)| (name.to_owned(), text.to_owned())).collect();
            assert_eq!(files(&to.0), holds, "{other:?}, replace {replace}");
        }
    }

    #[test]
    fn a_copy_leaves_the_unfinished_copy_of_another_process_alone() {
        let (from, to) = (temp_folder("import-two-from"), temp_folder("import-two-to"));
        let (src, target) = (from.0.join("a.ttf"), to.0.join("a.ttf"));
        std::fs::write(&src, "new").expect("the font is written");
        // Process ids start at 1, so no import runs as 0.
        for theirs in [format!("a.ttf{STAGING}"), format!("a.ttf.0{STAGING}")] {
            std::fs::write(to.0.join(&theirs), "half").expect("the other copy is under way");
        }
        copy_file(&src, &target, || false).expect("the font is copied");
        let holds = files(&to.0);
        assert_eq!(holds.values().filter(|text| *text == "half").count(), 2, "{holds:?}");
        assert_eq!(holds.get("a.ttf").map(String::as_str), Some("new"), "{holds:?}");
    }
}

#[cfg(test)]
mod day_tests {
    use super::day_stamp;
    use craft::i18n::{CalendarDate, DateTime, TimeZone};

    /// The moment `hour:minute` UTC on 2026-03-10, read on a clock `offset_hours` ahead of UTC.
    fn stamp(hour: i64, minute: i64, offset_hours: i64) -> String {
        let unix = CalendarDate::new(2026, 3, 10).map_or(0, CalendarDate::days) * 86_400 + hour * 3600 + minute * 60;
        day_stamp(DateTime::from_unix(unix + offset_hours * 3600, TimeZone::Utc))
    }

    #[test]
    fn the_day_follows_the_clock_it_is_read_on_not_utc() {
        assert_eq!(stamp(23, 30, 0), "2026-03-10");
        assert_eq!(stamp(23, 30, 2), "2026-03-11", "east of UTC the evening is already tomorrow");
        assert_eq!(stamp(0, 30, -1), "2026-03-09", "west of UTC the first half hour is still yesterday");
        assert_eq!(stamp(12, 0, -5), "2026-03-10");
    }
}
