//! The bars of the library: the view bar over the families (the filter column's switch, the
//! layout and compare mode), with a chip for each filter set and Clear All under it while a
//! filter is set, and the selection bar under those while two or more families are selected; and
//! the bottom bar across the bottom of the window, one line of the status (the counts) and the
//! sample bar (the sample text, its presets, the sample size, and the samples' alignment and
//! colours), which the user can make taller. The bars over the families are compact, their
//! controls at the small size, so the families get the room.

use craft::behavior::Axis;
use craft::behavior::dock::SplitSize;
use craft::behavior::{Flow, IconId};
use craft::egui::{Context, Id, Rect, Ui, pos2, vec2};
use craft::i18n::{Direction, Format};
use craft::settings::SharedSettings;
use craft::theme::Variant;
use craft::theme::variant::{Emphasis, Tone};
use craft::ui::bars::{Bar, BarKind, StatusMessage};
use craft::ui::buttons::{Button, IconButton, Link, ToggleButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{
    Bind, Entry, Gap, PaneEdge, Politeness, Props as _, ShellPane, Show as _, ShowContainer as _, SizeLimits, Sizing, TooltipSpec, Trigger, announce,
    clicked,
};
use craft::ui::display::{Badge, Divider, Elide, Progress, Shade, Text};
use craft::ui::docking::SplitArea;
use craft::ui::docking::SplitFramesCx as _;
use craft::ui::docking::tree::FrameRules;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::runtime::commands::FireSource;
use craft::ui::runtime::env::{Env, Label, UnitKind};
use craft::ui::runtime::focus::{self, FocusRequest, FocusTarget};
use craft::ui::runtime::measure;
use craft::ui::shell::ShellRegion;
use craft::ui::style::SurfaceKind;
use craft::ui::text::{ChipWords, NumberField, TextField};
use craft::ui::value_drag::Slider;
use craft_font_library::Grouping;

use super::commands::{LibraryCommand, Reach};
use super::marks_ui::{self, Request};
use super::samples::RightToLeft;
use super::view::{SIZES, faces_of, families_id};
use super::{Action, Library, Place, samples};
use crate::prefs::{Layout, LibraryView, Prefs, SAMPLE_CHARS, SampleAlign};
use crate::words::LibraryWords;

/// Shows the view bar over the families, the filter chips and the selection bar under it.
pub fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let view = &mut library.view;
    Bar::new(words.toolbar.clone(), BarKind::Tool).compact().tab_stops().gap(Gap::Item).wrap().show(ui, |ui, _| {
        ToggleButton::command(LibraryCommand::ToggleFilters).icon(IconId::new("funnel")).icon_only().show(ui);
        let layouts = [
            Entry::new(Layout::List, words.layout_list.clone()).icon(IconId::new("list")),
            Entry::new(Layout::Tiles, words.layout_tiles.clone()).icon(IconId::new("grid")),
        ];
        Segmented::new(words.layout.clone(), Bind::bound(&mut view.layout), &layouts).show(ui);
        ToggleButton::command(LibraryCommand::Compare).icon(IconId::new("font_similar")).show(ui);
    });
    filter_chips(ui, library, words);
    selection_bar(ui, library, words);
}

/// The chips of the filters set ([`chip_bar`]), each a soft accent badge whose end holds the button that takes its
/// choice out; nothing while no filter is set. Focus moves to the families when the row goes.
fn filter_chips(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    if !library.view.filtered() {
        return;
    }
    let chosen = super::filters::chosen(library, words);
    let chips = chip_bar(ui, &chosen, words);
    if let Some(at) = chips.removed {
        chosen[at].0.remove(&mut library.view.filters);
    }
    if chips.clear {
        library.clear_filters();
    }
    if !library.view.filtered() {
        focus::request(ui.ctx(), FocusTarget::Id(families_id()));
    }
}

/// What the user pressed in a [`chip_bar`].
pub(crate) struct Chips {
    /// The choice, by position, whose chip was taken out.
    pub removed: Option<usize>,
    /// Clear All was pressed.
    pub clear: bool,
}

