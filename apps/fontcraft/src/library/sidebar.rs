//! The sidebar: one tree of the library's views, the user's collections, tags and smart filters,
//! the library folders with the folders below them, and the online collections of the catalogue
//! the Fonts panel shows.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::behavior::{Buttons, DisplayOrder, EditEvent, IconId, ItemSource, Metrics, Mixed, PointerButton, Selection, SelectionChange, Sense};
use craft::egui::{Context, Pos2, Ui, Vec2};
use craft::i18n::Format;
use craft::keymap::Mods;
use craft::theme::variant::Tone;
use craft::theme::{ColorTokens, Mix as _, Opacity, Rgba, Srgba, contrast_ratio, non_text_contrast_min, over};

use craft::ui::contract::{
    Access, Bind, BindMut, CollectionEvent, Common, Component, Cx, DropAt, DropKind, DropPlace, Edit as _, EditResponse, LeadSource, MeasureCx,
    OsFiles, PaintUi, Pointer as _, Props as _, Role, Show as _, ShowCollection as _, ShowContainer as _, Sizing, SpaceAction, Styled as _,
    TooltipSpec, commit_rename, request_rename,
};
use craft::ui::dialog::{DialogHost, PromptAnswer, PromptChoice, StandardPrompt};
use craft::ui::display::Divider;
use craft::ui::layout_components::Stack;
use craft::ui::list::{LeadColumn, List, ListRow, OpenSet, RowEvent, RowInk, TrailingFace, TrailingPart};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::{IconSpec, PaintShape, StrokeWidth};
use craft::ui::runtime::commands::{self, FireSource};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::measure;
use craft::ui::runtime::pointer::{self, PressState};
use craft::ui::style::{ComponentStyle, DataColor, FocusLook, State, StyleColor, StyleCx, TypeRole};
use craft_font_activation::{ActivationState, FaceState};
use craft_font_library::{Counts, FaceId, MarkId, View};

use super::activation::{Target, changeable, wanted};
use super::commands::{LibraryCommand, Reach};
use super::smart_ui::Ask;
use super::{Action, Library, Place, marks_ui};
use crate::words::LibraryWords;

/// A section of the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Head {
    Collections,
    Tags,
    SmartFilters,
    Folders,
    Online,
}

/// A row of the sidebar, by what it stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    /// A section's title.
    Head(Head),
    /// The row of an empty section, which runs the command that makes its first item (Add Folder, New
    /// Collection); it stands for no place.
    Hint(Head),
    /// A view of the library.
    View(View),
    /// A second row of the folder `view`: it is inside the library folder `root`, and the tree lists
    /// it nearer to another one too, or as a library folder of its own.
    Again { view: View, root: PathBuf },
    /// The Fonts panel's catalogue, by the collection the row stands for; `None` for the one row
    /// that stands for the whole catalogue when the index names no collections.
    Catalogue(Option<String>),
    /// The comparison.
    Compare,
}

impl Row {
    /// The view of the library the row shows.
    fn view(&self) -> Option<&View> {
        match self {
            Row::View(view) | Row::Again { view, .. } => Some(view),
            _ => None,
        }
    }

    /// Whether the row stands for `place`.
    fn stands_for(&self, place: &Place) -> bool {
        match (self, place) {
            (Row::View(view) | Row::Again { view, .. }, Place::Library(shown)) => view == shown,
            (Row::Catalogue(source), Place::Catalogue { source: shown }) => source == shown,
            (Row::Compare, Place::Compare) => true,
            _ => false,
        }
    }
}

/// What the sidebar keeps between frames.
pub struct SidebarState {
    /// The open groups; sections start open, folders closed.
    pub(super) open: OpenSet<Row>,
    /// How active each group row's fonts are, for what they were counted from.
    activity: Option<(ActivityKey, Arc<Activity>)>,
    /// The sections the settings showed in the last pass.
    sections: Option<Sections>,
    /// The row last picked, which tells the rows of one folder apart while its place shows.
    picked: Option<Row>,
    /// The place shown in the last pass, when a row for it showed: its section isn't hidden, and no group above
    /// it is closed.
    row_shown: Option<Place>,
    /// How many clicks in a row the last primary press is: 2 for the second one of a double click. 0
    /// once a pass brings neither a press nor a release and no button is held, so the list has
    /// reported what the press did.
    clicks: u32,
}

/// What the activity of the group rows is counted from: the snapshot (its address and
/// generation), the user data's revision, and the activation state's and index's.
type ActivityKey = (usize, u64, u64, u64, u64);

/// For each group row's view, how many of its library faces are on (active or wanted active),
/// how many activation can change, and how many more are installed on the system.
type Activity = HashMap<View, (u32, u32, u32)>;

impl SidebarState {
    pub fn new() -> Self {
        let mut open = OpenSet::new();
        for head in [Head::Collections, Head::Tags, Head::SmartFilters, Head::Folders, Head::Online] {
            open.set(&Row::Head(head), true);
        }
        SidebarState { open, activity: None, sections: None, picked: None, row_shown: None, clicks: 0 }
    }

    /// What activation can change of `view`, as the dot of its row shows it.
    pub(super) fn reach(&self, view: &View) -> Reach {
        match self.activity.as_ref().and_then(|(_, activity)| activity.get(view)) {
            None | Some((_, 0, 0)) => Reach::Nothing,
            Some((_, 0, _)) => Reach::Installed,
            Some(_) => Reach::Changeable,
        }
    }

    /// Whether the last pass showed a row for `place`.
    pub(super) fn shows_row_of(&self, place: &Place) -> bool {
        self.row_shown.as_ref() == Some(place)
    }

    /// Opens the section `head`, so a row new in it shows.
    pub(super) fn reveal(&mut self, head: Head) {
        self.open.set(&Row::Head(head), true);
    }
}

/// The sections Settings › Font List can hide: Collections, Tags and Smart Filters. A hidden
/// section keeps what is in it; fonts are still added to collections and tags from their menus.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sections {
    collections: bool,
    smart_filters: bool,
    tags: bool,
}

impl Sections {
    /// The sections as the settings have them now.
    pub(super) fn of(library: &Library) -> Sections {
        let settings = library.settings.lock();
        let sidebar = &settings.get().sidebar;
        Sections { collections: sidebar.show_collections, smart_filters: sidebar.show_smart_filters, tags: sidebar.show_tags }
    }

    /// Whether the sidebar has a row for `view`.
    pub(super) fn shows(self, view: &View) -> bool {
        match view {
            View::Collection(_) => self.collections,
            View::SmartFilter(_) => self.smart_filters,
            View::Tag(_) => self.tags,
            _ => true,
        }
    }
}

/// Goes back to all fonts when the settings hid the section of the place shown since the last
/// call, or of the place the comparison returns to, so the body doesn't show a place that just left
/// the sidebar. A place opened while its section is hidden, from a chip or from what the search
/// found, stays. A name being typed in a section that was hidden is kept. Call it each pass.
pub(super) fn follow_sections(library: &mut Library) {
    let now = Sections::of(library);
    let Some(before) = library.sidebar.sections.replace(now) else { return };
    let hidden = |view: &View| before.shows(view) && !now.shows(view);
    if library.marks_ui.naming.as_ref().and_then(Row::view).is_some_and(hidden) {
        commit_rename::<Row>(&library.repaint, marks_ui::sidebar_list());
    }
    library.leave_views(hidden);
}

/// Shows the section `head` again when the settings hide it, and opens it: a collection, tag or
/// smart filter just made is named, or shown, in its row there.
pub(super) fn unhide(library: &mut Library, head: Head) {
    library.settings.lock().update(|prefs| match head {
        Head::Collections => prefs.sidebar.show_collections = true,
        Head::SmartFilters => prefs.sidebar.show_smart_filters = true,
        Head::Tags => prefs.sidebar.show_tags = true,
        _ => {}
    });
    library.sidebar.reveal(head);
}

