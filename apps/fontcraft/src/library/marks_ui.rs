//! Collections, tags and favourites in the window: the changes a drop or a menu asks for, the
//! sidebar's and the family menu's items, and the marks the family tiles show.
//!
//! What a drop or a menu choice does to the user data is plain data (`Edit`) made by pure
//! functions, so it is tested against an in-memory store without a window.

use std::collections::HashSet;
use std::sync::Arc;

use craft::behavior::{IconId, NavShape};
use craft::color_ui::ui::ColorPickerDialog;
use craft::egui::{Context, Id, Response, Ui};
use craft::i18n::Format;
use craft::settings::SharedSettings;
use craft::theme::Srgba;
use craft::ui::choice::{RadioGroup, Swatch};
use craft::ui::contract::{
    Bind, ContextMenuRequest, DropAt, DropKind, DropPayload, DropPlace, Props as _, Show as _, ShowContainer as _, TooltipSpec, request_rename,
};
use craft::ui::dialog::{DialogHost, PromptAnswer, PromptChoice, StandardPrompt};
use craft::ui::display::Divider;
use craft::ui::layout_components::Row as Line;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::commands::FireSource;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::requests::ColorRequest;
use craft::ui::style::{StyleColor, StyleCx};
use craft_font_library::{FaceId, FamilyKey, MarkId, MarksError, MarksStore, Snapshot, View};

use super::activation::Target;
use super::commands::LibraryCommand;
use super::sidebar::{Head, Row};
use super::view::Families;
use super::{Action, DraggedFaces, Library, Place, Problem};
use crate::prefs::Prefs;
use crate::words::LibraryWords;

pub use craft_font_library::marks::PALETTE;

/// The id of the sidebar's list, for rename requests.
pub(super) fn sidebar_list() -> Id {
    Id::unique("library-sidebar-list")
}

/// What the user data can mark faces with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Favourite,
    Collection(MarkId),
    Tag(MarkId),
}

impl Mark {
    /// The mark a library view stands for; `None` for views that mark nothing.
    pub fn of_view(view: &View) -> Option<Mark> {
        match view {
            View::Favourites => Some(Mark::Favourite),
            View::Collection(id) => Some(Mark::Collection(*id)),
            View::Tag(id) => Some(Mark::Tag(*id)),
            _ => None,
        }
    }

    fn view(self) -> View {
        match self {
            Mark::Favourite => View::Favourites,
            Mark::Collection(id) => View::Collection(id),
            Mark::Tag(id) => View::Tag(id),
        }
    }
}

/// A change to the faces a mark holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Add(Mark, Vec<FaceId>),
    Remove(Mark, Vec<FaceId>),
}

/// A change the sidebar or the family menu asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Add faces to a mark or take them off.
    Edit(Edit),
    /// Make a collection or a tag with the default name, put `faces` in it and start renaming it.
    Create { collection: bool, faces: Vec<FaceId> },
    /// Give a collection or a tag a new name.
    Rename(Mark, String),
    /// Give a collection or a tag a colour of the palette.
    Recolour(Mark, u8),
    /// Open the colour picker on swatch `.1` for the collection or tag `.0`: the colour picked replaces the swatch,
    /// recolouring every collection and tag that has it.
    ChangeSwatch(Mark, u8),
    /// Open the colour picker for a new swatch: the colour picked is added to the swatches and given to the mark.
    NewSwatch(Mark),
    /// Ask whether to delete a collection or a tag, then delete it.
    AskDelete(Mark),
}

/// What the marks UI keeps between frames.
#[derive(Default)]
pub struct State {
    /// The row whose name the sidebar starts editing.
    rename: Option<Row>,
    /// The collection or tag just made, while its name is being typed: Escape takes it back.
    fresh: Option<Mark>,
    /// What the open colour picker's colour is for, with the picker's request key.
    pub(super) picking: Option<(String, SwatchPick)>,
}

/// What a colour picked in the colour picker does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwatchPick {
    /// It replaces the swatch at this place.
    Change(u8),
    /// It is added to the swatches and given to this collection or tag.
    New(Mark),
}

/// The edit a drop of `dragged` onto the sidebar row of `target` makes; `None` for a row that is
/// no mark.
pub fn drop_edit(target: &View, dragged: &DraggedFaces) -> Option<Edit> {
    Mark::of_view(target).map(|mark| Edit::Add(mark, dragged.0.clone()))
}

