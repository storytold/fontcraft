//! The filter column beside the families: its title with Clear, then the Source, Status,
//! Category, Language, Properties and Look sections, each choice with how many families ticking it
//! would show, and each Look range with how many it shows. It sits where the Fonts panel's filter column sits beside its cards, or over the
//! families' start when the window has no room for it beside them.

use std::path::PathBuf;

use craft::behavior::{ColumnWidth, Flow, Mixed};
use craft::egui::{Rect, Ui};
use craft::i18n::{Direction, Format};
use craft::ui::buttons::Link;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Gap, PaneEdge, Props as _, ShellPane, Show as _, ShowContainer as _, Sizing, clicked};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::{HeaderStrength, Section};
use craft::ui::shell::ShellRegion;
use craft::ui::style::TypeRole;
use craft::ui::value_drag::RangeSlider;
use craft_font_library::traits::script_codes;
use craft_font_library::{Category, FacetCounts, LookCounts, LookRange, Measure, Property, Source, Standing};

use super::{Library, Place};
use crate::filter_rows::{counted_row, radio_column};
use crate::prefs::{self, Filters, LibraryView, ShowFonts};
use crate::scrolls;
use crate::words::LibraryWords;

/// The Category rows in order, each with the categories ticking it asks for.
const CATEGORY_ROWS: [&[Category]; 7] = [
    &[Category::Sans],
    &[Category::Serif],
    &[Category::Slab],
    &[Category::Mono],
    &[Category::ScriptHandwriting],
    &[Category::Display],
    &[Category::Symbols, Category::Maths, Category::Emoji],
];

/// The filters of `view`, to tell when they change.
pub(super) fn of(view: &LibraryView) -> Filters {
    view.filters.clone()
}

/// The column, the line beside it, and the families in a middle `room` wide, for a grid with no
/// gaps: the column as wide as the sidebar starts, narrower in a middle too narrow for samples
/// beside it; the line in the room of the row gap that used to part them, so the families keep
/// their width.
pub(super) fn columns(ui: &Ui, room: f32) -> Vec<ColumnWidth> {
    let tokens = &Env::of(ui).tokens;
    let column = tokens.size.dock.column;
    vec![ColumnWidth::Fixed(width(column, room)), ColumnWidth::Fixed(tokens.space.gap.row), ColumnWidth::fill(1.0)]
}

/// The column's width in a middle `room` wide under the dock column width `column`.
pub(super) fn width(column: f32, room: f32) -> f32 {
    if room < column * 2.5 { column * 0.6 } else { column * 0.7 }
}

/// Shows the column over the start of the families in `rect`, for want of room beside them; it
/// takes the presses on its surface.
pub(super) fn show_over(ui: &mut Ui, rect: Rect, library: &mut Library, words: &LibraryWords) {
    let env = Env::of(ui);
    let (over, _) = Flow::new(rect, env.direction == Direction::Rtl).take_start(width(env.tokens.size.dock.column, rect.width()).min(rect.width()));
    let pane = ShellPane::new("filters").edge(PaneEdge::Start).extent(over.width()).at(over);
    ShellRegion::chrome(pane).senses_surface().label(words.filters.clone()).show(ui, |ui, _| show(ui, library, words));
}

/// Shows the column, which scrolls when it is taller than the room.
pub(super) fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let env = Env::of(ui);
    let format = env.format();
    // Of the whole view, so that no search or filter shows or hides the note under the status counts
    // and moves the column.
    let rest = match &library.place {
        Place::Library(view) => library.query.holds_installed_only(&library.snapshot, &library.marks, view),
        Place::Compare | Place::Catalogue { .. } => false,
    };
    let counts = library.facet_counts().clone();
    let sources = sources(library, words);
    let filters = &mut library.view.filters;
    let mut clear = false;
    scrolls::padded(ui, Stack::new().fill().label(words.filters.clone()), Gap::Row, |ui| {
        Row::new().show(ui, |ui, _| {
            Text::new(words.filters.clone()).role(TypeRole::BodyStrong).show(ui);
            clear = clicked(&Link::new(words.clear_all_filters.clone()).enabled(filters.narrows()).show(ui));
        });

        Section::fixed(words.source_filter.clone()).strength(HeaderStrength::Overline).id_salt("source").show(ui, |ui, _| {
            rows_of(ui, |ui| {
                for (source, name) in &sources {
                    check_row(ui, format, name, counts.source(source), &mut filters.sources, &[prefs::source_id(source)]);
                }
            });
        });

        let rows = [
            (ShowFonts::All, words.status_any.clone(), u64::from(counts.standing(Standing::Any))),
            (ShowFonts::Active, words.badge_active.clone(), u64::from(counts.standing(Standing::Active))),
            (ShowFonts::Inactive, words.badge_inactive.clone(), u64::from(counts.standing(Standing::Inactive))),
        ];
        Section::fixed(words.status_filter.clone()).strength(HeaderStrength::Overline).id_salt("status").show(ui, |ui, _| {
            radio_column(ui, words.status_filter.clone(), format, &mut filters.status, &rows);
            // Installed system fonts are in neither group, so the counts add up only with them.
            if rest {
                Text::new(words.status_rest.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            }
        });

        shared_sections(ui, format, filters, &counts, &Measure::ALL, words);
    });
    if clear {
        library.clear_filters();
    }
}

