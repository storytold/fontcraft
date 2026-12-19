//! Queries over a [`Snapshot`] and the user's marks: the families a [`View`] holds, search over
//! their names, smart filters, sorting, and the counts the sidebar shows.
//!
//! A [`QueryEngine`] keeps three layers of work and redoes one only when its inputs change:
//!
//! - per snapshot generation: each family's folded search text and its facets (automatic tags,
//!   class, scripts, category, main script, formats, properties, look, number of styles, day
//!   added);
//! - per generation, marks revision, activation revision and day: the families of every collection and tag, of the
//!   favourites, of Recent and of each smart filter asked for, and the sidebar counts;
//! - the last result, by view, query, filters, sort and grouping. A query that narrows the last
//!   one (each word of the last query is inside a word of the new one, as while typing) filters
//!   the last result instead of starting over. The last [`FacetCounts`] are kept the same way.
//!
//! Results are family indices into the snapshot they came from, tagged with its generation;
//! [`Results::keys`] maps them to [`FamilyKey`]s. Keep keys, never indices.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, NaiveDate};
use craft::i18n::Folder;
use serde::{Deserialize, Serialize};

use crate::activity::{ActivationIndex, FamilyActivity};
use crate::coverage;
use crate::face::{FaceFlags, FamilyKey, Origin, Origins};
use crate::marks::{Field, LibraryData, MarkId, MarksStore, Op, Rule, SmartFilter};
use crate::service::day_of;
use crate::snapshot::{Family, Snapshot};
mod search;

pub use search::SearchProblem;
use search::{Places, Search, Term};

use crate::traits::{
    Category, Measure, TAG_BLACKLETTER, TAG_DECORATIVE, TAG_HANDWRITTEN, TAG_MONO, TAG_SANS, TAG_SCRIPT, TAG_SERIF, TAG_SLAB, script_codes, tag_names,
};

/// How many days [`View::Recent`] looks back unless [`QueryEngine::set_recent_days`] says
/// otherwise.
pub const RECENT_DAYS: u32 = 30;

/// The automatic tags that name a design class.
const CLASS_TAGS: u32 = TAG_SERIF | TAG_SLAB | TAG_SANS | TAG_SCRIPT | TAG_MONO | TAG_HANDWRITTEN | TAG_BLACKLETTER | TAG_DECORATIVE;

/// The file formats a family's copies come in, by the names a smart-filter rule uses. A file
/// without one of these extensions is a Mac suitcase.
const FORMATS: [(&str, u8); 7] =
    [("ttf", 1), ("otf", 1 << 1), ("ttc", 1 << 2), ("otc", 1 << 3), ("suitcase", 1 << 4), ("woff", 1 << 5), ("woff2", 1 << 6)];

/// Whether a family's activation is one an Activation rule names.
pub type ActivationTest = fn(&FamilyActivity) -> bool;

/// The values an Activation rule names, and the families each holds.
pub const ACTIVATION: [(&str, ActivationTest); 7] = [
    ("active", FamilyActivity::is_active),
    ("partly-active", FamilyActivity::is_partly_active),
    ("inactive", FamilyActivity::is_inactive),
    ("waiting", |f| f.waiting > 0),
    ("conflict", |f| f.conflict > 0),
    ("damaged", |f| f.damaged > 0),
    ("installed", |f| f.installed > 0),
];

/// Which families to look at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum View {
    /// Every family: the library's and the installed fonts.
    #[default]
    All,
    /// Families with a face the library first saw in the last [`RECENT_DAYS`] days (or what
    /// [`QueryEngine::set_recent_days`] set). Faces installed only in the system don't count, so
    /// a system update doesn't fill it.
    Recent,
    /// Families with a favourite face.
    Favourites,
    /// Families with a face in the collection.
    Collection(MarkId),
    /// Families with a face that has the tag.
    Tag(MarkId),
    /// Families the smart filter matches.
    SmartFilter(MarkId),
    /// Families with a copy of a face in this folder or below it.
    Folder(PathBuf),
    /// Families with an active face ([`FamilyActivity::is_active`]).
    Active,
    /// Families with no active face that are not wholly installed ([`FamilyActivity::is_inactive`]).
    Inactive,
    /// Families with a wanted face that is waiting, held back or refused, and families with a face
    /// in the library's folders more than once ([`Snapshot::family_copies`]).
    NeedsAttention,
    /// Families with an installed copy of a face: from anywhere, or from one [`Origin`].
    Installed(Option<Origin>),
    /// Families with a face in the library's folders.
    Folders,
}

impl View {
    /// Whether [`Request::show_non_text`] applies: in every family, the installed ones and Recent.
    /// The user's own views (collections, tags, smart filters, folders, …) show what they hold.
    pub fn can_hide_non_text(&self) -> bool {
        matches!(self, View::All | View::Recent | View::Installed(_))
    }
}

/// The order of results. Ties are in name order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sort {
    /// By folded family name.
    #[default]
    Name,
    /// By folded family name, from Z to A.
    NameDescending,
    /// The family with the newest face first.
    RecentlyAdded,
    /// The family with the most faces first.
    Styles,
}

/// Which families a request keeps by where they stand in activation, as the families' badges
/// say it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Standing {
    /// Every family.
    #[default]
    Any,
    /// Families with an active face ([`FamilyActivity::is_active`]).
    Active,
    /// Families with no active face that are not wholly installed ([`FamilyActivity::is_inactive`]).
    Inactive,
}

impl Standing {
    /// Every standing, in the order a filter lists them.
    pub const ALL: [Standing; 3] = [Standing::Any, Standing::Active, Standing::Inactive];
}

/// Where a family's fonts come from, for [`Request::sources`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Installed on the system ([`Origins::SYSTEM`]).
    System,
    /// Downloaded into a font store ([`Origins::STORE`]).
    Store,
    /// A copy in this folder or below it.
    Folder(PathBuf),
}

/// What a family can have besides its category and scripts, for [`Request::properties`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Property {
    /// A variable face.
    Variable,
    /// Monospaced: a fixed-pitch face, or the family's class says so.
    Monospaced,
    /// An italic face.
    Italics,
}

impl Property {
    /// Every property, in the order a filter lists them.
    pub const ALL: [Property; 3] = [Property::Variable, Property::Monospaced, Property::Italics];

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A range of steps of one [`Measure`], for [`Request::looks`]: the families whose look is on a
/// step from `from` to `to` (in either order) stay, and one without the measure is left out. A
/// range over every step narrows nothing, so it keeps those too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LookRange {
    /// What it measures.
    pub measure: Measure,
    /// One end, a step of the measure ([`Measure::steps`]).
    pub from: u8,
    /// The other end.
    pub to: u8,
}

impl LookRange {
    /// The range over every step of `measure`.
    pub fn any(measure: Measure) -> LookRange {
        LookRange { measure, from: 0, to: measure.top() }
    }

    /// The lower end, a step of the measure.
    pub fn low(&self) -> u8 {
        self.from.min(self.to).min(self.measure.top())
    }

    /// The upper end, a step of the measure.
    pub fn high(&self) -> u8 {
        self.from.max(self.to).min(self.measure.top())
    }

    /// Whether it leaves out a step.
    pub fn narrows(&self) -> bool {
        self.low() > 0 || self.high() < self.measure.top()
    }
}

/// What to show: a view, narrowed by a search and the filters, in an order. Within a filter
/// that takes a list, a family that matches any entry stays; an empty list keeps every family.
/// The filters combine: a family stays when every one keeps it. The default narrows nothing and
/// shows every family.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Request {
    /// Which families to look at.
    pub view: View,
    /// The search box's text: words that must all appear (folded, anywhere) in a family's names,
    /// styles, designers, foundries or tag names, with `-` words left out, `+` words of which one
    /// matches, quoted phrases and `name:value` filters ([`search`], `docs/search.md`).
    pub query: String,
    /// The order.
    pub sort: Sort,
    /// Only families from one of these sources.
    pub sources: Vec<Source>,
    /// Only families of this standing in activation.
    pub standing: Standing,
    /// Only families of one of these categories.
    pub categories: Vec<Category>,
    /// An ISO 15924 script code (any case): only families that cover the script. A code the
    /// library doesn't know finds nothing. Empty: any script.
    pub script: String,
    /// Only families with every one of these properties.
    pub properties: Vec<Property>,
    /// Only families whose look is in every one of these ranges.
    pub looks: Vec<LookRange>,
    /// Symbol, maths and emoji families show in the views that can hide them
    /// ([`View::can_hide_non_text`]). Asking for any category shows them anyway.
    pub show_non_text: bool,
    /// The sample text. A family that can draw less than half of its distinct characters
    /// ([`coverage::text_chars`]) can't show it and is left out; empty: every family can.
    pub text: String,
    /// A family that can't draw every character of [`Request::text`] can't show it.
    pub every_char: bool,
    /// The families that can't show [`Request::text`] stay in the results
    /// ([`Results::can_show`] tells them apart).
    pub show_unfit: bool,
}

impl Default for Request {
    fn default() -> Request {
        Request {
            view: View::default(),
            query: String::new(),
            sort: Sort::default(),
            sources: Vec::new(),
            standing: Standing::Any,
            categories: Vec::new(),
            script: String::new(),
            properties: Vec::new(),
            looks: Vec::new(),
            show_non_text: true,
            text: String::new(),
            every_char: false,
            show_unfit: false,
        }
    }
}