/// The edit the Favourite item of the family menu makes: all of `faces` are marked, or, when
/// every one already is, all are unmarked.
pub fn favourite_edit(store: &MarksStore, faces: Vec<FaceId>) -> Edit {
    let have: HashSet<FaceId> = store.data().favourites.iter().copied().collect();
    if !faces.is_empty() && faces.iter().all(|face| have.contains(face)) {
        Edit::Remove(Mark::Favourite, faces)
    } else {
        Edit::Add(Mark::Favourite, faces)
    }
}

/// Carries out `edit` on `store`. Marking favourites flips only the faces whose state differs.
pub fn apply(store: &mut MarksStore, edit: &Edit) -> Result<(), MarksError> {
    match edit {
        Edit::Add(Mark::Collection(id), faces) => store.add_to_collection(*id, faces),
        Edit::Remove(Mark::Collection(id), faces) => store.remove_from_collection(*id, faces),
        Edit::Add(Mark::Tag(id), faces) => store.add_to_tag(*id, faces),
        Edit::Remove(Mark::Tag(id), faces) => store.remove_from_tag(*id, faces),
        Edit::Add(Mark::Favourite, faces) => set_favourites(store, faces, true),
        Edit::Remove(Mark::Favourite, faces) => set_favourites(store, faces, false),
    }
}

fn set_favourites(store: &mut MarksStore, faces: &[FaceId], on: bool) -> Result<(), MarksError> {
    let mut state: HashSet<FaceId> = store.data().favourites.iter().copied().collect();
    for face in faces {
        if state.contains(face) != on {
            store.toggle_favourite(*face)?;
            if on {
                state.insert(*face);
            } else {
                state.remove(face);
            }
        }
    }
    Ok(())
}

/// Carries out `request`; `dialogs` takes the delete question.
pub(super) fn run(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format, request: Request) {
    match request {
        Request::Edit(edit) => {
            let result = apply(&mut library.marks, &edit);
            changed(library, result);
        }
        Request::Create { collection, faces } => {
            let result = if collection {
                let colour = next_colour(&library.settings, library.marks.data().collections.len());
                library.marks.create_collection(words.new_collection_name.as_str(), colour).map(Mark::Collection)
            } else {
                let colour = next_colour(&library.settings, library.marks.data().tags.len());
                library.marks.create_tag(words.new_tag_name.as_str(), colour).map(Mark::Tag)
            };
            if let Some(mark) = changed(library, result) {
                let added = apply(&mut library.marks, &Edit::Add(mark, faces));
                changed(library, added);
                library.sidebar.reveal(if collection { Head::Collections } else { Head::Tags });
                library.marks_ui.rename = Some(Row::View(mark.view()));
                library.marks_ui.fresh = Some(mark);
            }
        }
        Request::Rename(mark, name) => {
            // An empty name keeps the old one.
            let result = match mark {
                Mark::Collection(id) => library.marks.rename_collection(id, &name),
                Mark::Tag(id) => library.marks.rename_tag(id, &name),
                Mark::Favourite => Ok(()),
            };
            if !matches!(result, Err(MarksError::EmptyName)) {
                changed(library, result);
            }
        }
        Request::Recolour(mark, colour) => {
            let result = match mark {
                Mark::Collection(id) => library.marks.recolour_collection(id, colour),
                Mark::Tag(id) => library.marks.recolour_tag(id, colour),
                Mark::Favourite => Ok(()),
            };
            changed(library, result);
        }
        Request::AskDelete(mark) => ask_delete(library, dialogs, words, cancel, format, mark),
        Request::ChangeSwatch(_, at) => {
            let swatches = library.settings.lock().get().mark_colours.swatches.clone();
            let colour = swatches.get(usize::from(at)).and_then(|hex| Srgba::from_hex(hex));
            let title = words.change_colour.fill(&[("n", &format.integer(u64::from(at) + 1))]);
            open_picker(library, dialogs, ColorRequest::new(SWATCH_PICK, colour).title(title), SwatchPick::Change(at));
        }
        Request::NewSwatch(mark) => {
            let colour = mark_colour(&library.marks, mark)
                .and_then(|at| library.settings.lock().get().mark_colours.swatches.get(usize::from(at)).cloned())
                .and_then(|hex| Srgba::from_hex(&hex));
            open_picker(library, dialogs, ColorRequest::new(SWATCH_PICK, colour).title(words.new_colour.clone()), SwatchPick::New(mark));
        }
    }
}