/// The sections the library's filter column shares with the online fonts': Category, Language, Properties and
/// Look, whose choices in `filters` count for both. `measures` are the Look ranges to show.
pub(crate) fn shared_sections(ui: &mut Ui, format: &Format, filters: &mut Filters, counts: &FacetCounts, measures: &[Measure], words: &LibraryWords) {
    let languages = language_entries(filters, counts, format, words);
    Section::fixed(words.category_filter.clone()).strength(HeaderStrength::Overline).id_salt("category").show(ui, |ui, _| {
        rows_of(ui, |ui| {
            for row in CATEGORY_ROWS {
                let ids: Vec<String> = row.iter().map(|c| c.id().to_owned()).collect();
                let count = row.iter().map(|c| counts.category(*c)).sum();
                check_row(ui, format, category_row_name(row, words), count, &mut filters.categories, &ids);
            }
        });
    });

    Section::fixed(words.language_filter.clone()).strength(HeaderStrength::Overline).id_salt("language").show(ui, |ui, _| {
        Select::new(words.language_filter.clone(), Bind::bound(&mut filters.language), &languages).show(ui);
        Checkbox::new(Bind::bound(&mut filters.every_char)).label(words.every_char.clone()).show(ui);
    });

    Section::fixed(words.properties_filter.clone()).strength(HeaderStrength::Overline).id_salt("properties").show(ui, |ui, _| {
        rows_of(ui, |ui| {
            for property in Property::ALL {
                check_row(ui, format, property_name(property, words), counts.property(property), &mut filters.properties, &[property]);
            }
        });
    });

    Section::fixed(words.look_filter.clone()).strength(HeaderStrength::Overline).id_salt("look").show(ui, |ui, _| {
        for measure in measures {
            look_range(ui, format, counts.look(*measure), &mut filters.looks, *measure, words);
        }
    });
}

/// One choice that narrows the families, which its chip above the list takes out.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Choice {
    /// A ticked source, by its id.
    Source(String),
    /// The status other than Any.
    Status,
    /// A ticked Category row.
    Categories(&'static [Category]),
    /// The chosen language.
    Language,
    /// Only fonts with every character of the sample text.
    EveryChar,
    /// A ticked property.
    Property(Property),
    /// The Look section's range of a measure.
    Look(Measure),
}

impl Choice {
    /// Takes the choice out of `filters`, leaving the others.
    pub(crate) fn remove(&self, filters: &mut Filters) {
        match self {
            Choice::Source(id) => filters.sources.retain(|each| each != id),
            Choice::Status => filters.status = ShowFonts::All,
            Choice::Categories(row) => filters.categories.retain(|id| !row.iter().any(|c| c.id() == id)),
            Choice::Language => filters.language.clear(),
            Choice::EveryChar => filters.every_char = false,
            Choice::Property(property) => filters.properties.retain(|each| each != property),
            Choice::Look(measure) => filters.looks.retain(|range| range.measure != *measure),
        }
    }
}

/// The choices that narrow the families, each with its name, in the column's order.
pub(super) fn chosen(library: &Library, words: &LibraryWords) -> Vec<(Choice, Label)> {
    let filters = &library.view.filters;
    let known = sources(library, words);
    let mut chosen: Vec<(Choice, Label)> = Vec::new();
    for (source, name) in &known {
        let id = prefs::source_id(source);
        if filters.sources.contains(&id) {
            chosen.push((Choice::Source(id), name.clone()));
        }
    }
    // A ticked folder the library no longer lists still narrows, so it gets a chip by its path.
    for id in filters.sources.iter().filter(|id| !known.iter().any(|(source, _)| prefs::source_id(source) == **id)) {
        chosen.push((Choice::Source(id.clone()), Label::from(id.clone())));
    }
    match filters.status {
        ShowFonts::All => {}
        ShowFonts::Active => chosen.push((Choice::Status, words.badge_active.clone())),
        ShowFonts::Inactive => chosen.push((Choice::Status, words.badge_inactive.clone())),
    }
    chosen.extend(chosen_shared(filters, &Measure::ALL, words));
    chosen
}

