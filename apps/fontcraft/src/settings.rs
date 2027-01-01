//! The Settings window: Appearance over the suite's look and the interface language, Library over the library's folders and
//! what it reads, Import over what importing does, Activation over the app's own settings,
//! Online over the suite's font store, which every Craft app shares, and Start-up.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::behavior::{Axis, IconId};
use craft::egui::{Context, Event, Ui, vec2};
use craft::font_manager::store::{Installer, PREVIEW_SERVICE_ENV, PreviewServiceSource, StoreError};
use craft::i18n::{DateStyle, DateTime, Format, TimeZone};
use craft::menu::LanguageLabels;
use craft::settings::SharedSettings;
use craft::theme::Variant;
use craft::theme::variant::Tone;
use craft::theme_store::{AppearanceDraft, Target};
use craft::ui::buttons::{Button, Link};
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, FieldLayout, Gap, Lazy, Props as _, SaveKey, Scroll, Show as _, ShowContainer as _, Trigger};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout::view_room;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::preferences::appearance::AppearanceGroup;
use craft::ui::patterns::preferences::{
    GroupSpec, PageSpec, PrefValue, PreferencesDraft, PreferencesLayout, PreferencesMode, PreferencesModel, PreferencesState, PreferencesWindow,
    RowKind, RowSpec,
};
use craft::ui::runtime::commands::{self, FireSource};
use craft::ui::runtime::env::{Env, Label, UnitKind};
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::runtime::measure;
use craft::ui::runtime::words::CommonWords;
use craft::ui::sections::{DialogRole, FooterButton, Section};
use craft::ui::style::TypeRole;
use craft::ui::text::{SelectableText, TextField};
use craft::update::stack_dialogs::UpdateWords;

use craft_font_library::MarkId;

use crate::language::{self, Language};
use crate::library::SEARCH_GUIDE;
use crate::library::commands::LibraryCommand;
use crate::library::details::version_number;
use crate::library::duplicates::{Duplicate, Group, Outcome, PAGE as DUPLICATES, Ticks};
use crate::library::{Action, Library};
use crate::look::SuiteLook;
use crate::prefs::{FolderImport, FolderOrder, ImportPrefs, InLibrary, Layout, Prefs, SAMPLE_SIZES as SIZES, SamePlace, SampleAlign, ScrollSpeed};
use crate::startup::StartupPage;
use crate::updates::{Offer, Updates};
use crate::words::LibraryWords;

/// The About page's id.
const ABOUT: &str = "about";

/// The size the window opens at until the user resizes it: its short pages need less than the
/// pattern's default.
const SIZE: (f32, f32) = (820.0, 600.0);

/// The preview server field's width in characters: a server's web address with room to spare.
const ADDRESS_CHARS: u16 = 40;

/// How long the confirmation's delete button waits before it takes a press, in seconds.
const CONFIRM_ARMED_AFTER: f64 = 1.0;

/// The fonts of the duplicates list that are looked at together: a block out of view costs what one
/// font does.
const LIST_BLOCK: usize = 40;

/// The files the confirmation shows, or leaves out while they are out of view, together.
const CONFIRM_GROUP: usize = 50;

/// The room the Settings window keeps under a page, which the Duplicates list leaves free so that the
/// page fits the window and only the list scrolls.
const PAGE_FOOT: f32 = 24.0;
/// The least height of the Duplicates list: in a window too low for it, the page scrolls as well.
pub(crate) const LEAST_LIST: f32 = 160.0;

/// The suite's font store as the Online page reads and changes it.
pub trait OnlineStore {
    /// The store.
    fn installer(&self) -> &dyn Installer;

    /// Turns downloads on or off, as the user's own action.
    fn allow_downloads(&mut self, allowed: bool) -> Result<(), StoreError> {
        self.installer().allow_downloads(allowed)
    }

    /// The preview service or the previews setting changed.
    fn preview_settings_changed(&mut self) {}
}

impl OnlineStore for Arc<dyn Installer> {
    fn installer(&self) -> &dyn Installer {
        self.as_ref()
    }
}

/// The settings window: whether it is open, and what it keeps between passes.
#[derive(Default)]
pub struct SettingsWindow {
    pub open: bool,
    state: PreferencesState,
    online: Online,
    startup: StartupPage,
    /// Where the Appearance group's changes go: this app's own choice or every app's.
    appearance_target: Target,
    /// The keyboard's way through the list of duplicates.
    duplicates_walk: Walk,
}

/// How the keyboard reaches the fonts of a long list that were not in view yet. A font out of view is
/// not drawn, so Tab doesn't know its controls until it was in view once: as the focus comes to a
/// font beside one that is not drawn, the list scrolls so that it is.
#[derive(Default)]
struct Walk {
    /// The font that has the focus, by its place in the list.
    focused: Option<usize>,
    /// The font the list scrolls to, until it is drawn there.
    wanted: Option<usize>,
    /// Whether the list was asked to scroll to the block of that font, and to the font. It is asked
    /// once for each: asked in every pass, the scroll would start over in each.
    asked: (bool, bool),
    /// The copy whose path had the focus in the last pass, with its font's place in the list. A press
    /// gives it to the path, to select in it, but Tab passes over it.
    path: Option<(usize, PathBuf)>,
    /// The font whose first copy the focus goes to once it is drawn, after a Tab from the last path
    /// drawn, and the frame of that Tab: a frame can take several passes, each with the same input.
    onward: Option<(usize, u64)>,
    /// The blocks the last pass drew.
    drawn: Vec<usize>,
}

impl Walk {
    /// The block and the font the list is to scroll to in this pass. A block that is not drawn comes
    /// into view first, and then the font in it.
    fn ask(&self) -> (Option<usize>, Option<usize>) {
        let Some(at) = self.wanted else { return (None, None) };
        if self.drawn.contains(&(at / LIST_BLOCK)) {
            (None, (!self.asked.1).then_some(at))
        } else {
            ((!self.asked.0).then_some(at / LIST_BLOCK), None)
        }
    }

    /// Has the list scroll to the font `at`.
    fn want(&mut self, ctx: &Context, at: Option<usize>) {
        self.wanted = at;
        self.asked = (false, false);
        if at.is_some() {
            ctx.request_repaint();
        }
    }

    /// Goes on from the path that had the focus as a key moved it away: from text that is no stop of
    /// its own Tab starts over at the window's end. The focus goes to the controls of the copy
    /// before the path, or to the next copy, in this same pass or, with none drawn yet, once the
    /// list of `len` fonts has scrolled to it. `copies` are the copies drawn, and `path` the one
    /// whose path has the focus now. Returns the font the focus went to, and whether that was
    /// backwards. F6 can't be told from Tab here: it takes a second press.
    fn go_on(&mut self, ctx: &Context, copies: &[Stops], path: Option<(usize, &Path)>, pointer: bool, len: usize) -> Option<(usize, bool)> {
        let frame = ctx.cumulative_frame_nr();
        if let Some((font, _)) = self.onward.filter(|(_, since)| *since != frame) {
            // The user went elsewhere meanwhile.
            if pointer || ctx.input(|input| input.events.iter().any(|event| matches!(event, Event::Key { pressed: true, .. }))) {
                self.onward = None;
            } else if let Some(first) = copies.iter().find(|copy| copy.font == font).and_then(|copy| copy.first)
                && focus::request(ctx, first)
            {
                self.onward = None;
                return Some((font, false));
            }
        }
        let (font, left) = std::mem::replace(&mut self.path, path.map(|(font, path)| (font, path.to_path_buf())))?;
        let elsewhere = ctx.memory(|memory| memory.focused()).is_some();
        if self.path.is_some() || pointer || !elsewhere {
            return None;
        }
        let place = copies.iter().position(|copy| copy.font == font && copy.path == left)?;
        let back = ctx.input(|input| input.modifiers.shift);
        let own = copies.get(place)?;
        let next = copies.get(place + 1).filter(|_| !back);
        // With no next copy drawn the focus waits on this one until it is.
        self.onward = (!back && next.is_none() && own.font + 1 < len).then_some((own.font + 1, frame));
        let (font, target) = next.map_or((own.font, own.show), |next| (next.font, next.first));
        focus::request(ctx, target?).then_some((font, back))
    }