/// One row as the list shows it.
struct Entry {
    key: Row,
    label: Label,
    depth: usize,
    /// Rows below it, in the tree.
    group: bool,
    count: Option<u32>,
    /// The number `count` is out of: a collection's families.
    total: Option<u32>,
    /// A library folder that can't be reached.
    unavailable: bool,
}

/// The rows the tree shows: each one whose groups above it are all open, with the activity of
/// the group rows' fonts.
struct Shown<'a> {
    rows: Vec<&'a Entry>,
    activity: &'a Activity,
    /// The user data can be changed, so the rows of empty sections can run their commands.
    writable: bool,
}

impl Shown<'_> {
    /// The dot of row `at`: how many of its fonts are on, out of how many; `None` for a row
    /// without one.
    fn dot(&self, at: usize) -> Option<(u32, u32, u32)> {
        let view = self.rows.get(at)?.key.view().filter(|view| has_dot(view))?;
        Some(self.activity.get(view).copied().unwrap_or_default())
    }
}

impl DisplayOrder<Row> for Shown<'_> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> Row {
        self.rows.get(at).map_or(Row::Head(Head::Online), |e| e.key.clone())
    }

    fn index_of(&self, key: &Row) -> Option<usize> {
        self.rows.iter().position(|e| e.key == *key)
    }

    fn depth(&self, at: usize) -> usize {
        self.rows.get(at).map_or(0, |e| e.depth)
    }

    fn has_children(&self, at: usize) -> bool {
        self.rows.get(at).is_some_and(|e| e.group)
    }

    fn enabled(&self, at: usize) -> bool {
        self.writable || !self.rows.get(at).is_some_and(|e| matches!(e.key, Row::Hint(_)))
    }

    /// Type-ahead skips the command rows of empty sections.
    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.rows.get(at).filter(|e| !matches!(e.key, Row::Hint(_))).map(|e| Cow::Borrowed(e.label.as_str()))
    }
}

impl ItemSource<Row> for Shown<'_> {}

/// The plus button at the end of a section's title.
const ADD: TrailingPart = TrailingPart::new(0);

/// `row`, the title of the section `head`, with the button that makes another item of it, named as
/// its command. While the user data can't be changed it is off, and says why.
fn with_add<'a>(row: ListRow<'a>, ctx: &Context, head: Head, writable: bool, words: &LibraryWords) -> ListRow<'a> {
    let Some(command) = head_command(head) else { return row };
    let label = commands::resolve(ctx, command).label.to_string();
    // A label that ends in an ellipsis would read "…." before the reason.
    let name = if writable { label } else { format!("{}. {}", label.trim_end_matches('…'), read_only_reason(head, words).as_str()) };
    row.trailing_part(ADD, TrailingFace::Icon(IconSpec::from(IconId::new("plus"))), Label::from(name)).part_enabled(ADD, writable)
}

/// The command that makes an item of the section `head`: run by the row of an empty section that
/// is open, else by the button in its title.
fn head_command(head: Head) -> Option<LibraryCommand> {
    match head {
        Head::Collections => Some(LibraryCommand::NewCollection),
        Head::SmartFilters => Some(LibraryCommand::NewSmartFilter),
        Head::Tags => Some(LibraryCommand::NewTag),
        Head::Folders => Some(LibraryCommand::AddFolder),
        _ => None,
    }
}

/// Why nothing can be added to the section `head` while the user data is read only.
fn read_only_reason(head: Head, words: &LibraryWords) -> &Label {
    if head == Head::SmartFilters { &words.smart_read_only } else { &words.marks_read_only }
}

/// The row of the empty section `head`: its command's label and icon, and why it is off while the
/// user data can't be changed.
fn hint_row<'a>(ctx: &Context, head: Head, writable: bool, words: &LibraryWords) -> ListRow<'a> {
    let Some(command) = head_command(head) else { return ListRow::new(Label::Empty) };
    let command = commands::resolve(ctx, command);
    let mut row = ListRow::new(Label::from(command.label.to_string()));
    if let Some(icon) = &command.icon {
        row = row.icon(IconSpec::from(IconId::from(icon.clone())));
    }
    if writable {
        return row.ink(RowInk::Accent);
    }
    let why = read_only_reason(head, words);
    row.enabled(false).tooltip(TooltipSpec::new(why.clone()).disabled_text(why.clone()))
}

/// The command the `events` of a pass ask of the row of an empty section, once: a completed click of
/// the primary button with no modifier held, Enter, Space or an assistive click. Another button picks
/// the row too, as it goes down and again as it comes up for the row's menu: such a pick runs nothing.
/// Nor does the second press of a double click, or its release. `press` is the pass's press state, and
/// `clicks` how many clicks in a row the primary press before this pass is, 0 for none: a click ends
/// in a later pass than its press, which may bring the next press too.
fn hint_command<E>(events: &[CollectionEvent<Row, E>], press: &PressState, clicks: u32) -> Option<LibraryCommand> {
    let other = |button: PointerButton| button != PointerButton::Primary;
    let menu = events.iter().any(|event| matches!(event, CollectionEvent::ContextMenu(_)));
    if menu || clicks > 1 || press.release.is_some_and(other) || !(press.buttons - Buttons::PRIMARY).is_empty() {
        return None;
    }
    events.iter().find_map(|event| {
        let key = match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), by: LeadSource::Pointer, mods, .. } if *mods == Mods::NONE => {
                keys.last()?
            }
            // One that comes with a press is the second press of a double click.
            CollectionEvent::Activate(key) if press.press.is_none() => key,
            _ => return None,
        };
        match key {
            Row::Hint(head) => head_command(*head),
            _ => None,
        }
    })
}

/// The command the `events` of a pass ask of the plus button in a section's title. The second click
/// of a double click asks for nothing.
fn add_command(events: &[CollectionEvent<Row, RowEvent>]) -> Option<LibraryCommand> {
    events.iter().find_map(|event| match event {
        CollectionEvent::Item(Row::Head(head), RowEvent::Trailing { part, clicks, .. }) if *part == ADD && *clicks <= 1 => head_command(*head),
        _ => None,
    })
}

/// Whether the row of `view` stands for a group of fonts, which its dot activates.
pub(super) fn has_dot(view: &View) -> bool {
    matches!(view, View::Favourites | View::Collection(_) | View::Tag(_) | View::SmartFilter(_) | View::Folder(_))
}

/// The activity of the group rows, counted again only when the snapshot, the user data or the
/// activation state changed since the last count.
fn activity(library: &mut Library) -> Arc<Activity> {
    let key = (
        Arc::as_ptr(&library.snapshot) as usize,
        library.snapshot.generation,
        library.marks().revision(),
        library.activation.state().generation,
        library.activation.index().revision(),
    );
    if let Some((have, activity)) = &library.sidebar.activity
        && *have == key
    {
        return Arc::clone(activity);
    }
    let activity = Arc::new(count_activity(library));
    library.sidebar.activity = Some((key, Arc::clone(&activity)));
    activity
}

