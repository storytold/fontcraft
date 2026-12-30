//! The window's body: the library's notices over the picked view, which is the library's
//! families or the Fonts panel, all under a veil that takes folders dropped on the window.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::behavior::{DisplayOrder, ItemSource};
use craft::egui::{Id, Ui};
use craft::theme::variant::{Emphasis, Tone, Variant};
use craft::ui::buttons::{Button, Link};
use craft::ui::contract::{
    Bind, CollectionEvent, Gap, LeadSource, ListDrag, Politeness, Props as _, RowAlign, Show as _, ShowCollection as _, ShowContainer as _,
    SpaceAction, announce,
};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::popover::DropVeil;
use craft::ui::runtime::commands::{FireSource, fire};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::runtime::measure;
use craft::ui::style::{StyleColor, StyleCx, TypeRole};
use craft::ui::tile_grid::{CaptionPlace, CardMark, CardText, ColumnRule, GridZoom, PictureEdge, Tile, TileGrid, TilePartEvent, TileZoom};
use craft_font_library::traits::{
    TAG_BIG_X_HEIGHT, TAG_BLACKLETTER, TAG_COLOUR, TAG_CONDENSED, TAG_DECORATIVE, TAG_HANDWRITTEN, TAG_HEAVY, TAG_HIGH_CONTRAST, TAG_ITALIC,
    TAG_LIGHT, TAG_MONO, TAG_MONOLINE, TAG_SANS, TAG_SCRIPT, TAG_SERIF, TAG_SLAB, TAG_SMALL_X_HEIGHT, TAG_VARIABLE, TAG_WIDE,
};
use craft_font_library::{FaceId, Family, FamilyKey, MarkId, Results, SearchProblem, SidebarItem, Snapshot, View};

use super::activation::{Change, Target};
use super::cards::{self, Card, CutNames, MarkSpots, Shape};
use super::commands::LibraryCommand;
use super::documents::is_document;
use super::marks_ui::{self, FamilyMarks, Request};
use super::{Action, DraggedFaces, Library, Place, Problem, Why};
use crate::fonts::FontsView;
use crate::prefs::{Layout, SAMPLE_SIZE};
use crate::remote::Tab;
use crate::words::LibraryWords;

/// Fills the body with the library's notices and the place the sidebar picked.
pub fn show(ui: &mut Ui, library: &mut Library, fonts: &mut FontsView) {
    let words = Env::of(ui).words::<LibraryWords>().clone();
    // Positional, so a collection or tag in the sidebar takes the files dropped on it.
    let documents = ui.input(|input| {
        let mut files = input.raw.hovered_files.iter().map(|file| file.path.as_deref());
        !input.raw.hovered_files.is_empty() && files.all(|path| path.is_some_and(is_document))
    });
    let label = if documents { &words.document_fonts_drop } else { &words.drop_folders };
    DropVeil::new(label.clone()).positional().show_with_files(ui, |ui, dropped| {
        if let Some(dropped) = dropped {
            let paths: Vec<_> = dropped.files.iter().filter_map(|file| file.path.clone()).collect();
            if !paths.is_empty() {
                library.ask(Action::Import { paths, mark: None });
            }
        }
        notices(ui, library, &words);
        fonts.follow(&library.place);
        match library.place.clone() {
            Place::Catalogue { .. } => {
                fonts.set_tab(Tab::Catalogue);
                // The library's search field searches the catalogue too: the window has one.
                fonts.search(&library.search);
                if std::mem::take(&mut library.clear_online) {
                    fonts.clear_filters(&mut library.view);
                    library.save_view();
                }
                fonts.show(ui, &mut library.view);
                library.online_filtered = fonts.narrowed();
            }
            Place::Library(view) if library_only(&view) && library.marks().data().folders.is_empty() => {
                let notice = Notice::new(Tone::Neutral, words.empty_text.clone())
                    .layout(NoticeLayout::Centred)
                    .title(words.empty_title.clone())
                    .action(NoticeAction::command(LibraryCommand::AddFolder));
                centred(ui, notice);
            }
            Place::Library(_) => families(ui, library, &words),
            Place::Compare => super::compare::show(ui, library, &words),
        }
    });
}