/// The key of the colour picker's request for a swatch.
const SWATCH_PICK: &str = "fontcraft.mark-swatch";

/// Opens craft's colour picker on `request`; its colour does `pick`. A picker already open stays, and keeps its own.
fn open_picker(library: &mut Library, dialogs: &mut DialogHost, request: ColorRequest, pick: SwatchPick) {
    let key = request.key.clone();
    if dialogs.open_unless_open(ColorPickerDialog::from_request(request)).is_ok() {
        library.marks_ui.picking = Some((key, pick));
    }
}

/// Carries out the colour the picker was confirmed with: the swatch changes, or a new one is added and given to the
/// collection or tag. A cancelled picker changes nothing. Call each pass.
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost) {
    while let Some((result, key)) = dialogs.take_keyed::<ColorPickerDialog>() {
        let confirmed = result.ok();
        let key = confirmed.as_ref().map(|picked| picked.key.clone()).or(key);
        let Some((_, pick)) = library.marks_ui.picking.take_if(|(waiting, _)| Some(&*waiting) == key.as_ref()) else { continue };
        let Some(colour) = confirmed.map(|picked| picked.picked.color) else { continue };
        if let Some(request) = take_swatch(&library.settings, pick, colour) {
            library.ask(Action::Marks(request));
        }
    }
}

/// Puts `colour` in the swatches as `pick` says. Returns the request that gives a new swatch to its collection or tag.
pub(super) fn take_swatch(settings: &SharedSettings<Prefs>, pick: SwatchPick, colour: Srgba) -> Option<Request> {
    let hex = colour.to_hex();
    let mut added = None;
    settings.lock().update(|prefs| {
        let swatches = &mut prefs.mark_colours.swatches;
        match pick {
            SwatchPick::Change(at) => {
                if let Some(swatch) = swatches.get_mut(usize::from(at)) {
                    *swatch = hex.clone();
                }
            }
            SwatchPick::New(mark) => {
                // Full, the colour is given to the last swatch in place of a new one.
                if swatches.len() < MOST_SWATCHES {
                    swatches.push(hex.clone());
                } else if let Some(last) = swatches.last_mut() {
                    *last = hex.clone();
                }
                added = u8::try_from(swatches.len().saturating_sub(1)).ok().map(|at| Request::Recolour(mark, at));
            }
        }
    });
    added
}

/// The value of `result`, or a notice of why the change failed.
fn changed<T>(library: &mut Library, result: Result<T, MarksError>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(e) => {
            library.problem = Some(Problem::Change(super::describe(&e)));
            None
        }
    }
}

/// The tag of the Delete prompt: the collection or tag it asks about.
struct DeleteMark(Mark);

fn ask_delete(library: &Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format, mark: Mark) {
    let data = library.marks.data();
    let (name, held, question) = match mark {
        Mark::Collection(id) => match data.collections.iter().find(|c| c.id == id) {
            Some(c) => (c.name.clone(), c.members.len(), &words.delete_collection_question),
            None => return,
        },
        Mark::Tag(id) => match data.tags.iter().find(|t| t.id == id) {
            Some(t) => (t.name.clone(), t.members.len(), &words.delete_tag_question),
            None => return,
        },
        Mark::Favourite => return,
    };
    let count = held as u64;
    let formatted = format.integer(count);
    dialogs.open(
        StandardPrompt::custom(question.fill(&[("name", &name)]))
            .paragraph(words.delete_holds.text(count, &formatted))
            .button(PromptChoice::Proceed, words.delete.clone())
            .button(PromptChoice::Cancel, cancel.clone())
            .tag(DeleteMark(mark)),
    );
}

/// Deletes the collection or tag the Delete prompt asked about, when `answer` is its answer.
pub(super) fn confirmed(library: &mut Library, answer: &mut PromptAnswer) {
    let Some(DeleteMark(mark)) = answer.take_tag::<DeleteMark>() else { return };
    delete(library, mark);
}

