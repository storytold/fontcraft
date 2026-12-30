//! The details pane's Features tab. A sample with every ticked feature on top; a compact list of the
//! shown style's OpenType features, grouped, each a checkbox: a click on a row selects the feature,
//! a click on its box ticks it; the selected feature's details: what it does and what it is for,
//! and the sample without and with it, beside the list when there is room; and the CSS for the
//! ticks at the end. The ticks are the preview state's, so the other preview tabs show them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, EditEvent, IconId, ItemSource, Selection};
use craft::egui::{Align, Id, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use craft::theme::Variant;
use craft::theme::variant::{Emphasis, Tone};
use craft::ui::buttons::IconButton;
use craft::ui::contract::{
    Bind, CollectionEvent, ColumnSpec, Entry, Gap, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, SpaceAction,
    ToggleColumn,
};
use craft::ui::display::{Badge, BadgeShape, Shade, Text};
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow, ToggleCell, ToggleState};
use craft::ui::primitives::ContentPainterCx;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::{Span, TypeRole};
use craft_font_library::{FaceId, FaceRecord, Family, FamilyKey, Snapshot};

use super::panel::{self, Choice, Drawn, Lines, Look};
use crate::library::faces::{Shown, sample_face};
use crate::library::facts_cache::Facts;
use crate::library::feature_about;
use crate::library::features_ui::{self, Entry as Feature, Group, SampleFaces};
use crate::library::preview::{Preview, Tag};
use crate::library::{Action, Library};
use crate::prefs::{FeatureSample, FeaturesPrefs};
use crate::words::LibraryWords;

/// Whether the tab is in the pane for `family`: the family's sample face has features to turn on.
/// A tab that isn't ready is absent, not disabled.
pub fn ready(library: &Library, snapshot: &Snapshot, family: &Family) -> bool {
    let Some(face) = sample_face(snapshot, family) else { return false };
    match library.facts.get(snapshot, face) {
        Facts::Ready(facts) => !features_ui::entries(face.id, &facts).is_empty(),
        _ => false,
    }
}

/// The tag before each row's name measures this wide: four monospaced characters.
const TAG_WIDEST: &str = "wwww";
/// The list's columns: the checkbox and the feature.
const CHECK: ColumnKey = ColumnKey::new("check");
const NAME: ColumnKey = ColumnKey::new("name");

/// The selected feature and what its cards are drawn with.
struct Selected<'a> {
    words: &'a LibraryWords,
    drawn: Drawn<'a>,
    feature: Option<&'a Feature>,
}

/// What the tab shows for one style: its facts, the features listed, the selected one and the
/// sample's text.
struct Stage {
    facts: Facts,
    list: Vec<Feature>,
    selected: Option<Tag>,
    text: String,
}