/// What in the search box can't be used: a filter name it doesn't know, searched as plain text,
/// or a value a filter doesn't know, which finds nothing or is ignored. On the online fonts, that
/// they are searched by name while the search asks for more.
fn search_notice(ui: &mut Ui, library: &Library, words: &LibraryWords) {
    if library.search.trim().is_empty() {
        return;
    }
    match library.place {
        Place::Library(_) => {}
        Place::Catalogue { .. } => {
            if library.query.uses_search_language(&library.search) {
                Notice::new(Tone::Info, words.search_online_formulas.clone()).layout(NoticeLayout::Bar).show(ui);
            }
            return;
        }
        Place::Compare => return,
    }
    let lines: Vec<String> = library
        .query
        .search_problems(&library.search)
        .into_iter()
        .map(|problem| match problem {
            SearchProblem::UnknownFilter(name) => words.search_unknown_filter.fill(&[("name", &name)]).to_string(),
            SearchProblem::UnknownValue { filter, value, ignored } => {
                let note = if ignored { &words.search_ignored_value } else { &words.search_unknown_value };
                note.fill(&[("filter", &filter), ("value", &value)]).to_string()
            }
        })
        .collect();
    let Some((first, rest)) = lines.split_first() else { return };
    Notice::new(Tone::Warn, first.clone()).layout(NoticeLayout::Bar).lines(rest.to_vec()).show(ui);
}

/// The notices over the view: the first run's, folders that can't be reached, user data that did
/// not load cleanly, and the last problem.
pub(super) fn notices(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let env = Env::of(ui);
    if matches!(library.place, Place::Library(_)) && library.first_run() {
        first_run(ui, library, words);
    }
    let unavailable = &library.status().unavailable;
    if !unavailable.is_empty() {
        let count = unavailable.len() as u64;
        let lines: Vec<String> = unavailable.iter().map(|path| path.display().to_string()).collect();
        Notice::new(Tone::Warn, words.unavailable_notice.text(count, &env.format().integer(count))).layout(NoticeLayout::Bar).lines(lines).show(ui);
    }
    super::activation_ui::notices(ui, library, words);
    super::export::notices(ui, library, words);
    search_notice(ui, library, words);
    super::import::notice(ui, library);
    super::documents_ui::notices(ui, library, words);
    super::trash::notices(ui, library, words);
    super::print::notices(ui, library, words);
    if library.marks().read_only().is_some() {
        let out = Notice::new(Tone::Warn, words.read_only_text.clone())
            .layout(NoticeLayout::Bar)
            .title(words.read_only_title.clone())
            .action(NoticeAction::new(words.restore_backup.clone()))
            .action(NoticeAction::new(words.start_over.clone()))
            .show(ui);
        match out.action {
            Some(0) => library.ask(Action::RestoreBackup),
            Some(1) => library.ask(Action::StartOver),
            _ => {}
        }
    }
    if let Some(problem) = library.problem() {
        let why = |why: &Why| match why {
            Why::ReadOnly => words.why_read_only.as_str().to_owned(),
            Why::NoBackup => words.why_no_backup.as_str().to_owned(),
            Why::BackupUnusable => words.why_backup_unusable.as_str().to_owned(),
            Why::Other(text) => text.clone(),
        };
        let message = match problem {
            Problem::NotFolders => words.not_folders.as_str().to_owned(),
            Problem::Change(e) => words.change_failed.fill(&[("error", &why(e))]).to_string(),
            Problem::Recovery(e) => words.recovery_failed.fill(&[("error", &why(e))]).to_string(),
            Problem::ComparisonFull => super::compare::full_text(words, env.format()),
            Problem::FileMissing(path) => words.reveal_missing.fill(&[("file", &path.display().to_string())]).to_string(),
            Problem::CopyUnused(unused) => {
                let count = |n: usize| (n as u64, env.format().integer(n as u64));
                let (gone, elsewhere) = (count(unused.gone), count(unused.elsewhere));
                let gone = (gone.0 > 0).then(|| words.copy_gone.text(gone.0, &gone.1).to_string());
                let elsewhere = (elsewhere.0 > 0).then(|| words.copy_elsewhere.text(elsewhere.0, &elsewhere.1).to_string());
                gone.into_iter().chain(elsewhere).collect::<Vec<_>>().join(" ")
            }
        };
        if Notice::new(Tone::Bad, message).layout(NoticeLayout::Bar).dismiss().show(ui).dismissed {
            library.ask(Action::Dismiss);
        }
    }
}

