//! The details pane beside the families: the family the selection leads with, its name in its own
//! face, one line of its styles, source and designer, its activation switch, its collections and
//! tags, its tabs, and under them the line of what the preview tabs apply.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use craft::behavior::press::MULTI_CLICK_TIME;
use craft::behavior::{ColumnWidth, IconId, Mixed, Selection, SelectionChange, keyed};
use craft::egui::{Context, Id, Ui};
use craft::i18n::{DateStyle, DateTime, TimeZone};
use craft::theme::variant::{Emphasis, Tone, Variant};
use craft::theme::{Rgba, over};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, CollectionEvent, Gap, Props as _, Show as _, ShowCollection as _, ShowContainer as _, Trigger};
use craft::ui::display::{Elide, Picture, PictureSize, Shade, Text};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::menu::Menu;
use craft::ui::primitives::{ContentPainterCx, IconSpec, TextRun};
use craft::ui::runtime::commands::{FireSource, fire};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::focus::{self, FocusRequest, FocusTarget};
use craft::ui::runtime::{frame, measure};
use craft::ui::sections::Section;
use craft::ui::style::{DataColor, StyleCx, TypeRole};
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::SelectableText;
use craft_font_activation::FaceState;
use craft_font_library::traits::script_codes;
use craft_font_library::{Check, FaceFlags, FaceRecord, Family, FamilyActivity, FamilyKey, FileEntry, Issue, Snapshot, View};

use super::activation::{Change, Target};
use super::also_in::AlsoIn;
use super::commands::LibraryCommand;
use super::copies::Standing;
use super::faces::{Sample, Shown, paint_name, sample_face};
use super::facts_cache::Facts;
use super::marks_ui::{self, Edit, Request};
use super::preview::Preview;
use super::{Action, Library, Place, styles, tabs};
use crate::prefs::DetailsTab;
use crate::scrolls;
use crate::words::LibraryWords;

/// What the details pane keeps between frames, and with it the rule of when it shows.
///
/// Two places have a pane about one family: a library view, about the family its selection leads
/// with, and the comparison's page, about its lead member. Each place has states of its own, so
/// nothing done in one changes the pane of the other:
///
/// - **No family**: the place has no lead. No pane.
/// - **Closed**: the user closed the pane on the lead (`closed_library`, `closed_comparison`). In a
///   library view it is closed too while the settings leave opening it to the user (`asked_only`)
///   and the user hasn't (`opened`).
/// - **Held back**: a click in the library just picked the lead (`held`). The pane shows once a
///   double click can no longer follow.
/// - **Open**: otherwise. With no room beside the families a library view shows it widened; the
///   comparison's page shows it once there is room.
///
/// While comparing, a library view's pane shows the comparison. The states stay underneath, and no
/// event but a new lead or a new grouping changes them.
///
/// What happens:
///
/// - **Another lead, or none**: the place forgets the family its pane was closed on. An emptied
///   selection also ends `opened`.
/// - **Show Details** (its key, the menu bar, automation): closes the pane when it is on screen,
///   else opens it and gives it the keys. While comparing it is off and does nothing.
/// - **Enter on a family, Show Details in a family's menu**: opens the pane and gives it the keys.
/// - **Close Details**: closes the pane; a widened one folds back beside the families instead. Its
///   key in the pane only takes the keys back to the families, and closes the pane from there. With
///   no pane on screen it is off and does nothing.
/// - **Another place, or compare mode**: changes no state.
/// - **Another grouping of the styles**: the closed and held families move to the entries the
///   selection and the comparison move to.
///
/// A pane that goes with the keys in it, or turns to the comparison or back from it, gives them to
/// the families, or to the comparison page's members, whatever took it away
/// ([`Library::fit_panes`]). When a control in the pane goes and takes the keys with it (`lost`), they
/// go to the pane's tab strip, to the members while comparing, or to the place's list where the pane
/// has neither. Keys asked for the pane (`focus`) are taken as it next shows, or not at all.
#[derive(Debug, Default)]
pub struct State {
    /// The family the user closed the library's pane on, while the selection leads with it.
    pub(crate) closed_library: Option<FamilyKey>,
    /// The member the user closed the comparison page's pane on, while it leads there.
    pub(crate) closed_comparison: Option<FamilyKey>,
    /// The family a click picked while the library's pane was closed, and the clock time the pane
    /// may show it: until then the pane stays closed, so a double click's second click lands where
    /// the first did.
    pub(crate) held: Option<(FamilyKey, f64)>,
    /// The activation line takes the keys as the pane shows. [`Library::fit_panes`] drops the wish
    /// in a frame that shows no family's details.
    pub(crate) focus: bool,
    /// The settings keep the library's pane closed until the user opens it. Read from the settings
    /// each frame.
    pub(crate) asked_only: bool,
    /// The user opened the library's pane, which then follows the selection until it is closed or
    /// the selection is emptied; what keeps it open while `asked_only`.
    pub(crate) opened: bool,
    /// The control in the pane that had the keys was not there in the last run on screen.
    lost: bool,
    /// The style, coordinates, features and text the preview tabs share.
    pub(crate) preview: Preview,
}

impl State {
    /// Whether the pane of `place` is open on `family`, the place's lead.
    pub(crate) fn open_on(&self, place: &Place, family: &FamilyKey) -> bool {
        match place {
            Place::Library(_) => {
                let held = self.held.as_ref().is_some_and(|(held, _)| held == family);
                (self.opened || !self.asked_only) && self.closed_library.as_ref() != Some(family) && !held
            }
            Place::Compare => self.closed_comparison.as_ref() != Some(family),
            Place::Catalogue { .. } => false,
        }
    }

    /// Opens the pane of `place`.
    fn open(&mut self, place: &Place) {
        match place {
            Place::Library(_) => {
                self.closed_library = None;
                self.held = None;
                self.opened = true;
            }
            Place::Compare => self.closed_comparison = None,
            Place::Catalogue { .. } => {}
        }
    }

    /// Closes the pane of `place` on `lead`.
    fn close(&mut self, place: &Place, lead: Option<FamilyKey>) {
        match place {
            Place::Library(_) => {
                self.closed_library = lead;
                self.opened = false;
            }
            Place::Compare => self.closed_comparison = lead,
            Place::Catalogue { .. } => {}
        }
    }