/// Deletes `mark`, and leaves its view for All Fonts when it was shown.
fn delete(library: &mut Library, mark: Mark) {
    let result = match mark {
        Mark::Collection(id) => library.marks.delete_collection(id),
        Mark::Tag(id) => library.marks.delete_tag(id),
        Mark::Favourite => Ok(()),
    };
    if changed(library, result).is_some() && library.place == Place::Library(mark.view()) {
        library.place = Place::Library(View::All);
    }
}

/// The name typed for a new collection or tag was committed: it stays.
pub(super) fn named(library: &mut Library) {
    library.marks_ui.fresh = None;
}

/// The name of a new collection or tag was given up: Escape takes the new mark back, and losing
/// focus keeps it under its first name.
pub(super) fn rename_cancelled(library: &mut Library, escape: bool) {
    let Some(mark) = library.marks_ui.fresh.take() else { return };
    if escape {
        delete(library, mark);
    }
}

/// The rows of the sidebar that take dropped faces. `writable` is false while the data is
/// read-only, and then they take nothing.
pub(super) fn drop_kind(writable: bool) -> DropKind<'static, Row> {
    DropKind::new::<DraggedFaces>(DropPlace::Onto, move |_, at| writable && at.key().is_some_and(|row| mark_of(row).is_some()))
}

/// What a drop on the sidebar asks for.
pub(super) fn dropped(at: &DropAt<Row>, payload: &DropPayload) -> Option<Action> {
    let Some(Row::View(view)) = at.key() else { return None };
    let edit = drop_edit(view, payload.get::<DraggedFaces>()?)?;
    Some(Action::Marks(Request::Edit(edit)))
}

/// The mark a sidebar row stands for.
pub(super) fn mark_of(row: &Row) -> Option<Mark> {
    match row {
        Row::View(view) => Mark::of_view(view),
        _ => None,
    }
}

/// Starts the rename of the row a new collection or tag took, once the sidebar has it.
pub(super) fn start_rename(ctx: &Context, library: &mut Library) {
    if let Some(row) = library.marks_ui.rename.take() {
        request_rename(ctx, sidebar_list(), &row);
    }
}

/// Starts the rename of `row` once the sidebar has it.
pub(super) fn ask_rename(library: &mut Library, row: Row) {
    library.marks_ui.rename = Some(row);
}

/// The place in `colours` and the swatch of palette colour `colour`; a colour past the palette's end wraps around.
pub(super) fn swatch(colours: &[(Srgba, StyleColor)], colour: u8) -> Option<(usize, StyleColor)> {
    let at = usize::from(colour) % colours.len().max(1);
    colours.get(at).map(|&(_, swatch)| (at, swatch))
}

/// The most swatches the palette holds: a collection's or tag's colour is a place among them, kept in a byte.
pub(super) const MOST_SWATCHES: usize = 256;

/// The colours of the palette: the user's swatches, for chips, the sidebar's dots and menu swatches. The swatches
/// are the app's own and stay the same whatever the theme: the first time they show they take the theme's colours
/// once, and keep them from then on.
pub(super) fn palette(settings: &SharedSettings<Prefs>, ctx: &Context) -> Vec<(Srgba, StyleColor)> {
    let mut swatches: Vec<Srgba> = settings.lock().get().mark_colours.swatches.iter().filter_map(|hex| Srgba::from_hex(hex)).collect();
    if swatches.is_empty() {
        swatches = StyleCx::with_root(ctx, |cx| cx.tokens.color.data.series.iter().map(|&colour| Srgba::from(colour)).collect());
        let kept: Vec<String> = swatches.iter().map(|colour| colour.to_hex()).collect();
        settings.lock().update(|prefs| prefs.mark_colours.swatches = kept);
    }
    StyleCx::with_root(ctx, |cx| swatches.into_iter().map(|colour| (colour, cx.color(colour.to_rgba()))).collect())
}

/// The colour a new collection or tag takes, the `made`th of its kind: the swatches in turn.
pub(super) fn next_colour(settings: &SharedSettings<Prefs>, made: usize) -> u8 {
    let swatches = settings.lock().get().mark_colours.swatches.len();
    let count = if swatches == 0 { usize::from(PALETTE) } else { swatches.min(MOST_SWATCHES) };
    u8::try_from(made % count.max(1)).unwrap_or(0)
}