/// The notice of the first run, over the system's fonts: add a folder of your own, or browse the
/// free fonts. Either, or closing it, ends the first run.
fn first_run(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let out = Notice::new(Tone::Info, words.first_run_text.clone())
        .layout(NoticeLayout::Bar)
        .title(words.first_run_title.clone())
        .action(NoticeAction::new(words.first_run_add.clone()).part("add_folder"))
        .action(NoticeAction::new(words.first_run_browse.clone()).part("browse"))
        .dismiss()
        .show(ui);
    match out.action {
        // The folder ends the first run once it is in the library; the picker may be cancelled.
        Some(0) => {
            fire(ui.ctx(), LibraryCommand::AddFolder, FireSource::Pointer);
        }
        Some(1) => {
            fire(ui.ctx(), LibraryCommand::BrowseFreeFonts, FireSource::Pointer);
        }
        _ if out.dismissed => library.finish_first_run(),
        _ => {}
    }
}

/// The sample sizes the size slider offers, in points.
pub(super) const SIZES: RangeInclusive<f64> = crate::prefs::SAMPLE_SIZES;
/// How far a zoom key or Zoom In and Zoom Out change the sample size, in points.
pub(super) const SIZE_STEP: f64 = 4.0;
/// The grid's zoom: the sample size as a factor of the default size, so the zoom keys and the
/// size slider change one value, and tiles grow with their samples.
const ZOOM: TileZoom = TileZoom::bounded(*SIZES.start() / SAMPLE_SIZE as f64, *SIZES.end() / SAMPLE_SIZE as f64, SIZE_STEP / SAMPLE_SIZE as f64, 1.0);
/// The most sidebar entries a search names over the families.
const MOST_MATCHES: usize = 6;

/// The families the body shows, in order, and where each key is.
#[derive(Clone)]
pub(crate) struct Families {
    snapshot: Arc<Snapshot>,
    results: Results,
    positions: Arc<HashMap<FamilyKey, usize>>,
}

impl Families {
    /// The families of `results` in `snapshot`.
    pub(crate) fn new(snapshot: Arc<Snapshot>, results: Results) -> Self {
        let positions = results.keys(&snapshot).cloned().enumerate().map(|(at, key)| (key, at)).collect();
        Families { snapshot, results, positions: Arc::new(positions) }
    }

    /// Whether these are the families of `results`: the query engine hands out its last answer
    /// again while nothing changed.
    pub(crate) fn holds(&self, results: &Results) -> bool {
        self.results.generation() == results.generation() && std::ptr::eq(self.results.indices(), results.indices())
    }

    /// What identifies these families among others: the query's generation and answer.
    pub(super) fn identity(&self) -> (u64, usize) {
        (self.results.generation(), self.results.indices().as_ptr() as usize)
    }

    pub(super) fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &FamilyKey> {
        self.results.keys(&self.snapshot)
    }

    pub(super) fn family(&self, at: usize) -> Option<&Family> {
        self.results.indices().get(at).and_then(|&i| self.snapshot.families.get(i as usize))
    }

    /// How the family at `at` meets the sample text.
    pub(super) fn fit(&self, at: usize) -> cards::Fit {
        self.results
            .indices()
            .get(at)
            .map_or_else(cards::Fit::default, |&i| cards::Fit { missing: self.results.missing(i), dimmed: !self.results.can_show(i) })
    }

    /// How many families the place, search and filters keep that can't show the sample text.
    pub(super) fn unfit(&self) -> u32 {
        self.results.unfit()
    }
}

impl DisplayOrder<FamilyKey> for Families {
    fn len(&self) -> usize {
        self.results.len()
    }

    fn key(&self, at: usize) -> FamilyKey {
        self.family(at).map_or_else(|| FamilyKey(Arc::from("")), |family| family.key.clone())
    }

    fn index_of(&self, key: &FamilyKey) -> Option<usize> {
        self.positions.get(key).copied()
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.family(at).map(|family| Cow::Borrowed(&*family.name))
    }
}

impl ItemSource<FamilyKey> for Families {}