/// Fills the tab's body for the family `key`. The details pane gives the tab a fixed room, so in
/// two columns the list and the details scroll on their own.
pub fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords, key: &FamilyKey, preview: &mut Preview) {
    let snapshot = Arc::clone(&library.snapshot);
    let Some(family) = snapshot.family(key) else { return };
    let faces: Vec<&FaceRecord> = snapshot.faces_of(family).iter().collect();
    let Some(default) = sample_face(&snapshot, family) else { return };
    let face = super::shown_face(&faces, default, preview);
    // The list is the shown style's.
    preview.face.get_or_insert(face.id);
    // While a style just picked is read, the style before stays, so the tab doesn't empty for a moment.
    let last_id = Id::unique("library-features-style");
    let last = ui.data(|data| data.get_temp::<FaceId>(last_id)).and_then(|id| faces.iter().copied().find(|face| face.id == id));
    let env = Env::of(ui);
    let painter = ContentPainterCx::new(ui.painter().clone(), &env, env.ink);
    // The selection lasts while the pane shows the family.
    let selected_id = Id::unique("library-features-selection");
    let remembered = ui.data(|data| data.get_temp::<(FamilyKey, Tag)>(selected_id)).filter(|(family, _)| family == key).map(|(_, tag)| tag);
    let saved = library.settings.lock().get().features.clone();
    let mut prefs = saved.clone();
    let typed = library.view.sample.clone();
    // What the tab shows for a style: its facts, its list, the selected feature and the sample's text.
    let stage = |face: &FaceRecord| {
        let facts = library.facts.get(&snapshot, face);
        let list = match &facts {
            Facts::Ready(facts) => features_ui::entries(face.id, facts),
            _ => Vec::new(),
        };
        let selected = remembered.filter(|tag| list.iter().any(|entry| entry.tag == *tag)).or_else(|| list.first().map(|entry| entry.tag));
        let feature = selected.and_then(|tag| list.iter().find(|entry| entry.tag == tag));
        let feature_text = feature.and_then(|entry| entry.sample.as_ref()).map(|(text, _)| text.clone()).unwrap_or_default();
        let text = match prefs.sample {
            FeatureSample::Text if !typed.trim().is_empty() => typed.clone(),
            _ => feature_text,
        };
        Stage { facts, list, selected, text }
    };
    // A style is loading while its facts are read, or while the font its sample is drawn in is: for a
    // large file that is a cut with the sample's own characters, so it is asked with the text drawn.
    let loading = |face: &FaceRecord, stage: &Stage| {
        let cutting = |text: &str| matches!(library.faces.shown(&painter, &snapshot, face, text), Shown::Loading);
        matches!(stage.facts, Facts::Loading) || (!stage.text.is_empty() && (cutting(&stage.text) || cutting(stage.text.trim_end())))
    };
    let picked_stage = stage(face);
    let waiting = loading(face, &picked_stage);
    let (face, Stage { facts: _, list, mut selected, text }) = match last {
        Some(last) if last.id != face.id && waiting => (last, stage(last)),
        _ => {
            // The style on screen is remembered once it is shown whole, even when it has no features.
            if !waiting {
                ui.data_mut(|data| data.insert_temp(last_id, face.id));
            }
            (face, picked_stage)
        }
    };
    let feature = selected.and_then(|tag| list.iter().find(|entry| entry.tag == tag));
    let drawn = Drawn { faces: SampleFaces { snapshot: &snapshot, loader: &library.faces }, face: face.id, text: &text };
    let shown = Selected { words, drawn, feature };
    let count = words.features_count.text(list.len() as u64, &Env::of(ui).format().integer(list.len() as u64));
    let title = Label::from(craft::i18n::WordTemplate::new(count).fill(&[("family", &family.name)]));
    let mut copy = None;
    let mut picked = preview.face;
    let mut style = |ui: &mut Ui| {
        let mut choice = Preview::default();
        choice.face = picked;
        picked = Some(super::style_select(ui, words.waterfall_style.clone(), &faces, default, &mut choice).id);
    };

    panel::tab(
        ui,
        &mut (&mut preview.features, &mut prefs),
        |ui, (features, prefs), wide| sample_card(ui, &shown, wide, prefs, features, &mut style),
        |ui, (features, _), sizing| list_card(ui, words, &title, &list, features, &mut selected, sizing),
        |ui, (features, prefs)| details_card(ui, &shown, features, prefs.size),
        |ui, (features, _)| copy = css_bar(ui, words, features),
    );

    if let Some(tag) = selected {
        ui.data_mut(|data| data.insert_temp(selected_id, (key.clone(), tag)));
    }
    if let Some(picked) = picked {
        preview.pick(picked);
    }
    if prefs != saved {
        library.settings.lock().update(|all| all.features = prefs.clone());
    }
    if let Some(css) = copy {
        library.ask(Action::CopyText(css));
    }
}

/// The rows of the feature list: a title row over each group, then its features.
struct Rows<'a> {
    list: &'a [Feature],
    rows: Vec<RowOf>,
    features: &'a BTreeMap<Tag, u32>,
    words: &'a LibraryWords,
}

/// A row of the feature list: a group's title, or the feature at an index of the list.
#[derive(Clone, Copy)]
enum RowOf {
    Head(Group),
    Feature(usize),
}

/// The key of a row of the feature list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Head(Group),
    Feature(Tag),
}

impl<'a> Rows<'a> {
    fn new(list: &'a [Feature], features: &'a BTreeMap<Tag, u32>, words: &'a LibraryWords) -> Self {
        let mut rows = Vec::new();
        let mut group = None;
        for (at, entry) in list.iter().enumerate() {
            if group != Some(entry.group) {
                rows.push(RowOf::Head(entry.group));
                group = Some(entry.group);
            }
            rows.push(RowOf::Feature(at));
        }
        Rows { list, rows, features, words }
    }