    /// Notes what a pass drew, the fonts `drawn` of a list of `len`, and which of them, `focused`,
    /// has the focus. With `pointer` it came there by the pointer, and the list stays put.
    /// `gone_on` is what [`Walk::go_on`] did.
    fn follow(&mut self, ctx: &Context, focused: Option<usize>, drawn: &[usize], len: usize, pointer: bool, gone_on: Option<(usize, bool)>) {
        let (block, font) = self.ask();
        self.asked = (self.asked.0 || block.is_some(), self.asked.1 || font.is_some());
        self.drawn = drawn.iter().map(|at| at / LIST_BLOCK).collect();
        self.drawn.dedup();
        if self.asked.1 && self.wanted.is_some_and(|at| drawn.contains(&at)) {
            self.wanted = None;
        }
        let missing = |at: usize| at < len && !drawn.contains(&at);
        let before = |at: usize| at.checked_sub(1).filter(|&before| missing(before));
        let focused = gone_on.map(|(at, _)| at).or(focused);
        if focused == self.focused && gone_on.is_none() {
            return;
        }
        let from = std::mem::replace(&mut self.focused, focused);
        let Some(at) = focused.filter(|_| !pointer) else { return };
        let back = gone_on.map_or_else(|| from.is_none_or(|from| from > at), |(_, back)| back);
        let forwards = !back || before(at).is_none();
        let next = if forwards {
            // This one comes to the top, and what follows it into view.
            (missing(at + 1) || missing(at + 2)).then_some(at)
        } else {
            // Backwards, or into the list from elsewhere: the one before comes to the top.
            before(at)
        };
        self.want(ctx, next);
    }
}

/// What Tab stops at in a copy's rows on the Duplicates page.
struct Stops {
    /// The font's place in the list.
    font: usize,
    path: PathBuf,
    /// Its check box, or its group's menu when that stands before it.
    first: Option<FocusTarget>,
    show: Option<FocusTarget>,
}

/// The page that holds the Appearance group.
const APPEARANCE: &str = "appearance";

impl SettingsWindow {
    /// Opens the window on the page `page`.
    pub fn open_on(&mut self, page: &str) {
        self.open = true;
        page.clone_into(&mut self.state.selected);
    }

    /// Whether the window shows the About page, which says where updates stand.
    pub fn shows_about(&self) -> bool {
        self.open && self.state.selected == ABOUT && self.state.search.is_empty()
    }
}

/// What the Online page keeps between passes.
#[derive(Default)]
struct Online {
    /// The store's settings, read when the window opens and after each change.
    read: Option<StoreRead>,
    /// The preview server field's text.
    typed: String,
    /// Why the store refused the typed server.
    error: Option<String>,
    /// Why the store refused the last change of a checkbox.
    failure: Option<String>,
    /// The Advanced section is open.
    advanced: bool,
}

/// The font store's settings as the page last read them.
struct StoreRead {
    downloads: bool,
    previews: bool,
    source: PreviewServiceSource,
    /// The preview server in effect.
    service: Option<String>,
    /// The environment variable's value, when it is set.
    env: Option<String>,
}

impl StoreRead {
    fn of(store: &dyn Installer) -> StoreRead {
        StoreRead {
            downloads: store.downloads_allowed(),
            previews: store.previews_enabled(),
            source: store.preview_service_source(),
            service: store.preview_service(),
            env: std::env::var(PREVIEW_SERVICE_ENV).ok().filter(|value| !value.trim().is_empty()),
        }
    }

    /// The server the user saved, or the environment's; none while the default or none is in effect.
    fn typed(&self) -> Option<&str> {
        match self.source {
            PreviewServiceSource::Env | PreviewServiceSource::Saved => self.service.as_deref(),
            PreviewServiceSource::Default | PreviewServiceSource::None => None,
        }
    }

    /// The environment names the server, and the setting can't change it. A value the store can't
    /// use counts: it leaves no server at all.
    fn env_sets_it(&self) -> bool {
        self.env.is_some()
    }

    /// Whether the server field needs the user's eye: the environment sets it, or no server is in
    /// effect.
    fn needs_attention(&self) -> bool {
        self.env_sets_it() || self.source == PreviewServiceSource::None
    }
}

impl Online {
    /// Reads the store again; the server field shows what it holds.
    fn read(&mut self, store: &dyn Installer) {
        let read = StoreRead::of(store);
        self.typed = read.typed().unwrap_or_default().to_owned();
        self.advanced |= read.needs_attention();
        self.read = Some(read);
    }

    /// Saves the typed server in the store; empty clears it. The store checks the address.
    fn apply_server(&mut self, store: &mut dyn OnlineStore, words: &LibraryWords) {
        let Some(read) = &self.read else { return };
        let text = self.typed.trim();
        let url = (!text.is_empty()).then_some(text);
        if url.map(|url| url.trim_end_matches('/')) == read.typed() {
            return;
        }
        match store.installer().set_preview_service(url) {
            Ok(()) => {
                store.preview_settings_changed();
                self.error = None;
                self.read(store.installer());
            }
            Err(e) => self.error = Some(words.online_server_refused.fill(&[("error", &e.0)]).as_str().to_owned()),
        }
    }
}

/// What the Library page shows, read as the window shows.
struct LibraryPage {
    /// The library folders in the user's order.
    folders: Vec<(MarkId, PathBuf)>,
    standard: Option<PathBuf>,
    /// Where imported fonts go: the standard folder, else the app's own.
    import_folder: Option<PathBuf>,
    show_hidden: bool,
    show_system: bool,
    show_non_text: bool,
    group_families: bool,
    /// The font list's view, as its own buttons last left it.
    layout: Layout,
    align: SampleAlign,
    size: f32,
    scroll_speed: ScrollSpeed,
    mark_missing: bool,
    /// The user data is read-only, so folders can't be added or removed.
    read_only: bool,
}

impl LibraryPage {
    fn of(library: &Library, settings: &SharedSettings<Prefs>) -> LibraryPage {
        let folders = library.marks().data().folders.iter().map(|f| (f.id, f.path.clone())).collect();
        let saved = settings.lock().get().library.clone();
        LibraryPage {
            folders,
            standard: saved.standard_folder,
            import_folder: library.import_folder(),
            show_hidden: saved.show_hidden,
            show_system: saved.show_system,
            show_non_text: library.view.show_non_text,
            group_families: saved.group_families,
            layout: library.view.layout,
            align: library.view.align,
            size: library.view.size,
            scroll_speed: library.view.scroll_speed,
            mark_missing: library.view.mark_missing,
            read_only: library.marks().read_only().is_some(),
        }
    }
}

/// What the Duplicates page shows, read as the window shows.
struct DuplicatesPage {
    /// The fonts with exact copies, and the styles in more than one version.
    copies: Arc<Vec<Duplicate>>,
    versions: Arc<Vec<Duplicate>>,
    ticked: Ticks,
    /// The move of the last deletion, while Undo can put a file of it back.
    undo: Option<String>,
    /// While the confirmation is open: whether a ticked file has a version that no other file
    /// has, and how many such versions are active.
    lost: (bool, u64),
    /// Why the ticked copies can't be deleted: they hold the last copy of a font.
    keep_one: Option<String>,
    outcome: Option<Outcome>,
    /// The confirmation is open.
    confirming: bool,
}

impl DuplicatesPage {
    fn of(library: &mut Library, words: &LibraryWords) -> DuplicatesPage {
        let [copies, versions] = library.duplicate_lists();

        let ticked = library.ticked_copies();
        // With nothing ticked the confirmation closes, and ticking copies again doesn't reopen it.
        if ticked.is_empty() {
            library.duplicates.confirming = false;
        }
        let keep_one = library.keep_one(words);
        let (outcome, confirming) = (library.duplicates.outcome.clone(), library.duplicates.confirming);
        let lost = if confirming { library.lost_versions() } else { (false, 0) };
        let undo = library.deletion_to_undo();
        DuplicatesPage { copies, versions, ticked, undo, lost, keep_one, outcome, confirming }
    }

    /// How much is listed, in a line.
    fn summary(&self, words: &LibraryWords, format: &Format) -> String {
        let fonts = self.copies.len() as u64;
        let extra: u64 = self.copies.iter().map(|duplicate| duplicate.copies.len() as u64 - 1).sum();
        let copies = (fonts > 0).then(|| {
            let counted = words.duplicates_summary.fill(&[
                ("fonts", words.duplicates_fonts.text(fonts, &format.integer(fonts)).as_str()),
                ("copies", words.duplicates_extra.text(extra, &format.integer(extra)).as_str()),
            ]);
            counted.to_string()
        });
        let styles = self.versions.len() as u64;
        let versions = (styles > 0).then(|| words.duplicates_versions_summary.text(styles, &format.integer(styles)).to_string());
        copies.into_iter().chain(versions).collect::<Vec<_>>().join(" · ")
    }
}

/// A change the Library page asks of the library, carried out after the window shows.
enum LibraryAsk {
    AddFolder,
    Remove(MarkId),
    ChooseStandard,
    ClearStandard,
    ShowHidden(bool),
    ShowSystem(bool),
    ShowNonText(bool),
    GroupFamilies(bool),
    Layout(Layout),
    Align(SampleAlign),
    Size(f32),
    ScrollSpeed(ScrollSpeed),
    MarkMissing(bool),
    /// Tick or untick a copy on the Duplicates page.
    Tick(PathBuf, bool),