/// The id of the families' grid. It is fixed, so the grid keeps the keyboard focus when the details
/// pane opens or closes beside it and changes where the grid sits in the window.
pub(super) fn families_id() -> Id {
    Id::unique("library-families")
}

/// The filter column, when it shows, beside the families of the picked view.
pub(super) fn families(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    if !library.filter_column_shown() {
        let rect = ui.available_rect_before_wrap();
        family_list(ui, library, words);
        if library.filters_over_shown() {
            super::filters::show_over(ui, rect, library, words);
        }
        return;
    }
    let columns = super::filters::columns(ui, ui.available_width());
    Grid::of_columns(columns).gap(Gap::None).fill().show(ui, |ui, _| {
        super::filters::show(ui, library, words);
        // A line down the body sets the filters apart from the families.
        Divider::vertical().show(ui);
        Stack::new().fill().show(ui, |ui, _| family_list(ui, library, words));
    });
}

/// The toolbar over the families of the picked view, as a list or as tiles.
fn family_list(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    super::toolbar::show(ui, library, words);
    sidebar_matches(ui, library, words);
    let size = library.view.size;
    library.view.size = if size.is_finite() { size.clamp(*SIZES.start() as f32, *SIZES.end() as f32) } else { SAMPLE_SIZE };
    let families = library.families();
    let hidden = library.facet_counts().hidden as usize;
    if library.hidden != hidden {
        library.hidden = hidden;
        ui.ctx().request_repaint();
    }
    // An empty view says it in its own message, with the same action.
    if !families.is_empty() {
        unfit_line(ui, library, words, families.unfit());
    }
    announce_count(ui, library, words, families.len());
    library.refresh_sources(words);
    let snapshot = Arc::clone(&families.snapshot);
    let view = library.view.clone();
    let loader = library.faces.clone();
    let env = Env::of(ui);
    let format = env.format();
    let before = f64::from(view.size / SAMPLE_SIZE);
    let mut factor = before;
    let shown = match &library.place {
        Place::Library(shown) => shown.clone(),
        Place::Catalogue { .. } | Place::Compare => View::All,
    };
    if families.is_empty() {
        if library.shown != (0, 0) {
            library.shown = (0, 0);
            ui.ctx().request_repaint();
        }
        empty(ui, library, &shown, families.unfit(), words);
        return;
    }
    let comparing = library.comparing();
    let compared: Vec<FamilyKey> = if comparing { library.compare.members().iter().map(|m| m.family.clone()).collect() } else { Vec::new() };
    let pane_closed = !comparing && library.details_family().is_none();
    let dragged = Arc::clone(&snapshot);
    let shape = Shape::of(&StyleCx::of_env(ui.ctx(), &env), view.layout, ui.available_width(), view.size);
    let marks = FamilyMarks::cached(&mut library.marks_cache, &mut library.marks, &shown, &families);
    let unpicked = cards::before_press(ui.ctx(), &library.selection);
    let grid = TileGrid::new(words.families.clone())
        .id(families_id())
        .type_ahead(true)
        .selection(Bind::bound(&mut library.selection))
        .zoom(GridZoom::Bound(Bind::bound(&mut factor), ZOOM))
        .drag_payload(move |drag: &ListDrag<FamilyKey>| Some(DraggedFaces(faces_of(&dragged, &drag.keys))))
        .column_rule(ColumnRule::Exactly(shape.columns))
        .caption(CaptionPlace::None)
        .aspect(shape.aspect);
    // While comparing, Space adds the lead to the comparison or takes it out; otherwise it is the
    // Toggle Active key's.
    let grid = grid.space(if comparing { SpaceAction::Preview } else { SpaceAction::None });
    let grid = match view.layout {
        Layout::Tiles => grid.card().card_text(CardText::Library).card_mark(CardMark::Card),
        Layout::List => grid.picture_edge(PictureEdge::Fill).row_rules(),
    };
    let in_tag = matches!(shown, View::Tag(_));
    let activation = Arc::clone(library.activation.index());
    let colours = marks_ui::palette(&library.settings, ui.ctx());
    // The collections, then the tags, in the sidebar's order, each in its colour.
    let data = library.marks.data();
    let marked = data
        .collections
        .iter()
        .map(|c| (marks_ui::Mark::Collection(c.id), &c.name))
        .chain(data.tags.iter().map(|t| (marks_ui::Mark::Tag(t.id), &t.name)));
    let user_marks: Vec<(marks_ui::Mark, String, Option<StyleColor>)> = marked
        .map(|(mark, name)| {
            let colour = marks_ui::mark_colour(&library.marks, mark).and_then(|at| marks_ui::swatch(&colours, at)).map(|(_, colour)| colour);
            (mark, name.clone(), colour)
        })
        .collect();
    let index = library.marks.index();
    let spots = MarkSpots::default();
    let cut = CutNames::after(std::mem::take(&mut library.cut_names));
    let card = Card {
        snapshot: &snapshot,
        view: &view,
        loader: &loader,
        words,
        format,
        shape,
        marks: &marks,
        in_tag,
        activation: &activation,
        user_marks: &user_marks,
        index,
        sources: &library.sources,
        compared: &compared,
        spots: &spots,
        cut: &cut,
    };
    let mut out =
        grid.show_items(ui, &families, &mut |key, _| match families.index_of(key).and_then(|at| Some((families.family(at)?, families.fit(at)))) {
            Some((family, fit)) => card.tile(family, fit),
            None => Tile::new(Label::Empty),
        });
    library.cut_names = cut.finish(ui.ctx());
    if out.response.response.contains_pointer() {
        library.pointer_over_families = Some(ui.ctx().cumulative_frame_nr());
    }
    cards::follow_mark_press(ui.ctx(), library, spots, &mut out.response, unpicked);
    let counts = (families.len(), library.selection.items.len());
    if library.shown != counts {
        // The preview toolbar read the old counts before this pass changed them.
        library.shown = counts;
        ui.ctx().request_repaint();
    }
    if factor != before {
        library.view.size = (factor as f32 * SAMPLE_SIZE).clamp(*SIZES.start() as f32, *SIZES.end() as f32);
    }
    // The grid activates on a double click's second press, before egui counts the double click on
    // its release, so the click count comes from the grid: 0 for Enter.
    let double_click = out.response.activation_clicks >= 2;
    // A click that would open the closed details pane holds it back for the double-click time:
    // the pane takes room from the families, and would move them from under the second click.
    let clicked = out.response.events.iter().any(|event| matches!(event, CollectionEvent::Selection { by: LeadSource::Pointer, .. }));
    if pane_closed
        && clicked
        && let Some(key) = library.details_family()
    {
        library.hold_details(ui.ctx(), key);
    }
    super::compare::follow_families(ui.ctx(), library, &out.response.events);
    for event in &out.response.events {
        // A double click toggles the family's activation, and leaves the comparison as it was
        // before; Enter takes the keys to its details, or to the comparison while comparing.
        if let CollectionEvent::Activate(key) = event {
            if double_click {
                library.undo_click(key);
                library.details.held = None;
                library.change_activation(&Target::Families(vec![key.clone()]), Change::Toggle);
            } else if comparing {
                focus::request(ui.ctx(), FocusTarget::Id(super::compare::members_id()));
            } else {
                // Not through Show Details, which would hide a pane that shows.
                library.open_details();
            }
        }
        // A tile's one action, the star, acts on the selection when the tile is in it, as the family
        // menu does. The tile grid stacks actions down from the corner over the sample, so
        // activation stays with the caption's mark (`cards::follow_mark_press`), a double click,
        // the details pane, the menu and the keys.
        if let CollectionEvent::Item(key, TilePartEvent::Action(_)) = event {
            let keys = if library.selection.contains(key) { library.selection.items.clone() } else { vec![key.clone()] };
            let faces = faces_of(&snapshot, &keys);
            let edit = marks_ui::favourite_edit(&library.marks, faces);
            library.ask(Action::Marks(Request::Edit(edit)));
        }
    }
    marks_ui::family_menu(ui, library, &snapshot, out.response.menu.as_ref(), &out.response.response, words);
}

