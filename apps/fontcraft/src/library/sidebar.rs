//! The sidebar: one tree of the library's views, the user's collections, smart filters and tags,
//! the library folders with the folders below them, and the online collections of the catalogue
//! the Fonts panel shows.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::behavior::{CancelReason, DisplayOrder, EditEvent, IconId, ItemSource, Metrics, Mixed, Selection, SelectionChange, Sense};
use craft::egui::{Pos2, Ui, Vec2};
use craft::i18n::Format;
use craft::theme::variant::Tone;
use craft::theme::{Mix as _, Opacity};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::Button;
use craft::ui::contract::{
    Access, Bind, BindMut, CollectionEvent, Common, Component, Cx, DropKind, DropPlace, Edit as _, EditResponse, Gap, MeasureCx, OsFiles, PaintUi,
    Pointer as _, Props as _, Role, Show as _, ShowCollection as _, ShowContainer as _, Sizing, Styled as _, TooltipSpec, Trigger, request_rename,
};
use craft::ui::dialog::{DialogHost, PromptAnswer, PromptChoice, StandardPrompt};
use craft::ui::display::Divider;
use craft::ui::layout_components::Stack;
use craft::ui::list::{LeadColumn, List, ListRow, OpenSet, RowInk};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::{IconSpec, PaintShape, StrokeWidth};
use craft::ui::runtime::commands::FireSource;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::{ComponentStyle, FocusLook, State, StyleColor, StyleCx, TypeRole};
use craft_font_activation::FaceState;
use craft_font_library::{Counts, MarkId, View};

use super::activation::{Target, changeable, wanted};
use super::commands::LibraryCommand;
use super::smart_ui::Ask;
use super::{Action, Library, Place, marks_ui};
use crate::words::LibraryWords;

/// A section of the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Head {
    Collections,
    SmartFilters,
    Tags,
    Folders,
    Online,
}

/// A row of the sidebar, by what it stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    /// A section's title.
    Head(Head),
    /// The hint that stands in an empty section; it stands for no place.
    Hint(Head),
    /// A view of the library.
    View(View),
    /// The Fonts panel's catalogue, by the collection the row stands for; `None` for the one row
    /// that stands for the whole catalogue when the index names no collections.
    Catalogue(Option<String>),
    /// The comparison.
    Compare,
}

/// What the sidebar keeps between frames.
pub struct SidebarState {
    /// The open groups; sections start open, folders closed.
    open: OpenSet<Row>,
    /// How active each group row's fonts are, for what they were counted from.
    activity: Option<(ActivityKey, Arc<Activity>)>,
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
        for head in [Head::Collections, Head::SmartFilters, Head::Tags, Head::Folders, Head::Online] {
            open.set(&Row::Head(head), true);
        }
        SidebarState { open, activity: None }
    }

    /// Opens the section `head`, so a row new in it shows.
    pub(super) fn reveal(&mut self, head: Head) {
        self.open.set(&Row::Head(head), true);
    }
}

/// The sections Settings › Font List can hide: Collections, Smart Filters and Tags. A hidden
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
}

impl Shown<'_> {
    /// The dot of row `at`: how many of its fonts are on, out of how many; `None` for a row
    /// without one.
    fn dot(&self, at: usize) -> Option<(u32, u32, u32)> {
        match &self.rows.get(at)?.key {
            Row::View(view) if has_dot(view) => Some(self.activity.get(view).copied().unwrap_or_default()),
            _ => None,
        }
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

    /// A hint can't take the lead, so keyboard navigation passes it by.
    fn enabled(&self, at: usize) -> bool {
        self.rows.get(at).is_none_or(|e| !matches!(e.key, Row::Hint(_)))
    }

    /// Type-ahead skips hints.
    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.rows.get(at).filter(|e| !matches!(e.key, Row::Hint(_))).map(|e| Cow::Borrowed(e.label.as_str()))
    }
}

impl ItemSource<Row> for Shown<'_> {}