/// Counts the activity of every group row: the faces an activation of its view would change,
/// how many of them are on, and how many more are installed on the system. Folders are counted in one pass over the faces, so a library of
/// many folders and fonts counts quickly.
fn count_activity(library: &mut Library) -> Activity {
    let state = library.activation.state_arc();
    let mut activity = Activity::new();
    let data = library.marks().data();
    let mut views = vec![View::Favourites];
    views.extend(data.collections.iter().map(|c| View::Collection(c.id)));
    views.extend(data.tags.iter().map(|t| View::Tag(t.id)));
    views.extend(data.smart_filters.iter().map(|f| View::SmartFilter(f.id)));
    for view in views {
        let counts = count_view(library, &state, &view);
        activity.insert(view, counts);
    }

    let snapshot = Arc::clone(&library.snapshot);
    // Each folder counts once, however many places the tree lists it in.
    let mut paths: Vec<&Path> = library.folder_tree().iter().map(|node| node.path.as_path()).collect();
    paths.sort_unstable();
    paths.dedup();
    let folders: HashMap<&Path, usize> = paths.iter().enumerate().map(|(at, path)| (*path, at)).collect();
    let mut counts = vec![(0u32, 0u32, 0u32); paths.len()];
    let mut holding = Vec::new();
    for face in snapshot.faces.iter().filter(|face| face.in_library()) {
        let face_state = state.face(face.id);
        let installed = matches!(face_state, FaceState::Installed);
        if !changeable(face_state) && !installed {
            continue;
        }
        // Each folder that holds a copy of the face, counted once however many copies it holds.
        holding.clear();
        for copy in snapshot.copies(face) {
            let Some(file) = snapshot.files.get(copy.file as usize) else { continue };
            for dir in file.key.path.ancestors().skip(1) {
                if let Some(&at) = folders.get(dir)
                    && !holding.contains(&at)
                {
                    holding.push(at);
                }
            }
        }
        let on = u32::from(wanted(face_state));
        for &at in &holding {
            if installed {
                counts[at].2 += 1;
            } else {
                counts[at].0 += on;
                counts[at].1 += 1;
            }
        }
    }
    for (path, count) in paths.iter().zip(counts) {
        activity.insert(View::Folder(path.to_path_buf()), count);
    }
    activity
}

/// The activity of the group row of `view`, which isn't a folder: how many of its faces are on,
/// how many activation can change and how many more are installed.
pub(super) fn count_view(library: &mut Library, state: &ActivationState, view: &View) -> (u32, u32, u32) {
    let (mut on, mut total, mut installed) = (0, 0, 0);
    for face in library.target_faces(&Target::View(view.clone())) {
        let face = state.face(face);
        if changeable(face) {
            total += 1;
            on += u32::from(wanted(face));
        } else if matches!(face, FaceState::Installed) {
            installed += 1;
        }
    }
    installed += library.outside_library_count(&Target::View(view.clone()));
    (on, total, installed)
}

/// The row of `place`.
fn row_of(place: &Place) -> Row {
    match place {
        Place::Library(view) => Row::View(view.clone()),
        Place::Catalogue { source } => Row::Catalogue(source.clone()),
        Place::Compare => Row::Compare,
    }
}

/// The last path component of `path`, or the whole path for a root of the file system.
pub(super) fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}

/// Every row of the sidebar, open or not, in order.
fn entries(library: &Library, counts: &Counts, words: &LibraryWords) -> Vec<Entry> {
    let mut rows = Vec::new();
    let head = |rows: &mut Vec<Entry>, head: Head, label: &Label, children: bool| {
        rows.push(Entry { key: Row::Head(head), label: label.clone(), depth: 0, group: children, count: None, total: None, unavailable: false });
    };
    let view = |view: View, label: Label, depth: usize| Entry {
        count: counts.of(&view),
        key: Row::View(view),
        label,
        depth,
        group: false,
        total: None,
        unavailable: false,
    };

    for (view_, label) in [(View::All, &words.all_fonts), (View::Recent, &words.recent), (View::Favourites, &words.favourites)] {
        rows.push(view(view_, label.clone(), 0));
    }
    // The comparison's place shows while it has members.
    let compared = library.compare.members().len();
    if compared > 0 {
        let count = Some(compared as u32);
        rows.push(Entry { key: Row::Compare, label: words.comparison.clone(), depth: 0, group: false, count, total: None, unavailable: false });
    }
    // Needs Attention is a to-do list, so it shows only while a family has a problem.
    if counts.attention > 0 {
        rows.push(view(View::NeedsAttention, words.attention_view.clone(), 0));
    }

    // An empty section stays open and shows one row in place of its items: the command that makes its first one,
    // which gives the row its label.
    let hint = |rows: &mut Vec<Entry>, section: Head| {
        rows.push(Entry { key: Row::Hint(section), label: Label::Empty, depth: 1, group: false, count: None, total: None, unavailable: false });
    };

    // Collections, tags and smart filters each show unless Settings › Font List hides them. The
    // two whose rows have a colour come first, together.
    let sections = Sections::of(library);
    let data = library.marks().data();
    if sections.collections {
        head(&mut rows, Head::Collections, &words.collections, true);
        for c in &data.collections {
            rows.push(view(View::Collection(c.id), Label::from(c.name.clone()), 1));
        }
        if data.collections.is_empty() {
            hint(&mut rows, Head::Collections);
        }
    }
    if sections.tags {
        head(&mut rows, Head::Tags, &words.tags, true);
        for t in &data.tags {
            rows.push(view(View::Tag(t.id), Label::from(t.name.clone()), 1));
        }
        if data.tags.is_empty() {
            hint(&mut rows, Head::Tags);
        }
    }
    if sections.smart_filters {
        head(&mut rows, Head::SmartFilters, &words.smart_filters, true);
        for f in &data.smart_filters {
            rows.push(view(View::SmartFilter(f.id), Label::from(f.name.clone()), 1));
        }
        if data.smart_filters.is_empty() {
            hint(&mut rows, Head::SmartFilters);
        }
    }

    let tree = library.folder_tree();
    head(&mut rows, Head::Folders, &words.folders, true);
    let unavailable = &library.status().unavailable;
    // A library folder shows by its label, a folder in it by its own name.
    let roots: Vec<PathBuf> = tree.iter().filter(|node| node.depth == 0).map(|node| node.path.clone()).collect();
    let mut labels = library.sources.folder_labels(&roots, words).into_iter();
    // A folder in two library folders is at another depth in each: its row nearest to its library folder stands for it.
    let mut nearest: HashMap<&Path, usize> = HashMap::new();
    for node in tree {
        nearest.entry(&node.path).and_modify(|depth| *depth = node.depth.min(*depth)).or_insert(node.depth);
    }
    let mut root = Path::new("");
    for node in tree {
        if node.depth == 0 {
            root = &node.path;
        }
        let label = if node.depth == 0 { labels.next() } else { None };
        let label = label.unwrap_or_else(|| folder_name(&node.path));
        let mut entry = view(View::Folder(node.path.clone()), Label::from(label), node.depth + 1);
        if nearest.get(node.path.as_path()).is_some_and(|&depth| depth < node.depth) {
            entry.key = Row::Again { view: View::Folder(node.path.clone()), root: root.to_path_buf() };
        }
        entry.group = node.has_children;
        if node.depth > 0 {
            entry.count = Some(node.families);
        }
        entry.unavailable = node.depth == 0 && unavailable.contains(&node.path);
        rows.push(entry);
    }
    if tree.is_empty() {
        hint(&mut rows, Head::Folders);
    }

    head(&mut rows, Head::Online, &words.online, true);
    let sources = &library.sources;
    // A collection counts the families downloaded from it. The Fonts panel's source counts take
    // any installed family of the same name, a system copy too, so they are not used here.
    for (at, collection) in sources.collections().iter().enumerate() {
        let key = Row::Catalogue(Some(collection.id.clone()));
        let (count, total) = (Some(sources.installed_from(at)), Some(u32::try_from(collection.families).unwrap_or(u32::MAX)));
        rows.push(Entry { key, label: Label::from(collection.name.clone()), depth: 1, group: false, count, total, unavailable: false });
    }
    if sources.collections().is_empty() {
        let key = Row::Catalogue(None);
        rows.push(Entry { key, label: words.catalogue.clone(), depth: 1, group: false, count: None, total: None, unavailable: false });
    }
    rows
}