/// Says how many families show when the filters change. A run that only measures the families says
/// nothing, and leaves the change for the run after it.
fn announce_count(ui: &Ui, library: &mut Library, words: &LibraryWords, shown: usize) {
    if measure::active(ui.ctx()) {
        return;
    }
    let filters = super::filters::of(&library.view);
    if library.announced.as_ref() == Some(&filters) {
        return;
    }
    if library.announced.is_some() {
        let n = shown as u64;
        announce(ui.ctx(), words.shown_now.text(n, &Env::of(ui).format().integer(n)).to_string(), Politeness::Polite);
    }
    library.announced = Some(filters);
}

/// The line over the families while the sample text leaves fonts out: how many can't show it,
/// and a link that shows them, dimmed, or hides them again.
fn unfit_line(ui: &mut Ui, library: &mut Library, words: &LibraryWords, unfit: u32) {
    if unfit == 0 {
        return;
    }
    let count = u64::from(unfit);
    let text = words.unfit_families.text(count, &Env::of(ui).format().integer(count));
    let link = if library.show_unfit { &words.hide_unfit } else { &words.show_unfit };
    Row::new().label(text.clone()).gap(Gap::Item).show(ui, |ui, _| {
        craft::ui::display::Text::new(text.clone()).show(ui);
        if Link::new(link.clone()).show(ui).clicked() {
            library.show_unfit = !library.show_unfit;
        }
    });
}