/// The sources a [`Request`] asks for; none asked keeps every family.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Sources {
    system: bool,
    store: bool,
    folders: Vec<PathBuf>,
}

impl Sources {
    fn any(&self) -> bool {
        !self.system && !self.store && self.folders.is_empty()
    }
}

/// The per-family filters of a [`Request`] besides its view and search.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Narrowing {
    sources: Sources,
    standing: Standing,
    /// A bit per [`Category`] asked for; zero: any category.
    categories: u16,
    /// The script bit asked for (zero for an unknown code); `None`: any script.
    script: Option<u128>,
    /// A bit per [`Property`] asked for.
    properties: u8,
    /// The steps asked for of each [`Measure`], in [`Measure::ALL`] order, lowest and highest;
    /// `None`: any look. A lowest above the highest keeps no family.
    looks: [Option<(u8, u8)>; Measure::ALL.len()],
    /// The view hides the families not for text, unless a category is asked for.
    hide: bool,
    /// The sample text's characters ([`coverage::text_chars`]); empty: every family can show it.
    chars: Vec<char>,
    /// Families must draw every one of `chars`.
    every_char: bool,
    /// Families that can't show the text stay.
    show_unfit: bool,
}

impl Narrowing {
    fn of(request: &Request) -> Narrowing {
        let script = Some(request.script.trim())
            .filter(|code| !code.is_empty())
            .map(|code| script_codes().find(|(name, _)| name.eq_ignore_ascii_case(code)).map_or(0, |(_, bit)| bit));
        let mut sources = Sources::default();
        for source in &request.sources {
            match source {
                Source::System => sources.system = true,
                Source::Store => sources.store = true,
                Source::Folder(path) if !sources.folders.contains(path) => sources.folders.push(path.clone()),
                Source::Folder(_) => {}
            }
        }
        sources.folders.sort();
        let mut looks = [None; Measure::ALL.len()];
        for range in request.looks.iter().filter(|range| range.narrows()) {
            if let Some(slot) = looks.get_mut(range.measure as usize) {
                let (low, high) = slot.unwrap_or((0, u8::MAX));
                *slot = Some((low.max(range.low()), high.min(range.high())));
            }
        }
        Narrowing {
            sources,
            standing: request.standing,
            categories: request.categories.iter().fold(0, |bits, c| bits | category_bit(*c)),
            script,
            properties: request.properties.iter().fold(0, |bits, p| bits | p.bit()),
            looks,
            hide: !request.show_non_text && request.view.can_hide_non_text(),
            chars: coverage::text_chars(&request.text),
            every_char: request.every_char,
            show_unfit: request.show_unfit,
        }
    }

    /// Whether the text rule keeps family `i`: it can show the text, or those that can't stay.
    fn text_keeps(&self, fit: Option<&TextFit>, i: u32) -> bool {
        self.show_unfit || fit.is_none_or(|fit| fit.can_show(i, self.every_char))
    }

    fn category_keeps(&self, facet: &Facets) -> bool {
        if self.categories == 0 { !(self.hide && !facet.category.is_text()) } else { self.categories & category_bit(facet.category) != 0 }
    }

    fn script_keeps(&self, facet: &Facets) -> bool {
        self.script.is_none_or(|bit| facet.scripts & bit != 0)
    }

    fn properties_keep(&self, facet: &Facets) -> bool {
        facet.properties & self.properties == self.properties
    }

    /// Whether the range of `measure` keeps the family of `facet`.
    fn look_keeps(&self, facet: &Facets, measure: Measure) -> bool {
        let at = measure as usize;
        match self.looks.get(at).copied().flatten() {
            None => true,
            Some((low, high)) => facet.look.get(at).copied().flatten().is_some_and(|step| (low..=high).contains(&step)),
        }
    }

    /// Whether every range but that of `except` keeps the family of `facet`.
    fn looks_keep(&self, facet: &Facets, except: Option<Measure>) -> bool {
        Measure::ALL.into_iter().filter(|m| Some(*m) != except).all(|m| self.look_keeps(facet, m))
    }
}

fn category_bit(category: Category) -> u16 {
    1 << category as u16
}

/// How many families each filter choice would show for the request they were counted for
/// ([`QueryEngine::facet_counts`]): each counted over the view, the search and every other
/// filter, so a count is what the request shows with that choice added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FacetCounts {
    /// Families installed on the system.
    pub system: u32,
    /// Families downloaded into a font store.
    pub store: u32,
    /// Families under each library folder, in the library's order.
    pub folders: Vec<(PathBuf, u32)>,
    /// Families of each standing, in [`Standing::ALL`] order.
    pub standings: [u32; Standing::ALL.len()],
    /// Families of each category, in [`Category::ALL`] order. Asking for a category shows the
    /// hidden families of it.
    pub categories: [u32; Category::ALL.len()],
    /// Families that cover each script, by ISO 15924 code, in script-set order; scripts without
    /// any left out.
    pub scripts: Vec<(&'static str, u32)>,
    /// Families the request shows with no script chosen.
    pub any_script: u32,
    /// Families with each property, in [`Property::ALL`] order.
    pub properties: [u32; Property::ALL.len()],
    /// The families on each step of each measure, in [`Measure::ALL`] order.
    pub looks: [LookCounts; Measure::ALL.len()],
    /// Symbol, maths and emoji families the request hides ([`Request::show_non_text`]).
    pub hidden: u32,
}

impl FacetCounts {
    /// The families of `source`.
    pub fn source(&self, source: &Source) -> u32 {
        match source {
            Source::System => self.system,
            Source::Store => self.store,
            Source::Folder(path) => self.folders.iter().find(|(p, _)| p == path).map_or(0, |(_, n)| *n),
        }
    }

    /// The families of `category`.
    pub fn category(&self, category: Category) -> u32 {
        self.categories.get(category as usize).copied().unwrap_or(0)
    }

    /// The families of the script with ISO 15924 code `code` (any case).
    pub fn script(&self, code: &str) -> u32 {
        self.scripts.iter().find(|(c, _)| c.eq_ignore_ascii_case(code)).map_or(0, |(_, n)| *n)
    }

    /// The families of `standing`.
    pub fn standing(&self, standing: Standing) -> u32 {
        self.standings.get(standing as usize).copied().unwrap_or(0)
    }

    /// The families with `property`.
    pub fn property(&self, property: Property) -> u32 {
        self.properties.get(property as usize).copied().unwrap_or(0)
    }

    /// The families on each step of `measure`.
    pub fn look(&self, measure: Measure) -> LookCounts {
        self.looks.get(measure as usize).copied().unwrap_or_default()
    }
}

/// The families on each step of one [`Measure`], counted over every filter but its own range, and
/// those without the measure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LookCounts {
    /// The families on each step, lowest first; steps past the measure's own count none.
    pub steps: [u32; LookCounts::MOST_STEPS],
    /// The families with nothing to measure it on.
    pub unknown: u32,
}

impl LookCounts {
    /// The most steps a measure has.
    pub const MOST_STEPS: usize = 9;

    /// The families `range` would show: those on its steps, and the unknown ones too when it
    /// narrows nothing.
    pub fn shown(&self, range: &LookRange) -> u32 {
        let on: u32 = self.steps.iter().take(usize::from(range.high()) + 1).skip(usize::from(range.low())).sum();
        if range.narrows() { on } else { on + self.unknown }
    }
}

/// The families a [`Request`] found, as indices into [`Snapshot::families`] of the snapshot with
/// [`Results::generation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Results {
    generation: u64,
    families: Arc<[u32]>,
    /// What each family misses of the request's text; `None` without text.
    fit: Option<Arc<TextFit>>,
    every_char: bool,
    /// How many families the view, search and filters keep that can't show the text.
    unfit: u32,
}

/// How many of a sample text's characters each family of one snapshot generation can't draw.
#[derive(Debug, PartialEq, Eq)]
struct TextFit {
    generation: u64,
    chars: Vec<char>,
    /// By family index. A family whose characters aren't known yet misses none.
    missing: Box<[u32]>,
}

impl TextFit {
    fn build(snapshot: &Snapshot, chars: Vec<char>) -> TextFit {
        let missing = snapshot.families.iter().map(|f| snapshot.sample_coverage(f).map_or(0, |c| c.missing(&chars) as u32)).collect();
        TextFit { generation: snapshot.generation, chars, missing }
    }

    fn missing(&self, i: u32) -> u32 {
        self.missing.get(i as usize).copied().unwrap_or(0)
    }

    fn can_show(&self, i: u32, every_char: bool) -> bool {
        coverage::can_show(self.missing(i) as usize, self.chars.len(), every_char)
    }
}

impl Results {
    /// The generation of the snapshot the indices belong to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The indices into [`Snapshot::families`], in order; valid only for [`Results::generation`].
    pub fn indices(&self) -> &[u32] {
        &self.families
    }

    /// How many families were found.
    pub fn len(&self) -> usize {
        self.families.len()
    }

    /// Whether nothing was found.
    pub fn is_empty(&self) -> bool {
        self.families.is_empty()
    }