    /// Follows the family the library's selection leads with and the comparison's lead member.
    fn follow(&mut self, selected: Option<&FamilyKey>, member: Option<&FamilyKey>) {
        self.closed_library.take_if(|closed| Some(&*closed) != selected);
        self.closed_comparison.take_if(|closed| Some(&*closed) != member);
        if selected.is_none() {
            self.opened = false;
        }
    }
}

/// A fact's caption beside its value.
const FACT_COLUMNS: [ColumnWidth; 2] = [ColumnWidth::Content, ColumnWidth::fill(1.0)];
/// The header's name beside the controls at the end of its line.
const HEADER_COLUMNS: [ColumnWidth; 2] = [ColumnWidth::fill(1.0), ColumnWidth::Content];
/// The activation switch and its words, then the family menu and the favourite star.
const ACTIVATION_COLUMNS: [ColumnWidth; 3] = [ColumnWidth::fill(1.0), ColumnWidth::Content, ColumnWidth::Content];
/// The most characters of a designer's name in the line under the family's name: a few lines in the
/// narrowest pane.
const NAME_CHARS: usize = 120;
/// The name's band, as a multiple of the page title's size.
const NAME_BAND: f32 = 1.6;

impl Library {
    /// Opens the pane on the place's lead and gives it the keys; widened when there is no room for
    /// it beside the families. Does nothing while comparing, or without a lead.
    pub(crate) fn open_details(&mut self) {
        if self.comparing() || self.shown_lead().is_none() {
            return;
        }
        self.details.open(&self.place);
        self.details.focus = true;
        if !self.details_fit() {
            self.widen(true);
        }
    }

    /// Show Details in a family's menu: opens the pane on `key`, the family the menu was opened on.
    /// The selection keeps its families when `key` is one of them.
    pub(crate) fn open_details_of(&mut self, key: FamilyKey) {
        if self.comparing() || !matches!(self.place, Place::Library(_)) {
            return;
        }
        if !self.selection.contains(&key) {
            self.selection = Selection::single(key.clone());
        }
        self.selection.lead = Some(key);
        self.open_details();
    }

    /// Closes the pane on the family it is about, and gives the keys to the families when they were
    /// in the pane.
    pub(crate) fn hide_details(&mut self, ctx: &Context) {
        self.leave_pane(ctx);
        let lead = self.shown_lead();
        self.details.close(&self.place, lead);
    }

    /// Takes the keys from the pane back to the families, or to the comparison's members. Returns
    /// whether they were in the pane; a measuring run moves none.
    pub(super) fn leave_pane(&self, ctx: &Context) -> bool {
        let Some(list) = self.list_id() else { return false };
        focus::focus_in_scope(ctx, super::layout::details_pane_id()) == Some(true) && focus::request(ctx, FocusTarget::Id(list))
    }

    /// The id of the place's list: the families, or the comparison's members.
    fn list_id(&self) -> Option<Id> {
        match self.place {
            Place::Library(_) => Some(super::view::families_id()),
            Place::Compare => Some(super::compare::members_id()),
            Place::Catalogue { .. } => None,
        }
    }

    /// Gives the keys a control of the pane took with it as it went ([`State`] has the rule) a new
    /// place, where nothing else has them: the framework may have found one, as the row of a control
    /// in a list, or the button of a menu that closed. `family` is whether the pane shows a family's
    /// details. Call once per frame on screen, before the panes are laid out.
    pub(super) fn regain_keys(&mut self, ctx: &Context, family: bool) {
        if !std::mem::take(&mut self.details.lost) || focus::has_any(ctx) {
            return;
        }
        let to = if family {
            Some(tabs_id())
        } else if self.comparing() && !self.compare.members().is_empty() {
            Some(super::compare::members_id())
        } else {
            self.list_id()
        };
        if let Some(to) = to {
            focus::request(ctx, FocusTarget::Id(to));
        }
    }

    /// Keeps the closed pane closed on `key`, which a click just picked, for the double-click
    /// time.
    pub(crate) fn hold_details(&mut self, ctx: &Context, key: FamilyKey) {
        self.details.held = Some((key, frame::clock(ctx) + MULTI_CLICK_TIME));
        ctx.request_repaint_after(Duration::from_secs_f64(MULTI_CLICK_TIME));
    }

    /// Follows the settings and the leads of the library and the comparison, and lets the pane show
    /// once the double-click time after the click has passed ([`State`] has the rule). Call each
    /// frame before the panes are laid out.
    pub fn release_held_details(&mut self, ctx: &Context) {
        self.details.asked_only = !self.settings.lock().get().details.auto_open;
        let (selected, member) = (self.selection_lead(), self.compare.lead());
        self.details.follow(selected.as_ref(), member.as_ref());
        let Some((_, until)) = &self.details.held else { return };
        let left = until - frame::clock(ctx);
        if left <= 0.0 {
            self.details.held = None;
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64(left));
        }
    }

    /// Close Details: its key in the details pane takes the keys back to the families and leaves the
    /// pane open; anywhere else, and from the pane's close button, it closes the pane. It does nothing
    /// with no family's details on screen, as while comparing, which Close Comparison leaves.
    pub(crate) fn close_details(&mut self, ctx: &Context, source: FireSource) {
        if !self.details_on_screen() || (source == FireSource::Key && self.leave_pane(ctx)) {
            return;
        }
        self.hide_details(ctx);
    }

    /// Shows the pane's next tab, or its previous one, wrapping at the ends, and puts the keys on
    /// the tab strip, as the control they were on may have left with the tab it was in. It does
    /// nothing with no family's details on screen.
    pub(crate) fn step_details_tab(&mut self, ctx: &Context, forward: bool) {
        if !self.details_on_screen() {
            return;
        }
        let Some(key) = self.details_family() else { return };
        let snapshot = Arc::clone(&self.snapshot);
        let Some(family) = snapshot.family(&key) else { return };
        let tabs = tab_list(self, &snapshot, family);
        let shown = shown_tab(self.settings.lock().get().details.tab, &tabs);
        let Some(at) = tabs.iter().position(|tab| *tab == shown) else { return };
        let step = if forward { 1 } else { tabs.len() - 1 };
        let next = tabs[(at + step) % tabs.len()];
        self.settings.lock().update(|prefs| prefs.details.tab = next);
        focus::request(ctx, FocusTarget::Id(tabs_id()));
    }
}

