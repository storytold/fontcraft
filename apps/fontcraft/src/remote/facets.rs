//! What the library's filters ask of the online families: each family's categories, scripts, properties and look as
//! the index gives them, and how many families each choice would show.

use craft::font_manager::index::Family;
use craft_font_library::traits::script_codes;
use craft_font_library::{Category, FacetCounts, Look, LookCounts, LookRange, Measure, Property};

use crate::fonts::category_of;
use crate::prefs::Filters;
use crate::remote::app::{ShowFilter, list_file};

/// The Look ranges the index has figures for. Its files give their weight and width; the x-height and the contrast
/// are measured on a font's outlines, which only an installed font has here.
pub(crate) const MEASURES: [Measure; 2] = [Measure::Weight, Measure::Width];

/// What the filters ask about one family of the index.
pub(crate) struct FamilyFacts {
    categories: Vec<Category>,
    /// Bits of [`script_codes`].
    scripts: u128,
    properties: Vec<Property>,
    look: Option<Look>,
}

impl FamilyFacts {
    pub(crate) fn of(family: &Family) -> FamilyFacts {
        let mono = family.categories.iter().any(|c| c == "MONOSPACE");
        let italic = family.files.iter().any(|f| f.is_italic() || f.axes.iter().any(|a| a.tag == "ital" || a.tag == "slnt"));
        let has = [(Property::Variable, family.files.iter().any(|f| f.is_variable())), (Property::Monospaced, mono), (Property::Italics, italic)];
        FamilyFacts {
            categories: categories(family),
            scripts: script_set(family),
            properties: has.into_iter().filter(|(_, has)| *has).map(|(property, _)| property).collect(),
            // The family's look is its regular style's, as for a family of the library.
            look: list_file(family).map(|file| Look {
                weight: if file.has_weight(400, file.is_italic()) { 400 } else { file.weight },
                width_ratio: if file.has_normal_width() { 1.0 } else { file.width / 100.0 },
                x_height: None,
                contrast: None,
            }),
        }
    }

    /// Whether the family is for one of the scripts in `bits`, the library's bits of [`script_codes`].
    pub(crate) fn has_script_in(&self, bits: u128) -> bool {
        self.scripts & bits != 0
    }

    fn step(&self, measure: Measure) -> Option<u8> {
        self.look.as_ref().and_then(|look| measure.step(look))
    }
}

/// Every category of `family` in the library's terms: symbols, maths or emoji alone for a family of nothing else,
/// and slab too for a serif the index tags so.
fn categories(family: &Family) -> Vec<Category> {
    let main = category_of(family);
    if main.is_some_and(|c| !c.is_text()) {
        return main.into_iter().collect();
    }
    let mut all: Vec<Category> = family
        .categories
        .iter()
        .filter_map(|name| match name.as_str() {
            "SANS_SERIF" => Some(Category::Sans),
            "SERIF" => Some(Category::Serif),
            "DISPLAY" => Some(Category::Display),
            "HANDWRITING" => Some(Category::ScriptHandwriting),
            "MONOSPACE" => Some(Category::Mono),
            _ => None,
        })
        .collect();
    if family.tags.iter().any(|tag| tag == "Serif/Slab") {
        all.push(Category::Slab);
    }
    if all.is_empty() {
        all.push(Category::Other);
    }
    all
}

/// The library's bits for the scripts of `family`.
pub(crate) fn script_set(family: &Family) -> u128 {
    family.scripts.iter().fold(0, |bits, code| bits | script_bits(code))
}

/// The library's bits for a script code of the index, which names Japanese, Chinese and Korean writing as a whole.
fn script_bits(code: &str) -> u128 {
    let parts: &[&str] = match code {
        "Jpan" => &["Hira", "Kana", "Hani"],
        "Hrkt" => &["Hira", "Kana"],
        "Hans" | "Hant" => &["Hani"],
        "Kore" => &["Hang"],
        _ => &[code],
    };
    script_codes().filter(|(have, _)| parts.iter().any(|part| have.eq_ignore_ascii_case(part))).fold(0, |bits, (_, bit)| bits | bit)
}

/// The families the filters keep, and how many each choice would show.
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) families: Vec<usize>,
    pub(crate) counts: FacetCounts,
    /// Families per install state, in the order of [`ShowFilter`].
    pub(crate) shows: [u32; 3],
}

/// The filters set, and what the panel knows of each family by its position.
pub(crate) struct Asked<'a> {
    pub(crate) filters: &'a Filters,
    pub(crate) show: ShowFilter,
    pub(crate) installed: &'a dyn Fn(usize) -> bool,
}

/// Runs the filters over `candidates`, positions in `facts`. As in the library, a choice is counted over every filter
/// but those of its own group.
pub(crate) fn find(facts: &[FamilyFacts], candidates: impl IntoIterator<Item = usize>, asked: &Asked<'_>) -> Found {
    let filters = asked.filters;
    let ticked = filters.categories();
    let code = filters.language.trim();
    let script = script_codes().find(|(have, _)| have.eq_ignore_ascii_case(code)).map_or(0, |(_, bit)| bit);
    let ranges = MEASURES.map(|m| filters.looks.iter().find(|range| range.measure == m).copied().unwrap_or_else(|| LookRange::any(m)));

    let mut found = Found::default();
    let mut scripts = vec![0u32; script_codes().count()];
    for i in candidates {
        let Some(family) = facts.get(i) else { continue };
        let installed = (asked.installed)(i);
        let category = ticked.is_empty() || family.categories.iter().any(|c| ticked.contains(c));
        let covers = code.is_empty() || family.scripts & script != 0;
        let properties = filters.properties.iter().all(|p| family.properties.contains(p));
        let looks = ranges.map(|range| !range.narrows() || family.step(range.measure).is_some_and(|s| (range.low()..=range.high()).contains(&s)));
        let show = match asked.show {
            ShowFilter::All => true,
            ShowFilter::Installed => installed,
            ShowFilter::NotInstalled => !installed,
        };
        let out = [category, covers, properties, show].into_iter().chain(looks).filter(|kept| !kept).count();
        // Whether every filter but this one keeps the family.
        let but = |kept: bool| out == usize::from(!kept);
        let counts = &mut found.counts;
        if out == 0 {
            found.families.push(i);
            for (count, property) in counts.properties.iter_mut().zip(Property::ALL) {
                *count += u32::from(family.properties.contains(&property));
            }
        }
        if but(category) {
            for (count, c) in counts.categories.iter_mut().zip(Category::ALL) {
                *count += u32::from(family.categories.contains(&c));
            }
        }
        if but(covers) {
            counts.any_script += 1;
            for (count, (_, bit)) in scripts.iter_mut().zip(script_codes()) {
                *count += u32::from(family.scripts & bit != 0);
            }
        }
        if but(show) {
            found.shows[0] += 1;
            found.shows[if installed { 1 } else { 2 }] += 1;
        }
        for (range, kept) in ranges.iter().zip(looks) {
            if but(kept)
                && let Some(count) = Measure::ALL.iter().position(|m| *m == range.measure).and_then(|at| counts.looks.get_mut(at))
            {
                add(count, family.step(range.measure));
            }
        }
    }
    found.counts.scripts = script_codes().zip(scripts).filter(|(_, n)| *n > 0).map(|((code, _), n)| (code, n)).collect();
    found
}

/// Counts a family on `step` of a measure, or among those without one.
fn add(counts: &mut LookCounts, step: Option<u8>) {
    match step.and_then(|step| counts.steps.get_mut(usize::from(step))) {
        Some(count) => *count += 1,
        None => counts.unknown += 1,
    }
}