/// Whether `view` lists only families with a face in the library's folders, so it stays empty
/// until there is a folder.
fn library_only(view: &View) -> bool {
    matches!(view, View::Folders | View::Folder(_) | View::Active | View::Inactive | View::NeedsAttention)
}

/// Why the view lists no families, from the first reason that holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Empty {
    /// The folder shown can't be reached.
    Offline,
    /// The families kept can't show the sample text, and are hidden.
    Unfit,
    /// The search finds nothing.
    Search(String),
    /// The filters keep nothing.
    Filters,
    /// The view itself holds nothing.
    View(View),
}

impl Empty {
    /// Why `library`'s view `shown` lists nothing, while `unfit` families are hidden for the
    /// sample text.
    pub(super) fn of(library: &Library, shown: &View, unfit: u32) -> Self {
        let offline = |path: &PathBuf| library.status().unavailable.iter().any(|root| path.starts_with(root));
        let search = library.search.trim();
        match shown {
            View::Folder(path) if offline(path) => Empty::Offline,
            _ if unfit > 0 && !library.show_unfit => Empty::Unfit,
            _ if !search.is_empty() => Empty::Search(search.to_owned()),
            _ if library.view.filtered() => Empty::Filters,
            _ => Empty::View(shown.clone()),
        }
    }

    /// The message's title and text, and the command that changes what shows.
    pub(super) fn message(&self, words: &LibraryWords) -> (Option<Label>, Label, Option<LibraryCommand>) {
        let two = |title: &Label, text: &Label| (Some(title.clone()), text.clone());
        let ((title, text), action) = match self {
            Empty::Offline => (two(&words.empty_offline_title, &words.empty_offline_text), None),
            Empty::Unfit => (two(&words.empty_unfit_title, &words.empty_unfit_text), Some(LibraryCommand::ShowUnfit)),
            Empty::Search(search) => {
                let title = Label::from(words.empty_search_for.fill(&[("search", search)]).to_string());
                ((Some(title), words.empty_search_hint.clone()), Some(LibraryCommand::ClearSearch))
            }
            Empty::Filters => (two(&words.empty_filters_title, &words.empty_filters_text), Some(LibraryCommand::ClearFilters)),
            Empty::View(View::Collection(_)) => (two(&words.empty_collection_title, &words.empty_mark_text), None),
            Empty::View(View::Tag(_)) => (two(&words.empty_tag_title, &words.empty_mark_text), None),
            Empty::View(View::SmartFilter(_)) => (two(&words.empty_rules_title, &words.empty_rules_text), Some(LibraryCommand::EditRules)),
            Empty::View(View::Favourites) => (two(&words.empty_favourites_title, &words.empty_favourites_text), None),
            Empty::View(View::Active) => (two(&words.empty_active_title, &words.empty_active_text), None),
            Empty::View(View::Installed(_)) => (two(&words.empty_installed_title, &words.empty_installed_text), None),
            Empty::View(_) => ((None, words.no_families.clone()), None),
        };
        (title, text, action)
    }
}