/// The choices of `filters` in the sections of [`shared_sections`] with these `measures`, each with its name, in
/// the column's order.
pub(crate) fn chosen_shared(filters: &Filters, measures: &[Measure], words: &LibraryWords) -> Vec<(Choice, Label)> {
    let mut chosen = Vec::new();
    let categories = filters.categories();
    for row in CATEGORY_ROWS.into_iter().filter(|row| row.iter().any(|c| categories.contains(c))) {
        chosen.push((Choice::Categories(row), category_row_name(row, words).clone()));
    }
    let language = filters.language.trim();
    if !language.is_empty() {
        let name = canonical_script(language).map_or_else(|| Label::from(language.to_owned()), |code| words.script_name(code));
        chosen.push((Choice::Language, name));
    }
    if filters.every_char {
        chosen.push((Choice::EveryChar, words.every_char.clone()));
    }
    for property in Property::ALL.into_iter().filter(|p| filters.properties.contains(p)) {
        chosen.push((Choice::Property(property), property_name(property, words).clone()));
    }
    for measure in measures {
        if let Some(range) = filters.looks.iter().find(|range| range.measure == *measure && range.narrows()) {
            let name = words.look_chip.fill(&[("measure", measure_name(*measure, words).as_str()), ("range", &range_name(range, words))]);
            chosen.push((Choice::Look(*measure), Label::from(name.to_string())));
        }
    }
    chosen
}

/// Every source the Source section lists with its name: the system's fonts, the downloaded
/// ones, then each library folder by its label.
fn sources(library: &Library, words: &LibraryWords) -> Vec<(Source, Label)> {
    let roots: Vec<PathBuf> = library.marks().data().folders.iter().map(|f| f.path.clone()).collect();
    let labels = library.sources.folder_labels(&roots, words);
    let mut sources = vec![(Source::System, words.source_system.clone()), (Source::Store, words.source_store.clone())];
    // With the computer's fonts left out of the library, choosing them would find nothing.
    if !library.show_system {
        sources.remove(0);
    }
    sources.extend(roots.into_iter().zip(labels).map(|(path, label)| (Source::Folder(path), Label::from(label))));
    sources
}

fn category_row_name<'w>(row: &[Category], words: &'w LibraryWords) -> &'w Label {
    match row {
        [one] => words.category_name(*one),
        _ => &words.category_non_text,
    }
}

fn property_name(property: Property, words: &LibraryWords) -> &Label {
    match property {
        Property::Variable => &words.property_variable,
        Property::Monospaced => &words.property_monospaced,
        Property::Italics => &words.property_italics,
    }
}

pub(super) fn measure_name(measure: Measure, words: &LibraryWords) -> &Label {
    match measure {
        Measure::Weight => &words.measure_weight,
        Measure::Width => &words.measure_width,
        Measure::XHeight => &words.measure_x_height,
        Measure::Contrast => &words.measure_contrast,
    }
}

/// The name of step `step` of `measure`, lowest first ([`Measure::steps`]).
pub(super) fn step_name(measure: Measure, step: u8, words: &LibraryWords) -> &Label {
    let names: [&Label; LookCounts::MOST_STEPS] = match measure {
        Measure::Weight => [
            &words.weight_thin,
            &words.weight_extra_light,
            &words.weight_light,
            &words.weight_regular,
            &words.weight_medium,
            &words.weight_semibold,
            &words.weight_bold,
            &words.weight_extra_bold,
            &words.weight_black,
        ],
        Measure::Width => [
            &words.width_ultra_condensed,
            &words.width_extra_condensed,
            &words.width_condensed,
            &words.width_semi_condensed,
            &words.width_normal,
            &words.width_semi_expanded,
            &words.width_expanded,
            &words.width_extra_expanded,
            &words.width_ultra_expanded,
        ],
        Measure::XHeight => {
            let last = &words.size_very_large;
            [&words.size_very_small, &words.size_small, &words.size_medium, &words.size_large, last, last, last, last, last]
        }
        Measure::Contrast => {
            let last = &words.contrast_very_high;
            [&words.contrast_monoline, &words.contrast_low, &words.contrast_medium, &words.contrast_high, last, last, last, last, last]
        }
    };
    names[usize::from(step.min(measure.top()))]
}