    /// The families found, from `snapshot`; nothing when it is another generation.
    pub fn families<'a>(&'a self, snapshot: &'a Snapshot) -> impl Iterator<Item = &'a Family> + 'a {
        let current = snapshot.generation == self.generation;
        self.families.iter().filter(move |_| current).filter_map(|&i| snapshot.families.get(i as usize))
    }

    /// The keys of the families found, from `snapshot`; nothing when it is another generation.
    pub fn keys<'a>(&'a self, snapshot: &'a Snapshot) -> impl Iterator<Item = &'a FamilyKey> + 'a {
        self.families(snapshot).map(|f| &f.key)
    }

    /// How many distinct characters of the request's text family `index` can't draw; 0 without
    /// text.
    pub fn missing(&self, index: u32) -> u32 {
        self.fit.as_ref().map_or(0, |fit| fit.missing(index))
    }

    /// Whether family `index` can show the request's text ([`Request::text`]).
    pub fn can_show(&self, index: u32) -> bool {
        self.fit.as_ref().is_none_or(|fit| fit.can_show(index, self.every_char))
    }

    /// How many families the view, search and filters keep that can't show the request's text:
    /// left out, or shown anyway with [`Request::show_unfit`].
    pub fn unfit(&self) -> u32 {
        self.unfit
    }
}

/// How many families each sidebar entry holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Every family.
    pub all: u32,
    /// [`View::Recent`].
    pub recent: u32,
    /// [`View::Favourites`].
    pub favourites: u32,
    /// Each collection, tag and smart filter, by id.
    pub marks: HashMap<MarkId, u32>,
    /// Each library folder, by path.
    pub folders: HashMap<PathBuf, u32>,
    /// [`View::Active`].
    pub active: u32,
    /// [`View::Inactive`].
    pub inactive: u32,
    /// [`View::NeedsAttention`].
    pub attention: u32,
    /// [`View::Installed`] from anywhere.
    pub installed: u32,
    /// [`View::Installed`] from the system.
    pub system: u32,
    /// [`View::Installed`] from a font store.
    pub store: u32,
    /// [`View::Folders`].
    pub library: u32,
}

impl Counts {
    /// The count of `view`; `None` for a folder that isn't a library folder, or an unknown id.
    pub fn of(&self, view: &View) -> Option<u32> {
        match view {
            View::All => Some(self.all),
            View::Recent => Some(self.recent),
            View::Favourites => Some(self.favourites),
            View::Collection(id) | View::Tag(id) | View::SmartFilter(id) => self.marks.get(id).copied(),
            View::Folder(path) => self.folders.get(path).copied(),
            View::Active => Some(self.active),
            View::Inactive => Some(self.inactive),
            View::NeedsAttention => Some(self.attention),
            View::Installed(None) => Some(self.installed),
            View::Installed(Some(Origin::System)) => Some(self.system),
            View::Installed(Some(Origin::Store)) => Some(self.store),
            View::Folders => Some(self.library),
        }
    }
}

/// A sidebar entry whose name matches a search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidebarItem {
    /// A collection.
    Collection(MarkId),
    /// A tag.
    Tag(MarkId),
    /// A smart filter.
    SmartFilter(MarkId),
    /// A library folder.
    Folder(MarkId),
}

/// A smart-filter rule that can't be used: it matches nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Warning {
    /// The smart filter.
    pub filter: MarkId,
    /// The rule's place in the filter's rules.
    pub rule: usize,
    /// What is wrong with it.
    pub problem: Problem,
}

/// Why a smart-filter rule can't be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The field is one this version doesn't know.
    UnknownField,
    /// The comparison is one this version doesn't know.
    UnknownOp,
    /// The comparison doesn't apply to the field (`before` on a name, `contains` on a number).
    WrongOp,
    /// The value can't be read for the field: not a number, a date, a yes or no, or a known
    /// class, category, automatic tag, script or format.
    BadValue,
    /// No collection, tag or folder has that id or name.
    NoSuchMark,
}

/// Runs [`Request`]s and sidebar counts over snapshots and marks, keeping what it can between
/// calls. One per view of the library; call it every frame.
pub struct QueryEngine {
    state: State,
    last: Option<Last>,
    last_facets: Option<(FacetKey, Search, FacetCounts)>,
    sidebar: Option<(MarksRevision, Vec<String>, Vec<SidebarItem>)>,
}

impl QueryEngine {
    /// An engine that folds text for search with `folder` (its locale decides how `I` folds),
    /// with today from the system clock.
    pub fn new(folder: Folder) -> QueryEngine {
        let auto_names = tag_names().iter().map(|&(bit, name)| (bit, folder.key(name))).collect();
        let category_names = Category::ALL.into_iter().filter(|c| !c.search_words().is_empty()).map(|c| (c, folder.key(c.search_words()))).collect();
        QueryEngine {
            state: State {
                folder,
                today: day_of(SystemTime::now()).unwrap_or(0),
                recent_days: RECENT_DAYS,
                auto_names,
                category_names,
                memo: Memo::default(),
                activation: Arc::new(ActivationIndex::default()),
                library: None,
                marked: None,
                fit: None,
                has: None,
            },
            last: None,
            last_facets: None,
            sidebar: None,
        }
    }

    /// Today, in days since 1970-01-01, for [`View::Recent`] and smart-filter dates. The app sets
    /// it when the day changes.
    pub fn set_today(&mut self, day: u32) {
        self.state.today = day;
    }

    /// How many days [`View::Recent`] looks back.
    pub fn set_recent_days(&mut self, days: u32) {
        self.state.recent_days = days;
    }

    /// Where the faces stand in activation, for the activation views and smart-filter rules. An
    /// index of another snapshot generation counts every face inactive.
    pub fn set_activation(&mut self, index: Arc<ActivationIndex>) {
        self.state.activation = index;
    }

    /// The families `view` holds in `snapshot` with `marks`, unsearched and in name order. The
    /// last result [`QueryEngine::results`] keeps stays.
    pub fn view(&mut self, snapshot: &Snapshot, marks: &MarksStore, view: &View) -> Results {
        let data = marks.data();
        self.state.prepare(snapshot, data, (marks.instance(), marks.revision()));
        let bits = self.state.view(snapshot, data, view);
        Results { generation: snapshot.generation, families: bits.iter().collect::<Vec<u32>>().into(), fit: None, every_char: false, unfit: 0 }
    }

    /// The families `request` finds in `snapshot` with `marks`.
    pub fn results(&mut self, snapshot: &Snapshot, marks: &MarksStore, request: &Request) -> Results {
        let data = marks.data();
        let marked_key = self.state.prepare(snapshot, data, (marks.instance(), marks.revision()));
        let narrowing = Narrowing::of(request);
        let key = ResultKey { marked: marked_key, view: request.view.clone(), sort: request.sort, narrowing };
        let (search, _) = search::parse(&self.state.folder, &request.query);
        let last = self.last.take();
        // A narrower search filters the last result, unless the text rule left families out of
        // it, which the new search has to count again.
        let hides_unfit = !key.narrowing.chars.is_empty() && !key.narrowing.show_unfit;
        let results = match last {
            Some(last) if last.key == key && last.search == search => last.results,
            Some(last) if last.key == key && !hides_unfit && narrows(&last.search, &search) => {
                let found = self.state.narrow(snapshot, data, &search, &last.results.families);
                let unfit = found.iter().filter(|&&i| !last.results.can_show(i)).count() as u32;
                Results { families: found.into(), unfit, ..last.results }
            }
            _ => self.state.evaluate(snapshot, data, request, &search),
        };
        self.last = Some(Last { key, search, results: results.clone() });
        results
    }

    /// How many families each filter choice would show for `request` in `snapshot` with `marks`:
    /// each counted over the view, the search and the other filters.
    pub fn facet_counts(&mut self, snapshot: &Snapshot, marks: &MarksStore, request: &Request) -> &FacetCounts {
        let data = marks.data();
        let marked = self.state.prepare(snapshot, data, (marks.instance(), marks.revision()));
        let key = FacetKey { marked, view: request.view.clone(), narrowing: Narrowing::of(request) };
        let (search, _) = search::parse(&self.state.folder, &request.query);
        if self.last_facets.as_ref().is_none_or(|(k, s, _)| *k != key || *s != search) {
            let counts = self.state.facet_counts(snapshot, data, &request.view, &search, &key.narrowing);
            self.last_facets = Some((key, search, counts));
        }
        static EMPTY: std::sync::OnceLock<FacetCounts> = std::sync::OnceLock::new();
        self.last_facets.as_ref().map(|(_, _, counts)| counts).unwrap_or_else(|| EMPTY.get_or_init(FacetCounts::default))
    }

    /// The sidebar counts for `snapshot` with `marks`: every view, collection, tag, smart filter
    /// and library folder.
    pub fn counts(&mut self, snapshot: &Snapshot, marks: &MarksStore) -> &Counts {
        let data = marks.data();
        self.state.prepare(snapshot, data, (marks.instance(), marks.revision()));
        self.state.counts(snapshot, data)
    }

    /// The rules of smart filter `filter` that can't be used, and why.
    pub fn warnings(&mut self, snapshot: &Snapshot, marks: &MarksStore, filter: MarkId) -> Vec<Warning> {
        let data = marks.data();
        self.state.prepare(snapshot, data, (marks.instance(), marks.revision()));
        self.state.filter(snapshot, data, filter).1
    }