/// The id of the pane's tab strip, which Next Tab and Previous Tab give the keys to.
fn tabs_id() -> Id {
    Id::unique("library-details-tabs")
}

/// The tab the pane shows of `tabs`: the remembered one, or Styles when the family lacks it, which
/// keeps the choice for the next family.
fn shown_tab(remembered: DetailsTab, tabs: &[DetailsTab]) -> DetailsTab {
    if tabs.contains(&remembered) { remembered } else { DetailsTab::Styles }
}

/// Fills the details pane, and notes when the control in it that had the keys is gone, for
/// [`Library::regain_keys`] in the next frame.
pub fn show(ui: &mut Ui, library: &mut Library) {
    let ctx = ui.ctx().clone();
    let (_, held) = focus::focus_in_run(&ctx, || fill(ui, library));
    // A run that only measures the pane shows no controls that could hold the keys.
    if !measure::active(&ctx) {
        library.details.lost = held.is_none() && focus::focus_in_scope(&ctx, super::layout::details_pane_id()) == Some(true);
        if library.details.lost {
            ctx.request_repaint();
        }
    }
}

/// The pane's contents: the comparison, or the family it shows.
fn fill(ui: &mut Ui, library: &mut Library) {
    let words = Env::of(ui).words::<LibraryWords>().clone();
    // A run that only measures the pane, as when it opens, moves no keys: the ask is for the run after it.
    let focus = library.details.focus;
    library.details.focus &= measure::active(ui.ctx());
    if library.comparing() {
        super::compare::show_pane(ui, library, &words);
        return;
    }
    let snapshot = Arc::clone(&library.snapshot);
    let shown = library.details_family().and_then(|key| Some((snapshot.family(&key)?, key)));
    let Some((family, key)) = shown else {
        // A member of the comparison whose files are gone has no details, nor controls to hold the keys.
        library.leave_pane(ui.ctx());
        return;
    };
    let remembered = library.settings.lock().get().details.tab;
    let tabs = tabs_for(library, &snapshot, family, &words);
    let mut tab = shown_tab(remembered, &tabs.iter().map(|entry| entry.tab).collect::<Vec<_>>());
    let mut picked_tab = None;
    let mut preview = std::mem::take(&mut library.details.preview);
    preview.of(&key);
    library.refresh_sources(&words);
    scrolls::panel(ui, words.details.clone(), |ui, visible| {
        header(ui, library, &snapshot, family, &words);
        activation_line(ui, library, &snapshot, family, &words, focus);
        marks(ui, library, &snapshot, family, &words);
        let source = keyed(&tabs[..], |entry: &TabEntry| entry.tab).with_text(|entry| Cow::Borrowed(entry.label.as_str()));
        let strip =
            TabStrip::new(words.details_tabs.clone()).id(tabs_id()).kind(TabKind::Ribbon).shown(tab).show_items(ui, &source, &mut |key, _| {
                Tab::new(tabs.iter().find(|entry| entry.tab == *key).map_or_else(Label::default, |entry| entry.label.clone()))
            });
        for event in strip.response.events {
            if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                && let Some(key) = keys.last()
            {
                picked_tab = Some(*key);
            }
        }
        if let Some(picked) = strip.picked {
            picked_tab = Some(picked);
        }
        if let Some(picked) = picked_tab {
            tab = picked;
        }
        match tab {
            DetailsTab::Styles => styles::show(ui, library, &words, &key),
            DetailsTab::Info => info(ui, library, &snapshot, family, &words),
            DetailsTab::Glyphs => bounded(ui, visible, |ui| tabs::glyphs::show(ui, library, &words, &key, &mut preview)),
            DetailsTab::Test if tabs::test::fills_pane(library) => {
                bounded(ui, visible, |ui| tabs::test::show(ui, library, &words, &key, &mut preview))
            }
            DetailsTab::Test => tabs::test::show(ui, library, &words, &key, &mut preview),
            DetailsTab::Features => bounded(ui, visible, |ui| tabs::features::show(ui, library, &words, &key, &mut preview)),
            DetailsTab::Variable => bounded(ui, visible, |ui| tabs::variable::show(ui, library, &words, &key, &mut preview)),
            DetailsTab::Print => tabs::print::show(ui, library, &words, &key, &mut preview),
        }
    });
    library.details.preview = preview;
    if let Some(picked) = picked_tab {
        let mut settings = library.settings.lock();
        if settings.get().details.tab != picked {
            settings.update(|prefs| prefs.details.tab = picked);
        }
    }
}

/// A tab of the pane.
struct TabEntry {
    tab: DetailsTab,
    label: Label,
}

/// The tabs the pane has for `family`, with their names, in order.
fn tabs_for(library: &Library, snapshot: &Snapshot, family: &Family, words: &LibraryWords) -> Vec<TabEntry> {
    tab_list(library, snapshot, family)
        .into_iter()
        .map(|tab| {
            let label = match tab {
                DetailsTab::Styles => &words.details_styles_tab,
                DetailsTab::Test => &words.details_test_tab,
                DetailsTab::Features => &words.details_features_tab,
                DetailsTab::Glyphs => &words.details_glyphs_tab,
                DetailsTab::Variable => &words.details_variable_tab,
                DetailsTab::Print => &words.details_print_tab,
                DetailsTab::Info => &words.details_info_tab,
            };
            TabEntry { tab, label: label.clone() }
        })
        .collect()
}

/// The tabs the pane has for `family`, in order. A preview tab whose module isn't ready for the
/// family is absent.
fn tab_list(library: &Library, snapshot: &Snapshot, family: &Family) -> Vec<DetailsTab> {
    let candidates = [
        (DetailsTab::Styles, true),
        (DetailsTab::Test, tabs::test::ready(snapshot, family)),
        (DetailsTab::Features, tabs::features::ready(library, snapshot, family)),
        (DetailsTab::Glyphs, tabs::glyphs::ready(snapshot, family)),
        (DetailsTab::Variable, tabs::variable::ready(snapshot, family) && has_variable_face(snapshot, family)),
        (DetailsTab::Print, tabs::print::ready(snapshot, family)),
        (DetailsTab::Info, true),
    ];
    candidates.into_iter().filter(|(_, ready)| *ready).map(|(tab, _)| tab).collect()
}