/// The chips of `chosen`, each a choice and its name, then Clear All. Focus moves from a chip's button that goes to
/// the next one, or to Clear All after the last.
pub(crate) fn chip_bar<T: std::fmt::Debug>(ui: &mut Ui, chosen: &[(T, Label)], words: &LibraryWords) -> Chips {
    let chip_words = Env::of(ui).words::<ChipWords>().clone();
    let rtl = Env::of(ui).direction == Direction::Rtl;
    let mut removed = None;
    let mut clear = false;
    Bar::new(words.filter_chips.clone(), BarKind::Tool).compact().tab_stops().gap(Gap::Item).wrap().show(ui, |ui, _| {
        for (at, (choice, name)) in chosen.iter().enumerate() {
            let pill = Badge::new(name.clone()).variant(Variant::look(Emphasis::Soft, Tone::Accent)).end_mark().show(ui).rect;
            // The badge keeps a square as high as itself at its end for the remove button.
            let (mark, _) = Flow::new(pill, rtl).take_end(pill.height());
            let remove = IconButton::new(IconId::new("close"))
                .label(chip_words.remove.fill(&[("name", name.as_str())]))
                .id_salt(("filter-chip", format!("{choice:?}")));
            let remove = if removed.is_some_and(|gone| gone + 1 == at) { remove.request_focus(FocusRequest::Take) } else { remove };
            if remove.show_at(ui, mark).clicked() {
                removed = Some(at);
            }
        }
        let all = Link::new(words.clear_all.clone());
        let all = if removed.is_some_and(|gone| gone + 1 == chosen.len()) { all.request_focus(FocusRequest::Take) } else { all };
        clear = clicked(&all.show(ui));
    });
    Chips { removed, clear }
}

/// The parts of the window's body: the panes, and the bottom bar under them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    Panes,
    Bar,
}

/// The window's body: `panes` over the bottom bar, which runs across the whole width of the
/// window on every place, so the sample text and size are one for the library and the online fonts. Its top edge is a divider the
/// user drags, or moves with the arrow keys, to make the bar taller; the height is saved in
/// `settings`, and a double click on the divider sets one line back. `library` finds the library
/// in `state`.
pub fn over_bottom_bar<S>(
    ui: &mut Ui,
    settings: &SharedSettings<Prefs>,
    state: &mut S,
    library: fn(&mut S) -> &mut Library,
    mut panes: impl FnMut(&mut Ui, &mut S),
) {
    let env = Env::of(ui);
    let words = env.words::<LibraryWords>().clone();
    // The split makes no frame smaller than a pane's least extent, so the bar's line is at least
    // that tall and its controls sit in the middle of the whole frame.
    let line = env.tokens.size.bar.options.max(env.tokens.size.pane.least);
    let rect = ui.available_rect_before_wrap();
    let prefs = settings.lock().get().sample_bar.clone();

    // The panes keep at least half the body.
    let most = (rect.height() / 2.0).max(line);
    let limits = move |part: &Part| match part {
        Part::Bar => SizeLimits::new(vec2(0.0, line), vec2(SizeLimits::BOUND, most)),
        Part::Panes => SizeLimits::at_least(vec2(0.0, 0.0)),
    };
    let stripless = |_: &Part| true;
    let rules = FrameRules::new(&limits).stripless(&stripless);
    let height = prefs.height.unwrap_or(line).clamp(line, most);
    let revision = (u128::from(line.to_bits()) << 32) | u128::from(most.to_bits());
    let area = SplitArea::pair(words.panes.clone(), Axis::Y, (Part::Panes, Part::Bar), SplitSize::FixedSecond(height), rules, revision)
        .divider_label(words.resize_sample_bar.clone())
        .show(ui, |ui, cx| {
            for (part, rect) in cx.group_frames::<Part>() {
                match part {
                    Part::Panes => {
                        Stack::new().sizing(Sizing::Fill).show_at(ui, rect, |ui, _| panes(ui, state));
                    }
                    Part::Bar => {
                        let pane = ShellPane::new("bottom").edge(PaneEdge::Bottom).extent(rect.height()).at(rect);
                        ShellRegion::pane(pane)
                            .surface(SurfaceKind::Chrome)
                            .label(words.bottom_bar.clone())
                            .show(ui, |ui, _| bottom_bar(ui, rect, line, library(state), &words));
                    }
                }
            }
        });
    let mut saved = None;
    for event in area.output.pair_size() {
        if let Some(SplitSize::FixedSecond(dragged)) = event.value() {
            // Dragged back to one line, the bar is one line again.
            saved = Some((*dragged > taller_than(line, &env)).then_some(dragged.min(most)));
        }
    }
    if area.output.reset.is_some() {
        saved = Some(None);
    }
    if let Some(height) = saved {
        settings.lock().update(|prefs| prefs.sample_bar.height = height);
    }
}