    /// How many families the unsaved smart filter `filter` matches, and its rules' problems (each
    /// names `filter.id`), for an editor that shows the result before it saves.
    pub fn preview_filter(&mut self, snapshot: &Snapshot, marks: &MarksStore, filter: &SmartFilter) -> (usize, Vec<Warning>) {
        let data = marks.data();
        self.state.prepare(snapshot, data, (marks.instance(), marks.revision()));
        self.state.run_filter(snapshot, data, filter).map_or((0, Vec::new()), |(bits, warnings)| (bits.count() as usize, warnings))
    }

    /// The collections, tags, smart filters and library folders whose names hold every word of
    /// `query`, in sidebar order; none for an empty query.
    pub fn sidebar_matches(&mut self, marks: &MarksStore, query: &str) -> &[SidebarItem] {
        let words = search::parse(&self.state.folder, query).0.words();
        let revision = (marks.instance(), marks.revision());
        let cached = self.sidebar.as_ref().is_some_and(|(r, w, _)| *r == revision && *w == words);
        if !cached {
            let items = sidebar_items(&self.state.folder, marks.data(), &words);
            self.sidebar = Some((revision, words, items));
        }
        self.sidebar.as_ref().map(|(_, _, items)| items.as_slice()).unwrap_or_default()
    }

    /// A test of whether a name holds every word of `query`, folded as
    /// [`QueryEngine::sidebar_matches`] folds them; no name passes for an empty query. For the
    /// folders inside the library folders, which the marks don't hold.
    pub fn name_matcher(&self, query: &str) -> impl Fn(&str) -> bool {
        let words = search::parse(&self.state.folder, query).0.words();
        move |name| {
            let name = self.state.folder.key(name);
            !words.is_empty() && words.iter().all(|w| name.contains(w.as_str()))
        }
    }

    /// What in the search `query` can't be used: filters this version doesn't know, which are
    /// searched as plain text, and values a filter doesn't know, which match no family.
    pub fn search_problems(&self, query: &str) -> Vec<SearchProblem> {
        search::parse(&self.state.folder, query).1
    }

    /// The search `query` as a smart filter: whether all of the rules have to match, and the
    /// rules. `None` when a smart filter can't hold it, as `+` words beside other words or a
    /// style or place filter.
    pub fn search_as_filter(&self, query: &str) -> Option<(bool, Vec<Rule>)> {
        search::as_filter(&search::parse(&self.state.folder, query).0)
    }
}

/// A marks store's instance and revision.
type MarksRevision = (u64, u64);

/// What the cached marks layer was built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MarkedKey {
    generation: u64,
    revision: MarksRevision,
    activation: u64,
    today: u32,
    recent_days: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResultKey {
    marked: MarkedKey,
    view: View,
    sort: Sort,
    narrowing: Narrowing,
}

/// What [`FacetCounts`] were counted for, besides the search.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FacetKey {
    marked: MarkedKey,
    view: View,
    narrowing: Narrowing,
}

struct Last {
    key: ResultKey,
    search: Search,
    results: Results,
}

struct State {
    folder: Folder,
    today: u32,
    recent_days: u32,
    /// Each automatic tag's bit and folded name.
    auto_names: Vec<(u32, String)>,
    /// Each category's folded search words.
    category_names: Vec<(Category, String)>,
    memo: Memo,
    activation: Arc<ActivationIndex>,
    library: Option<Library>,
    marked: Option<Marked>,
    /// The last text's [`TextFit`].
    fit: Option<Arc<TextFit>>,
    /// The last `has:` search's [`TextFit`].
    has: Option<Arc<TextFit>>,
}

impl State {
    /// What each family of `snapshot` misses of `chars`; `None` for no characters.
    fn fit(&mut self, snapshot: &Snapshot, chars: &[char]) -> Option<Arc<TextFit>> {
        if chars.is_empty() {
            return None;
        }
        match &self.fit {
            Some(fit) if fit.generation == snapshot.generation && fit.chars == chars => Some(Arc::clone(fit)),
            _ => {
                let fit = Arc::new(TextFit::build(snapshot, chars.to_vec()));
                self.fit = Some(Arc::clone(&fit));
                Some(fit)
            }
        }
    }

    /// Brings the generation and marks layers up to date.
    fn prepare(&mut self, snapshot: &Snapshot, data: &LibraryData, revision: MarksRevision) -> MarkedKey {
        if self.library.as_ref().is_none_or(|l| l.generation != snapshot.generation) {
            self.library = Some(Library::build(snapshot, &self.folder, &mut self.memo));
            self.marked = None;
        }
        let key = MarkedKey {
            generation: snapshot.generation,
            revision,
            activation: self.activation.revision(),
            today: self.today,
            recent_days: self.recent_days,
        };
        if self.marked.as_ref().is_none_or(|m| m.key != key)
            && let Some(library) = &self.library
        {
            self.marked = Some(Marked::build(key, snapshot, data, library, &self.folder, &self.activation));
        }
        key
    }

    /// The families `view` holds that `search` keeps, in name order.
    fn searched(&mut self, snapshot: &Snapshot, data: &LibraryData, view: &View, search: &Search) -> Vec<u32> {
        let bits = self.view(snapshot, data, view);
        if search.is_empty() {
            return bits.iter().collect();
        }
        let Some(tests) = self.tests(snapshot, data, search) else { return Vec::new() };
        let Some(library) = &self.library else { return Vec::new() };
        bits.iter().filter(|&i| tests.keep(i, library)).collect()
    }

    /// The families `request`'s view holds, kept by `search` and by its narrowing, in its order.
    fn evaluate(&mut self, snapshot: &Snapshot, data: &LibraryData, request: &Request, search: &Search) -> Results {
        let (generation, narrowing, sort) = (snapshot.generation, Narrowing::of(request), request.sort);
        let mut found = self.searched(snapshot, data, &request.view, search);
        let sourced = self.sourced(snapshot, &narrowing.sources);
        let fit = self.fit(snapshot, &narrowing.chars);
        let every_char = narrowing.every_char;
        let (Some(library), Some(marked)) = (&self.library, &self.marked) else {
            return Results { generation, families: Arc::from([]), fit: None, every_char, unfit: 0 };
        };
        found.retain(|&i| {
            let facet = library.facet(i);
            sourced.as_ref().is_none_or(|bits| bits.get(i))
                && stands(marked, narrowing.standing, i)
                && narrowing.category_keeps(&facet)
                && narrowing.script_keeps(&facet)
                && narrowing.properties_keep(&facet)
                && narrowing.looks_keep(&facet, None)
        });
        let unfit = fit.as_ref().map_or(0, |fit| found.iter().filter(|&&i| !fit.can_show(i, every_char)).count() as u32);
        found.retain(|&i| narrowing.text_keeps(fit.as_deref(), i));
        match sort {
            Sort::Name => {}
            Sort::NameDescending => found.reverse(),
            Sort::RecentlyAdded => found.sort_by_key(|&i| (Reverse(library.facet(i).added), i)),
            Sort::Styles => found.sort_by_key(|&i| (Reverse(library.facet(i).styles), i)),
        }
        Results { generation, families: found.into(), fit, every_char, unfit }
    }

    /// The families from any of `sources`; `None` when they ask for none, which keeps every family.
    fn sourced(&mut self, snapshot: &Snapshot, sources: &Sources) -> Option<Bits> {
        if sources.any() {
            return None;
        }
        let library = self.library.as_mut()?;
        let mut bits = Bits::new(library.len());
        if sources.system {
            bits.or(&library.system);
        }
        if sources.store {
            bits.or(&library.store);
        }
        for path in &sources.folders {
            bits.or(&library.folder(snapshot, path));
        }
        Some(bits)
    }