/// The palette colour of the collection or tag `mark`. None for a mark that is gone.
pub(super) fn mark_colour(marks: &MarksStore, mark: Mark) -> Option<u8> {
    let data = marks.data();
    match mark {
        Mark::Collection(id) => data.collections.iter().find(|c| c.id == id).map(|c| c.colour),
        Mark::Tag(id) => data.tags.iter().find(|t| t.id == id).map(|t| t.colour),
        Mark::Favourite => None,
    }
}

/// A menu item that does nothing, with the reason as its tooltip, while the data is read-only.
fn item<'a>(label: impl Into<Label>, off: bool, words: &LibraryWords) -> MenuItem<'a> {
    let item = MenuItem::new(label);
    if off {
        let tip = words.marks_read_only.clone();
        item.enabled(false).tooltip(TooltipSpec::new(tip.clone()).disabled_text(tip))
    } else {
        item
    }
}

/// The collection menu's colours: one row of swatches, each read by `name_of` its place, in a radio
/// group whose chosen swatch is the collection's colour `current`, taken round the palette as the
/// sidebar's dot takes it. Left and Right move along the row and Up and Down stay on it, as on a
/// menu's row of icons. The swatches are off, with the reason, while the data is read-only (`off`).
/// The colour picked this pass, when it isn't `current`.
fn colour_row(ui: &mut Ui, words: &LibraryWords, colours: &[Srgba], current: u8, off: bool, name_of: impl Fn(usize) -> String) -> Option<u8> {
    let current = u8::try_from(usize::from(current) % colours.len().max(1)).unwrap_or(0);
    let group = RadioGroup::new(words.colour.clone(), Bind::given(current)).nav(NavShape::bounded_grid(colours.len())).enabled(!off);
    let shown = group.show(ui, |ui, _| {
        Line::new().show(ui, |ui, _| {
            for (at, colour) in colours.iter().enumerate() {
                let Ok(member) = u8::try_from(at) else { break };
                let swatch = Swatch::new(name_of(at), *colour).member(member).well().id_salt(at);
                let swatch = if off {
                    let tip = words.marks_read_only.clone();
                    swatch.tooltip(TooltipSpec::new(tip.clone()).disabled_text(tip))
                } else {
                    swatch
                };
                swatch.show(ui);
            }
        });
    });
    shown.output.value().copied().filter(|picked| *picked != current)
}

/// The context menu of the sidebar row `request` names, when it is a section of marks or a mark.
pub(super) fn sidebar_menu(ui: &mut Ui, library: &mut Library, words: &LibraryWords, request: Option<&ContextMenuRequest<Row>>, response: &Response) {
    let Some(request) = request else { return };
    let off = library.marks.read_only().is_some();
    let mut asks: Vec<Request> = Vec::new();
    match &request.key {
        Row::Head(head @ (Head::Collections | Head::Tags)) => {
            let command = if *head == Head::Collections { LibraryCommand::NewCollection } else { LibraryCommand::NewTag };
            Menu::context(words.mark_menu.clone(), response).show(ui, |ui, _| {
                MenuItem::command(command).show(ui);
            });
        }
        row @ Row::View(View::Collection(_) | View::Tag(_)) => {
            let Some(mark) = mark_of(row) else { return };
            let current = mark_colour(&library.marks, mark);
            let colours = palette(&library.settings, ui.ctx());
            let env = Env::of(ui);
            let format = env.format();
            let colours: Vec<Srgba> = colours.into_iter().map(|(colour, _)| colour).collect();
            Menu::context(words.mark_menu.clone(), response).show(ui, |ui, menu| {
                super::sidebar::activation_items(ui, library, words, Target::View(mark.view()));
                Divider::horizontal().show(ui);
                if item(words.rename.clone(), off, words).show(ui).ran {
                    request_rename(ui.ctx(), sidebar_list(), row);
                }
                // Collections and tags both take a colour.
                let mut picked = None;
                let mut swatch = None;
                Menu::submenu_row(ui, words.colour.clone(), |ui, _| {
                    let name_of = |at: usize| words.colour_n.fill(&[("n", &format.integer(at as u64 + 1))]);
                    let current = current.unwrap_or(0);
                    picked = colour_row(ui, words, &colours, current, off, name_of);
                    // The swatch the mark has, edited in the colour picker: every mark that has it changes.
                    let at = u8::try_from(usize::from(current) % colours.len().max(1)).unwrap_or(0);
                    let change = words.change_colour.fill(&[("n", &format.integer(u64::from(at) + 1))]);
                    if item(change, off, words).show(ui).ran {
                        swatch = Some(Request::ChangeSwatch(mark, at));
                    }
                    if item(words.new_colour.clone(), off, words).show(ui).ran {
                        swatch = Some(Request::NewSwatch(mark));
                    }
                });
                if let Some(at) = picked {
                    asks.push(Request::Recolour(mark, at));
                    menu.request_close();
                }
                if let Some(request) = swatch {
                    asks.push(request);
                    menu.request_close();
                }
                if let Mark::Collection(id) = mark {
                    export_items(ui, library, words, id);
                }
                Divider::horizontal().show(ui);
                if item(words.delete_mark.clone(), off, words).show(ui).ran {
                    asks.push(Request::AskDelete(mark));
                }
            });
        }
        _ => {}
    }
    for ask in asks {
        library.ask(Action::Marks(ask));
    }
}