/// The message in place of the families when the view `shown` lists none: why, and the one
/// action that changes it.
fn empty(ui: &mut Ui, library: &Library, shown: &View, unfit: u32, words: &LibraryWords) {
    let why = Empty::of(library, shown, unfit);
    let (title, mut text, action) = why.message(words);
    // Fonts the view hides are the likelier reason than the search's spelling or the filters.
    if library.hidden > 0 && !matches!(why, Empty::Offline | Empty::Unfit) {
        let n = library.hidden as u64;
        text = Label::from(words.empty_hidden.text(n, &Env::of(ui).format().integer(n)).to_string());
    }
    let mut notice = Notice::new(Tone::Neutral, text).layout(NoticeLayout::Centred);
    if let Some(title) = title {
        notice = notice.title(title);
    }
    if let Some(command) = action {
        notice = notice.action(NoticeAction::command(command));
    }
    centred(ui, notice);
}

/// Shows a centred notice in the middle of the room left in the pane. A centred notice stands at
/// the top of its room and takes its natural height, so the height it had last pass sets the
/// offset.
fn centred(ui: &mut Ui, notice: Notice<'_>) {
    let room = ui.available_rect_before_wrap();
    let key = ui.scope_id().with("centred notice");
    let known: f32 = ui.data(|data| data.get_temp(key)).unwrap_or(0.0);
    let top = room.top() + ((room.height() - known) / 2.0).max(0.0);
    let at = craft::egui::Rect::from_min_max(craft::egui::pos2(room.left(), top), room.max);
    let height = ui.scope_builder(craft::egui::UiBuilder::new().max_rect(at), |ui| notice.show(ui).response.rect.height()).inner;
    if (height - known).abs() > 0.5 {
        ui.data_mut(|data| data.insert_temp(key, height));
        ui.ctx().request_repaint();
    }
}

/// A place the search found: its name, what its tooltip calls it, the families it holds, what it
/// is, and its view.
struct Found {
    name: String,
    /// The name, or a folder inside a library folder's path from there.
    full_name: String,
    count: u32,
    kind: usize,
    view: View,
}

/// The collections, tags, smart filters and folders whose names hold the search, over the
/// families: a muted heading for each kind, then a button for each place with its family count,
/// which opens the place and clears the search. Off when the search options turn it off.
fn sidebar_matches(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    if library.search.trim().is_empty() || !library.view.search_places {
        return;
    }
    let items = library.query.sidebar_matches(&library.marks, &library.search).to_vec();
    // The folders inside the library folders, by their own names, as the sidebar's tree shows them.
    let inner: Vec<Found> = {
        let matches = library.query.name_matcher(&library.search);
        // The tree lists each library folder before the folders inside it.
        let mut root = Path::new("");
        library
            .folder_tree()
            .iter()
            .filter_map(|node| {
                if node.depth == 0 {
                    root = &node.path;
                    return None;
                }
                let name = super::sidebar::folder_name(&node.path);
                matches(&name).then(|| Found {
                    name,
                    full_name: node.path.strip_prefix(root).unwrap_or(&node.path).display().to_string(),
                    count: node.families,
                    kind: 3,
                    view: View::Folder(node.path.clone()),
                })
            })
            .collect()
    };
    if items.is_empty() && inner.is_empty() {
        return;
    }
    let counts = library.query.counts(&library.snapshot, &library.marks);
    let data = library.marks.data();
    let roots: Vec<PathBuf> = data.folders.iter().map(|f| f.path.clone()).collect();
    let labels = library.sources.folder_labels(&roots, words);
    let mark = |id: &MarkId| counts.marks.get(id).copied().unwrap_or(0);
    // The kinds in sidebar order, each with its heading and the word its tooltip names a place with.
    let kinds = [
        (&words.collections, &words.match_collection),
        (&words.tags, &words.match_tag),
        (&words.smart_filters, &words.match_smart_filter),
        (&words.folders, &words.match_folder),
    ];
    let mut found: Vec<Found> = items
        .iter()
        .filter_map(|item| match item {
            SidebarItem::Collection(id) => data.collections.iter().find(|c| c.id == *id).map(|c| Found {
                name: c.name.clone(),
                full_name: c.name.clone(),
                count: mark(id),
                kind: 0,
                view: View::Collection(*id),
            }),
            SidebarItem::Tag(id) => data.tags.iter().find(|t| t.id == *id).map(|t| Found {
                name: t.name.clone(),
                full_name: t.name.clone(),
                count: mark(id),
                kind: 1,
                view: View::Tag(*id),
            }),
            SidebarItem::SmartFilter(id) => data.smart_filters.iter().find(|f| f.id == *id).map(|f| Found {
                name: f.name.clone(),
                full_name: f.name.clone(),
                count: mark(id),
                kind: 2,
                view: View::SmartFilter(*id),
            }),
            SidebarItem::Folder(id) => data.folders.iter().zip(&labels).find(|(f, _)| f.id == *id).map(|(f, label)| Found {
                name: label.clone(),
                full_name: label.clone(),
                count: counts.folders.get(&f.path).copied().unwrap_or(0),
                kind: 3,
                view: View::Folder(f.path.clone()),
            }),
        })
        .collect();
    // A library folder inside another one stands in the tree under both, and so do the folders in it.
    let mut listed: HashSet<View> = found.iter().map(|place| place.view.clone()).collect();
    found.extend(inner.into_iter().filter(|place| listed.insert(place.view.clone())));
    let env = Env::of(ui);
    let format = env.format();
    let mut picked = None;
    Row::new().label(words.sidebar_matches.clone()).gap(Gap::Section).wrap(true).show(ui, |ui, _| {
        for (kind, (heading, tip)) in kinds.iter().enumerate() {
            let places: Vec<&Found> = found.iter().filter(|place| place.kind == kind).take(MOST_MATCHES).collect();
            if places.is_empty() {
                continue;
            }
            Row::new().label((*heading).clone()).gap(Gap::Item).align(RowAlign::Center).show(ui, |ui, _| {
                Text::new((*heading).clone()).role(TypeRole::SectionCaption).shade(Shade::Muted).show(ui);
                for place in &places {
                    let label = words.match_place.fill(&[("name", place.name.as_str()), ("count", format.integer(u64::from(place.count)).as_str())]);
                    let button = Button::new(label)
                        .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                        .tooltip(tip.fill(&[("name", place.full_name.as_str())]));
                    if button.show(ui).clicked() {
                        picked = Some(place.view.clone());
                    }
                }
            });
        }
    });
    if let Some(view) = picked {
        library.place = Place::Library(view);
        library.search.clear();
    }
}