/// The rows whose groups above them are all open.
fn shown<'a>(rows: &'a [Entry], open: &OpenSet<Row>) -> Vec<&'a Entry> {
    let mut shown = Vec::new();
    let mut closed_at: Option<usize> = None;
    for entry in rows {
        if closed_at.is_some_and(|depth| entry.depth > depth) {
            continue;
        }
        closed_at = (entry.group && !open.is_open(&entry.key)).then_some(entry.depth);
        shown.push(entry);
    }
    shown
}

/// The library folder at `path`, when it is one.
fn root_id(library: &Library, path: &Path) -> Option<MarkId> {
    library.marks().data().folders.iter().find(|f| f.path == path).map(|f| f.id)
}

/// Fills the sidebar with the tree.
pub fn show(ui: &mut Ui, library: &mut Library) {
    let words = Env::of(ui).words::<LibraryWords>().clone();
    library.refresh_sources(&words);
    let counts = library.query_counts();
    let env = Env::of(ui);
    let format = env.format();
    let rows = entries(library, &counts, &words);
    let groups: Vec<Row> = rows.iter().filter(|e| e.group).map(|e| e.key.clone()).collect();
    let activity = activity(library);
    let refused = library.activation.refused(&words);
    let writable = library.marks().read_only().is_none();
    let shown_rows = Shown { rows: shown(&rows, &library.sidebar.open), activity: &activity, writable };
    // The view of the dot pressed this pass, with what it asks for: on, or off.
    let pressed: Cell<Option<(View, bool)>> = Cell::new(None);
    // An empty section offers its command in a row of its own while that row is on screen, and in
    // its title otherwise: a closed one hides the row.
    let empty: Vec<Head> = shown_rows.rows.iter().filter_map(|e| if let Row::Hint(head) = e.key { Some(head) } else { None }).collect();
    let shown_row = shown_row(library, &shown_rows.rows);
    library.sidebar.row_shown = shown_rows.rows.iter().any(|entry| entry.key == shown_row).then(|| library.place.clone());
    let mut selection = Selection::single(shown_row.clone());
    Stack::new().sizing(Sizing::Fill).label(words.sidebar.clone()).show(ui, |ui, _| {
        marks_ui::start_rename(ui.ctx(), library);
        let (inks, selected_inks) = (RowInks::of(library, ui.ctx(), false), RowInks::of(library, ui.ctx(), true));
        // A library folder's name is the app's setting, so it can be renamed while the user data
        // is read only.
        let roots: Vec<&Path> = library.folder_tree().iter().filter(|node| node.depth == 0).map(|node| node.path.as_path()).collect();
        let standard = library.standard_folder();
        let ctx = ui.ctx().clone();
        let out = List::new(words.places.clone())
            .id(marks_ui::sidebar_list())
            .tree(true)
            .rename(true)
            .space(SpaceAction::ActivateLead)
            .can_rename(|key: &Row| match key {
                Row::View(View::Collection(_) | View::Tag(_)) => writable,
                Row::View(View::Folder(path)) => roots.contains(&path.as_path()),
                _ => false,
            })
            .takes_drop(marks_ui::drop_kind(writable))
            // Files from the file manager dropped on a collection or tag are imported into it;
            // dropped on a library folder, they are copied into that folder on disk.
            .takes_drop(DropKind::new::<OsFiles>(DropPlace::Onto, move |_, at: &DropAt<Row>| match at.key() {
                Some(row) if matches!(row.view(), Some(View::Folder(_))) => true,
                Some(row) => writable && marks_ui::mark_of(row).is_some(),
                None => false,
            }))
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &shown_rows, &mut |key, item| {
                let Some(entry) = shown_rows.rows.get(item.at) else { return ListRow::new(Label::Empty) };
                if let Row::Hint(head) = key {
                    return hint_row(&ctx, *head, writable, &words).depth(entry.depth);
                }
                let mut row = ListRow::new(entry.label.clone()).depth(entry.depth);
                // The dot leads the label, after the indent and the disclosure arrow.
                if let (Some(view), Some(dot)) = (key.view(), shown_rows.dot(item.at)) {
                    // A collection's or a tag's dot is drawn in its colour, and so is the stripe at the row's start,
                    // which shows the colour in full whatever the dot's state.
                    let inks = if *key == shown_row { &selected_inks } else { &inks };
                    let colour = marks_ui::mark_of(key).and_then(|mark| marks_ui::mark_colour(library.marks(), mark));
                    let swatch = colour.and_then(|colour| marks_ui::swatch(&inks.colours, colour));
                    let installed = swatch.and_then(|(at, _)| inks.installed.get(at)).copied().unwrap_or(inks.installed_plain);
                    let faint = swatch.and_then(|(at, _)| inks.faint.get(at)).copied().unwrap_or(inks.faint_plain);
                    // A font activation can't handle is in no count of the dot, but it is a font.
                    let empty = is_empty(dot) && entry.count.unwrap_or(0) == 0;
                    if let Some((_, colour)) = swatch {
                        row = row.stripe(DataColor::new(colour.egui()), StrokeWidth::Heavy);
                        if empty {
                            row = row.ink(RowInk::Muted);
                        }
                    }
                    let colour = swatch.map(|(at, colour)| (colour, words.colour_n.fill(&[("n", &format.integer(at as u64 + 1))])));
                    let fills = DotFills { installed, faint: (!empty).then_some(faint) };
                    let dot = activation_dot(dot, entry.label.as_str(), &words, refused.as_ref(), colour, fills);
                    let (view, pressed) = (view.clone(), &pressed);
                    row = row.lead_column(LeadColumn::new(Label::Empty).field(dot, move |out| {
                        if let Some(&on) = out.value() {
                            pressed.set(Some((view, on)));
                        }
                    }));
                }
                if entry.group {
                    row = row.group(library.sidebar.open.is_open(key));
                }
                if let Row::Head(head) = key {
                    row = row.role(TypeRole::SectionCaption);
                    if !empty.contains(head) {
                        row = with_add(row, &ctx, *head, writable, &words);
                    }
                }
                if entry.unavailable {
                    row = row.ink(RowInk::Muted).trailing(words.unavailable.clone());
                } else if let (Some(count), Some(total)) = (entry.count, entry.total) {
                    let numbers = [("installed", format.integer(count)), ("total", format.integer(total))];
                    let numbers: Vec<(&str, &str)> = numbers.iter().map(|(name, n)| (*name, n.as_str())).collect();
                    row = row.trailing_named(words.collection_count.fill(&numbers), words.collection_count_name.fill(&numbers));
                } else if let Some(count) = entry.count {
                    row = row.trailing(format.integer(count as u64));
                }
                if let Some(View::Folder(path)) = key.view()
                    && standard.as_ref() == Some(path)
                {
                    row = row.trailing_icon(IconSpec::from(IconId::new("star_filled")), words.standard_folder_mark.clone());
                }
                row
            });
        // A dot activates every font of its row, or deactivates them when all are on, as the
        // row's menu does; the place shown and the selection stay.
        if let Some((view, on)) = pressed.take() {
            switch(library, ui.ctx(), view, on);
        }
        // A run that only measures the sidebar reads the same press as the run after it.
        if !measure::active(ui.ctx()) {
            let press = pointer::press_state(ui.ctx());
            let asked = add_command(&out.events).or_else(|| hint_command(&out.events, &press, library.sidebar.clicks));
            if writable && let Some(command) = asked {
                library.run(ui.ctx(), command, FireSource::Menu);
            }
            if let Some(start) = press.press {
                library.sidebar.clicks = start.clicks;
            } else if press.buttons.is_empty() && press.release.is_none() {
                // The list may report a click in the pass after its release.
                library.sidebar.clicks = 0;
            }
        }
        for event in &out.events {
            match event {
                // A click on the marked row picks it too: it may stand in for one that is hidden.
                CollectionEvent::Activate(key) | CollectionEvent::Picked { key, .. } => {
                    pick(library, key);
                }
                CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                    if let Some(key) = keys.last() {
                        pick(library, key);
                    }
                }
                CollectionEvent::Rename(edit) => {
                    marks_ui::follow_naming(library, edit);
                    if let EditEvent::Commit { after, .. } = edit {
                        if let Row::View(View::Folder(path)) = &after.key {
                            library.rename_folder(path, &after.name);
                        } else if let Some(mark) = marks_ui::mark_of(&after.key) {
                            library.ask(Action::Marks(marks_ui::Request::Rename(mark, after.name.clone())));
                        }
                    }
                }
                CollectionEvent::Dropped { at, payload, .. } => {
                    if let Some(files) = payload.get::<OsFiles>() {
                        let paths = files.files.iter().filter_map(|file| file.path.clone()).collect();
                        if let Some(View::Folder(folder)) = at.key().and_then(Row::view) {
                            // Into that folder on disk, where the library reads it.
                            library.ask(Action::ImportInto { paths, folder: folder.clone() });
                        } else {
                            let mark = at.key().and_then(marks_ui::mark_of);
                            library.ask(Action::Import { paths, mark });
                        }
                    } else if let Some(action) = marks_ui::dropped(at, payload) {
                        library.ask(action);
                    }
                }
                CollectionEvent::Open(change) => {
                    library.sidebar.open.apply(&change.key, change.open, change.all, &groups);
                }
                _ => {}
            }
        }
        marks_ui::settle_naming(ui.ctx(), library);
        let read_only = library.marks().read_only().is_some();
        match out.menu.as_ref().map(|request| &request.key) {
            Some(row) if let Some(View::Folder(path)) = row.view() => {
                let target = Target::View(View::Folder(path.clone()));
                // A library folder is renamed and removed in its own row.
                let root = if matches!(row, Row::View(_)) { root_id(library, path) } else { None };
                let standard = library.standard_folder().as_ref() == Some(path);
                Menu::context(words.folder_menu.clone(), &out.response).show(ui, |ui, _| {
                    activation_items(ui, library, &words, target.clone());
                    Divider::horizontal().show(ui);
                    let label = if standard { &words.stop_using_as_standard } else { &words.use_as_standard };
                    if MenuItem::new(label.clone()).show(ui).ran {
                        library.set_standard_folder((!standard).then(|| path.clone()));
                    }
                    if let Some(id) = root {
                        if MenuItem::new(words.rename.clone()).show(ui).ran {
                            request_rename(ui.ctx(), marks_ui::sidebar_list(), &Row::View(View::Folder(path.clone())));
                        }
                        let item = MenuItem::new(words.remove_folder.clone()).enabled(!read_only);
                        let item = if read_only { item.tooltip(words.marks_read_only.clone()) } else { item };
                        if item.show(ui).ran {
                            library.ask(Action::AskRemove(id));
                        }
                    }
                });
            }
            Some(Row::View(View::SmartFilter(id))) => {
                let id = *id;
                Menu::context(words.smart_menu.clone(), &out.response).show(ui, |ui, _| {
                    activation_items(ui, library, &words, Target::View(View::SmartFilter(id)));
                    Divider::horizontal().show(ui);
                    for (label, ask) in [
                        (&words.smart_edit, Ask::Edit(id)),
                        (&words.smart_duplicate, Ask::Duplicate(id)),
                        (&words.smart_delete_menu, Ask::Delete(id)),
                    ] {
                        let item = MenuItem::new(label.clone()).enabled(!read_only);
                        let item = if read_only { item.tooltip(words.smart_read_only.clone()) } else { item };
                        if item.show(ui).ran {
                            library.ask(Action::Smart(ask));
                        }
                    }
                });
            }
            Some(Row::Compare) => {
                Menu::context(words.comparison.clone(), &out.response).show(ui, |ui, _| {
                    MenuItem::command(LibraryCommand::ClearComparison).show(ui);
                });
            }
            Some(Row::Head(Head::SmartFilters)) => {
                Menu::context(words.smart_menu.clone(), &out.response).show(ui, |ui, _| {
                    MenuItem::command(LibraryCommand::NewSmartFilter).show(ui);
                });
            }
            _ => {}
        }
        marks_ui::sidebar_menu(ui, library, &words, out.menu.as_ref(), &out.response);
    });
}