/// The collection menu's Copy CSS and export rows for the collection `id`.
fn export_items(ui: &mut Ui, library: &mut Library, words: &LibraryWords, id: MarkId) {
    Divider::horizontal().show(ui);
    let target = Target::View(View::Collection(id));
    if MenuItem::new(words.copy_css.clone()).icon(IconSpec::from(IconId::new("copy"))).show(ui).ran {
        library.menu_target = Some(target.clone());
        library.run(ui.ctx(), LibraryCommand::CopyCss, FireSource::Menu);
    }
    let busy = library.exports.busy();
    for (label, command) in [(&words.export_to_folder, LibraryCommand::ExportCollection), (&words.export_web_kit, LibraryCommand::ExportWebKit)] {
        if MenuItem::new(label.clone()).icon(IconSpec::from(IconId::new("folder_open"))).enabled(!busy).show(ui).ran {
            library.menu_target = Some(target.clone());
            library.run(ui.ctx(), command, FireSource::Menu);
        }
    }
}

/// The rows of an Add to Collection or Add to Tag menu: one per mark, then the row that makes a
/// new one. Each asks to put `faces` in its mark.
pub(super) fn add_rows(ui: &mut Ui, marks: &[(MarkId, String)], collection: bool, new: &Label, faces: &[FaceId], asks: &mut Vec<Request>) {
    for (id, name) in marks {
        if MenuItem::new(Label::from(name.clone())).show(ui).ran {
            let mark = if collection { Mark::Collection(*id) } else { Mark::Tag(*id) };
            asks.push(Request::Edit(Edit::Add(mark, faces.to_vec())));
        }
    }
    if !marks.is_empty() {
        Divider::horizontal().show(ui);
    }
    if MenuItem::new(new.clone()).show(ui).ran {
        asks.push(Request::Create { collection, faces: faces.to_vec() });
    }
}

/// Marks as (id, name) pairs.
pub(super) type MarkNames = Vec<(MarkId, String)>;

/// The collections and the tags, for the rows `add_rows` shows.
pub(super) fn mark_names(library: &Library) -> (MarkNames, MarkNames) {
    let data = library.marks.data();
    (data.collections.iter().map(|c| (c.id, c.name.clone())).collect(), data.tags.iter().map(|t| (t.id, t.name.clone())).collect())
}

/// The context menu of the families `request` names: the selection when the request's family is
/// in it, else that family alone. Each acts on all the faces of those families.
pub(super) fn family_menu(
    ui: &mut Ui,
    library: &mut Library,
    snapshot: &Snapshot,
    request: Option<&ContextMenuRequest<FamilyKey>>,
    response: &Response,
    words: &LibraryWords,
) {
    let Some(request) = request else { return };
    let keys = if library.selection.contains(&request.key) { library.selection.items.clone() } else { vec![request.key.clone()] };
    family_menu_over(ui, library, snapshot, Menu::context(words.family_menu.clone(), response), request.key.clone(), keys, words);
}