    fn feature(&self, at: usize) -> Option<&'a Feature> {
        match self.rows.get(at)? {
            RowOf::Feature(index) => self.list.get(*index),
            RowOf::Head(_) => None,
        }
    }
}

impl DisplayOrder<Key> for Rows<'_> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> Key {
        match self.rows.get(at) {
            Some(RowOf::Feature(index)) => self.list.get(*index).map_or(Key::Head(Group::Other), |entry| Key::Feature(entry.tag)),
            Some(RowOf::Head(group)) => Key::Head(*group),
            None => Key::Head(Group::Other),
        }
    }

    fn is_section(&self, at: usize) -> bool {
        matches!(self.rows.get(at), Some(RowOf::Head(_)))
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.feature(at).map(|entry| Cow::Owned(features_ui::name_of(self.words, entry).as_str().to_owned()))
    }
}

impl ItemSource<Key> for Rows<'_> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        *column == CHECK && self.feature(at).is_some_and(|entry| features_ui::is_on(self.features, entry.tag))
    }
}

/// The list's card: how many features the style has with Reset to defaults beside it, what
/// features are, and the list, its ticks written into `features` and its selection into
/// `selected`.
fn list_card(
    ui: &mut Ui,
    words: &LibraryWords,
    title: &Label,
    list: &[Feature],
    features: &mut BTreeMap<Tag, u32>,
    selected: &mut Option<Tag>,
    sizing: Sizing,
) {
    // Reset shows only while a feature is ticked. It sits over a room kept beside the title and
    // takes no part in the layout, so nothing in the card moves when it comes and goes.
    let side = Env::of(ui).tokens.size.control.md;
    let mut heading = Rect::NOTHING;
    let mut room = Rect::NOTHING;
    Row::new().gap(Gap::Item).show(ui, |ui, _| {
        heading = Text::new(title.clone()).role(TypeRole::Heading).sizing(Sizing::FillWidth).show(ui).rect;
        room = ui.allocate_exact_size(vec2(side, 0.0), Sense::hover()).0;
    });
    // The row may skip its body on a frame; nothing to place Reset over then.
    if !features.is_empty() && heading.is_finite() && room.is_finite() {
        let middle = heading.center().y;
        let slot = Rect::from_min_max(pos2(room.left(), middle - side / 2.0), pos2(room.right(), middle + side / 2.0));
        let mut over = ui.new_child(UiBuilder::new().max_rect(slot).layout(Layout::top_down(Align::Center)));
        if IconButton::new(IconId::new("reset")).label(words.features_reset_defaults.clone()).show(&mut over).clicked() {
            features.clear();
        }
    }
    Text::new(words.features_help.clone()).shade(Shade::Muted).show(ui);
    let mut selection = selected.map_or_else(Selection::default, |tag| Selection::single(Key::Feature(tag)));
    let columns = vec![
        ColumnSpec::toggle(CHECK, words.features_on_column.clone(), ToggleColumn::default()),
        ColumnSpec::new(NAME, title.clone(), ColumnWidth::fill(1.0)),
    ];
    let mut toggled = Vec::new();
    {
        let rows = Rows::new(list, features, words);
        let out = List::<Key>::new(title.clone())
            .id(Id::unique("library-features-list"))
            .sizing(sizing)
            .header(false)
            .columns(columns)
            .select(SelectMode::Single)
            .space(SpaceAction::ToggleCell)
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &rows, &mut |_, item| {
                let Some(entry) = rows.feature(item.at) else {
                    return match rows.rows.get(item.at) {
                        Some(RowOf::Head(group)) => ListRow::new(features_ui::group_title(words, *group)).caption_head(),
                        _ => ListRow::new(Label::Empty),
                    };
                };
                let on = features_ui::is_on(rows.features, entry.tag);
                let mut row = ListRow::new(features_ui::name_of(words, entry))
                    .cells(item.cells())
                    .state(item.row.clone())
                    .toggle(ToggleCell::check(CHECK, ToggleState::of(on), words.feature_tick.clone()))
                    .lead_text(features_ui::tag_text(entry.tag), TAG_WIDEST)
                    .lead_role(TypeRole::Mono);
                if features_ui::on_by_default(entry.tag) {
                    row = row.detail(words.features_on_by_default.clone());
                }
                row
            });
        for event in out.events {
            if let CollectionEvent::Toggle(EditEvent::Set { after, .. } | EditEvent::Commit { after, .. }) = event
                && let Key::Feature(tag) = after.key
            {
                toggled.push((tag, after.on));
            }
        }
    }
    for (tag, on) in toggled {
        features_ui::set(features, tag, on);
    }
    if let Some(Key::Feature(tag)) = selection.items.last() {
        *selected = Some(*tag);
    }
}