/// What a click on the dot of the group row of `view` does, turning it `on` or off.
pub(super) fn switch(library: &mut Library, ctx: &Context, view: View, on: bool) {
    library.menu_target = Some(Target::View(view));
    library.run(ctx, if on { LibraryCommand::Activate } else { LibraryCommand::Deactivate }, FireSource::Menu);
}

/// What the dot of a group row shows, from its [`count_view`].
pub(super) fn dot_value((on, total, installed): (u32, u32, u32)) -> Mixed<bool> {
    match () {
        _ if total == 0 && installed > 0 => Mixed::Same(true),
        _ if on == 0 || total == 0 => Mixed::Same(false),
        _ if on >= total => Mixed::Same(true),
        _ => Mixed::Mixed,
    }
}

/// Whether a row has no font to turn on and none installed on the system, from its [`count_view`].
fn is_empty((_, total, installed): (u32, u32, u32)) -> bool {
    total == 0 && installed == 0
}

/// The dot of a group row whose fonts are `on` out of the `total` activation can change, with
/// `installed` more installed on the system, named for the row's `label`: off while none is on,
/// mixed while some are, on while all are, and installed while the row holds installed fonts
/// alone. It is off limits while the row has nothing to activate or activation is `refused`, and
/// its tooltip says what a click does, why activation is refused, or that the fonts are installed.
/// `fills` are what the installed dot and the part of a dot that isn't on are filled with; the dot
/// of a row with no font at all stays an empty ring.
fn activation_dot(
    (on, total, installed): (u32, u32, u32),
    label: &str,
    words: &LibraryWords,
    refused: Option<&Label>,
    colour: Option<(StyleColor, String)>,
    fills: DotFills,
) -> ActivationDot {
    let only_installed = total == 0 && installed > 0;
    let value = dot_value((on, total, installed));
    let mut dot = ActivationDot::new(value).label(words.activate_family.fill(&[("family", label)])).enabled(refused.is_none() && total > 0);
    dot.installed = only_installed.then_some(fills.installed);
    dot.faint = fills.faint;
    let tip = match refused {
        _ if only_installed => Some(words.installed_always.clone()),
        Some(why) => Some(why.clone()),
        None if total == 0 => None,
        None if value == Mixed::Same(true) => Some(words.sidebar_deactivate_all.clone()),
        None => Some(words.sidebar_activate_all.clone()),
    };
    // A collection's colour is read first, then what the tooltip says.
    let dot = match colour {
        Some((colour, name)) => {
            let read = tip.as_ref().map_or_else(|| name.clone(), |tip| format!("{name}. {}", tip.as_str()));
            dot.coloured(colour, read)
        }
        None => dot,
    };
    match tip {
        Some(tip) => dot.tooltip(tip),
        None => dot,
    }
}

/// The style of an activation dot.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub struct ActivationDotStyle {
    #[style(metrics)]
    metrics: Metrics,
    #[style(focus)]
    focus: FocusLook,
    /// The dot's side.
    side: f32,
    /// The ring's width: a standard line.
    ring: f32,
    /// The ring while off.
    off: StyleColor,
    /// The half-filled ring and the filled dot: the good tone, as a family's activation mark.
    on: StyleColor,
    /// Every state while disabled.
    disabled: StyleColor,
    /// The sidebar's surface, which a collection's colour fades into while disabled.
    surface: StyleColor,
    /// No colour: what the faint fill fades into, so the row's own fill shows through it.
    clear: StyleColor,
}

/// The dot's radius as a share of its side: it fills its field.
const DOT_SHARE: f32 = 0.5;

/// How far the installed dot's colour leans from the on colour toward the row's fill, as far as it still reads on it.
const INSTALLED_TONE: f32 = 0.55;