/// Whether some face of `family` is a variable font.
fn has_variable_face(snapshot: &Snapshot, family: &Family) -> bool {
    snapshot.faces_of(family).iter().any(|face| face.flags.contains(FaceFlags::VARIABLE))
}

/// The least share of the pane's visible height a bounded tab body fills under the header; with
/// less room it takes the whole visible height and the pane scrolls the header away.
const BOUNDED_SHARE: f32 = 0.5;

/// Fills the rest of the pane's height `visible` under the tab strip. The pane's body scrolls and
/// so offers unbounded height; a grid or an editor needs a fixed room, which also keeps it from
/// handing its scrolling to the pane. The height comes from where the body starts in the pane's
/// content, so it stays the same while the pane scrolls.
fn bounded(ui: &mut Ui, visible: f32, mut body: impl FnMut(&mut Ui)) {
    let room = visible - (ui.cursor().top() - ui.min_rect().top());
    let height = if room >= visible * BOUNDED_SHARE { room } else { visible };
    Stack::new().fill_width().room_height(height).show(ui, |ui, _| body(ui));
}

/// The family's name in its own face at the page title's size, the controls at the end of its
/// line, and under them how many styles it has, where they come from and who designed them.
fn header(ui: &mut Ui, library: &Library, snapshot: &Arc<Snapshot>, family: &Family, words: &LibraryWords) {
    let env = Env::of(ui);
    let title = env.tokens.typography.get(TypeRole::PageTitle);
    let band = title.size * NAME_BAND;
    let aspect = (ui.available_width() / band).max(1.0);
    let face = sample_face(snapshot, family);
    let loader = library.faces.clone();
    let name: &str = &family.name;
    let points = title.size;
    Grid::new(&HEADER_COLUMNS).fill_width().gap(Gap::Item).show(ui, |ui, _| {
        Picture::painter(name.to_owned(), ThumbAspect::from_ratio(aspect), |cx, rect| {
            match face.map(|face| loader.shown(cx, snapshot, face, name)) {
                Some(Shown::Ready(font)) => paint_name(cx, rect, Sample::new(name, &font, points, DataColor::new(cx.ink()))),
                Some(Shown::Loading) => {}
                // A face that can't be drawn shows the name in the interface's face.
                _ => cx.with_draw(|draw| {
                    draw.text(rect, &TextRun::new(name).role(TypeRole::PageTitle).elide());
                }),
            }
        })
        .extent(PictureSize::Fill)
        .show(ui);
        name_line_end(ui, library, words);
    });
    let count = u64::from(family.faces.end - family.faces.start);
    let mut parts = vec![words.styles.text(count, &env.format().integer(count)).to_string()];
    parts.extend(library.sources.family(&family.key).map(|source| source.to_string()));
    // A font can hold a designer's name of any length and with line breaks, which would push the
    // tabs out of the pane: the line wraps, and the Info tab has the whole name.
    parts.extend(designer(snapshot, family).map(|name| cut_name(&super::samples::one_line(&name))));
    let line = parts.join(words.detail_join.as_str());
    // Craft makes a wrapping text as wide as its widest word, so a line with a word wider than the
    // pane is cut on one row instead.
    let room = ui.available_width();
    let painter = ContentPainterCx::new(ui.painter().clone(), &env, env.ink);
    let too_wide = painter
        .with_draw(|draw| line.split_whitespace().any(|word| draw.layout(&TextRun::new(word).role(TypeRole::Body), f32::INFINITY).size().x > room));
    let text = Text::new(line).shade(Shade::Muted).elide(if too_wide { Elide::End } else { Elide::Off });
    match library.sources.family_path(&family.key) {
        Some(path) => text.tooltip(Label::from(path.to_owned())).show(ui),
        None => text.show(ui),
    };
    let own = library.sources.family_collection(&family.key);
    // A download from a collection not known may be the very file a collection offers: that one
    // is where it came from, not another source.
    let unknown = library.sources.family_unknown_download(&family.key);
    if let Some(also) = library.also_in.get(snapshot, family, own)
        && let Some(line) = also_in_line(also.iter().filter(|a| !(unknown && a.same == Some(true))), words)
    {
        Text::new(line).shade(Shade::Muted).show(ui);
    }
}

/// "Also in Craft Fonts (different build) · Noto (same build)": the other collections of the
/// font index that offer fonts with the family's PostScript names.
fn also_in_line<'a>(also: impl Iterator<Item = &'a AlsoIn>, words: &LibraryWords) -> Option<String> {
    let named: Vec<String> = also
        .map(|a| match a.same {
            Some(true) => words.also_in_same.fill(&[("source", &a.name)]).to_string(),
            Some(false) => words.also_in_different.fill(&[("source", &a.name)]).to_string(),
            None => a.name.clone(),
        })
        .collect();
    if named.is_empty() {
        return None;
    }
    Some(words.also_in.fill(&[("sources", &named.join(words.detail_join.as_str()))]).to_string())
}

/// The controls at the end of the name's line, in a row of their own: Widen and Close Details;
/// while the pane is widened, the previous and next family and Back to list.
fn name_line_end(ui: &mut Ui, library: &Library, words: &LibraryWords) {
    let widened = library.widened();
    Row::new().gap(Gap::Inline).show(ui, |ui, _| {
        if widened {
            IconButton::command(IconId::new("chevron_left"), LibraryCommand::PreviousFamily).show(ui);
            IconButton::command(IconId::new("chevron_right"), LibraryCommand::NextFamily).show(ui);
        }
        // One button that names what it does in either state; View › Widen Details is the same command.
        // The id is its own: one by its place in the row is Previous Family's once the pane is widened.
        let (label, icon) = if widened { (&words.back_to_list, "panel_right") } else { (&words.widen, "app_window") };
        if IconButton::new(IconId::new(icon)).label(label.clone()).id_salt("widen").show(ui).clicked() {
            fire(ui.ctx(), LibraryCommand::WidenDetails, FireSource::Pointer);
        }
        if !widened {
            IconButton::command(IconId::new("close"), LibraryCommand::CloseDetails).id_salt("close").show(ui);
        }
    });
}