    /// The [`FacetCounts`] of the families `view` holds that `search` keeps, kept by `narrowing`
    /// with each filter left out in turn for its own choices.
    fn facet_counts(&mut self, snapshot: &Snapshot, data: &LibraryData, view: &View, search: &Search, narrowing: &Narrowing) -> FacetCounts {
        let mut found = self.searched(snapshot, data, view, search);
        // The text rule applies on top of every filter, so no choice's count leaves it out.
        let fit = self.fit(snapshot, &narrowing.chars);
        found.retain(|&i| narrowing.text_keeps(fit.as_deref(), i));
        let sourced = self.sourced(snapshot, &narrowing.sources);
        let Some(library) = &mut self.library else { return FacetCounts::default() };
        let folders: Vec<(PathBuf, Arc<Bits>)> = data.folders.iter().map(|f| (f.path.clone(), library.folder(snapshot, &f.path))).collect();
        let (Some(library), Some(marked)) = (&self.library, &self.marked) else { return FacetCounts::default() };
        let mut counts = FacetCounts { folders: folders.iter().map(|(path, _)| (path.clone(), 0)).collect(), ..FacetCounts::default() };
        let mut scripts = [0u32; 128];
        let count = |n: &mut u32, on: bool| *n += u32::from(on);
        for &i in &found {
            let facet = library.facet(i);
            let source = sourced.as_ref().is_none_or(|bits| bits.get(i));
            let standing = stands(marked, narrowing.standing, i);
            let category = narrowing.category_keeps(&facet);
            let script = narrowing.script_keeps(&facet);
            let properties = narrowing.properties_keep(&facet);
            let looks = narrowing.looks_keep(&facet, None);

            let others = standing && category && script && properties && looks;
            count(&mut counts.system, others && facet.origins.contains(Origins::SYSTEM));
            count(&mut counts.store, others && facet.origins.contains(Origins::STORE));
            for ((_, n), (_, bits)) in counts.folders.iter_mut().zip(&folders) {
                count(n, others && bits.get(i));
            }
            let others = source && category && script && properties && looks;
            for (n, each) in counts.standings.iter_mut().zip(Standing::ALL) {
                count(n, others && stands(marked, each, i));
            }
            let others = source && standing && script && properties && looks;
            if let Some(n) = counts.categories.get_mut(facet.category as usize) {
                count(n, others);
            }
            count(&mut counts.hidden, others && narrowing.categories == 0 && !category);
            let others = source && standing && category && properties && looks;
            if others {
                counts.any_script += 1;
                let mut bits = facet.scripts;
                while bits != 0 {
                    if let Some(n) = scripts.get_mut(bits.trailing_zeros() as usize) {
                        *n += 1;
                    }
                    bits &= bits - 1;
                }
            }
            let shown = source && standing && category && script && properties && looks;
            for (n, each) in counts.properties.iter_mut().zip(Property::ALL) {
                count(n, shown && facet.properties & each.bit() != 0);
            }
            let others = source && standing && category && script && properties;
            for (at, measure) in Measure::ALL.into_iter().enumerate() {
                let (Some(tally), Some(step)) = (counts.looks.get_mut(at), facet.look.get(at)) else { continue };
                if !(others && narrowing.looks_keep(&facet, Some(measure))) {
                    continue;
                }
                match step.and_then(|step| tally.steps.get_mut(usize::from(step))) {
                    Some(n) => *n += 1,
                    None => tally.unknown += 1,
                }
            }
        }
        counts.scripts =
            script_codes().filter_map(|(code, bit)| Some((code, scripts.get(bit.trailing_zeros() as usize).copied().filter(|n| *n > 0)?))).collect();
        counts
    }

    /// Those of `families` that `search` keeps, in their order.
    fn narrow(&mut self, snapshot: &Snapshot, data: &LibraryData, search: &Search, families: &[u32]) -> Vec<u32> {
        let Some(tests) = self.tests(snapshot, data, search) else { return Vec::new() };
        let Some(library) = &self.library else { return Vec::new() };
        families.iter().copied().filter(|&i| tests.keep(i, library)).collect()
    }

    /// `search`'s terms as tests; `None` before the layers are built.
    fn tests<'a>(&mut self, snapshot: &Snapshot, data: &LibraryData, search: &'a Search) -> Option<Tests<'a>> {
        let State { library: Some(library), marked: Some(marked), folder, auto_names, category_names, has, .. } = self else { return None };
        let mut cx = TermCx { snapshot, data, folder, library, marked, auto_names, category_names, has };
        let mut compile = |terms: &'a [Term]| terms.iter().map(|term| cx.test(term)).collect::<Vec<_>>();
        Some(Tests { all: compile(&search.all), any: compile(&search.any), none: compile(&search.none) })
    }

    /// The families of `view`.
    fn view(&mut self, snapshot: &Snapshot, data: &LibraryData, view: &View) -> Arc<Bits> {
        let State { library: Some(library), marked: Some(marked), .. } = self else { return Arc::new(Bits::default()) };
        match view {
            View::All => Arc::clone(&library.all),
            View::Recent => Arc::clone(&marked.recent),
            View::Favourites => Arc::clone(&marked.favourites),
            View::Collection(id) if data.collections.iter().any(|c| c.id == *id) => marked.group(*id, library.len()),
            View::Tag(id) if data.tags.iter().any(|t| t.id == *id) => marked.group(*id, library.len()),
            View::Collection(_) | View::Tag(_) => Arc::new(Bits::new(library.len())),
            View::SmartFilter(id) => self.filter(snapshot, data, *id).0,
            View::Folder(path) => library.folder(snapshot, path),
            View::Active => Arc::clone(&marked.active),
            View::Inactive => Arc::clone(&marked.inactive),
            View::NeedsAttention => Arc::clone(&marked.attention),
            View::Installed(None) => Arc::clone(&library.installed),
            View::Installed(Some(Origin::System)) => Arc::clone(&library.system),
            View::Installed(Some(Origin::Store)) => Arc::clone(&library.store),
            View::Folders => Arc::clone(&library.in_library),
        }
    }

    /// The families smart filter `id` matches (none for an unknown id), and its rules' problems.
    fn filter(&mut self, snapshot: &Snapshot, data: &LibraryData, id: MarkId) -> (Arc<Bits>, Vec<Warning>) {
        if let Some((bits, warnings)) = self.marked.as_ref().and_then(|m| m.filters.get(&id)) {
            return (Arc::clone(bits), warnings.clone());
        }
        let n = self.library.as_ref().map_or(0, Library::len);
        let (bits, warnings) = match data.smart_filters.iter().find(|f| f.id == id) {
            Some(filter) => self.run_filter(snapshot, data, filter).unwrap_or_else(|| (Bits::new(n), Vec::new())),
            None => (Bits::new(n), Vec::new()),
        };
        let bits = Arc::new(bits);
        if let Some(marked) = &mut self.marked {
            marked.filters.insert(id, (Arc::clone(&bits), warnings.clone()));
        }
        (bits, warnings)
    }

    /// The families `filter` matches and its rules' problems, once the layers are built.
    fn run_filter(&mut self, snapshot: &Snapshot, data: &LibraryData, filter: &SmartFilter) -> Option<(Bits, Vec<Warning>)> {
        let State { library: Some(library), marked: Some(marked), folder, .. } = self else { return None };
        let n = library.len();
        let mut warnings = Vec::new();
        let mut cx = RuleCx { snapshot, data, folder, library, today: marked.key.today, marked: &*marked };
        let mut acc = if filter.all { Bits::full(n) } else { Bits::new(n) };
        for (at, rule) in filter.rules.iter().enumerate() {
            let bits = cx.rule(rule).unwrap_or_else(|problem| {
                warnings.push(Warning { filter: filter.id, rule: at, problem });
                Bits::new(n)
            });
            if filter.all { acc.and(&bits) } else { acc.or(&bits) }
        }
        Some((acc, warnings))
    }

    fn counts(&mut self, snapshot: &Snapshot, data: &LibraryData) -> &Counts {
        if self.marked.as_ref().is_some_and(|m| m.counts.is_none()) {
            let mut marks = HashMap::new();
            for id in data.smart_filters.iter().map(|f| f.id) {
                marks.insert(id, self.filter(snapshot, data, id).0.count());
            }
            if let State { library: Some(library), marked: Some(marked), .. } = self {
                for id in data.collections.iter().map(|c| c.id).chain(data.tags.iter().map(|t| t.id)) {
                    marks.insert(id, marked.groups.get(&id).map_or(0, |b| b.count()));
                }
                let folders = data.folders.iter().map(|f| (f.path.clone(), library.folder(snapshot, &f.path).count())).collect();
                marked.counts = Some(Counts {
                    all: library.all.count(),
                    recent: marked.recent.count(),
                    favourites: marked.favourites.count(),
                    marks,
                    folders,
                    active: marked.active.count(),
                    inactive: marked.inactive.count(),
                    attention: marked.attention.count(),
                    installed: library.installed.count(),
                    system: library.system.count(),
                    store: library.store.count(),
                    library: library.in_library.count(),
                });
            }
        }
        static EMPTY: std::sync::OnceLock<Counts> = std::sync::OnceLock::new();
        self.marked.as_ref().and_then(|m| m.counts.as_ref()).unwrap_or_else(|| EMPTY.get_or_init(Counts::default))
    }
}

/// Whether family `i` is of `standing`.
fn stands(marked: &Marked, standing: Standing, i: u32) -> bool {
    match standing {
        Standing::Any => true,
        Standing::Active => marked.active.get(i),
        Standing::Inactive => marked.inactive.get(i),
    }
}

/// One plain search word and the families it matches through their tags' names.
struct Matcher<'a> {
    word: &'a str,
    tagged: Option<Bits>,
}

fn matcher<'a>(
    word: &'a str,
    library: &Library,
    marked: &Marked,
    auto_names: &[(u32, String)],
    category_names: &[(Category, String)],
) -> Matcher<'a> {
    let n = library.len();
    let auto = auto_names.iter().filter(|(_, name)| name.contains(word)).fold(0, |mask, (bit, _)| mask | bit);
    let categories: Vec<Category> = category_names.iter().filter(|(_, name)| name.contains(word)).map(|(c, _)| *c).collect();
    let mut tagged = (auto != 0 || !categories.is_empty()).then(|| {
        Bits::from_fn(n, |i| {
            let facet = library.facet(i as u32);
            facet.auto_tags & auto != 0 || categories.contains(&facet.category)
        })
    });
    for (id, _) in marked.tag_names.iter().filter(|(_, name)| name.contains(word)) {
        if let Some(members) = marked.groups.get(id) {
            tagged.get_or_insert_with(|| Bits::new(n)).or(members);
        }
    }
    Matcher { word, tagged }
}