/// How much of the dot's colour is in the fill of the part that isn't on; the rest is the row's fill.
const FAINT_SHARE: f32 = 0.3;

/// The least contrast between the dot's colour and its faint fill, as a share of the contrast a control needs on its
/// ground: a dot that is half on stays clearly unlike one that is off.
const FAINT_CONTRAST: f64 = 2.0 / 3.0;

/// The fills of a sidebar row at rest, under the pointer and pressed, as the list paints them over the sidebar.
fn row_fills(colors: &ColorTokens, selected: bool) -> [Rgba; 3] {
    let state = &colors.state;
    let fills = if selected { [state.selected, state.selected_hover, state.selected_hover] } else { [Rgba::TRANSPARENT, state.hover, state.pressed] };
    fills.map(|fill| over(fill, colors.surface.chrome))
}

/// The faint fill of a dot: a share of the dot's own colour, painted over whatever fill the row has.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Faint {
    /// The share of the colour while some fonts are on.
    on: f32,
    /// The share of it while none is.
    off: f32,
}

/// The share of `colour` in the faint fill on each of the row's `fills`: [`FAINT_SHARE`], or less where `colour` is so
/// close to one of them that it wouldn't stand out from more.
fn faint_share(cx: &StyleCx<'_>, colour: StyleColor, fills: &[Rgba], least: f64) -> f32 {
    const STEPS: u8 = 6;
    let stands_out = |share: f32| {
        fills.iter().all(|&ground| {
            let solid = over(Rgba::from(colour.egui()), ground);
            let filled = Rgba::from(cx.color(solid).mix(cx.color(ground), 1.0 - share).egui());
            contrast_ratio(solid, filled) >= least * FAINT_CONTRAST
        })
    };
    (1..=STEPS).rev().map(|step| FAINT_SHARE * f32::from(step) / f32::from(STEPS)).find(|&share| stands_out(share)).unwrap_or(0.0)
}

/// The fills of a dot besides its own colour.
#[derive(Clone, Copy, Debug)]
struct DotFills {
    /// The dark tone of the dot whose fonts are all installed on the system.
    installed: StyleColor,
    /// The fill of the part that isn't on; none in a row without a font.
    faint: Option<Faint>,
}

/// The colours the dots of the selected row, or of the other rows, are painted in, each as it reads on the row's fills.
struct RowInks {
    /// The palette's colours.
    colours: Vec<(Srgba, StyleColor)>,
    /// The installed dot's dark tone of each of them.
    installed: Vec<StyleColor>,
    /// The installed dot's of a row without a colour.
    installed_plain: StyleColor,
    /// The faint fill of a dot in each of the colours.
    faint: Vec<Faint>,
    /// The faint fill of a dot without a colour.
    faint_plain: Faint,
}

impl RowInks {
    fn of(library: &Library, ctx: &Context, selected: bool) -> Self {
        let colours = marks_ui::palette_on(&library.settings, ctx, |cx| row_fills(&cx.tokens.color, selected).to_vec());
        StyleCx::with_root(ctx, |cx| {
            let fills = row_fills(&cx.tokens.color, selected);
            let least = non_text_contrast_min(cx.contrast());
            let installed = |on: StyleColor| {
                let toned = on.mix(cx.color(fills[0]), INSTALLED_TONE);
                cx.color(marks_ui::readable(Rgba::from(toned.egui()), &fills, least))
            };
            let tones = colours.iter().map(|&(_, on)| installed(on)).collect();
            let faint = |on: StyleColor, off: StyleColor| Faint { on: faint_share(cx, on, &fills, least), off: faint_share(cx, off, &fills, least) };
            RowInks {
                installed: tones,
                installed_plain: installed(cx.tone(Tone::Good)),
                faint: colours.iter().map(|&(_, colour)| faint(colour, colour)).collect(),
                faint_plain: faint(cx.tone(Tone::Good), cx.color(cx.tokens.color.text.muted)),
                colours,
            }
        })
    }
}

/// The half of a disc at `centre` of `radius` on the reading start: the left half, or the right
/// one in a right-to-left layout.
fn half_disc(centre: Pos2, radius: f32, rtl: bool) -> Vec<Pos2> {
    const STEPS: u16 = 24;
    let side = if rtl { -1.0 } else { 1.0 };
    (0..=STEPS)
        .map(|step| {
            let angle = std::f32::consts::PI * (0.5 + f32::from(step) / f32::from(STEPS));
            Pos2::new(centre.x + side * radius * angle.cos(), centre.y + radius * angle.sin())
        })
        .collect()
}

/// The radius of the ring stroked `width` wide so its outer edge is at `outer`, where the filled
/// dot and the half disc end: a circle's stroke is drawn outside its radius.
fn ring_radius(outer: f32, width: f32) -> f32 {
    (outer - width).max(0.0)
}

/// A group row's activation switch, drawn as a dot: a ring filled faintly while off, the same with
/// its start half filled in full while mixed, a filled dot while on, a filled dot in a dark tone
/// while its fonts are all installed on the system, which activation can't change, and an empty
/// ring while the row has no font at all. A click turns it off while on, else on.
#[derive(craft::ui::contract::Component)]
#[component(unregistered)]
struct ActivationDot {
    #[common]
    common: Common,
    value: Bind<'static, bool>,
    /// A collection's colour: the ring, the half-filled ring and the dot are drawn in it.
    colour: Option<StyleColor>,
    /// Read after the dot's name: the colour's name, then what a click does.
    description: Option<String>,
    /// The dot's fill where every font of the row is installed on the system.
    installed: Option<StyleColor>,
    /// The fill of the part that isn't on; none while the row has no font at all.
    faint: Option<Faint>,
}

impl ActivationDot {
    fn new(value: Mixed<bool>) -> Self {
        ActivationDot { common: Common::new(), value: Bind::given(value), colour: None, description: None, installed: None, faint: None }
    }

    /// The dot drawn in a collection's `colour`, read with `description`. The colour adds the
    /// collection's mark alone: the ring, the half-filled ring and the dot still tell the state.
    fn coloured(mut self, colour: StyleColor, description: String) -> Self {
        self.colour = Some(colour);
        self.description = Some(description);
        self
    }
}

impl Component for ActivationDot {
    const ROLE: Role = Role::SWITCH;
    const PARTS: bool = false;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = ActivationDotStyle;
    type Output = EditResponse<bool>;

    fn style(cx: &StyleCx<'_>, _: ActivationDotStyleKey) -> ActivationDotStyle {
        let colors = &cx.tokens.color;
        let side = cx.tokens.size.icon.sm;
        ActivationDotStyle {
            metrics: Metrics::new().min_size(Vec2::splat(side)),
            focus: cx.focus_look(),
            side,
            ring: cx.tokens.stroke.medium,
            off: cx.color(colors.text.muted),
            on: cx.tone(Tone::Good),
            disabled: cx.color(colors.text.disabled),
            surface: cx.color(colors.surface.chrome),
            clear: cx.color(Rgba::TRANSPARENT),
        }
    }

    fn measure(&mut self, cx: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::splat(cx.style.side)
    }

    fn sense(&self) -> Sense {
        Sense::CLICK | Sense::FOCUS
    }

