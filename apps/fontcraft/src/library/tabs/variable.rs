//! The details pane's Variable tab: a sample at the axis values on top; the family's variable
//! styles in one choice over the axes of the shown style as sliders; the sample at the defaults and
//! at the values side by side, beside the axes when there is room; and the CSS for the values at the
//! end. The values live in the preview state, so the other preview tabs show the same in-between
//! style.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft::egui::Ui;
use craft::font_manager::axes::{AxisSliders, AxisValues, FontAxis, OpticalSize};
use craft::ui::contract::{Bind, Entry, Gap, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::TypeRole;
use craft_font_library::{FaceFlags, FaceId, FaceRecord, Family, FamilyKey, Snapshot};

use super::panel::{self, Choice, Drawn, Lines, Look};
use crate::library::faces::sample_face;
use crate::library::facts_cache::Facts;
use crate::library::features_ui::SampleFaces;
use crate::library::preview::{Preview, Tag, axis_text};
use crate::library::{Action, Library, samples};
use crate::prefs::{VariablePrefs, VariableSample};
use crate::scrolls;
use crate::words::LibraryWords;

/// Whether the tab is in the pane for `family`. A tab that isn't ready is absent, not disabled.
pub fn ready(snapshot: &Snapshot, family: &Family) -> bool {
    variable_faces(snapshot, family).next().is_some()
}

/// The variable faces of `family`.
fn variable_faces<'a>(snapshot: &'a Snapshot, family: &Family) -> impl Iterator<Item = &'a FaceRecord> {
    snapshot.faces_of(family).iter().filter(|face| face.flags.contains(FaceFlags::VARIABLE))
}

/// Takes `values`, set for the style `face`, as the preview's coordinates, and shows that style in
/// every preview tab: the one held can be a style this tab doesn't list.
fn store(preview: &mut Preview, face: FaceId, values: AxisValues) {
    preview.face = Some(face);
    preview.coords = values.into_iter().collect();
}

/// The least difference between two axis values that tells them apart.
const SAME: f32 = 0.005;

/// The values a variable face is drawn at by itself: a named instance's; none for the font's own
/// face, which is drawn at the axes' defaults.
fn own_values<'a>(snapshot: &'a Snapshot, face: &FaceRecord) -> &'a [(Tag, f32)] {
    snapshot.preferred(face).map_or(&[], |(_, scanned)| scanned.variations.as_slice())
}

/// The value of each of `axes` a face drawn at `base` shows with the preview's `coords` over it:
/// the one in `coords`, else the one in `base`, else the axis's default.
fn values(axes: &[FontAxis], base: &[(Tag, f32)], coords: &BTreeMap<Tag, f32>) -> AxisValues {
    let of = |axis: &FontAxis| {
        coords.get(&axis.tag).copied().or_else(|| base.iter().find(|(tag, _)| *tag == axis.tag).map(|&(_, value)| value)).unwrap_or(axis.default)
    };
    axes.iter().map(|axis| (axis.tag, of(axis))).collect()
}

/// Whether two sets of values of the same axes are the same.
fn same(a: &[(Tag, f32)], b: &[(Tag, f32)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < SAME)
}

/// Whether the sliders show `axis`: not hidden, with a range to slide over.
fn listed(axis: &FontAxis) -> bool {
    !axis.hidden && axis.min.is_finite() && axis.max.is_finite() && axis.min < axis.max
}

/// The axes whose value in `values` differs from their default, in the font's order, each with
/// that value.
fn changed(axes: &[FontAxis], values: &[(Tag, f32)]) -> Vec<(Tag, f32)> {
    axes.iter()
        .filter_map(|axis| values.iter().find(|(tag, _)| *tag == axis.tag).map(|&(_, value)| (axis, value)))
        .filter(|(axis, value)| (value - axis.default).abs() >= SAME)
        .map(|(axis, value)| (axis.tag, value))
        .collect()
}

/// The `font-variation-settings` value of `changed`: `normal` when no axis differs from its
/// default.
fn css(changed: &[(Tag, f32)]) -> String {
    let set: Vec<String> = changed.iter().map(|&(tag, value)| format!("\"{}\" {}", String::from_utf8_lossy(&tag), axis_text(value))).collect();
    if set.is_empty() { "normal".to_owned() } else { set.join(", ") }
}

/// What the tab's cards draw with.
struct Shown<'a> {
    words: &'a LibraryWords,
    drawn: Drawn<'a>,
    axes: &'a [FontAxis],
    /// The values the shown face is drawn at by itself, under the preview's coordinates.
    base: &'a [(Tag, f32)],
    /// The OpenType features the preview has on, which every sample applies.
    features: Vec<(Tag, u32)>,
}