/// The height past which the bottom bar is taller than its line of `line`: half a control more,
/// so a drag that ends near one line sets one line back.
fn taller_than(line: f32, env: &Env) -> f32 {
    line + env.tokens.size.control.md / 2.0
}

/// The bottom bar in `rect`, whose last `line` of height is its bottom line: the status of the
/// library's places, the sample text every family shows, the Samples menu of preset texts, the
/// sample size and its reset, and the samples' alignment and colours. On a line too short for them the size's slider leaves first, whole. In a bar taller than
/// one line the sample text is a field of several lines that takes the extra height; the rest
/// stays on the bottom line.
fn bottom_bar(ui: &mut Ui, rect: Rect, line: f32, library: &mut Library, words: &LibraryWords) {
    let status = matches!(library.place, Place::Library(_)).then(|| status(library, words, Env::of(ui).format()));
    if let Some(status) = &status {
        status.announce(ui.ctx());
    }
    let env = Env::of(ui);
    let control = env.tokens.size.control.md;
    let tall = rect.height() > taller_than(line, &env);
    let bottom = Rect::from_min_max(pos2(rect.left(), rect.bottom() - line), rect.max);
    // A field of several lines keeps the bottom line's margins above and below it.
    let margin = ((line - control) / 2.0).max(0.0);
    let mut picked = None;
    let view = &mut library.view;
    Bar::new(words.sample_bar.clone(), BarKind::Tool).tab_stops().gap(Gap::Item).show_at(ui, bottom, |ui, _| {
        if let Some(status) = &status {
            // On a short line the status leaves after the slider, so the field keeps its room.
            Row::new().fit_rank(1).show(ui, |ui, _| status.show(ui));
        }
        let placeholder = words.type_to_preview.clone();
        if tall {
            Row::new().fill_width().show(ui, |ui, _| {
                let slot = ui.max_rect();
                let column = Rect::from_min_max(pos2(slot.left(), rect.top() + margin), pos2(slot.right(), bottom.bottom() - margin));
                ui.set_clip_rect(column.union(ui.clip_rect()));
                TextField::new(words.sample.clone(), Bind::bound(&mut view.sample))
                    .placeholder(placeholder.clone())
                    .limit(SAMPLE_CHARS)
                    .wraps()
                    .sizing(Sizing::Fill)
                    .show_at(ui, column);
            });
        } else {
            TextField::new(words.sample.clone(), Bind::bound(&mut view.sample))
                .placeholder(placeholder)
                .limit(SAMPLE_CHARS)
                .sizing(Sizing::FillWidth)
                .show(ui);
        }
        picked = samples_menu(ui, words);
        size_controls(ui, words, view);
        sample_controls(ui, words, view);
    });
    if let Some(text) = picked {
        library.view.sample = text;
    }
}

/// What the status part of the bottom bar says: how many families show, hide and are selected,
/// how far an export or the activation of many fonts has come, or how far the library has read its
/// folders.
struct Status {
    text: String,
    /// The share done while the library reads its folders, an export runs or many fonts are
    /// activated or deactivated; `Some(None)` while it can't tell.
    progress: Option<Option<f32>>,
    /// The widest counts the library can show, whose width the status keeps whatever it says, so
    /// the sample field after it stays put while the counts, the selection or the progress change.
    room: String,
}

impl Status {
    /// Shows the status at the start of the bottom line, as wide as its `room`: a text longer
    /// than that ends in an ellipsis and shows whole on hover. Progress shows its bar under the
    /// text, inside the same width.
    fn show(&self, ui: &mut Ui) {
        let text = |shade| Text::new(self.text.clone()).shade(shade).elide(Elide::End).sample(self.room.clone());
        match self.progress {
            Some(fraction) => {
                Stack::new().gap(Gap::None).show(ui, |ui, _| {
                    text(Shade::Muted).show(ui);
                    let bar = fraction.map_or_else(Progress::indeterminate, Progress::new);
                    bar.label(self.text.clone()).show(ui);
                });
            }
            None => {
                text(Shade::Faint).show(ui);
            }
        }
    }