    fn bind(&mut self) -> Option<BindMut<'_, bool>> {
        Some(self.value.reborrow())
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        cx.join_roving();
        if cx.activation().is_some() {
            let all = !cx.mixed && cx.value().copied().unwrap_or(false);
            cx.set(!all);
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        if let Some(description) = &self.description {
            access.description(description.clone());
        }
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let style = cx.style;
        let disabled = cx.state().state == State::Disabled;
        // A collection's dot is drawn in its colour; a disabled one dimmed as a disabled control's
        // data colours are.
        let (on, off) = match self.colour {
            Some(colour) if disabled => {
                let dim = colour.mix(style.surface, 1.0 - Opacity::DISABLED);
                (dim, dim)
            }
            Some(colour) => (colour, colour),
            None if disabled => (style.disabled, style.disabled),
            None => (style.on, style.off),
        };
        let centre = cx.rect.center();
        let outer = style.side * DOT_SHARE;
        let ring = PaintShape::Circle(centre, ring_radius(outer, style.ring));
        let draw = ui.draw();
        // It ends under the middle of the ring, so no gap shows between them.
        let within = PaintShape::Circle(centre, ring_radius(outer, style.ring / 2.0));
        // A disabled dot's colour is already dimmed, so its faint fill is too.
        let faint = |colour: StyleColor, share: fn(&Faint) -> f32| {
            if let Some(faint) = &self.faint {
                draw.fill(&within, colour.mix(style.clear, 1.0 - share(faint)));
            }
        };
        match (self.installed, cx.mixed, cx.value().copied().unwrap_or(false)) {
            // Installed on the system: a filled dot in a dark tone of the on colour.
            (Some(ink), ..) => draw.fill(&PaintShape::Circle(centre, outer), ink),
            // Some on: the ring with its start half filled, and the other half faintly.
            (None, true, _) => {
                faint(on, |faint| faint.on);
                draw.stroke(&ring, StrokeWidth::Medium, on);
                draw.fill(&PaintShape::Polygon(half_disc(centre, outer, cx.flow.is_rtl())), on);
            }
            (None, false, true) => draw.fill(&PaintShape::Circle(centre, outer), on),
            (None, false, false) => {
                faint(off, |faint| faint.off);
                draw.stroke(&ring, StrokeWidth::Medium, off);
            }
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> EditResponse<bool> {
        cx.edit_response()
    }
}

/// The Activate and Deactivate rows of a context menu over `target`, which run their command on
/// it. They act on the menu's own target rather than the selection the commands' keys act on, so
/// what `target` holds enables them: they are off while activation is refused, and for a target
/// of installed fonts alone.
pub(super) fn activation_items(ui: &mut Ui, library: &mut Library, words: &LibraryWords, target: Target) {
    activation_items_offering(ui, library, words, target, (true, true));
}

/// [`activation_items`] with the Activate row only when `offer.0` and the Deactivate row only
/// when `offer.1`.
pub(super) fn activation_items_offering(ui: &mut Ui, library: &mut Library, words: &LibraryWords, target: Target, offer: (bool, bool)) {
    let why = library.activation.refused(words).or_else(|| library.installed_only(&target).then(|| words.installed_always.clone()));
    let rows = [
        (offer.0, LibraryCommand::Activate, &words.style_activate, "success"),
        (offer.1, LibraryCommand::Deactivate, &words.style_deactivate, "circle"),
    ];
    for (shown, command, label, icon) in rows {
        if !shown {
            continue;
        }
        let item = MenuItem::new(label.clone()).icon(IconSpec::from(IconId::new(icon)));
        let item = match &why {
            Some(why) => item.enabled(false).tooltip(TooltipSpec::new(why.clone()).disabled_text(why.clone())),
            None => item,
        };
        if item.show(ui).ran {
            library.menu_target = Some(target.clone());
            library.run(ui.ctx(), command, FireSource::Menu);
        }
    }
}

/// Shows the place of the picked `row`, if it has one.
fn pick(library: &mut Library, row: &Row) {
    if let Some(place) = place_of(row) {
        library.sidebar.row_shown = Some(place.clone());
        library.place = place;
        library.sidebar.picked = Some(row.clone());
    }
}

/// The row shown as picked, of the `rows` that show: the one the user picked while its place shows, else the
/// place's own, else another row of the place. The place's own when none of them shows.
fn shown_row(library: &Library, rows: &[&Entry]) -> Row {
    let place = &library.place;
    let own = row_of(place);
    let shows = |row: &Row| rows.iter().any(|entry| entry.key == *row);
    let picked = library.sidebar.picked.as_ref().filter(|row| row.stands_for(place) && shows(row));
    let row = match picked {
        Some(row) => Some(row),
        None if shows(&own) => Some(&own),
        None => rows.iter().map(|entry| &entry.key).find(|row| row.stands_for(place)),
    };
    row.cloned().unwrap_or(own)
}

/// The place a picked row shows; a section's title shows none.
fn place_of(row: &Row) -> Option<Place> {
    match row {
        Row::Head(_) | Row::Hint(_) => None,
        Row::View(view) | Row::Again { view, .. } => Some(Place::Library(view.clone())),
        Row::Catalogue(source) => Some(Place::Catalogue { source: source.clone() }),
        Row::Compare => Some(Place::Compare),
    }
}

/// The tag of the Remove Folder prompt: the folder it asks about, and the fonts it says are turned off.
struct RemoveFolder(MarkId, BTreeSet<FaceId>);

/// Asks whether to remove library folder `id`.
pub(super) fn ask_remove(library: &Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format, id: MarkId) {
    let Some(path) = library.marks().data().folders.iter().find(|f| f.id == id).map(|f| f.path.clone()) else { return };
    // The folder's own name: the full path is long and the sidebar row shows the same name.
    let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
    let question = words.remove_question.fill(&[("folder", &name)]);
    let mut prompt = StandardPrompt::custom(question).title(words.remove_folder_title.clone()).paragraph(words.remove_note.clone());
    let off = library.off_with_folder(&path).0;
    let active = off.len() as u64;
    if active > 0 {
        prompt = prompt.paragraph(words.act_remove_deactivates.text(active, &format.integer(active)));
    }
    // Cancel is the default button, so Remove is not the highlighted one.
    dialogs.open(
        prompt
            .button(PromptChoice::Proceed, words.remove.clone())
            .button(PromptChoice::Cancel, cancel.clone())
            .default_choice(PromptChoice::Cancel)
            .tag(RemoveFolder(id, off)),
    );
}

/// Removes the folder the Remove Folder prompt asked about, once the user confirmed it. Asks again when
/// that would turn off a font it did not count, one that became active from the folder since.
pub(super) fn take_remove_answer(library: &mut Library, answer: &mut PromptAnswer) {
    if answer.choice == PromptChoice::Proceed {
        if let Some(RemoveFolder(id, counted)) = answer.take_tag::<RemoveFolder>() {
            let path = library.marks().data().folders.iter().find(|f| f.id == id).map(|f| f.path.clone());
            if path.is_some_and(|path| !library.off_with_folder(&path).0.is_subset(&counted)) {
                library.ask(Action::AskRemove(id));
            } else {
                library.remove_folder(id);
            }
        } else {
            marks_ui::confirmed(library, answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use craft::egui::{Key, Modifiers};
    use craft::ui::testing::Fixture;
    use craft_font_activation::Fake;
    use epaint_default_fonts::EGUI_ICONS;

    use super::super::flow_tests::{family, nest_folder, open_library, run_fired, settle_library_until, sidebar_row, temp_folder};
    use super::super::sources::Collection;
    use super::*;

    #[test]
    fn an_empty_section_shows_one_command_row_that_stands_for_no_place() {
        let (fonts, ledger) = (temp_folder("sidebar-hint"), temp_folder("sidebar-hint-ledger"));
        let (_fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("the library is open");
        let words = LibraryWords::default();
        let rows = entries(library, &Counts::default(), &words);
        let mut open = OpenSet::new();
        open.set(&Row::Head(Head::Collections), true);
        let shown = shown(&rows, &open);
        let hints: Vec<&Row> = shown.iter().map(|e| &e.key).filter(|k| matches!(k, Row::Hint(Head::Collections))).collect();
        assert_eq!(hints.len(), 1);
        assert_eq!(place_of(hints[0]), None);
        assert!(shown.iter().any(|e| e.key == Row::View(View::All) && e.depth == 0));

        // A collection made, the section lists it and the row that makes one goes.
        library.marks.create_collection("Posters", 0).expect("the collection is made");
        open.set(&Row::Head(Head::Tags), true);
        let rows = entries(library, &Counts::default(), &words);
        let shown = super::shown(&rows, &open);
        assert!(!shown.iter().any(|e| e.key == Row::Hint(Head::Collections)), "a section with an item has no command row");
        assert!(shown.iter().any(|e| e.key == Row::Hint(Head::Tags)), "an empty one keeps its row");
    }

    #[test]
    fn online_lists_each_collection_of_the_index_with_its_total_after_the_folders() {
        let (fonts, ledger) = (temp_folder("sidebar-online"), temp_folder("sidebar-online-ledger"));
        let (_fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("the library is open");
        let collection = |id: &str, name: &str, families| Collection { id: id.to_owned(), name: name.to_owned(), families };
        library.set_collections(Arc::from(vec![collection("google/fonts", "Google Fonts", 1500), collection("notofonts", "Noto", 200)]));
        let words = LibraryWords::default();
        library.refresh_sources(&words);
        let rows = entries(library, &Counts::default(), &words);
        let at = rows.iter().position(|e| e.key == Row::Head(Head::Online)).expect("the online section");
        let folders = rows.iter().position(|e| e.key == Row::Head(Head::Folders)).expect("the folders section");
        assert!(folders < at, "Online comes after Folders");
        let online: Vec<&Row> = rows[at + 1..].iter().map(|e| &e.key).collect();
        assert_eq!(online, [&Row::Catalogue(Some("google/fonts".to_owned())), &Row::Catalogue(Some("notofonts".to_owned()))]);
        let google = &rows[at + 1];
        assert!(google.total > google.count, "a collection counts its installed families out of its total");
        assert_eq!(place_of(&google.key), Some(Place::Catalogue { source: Some("google/fonts".to_owned()) }));
    }

    #[test]
    fn a_library_folder_inside_another_one_has_a_row_of_its_own_in_each_place() {
        let (fonts, ledger) = (temp_folder("sidebar-nested"), temp_folder("sidebar-nested-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let inner = nest_folder(&fonts, &shared);
        settle_library_until(&mut fx, &shared, |library| library.folder_tree().iter().filter(|node| node.path == inner).count() == 2);
        let held = shared.borrow();
        let rows = entries(held.as_ref().expect("the library is open"), &Counts::default(), &LibraryWords::default());
        let place = Some(Place::Library(View::Folder(inner)));
        let own: Vec<&Entry> = rows.iter().filter(|row| place_of(&row.key) == place).collect();
        assert_eq!(own.len(), 2, "both rows show the folder");
        assert_ne!(own[0].key, own[1].key, "and each is told apart from the other");
        let keyed: HashSet<&Row> = rows.iter().map(|row| &row.key).collect();
        assert_eq!(keyed.len(), rows.len(), "as every row is");
    }

    /// Whether a row or tile whose name starts with `start` is marked as picked.
    fn marked(fx: &Fixture, start: &str) -> bool {
        let tree = fx.tree();
        tree.keys().into_iter().any(|key| tree.name_of(key).is_some_and(|name| name.starts_with(start)) && tree.selected_of(key) == Some(true))
    }

    #[test]
    fn a_folder_picked_in_a_group_that_closed_is_marked_in_the_row_that_shows() {
        let (fonts, ledger) = (temp_folder("sidebar-closed"), temp_folder("sidebar-closed-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let deep = fonts.0.join("Client").join("Deep");
        std::fs::create_dir_all(&deep).expect("a folder");
        std::fs::write(deep.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
        let inner = nest_folder(&fonts, &shared);
        settle_library_until(&mut fx, &shared, |library| {
            [&inner, &deep].into_iter().all(|path| library.folder_tree().iter().filter(|node| node.path == *path).count() == 2)
        });
        let again = |path: &Path| Row::Again { view: View::Folder(path.to_path_buf()), root: fonts.0.clone() };
        // Library folders start closed, so the row picked inside `fonts` is not on screen.
        pick(shared.borrow_mut().as_mut().expect("open"), &again(&inner));
        fx.settle();
        assert!(marked(&fx, "Client"), "the library folder's own row is on screen and marked");
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.sidebar.open.set(&Row::View(View::Folder(fonts.0.clone())), true);
            library.sidebar.open.set(&again(&inner), true);
            pick(library, &Row::View(View::Folder(deep.clone())));
        }
        fx.settle();
        assert!(marked(&fx, "Deep"), "with its own row in the closed folder, the second row is marked");
    }

    #[test]
    fn a_click_on_the_row_marked_for_a_hidden_one_picks_it() {
        let (fonts, ledger) = (temp_folder("sidebar-repick"), temp_folder("sidebar-repick-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let inner = nest_folder(&fonts, &shared);
        settle_library_until(&mut fx, &shared, |library| library.folder_tree().iter().filter(|node| node.path == inner).count() == 2);
        // Library folders start closed, so only the folder's own row shows.
        pick(shared.borrow_mut().as_mut().expect("open"), &Row::Again { view: View::Folder(inner.clone()), root: fonts.0.clone() });
        fx.settle();
        let (own, _) = sidebar_row(&fx, "Client").expect("its own row shows");
        fx.click(&own).settle();
        let held = shared.borrow();
        assert!(held.as_ref().expect("open").sidebar.picked == Some(Row::View(View::Folder(inner))), "the row clicked is the one picked");
    }

    #[test]
    fn the_activation_keys_act_on_the_place_shown_only_while_its_row_is_on_screen() {
        let (fonts, ledger) = (temp_folder("sidebar-keys"), temp_folder("sidebar-keys-ledger"));
        let fake = Arc::new(Fake::default());
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        let (all, _) = sidebar_row(&fx, "All Fonts").expect("the row is shown");
        fx.click(&all).settle();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = super::super::view::faces_of(&library.snapshot, &[family(library, "Hack")]);
            let id = library.marks.create_tag("Client", 0).expect("the tag is made");
            library.marks.add_to_tag(id, &hack).expect("Hack has it");
            library.place = Place::Library(View::Tag(id));
        }
        for (open, active) in [(false, 0), (true, 1)] {
            shared.borrow_mut().as_mut().expect("open").sidebar.open.set(&Row::Head(Head::Tags), open);
            fx.settle();
            fx.key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT).settle();
            run_fired(&mut fx, &shared);
            assert_eq!(fake.registered().len(), active, "the Tags section is open: {open}");
        }
    }

    #[test]
    fn needs_attention_shows_only_when_a_family_has_a_problem_and_active_views_are_gone() {
        let (fonts, ledger) = (temp_folder("sidebar-attention"), temp_folder("sidebar-attention-ledger"));
        let (_fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("the library is open");
        let words = LibraryWords::default();
        let has = |rows: &[Entry], view: View| rows.iter().any(|e| e.key == Row::View(view.clone()));
        let rows = entries(library, &Counts::default(), &words);
        assert!(!has(&rows, View::NeedsAttention));
        let rows = entries(library, &Counts { attention: 2, ..Counts::default() }, &words);
        assert!(has(&rows, View::NeedsAttention));
        assert!(!has(&rows, View::Active) && !has(&rows, View::Inactive));
    }

    #[test]
    fn the_ring_reaches_the_edge_of_the_filled_dot_and_the_half_disc_stays_inside_it() {
        let (outer, width) = (7.0_f32, 1.5_f32);
        // A circle's stroke spans its radius to the radius plus the width.
        let reach = ring_radius(outer, width) + width;
        assert!((reach - outer).abs() < 1e-4, "an off ring is as large as an on dot");
        let centre = Pos2::new(10.0, 10.0);
        for rtl in [false, true] {
            for point in half_disc(centre, outer, rtl) {
                assert!(point.distance(centre) <= reach + 1e-3, "the filled half lies within the ring's outer edge");
            }
        }
    }
}