/// `name` up to [`NAME_CHARS`] characters, with an ellipsis for the rest.
fn cut_name(name: &str) -> String {
    match name.char_indices().nth(NAME_CHARS) {
        Some((end, _)) => format!("{}…", name[..end].trim_end()),
        None => name.to_owned(),
    }
}

/// The designer the family's sample face names, when it names one.
fn designer(snapshot: &Snapshot, family: &Family) -> Option<String> {
    let scanned = sample_face(snapshot, family).and_then(|face| snapshot.preferred(face)).map(|(_, scanned)| scanned)?;
    scanned.designer.clone().filter(|name| shows(name))
}

/// The Info tab's family facts: format, designer, foundry, version, category, main script,
/// scripts, colour, when it was added and how it looks. Facts with no value are left out.
fn family_facts(ui: &mut Ui, library: &Library, snapshot: &Snapshot, family: &Family, words: &LibraryWords) {
    let faces = snapshot.faces_of(family);
    let scanned = sample_face(snapshot, family).and_then(|face| snapshot.preferred(face)).map(|(_, scanned)| scanned);
    let looks: Vec<&str> = (0..u32::BITS)
        .map(|bit| 1u32 << bit)
        .filter(|bit| family.auto_tags & bit != 0)
        .filter_map(|bit| super::view::tag_word(bit, words))
        .map(Label::as_str)
        .collect();
    let facts = [
        (&words.fact_format, formats(library, snapshot, faces)),
        (&words.fact_designer, scanned.and_then(|face| face.designer.clone())),
        (&words.fact_foundry, scanned.and_then(|face| face.manufacturer.clone())),
        (&words.fact_version, scanned.and_then(|face| face.version.as_deref().map(version_number))),
        (&words.fact_category, Some(words.category_name(family.category).as_str().to_owned())),
        (&words.fact_main_script, main_script(family.primary_script, words)),
        (&words.fact_scripts, scripts(family.scripts, words)),
        (&words.fact_colour, colour(ui, library, snapshot, family, words)),
        (&words.fact_added, added(ui, faces)),
        (&words.fact_looks, (!looks.is_empty()).then(|| looks.join(words.outcome_join.as_str()))),
    ];
    fact_grid(ui, &facts);
}

/// Each fact with a value as a muted caption beside its value, which can be selected and copied.
fn fact_grid(ui: &mut Ui, facts: &[(&Label, Option<String>)]) {
    Grid::new(&FACT_COLUMNS).fill_width().gap(Gap::Item).show(ui, |ui, _| {
        for (caption, value) in facts {
            let Some(value) = value.as_deref().filter(|value| shows(value)) else { continue };
            Text::new((*caption).clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            // A long value, a file path most of all, wraps in a narrow pane instead of being cut.
            SelectableText::new((*caption).clone(), value).multiline().show(ui);
        }
    });
}

/// Whether `value` shows anything. Some fonts fill a name with control, zero-width or blank
/// characters alone, which would leave its place standing empty. The value itself is shown and
/// copied as it is: a line break parts its lines, and right-to-left names need their direction
/// marks.
fn shows(value: &str) -> bool {
    // The Braille pattern with no dots is a letter to Unicode, and its glyph is blank.
    let blank = |c: char| c == '\u{2800}' || c.is_control() || c.is_whitespace() || ignorable(c);
    !value.chars().all(blank)
}

/// Whether Unicode has `c` drawn as nothing by a font without a glyph for it
/// (`Default_Ignorable_Code_Point`): joiners, direction marks, variation selectors, fillers.
pub(super) fn ignorable(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{34F}' | '\u{61C}' | '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E0FFF}')
}

/// A font's version string without the "Version " most fonts start it with: "1.203".
fn version_number(version: &str) -> String {
    let version = version.trim();
    let word = "version";
    match version.get(..word.len()) {
        Some(start) if start.eq_ignore_ascii_case(word) && version[word.len()..].starts_with(char::is_whitespace) => {
            version[word.len()..].trim_start().to_owned()
        }
        _ => version.to_owned(),
    }
}

/// The formats of the files shown for `faces`: "TTF", "OTF, TTC".
fn formats(library: &Library, snapshot: &Snapshot, faces: &[FaceRecord]) -> Option<String> {
    let formats: BTreeSet<String> =
        faces.iter().filter_map(|face| library.file_shown(snapshot, face)).filter_map(|(file, _)| format_of(file)).collect();
    (!formats.is_empty()).then(|| formats.into_iter().collect::<Vec<_>>().join(", "))
}

/// The format of `file`, from its file name.
fn format_of(file: &FileEntry) -> Option<String> {
    Some(file.key.path.extension()?.to_str()?.to_ascii_uppercase())
}