    /// Close the confirmation of the deletion.
    CloseConfirmation,
    /// Move these files to the trash.
    Delete(Vec<PathBuf>),
    /// The Undo of the Duplicates page was pressed: it is for the move of this name.
    UndoDeletion(String),
    Reveal(PathBuf),
}

impl LibraryAsk {
    fn carry_out(self, library: &mut Library) {
        match self {
            LibraryAsk::AddFolder => library.ask(Action::PickFolder),
            LibraryAsk::Remove(id) => library.ask(Action::AskRemove(id)),
            LibraryAsk::ChooseStandard => library.ask(Action::PickStandardFolder),
            LibraryAsk::ClearStandard => library.set_standard_folder(None),
            LibraryAsk::ShowHidden(on) => library.set_show_hidden(on),
            LibraryAsk::ShowSystem(on) => library.set_show_system(on),
            LibraryAsk::ShowNonText(on) => library.view.show_non_text = on,
            LibraryAsk::GroupFamilies(on) => library.set_group_families(on),
            LibraryAsk::Layout(layout) => library.view.layout = layout,
            LibraryAsk::Align(align) => library.view.align = align,
            LibraryAsk::Size(size) => library.view.size = size,
            LibraryAsk::ScrollSpeed(speed) => library.view.scroll_speed = speed,
            LibraryAsk::MarkMissing(on) => library.view.mark_missing = on,
            LibraryAsk::Tick(path, on) => {
                if on {
                    library.duplicates.ticked.insert(path);
                } else {
                    library.duplicates.ticked.remove(&path);
                }
            }

            LibraryAsk::CloseConfirmation => library.duplicates.confirming = false,
            LibraryAsk::Delete(paths) => library.ask(Action::DeleteCopies(paths)),
            LibraryAsk::UndoDeletion(name) => library.ask_to_undo(name),
            LibraryAsk::Reveal(path) => library.ask(Action::Reveal(path)),
        }
    }
}

/// The settings pages over the suite's look, the app's settings and the font store.
struct Pages<'a> {
    look: &'a mut SuiteLook,
    words: &'a LibraryWords,
    settings: &'a SharedSettings<Prefs>,
    quit: bool,
    /// Activation can't be changed now.
    refused: bool,
    online: &'a mut Online,
    store: &'a mut dyn OnlineStore,
    /// Deactivate All Now was pressed.
    deactivate: bool,
    library: LibraryPage,
    /// What importing does, as saved.
    import: ImportPrefs,
    asks: Vec<LibraryAsk>,
    startup: &'a mut StartupPage,
    duplicates_walk: &'a mut Walk,
    /// The Duplicates page, as the library last listed it.
    duplicates: Option<DuplicatesPage>,
    updates: &'a Updates,
    /// The offer of an update the user took on the About page.
    update: Option<Offer>,
    /// The interface language and its choices, as (stored value, label).
    language: &'a Language,
    language_words: Arc<LanguageLabels>,
    languages: Vec<(String, String)>,
    /// The language the user picked, which the window fires as the Language command.
    chosen_language: Option<String>,
    /// Where the Appearance group's changes go, as the group last left it.
    appearance_target: Target,
    /// The Appearance group showed this pass.
    appearance_shown: bool,
}

/// The font list's alignments by their settings ids, in the alignment menu's order.
const ALIGNS: [(&str, SampleAlign); 6] = [
    ("start", SampleAlign::Start),
    ("centre", SampleAlign::Centre),
    ("end", SampleAlign::End),
    ("justify-start", SampleAlign::JustifyStart),
    ("justify-centre", SampleAlign::JustifyCentre),
    ("justify-end", SampleAlign::JustifyEnd),
];

/// The font list's scroll speeds by their settings ids.
const SPEEDS: [(&str, ScrollSpeed); 3] = [("slow", ScrollSpeed::Slow), ("normal", ScrollSpeed::Normal), ("fast", ScrollSpeed::Fast)];

/// The orders of the sidebar's folders by their settings ids.
const FOLDER_ORDERS: [(&str, FolderOrder); 2] = [("ascending", FolderOrder::Ascending), ("descending", FolderOrder::Descending)];