/// The family menu as `menu` shows it, over the families `keys`; Show Details shows `lead`.
/// Activate shows while some face of the families isn't wanted, Deactivate while some is.
pub(super) fn family_menu_over(
    ui: &mut Ui,
    library: &mut Library,
    snapshot: &Snapshot,
    menu: Menu<'_>,
    lead: FamilyKey,
    keys: Vec<FamilyKey>,
    words: &LibraryWords,
) {
    let faces = super::view::faces_of(snapshot, &keys);
    let off = library.marks.read_only().is_some();
    let (collections, tags) = mark_names(library);
    let favourite = favourite_edit(&library.marks, faces.clone());
    let viewing = match &library.place {
        Place::Library(view) => Mark::of_view(view).filter(|mark| *mark != Mark::Favourite),
        Place::Catalogue { .. } | Place::Compare => None,
    };
    let mut asks: Vec<Request> = Vec::new();
    let activity: Vec<_> = keys.iter().map(|key| library.activation.index().of(snapshot, key)).collect();
    let activate = activity.iter().any(|family| family.activatable() > 0 && !family.all_wanted());
    let deactivate = activity.iter().any(|family| family.on() + family.pending + family.troubled() > 0);
    // A family activation can't change offers both rows, off, with the reason.
    let offer = if activate || deactivate { (activate, deactivate) } else { (true, true) };
    menu.show(ui, |ui, _| {
        super::sidebar::activation_items_offering(ui, library, words, Target::Families(keys.clone()), offer);
        if MenuItem::command(LibraryCommand::ShowDetails).show(ui).ran {
            library.menu_target = Some(Target::Families(vec![lead.clone()]));
        }
        if MenuItem::command(LibraryCommand::CompareFamilies).show(ui).ran {
            library.menu_target = Some(Target::Families(keys.clone()));
        }
        Divider::horizontal().show(ui);
        let sections =
            [(&words.add_to_collection, &collections, true, &words.new_collection_dots), (&words.add_to_tag, &tags, false, &words.new_tag_dots)];
        for (label, marks, collection, new) in sections {
            if off {
                item(label.clone(), true, words).show(ui);
                continue;
            }
            Menu::submenu_row(ui, label.clone(), |ui, _| add_rows(ui, marks, collection, new, &faces, &mut asks));
        }
        if let Some(mark) = viewing {
            let label = if matches!(mark, Mark::Collection(_)) { &words.remove_from_collection } else { &words.remove_from_tag };
            if item(label.clone(), off, words).show(ui).ran {
                asks.push(Request::Edit(Edit::Remove(mark, faces.clone())));
            }
        }
        Divider::horizontal().show(ui);
        let label = if matches!(favourite, Edit::Remove(..)) { &words.remove_favourite } else { &words.add_favourite };
        if item(label.clone(), off, words).show(ui).ran {
            asks.push(Request::Edit(favourite.clone()));
        }
        Divider::horizontal().show(ui);
        if MenuItem::command(LibraryCommand::RevealFile).show(ui).ran {
            library.menu_target = Some(Target::Families(vec![lead.clone()]));
        }
        if MenuItem::new(words.copy_name.clone()).icon(IconSpec::from(IconId::new("copy"))).show(ui).ran {
            library.menu_target = Some(Target::Families(keys.clone()));
            library.run(ui.ctx(), LibraryCommand::CopyFamilyName, FireSource::Menu);
        }
        if MenuItem::new(words.copy_css.clone()).icon(IconSpec::from(IconId::new("copy"))).show(ui).ran {
            library.menu_target = Some(Target::Families(keys.clone()));
            library.run(ui.ctx(), LibraryCommand::CopyCss, FireSource::Menu);
        }
        Divider::horizontal().show(ui);
        let trash = MenuItem::command(LibraryCommand::MoveToTrash);
        let trash = if keys.iter().any(|key| snapshot.family(key).is_some_and(|family| family.in_library())) {
            trash
        } else {
            let why = words.trash_unmovable.clone();
            trash.enabled(false).tooltip(TooltipSpec::new(why.clone()).disabled_text(why))
        };
        if trash.show(ui).ran {
            library.menu_target = Some(Target::Families(keys.clone()));
        }
    });
    for ask in asks {
        library.ask(Action::Marks(ask));
    }
}

/// What `FamilyMarks` were made from: the families, the shown view and the user data's revision.
type MarksKey = ((u64, usize), View, u64);

/// The marks of the last families shown, until the families, the view or the marks change.
#[derive(Default)]
pub(super) struct MarksCache(Option<(MarksKey, Arc<FamilyMarks>)>);

/// Which families of the shown view carry marks the tiles show.
#[derive(Default)]
pub(super) struct FamilyMarks {
    favourite: HashSet<FamilyKey>,
    partial: HashSet<FamilyKey>,
}