/// Whether a family passes one search term.
enum Test<'a> {
    Text(Matcher<'a>),
    Style(&'a str),
    Bits(Bits),
}

impl Test<'_> {
    fn passes(&self, family: u32, library: &Library) -> bool {
        let text = library.text.get(family as usize);
        match self {
            Test::Text(m) => text.is_some_and(|t| t.key.contains(m.word)) || m.tagged.as_ref().is_some_and(|b| b.get(family)),
            Test::Style(word) => text.is_some_and(|t| t.styles.iter().any(|s| s.contains(*word))),
            Test::Bits(bits) => bits.get(family),
        }
    }
}

/// A [`Search`]'s terms as tests.
struct Tests<'a> {
    all: Vec<Test<'a>>,
    any: Vec<Test<'a>>,
    none: Vec<Test<'a>>,
}

impl Tests<'_> {
    /// Whether the search keeps `family`: it passes every plain term, one `+` term when there
    /// are any, and no `-` term.
    fn keep(&self, family: u32, library: &Library) -> bool {
        let passes = |test: &Test<'_>| test.passes(family, library);
        self.all.iter().all(passes) && (self.any.is_empty() || self.any.iter().any(passes)) && !self.none.iter().any(passes)
    }
}

/// What a search term is turned into a test with.
struct TermCx<'s> {
    snapshot: &'s Snapshot,
    data: &'s LibraryData,
    folder: &'s Folder,
    library: &'s mut Library,
    marked: &'s Marked,
    auto_names: &'s [(u32, String)],
    category_names: &'s [(Category, String)],
    /// The last `has:` characters' [`TextFit`].
    has: &'s mut Option<Arc<TextFit>>,
}

impl TermCx<'_> {
    fn test<'a>(&mut self, term: &'a Term) -> Test<'a> {
        let n = self.library.len();
        match term {
            Term::Text(word) => Test::Text(matcher(word, self.library, self.marked, self.auto_names, self.category_names)),
            Term::Style(word) => Test::Style(word),
            Term::Place(places, needle) => Test::Bits(self.place(*places, needle)),
            Term::Rules(rules) => {
                let today = self.marked.key.today;
                let mut cx =
                    RuleCx { snapshot: self.snapshot, data: self.data, folder: self.folder, library: &mut *self.library, marked: self.marked, today };
                // A rule that can't be used matches nothing, as in a smart filter.
                let mut bits = Bits::full(n);
                for rule in rules {
                    bits.and(&cx.rule(rule).unwrap_or_else(|_| Bits::new(n)));
                }
                Test::Bits(bits)
            }
            Term::Property(property) => {
                let bit = property.bit();
                Test::Bits(Bits::from_fn(n, |i| self.library.facet(i as u32).properties & bit != 0))
            }
            Term::Origin(origin) => Test::Bits(Bits::from_fn(n, |i| self.library.facet(i as u32).origins.contains(*origin))),
            Term::Attention => Test::Bits(self.marked.attention.as_ref().clone()),
            Term::Has(chars) => Test::Bits(self.has(chars)),
        }
    }

    /// The families in a folder, collection or tag (as `places` says) whose folded name holds
    /// `needle`. A folder is a library folder or one inside it, at any depth.
    fn place(&mut self, places: Places, needle: &str) -> Bits {
        let n = self.library.len();
        let folder = self.folder;
        let named = |name: &str| folder.key(name).contains(needle);
        let mut bits = Bits::new(n);
        if matches!(places, Places::Any | Places::Collections) {
            for collection in self.data.collections.iter().filter(|c| named(&c.name)) {
                bits.or(&self.marked.group(collection.id, n));
            }
        }
        if matches!(places, Places::Any | Places::Tags) {
            for tag in self.data.tags.iter().filter(|t| named(&t.name)) {
                bits.or(&self.marked.group(tag.id, n));
            }
        }
        if matches!(places, Places::Any | Places::Folders) {
            let roots: Vec<&Path> = self.data.folders.iter().map(|f| f.path.as_path()).collect();
            // A library folder's own name counts, and those of the folders inside it; the
            // folders above it don't.
            let in_named = |dir: &Path| {
                roots.iter().any(|root| {
                    dir.strip_prefix(root)
                        .is_ok_and(|below| root.file_name().into_iter().chain(below.iter()).any(|name| named(&name.to_string_lossy())))
                })
            };
            let mut dirs: HashMap<&Path, bool> = HashMap::new();
            let under: Vec<bool> = self
                .snapshot
                .files
                .iter()
                .map(|file| file.key.path.parent().is_some_and(|dir| *dirs.entry(dir).or_insert_with(|| in_named(dir))))
                .collect();
            bits.or(&self.library.families_with(self.snapshot, &under));
        }
        bits
    }

    /// The families with a glyph for every one of `chars`.
    fn has(&mut self, chars: &[char]) -> Bits {
        let n = self.library.len();
        if chars.is_empty() {
            return Bits::full(n);
        }
        let fit = match self.has.take() {
            Some(fit) if fit.generation == self.snapshot.generation && fit.chars == chars => fit,
            _ => Arc::new(TextFit::build(self.snapshot, chars.to_vec())),
        };
        let bits = Bits::from_fn(n, |i| fit.missing(i as u32) == 0);
        *self.has = Some(fit);
        bits
    }
}

/// Whether every family `new` keeps is one `old` keeps: the same `+` and `-` terms, and each
/// other term of `old` inside one of `new`, as while typing.
fn narrows(old: &Search, new: &Search) -> bool {
    let covers = |new: &Term, old: &Term| match (new, old) {
        (Term::Text(n), Term::Text(o)) | (Term::Style(n), Term::Style(o)) => n.contains(o.as_str()),
        (Term::Place(new_places, n), Term::Place(old_places, o)) => new_places == old_places && n.contains(o.as_str()),
        _ => new == old,
    };
    old.any == new.any && old.none == new.none && old.all.iter().all(|o| new.all.iter().any(|n| covers(n, o)))
}

fn sidebar_items(folder: &Folder, data: &LibraryData, words: &[String]) -> Vec<SidebarItem> {
    if words.is_empty() {
        return Vec::new();
    }
    let hit = |name: &str| {
        let name = folder.key(name);
        words.iter().all(|w| name.contains(w.as_str()))
    };
    let collections = data.collections.iter().filter(|c| hit(&c.name)).map(|c| SidebarItem::Collection(c.id));
    let tags = data.tags.iter().filter(|t| hit(&t.name)).map(|t| SidebarItem::Tag(t.id));
    let filters = data.smart_filters.iter().filter(|f| hit(&f.name)).map(|f| SidebarItem::SmartFilter(f.id));
    let folders = data.folders.iter().filter(|f| hit(&folder_name(&f.path))).map(|f| SidebarItem::Folder(f.id));
    collections.chain(tags).chain(filters).chain(folders).collect()
}

/// The name a folder shows: its last component.
fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy()).into_owned()
}

fn day_number(date: NaiveDate) -> Option<u32> {
    u32::try_from(date.signed_duration_since(DateTime::UNIX_EPOCH.date_naive()).num_days()).ok()
}

/// Folded strings from the last generation, so a new one folds only the strings it adds.
#[derive(Default)]
struct Memo {
    old: HashMap<Box<str>, Arc<str>>,
    new: HashMap<Box<str>, Arc<str>>,
}

impl Memo {
    fn start(&mut self) {
        self.old = std::mem::take(&mut self.new);
    }

    fn fold(&mut self, folder: &Folder, s: &str) -> Arc<str> {
        if let Some(folded) = self.new.get(s) {
            return Arc::clone(folded);
        }
        let folded = self.old.remove(s).unwrap_or_else(|| folder.key(s).into());
        self.new.insert(s.into(), Arc::clone(&folded));
        folded
    }

    fn finish(&mut self) {
        self.old = HashMap::new();
    }
}

/// A family's folded text: `key` holds all of it for search, the rest is per field for smart
/// filters.
struct FamilyText {
    key: String,
    names: Vec<Arc<str>>,
    styles: Vec<Arc<str>>,
    designers: Vec<Arc<str>>,
    foundries: Vec<Arc<str>>,
}

#[derive(Clone, Copy, Default)]
struct Facets {
    auto_tags: u32,
    scripts: u128,
    category: Category,
    primary_script: u128,
    formats: u8,
    variable: bool,
    italic: bool,
    /// A bit per [`Property`] the family has.
    properties: u8,
    /// The step of each [`Measure`] its look is on, in [`Measure::ALL`] order; `None` unknown.
    look: [Option<u8>; Measure::ALL.len()],
    styles: u32,
    /// The day the library first saw its newest face.
    added: u32,
    /// The same, among its faces with a copy in the library or from a font store.
    added_own: u32,
    /// Where its faces' copies are.
    origins: Origins,
}

/// What a query needs to know of one snapshot generation.
struct Library {
    generation: u64,
    text: Vec<FamilyText>,
    facets: Vec<Facets>,
    all: Arc<Bits>,
    /// [`View::Installed`], from anywhere, the system and a font store.
    installed: Arc<Bits>,
    system: Arc<Bits>,
    store: Arc<Bits>,
    /// [`View::Folders`].
    in_library: Arc<Bits>,
    /// The families under each folder asked about.
    folders: HashMap<PathBuf, Arc<Bits>>,
}