/// Whether the row of `view` stands for a group of fonts, which its dot activates.
fn has_dot(view: &View) -> bool {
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
        activity.insert(view, (on, total, installed));
    }

    let snapshot = Arc::clone(&library.snapshot);
    let folders: HashMap<&Path, usize> = library.folder_tree().iter().enumerate().map(|(at, node)| (node.path.as_path(), at)).collect();
    let mut counts = vec![(0u32, 0u32, 0u32); folders.len()];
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
    for (node, count) in library.folder_tree().iter().zip(counts) {
        activity.insert(View::Folder(node.path.clone()), count);
    }
    activity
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

    // An empty section stays open and shows one hint row in place of its items.
    let hint = |rows: &mut Vec<Entry>, section: Head, label: &Label| {
        rows.push(Entry { key: Row::Hint(section), label: label.clone(), depth: 1, group: false, count: None, total: None, unavailable: false });
    };

    // Collections, smart filters and tags each show unless Settings › Font List hides them.
    let sections = Sections::of(library);
    let data = library.marks().data();
    if sections.collections {
        head(&mut rows, Head::Collections, &words.collections, true);
        for c in &data.collections {
            rows.push(view(View::Collection(c.id), Label::from(c.name.clone()), 1));
        }
        if data.collections.is_empty() {
            hint(&mut rows, Head::Collections, &words.hint_collections);
        }
    }
    if sections.smart_filters {
        head(&mut rows, Head::SmartFilters, &words.smart_filters, true);
        for f in &data.smart_filters {
            rows.push(view(View::SmartFilter(f.id), Label::from(f.name.clone()), 1));
        }
        if data.smart_filters.is_empty() {
            hint(&mut rows, Head::SmartFilters, &words.hint_smart_filters);
        }
    }
    if sections.tags {
        head(&mut rows, Head::Tags, &words.tags, true);
        for t in &data.tags {
            rows.push(view(View::Tag(t.id), Label::from(t.name.clone()), 1));
        }
        if data.tags.is_empty() {
            hint(&mut rows, Head::Tags, &words.hint_tags);
        }
    }

    let tree = library.folder_tree();
    head(&mut rows, Head::Folders, &words.folders, true);
    let unavailable = &library.status().unavailable;
    // A library folder shows by its label, a folder in it by its own name.
    let roots: Vec<PathBuf> = tree.iter().filter(|node| node.depth == 0).map(|node| node.path.clone()).collect();
    let mut labels = library.sources.folder_labels(&roots, words).into_iter();
    for node in tree {
        let label = if node.depth == 0 { labels.next() } else { None };
        let label = label.unwrap_or_else(|| folder_name(&node.path));
        let mut entry = view(View::Folder(node.path.clone()), Label::from(label), node.depth + 1);
        entry.group = node.has_children;
        if node.depth > 0 {
            entry.count = Some(node.families);
        }
        entry.unavailable = node.depth == 0 && unavailable.contains(&node.path);
        rows.push(entry);
    }
    if tree.is_empty() {
        hint(&mut rows, Head::Folders, &words.hint_folders);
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

/// Fills the sidebar: the tree, then the Add menu under it.
pub fn show(ui: &mut Ui, library: &mut Library) {
    let words = Env::of(ui).words::<LibraryWords>().clone();
    // A place in a section just hidden goes back to all fonts, so the body shows no place the
    // sidebar can't show.
    if let Place::Library(view) = &library.place
        && !Sections::of(library).shows(view)
    {
        library.place = Place::Library(View::All);
    }
    library.refresh_sources(&words);
    let counts = library.query_counts();
    let env = Env::of(ui);
    let format = env.format();
    let rows = entries(library, &counts, &words);
    let groups: Vec<Row> = rows.iter().filter(|e| e.group).map(|e| e.key.clone()).collect();
    let activity = activity(library);
    let refused = library.activation.refused(&words);
    let shown_rows = Shown { rows: shown(&rows, &library.sidebar.open), activity: &activity };
    // The view of the dot pressed this pass, with what it asks for: on, or off.
    let pressed: Cell<Option<(View, bool)>> = Cell::new(None);
    let mut selection = Selection::single(row_of(&library.place));
    Stack::new().sizing(Sizing::Fill).label(words.sidebar.clone()).show(ui, |ui, _| {
        marks_ui::start_rename(ui.ctx(), library);
        let colours = marks_ui::palette(ui.ctx());
        let writable = library.marks().read_only().is_none();
        // A library folder's name is the app's setting, so it can be renamed while the user data
        // is read only.
        let roots: Vec<&Path> = library.folder_tree().iter().filter(|node| node.depth == 0).map(|node| node.path.as_path()).collect();
        let standard = library.standard_folder();
        let out = List::new(words.places.clone())
            .id(marks_ui::sidebar_list())
            .tree(true)
            .rename(true)
            .can_rename(|key: &Row| match key {
                Row::View(View::Collection(_) | View::Tag(_)) => writable,
                Row::View(View::Folder(path)) => roots.contains(&path.as_path()),
                _ => false,
            })
            .takes_drop(marks_ui::drop_kind(writable))
            // Files from the file manager dropped on a collection or tag are imported into it;
            // dropped on a library folder, they are copied into that folder on disk.
            .takes_drop(DropKind::new::<OsFiles>(DropPlace::Onto, move |_, at| match at.key() {
                Some(Row::View(View::Folder(_))) => true,
                Some(row) => writable && marks_ui::mark_of(row).is_some(),
                None => false,
            }))
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &shown_rows, &mut |key, item| {
                let Some(entry) = shown_rows.rows.get(item.at) else { return ListRow::new(Label::Empty) };
                // One muted line, cut where the sidebar is narrow: a row's label doesn't wrap, and
                // wrapped lines under an empty label leave a blank line above the hint.
                if matches!(key, Row::Hint(_)) {
                    return ListRow::new(entry.label.clone()).depth(entry.depth).ink(RowInk::Muted);
                }
                let mut row = ListRow::new(entry.label.clone()).depth(entry.depth);
                // The dot leads the label, after the indent and the disclosure arrow.
                if let (Row::View(view), Some(dot)) = (key, shown_rows.dot(item.at)) {
                    // A collection's or a tag's dot is drawn in its colour, which the row shows no other way.
                    let colour = marks_ui::mark_of(key).and_then(|mark| marks_ui::mark_colour(library.marks(), mark)).and_then(|colour| {
                        marks_ui::swatch(&colours, colour).map(|(at, colour)| (colour, words.colour_n.fill(&[("n", &format.integer(at as u64 + 1))])))
                    });
                    let dot = activation_dot(dot, entry.label.as_str(), &words, refused.as_ref(), colour);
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
                if matches!(key, Row::Head(_)) {
                    row = row.role(TypeRole::SectionCaption);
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
                if let Row::View(View::Folder(path)) = key
                    && standard.as_ref() == Some(path)
                {
                    row = row.trailing_icon(IconSpec::from(IconId::new("star_filled")), words.standard_folder_mark.clone());
                }
                row
            });
        // A dot activates every font of its row, or deactivates them when all are on, as the
        // row's menu does; the place shown and the selection stay.
        if let Some((view, on)) = pressed.take() {
            library.menu_target = Some(Target::View(view));
            library.run(ui.ctx(), if on { LibraryCommand::Activate } else { LibraryCommand::Deactivate }, FireSource::Menu);
        }
        for event in &out.events {
            match event {
                CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                    if let Some(place) = keys.last().and_then(place_of) {
                        library.place = place;
                    }
                }
                CollectionEvent::Rename(EditEvent::Cancel { reason, .. }) => {
                    marks_ui::rename_cancelled(library, *reason == CancelReason::Escape);
                }
                CollectionEvent::Rename(EditEvent::Commit { after, .. }) => {
                    marks_ui::named(library);
                    if let Row::View(View::Folder(path)) = &after.key {
                        library.rename_folder(path, &after.name);
                    } else if let Some(mark) = marks_ui::mark_of(&after.key) {
                        library.ask(Action::Marks(marks_ui::Request::Rename(mark, after.name.clone())));
                    }
                }
                CollectionEvent::Dropped { at, payload, .. } => {
                    if let Some(files) = payload.get::<OsFiles>() {
                        let paths = files.files.iter().filter_map(|file| file.path.clone()).collect();
                        if let Some(Row::View(View::Folder(folder))) = at.key() {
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
        let read_only = library.marks().read_only().is_some();
        match out.menu.as_ref().map(|request| &request.key) {
            Some(Row::View(View::Folder(path))) => {
                let target = Target::View(View::Folder(path.clone()));
                let root = root_id(library, path);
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
        Bar::new(words.sidebar_actions.clone(), BarKind::Tool).tab_stops().gap(Gap::Item).wrap().show(ui, |ui, _| {
            let opener = Button::new(words.add.clone()).show(ui);
            Menu::new(words.add.clone()).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
                for command in [LibraryCommand::AddFolder, LibraryCommand::NewCollection, LibraryCommand::NewTag, LibraryCommand::NewSmartFilter] {
                    MenuItem::command(command).show(ui);
                }
            });
        });
    });
}

/// The dot of a group row whose fonts are `on` out of the `total` activation can change, with
/// `installed` more installed on the system, named for the row's `label`: off while none is on,
/// mixed while some are, on while all are, and installed while the row holds installed fonts
/// alone. It is off limits while the row has nothing to activate or activation is `refused`, and
/// its tooltip says what a click does, why activation is refused, or that the fonts are installed.
fn activation_dot(
    (on, total, installed): (u32, u32, u32),
    label: &str,
    words: &LibraryWords,
    refused: Option<&Label>,
    colour: Option<(StyleColor, String)>,
) -> ActivationDot {
    let only_installed = total == 0 && installed > 0;
    let value = match () {
        _ if only_installed => Mixed::Same(true),
        _ if on == 0 || total == 0 => Mixed::Same(false),
        _ if on >= total => Mixed::Same(true),
        _ => Mixed::Mixed,
    };
    let mut dot = ActivationDot::new(value).label(words.activate_family.fill(&[("family", label)])).enabled(refused.is_none() && total > 0);
    dot.installed = only_installed;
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
    /// The surface the dot sits on, which the installed dot's dark tone leans toward.
    surface: StyleColor,
}

/// The dot's radius as a share of its side, as the icon set draws its circles.
const DOT_SHARE: f32 = 0.42;

/// How far the installed dot's colour leans from the on colour toward the surface.
const INSTALLED_TONE: f32 = 0.55;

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

/// A group row's activation switch, drawn as a dot: an empty ring while off, a ring with its
/// start half filled while mixed, a filled dot while on, and a filled dot in a dark tone while its
/// fonts are all installed on the system, which activation can't change. A click turns it off
/// while on, else on.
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
    /// Every font of the row is installed on the system.
    installed: bool,
}

impl ActivationDot {
    fn new(value: Mixed<bool>) -> Self {
        ActivationDot { common: Common::new(), value: Bind::given(value), colour: None, description: None, installed: false }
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
            surface: cx.color(colors.surface.panel),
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
            Some(colour) if disabled && !self.installed => {
                let dim = colour.mix(style.surface, 1.0 - Opacity::DISABLED);
                (dim, dim)
            }
            Some(colour) => (colour, colour),
            None if disabled && !self.installed => (style.disabled, style.disabled),
            None => (style.on, style.off),
        };
        let centre = cx.rect.center();
        let outer = style.side * DOT_SHARE;
        let ring = PaintShape::Circle(centre, ring_radius(outer, style.ring));
        let draw = ui.draw();
        match (self.installed, cx.mixed, cx.value().copied().unwrap_or(false)) {
            // Installed on the system: a filled dot in a dark tone of the on colour.
            (true, ..) => draw.fill(&PaintShape::Circle(centre, outer), on.mix(style.surface, INSTALLED_TONE)),
            // Some on: the ring with its start half filled.
            (false, true, _) => {
                draw.stroke(&ring, StrokeWidth::Medium, on);
                draw.fill(&PaintShape::Polygon(half_disc(centre, outer, cx.flow.is_rtl())), on);
            }
            (false, false, true) => draw.fill(&PaintShape::Circle(centre, outer), on),
            (false, false, false) => draw.stroke(&ring, StrokeWidth::Medium, off),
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

/// The place a picked row shows; a section's title shows none.
fn place_of(row: &Row) -> Option<Place> {
    match row {
        Row::Head(_) | Row::Hint(_) => None,
        Row::View(view) => Some(Place::Library(view.clone())),
        Row::Catalogue(source) => Some(Place::Catalogue { source: source.clone() }),
        Row::Compare => Some(Place::Compare),
    }
}

/// The tag of the Remove Folder prompt: the folder it asks about.
struct RemoveFolder(MarkId);

/// Asks whether to remove library folder `id`.
pub(super) fn ask_remove(library: &Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format, id: MarkId) {
    let Some(path) = library.marks().data().folders.iter().find(|f| f.id == id).map(|f| f.path.clone()) else { return };
    // The folder's own name: the full path is long and the sidebar row shows the same name.
    let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
    let question = words.remove_question.fill(&[("folder", &name)]);
    let mut prompt = StandardPrompt::custom(question).title(words.remove_folder_title.clone()).paragraph(words.remove_note.clone());
    let active = library.activation.state().wanted_in(&path).len() as u64;
    if active > 0 {
        prompt = prompt.paragraph(words.act_remove_deactivates.text(active, &format.integer(active)));
    }
    // Cancel is the default button, so Remove is not the highlighted one.
    dialogs.open(
        prompt
            .button(PromptChoice::Proceed, words.remove.clone())
            .button(PromptChoice::Cancel, cancel.clone())
            .default_choice(PromptChoice::Cancel)
            .tag(RemoveFolder(id)),
    );
}

/// Removes the folder the Remove Folder prompt asked about, once the user confirmed it.
pub(super) fn take_remove_answer(library: &mut Library, answer: &mut PromptAnswer) {
    if answer.choice == PromptChoice::Proceed {
        if let Some(RemoveFolder(id)) = answer.take_tag::<RemoveFolder>() {
            library.remove_folder(id);
        } else {
            marks_ui::confirmed(library, answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_font_activation::Fake;

    use super::super::flow_tests::{open_library, temp_folder};
    use super::super::sources::Collection;
    use super::*;

    #[test]
    fn an_empty_section_shows_one_hint_row_that_stands_for_no_place() {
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