    /// Announces the counts when they change, as a status bar's live region does; the reading
    /// progress is not announced at each step. A run that only measures the bar announces nothing, and
    /// leaves the change for the run after it.
    fn announce(&self, ctx: &Context) {
        if self.progress.is_some() || measure::active(ctx) {
            return;
        }
        let id = Id::unique("library-status-announced");
        let last = ctx.data_mut(|data| {
            let last = data.get_temp::<String>(id);
            data.insert_temp(id, self.text.clone());
            last
        });
        if last.is_some_and(|last| last != self.text) {
            announce(ctx, self.text.clone(), Politeness::Polite);
        }
    }
}

/// The status of the library's place: its counts, or how far what is under way has come.
fn status(library: &mut Library, words: &LibraryWords, format: &Format) -> Status {
    let progress = library.status().progress;
    let exporting = super::export::progress(library, words, format);
    let activating = activating(library, words, format);
    let rescanning = rescanning(library, words);
    let busy = progress.is_some() || exporting.is_some() || activating.is_some() || rescanning;
    let (text, fraction) = match (exporting.or(activating), progress) {
        (Some(shown), _) => shown,
        (None, Some(p)) => {
            let (done, total) = (format.integer(p.done as u64), format.integer(p.total as u64));
            let text = words.reading.fill(&[("done", &done), ("total", &total)]).to_string();
            (text, (p.total > 0).then_some(p.done as f32 / p.total as f32))
        }
        (None, None) if rescanning => (words.rescanning.as_str().to_owned(), None),
        (None, None) => (counts(library, words, format), None),
    };
    Status { text, progress: busy.then_some(fraction), room: widest_counts(library, words, format) }
}

/// How far the activation or deactivation of many fonts has come. Its start is announced, as the
/// status bar announces nothing while it shows progress; its result is announced on its own. A run
/// that only measures the bar leaves that for the run after it.
fn activating(library: &mut Library, words: &LibraryWords, format: &Format) -> Option<(String, Option<f32>)> {
    let underway = library.activation.underway();
    if !measure::active(&library.repaint) {
        let said = underway.map(|underway| underway.activate);
        if let Some(activate) = said
            && library.underway_said != said
        {
            let start = if activate { &words.activating } else { &words.deactivating };
            announce(&library.repaint, start.as_str().to_owned(), Politeness::Polite);
        }
        library.underway_said = said;
    }
    let underway = underway?;
    let Some((done, total)) = underway.counts else {
        let text = if underway.activate { &words.activating } else { &words.deactivating };
        return Some((text.as_str().to_owned(), None));
    };
    let template = if underway.activate { &words.activating_count } else { &words.deactivating_count };
    let text = template.fill(&[("done", &format.integer(done as u64)), ("total", &format.integer(total as u64))]).to_string();
    Some((text, Some(done as f32 / total as f32)))
}

/// Whether Rescan Folders runs, for the status bar to say so. Its start and end are announced,
/// as the status bar announces nothing while it shows progress; when it ends, the status bar shows
/// the counts again. A run that only measures the bar leaves both for the run after it.
fn rescanning(library: &mut Library, words: &LibraryWords) -> bool {
    if library.rescan_shown.is_none() {
        return false;
    }
    let running = library.rescan_running();
    if measure::active(&library.repaint) {
        return running;
    }
    if running {
        if !library.rescan_said {
            library.rescan_said = true;
            announce(&library.repaint, words.rescanning.as_str().to_owned(), Politeness::Polite);
        }
        return true;
    }
    library.rescan_shown = None;
    announce(&library.repaint, words.rescanned.as_str().to_owned(), Politeness::Polite);
    false
}