impl Library {
    fn build(snapshot: &Snapshot, folder: &Folder, memo: &mut Memo) -> Library {
        memo.start();
        let formats: Vec<u8> = snapshot.files.iter().map(|f| format_of(&f.key.path)).collect();
        let mut text = Vec::with_capacity(snapshot.families.len());
        let mut facets = Vec::with_capacity(snapshot.families.len());
        for family in &snapshot.families {
            let push = |list: &mut Vec<Arc<str>>, folded: Arc<str>| {
                if !folded.is_empty() && !list.contains(&folded) {
                    list.push(folded);
                }
            };
            let (mut names, mut styles, mut designers, mut foundries) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            push(&mut names, memo.fold(folder, &family.name));
            let mut facet = Facets {
                auto_tags: family.auto_tags,
                scripts: family.scripts,
                category: family.category,
                primary_script: family.primary_script,
                origins: family.origins,
                look: Measure::ALL.map(|m| family.look.as_ref().and_then(|look| m.step(look))),
                ..Facets::default()
            };
            for face in snapshot.faces_of(family) {
                facet.styles += 1;
                facet.added = facet.added.max(face.added_day);
                if face.origins != Origins::SYSTEM {
                    facet.added_own = facet.added_own.max(face.added_day);
                }
                facet.variable |= face.flags.contains(FaceFlags::VARIABLE);
                facet.italic |= face.flags.contains(FaceFlags::ITALIC);
                if face.flags.contains(FaceFlags::FIXED_PITCH) {
                    facet.properties |= Property::Monospaced.bit();
                }
                facet.scripts |= face.scripts;
                facet.auto_tags |= face.auto_tags;
                for copy in snapshot.copies(face) {
                    facet.formats |= formats.get(copy.file as usize).copied().unwrap_or(0);
                }
                push(&mut styles, memo.fold(folder, &face.style));
                let Some((_, scanned)) = snapshot.preferred(face) else { continue };
                push(&mut names, memo.fold(folder, &scanned.family));
                for name in &scanned.localized_families {
                    push(&mut names, memo.fold(folder, name));
                }
                if let Some(designer) = &scanned.designer {
                    push(&mut designers, memo.fold(folder, designer));
                }
                if let Some(foundry) = &scanned.manufacturer {
                    push(&mut foundries, memo.fold(folder, foundry));
                }
            }
            if facet.variable {
                facet.properties |= Property::Variable.bit();
            }
            if facet.italic {
                facet.properties |= Property::Italics.bit();
            }
            if facet.auto_tags & TAG_MONO != 0 || facet.category == Category::Mono {
                facet.properties |= Property::Monospaced.bit();
            }
            // Fields are kept apart by a line break, which no search word holds.
            let mut key = String::from(&*family.key.0);
            for part in names.iter().chain(&styles).chain(&designers).chain(&foundries) {
                key.push('\n');
                key.push_str(part);
            }
            text.push(FamilyText { key, names, styles, designers, foundries });
            facets.push(facet);
        }
        memo.finish();
        let n = facets.len();
        let by_origin = |keep: &dyn Fn(Origins) -> bool| Arc::new(Bits::from_fn(n, |i| facets.get(i).is_some_and(|f| keep(f.origins))));
        let installed = by_origin(&Origins::installed);
        let system = by_origin(&|o| o.contains(Origins::SYSTEM));
        let store = by_origin(&|o| o.contains(Origins::STORE));
        let in_library = by_origin(&Origins::in_library);
        let all = Arc::new(Bits::full(n));
        Library { generation: snapshot.generation, text, facets, all, installed, system, store, in_library, folders: HashMap::new() }
    }

    fn len(&self) -> usize {
        self.facets.len()
    }

    fn facet(&self, family: u32) -> Facets {
        self.facets.get(family as usize).copied().unwrap_or_default()
    }

    /// The families with a copy of a face under `path`.
    fn folder(&mut self, snapshot: &Snapshot, path: &Path) -> Arc<Bits> {
        if let Some(bits) = self.folders.get(path) {
            return Arc::clone(bits);
        }
        let under: Vec<bool> = snapshot.files.iter().map(|f| f.key.path.starts_with(path)).collect();
        let bits = Arc::new(self.families_with(snapshot, &under));
        self.folders.insert(path.to_path_buf(), Arc::clone(&bits));
        bits
    }

    /// The families with a copy of a face in one of the files `files` marks, by file index.
    fn families_with(&self, snapshot: &Snapshot, files: &[bool]) -> Bits {
        Bits::from_fn(self.len(), |i| {
            snapshot.families.get(i).is_some_and(|family| {
                snapshot
                    .faces_of(family)
                    .iter()
                    .any(|face| snapshot.copies(face).iter().any(|c| files.get(c.file as usize).copied().unwrap_or(false)))
            })
        })
    }
}

fn format_of(path: &Path) -> u8 {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    FORMATS.iter().find(|(name, _)| ext.eq_ignore_ascii_case(name)).map_or(1 << 4, |(_, bit)| *bit)
}

/// What a query needs to know of the marks, for one generation, marks revision and day.
struct Marked {
    key: MarkedKey,
    favourites: Arc<Bits>,
    /// The families of each collection and tag.
    groups: HashMap<MarkId, Arc<Bits>>,
    /// Each tag's folded name.
    tag_names: Vec<(MarkId, String)>,
    recent: Arc<Bits>,
    /// Each family's faces by where they stand in activation.
    activity: Vec<FamilyActivity>,
    active: Arc<Bits>,
    inactive: Arc<Bits>,
    attention: Arc<Bits>,
    /// The smart filters asked for so far, with their problems.
    filters: HashMap<MarkId, (Arc<Bits>, Vec<Warning>)>,
    counts: Option<Counts>,
}

impl Marked {
    fn build(key: MarkedKey, snapshot: &Snapshot, data: &LibraryData, library: &Library, folder: &Folder, activation: &ActivationIndex) -> Marked {
        let n = library.len();
        let families_of = |faces: &[crate::FaceId]| {
            let mut bits = Bits::new(n);
            for face in faces.iter().filter_map(|id| snapshot.face(*id)) {
                bits.set(face.family as usize);
            }
            Arc::new(bits)
        };
        let groups = data
            .collections
            .iter()
            .map(|c| (c.id, families_of(&c.members)))
            .chain(data.tags.iter().map(|t| (t.id, families_of(&t.members))))
            .collect();
        let since = key.today.saturating_sub(key.recent_days);
        let recent = Arc::new(Bits::from_fn(n, |i| {
            let facet = library.facet(i as u32);
            facet.origins != Origins::SYSTEM && facet.added_own >= since
        }));
        let activity: Vec<FamilyActivity> = (0..n as u32).map(|i| activation.family(snapshot, i)).collect();
        let by_activity = |keep: fn(&FamilyActivity) -> bool| Arc::new(Bits::from_fn(n, |i| activity.get(i).is_some_and(keep)));
        let (active, inactive) = (by_activity(FamilyActivity::is_active), by_activity(FamilyActivity::is_inactive));
        // A family whose face is in the library more than once needs a copy picked, active or not.
        let attention = Arc::new(Bits::from_fn(n, |i| {
            activity.get(i).is_some_and(FamilyActivity::needs_attention) || snapshot.families.get(i).is_some_and(|f| snapshot.family_copies(f) > 1)
        }));
        Marked {
            key,
            favourites: families_of(&data.favourites),
            groups,
            tag_names: data.tags.iter().map(|t| (t.id, folder.key(&t.name))).collect(),
            recent,
            activity,
            active,
            inactive,
            attention,
            filters: HashMap::new(),
            counts: None,
        }
    }

    fn group(&self, id: MarkId, n: usize) -> Arc<Bits> {
        self.groups.get(&id).cloned().unwrap_or_else(|| Arc::new(Bits::new(n)))
    }
}

/// What a smart-filter rule is evaluated against.
struct RuleCx<'a> {
    snapshot: &'a Snapshot,
    data: &'a LibraryData,
    folder: &'a Folder,
    library: &'a mut Library,
    marked: &'a Marked,
    today: u32,
}