/// The selected feature's details: its tag, name and whether it is on by default; what it does
/// and what it is for; and the sample without and with it at a size under the large sample's.
fn details_card(ui: &mut Ui, shown: &Selected<'_>, features: &BTreeMap<Tag, u32>, size: f32) {
    let Some(entry) = shown.feature else { return };
    let words = shown.words;
    panel::card(ui, |ui| {
        Row::new().wrap(true).gap(Gap::Item).show(ui, |ui, _| {
            Badge::new(features_ui::tag_text(entry.tag)).shape(BadgeShape::Tag).variant(Variant::look(Emphasis::Soft, Tone::Accent)).show(ui);
            Text::new(features_ui::name_of(words, entry)).role(TypeRole::Heading).show(ui);
            if features_ui::on_by_default(entry.tag) {
                Badge::new(words.features_on_by_default.clone()).variant(Variant::SECONDARY).show(ui);
            }
        });
        let (does, for_what) = feature_about::about(words, entry.tag);
        Text::new(does).show(ui);
        Text::styled(vec![Span::new(words.features_use_for.as_str().to_owned()).strong(), Span::new(format!(" {}", for_what.as_str()))]).show(ui);
        without_and_with(ui, shown, entry, features, panel::small(size));
    });
}

/// The sample card: the sample's choices, and the sample with every feature of `features`.
/// `style` draws the style picker.
fn sample_card(
    ui: &mut Ui,
    shown: &Selected<'_>,
    wide: bool,
    prefs: &mut FeaturesPrefs,
    features: &BTreeMap<Tag, u32>,
    style: &mut impl FnMut(&mut Ui),
) {
    let words = shown.words;
    let sources = [
        Entry::new(FeatureSample::Feature, words.features_feature_sample.clone()),
        Entry::new(FeatureSample::Text, words.features_your_text.clone()),
    ];
    let all: Vec<(Tag, u32)> = features.iter().map(|(&tag, &value)| (tag, value)).collect();
    let look = Look { features: &all, ..Look::default() };
    let choice = Choice { sources: &sources, source: &mut prefs.sample, size: &mut prefs.size };
    panel::sample_card(ui, words, wide, choice, style, &shown.drawn, look);
}

/// The sample at `points` without and with the feature `entry`, the other ticks as they are.
fn without_and_with(ui: &mut Ui, shown: &Selected<'_>, entry: &Feature, features: &BTreeMap<Tag, u32>, points: f32) {
    if shown.drawn.text.is_empty() {
        return;
    }
    let tag = features_ui::tag_text(entry.tag);
    let turned = |on: bool| -> Vec<(Tag, u32)> {
        let mut changed = features.clone();
        changed.insert(entry.tag, u32::from(on));
        changed.into_iter().collect()
    };
    let (without, with) = (turned(false), turned(true));
    let words = shown.words;
    panel::pair(
        ui,
        &shown.drawn,
        points,
        Lines::Wrapped,
        [
            (words.features_without.fill(&[("tag", &tag)]).to_string(), Look { features: &without, ..Look::default() }),
            (words.features_with.fill(&[("tag", &tag)]).to_string(), Look { features: &with, ..Look::default() }),
        ],
    );
}

/// The CSS bar for the ticks of `features`. Returns the declaration when Copy CSS was pressed.
fn css_bar(ui: &mut Ui, words: &LibraryWords, features: &BTreeMap<Tag, u32>) -> Option<String> {
    let declaration = format!("font-feature-settings: {};", features_ui::css(features));
    let press = panel::css_bar(ui, words, words.features_css.clone(), &declaration, None);
    press.copy.then_some(declaration)
}