impl Shown<'_> {
    /// The value of every axis the samples show with the preview's `coords`.
    fn values(&self, coords: &BTreeMap<Tag, f32>) -> AxisValues {
        values(self.axes, self.base, coords)
    }
}

/// Fills the tab's body for the family `key`. The details pane gives the tab a fixed room, so in
/// two columns the axes and the samples beside them scroll on their own.
pub fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords, key: &FamilyKey, preview: &mut Preview) {
    let snapshot = Arc::clone(&library.snapshot);
    let Some(family) = snapshot.family(key) else { return };
    let faces: Vec<&FaceRecord> = variable_faces(&snapshot, family).collect();
    // The family's sample face when it is variable, as the other preview tabs start with it.
    let variable_sample = sample_face(&snapshot, family).filter(|face| face.flags.contains(FaceFlags::VARIABLE));
    let Some(default) = variable_sample.or_else(|| faces.first().copied()) else { return };
    let face = super::shown_face(&faces, default, preview);
    // The other preview tabs show this style too, unless they hold another of the family, such as one
    // without axes: they keep that one until a value is set here.
    if preview.face.is_none_or(|held| !snapshot.faces_of(family).iter().any(|face| face.id == held)) {
        preview.face = Some(face.id);
    }
    let facts = match library.facts.get(&snapshot, face) {
        Facts::Loading => {
            Text::new(words.variable_loading.clone()).shade(Shade::Muted).show(ui);
            return;
        }
        Facts::Unavailable => {
            Text::new(words.variable_unavailable.clone()).shade(Shade::Muted).show(ui);
            return;
        }
        Facts::Ready(facts) => facts,
    };

    let saved = library.settings.lock().get().variable.clone();
    let mut prefs = saved.clone();
    let scripts = snapshot.faces_of(family).iter().fold(0, |all, face| all | face.scripts);
    let typed = match prefs.sample {
        VariableSample::Sample => "",
        VariableSample::Text => library.view.sample.as_str(),
    };
    let text = samples::for_family(typed, scripts, &family.own_sample, samples::Pick::of(&library.view)).to_owned();
    let shown = Shown {
        words,
        drawn: Drawn { faces: SampleFaces { snapshot: &snapshot, loader: &library.faces }, face: face.id, text: &text },
        axes: &facts.axes,
        base: own_values(&snapshot, face),
        features: preview.features.iter().map(|(&tag, &value)| (tag, value)).collect(),
    };
    let count = facts.axes.iter().filter(|axis| listed(axis)).count() as u64;
    let title = words.variable_count.text(count, &Env::of(ui).format().integer(count));
    let title = Label::from(craft::i18n::WordTemplate::new(title).fill(&[("family", &family.name)]));
    let styles = Styles { snapshot: &snapshot, faces: &faces, shown: face };
    let mut copy = None;
    panel::tab(
        ui,
        &mut (&mut *preview, &mut prefs),
        |ui, (preview, prefs), wide| sample_card(ui, &shown, wide, prefs, &preview.coords),
        |ui, (preview, _), sizing| {
            // In two columns the axes scroll on their own; a narrow tab scrolls as a whole.
            let stack = Stack::new().sizing(sizing);
            let mut rows = |ui: &mut Ui| {
                Text::new(title.clone()).role(TypeRole::Heading).show(ui);
                style_choice(ui, &shown, &styles, preview);
                sliders(ui, &shown, face, preview);
            };
            if sizing == Sizing::Fill {
                scrolls::nested(ui, stack, Gap::Item, rows);
            } else {
                stack.gap(Gap::Item).show(ui, |ui, _| rows(ui));
            }
        },
        |ui, (preview, prefs)| panel::card(ui, |ui| default_and_current(ui, &shown, &preview.coords, panel::small(prefs.size))),
        |ui, (preview, _)| copy = css_bar(ui, &shown, &styles, preview),
    );

    if prefs != saved {
        library.settings.lock().update(|all| all.variable = prefs.clone());
    }
    if let Some(css) = copy {
        library.ask(Action::CopyText(css));
    }
}

/// The family's variable styles and the one shown.
struct Styles<'a> {
    snapshot: &'a Snapshot,
    faces: &'a [&'a FaceRecord],
    shown: &'a FaceRecord,
}

impl<'a> Styles<'a> {
    /// The styles the choice lists: one per name, in the family's order.
    fn listed(&self) -> Vec<&'a FaceRecord> {
        let mut listed: Vec<&FaceRecord> = Vec::new();
        for &face in self.faces {
            if !listed.iter().any(|kept| kept.style == face.style) {
                listed.push(face);
            }
        }
        listed
    }

    /// The values of `shown`'s axes that `face` is drawn at by itself.
    fn own(&self, shown: &Shown<'_>, face: &FaceRecord) -> AxisValues {
        values(shown.axes, own_values(self.snapshot, face), &BTreeMap::new())
    }
}