/// The widest counts the library can show: every family shown of every family, every family
/// hidden when the library has symbol, maths or emoji fonts to hide, and every family selected.
/// Its width changes only when the library's size does.
fn widest_counts(library: &Library, words: &LibraryWords, format: &Format) -> String {
    let all = library.snapshot.families.len() as u64;
    let all_text = format.integer(all);
    let styles = library.snapshot.grouping == Grouping::Styles;
    let entries = if styles { &words.shown_styles } else { &words.shown_families };
    let families = entries.text(all, &all_text);
    let mut text = words.shown_of.fill(&[("shown", &all_text), ("families", &families)]).to_string();
    if !library.view.show_non_text && library.snapshot.families.iter().any(|family| !family.category.is_text()) {
        text.push_str(words.detail_join.as_str());
        text.push_str(&words.hidden_families.text(all, &all_text));
    }
    text.push_str(words.detail_join.as_str());
    text.push_str(&words.selected_families.text(all, &all_text));
    text
}

/// How many families show of the place's, how many the view hides and how many are selected:
/// "8 of 412 families · 2 selected".
fn counts(library: &mut Library, words: &LibraryWords, format: &Format) -> String {
    let (shown, selected) = (library.shown.0 as u64, library.shown.1 as u64);
    let total = match &library.place {
        Place::Library(view) => library.query.counts(&library.snapshot, &library.marks).of(view).map(u64::from),
        Place::Catalogue { .. } | Place::Compare => None,
    };
    let styles = library.snapshot.grouping == Grouping::Styles && !matches!(library.place, Place::Catalogue { .. });
    let entries = if styles { &words.shown_styles } else { &words.shown_families };
    let mut text = match total {
        Some(total) if total > shown => {
            let families = entries.text(total, &format.integer(total));
            words.shown_of.fill(&[("shown", &format.integer(shown)), ("families", &families)]).to_string()
        }
        _ => entries.text(shown, &format.integer(shown)).to_string(),
    };
    let hidden = library.hidden as u64;
    if hidden > 0 {
        text.push_str(words.detail_join.as_str());
        text.push_str(&words.hidden_families.text(hidden, &format.integer(hidden)));
    }
    if selected > 0 {
        text.push_str(words.detail_join.as_str());
        text.push_str(&words.selected_families.text(selected, &format.integer(selected)));
    }
    text
}

/// The Samples button and its menu of preset texts; returns the text picked this pass, empty for
/// each family's own sample.
fn samples_menu(ui: &mut Ui, words: &LibraryWords) -> Option<String> {
    let mut picked = None;
    let opener = Button::new(words.samples.clone()).trailing_icon(IconId::new("chevron_down")).show(ui);
    Menu::new(words.samples.clone()).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
        // A sentence is its own name: it is the sample, not words of the interface.
        for text in samples::SENTENCES {
            if MenuItem::new(Label::from(text)).show(ui).ran {
                picked = Some(text.to_owned());
            }
        }
        Divider::horizontal().show(ui);
        let sets =
            [(samples::UPPER_CASE, &words.upper_case), (samples::LOWER_CASE, &words.lower_case), (samples::NUMERALS, &words.numerals_punctuation)];
        for (text, label) in sets {
            if MenuItem::new(label.clone()).show(ui).ran {
                picked = Some(text.to_owned());
            }
        }
        Divider::horizontal().show(ui);
        Menu::submenu_row(ui, words.right_to_left.clone(), |ui, _| {
            for preset in RightToLeft::ALL {
                if MenuItem::new(words.right_to_left_name(preset)).show(ui).ran {
                    picked = Some(preset.text().to_owned());
                }
            }
        });
        Menu::submenu_row(ui, words.by_script.clone(), |ui, _| {
            for code in samples::SCRIPTS {
                if MenuItem::new(words.script_name(code)).show(ui).ran {
                    picked = samples::for_script(code).map(str::to_owned);
                }
            }
        });
        Divider::horizontal().show(ui);
        if MenuItem::new(words.sample_own.clone()).show(ui).ran {
            picked = Some(String::new());
        }
    });
    picked
}