/// The id of the entry of `options` whose value is `value`, else the first.
fn id_of<T: PartialEq + Copy>(options: &[(&'static str, T)], value: T) -> &'static str {
    options.iter().find(|(_, have)| *have == value).map_or(options[0].0, |(id, _)| id)
}

/// The value of the entry of `options` with `id`.
fn value_of<T: Copy>(options: &[(&'static str, T)], id: &str) -> Option<T> {
    options.iter().find(|(have, _)| *have == id).map(|(_, value)| *value)
}

impl Pages<'_> {
    /// The Font list page: the font list's view, alignment, preview size and scroll speed, which its
    /// own buttons change too, then whether styles group into families, whether missing letters are
    /// marked, which of the computer's fonts show, the order of the sidebar's folders, which
    /// sections the sidebar shows, and whether selecting a font opens its details.
    fn font_list_page(&self) -> PageSpec<'_> {
        let (words, list) = (self.words, &self.library);
        let sidebar = self.settings.lock().get().sidebar.clone();
        let folder_orders = vec![
            Entry::new(FOLDER_ORDERS[0].0, words.folder_order_ascending.clone()),
            Entry::new(FOLDER_ORDERS[1].0, words.folder_order_descending.clone()),
        ];
        let layouts = vec![Entry::new("list", words.layout_list.clone()), Entry::new("tiles", words.layout_tiles.clone())];
        let aligns = [
            &words.align_start,
            &words.align_centre,
            &words.align_end,
            &words.align_justify_start,
            &words.align_justify_centre,
            &words.align_justify_end,
        ];
        let aligns = ALIGNS.iter().zip(aligns).map(|((id, _), word)| Entry::new(*id, word.clone())).collect();
        let speeds = [&words.scroll_slow, &words.scroll_normal, &words.scroll_fast];
        let speeds = SPEEDS.iter().zip(speeds).map(|((id, _), word)| Entry::new(*id, word.clone())).collect();
        let layout = if list.layout == Layout::Tiles { "tiles" } else { "list" };
        PageSpec::new(
            "font_list",
            words.font_list_page.as_str(),
            vec![
                RowSpec::new("font_list.layout", words.font_list_view.as_str(), RowKind::choice(layout, layouts))
                    .pills(true)
                    .keywords("list tiles grid"),
            ],
        )
        .group(GroupSpec::new(
            Some(words.font_list_alignment.as_str()),
            vec![
                RowSpec::new("font_list.align", words.font_list_alignment.as_str(), RowKind::choice(id_of(&ALIGNS, list.align), aligns))
                    .pills(false)
                    .keywords("left centre center right justify"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_size.as_str()),
            vec![
                RowSpec::new(
                    "font_list.size",
                    words.font_list_size.as_str(),
                    RowKind::float(f64::from(list.size), SIZES, 1).counting(UnitKind::Points),
                )
                .help(words.font_list_defaults_help.as_str())
                .keywords("sample size zoom"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_scrolling.as_str()),
            vec![
                RowSpec::new("font_list.scroll", words.font_list_scroll_speed.as_str(), RowKind::choice(id_of(&SPEEDS, list.scroll_speed), speeds))
                    .pills(true)
                    .keywords("wheel mouse"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_families.as_str()),
            vec![
                RowSpec::new("library.group", words.library_group_families.as_str(), RowKind::Bool(list.group_families))
                    .help(words.library_group_families_help.as_str())
                    .keywords("styles families"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_missing.as_str()),
            vec![
                RowSpec::new("font_list.missing", words.mark_missing.as_str(), RowKind::Bool(list.mark_missing))
                    .help(words.mark_missing_help.as_str())
                    .keywords("missing characters box coverage"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_system.as_str()),
            vec![
                RowSpec::new("library.system", words.library_show_system.as_str(), RowKind::Bool(list.show_system))
                    .help(words.library_show_system_help.as_str())
                    .keywords("system installed"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_folders.as_str()),
            vec![
                RowSpec::new(
                    "font_list.folder_order",
                    words.folder_order.as_str(),
                    RowKind::choice(id_of(&FOLDER_ORDERS, sidebar.folder_order), folder_orders),
                )
                .pills(true)
                .help(words.folder_order_help.as_str())
                .keywords("sidebar folders sort alphabetical ascending descending"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_sidebar.as_str()),
            vec![
                RowSpec::new("font_list.collections", words.sidebar_show_collections.as_str(), RowKind::Bool(sidebar.show_collections))
                    .keywords("sidebar collections hide"),
                RowSpec::new("font_list.smart_filters", words.sidebar_show_smart_filters.as_str(), RowKind::Bool(sidebar.show_smart_filters))
                    .keywords("sidebar smart filters hide"),
                RowSpec::new("font_list.tags", words.sidebar_show_tags.as_str(), RowKind::Bool(sidebar.show_tags))
                    .help(words.sidebar_sections_help.as_str())
                    .keywords("sidebar tags hide"),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.font_list_details.as_str()),
            vec![
                RowSpec::new("details.auto_open", words.details_auto_open.as_str(), RowKind::Bool(self.settings.lock().get().details.auto_open))
                    .help(words.details_auto_open_help.as_str())
                    .keywords("details panel sidebar open select"),
            ],
        ))
        .resettable(false)
    }

    /// The Import page: where imported fonts go, what happens after importing, what a folder
    /// import does, and what happens to fonts the library already has.
    fn import_page(&self) -> PageSpec<'_> {
        let (words, import) = (self.words, &self.import);
        PageSpec::new(
            "import",
            words.import_page.as_str(),
            vec![RowSpec::new("import.where", words.import_page.as_str(), RowKind::CustomRows).keywords("import folder copy drop drag")],
        )
        .group(GroupSpec::new(
            Some(words.import_after.as_str()),
            vec![
                RowSpec::new("import.activate", words.import_activate.as_str(), RowKind::Bool(import.activate)),
                RowSpec::new("import.report", words.import_report.as_str(), RowKind::Bool(import.report)).help(words.import_report_help.as_str()),
                RowSpec::new("import.collection", words.import_new_collection.as_str(), RowKind::Bool(import.new_collection)),
            ],
        ))
        .group(GroupSpec::new(
            Some(words.import_folders_group.as_str()),
            vec![RowSpec::new("import.folders", words.import_folders_group.as_str(), RowKind::CustomRows).keywords("folder copy structure")],
        ))
        .group(GroupSpec::new(
            Some(words.import_clashes_group.as_str()),
            vec![
                RowSpec::new("import.same_silent", words.import_same_silent.as_str(), RowKind::Bool(import.same_place_silent)),
                RowSpec::new("import.same_place", words.import_same_silent.as_str(), RowKind::CustomRows)
                    .enabled(import.same_place_silent)
                    .keywords("read again skip"),
                RowSpec::new("import.other_silent", words.import_other_silent.as_str(), RowKind::Bool(import.in_library_silent)),
                RowSpec::new("import.in_library", words.import_other_silent.as_str(), RowKind::CustomRows)
                    .enabled(import.in_library_silent)
                    .keywords("duplicate replace skip"),
                RowSpec::new("import.clashes_help", words.import_clashes_group.as_str(), RowKind::CustomRows),
            ],
        ))
        .resettable(false)
    }

    /// Takes a change of a check box of the Import page; false for any other row.
    fn set_import(&mut self, key: &str, on: bool) -> bool {
        let import = &mut self.import;
        let field = match key {
            "import.activate" => &mut import.activate,
            "import.report" => &mut import.report,
            "import.collection" => &mut import.new_collection,
            "import.same_silent" => &mut import.same_place_silent,
            "import.other_silent" => &mut import.in_library_silent,
            _ => return false,
        };
        *field = on;
        self.save_import();
        true
    }

    /// Saves the Import page's settings.
    fn save_import(&self) {
        let import = self.import.clone();
        let mut settings = self.settings.lock();
        if settings.get().import != import {
            settings.update(|prefs| prefs.import = import);
        }
    }

    /// The Import page's own rows: the sentence on where fonts go, and its choices drawn as
    /// radio buttons.
    fn import_row(&mut self, ui: &mut Ui, key: &str) {
        let words = self.words;
        let before = self.import.clone();
        let import = &mut self.import;
        match key {
            "import.where" => {
                let text = match &self.library.import_folder {
                    Some(folder) => Label::from(words.import_where.fill(&[("folder", &folder.display().to_string())]).to_string()),
                    None => words.import_where_none.clone(),
                };
                Text::new(text).shade(Shade::Muted).show(ui);
            }
            "import.folders" => {
                RadioGroup::new(words.import_folders_group.clone(), Bind::bound(&mut import.folders)).show(ui, |ui, _| {
                    Stack::new().gap(Gap::None).show(ui, |ui, _| {
                        Radio::new(FolderImport::InPlace).label(words.import_folders_in_place.clone()).show(ui);
                        Radio::new(FolderImport::CopyTogether).label(words.import_folders_together.clone()).show(ui);
                        Radio::new(FolderImport::CopyKeepingStructure).label(words.import_folders_structure.clone()).show(ui);
                    });
                });
            }
            "import.clashes_help" => {
                Text::new(words.import_clashes_help.clone()).shade(Shade::Muted).show(ui);
            }
            "import.same_place" => {
                ui.indent(key, |ui| {
                    RadioGroup::new(words.import_same_choice.clone(), Bind::bound(&mut import.same_place)).show(ui, |ui, _| {
                        Stack::new().gap(Gap::None).show(ui, |ui, _| {
                            Radio::new(SamePlace::UseExisting).label(words.import_use_existing.clone()).show(ui);
                            Radio::new(SamePlace::ReadAgain).label(words.import_read_again.clone()).show(ui);
                            Radio::new(SamePlace::Skip).label(words.import_skip_font.clone()).show(ui);
                        });
                    });
                });
            }
            "import.in_library" => {
                ui.indent(key, |ui| {
                    RadioGroup::new(words.import_clash_choice.clone(), Bind::bound(&mut import.in_library)).show(ui, |ui, _| {
                        Stack::new().gap(Gap::None).show(ui, |ui, _| {
                            Radio::new(InLibrary::Duplicate).label(words.import_duplicate.clone()).show(ui);
                            Radio::new(InLibrary::UseExisting).label(words.import_use_existing.clone()).show(ui);
                            Radio::new(InLibrary::Replace).label(words.import_replace_setting.clone()).show(ui);
                            Radio::new(InLibrary::Skip).label(words.import_skip_font.clone()).show(ui);
                        });
                    });
                });
            }
            _ => return,
        }
        if self.import != before {
            self.save_import();
        }
    }

    /// Takes a change of the Font list page's view, alignment, size or scroll speed; false for any
    /// other row.
    fn set_font_list(&mut self, key: &str, value: &PrefValue) -> bool {
        let list = &mut self.library;
        let ask = match (key, value) {
            ("font_list.layout", PrefValue::Choice(id)) => {
                list.layout = if id == "tiles" { Layout::Tiles } else { Layout::List };
                LibraryAsk::Layout(list.layout)
            }
            ("font_list.align", PrefValue::Choice(id)) => {
                let Some(align) = value_of(&ALIGNS, id) else { return true };
                list.align = align;
                LibraryAsk::Align(align)
            }
            ("font_list.scroll", PrefValue::Choice(id)) => {
                let Some(speed) = value_of(&SPEEDS, id) else { return true };
                list.scroll_speed = speed;
                LibraryAsk::ScrollSpeed(speed)
            }
            ("font_list.size", PrefValue::Float(size)) => {
                if !size.is_finite() {
                    return true;
                }
                list.size = size.clamp(*SIZES.start(), *SIZES.end()) as f32;
                LibraryAsk::Size(list.size)
            }
            _ => return false,
        };
        self.asks.push(ask);
        true
    }
}

impl PreferencesModel for Pages<'_> {
    fn pages(&self) -> Vec<PageSpec<'_>> {
        let words = self.words;
        let appearance = vec![
            RowSpec::new("appearance.page", words.appearance_page.as_str(), RowKind::CustomRows)
                .keywords("theme mode light dark system size compact comfortable contrast motion"),
        ];
        let library = vec![
            RowSpec::new("library.folders", words.folders.as_str(), RowKind::CustomRows).keywords("add remove folder"),
            RowSpec::new("library.standard", words.standard_folder.as_str(), RowKind::CustomRows).keywords("import copy folder"),
            RowSpec::new("library.hidden", words.library_show_hidden.as_str(), RowKind::Bool(self.library.show_hidden))
                .help(words.library_show_hidden_help.as_str())
                .keywords("dot"),
            RowSpec::new("library.non_text", words.library_show_non_text.as_str(), RowKind::Bool(self.library.show_non_text))
                .help(words.library_show_non_text_help.as_str()),
        ];
        let font_list = self.font_list_page();
        let activation = vec![
            RowSpec::new("activation.about", words.act_page.as_str(), RowKind::CustomRows),
            RowSpec::new("activation.quit", words.act_quit.as_str(), RowKind::Bool(self.quit)),
            RowSpec::new("activation.deactivate_all", words.act_deactivate_now.as_str(), RowKind::CustomRows).enabled(!self.refused),
        ];
        let (downloads, previews) = self.online.read.as_ref().map_or((false, true), |read| (read.downloads, read.previews));
        let online = vec![
            RowSpec::new("online.failed", words.online_failed.as_str(), RowKind::CustomRows).visible(self.online.failure.is_some()),
            RowSpec::new("online.downloads", words.online_downloads.as_str(), RowKind::Bool(downloads)).help(words.online_downloads_help.as_str()),
            RowSpec::new("online.previews", words.online_previews.as_str(), RowKind::Bool(previews)).help(words.online_previews_help.as_str()),
        ];
        let advanced = vec![RowSpec::new("online.server", words.online_server.as_str(), RowKind::CustomRows).keywords("advanced address url mirror")];
        let languages = self.languages.iter().map(|(id, name)| Entry::new(id.as_str(), name.clone())).collect();
        let language = vec![
            RowSpec::new("appearance.language", self.language_words.language.as_str(), RowKind::choice(self.language.stored(), languages))
                .pills(false)
                .help(words.interface_language_help.as_str())
                .keywords("language locale translation"),
        ];
        vec![
            PageSpec::new(APPEARANCE, words.appearance_page.as_str(), appearance)
                .group(GroupSpec::new(Some(self.language_words.language.as_str()), language))
                .resettable(false),
            font_list,
            PageSpec::new("library", words.library.as_str(), library).resettable(false),
            PageSpec::custom(DUPLICATES, words.duplicates_page.as_str()).keywords("duplicate copies copy versions version delete").resettable(false),
            self.import_page(),
            PageSpec::new("activation", words.act_page.as_str(), activation).resettable(false),
            PageSpec::new("online", words.online.as_str(), online).group(GroupSpec::new(None, advanced)).resettable(false),
            self.startup.page(words),
            PageSpec::custom(ABOUT, words.about_page.as_str()).keywords("about version help search guide documentation").resettable(false),
        ]
    }

    fn set(&mut self, key: &str, value: PrefValue) {
        if self.startup.set(key, &value) {
            return;
        }
        if self.set_font_list(key, &value) {
            return;
        }
        if let ("font_list.folder_order", PrefValue::Choice(id)) = (key, &value) {
            if let Some(order) = value_of(&FOLDER_ORDERS, id) {
                self.settings.lock().update(|prefs| prefs.sidebar.folder_order = order);
            }
            return;
        }
        if let ("appearance.language", PrefValue::Choice(id)) = (key, &value) {
            self.chosen_language = Some(id.clone());
            return;
        }
        let PrefValue::Bool(on) = value else { return };
        if self.set_import(key, on) {
            return;
        }
        let result = match key {
            "font_list.collections" | "font_list.smart_filters" | "font_list.tags" => {
                self.settings.lock().update(|prefs| match key {
                    "font_list.collections" => prefs.sidebar.show_collections = on,
                    "font_list.smart_filters" => prefs.sidebar.show_smart_filters = on,
                    _ => prefs.sidebar.show_tags = on,
                });
                return;
            }
            "font_list.missing" => {
                self.library.mark_missing = on;
                self.asks.push(LibraryAsk::MarkMissing(on));
                return;
            }
            "details.auto_open" => {
                self.settings.lock().update(|prefs| prefs.details.auto_open = on);
                return;
            }
            "activation.quit" => {
                self.quit = on;
                self.settings.lock().update(|prefs| prefs.activation.deactivate_on_quit = on);
                return;
            }
            "library.hidden" => {
                self.library.show_hidden = on;
                self.asks.push(LibraryAsk::ShowHidden(on));
                return;
            }
            "library.system" => {
                self.library.show_system = on;
                self.asks.push(LibraryAsk::ShowSystem(on));
                return;
            }
            "library.non_text" => {
                self.library.show_non_text = on;
                self.asks.push(LibraryAsk::ShowNonText(on));
                return;
            }
            "library.group" => {
                self.library.group_families = on;
                self.asks.push(LibraryAsk::GroupFamilies(on));
                return;
            }
            "online.downloads" => self.store.allow_downloads(on),
            "online.previews" => self.store.installer().set_previews_enabled(on).inspect(|()| self.store.preview_settings_changed()),
            _ => return,
        };
        self.online.failure = result.err().map(|e| e.0);
        self.online.read(self.store.installer());
    }

    fn custom_row(&mut self, ui: &mut Ui, key: &str) -> bool {
        if self.startup.custom_row(ui, key, self.words) {
            return false;
        }
        match key {
            "appearance.page" => {
                // A live page: each change is written at once, from a draft that holds only the target.
                let Some(view) = self.look.view() else { return false };
                let mut draft = AppearanceDraft { target: self.appearance_target, ..AppearanceDraft::default() };
                let out = AppearanceGroup::new(&view, Bind::bound(&mut draft)).show(ui);
                self.appearance_target = draft.target;
                self.appearance_shown = true;
                // A change of the target alone writes nothing: it says where the next change goes.
                if out.changed && (draft.same_as_all_apps || !draft.change.is_empty()) {
                    self.look.commit(draft);
                }
                if let Some(action) = out.action {
                    self.look.run(action);
                }
            }
            "activation.about" => {
                let about = if cfg!(target_os = "macos") { &self.words.act_about_mac } else { &self.words.act_about_other };
                Text::new(about.clone()).show(ui);
            }
            "activation.deactivate_all" => {
                // Its state is `refused` alone, not the main window's command state, which a
                // window over the main one does not receive.
                self.deactivate |= Button::new(self.words.act_deactivate_now.clone()).enabled(!self.refused).show(ui).clicked();
            }
            "online.failed" => {
                if let Some(error) = &self.online.failure {
                    Notice::new(Tone::Bad, self.words.online_failed.fill(&[("error", error)])).layout(NoticeLayout::Inline).show(ui);
                }
            }
            "online.server" => self.server(ui),
            "library.folders" => self.folders(ui),
            "library.standard" => self.standard(ui),
            _ => self.import_row(ui, key),
        }
        false
    }

    fn custom_page(&mut self, ui: &mut Ui, page: &str) -> bool {
        if page == DUPLICATES {
            self.duplicates_page(ui);
        } else if page == ABOUT {
            self.update = about_page(ui, self.words, self.updates).or(self.update);
        }
        false
    }

    fn reset_page(&mut self, _: &str) {}

    fn nested(&mut self, ui: &mut Ui) {
        if let Some((ticked, lost)) = self.duplicates.as_ref().filter(|page| page.confirming).map(|page| (page.ticked.clone(), page.lost)) {
            self.confirm_delete(ui, &ticked, lost);
        }
    }
}

/// Settings › About: the app's name, version and what it is, its updates, and the search guide.
/// Returns the offer of an update the user took.
fn about_page(ui: &mut Ui, words: &LibraryWords, updates: &Updates) -> Option<Offer> {
    let mut taken = None;
    Stack::new().show(ui, |ui, _| {
        Text::new(Label::from(crate::NAME)).role(TypeRole::Heading).show(ui);
        Text::new(Label::from(words.about_version.fill(&[("version", env!("CARGO_PKG_VERSION"))]).to_string())).shade(Shade::Muted).show(ui);
        Text::new(words.about_blurb.clone()).show(ui);
        Text::new(words.about_updates.clone()).role(TypeRole::Heading).show(ui);
        taken = updates_section(ui, updates);
        Text::new(words.about_help.clone()).role(TypeRole::Heading).show(ui);
        Text::new(words.about_search_guide.clone()).shade(Shade::Muted).show(ui);
        Link::new(words.search_guide.clone()).url(SEARCH_GUIDE).tooltip(Label::from(SEARCH_GUIDE)).show(ui);
    });
    taken
}

/// Where the updates stand, the button that takes a newer version, and the one that looks for one.
/// Returns the offer the user took.
fn updates_section(ui: &mut Ui, updates: &Updates) -> Option<Offer> {
    let words = Env::of(ui).words::<UpdateWords>();
    let line = updates.line(&words);
    let offer = updates.offer();
    if let Some((line, bad)) = &line {
        let tone = match offer {
            _ if *bad => Tone::Bad,
            Some(_) => Tone::Good,
            None => Tone::Info,
        };
        Notice::new(tone, line.clone()).layout(NoticeLayout::Inline).show(ui);
    }
    let mut taken = None;
    Row::new().wrap(true).gap(Gap::Item).show(ui, |ui, _| {
        if let Some(offer) = offer {
            let label = match offer {
                Offer::Install => &words.update_and_restart,
                Offer::Download => &words.download,
                Offer::Restart => &words.restart_to_update,
            };
            if Button::new(label.clone()).show(ui).clicked() {
                taken = Some(offer);
            }
        }
        // It fires the Help menu's command.
        Button::command(LibraryCommand::CheckForUpdates).label(words.check_title.clone()).variant(Variant::SECONDARY).show(ui);
        if let Some(url) = updates.whats_new() {
            Link::new(words.whats_new.clone()).url(url.to_owned()).show(ui);
        }
    });
    taken
}

/// How the last deletion went, in a line: how many files it deleted and how many stayed, or why it
/// was refused.
fn outcome_line(outcome: &Outcome, words: &LibraryWords, format: &Format) -> (Tone, String) {
    let (n, stayed) = (outcome.deleted as u64, outcome.failed.len() as u64);
    let deleted = if cfg!(windows) { &words.trash_done_windows } else { &words.trash_done };
    let deleted = deleted.text(n, &format.integer(n));
    match &outcome.refused {
        Some(why) => (Tone::Bad, why.clone()),
        None if stayed == 0 => (Tone::Good, deleted),
        None if n == 0 => (Tone::Warn, words.duplicates_stayed.text(stayed, &format.integer(stayed)).to_string()),
        None => (Tone::Warn, format!("{deleted} {}", words.duplicates_stayed.text(stayed, &format.integer(stayed)))),
    }
}

/// A file's `path`, wrapped wherever its line ends: a text of words is never narrower than its
/// longest one, and a path without spaces is one word.
fn path_line<'a>(path: &'a str, words: &LibraryWords) -> SelectableText<'a> {
    SelectableText::new(words.fact_file.clone(), path).multiline().role(TypeRole::Caption)
}

/// The heading of `group` on the Duplicates page, with the menu that ticks every file of the group
/// but one of each font. Returns what Tab stops at in it.
fn group_heading(ui: &mut Ui, group: Group, page: &DuplicatesPage, words: &LibraryWords, format: &Format) -> Option<FocusTarget> {
    use LibraryCommand as C;
    let (heading, name, fonts, commands) = match group {
        Group::Copies => (
            &words.duplicates_exact,
            &words.duplicates_tick_copies,
            page.copies.len(),
            [C::TickDuplicateCopies, C::TickAllButNewestCopy, C::TickAllButLargestCopy, C::TickAllButSmallestCopy],
        ),
        Group::Versions => (
            &words.duplicates_versions,
            &words.duplicates_tick_versions,
            page.versions.len(),
            [C::TickAllButOldestVersion, C::TickAllButNewestVersion, C::TickAllButLargestVersion, C::TickAllButSmallestVersion],
        ),
    };
    let labels = [&words.duplicates_oldest, &words.duplicates_newest, &words.duplicates_largest, &words.duplicates_smallest];
    let mut stop = None;
    Row::new().id_salt(group).wrap(true).gap(Gap::Item).show(ui, |ui, _| {
        Text::new(heading.fill(&[("n", format.integer(fonts as u64).as_str())])).role(TypeRole::Heading).show(ui);
        // Its name says which group it ticks; it paints the plain words.
        let opener = Button::new(name.clone())
            .painted(words.duplicates_tick_all_but.clone())
            .trailing_icon(IconId::new("chevron_down"))
            .variant(Variant::SECONDARY);
        let ctx = ui.ctx().clone();
        let (opener, stops) = focus::stops_in(&ctx, || opener.show(ui));
        stop = stops.first;
        Menu::new(name.clone()).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
            for (command, label) in commands.into_iter().zip(labels) {
                MenuItem::command(command).label(label.clone()).show(ui);
            }
        });
    });
    stop
}

/// What the last deletion left and why: the whole reason it was refused, and each file it could
/// not delete, under a heading.
fn left(ui: &mut Ui, outcome: &Outcome, words: &LibraryWords) {
    if let Some(why) = &outcome.refused {
        SelectableText::new(words.duplicates_page.clone(), why).multiline().tone(Tone::Bad).show(ui);
    }
    if outcome.failed.is_empty() {
        return;
    }
    Stack::new().id_salt("stayed").gap(Gap::Tight).show(ui, |ui, _| {
        Text::new(words.duplicates_stayed_files.clone()).role(TypeRole::Heading).show(ui);
        for (file, error) in &outcome.failed {
            let line = words.duplicates_failed.fill(&[("file", file.display().to_string().as_str()), ("error", error.as_str())]).to_string();
            SelectableText::new(words.fact_file.clone(), &line).multiline().tone(Tone::Warn).show(ui);
        }
    });
}

impl Pages<'_> {
    /// The Duplicates page: what it lists, the buttons that tick copies and delete the ticked
    /// ones, and beside Delete one line that says why the ticked ones can't be deleted, else how
    /// the last deletion went, else how much is listed; under them the list, which scrolls: each
    /// font with its copies, then what the last deletion left and why.
    ///
    /// Nothing the page says moves a row, so a click lands on the row it was aimed at: what stands
    /// over the rows keeps its height, and what grows with the files comes after them. Each font
    /// and copy has an id of its own, so the focus and a press stay with it as the list changes.
    fn duplicates_page(&mut self, ui: &mut Ui) {
        let words = self.words;
        let env = Env::of(ui);
        let (format, units, dates) = (env.format(), env.units(), env.dates());
        let height = env.tokens.size.control.sm;
        let walk = &mut *self.duplicates_walk;
        let Some(page) = &self.duplicates else {
            // The page was picked in this pass; the next one has read what it shows.
            ui.ctx().request_repaint();
            return;
        };
        let asks = &mut self.asks;
        let intro = if cfg!(windows) { &words.duplicates_intro_windows } else { &words.duplicates_intro };
        let undo = |ui: &mut Ui, asks: &mut Vec<LibraryAsk>| {
            if let Some(name) = &page.undo {
                let button = Button::command(LibraryCommand::UndoTrash).label(words.trash_undo.clone()).variant(Variant::SECONDARY);
                // The command takes back the latest move; here it is to take back this deletion's. A command
                // button's press shows in its clicks.
                if button.show(ui).clicks > 0 {
                    asks.push(LibraryAsk::UndoDeletion(name.clone()));
                }
            }
        };
        let list: Vec<(Group, &Duplicate)> = [(Group::Copies, &page.copies), (Group::Versions, &page.versions)]
            .into_iter()
            .flat_map(|(group, fonts)| fonts.iter().map(move |font| (group, font)))
            .collect();
        if list.is_empty() {
            Stack::new().show(ui, |ui, _| {
                Text::new(intro.clone()).shade(Shade::Muted).show(ui);
                Text::new(words.duplicates_none.clone()).show(ui);
                // The deletion that left no duplicates still says how it went.
                if let Some(outcome) = &page.outcome {
                    if outcome.refused.is_none() {
                        let (tone, line) = outcome_line(outcome, words, format);
                        Notice::new(tone, Label::from(line)).layout(NoticeLayout::Inline).show(ui);
                    }
                    undo(ui, asks);
                    left(ui, outcome, words);
                }
            });
            return;
        }
        let ticked = page.ticked.len() as u64;
        let (tone, line) = match (&page.keep_one, &page.outcome) {
            (Some(why), _) => (Some(Tone::Warn), why.clone()),
            (None, Some(outcome)) => {
                let (tone, line) = outcome_line(outcome, words, format);
                (Some(tone), line)
            }
            (None, None) => (None, page.summary(words, format)),
        };
        Stack::new().show(ui, |ui, _| {
            Text::new(intro.clone()).shade(Shade::Muted).show(ui);
            // The buttons fire the library's commands, which say when they are enabled.
            Button::command(LibraryCommand::UntickDuplicateCopies).label(words.duplicates_untick.clone()).variant(Variant::SECONDARY).show(ui);
            Row::new().fill_width().gap(Gap::Item).show(ui, |ui, _| {
                let delete = words.duplicates_delete.text(ticked, &format.integer(ticked));
                Button::command(LibraryCommand::DeleteDuplicateCopies).label(delete).variant(Variant::DANGER).show(ui);
                undo(ui, asks);
                // Cut where it doesn't fit, it shows whole in its tooltip.
                let line = Text::new(Label::from(line.clone())).elide(Elide::End);
                match tone {
                    Some(tone) => line.tone(tone).show(ui),
                    None => line.show(ui),
                };
            });
        });
        // In a stack of its own, whose top is where the list starts.
        Stack::new().fill_width().show(ui, |ui, _| {
            // What the window shows of the page from here down, in the run that measures the page
            // too: the page then fits the window, and only the list scrolls.
            let shown = view_room(ui, &Env::of(ui), Axis::Y).unwrap_or(0.0);
            let room = (shown - PAGE_FOOT).max(LEAST_LIST);
            let view = Stack::new().fill().room_height(room).scroll(Scroll::vertical()).label(words.duplicates_page.clone());
            view.show(ui, |ui, _| {
                let focus = ui.ctx().memory(|memory| memory.focused()).and_then(|id| ui.ctx().read_response(id)).map(|focus| focus.rect);
                let (mut focused, mut drawn) = (None, Vec::new());
                let (mut copies, mut on_path) = (Vec::new(), None);
                // Out of view a font takes the room it had, or about what it needs, and is not drawn.
                // The first font of a group has the group's heading over it.
                let first = |at: usize| at == 0 || at == page.copies.len();
                let about = |at: usize, font: &Duplicate| height * (1 + 2 * font.copies.len() + if first(at) { 2 } else { 0 }) as f32;
                let (ask_block, ask_font) = walk.ask();
                for (block, some) in list.chunks(LIST_BLOCK).enumerate() {
                    let tall = (block * LIST_BLOCK..).zip(some).map(|(at, (_, font))| about(at, font)).sum();
                    Lazy::new(("block", block), tall).reveal(ask_block == Some(block)).show(ui, |ui| {
                        Stack::new().id_salt(("block", block)).show(ui, |ui, _| {
                            for (at, &(group, duplicate)) in (block * LIST_BLOCK..).zip(some) {
                                let id = (group, duplicate.id);
                                Lazy::new(id, about(at, duplicate)).reveal(ask_font == Some(at)).show(ui, |ui| {
                                    Stack::new().id_salt(id).gap(Gap::Tight).show(ui, |ui, _| {
                                        // Tab comes to the group's menu before the group's first copy.
                                        let mut menu = first(at).then(|| group_heading(ui, group, page, words, format)).flatten();
                                        Text::new(Label::from(duplicate.name.clone())).role(TypeRole::BodyStrong).show(ui);
                                        for copy in &duplicate.copies {
                                            let folder = copy
                                                .path
                                                .parent()
                                                .and_then(|folder| folder.file_name())
                                                .map_or_else(|| copy.path.display().to_string(), |name| name.to_string_lossy().into_owned());
                                            let path = copy.path.display().to_string();
                                            // What follows the number, such as how the file was built, would fill the row.
                                            let number = |version: &str| version_number(version.split(';').next().unwrap_or_default());
                                            let version = copy.version.as_deref().filter(|_| group == Group::Versions).map(number);
                                            let mut facts: Vec<String> = version
                                                .filter(|version| !version.is_empty())
                                                .map(|version| words.about_version.fill(&[("version", version.as_str())]).to_string())
                                                .into_iter()
                                                .collect();
                                            facts.push(units.file_size(copy.stamp.len));
                                            facts.extend(copy.modified.map(|secs| {
                                                let date = dates.format(DateTime::from_unix(secs, TimeZone::Local), DateStyle::DATE);
                                                words.duplicates_changed.fill(&[("date", date.as_str())]).to_string()
                                            }));
                                            let facts = facts.join(" · ");
                                            Stack::new().id_salt(copy.path.as_path()).gap(Gap::None).show(ui, |ui, _| {
                                                Row::new().wrap(true).gap(Gap::Item).show(ui, |ui, _| {
                                                    let mut on = page.ticked.contains(&copy.path);
                                                    let was = on;
                                                    let tick = Checkbox::new(Bind::bound(&mut on))
                                                        .label(Label::from(folder.clone()))
                                                        .description(path.clone());
                                                    let ctx = ui.ctx().clone();
                                                    let (_, tick) = focus::stops_in(&ctx, || tick.show(ui));
                                                    if on != was {
                                                        asks.push(LibraryAsk::Tick(copy.path.clone(), on));
                                                    }
                                                    Text::new(Label::from(facts.clone())).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                                                    // Its name says which file it shows; it paints the plain verb.
                                                    let name = words.duplicates_show_named.fill(&[("file", path.as_str())]);
                                                    let show = Button::new(Label::from(name.to_string()))
                                                        .painted(words.duplicates_show.clone())
                                                        .variant(Variant::GHOST);
                                                    let (shown, show) = focus::stops_in(&ctx, || show.show(ui));
                                                    if shown.clicked() {
                                                        asks.push(LibraryAsk::Reveal(copy.path.clone()));
                                                    }
                                                    let first = menu.take().or(tick.first);
                                                    copies.push(Stops { font: at, path: copy.path.clone(), first, show: show.first });
                                                });
                                                let ctx = ui.ctx().clone();
                                                let line = path_line(&path, words).shade(Shade::Muted);
                                                if focus::stops_in(&ctx, || line.show(ui)).1.focused {
                                                    on_path = Some((at, copy.path.as_path()));
                                                }
                                            });
                                        }
                                    });
                                    drawn.push(at);
                                    if focus.is_some_and(|focus| ui.min_rect().contains(focus.center())) {
                                        focused = Some(at);
                                    }
                                });
                            }
                        })
                    });
                }
                // A run that only measures the page draws nothing and leaves that for the run after it.
                if !ui.is_sizing_pass() && !measure::active(ui.ctx()) {
                    let pointer = ui.input(|input| input.pointer.any_down() || input.pointer.any_released());
                    let gone_on = walk.go_on(ui.ctx(), &copies, on_path, pointer, list.len());
                    walk.follow(ui.ctx(), focused, &drawn, list.len(), pointer, gone_on);
                }
                if let Some(outcome) = &page.outcome {
                    left(ui, outcome, words);
                }
            });
        });
    }

    /// The confirmation of the deletion, in the settings window: what is deleted, file by file,
    /// that it goes to the trash, and, with versions `lost` ([`Library::lost_versions`]), that no
    /// other file has them. Cancel closes it; the delete button waits a moment before it takes a
    /// press, so a double click on the page's button doesn't confirm it.
    fn confirm_delete(&mut self, ui: &mut Ui, ticked: &Ticks, lost: (bool, u64)) {
        let words = self.words;
        let env = Env::of(ui);
        let format = env.format();
        let cancel = env.words::<CommonWords>().cancel.clone();
        let paths: Vec<&PathBuf> = ticked.iter().collect();
        let n = paths.len() as u64;
        let height = env.tokens.size.control.sm;
        let shown = format.integer(n);
        let mut open = true;
        let warning = if cfg!(windows) { &words.duplicates_confirm_warning_windows } else { &words.duplicates_confirm_warning };
        let out = Dialog::new(words.duplicates_confirm_title.clone())
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .close_on_enter(false)
            .buttons([
                FooterButton::new(words.duplicates_confirm_yes.text(n, &shown), DialogRole::Destructive).armed_after(CONFIRM_ARMED_AFTER),
                FooterButton::new(cancel, DialogRole::Cancel),
            ])
            .show(ui, |ui, _| {
                Stack::new().fill().scroll(Scroll::vertical()).show(ui, |ui, _| {
                    Text::new(words.duplicates_confirm_question.text(n, &shown)).role(TypeRole::Heading).show(ui);
                    Text::new(words.duplicates_confirm_from.text(n, &shown)).show(ui);
                    Stack::new().gap(Gap::None).show(ui, |ui, _| {
                        for (at, some) in paths.chunks(CONFIRM_GROUP).enumerate() {
                            Lazy::new(("confirmed", at), some.len() as f32 * height).show(ui, |ui| {
                                Stack::new().gap(Gap::None).show(ui, |ui, _| {
                                    for path in some {
                                        path_line(&path.display().to_string(), words).show(ui);
                                    }
                                });
                            });
                        }
                    });
                    let (versions, active) = lost;
                    if versions {
                        Notice::new(Tone::Warn, words.duplicates_confirm_versions.clone()).layout(NoticeLayout::Inline).show(ui);
                    }
                    if active > 0 {
                        Text::new(words.duplicates_confirm_active.text(active, &format.integer(active))).tone(Tone::Warn).show(ui);
                    }
                    Text::new(warning.clone()).show(ui);
                });
            });
        if out.output.closed.is_some() || !open {
            self.asks.push(LibraryAsk::CloseConfirmation);
            if out.output.picked == Some(0) {
                self.asks.push(LibraryAsk::Delete(ticked.iter().cloned().collect()));
            }
        }
    }

    /// The library folders, each with its Remove button, and Add Folder under them.
    fn folders(&mut self, ui: &mut Ui) {
        let words = self.words;
        let page = &self.library;
        let asks = &mut self.asks;
        let read_only = |button| writable(button, page.read_only, words);
        Field::new(words.folders.clone()).id_salt("library.folders").help(Help::Text(words.library_folders_help.clone())).show(ui, |ui, _| {
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                if page.folders.is_empty() {
                    Text::new(words.library_no_folders.clone()).shade(Shade::Muted).show(ui);
                }
                for (id, path) in &page.folders {
                    let shown = path.display().to_string();
                    Row::new().wrap(true).gap(Gap::Item).show(ui, |ui, _| {
                        Text::new(Label::from(shown.clone())).show(ui);
                        // Its name says which folder it removes; it paints the plain verb.
                        let name = words.library_remove_named.fill(&[("folder", &shown)]);
                        if read_only(Button::new(name).painted(words.remove.clone()).variant(Variant::SECONDARY)).show(ui).clicked() {
                            asks.push(LibraryAsk::Remove(*id));
                        }
                    });
                }
                if read_only(Button::new(words.add_folder.clone())).show(ui).clicked() {
                    asks.push(LibraryAsk::AddFolder);
                }
            });
        });
    }

    /// The standard folder, or none, with Choose and Clear.
    fn standard(&mut self, ui: &mut Ui) {
        let words = self.words;
        let standard = self.library.standard.clone();
        let own = self.library.import_folder.clone().filter(|_| standard.is_none());
        let asks = &mut self.asks;
        let help = Help::Text(words.standard_folder_help.clone());
        Field::new(words.standard_folder.clone()).id_salt("library.standard").help(help).show(ui, |ui, _| {
            Row::new().wrap(true).gap(Gap::Item).show(ui, |ui, _| {
                match (&standard, &own) {
                    (Some(path), _) => Text::new(Label::from(path.display().to_string())).show(ui),
                    (None, Some(path)) => {
                        Text::new(Label::from(path.display().to_string())).show(ui);
                        Text::new(words.standard_folder_default.clone()).shade(Shade::Muted).show(ui)
                    }
                    (None, None) => Text::new(words.standard_folder_none.clone()).shade(Shade::Muted).show(ui),
                };
                if Button::new(words.standard_folder_choose.clone()).variant(Variant::SECONDARY).show(ui).clicked() {
                    asks.push(LibraryAsk::ChooseStandard);
                }
                if Button::new(words.standard_folder_clear.clone()).variant(Variant::SECONDARY).enabled(standard.is_some()).show(ui).clicked() {
                    asks.push(LibraryAsk::ClearStandard);
                }
            });
        });
    }

    /// The Advanced section: the preview server field, and why it can't be used or changed.
    fn server(&mut self, ui: &mut Ui) {
        let words = self.words;
        let online = &mut *self.online;
        let store = &mut *self.store;
        let Some(read) = &online.read else { return };
        let from_env = read.env_sets_it();
        let unusable_env = read.env.clone().filter(|_| read.source != PreviewServiceSource::Env);
        let no_server = read.source == PreviewServiceSource::None && !from_env;
        // While the default is in effect the help line names its address; the field stays empty.
        let help = match (read.source, &read.service) {
            (PreviewServiceSource::Default, Some(address)) => Label::from(words.online_server_help_default.fill(&[("address", address.as_str())])),
            _ => words.online_server_help.clone(),
        };
        let mut open = online.advanced;
        let mut landed = false;
        Section::new(words.online_advanced.clone()).open(Bind::bound(&mut open)).show(ui, |ui, _| {
            let before = online.typed.clone();
            let help = Help::Text(help.clone());
            // Its label sits above it: a label beside it would join the page's label column only
            // while the section is open, and move the checkboxes above with it.
            let field = Field::new(words.online_server.clone()).id_salt("online.server").layout(FieldLayout::Above);
            field.enabled(!from_env).help(help).show(ui, |ui, _| {
                landed = TextField::new(words.online_server.clone(), Bind::bound(&mut online.typed))
                    .width_chars(ADDRESS_CHARS)
                    .show(ui)
                    .events
                    .landed()
                    .is_some();
            });
            if online.typed != before {
                online.error = None;
            }
            if let Some(error) = &online.error {
                Notice::new(Tone::Bad, error.clone()).layout(NoticeLayout::Inline).show(ui);
            } else if let Some(address) = &unusable_env {
                let text = words.online_server_env_unusable.fill(&[("name", PREVIEW_SERVICE_ENV), ("address", address.trim())]);
                Notice::new(Tone::Warn, text).layout(NoticeLayout::Inline).show(ui);
            } else if from_env {
                Notice::new(Tone::Info, words.online_server_env.fill(&[("name", PREVIEW_SERVICE_ENV)])).layout(NoticeLayout::Inline).show(ui);
            } else if no_server {
                Notice::new(Tone::Warn, words.online_server_none.clone()).layout(NoticeLayout::Inline).show(ui);
            }
        });
        online.advanced = open;
        if landed && !from_env {
            online.apply_server(store, words);
        }
    }
}