/// The colour tables of the family's sample face: "COLR v1 · 3 palettes", "Bitmap (sbix)". `None`
/// for a face without colour tables or while its facts load.
fn colour(ui: &Ui, library: &Library, snapshot: &Snapshot, family: &Family, words: &LibraryWords) -> Option<String> {
    let face = sample_face(snapshot, family)?;
    let Facts::Ready(facts) = library.facts.get(snapshot, face) else { return None };
    let colour = facts.colour;
    let env = Env::of(ui);
    let format = env.format();
    let mut parts = Vec::new();
    if let Some(version) = colour.colr {
        parts.push(words.colour_colr.fill(&[("version", &format.integer(u64::from(version)))]).to_string());
        if colour.palettes > 0 {
            let n = u64::from(colour.palettes);
            parts.push(words.colour_palettes.text(n, &format.integer(n)).to_string());
        }
    }
    if colour.sbix {
        parts.push(words.colour_sbix.as_str().to_owned());
    }
    if colour.cbdt {
        parts.push(words.colour_cbdt.as_str().to_owned());
    }
    if colour.svg {
        parts.push(words.colour_svg.as_str().to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The names of the scripts in `scripts`.
fn scripts(scripts: u128, words: &LibraryWords) -> Option<String> {
    let names: Vec<String> =
        script_codes().filter(|(_, bit)| scripts & bit != 0).map(|(code, _)| words.script_name(code).as_str().to_owned()).collect();
    (!names.is_empty()).then(|| names.join(words.outcome_join.as_str()))
}

/// The name of the main script `bit`, when it is one.
fn main_script(bit: u128, words: &LibraryWords) -> Option<String> {
    script_codes().find(|&(_, have)| have == bit && bit != 0).map(|(code, _)| words.main_script_name(code).as_str().to_owned())
}

/// The day the library first saw the first of `faces`, in the user's date format.
fn added(ui: &Ui, faces: &[FaceRecord]) -> Option<String> {
    let day = faces.iter().map(|face| face.added_day).filter(|&day| day > 0).min()?;
    let at = DateTime::from_unix(i64::from(day) * 86_400, TimeZone::Utc);
    Some(Env::of(ui).dates().format(at, DateStyle::DATE))
}

/// The activation switch with the words for where the family's activation stands, then the
/// family menu and the favourite star. With `focus` the switch takes the keys, or the menu's button
/// where the family has no switch that can be used.
fn activation_line(ui: &mut Ui, library: &mut Library, snapshot: &Snapshot, family: &Family, words: &LibraryWords, focus: bool) {
    let env = Env::of(ui);
    let format = env.format();
    let activity = library.activation.index().of(snapshot, &family.key);
    let state = activation_words(&activity, words, format);
    let refused = library.activation.refused(words);
    let faces = super::view::faces_of(snapshot, std::slice::from_ref(&family.key));
    let favourite = marks_ui::favourite_edit(library.marks(), faces);
    let is_favourite = matches!(favourite, Edit::Remove(..));
    let writable = library.marks().read_only().is_none();
    let name = &[("family", &*family.name)];
    let mut change = None;
    let mut star = false;
    let mut menu_opener = None;
    Grid::new(&ACTIVATION_COLUMNS).fill_width().gap(Gap::Item).show(ui, |ui, _| {
        // Each run of the grid, measuring or not, decides anew who takes them.
        let mut focus = focus;
        if activity.activatable() == 0 {
            Text::new(state.clone()).show(ui);
        } else {
            let on = activity.on();
            let value = if on >= activity.activatable() {
                Mixed::Same(true)
            } else if on > 0 || activity.pending > 0 || activity.needs_attention() {
                Mixed::Mixed
            } else {
                Mixed::Same(false)
            };
            let switch = Switch::new(Bind::given(value)).label(state.clone());
            let switch = match &refused {
                Some(why) => switch.enabled(false).tooltip(why.clone()),
                None => switch,
            };
            // A control that is off takes no keys.
            let take = focus && refused.is_none();
            let switch = if take { switch.request_focus(FocusRequest::Take) } else { switch };
            focus &= !take;
            change = switch.show(ui).value().copied();
        }
        let more = IconButton::new(IconId::new("more")).label(words.family_more.fill(name));
        let more = if focus { more.request_focus(FocusRequest::Take) } else { more };
        menu_opener = Some(more.show(ui));
        let (icon, label) =
            if is_favourite { ("star_filled", words.unfavourite_family.fill(name)) } else { ("star", words.favourite_family.fill(name)) };
        let button = IconButton::new(IconId::new(icon)).label(label).selected(is_favourite).enabled(writable);
        let button = if writable { button } else { button.tooltip(words.marks_read_only.clone()) };
        star = button.show(ui).clicked();
    });
    if let Some(opener) = menu_opener {
        let menu = Menu::new(words.family_menu.clone()).opened_by(&opener, Trigger::Click);
        marks_ui::family_menu_over(ui, library, snapshot, menu, None, vec![family.key.clone()], words);
    }
    if let Some(on) = change {
        let change = if on { Change::Activate } else { Change::Deactivate };
        library.change_activation(&Target::Families(vec![family.key.clone()]), change);
    }
    if star {
        library.ask(Action::Marks(Request::Edit(favourite)));
    }
}

/// Where the family's activation stands, in words.
fn activation_words(activity: &FamilyActivity, words: &LibraryWords, format: &craft::i18n::Format) -> String {
    let (on, total) = (activity.on(), activity.activatable());
    if total == 0 {
        return if activity.installed > 0 { words.details_system.as_str().to_owned() } else { words.details_not_active.as_str().to_owned() };
    }
    if activity.pending > 0 {
        return words.badge_pending.as_str().to_owned();
    }
    // A style the system or a check refused says so; one whose file can't be reached waits for it.
    let refused = activity.conflict + activity.damaged + activity.failed;
    if refused > 0 {
        let n = u64::from(refused);
        return words.details_not_activated.text(n, &format.integer(n)).to_string();
    }
    if activity.needs_attention() {
        let n = u64::from(activity.troubled());
        return words.details_waiting.text(n, &format.integer(n)).to_string();
    }
    if on >= total {
        return words.details_all_active.as_str().to_owned();
    }
    if on > 0 {
        let counts = [("on", format.integer(on)), ("total", format.integer(total))];
        let counts: Vec<(&str, &str)> = counts.iter().map(|(k, v)| (*k, v.as_str())).collect();
        return words.badge_partly.fill(&counts).to_string();
    }
    words.details_not_active.as_str().to_owned()
}

/// The fills of a button of the look `variant` in the pane: at rest, under the pointer and pressed.
fn button_fills(cx: &StyleCx<'_>, variant: Variant) -> Vec<Rgba> {
    let fill = variant.resolve(cx.tokens).fill;
    [fill.rest, fill.hover, fill.pressed].map(|fill| over(fill, cx.tokens.color.surface.panel)).to_vec()
}

/// The collections and the tags (each with its colour) that hold some face of the family, as
/// chips; a click opens that collection or tag.
fn marks(ui: &mut Ui, library: &mut Library, snapshot: &Snapshot, family: &Family, words: &LibraryWords) {
    let faces = super::view::faces_of(snapshot, std::slice::from_ref(&family.key));
    let holds = |members: &[craft_font_library::FaceId]| members.iter().any(|member| faces.contains(member));
    let data = library.marks().data();
    let collections: Vec<_> = data.collections.iter().filter(|c| holds(&c.members)).map(|c| (c.id, c.name.clone(), c.colour)).collect();
    let tags: Vec<_> = data
        .tags
        .iter()
        .filter(|t| holds(&t.members))
        .map(|t| (t.id, t.name.clone(), marks_ui::mark_colour(library.marks(), marks_ui::Mark::Tag(t.id))))
        .collect();
    if collections.is_empty() && tags.is_empty() {
        return;
    }
    // A tag is in its colour, as a collection is, but outlined: the secondary look tells it apart.
    let (soft, outlined) = (Variant::look(Emphasis::Soft, Tone::Neutral), Variant::SECONDARY);
    let colours_on = |variant: Variant| marks_ui::palette_on(&library.settings, ui.ctx(), |cx| button_fills(cx, variant));
    let (on_soft, on_outlined) = (colours_on(soft), colours_on(outlined));
    let mut open = None;
    Row::new().wrap(true).gap(Gap::Inline).label(words.details_marks.clone()).show(ui, |ui, _| {
        for (id, name, colour) in &collections {
            let mut chip = Button::new(name.clone()).variant(soft);
            if let Some((_, swatch)) = marks_ui::swatch(&on_soft, *colour) {
                chip = chip.icon(IconSpec::svg(IconId::new("circle_filled")).color(swatch));
            }
            if chip.show(ui).clicked() {
                open = Some(View::Collection(*id));
            }
        }
        for (id, name, colour) in &tags {
            let mut chip = Button::new(name.clone()).variant(outlined);
            if let Some((_, swatch)) = colour.and_then(|colour| marks_ui::swatch(&on_outlined, colour)) {
                chip = chip.icon(IconSpec::svg(IconId::new("circle_filled")).color(swatch));
            }
            if chip.show(ui).clicked() {
                open = Some(View::Tag(*id));
            }
        }
    });
    if let Some(view) = open {
        library.place = Place::Library(view);
    }
}

/// The Info tab: the family's facts, then each face's: its PostScript name, version, format, file,
/// file size, what the integrity check found and, when it has more than one, its copies. The file is
/// the one the place shown names ([`super::copies::shown_file`]), and every button uses it. Faces of
/// one style name (builds of a font that differ) are told apart: the one in the folder shown first,
/// then the active one, each heading saying which it is, and whether the file shown is the active one.
fn info(ui: &mut Ui, library: &mut Library, snapshot: &Snapshot, family: &Family, words: &LibraryWords) {
    let env = Env::of(ui);
    let units = env.units();
    let folder = library.shown_folder().map(Path::to_path_buf);
    let state = library.activation.state_arc();
    let all = snapshot.faces_of(family);
    let in_folder = |file: &FileEntry| folder.as_deref().is_some_and(|folder| file.key.path.starts_with(folder));
    let is_active = |face: &FaceRecord| matches!(state.face(face.id), FaceState::Active | FaceState::Implied);
    let active_here = |face: &FaceRecord, file: &FileEntry| is_active(face) && super::copies::active_from(&state, face.id, &file.key.path);
    let style_at = |face: &FaceRecord| all.iter().position(|other| other.style == face.style).unwrap_or(usize::MAX);
    let mut shown: Vec<_> = all.iter().filter_map(|face| library.file_shown(snapshot, face).map(|(file, scanned)| (face, file, scanned))).collect();
    shown.sort_by_key(|(face, file, _)| (style_at(face), !in_folder(file), !active_here(face, file), !is_active(face)));
    Section::new(words.details_family.clone()).initially_open(true).show(ui, |ui, _| family_facts(ui, library, snapshot, family, words));
    let mut copy = None;
    let mut reveal = None;
    let mut css = None;
    let mut print = None;
    let printing = library.printing.busy();
    let mut resolve = None;
    for (face, file, scanned) in shown {
        let mut heading = vec![face.style.to_string()];
        if all.iter().filter(|other| other.style == face.style).count() > 1 {
            if active_here(face, file) {
                heading.push(words.face_active.as_str().to_owned());
            } else if is_active(face) {
                heading.push(words.face_active_elsewhere.as_str().to_owned());
            }
            if in_folder(file) {
                heading.push(words.face_in_folder.as_str().to_owned());
            }
        }
        // Many styles make a long list, so each starts folded, except a damaged one, whose findings
        // are what the user needs. Styles opens the one it sends the user here for.
        let damaged = matches!(file.check, Some(Check::Damaged(_)));
        let was_open = library.info_open.get(&face.id).copied().unwrap_or(damaged);
        let mut open = was_open;
        let findings = match &file.check {
            Some(Check::Ok | Check::Warn(_)) if scanned.flags.contains(FaceFlags::FILE_NAMED) => Some(words.fact_no_name.as_str().to_owned()),
            // Only a web font has this as a warning. It is about the file, so it can be of another face.
            Some(Check::Warn(issues)) if issues.iter().any(Issue::in_names) => Some(words.fact_names_missing.as_str().to_owned()),
            Some(Check::Ok | Check::Warn(_)) => Some(words.fact_no_findings.as_str().to_owned()),
            Some(Check::Damaged(issues)) => {
                Some(issues.iter().map(|issue| styles::issue_text(issue, words)).collect::<Vec<_>>().join(words.outcome_join.as_str()))
            }
            None => None,
        };
        // What the check noted that doesn't stop the font working, for people who make fonts.
        let notes = match &file.check {
            Some(Check::Warn(issues)) => {
                let lines: Vec<String> = issues.iter().map(|issue| styles::issue_text(issue, words)).collect();
                Some(lines.join("\n"))
            }
            _ => None,
        };
        let facts = [
            (&words.fact_postscript, scanned.postscript_name.clone()),
            (&words.fact_version, scanned.version.as_deref().map(version_number)),
            (&words.fact_format, format_of(file)),
            (&words.fact_file, Some(file.key.path.display().to_string())),
            (&words.fact_size, Some(units.file_size(file.key.stamp.len))),
            (&words.fact_checks, findings),
            (&words.fact_technical_notes, notes),
        ];
        Section::new(heading.join(words.detail_join.as_str())).open(Bind::bound(&mut open)).id_salt(face.id.0).show(ui, |ui, _| {
            fact_grid(ui, &facts);
            if let Some(name) = scanned.postscript_name.as_deref().filter(|name| shows(name))
                && Button::new(words.copy_postscript.clone()).variant(Variant::GHOST).show(ui).clicked()
            {
                copy = Some(name.to_owned());
            }
            if Button::new(words.reveal_file.clone()).variant(Variant::GHOST).icon(IconId::new("folder_open")).id_salt("reveal").show(ui).clicked() {
                reveal = Some(file.key.path.clone());
            }
            if Button::new(words.copy_css_face.clone()).variant(Variant::GHOST).icon(IconId::new("copy")).id_salt("copy-css").show(ui).clicked() {
                css = Some(face);
            }
            if Button::new(words.print_button.clone()).variant(Variant::GHOST).enabled(!printing).id_salt("print").show(ui).clicked() {
                print = Some(face.id);
            }
            if let Some(asked) = copies(ui, library, snapshot, face, words) {
                match asked {
                    CopyAsk::Reveal(path) => reveal = Some(path),
                    other => resolve = Some((face.id, other)),
                }
            }
        });
        if open != was_open {
            library.info_open.insert(face.id, open);
        }
    }
    if let Some(face) = css {
        super::export::copy_face_css(library, snapshot, face);
    }
    if let Some(face) = print {
        let ask = super::print::Ask::Open { kind: super::print::Kind::Specimen, family: family.key.clone(), face: Some(face) };
        library.ask(Action::Print(ask));
    }
    if let Some(name) = copy {
        library.ask(Action::CopyText(name));
    }
    if let Some(path) = reveal {
        library.ask(Action::Reveal(path));
    }
    match resolve {
        Some((face, CopyAsk::Use(path))) => library.use_copy(face, &path),
        Some((face, CopyAsk::Hide(path))) => library.hide_copy(face, &path),
        Some((_, CopyAsk::Show(path))) => library.show_copy(&path),
        Some((_, CopyAsk::Reveal(_))) | None => {}
    }
}

/// What a click in a face's copies asks for.
enum CopyAsk {
    Reveal(PathBuf),
    Use(PathBuf),
    Hide(PathBuf),
    Show(PathBuf),
}

/// The copies of `face` when it has more than one, hidden ones included: each with its folder,
/// then its file name, date, size, version and where it stands, and the buttons that show it in
/// its folder, use it or hide it; then the hidden copies, each with the button that shows it in
/// the library again.
fn copies(ui: &mut Ui, library: &Library, snapshot: &Snapshot, face: &FaceRecord, words: &LibraryWords) -> Option<CopyAsk> {
    let (listed, hidden) = super::copies::copies_of(library, snapshot, face);
    if listed.len() + hidden.len() < 2 {
        return None;
    }
    let env = Env::of(ui);
    let (units, dates) = (env.units(), env.dates());
    let refused = library.activation.refused(words);
    let hideable = snapshot.library_copies(face) > 1;
    let folder_of = |path: &Path| path.parent().map_or_else(String::new, |folder| folder.display().to_string());
    let mut asked = None;
    Text::new(words.copies_heading.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    for (at, info) in listed.iter().enumerate() {
        let folder = folder_of(&info.path);
        let mut facts: Vec<String> = Vec::new();
        facts.extend(info.path.file_name().map(|name| name.to_string_lossy().into_owned()));
        facts.extend(info.modified.map(|secs| dates.format(DateTime::from_unix(secs, TimeZone::Local), DateStyle::DATE)));
        facts.push(units.file_size(info.len));
        facts.extend(info.version.as_deref().map(version_number).filter(|version| shows(version)));
        let standing = match info.standing {
            Standing::Active => &words.copy_active,
            Standing::InUse => &words.copy_in_use,
            Standing::NotInUse => &words.copy_not_in_use,
            Standing::Installed => &words.copy_installed,
        };
        let own = info.standing != Standing::Installed;
        let facts = facts.join(" · ");
        Stack::new().label(words.copy_in.fill(&[("folder", &folder)])).show(ui, |ui, _| {
            Row::new().wrap(true).gap(Gap::Inline).show(ui, |ui, _| {
                SelectableText::new(words.copy_in.fill(&[("folder", &folder)]), &folder).multiline().show(ui);
                Text::new(standing.clone()).role(TypeRole::Caption).show(ui);
            });
            SelectableText::new(words.fact_file.clone(), &facts).multiline().role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            Row::new().wrap(true).gap(Gap::Inline).show(ui, |ui, _| {
                let reveal = Button::new(words.reveal_file.clone()).variant(Variant::GHOST).icon(IconId::new("folder_open"));
                if reveal.id_salt(("copy-reveal", at)).show(ui).clicked() {
                    asked = Some(CopyAsk::Reveal(info.path.clone()));
                }
                if own && info.standing != Standing::Active {
                    let button = Button::new(words.use_copy.clone()).variant(Variant::GHOST).id_salt(("copy-use", at));
                    let button = match &refused {
                        Some(why) => button.enabled(false).tooltip(why.clone()),
                        None => button,
                    };
                    if button.show(ui).clicked() {
                        asked = Some(CopyAsk::Use(info.path.clone()));
                    }
                }
                if own && hideable && Button::new(words.hide_copy.clone()).variant(Variant::GHOST).id_salt(("copy-hide", at)).show(ui).clicked() {
                    asked = Some(CopyAsk::Hide(info.path.clone()));
                }
            });
        });
    }
    if !hidden.is_empty() {
        Text::new(words.hidden_copies.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        for (at, path) in hidden.iter().enumerate() {
            let name = words.hidden_copy_in.fill(&[("folder", &folder_of(path))]);
            let file = path.display().to_string();
            Row::new().wrap(true).gap(Gap::Inline).label(name.clone()).show(ui, |ui, _| {
                SelectableText::new(name.clone(), &file).multiline().role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                if Button::new(words.show_copy.clone()).variant(Variant::GHOST).id_salt(("copy-show", at)).show(ui).clicked() {
                    asked = Some(CopyAsk::Show(path.clone()));
                }
            });
        }
    }
    asked
}