/// The sample size as a slider and a number field, and Reset Preview.
fn size_controls(ui: &mut Ui, words: &LibraryWords, view: &mut LibraryView) {
    let mut size = f64::from(view.size);
    Row::new().fit_rank(0).show(ui, |ui, _| {
        Slider::new(Bind::bound(&mut size), SIZES).label(words.size.clone()).show(ui);
    });
    let mut value = Some(size);
    NumberField::new(words.size.clone(), Bind::bound(&mut value)).range(SIZES).unit_kind(UnitKind::Points).show(ui);
    if let Some(value) = value {
        size = value;
    }
    if size != f64::from(view.size) {
        view.size = size as f32;
    }
    IconButton::command(IconId::new("reset"), LibraryCommand::ResetPreview).show(ui);
}

/// The samples' alignment and colours, and the right-to-left switch at the bar's end.
fn sample_controls(ui: &mut Ui, words: &LibraryWords, view: &mut LibraryView) {
    align_select(ui, words, &mut view.align);
    ToggleButton::new(words.swap_colours.clone(), Bind::bound(&mut view.inverted)).icon(IconId::new("swap_horizontal")).icon_only().show(ui);
    ToggleButton::command(LibraryCommand::RightToLeft).label(words.rtl_switch.clone()).tooltip(words.rtl_switch_tip.clone()).show(ui);
}

/// The alignment select of the sample bar and the Test tab. The closed select shows the
/// alignment's icon alone; the list and the accessible value name it. Start and End draw the lines
/// at the reading start and end of the window's direction.
pub fn align_select(ui: &mut Ui, words: &LibraryWords, align: &mut SampleAlign) {
    let (start, end) = if Env::of(ui).direction == Direction::Rtl { ("align_right", "align_left") } else { ("align_left", "align_right") };
    let entry = |value, label: &Label, icon| Entry::new(value, label.clone()).icon(IconId::new(icon)).closed_label(Label::Empty);
    let aligns = [
        entry(SampleAlign::Start, &words.align_start, start),
        entry(SampleAlign::Centre, &words.align_centre, "align_center"),
        entry(SampleAlign::End, &words.align_end, end),
        entry(SampleAlign::JustifyStart, &words.align_justify_start, "align_justify"),
        entry(SampleAlign::JustifyCentre, &words.align_justify_centre, "align_justify"),
        entry(SampleAlign::JustifyEnd, &words.align_justify_end, "align_justify"),
    ];
    Select::new(words.align.clone(), Bind::bound(align), &aligns).look(SelectLook::Fitted).show(ui);
}

/// The bar of what the selection can do, shown while two or more families are selected.
fn selection_bar(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let count = library.selection.items.len();
    if count < 2 {
        return;
    }
    let env = Env::of(ui);
    let format = env.format();
    let n = count as u64;
    let shown = format.integer(n);
    let text = words.selected_families.text(n, &shown).to_string();
    let families = library.families();
    let faces = faces_of(families.snapshot(), &library.selection.items);
    let off = library.marks.read_only().is_some();
    let (collections, tags) = marks_ui::mark_names(library);
    // The commands' own state follows what their keys act on too, which is not always the selection.
    let installed = library.activation_reach(FireSource::Pointer) == Reach::Installed;
    let mut asks: Vec<Request> = Vec::new();
    let mut clear = false;
    Bar::new(words.selection_bar.clone(), BarKind::Tool).tab_stops().gap(Gap::Item).wrap().show(ui, |ui, _| {
        StatusMessage::new(text.clone()).show(ui);
        for command in [LibraryCommand::Activate, LibraryCommand::Deactivate] {
            let button = Button::command(command);
            let button = if installed {
                let why = words.installed_always.clone();
                button.enabled(false).tooltip(TooltipSpec::new(why.clone()).disabled_text(why))
            } else {
                button
            };
            button.show(ui);
        }
        let menus =
            [(&words.add_to_collection, &collections, true, &words.new_collection_dots), (&words.add_to_tag, &tags, false, &words.new_tag_dots)];
        for (label, marks, collection, new) in menus {
            let opener = Button::new(label.clone()).trailing_icon(IconId::new("chevron_down")).enabled(!off).show(ui);
            Menu::new(label.clone()).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
                marks_ui::add_rows(ui, marks, collection, new, &faces, &mut asks);
            });
        }
        clear = Button::new(words.clear_selection.clone()).show(ui).clicked();
    });
    for ask in asks {
        library.ask(Action::Marks(ask));
    }
    if clear {
        library.selection = Default::default();
    }
}