/// Every face of the families `keys`, in order.
pub(super) fn faces_of(snapshot: &Snapshot, keys: &[FamilyKey]) -> Vec<FaceId> {
    keys.iter().filter_map(|key| snapshot.family(key)).flat_map(|family| snapshot.faces_of(family).iter().map(|face| face.id)).collect()
}

/// The name of the automatic tag `bit`.
pub(super) fn tag_word(bit: u32, words: &LibraryWords) -> Option<&Label> {
    tag_table(words).into_iter().find(|(have, _)| *have == bit).map(|(_, word)| word)
}

fn tag_table(words: &LibraryWords) -> [(u32, &Label); 19] {
    [
        (TAG_SERIF, &words.tag_serif),
        (TAG_SLAB, &words.tag_slab),
        (TAG_SANS, &words.tag_sans),
        (TAG_SCRIPT, &words.tag_script),
        (TAG_MONO, &words.tag_mono),
        (TAG_HANDWRITTEN, &words.tag_handwritten),
        (TAG_BLACKLETTER, &words.tag_blackletter),
        (TAG_DECORATIVE, &words.tag_decorative),
        (TAG_VARIABLE, &words.tag_variable),
        (TAG_ITALIC, &words.tag_italic),
        (TAG_LIGHT, &words.tag_light),
        (TAG_HEAVY, &words.tag_heavy),
        (TAG_CONDENSED, &words.tag_condensed),
        (TAG_WIDE, &words.tag_wide),
        (TAG_HIGH_CONTRAST, &words.tag_high_contrast),
        (TAG_MONOLINE, &words.tag_monoline),
        (TAG_BIG_X_HEIGHT, &words.tag_big_x_height),
        (TAG_SMALL_X_HEIGHT, &words.tag_small_x_height),
        (TAG_COLOUR, &words.tag_colour),
    ]
}

/// The names of the automatic tags in `tags`, the classes first.
pub(super) fn tag_words(tags: u32, words: &LibraryWords) -> impl Iterator<Item = &Label> {
    tag_table(words).into_iter().filter(move |(bit, _)| tags & bit != 0).map(|(_, word)| word)
}