impl FamilyMarks {
    /// The marks of `families` in `view`, made again only when the families, the view or the
    /// user data changed since `cache` was filled.
    pub(super) fn cached(cache: &mut MarksCache, store: &mut MarksStore, view: &View, families: &Families) -> Arc<Self> {
        let key = (families.identity(), view.clone(), store.revision());
        if let Some((have, marks)) = &cache.0
            && *have == key
        {
            return Arc::clone(marks);
        }
        let marks = Arc::new(FamilyMarks::of(store, &Place::Library(view.clone()), families.snapshot(), families.keys()));
        cache.0 = Some((key, Arc::clone(&marks)));
        marks
    }

    /// The marks of the families `keys` of `snapshot`, for the collection or tag `place` shows:
    /// families whose faces are all favourites, and families with only some of their faces in
    /// the shown collection or tag.
    fn of<'a>(store: &mut MarksStore, place: &Place, snapshot: &Snapshot, keys: impl Iterator<Item = &'a FamilyKey>) -> Self {
        let index = store.index();
        let shown = match place {
            Place::Library(View::Collection(id) | View::Tag(id)) => index.members(*id),
            _ => None,
        };
        let mut marks = FamilyMarks::default();
        for key in keys {
            let Some(family) = snapshot.family(key) else { continue };
            let faces = snapshot.faces_of(family);
            if !faces.is_empty() && faces.iter().all(|face| index.is_favourite(face.id)) {
                marks.favourite.insert(key.clone());
            }
            if let Some(members) = shown {
                let held = faces.iter().filter(|face| members.contains(&face.id)).count();
                if held > 0 && held < faces.len() {
                    marks.partial.insert(key.clone());
                }
            }
        }
        marks
    }

    /// Whether every face of the family is a favourite.
    pub(super) fn is_favourite(&self, key: &FamilyKey) -> bool {
        self.favourite.contains(key)
    }

    /// Whether only some faces of the family are in the shown collection or tag.
    pub(super) fn is_partial(&self, key: &FamilyKey) -> bool {
        self.partial.contains(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn faces(ids: &[u128]) -> Vec<FaceId> {
        ids.iter().map(|&id| FaceId(id)).collect()
    }

    #[test]
    fn drops_and_menu_choices_change_the_store() {
        let mut store = MarksStore::in_memory();
        let collection = store.create_collection("Display", 0).unwrap();
        let tag = store.create_tag("Client", 0).unwrap();
        let dragged = DraggedFaces(faces(&[1, 2, 3]));

        // A drop on a collection adds the faces; a second drop adds none twice.
        for _ in 0..2 {
            apply(&mut store, &drop_edit(&View::Collection(collection), &dragged).unwrap()).unwrap();
        }
        assert_eq!(store.data().collections[0].members, faces(&[1, 2, 3]));

        apply(&mut store, &drop_edit(&View::Tag(tag), &DraggedFaces(faces(&[3]))).unwrap()).unwrap();
        assert_eq!(store.data().tags[0].members, faces(&[3]));

        // A drop on Favourites marks, and marks again without unmarking.
        apply(&mut store, &drop_edit(&View::Favourites, &DraggedFaces(faces(&[1]))).unwrap()).unwrap();
        apply(&mut store, &drop_edit(&View::Favourites, &dragged).unwrap()).unwrap();
        assert_eq!(store.data().favourites.len(), 3);

        // Views that mark nothing take no drop.
        assert!(drop_edit(&View::All, &dragged).is_none());
        assert!(drop_edit(&View::Recent, &dragged).is_none());

        // The menu's Favourite unmarks only when every face is marked; Remove takes faces off.
        let edit = favourite_edit(&store, faces(&[1, 2, 3]));
        assert_eq!(edit, Edit::Remove(Mark::Favourite, faces(&[1, 2, 3])));
        apply(&mut store, &edit).unwrap();
        assert!(store.data().favourites.is_empty());
        assert!(matches!(favourite_edit(&store, faces(&[1, 2])), Edit::Add(Mark::Favourite, _)));

        apply(&mut store, &Edit::Remove(Mark::Collection(collection), faces(&[2, 3]))).unwrap();
        assert_eq!(store.data().collections[0].members, faces(&[1]));
    }
}