/// The style choice over the sliders: the family's variable styles, named as the shown style while
/// the axes hold its values, Custom once an axis moves off them. Picking a style shows it in every
/// preview tab and sets every axis to its values.
fn style_choice(ui: &mut Ui, shown: &Shown<'_>, styles: &Styles<'_>, preview: &mut Preview) {
    let words = shown.words;
    let listed = styles.listed();
    let at_style = same(&shown.values(&preview.coords), &styles.own(shown, styles.shown));
    let current = listed.iter().find(|face| face.style == styles.shown.style).filter(|_| at_style).map(|face| face.id);
    let entries: Vec<Entry<Option<FaceId>>> = listed.iter().map(|face| Entry::new(Some(face.id), Label::from(face.style.to_string()))).collect();
    let mut picked = current;
    Row::new().gap(Gap::Item).show(ui, |ui, _| {
        Text::new(words.waterfall_style.clone()).show(ui);
        Select::new(words.waterfall_style.clone(), Bind::bound(&mut picked), &entries).placeholder(words.variable_custom.clone()).show(ui);
    });
    if picked != current
        && let Some(face) = picked.and_then(|id| listed.iter().find(|face| face.id == id))
    {
        store(preview, face.id, styles.own(shown, face));
    }
}

/// A slider with its number field for each listed axis, editing the preview's coordinates.
fn sliders(ui: &mut Ui, shown: &Shown<'_>, face: &FaceRecord, preview: &mut Preview) {
    let held = shown.values(&preview.coords);
    let mut values = held.clone();
    AxisSliders::new(shown.words.variable_axes.clone(), shown.axes, Bind::bound(&mut values))
        .optical_size(OpticalSize::Slider)
        .edit_target(face.id.0)
        .show(ui);
    if values != held {
        store(preview, face.id, values);
    }
}

/// The sample card: the sample's choices, and the sample at the values of `coords`.
fn sample_card(ui: &mut Ui, shown: &Shown<'_>, wide: bool, prefs: &mut VariablePrefs, coords: &BTreeMap<Tag, f32>) {
    let words = shown.words;
    let sources =
        [Entry::new(VariableSample::Sample, words.variable_sample_text.clone()), Entry::new(VariableSample::Text, words.features_your_text.clone())];
    let current = shown.values(coords);
    let look = Look { features: &shown.features, coords: &current };
    let choice = Choice { sources: &sources, source: &mut prefs.sample, size: &mut prefs.size };
    panel::sample_card(ui, words, wide, choice, &mut |_: &mut Ui| {}, &shown.drawn, look);
}

/// The sample at `points` at the axes' defaults and at the values of `coords`, side by side, each
/// on one line.
fn default_and_current(ui: &mut Ui, shown: &Shown<'_>, coords: &BTreeMap<Tag, f32>, points: f32) {
    let defaults: Vec<(Tag, f32)> = shown.axes.iter().map(|axis| (axis.tag, axis.default)).collect();
    let current = shown.values(coords);
    let words = shown.words;
    panel::pair(
        ui,
        &shown.drawn,
        points,
        Lines::One,
        [
            (words.variable_default.as_str().to_owned(), Look { features: &shown.features, coords: &defaults }),
            (words.variable_current.as_str().to_owned(), Look { features: &shown.features, coords: &current }),
        ],
    );
}

/// The CSS bar for the values the preview shows. Returns the declaration when Copy CSS was
/// pressed. Reset to defaults sets every axis to its default and shows the style drawn at the
/// defaults, upright or italic as the shown one, when the family has one.
fn css_bar(ui: &mut Ui, shown: &Shown<'_>, styles: &Styles<'_>, preview: &mut Preview) -> Option<String> {
    let changed = changed(shown.axes, &shown.values(&preview.coords));
    let declaration = format!("font-variation-settings: {};", css(&changed));
    let press = panel::css_bar(ui, shown.words, shown.words.variable_css.clone(), &declaration, Some(!changed.is_empty()));
    if press.reset {
        let defaults: AxisValues = shown.axes.iter().map(|axis| (axis.tag, axis.default)).collect();
        let italic = styles.shown.flags.contains(FaceFlags::ITALIC);
        let plain =
            styles.listed().into_iter().find(|face| face.flags.contains(FaceFlags::ITALIC) == italic && same(&styles.own(shown, face), &defaults));
        store(preview, plain.unwrap_or(styles.shown).id, defaults);
    }
    press.copy.then_some(declaration)
}