impl RuleCx<'_> {
    /// The families `rule` matches.
    fn rule(&mut self, rule: &Rule) -> Result<Bits, Problem> {
        let n = self.library.len();
        let value = rule.value.trim();
        let facets = &self.library.facets;
        let by_facet = |keep: &dyn Fn(&Facets) -> bool| Bits::from_fn(n, |i| facets.get(i).is_some_and(keep));
        match &rule.field {
            Field::Other(_) => Err(Problem::UnknownField),
            Field::Name | Field::Designer | Field::Foundry => {
                let (whole, negate) = text_op(&rule.op)?;
                let needle = self.folder.key(value);
                let field = &rule.field;
                let bits = Bits::from_fn(n, |i| {
                    self.library.text.get(i).is_some_and(|t| {
                        let list = match field {
                            Field::Name => &t.names,
                            Field::Designer => &t.designers,
                            _ => &t.foundries,
                        };
                        list.iter().any(|s| if whole { **s == *needle } else { s.contains(needle.as_str()) })
                    })
                });
                Ok(bits.negated(negate))
            }
            Field::Class | Field::AutoTag => {
                let negate = has_op(&rule.op)?;
                let wanted = self.folder.key(value);
                let classes = if rule.field == Field::Class { CLASS_TAGS } else { u32::MAX };
                let mask =
                    tag_names().iter().filter(|(bit, name)| bit & classes != 0 && self.folder.key(name) == wanted).fold(0, |m, (bit, _)| m | bit);
                if mask == 0 {
                    return Err(Problem::BadValue);
                }
                Ok(by_facet(&|f| f.auto_tags & mask != 0).negated(negate))
            }
            Field::Script => {
                let negate = has_op(&rule.op)?;
                let bit = script_codes().find(|(code, _)| code.eq_ignore_ascii_case(value)).map(|(_, bit)| bit).ok_or(Problem::BadValue)?;
                Ok(by_facet(&|f| f.scripts & bit != 0).negated(negate))
            }
            Field::PrimaryScript => {
                let negate = has_op(&rule.op)?;
                let bit = script_codes().find(|(code, _)| code.eq_ignore_ascii_case(value)).map(|(_, bit)| bit).ok_or(Problem::BadValue)?;
                Ok(by_facet(&|f| f.primary_script == bit).negated(negate))
            }
            Field::Category => {
                let negate = has_op(&rule.op)?;
                let category = Category::from_id(value).ok_or(Problem::BadValue)?;
                Ok(by_facet(&|f| f.category == category).negated(negate))
            }
            Field::Format => {
                let negate = has_op(&rule.op)?;
                let bit = FORMATS.iter().find(|(name, _)| name.eq_ignore_ascii_case(value)).map(|(_, bit)| *bit).ok_or(Problem::BadValue)?;
                Ok(by_facet(&|f| f.formats & bit != 0).negated(negate))
            }
            Field::Variable => {
                let negate = yes_no_op(&rule.op, value)?;
                Ok(by_facet(&|f| f.variable).negated(negate))
            }
            Field::Favourite => {
                let negate = yes_no_op(&rule.op, value)?;
                Ok(self.marked.favourites.as_ref().clone().negated(negate))
            }
            Field::Activation => {
                let negate = has_op(&rule.op)?;
                let keep = ACTIVATION.iter().find(|(name, _)| value.eq_ignore_ascii_case(name)).map(|(_, keep)| *keep).ok_or(Problem::BadValue)?;
                let activity = &self.marked.activity;
                Ok(Bits::from_fn(n, |i| activity.get(i).is_some_and(keep)).negated(negate))
            }
            Field::Styles => {
                let compare = compare_op(&rule.op)?;
                let wanted: u32 = value.parse().map_err(|_| Problem::BadValue)?;
                Ok(by_facet(&|f| compare(f.styles, wanted)))
            }
            Field::Weight | Field::Width | Field::XHeight | Field::Contrast => {
                let measure = rule.field.measure().ok_or(Problem::UnknownField)?;
                let compare = compare_op(&rule.op)?;
                let wanted = measure.step_of_id(value).ok_or(Problem::BadValue)?;
                // A family without the measure matches no rule on it.
                let at = measure as usize;
                Ok(by_facet(&|f| f.look.get(at).copied().flatten().is_some_and(|step| compare(u32::from(step), u32::from(wanted)))))
            }
            Field::Added => {
                let compare = compare_op(&rule.op)?;
                let day = self.day(value).ok_or(Problem::BadValue)?;
                // A family only the system has was never added: Recent leaves it out too.
                Ok(by_facet(&|f| f.origins != Origins::SYSTEM && compare(f.added_own, day)))
            }
            Field::Tag | Field::Collection => {
                let negate = has_op(&rule.op)?;
                let marks: Vec<(MarkId, &str)> = if rule.field == Field::Tag {
                    self.data.tags.iter().map(|t| (t.id, t.name.as_str())).collect()
                } else {
                    self.data.collections.iter().map(|c| (c.id, c.name.as_str())).collect()
                };
                let id = self.find_mark(value, &marks).ok_or(Problem::NoSuchMark)?;
                Ok(self.marked.group(id, n).as_ref().clone().negated(negate))
            }
            Field::Folder => {
                let negate = has_op(&rule.op)?;
                if value.is_empty() {
                    return Err(Problem::BadValue);
                }
                let path = match value.parse::<MarkId>() {
                    Ok(id) => self.data.folders.iter().find(|f| f.id == id).map(|f| f.path.clone()).ok_or(Problem::NoSuchMark)?,
                    Err(_) => PathBuf::from(value),
                };
                Ok(self.library.folder(self.snapshot, &path).as_ref().clone().negated(negate))
            }
        }
    }

    /// A collection or tag of `marks` by its id, else by its folded name.
    fn find_mark(&self, value: &str, marks: &[(MarkId, &str)]) -> Option<MarkId> {
        if let Ok(id) = value.parse::<MarkId>() {
            return marks.iter().find(|(m, _)| *m == id).map(|(m, _)| *m);
        }
        let wanted = self.folder.key(value);
        marks.iter().find(|(_, name)| self.folder.key(name) == wanted).map(|(m, _)| *m)
    }

    /// A rule's day: a date (`2026-01-31`), or a number of days before today.
    fn day(&self, value: &str) -> Option<u32> {
        if let Ok(days) = value.parse::<u32>() {
            return Some(self.today.saturating_sub(days));
        }
        day_number(value.parse::<NaiveDate>().ok()?)
    }
}

/// For a text field: whether `op` compares whole text, and whether it negates.
fn text_op(op: &Op) -> Result<(bool, bool), Problem> {
    match op {
        Op::Is => Ok((true, false)),
        Op::IsNot => Ok((true, true)),
        Op::Contains => Ok((false, false)),
        Op::NotContains => Ok((false, true)),
        Op::Before | Op::After => Err(Problem::WrongOp),
        Op::Other(_) => Err(Problem::UnknownOp),
    }
}

/// For a set (classes, tags, scripts, …): whether `op` negates "has".
fn has_op(op: &Op) -> Result<bool, Problem> {
    match op {
        Op::Is | Op::Contains => Ok(false),
        Op::IsNot | Op::NotContains => Ok(true),
        Op::Before | Op::After => Err(Problem::WrongOp),
        Op::Other(_) => Err(Problem::UnknownOp),
    }
}

/// For a yes-or-no field: whether the rule asks for "no". An empty value is "yes".
fn yes_no_op(op: &Op, value: &str) -> Result<bool, Problem> {
    let negate = match op {
        Op::Is => false,
        Op::IsNot => true,
        Op::Contains | Op::NotContains | Op::Before | Op::After => return Err(Problem::WrongOp),
        Op::Other(_) => return Err(Problem::UnknownOp),
    };
    let yes = match value.to_ascii_lowercase().as_str() {
        "" | "yes" | "true" | "1" => true,
        "no" | "false" | "0" => false,
        _ => return Err(Problem::BadValue),
    };
    Ok(negate == yes)
}

/// For a number or a day: the comparison of a family's value with the rule's.
fn compare_op(op: &Op) -> Result<fn(u32, u32) -> bool, Problem> {
    match op {
        Op::Is => Ok(|a, b| a == b),
        Op::IsNot => Ok(|a, b| a != b),
        Op::Before => Ok(|a, b| a < b),
        Op::After => Ok(|a, b| a > b),
        Op::Contains | Op::NotContains => Err(Problem::WrongOp),
        Op::Other(_) => Err(Problem::UnknownOp),
    }
}

/// A set of families, one bit each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Bits {
    words: Vec<u64>,
    len: usize,
}

impl Bits {
    fn new(len: usize) -> Bits {
        Bits { words: vec![0; len.div_ceil(64)], len }
    }

    fn full(len: usize) -> Bits {
        Bits::new(len).negated(true)
    }

    fn from_fn(len: usize, mut keep: impl FnMut(usize) -> bool) -> Bits {
        let mut bits = Bits::new(len);
        for i in (0..len).filter(|&i| keep(i)) {
            bits.set(i);
        }
        bits
    }

    fn set(&mut self, i: usize) {
        if let Some(word) = self.words.get_mut(i / 64) {
            *word |= 1 << (i % 64);
        }
    }

    fn get(&self, i: u32) -> bool {
        let i = i as usize;
        self.words.get(i / 64).is_some_and(|w| (w >> (i % 64)) & 1 == 1)
    }

    fn and(&mut self, other: &Bits) {
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a &= b;
        }
    }

    fn or(&mut self, other: &Bits) {
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a |= b;
        }
    }

    /// The complement when `negate`, else the same set.
    fn negated(mut self, negate: bool) -> Bits {
        if negate {
            for word in &mut self.words {
                *word = !*word;
            }
            let tail = self.len % 64;
            if tail != 0
                && let Some(last) = self.words.last_mut()
            {
                *last &= (1 << tail) - 1;
            }
        }
        self
    }

    fn count(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }

    fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        (0u32..).zip(&self.words).flat_map(|(n, &word)| {
            let mut rest = word;
            std::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = rest.trailing_zeros();
                rest &= rest - 1;
                Some(n * 64 + bit)
            })
        })
    }
}

#[cfg(test)]
mod tests;