/// The steps `range` covers: Any over all of them, one step's name, or "from to to".
fn range_name(range: &LookRange, words: &LibraryWords) -> String {
    let (low, high) = (range.low(), range.high());
    if !range.narrows() {
        words.look_any.as_str().to_owned()
    } else if low == high {
        step_name(range.measure, low, words).as_str().to_owned()
    } else {
        let (from, to) = (step_name(range.measure, low, words), step_name(range.measure, high, words));
        words.look_range.fill(&[("from", from.as_str()), ("to", to.as_str())]).to_string()
    }
}

/// The Look section's range of `measure` in `looks`: its name with how many families the range
/// shows, a slider with a thumb for each end over its steps, the steps it covers, and while it
/// narrows, how many fonts it leaves out for want of anything to measure. A range over every step
/// leaves `looks`.
fn look_range(ui: &mut Ui, format: &Format, counts: LookCounts, looks: &mut Vec<LookRange>, measure: Measure, words: &LibraryWords) {
    let range = looks.iter().find(|range| range.measure == measure).copied().unwrap_or_else(|| LookRange::any(measure));
    let name = measure_name(measure, words);
    let shown = format.integer(u64::from(counts.shown(&range)));
    let steps = range_name(&range, words);
    counted_row(ui, shown.clone(), |ui| {
        Text::new(name.clone()).show(ui);
    });
    let top = measure.top();
    let mut ends = (Mixed::Same(f64::from(range.low())), Mixed::Same(f64::from(range.high())));
    RangeSlider::new(Bind::bound(&mut ends), 0.0..=f64::from(top))
        .step(1.0)
        .ticks(usize::from(top))
        .readout(steps.clone())
        .label(name.clone())
        .description(shown)
        .id_salt(measure.id())
        .sizing(Sizing::FillWidth)
        .show(ui);
    Text::new(steps).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    if range.narrows() && counts.unknown > 0 {
        let unknown = words.look_unknown.text(u64::from(counts.unknown), &format.integer(u64::from(counts.unknown)));
        Text::new(unknown).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    }
    let step = |end: &Mixed<f64>, was: u8| end.same().map_or(was, |v| v.round().clamp(0.0, f64::from(top)) as u8);
    let picked = LookRange { measure, from: step(&ends.0, range.low()), to: step(&ends.1, range.high()) };
    if (picked.low(), picked.high()) != (range.low(), range.high()) {
        looks.retain(|each| each.measure != measure);
        if picked.narrows() {
            looks.push(picked);
        }
    }
}

/// The script code the library knows for `code` (any case), when it names one.
fn canonical_script(code: &str) -> Option<&'static str> {
    let code = code.trim();
    script_codes().map(|(name, _)| name).find(|name| !code.is_empty() && name.eq_ignore_ascii_case(code))
}

/// The Language select's entries: any language, then each writing system some family covers,
/// by name with the number of families choosing it would show, and the chosen one even when it
/// would show none. Symbols, maths and emoji are categories, not writing systems.
fn language_entries(filters: &Filters, counts: &FacetCounts, format: &Format, words: &LibraryWords) -> Vec<Entry<String>> {
    let option = |value: &str, name: &Label, count: u32| {
        Entry::new(value.to_owned(), words.script_option.fill(&[("name", name.as_str()), ("count", &format.integer(u64::from(count)))]))
    };
    let mut entries = vec![option("", &words.any_language, counts.any_script)];
    for (code, _) in script_codes().filter(|(code, _)| !code.starts_with('Z')) {
        let count = counts.script(code);
        if count == 0 && !code.eq_ignore_ascii_case(filters.language.trim()) {
            continue;
        }
        entries.push(option(code, &words.script_name(code), count));
    }
    entries
}

/// A section's rows, each a control high with no gap between them, as a list's rows stand.
fn rows_of(ui: &mut Ui, mut body: impl FnMut(&mut Ui)) {
    Stack::new().gap(Gap::None).show(ui, |ui, _| body(ui));
}

/// A check box named `name` that is on while `ticked` holds any of `choice`; ticking it puts
/// them all in, unticking takes them all out. `count` stands at the row's end and in the box's
/// description, and a choice that would show nothing greys out unless it is on.
fn check_row<T: Clone + PartialEq>(ui: &mut Ui, format: &Format, name: &Label, count: u32, ticked: &mut Vec<T>, choice: &[T]) {
    let was = choice.iter().any(|each| ticked.contains(each));
    let mut on = was;
    let shown = format.integer(u64::from(count));
    counted_row(ui, shown.clone(), |ui| {
        Checkbox::new(Bind::bound(&mut on)).label(name.clone()).description(shown.clone()).tooltip(name.clone()).enabled(was || count > 0).show(ui);
    });
    if on && !was {
        ticked.extend(choice.iter().cloned());
    } else if !on && was {
        ticked.retain(|each| !choice.contains(each));
    }
}