/// `button` off, saying why, while the user data is read-only.
fn writable<'b>(button: Button<'b>, read_only: bool, words: &LibraryWords) -> Button<'b> {
    if read_only { button.enabled(false).tooltip(words.marks_read_only.clone()) } else { button }
}

impl PreferencesDraft for Pages<'_> {
    fn differs(&self) -> bool {
        false
    }

    fn apply(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn cancel(&mut self) {}
}

/// Shows the settings window while it is open, over the app's `settings`, the suite's `look`, the
/// font `store` and the interface `language`, which it chooses through its command, as the menus
/// do.
pub fn show(
    ui: &mut Ui,
    library: &mut Library,
    settings: &SharedSettings<Prefs>,
    look: &mut SuiteLook,
    store: &mut dyn OnlineStore,
    language: &Language,
) {
    let window = &mut library.activation_ui.settings;
    // A theme imported while the Appearance group showed goes where the group's changes go.
    if look.commit_imported(window.appearance_target) {
        window.open_on(APPEARANCE);
    }
    if !window.open {
        look.preview(None);
        return;
    }
    if window.online.read.is_none() {
        window.online.read(store.installer());
    }
    window.startup.read();
    let words = Env::of(ui).words::<LibraryWords>().clone();
    let language_words = Env::of(ui).words::<LanguageLabels>();
    let languages = language.options(language_words.automatic.as_str());
    let quit = settings.lock().get().activation.deactivate_on_quit;
    let refused = library.activation.state().refused.is_some();
    let page = LibraryPage::of(library, settings);
    // Read only for the page that shows, or that a search may show in place of the picked one.
    let state = &library.activation_ui.settings.state;
    let duplicates = (state.selected == DUPLICATES || !state.search.is_empty()).then(|| DuplicatesPage::of(library, &words));
    let window = &mut library.activation_ui.settings;
    let mut pages = Pages {
        look: &mut *look,
        words: &words,
        settings,
        quit,
        refused,
        online: &mut window.online,
        store,
        deactivate: false,
        library: page,
        import: settings.lock().get().import.clone(),
        asks: Vec::new(),
        startup: &mut window.startup,
        duplicates_walk: &mut window.duplicates_walk,
        duplicates,
        updates: &library.updates,
        update: None,
        language,
        language_words,
        languages,
        chosen_language: None,
        appearance_target: window.appearance_target,
        appearance_shown: false,
    };
    let shown = PreferencesWindow::new(Bind::bound(&mut window.state))
        .title(words.act_settings_title.clone())
        .mode(PreferencesMode::Live)
        .layout(PreferencesLayout::Paged)
        .size(vec2(SIZE.0, SIZE.1))
        .remember(SaveKey::new("fontcraft.settings"))
        .automation_key("settings")
        .show(ui, &mut pages);
    let (deactivate, asks, update) = (pages.deactivate, pages.asks, pages.update);
    let (target, group_shown) = (pages.appearance_target, pages.appearance_shown);
    if let Some(code) = pages.chosen_language {
        commands::fire(ui.ctx(), language::command(&code), FireSource::Pointer);
    }
    // While the group shows, the follow previews its draft, which holds only the target: that sends the imports there.
    let preview = (group_shown && shown.closed.is_none()).then(|| AppearanceDraft { target, ..AppearanceDraft::default() });
    look.preview(preview.as_ref());
    if deactivate {
        library.deactivate_all();
    }
    if let Some(offer) = update {
        library.updates.take(offer);
        ui.ctx().request_repaint();
    }
    for ask in asks {
        ask.carry_out(library);
    }
    let window = &mut library.activation_ui.settings;
    window.appearance_target = target;
    // The last deletion's result and the confirmation stay only while the Duplicates page shows.
    if shown.closed.is_some() || window.state.selected != DUPLICATES {
        library.duplicates.outcome = None;
        library.duplicates.confirming = false;
    }
    if shown.closed.is_some() {
        window.open = false;
        // The next opening reads the store again: another app may change it meanwhile.
        window.online = Online::default();
        window.startup = StartupPage::default();
        window.appearance_target = Target::default();
    }
}
