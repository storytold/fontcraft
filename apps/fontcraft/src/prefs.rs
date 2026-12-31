//! The settings file: `config.toml` in the folder craft-settings picks for the app. Library
//! features keep their own sections in it through the Host (the Fonts panel's is `fonts_panel`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use craft::settings::paths::{self, Portable, Probe, Resolved, Rule};
use craft::settings::{Location, Settings, SettingsStore, SharedSettings};
use craft_font_library::{Category, LookRange, Property, Sort, Source, Standing};
use serde::{Deserialize, Deserializer, Serialize};
use unicode_segmentation::UnicodeSegmentation as _;

/// The settings folder's name, and the app's id in the Host.
pub const SETTINGS_ID: &str = "fontcraft";

/// The size a library view's samples start at, in points.
pub(crate) const SAMPLE_SIZE: f32 = 32.0;
/// The sizes the font list draws its samples at, in points.
pub(crate) const SAMPLE_SIZES: std::ops::RangeInclusive<f64> = 12.0..=120.0;
/// The most characters of a sample text. Every family on screen lays the whole of it out, so a
/// document pasted into a sample field would stop the window; no real sample comes near this.
pub(crate) const SAMPLE_CHARS: usize = 2_000;
/// The most characters of the Test tab's paragraph, which is laid out once: several pages.
pub(crate) const PARAGRAPH_CHARS: usize = 10_000;

/// The start of `text` of at most `most` characters, cut before a letter that would lose its marks.
pub(crate) fn within(text: &str, most: usize) -> &str {
    let Some((end, _)) = text.char_indices().nth(most) else { return text };
    let whole = text.grapheme_indices(true).map(|(at, _)| at).take_while(|at| *at <= end).last().filter(|at| *at > 0);
    text.get(..whole.unwrap_or(end)).unwrap_or(text)
}

/// Reads a saved sample text, cut to [`SAMPLE_CHARS`].
pub(crate) fn sample_text<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    String::deserialize(from).map(|text| within(&text, SAMPLE_CHARS).to_owned())
}

/// Reads the saved paragraph, cut to [`PARAGRAPH_CHARS`].
fn paragraph_text<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(from)?.map(|text| within(&text, PARAGRAPH_CHARS).to_owned()))
}

/// The app's own settings, beside the library sections.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// How the library's families show.
    pub library_view: LibraryView,
    /// What the app does with active fonts.
    pub activation: ActivationPrefs,
    /// What closing the window does.
    pub startup: StartupPrefs,
    /// Whether the library sidebar shows, and its width.
    pub sidebar: SidebarPrefs,
    /// The details pane's width and tab.
    pub details: DetailsPrefs,
    /// The Test tab's layout and its paragraph's text, size and alignment, in `[tester]`, the
    /// section saved settings have it in.
    #[serde(rename = "tester")]
    pub test: TestPrefs,
    /// The families being compared.
    pub compare: ComparePrefs,
    /// The names the user gave library folders.
    pub folders: FolderPrefs,
    // Task C1.
    /// The Features tab's live sample.
    pub features: FeaturesPrefs,
    // Task var.
    /// The Variable tab's sample.
    pub variable: VariablePrefs,
    // Task empty.
    /// The first-run notice over the families.
    pub first_run: FirstRunPrefs,
    // Task f-glyphs.
    /// The Glyphs tab.
    pub glyphs: GlyphsPrefs,
    // Task f-libset.
    /// What the library reads from its folders and the system, and its standard folder.
    pub library: LibraryPrefs,
    // Task f-dupes.
    /// The user's choices among copies of a font.
    pub copies: CopyPrefs,
    // Task f-samplebar2.
    /// The sample bar at the bottom of the window.
    pub sample_bar: SampleBarPrefs,
    // Task f-print.
    /// The Print dialog's last choices.
    pub print: PrintPrefs,
    /// What importing does.
    pub import: ImportPrefs,
    /// The interface's language.
    pub interface: InterfacePrefs,
    /// The swatches collections and tags take their colours from.
    pub mark_colours: MarkColourPrefs,
}

/// The swatches collections and tags take their colours from: `[mark_colours]`. A collection's or
/// tag's colour is a place among them, so changing a swatch recolours every one that has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkColourPrefs {
    /// The swatches the user changed or added, as `#rrggbb`, each by its number in the Colour menu,
    /// from 1. Every other one is the theme's, and follows it from light to dark. As a table, it is
    /// merged colour by colour when two windows save theirs.
    pub edited: BTreeMap<String, String>,
}

/// The interface: `[interface]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InterfacePrefs {
    /// The interface language: `auto` for the system's, or a language code from the catalogs
    /// (`fr`, `pt-br`). A code the catalogs don't have reads as `auto`.
    pub language: String,
}

impl Default for InterfacePrefs {
    fn default() -> Self {
        InterfacePrefs { language: crate::language::AUTOMATIC.to_owned() }
    }
}

/// The sizes a glyph sheet can print its glyphs at, in points.
pub const GLYPH_SIZES: std::ops::RangeInclusive<f64> = 6.0..=48.0;
/// The glyph sheet's glyph size until the user picks another.
pub const DEFAULT_GLYPH_SIZE: f32 = 12.0;

/// The Print dialog's last choices and the Glyphs tab's glyph size: `[print]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrintPrefs {
    /// The paper last printed on, `a4` or `letter`; empty takes the usual paper of the language.
    pub paper: String,
    /// The specimen shows every style of the family.
    pub every_style: bool,
    /// The size the glyph sheet prints its glyphs at, in points, as the Glyphs tab sets it; read it
    /// through [`PrintPrefs::glyph_points`].
    pub glyph_size: f32,
    /// What the Print tab's one-page sheet shows.
    pub sheet: SheetPrefs,
}

impl PrintPrefs {
    /// The glyph sheet's glyph size: the saved one within [`GLYPH_SIZES`], to a tenth of a point, or
    /// the default when the file holds no number.
    pub fn glyph_points(&self) -> f32 {
        let (low, high) = (*GLYPH_SIZES.start() as f32, *GLYPH_SIZES.end() as f32);
        if self.glyph_size.is_finite() { tenth(self.glyph_size.clamp(low, high)) } else { DEFAULT_GLYPH_SIZE }
    }
}

impl Default for PrintPrefs {
    fn default() -> Self {
        PrintPrefs { paper: String::new(), every_style: false, glyph_size: DEFAULT_GLYPH_SIZE, sheet: SheetPrefs::default() }
    }
}

/// The sizes the print sheet's waterfall shows until the user lists others, in points.
pub const SHEET_SIZES: [f32; 15] = [6.0, 8.0, 10.0, 12.0, 14.0, 16.0, 18.0, 20.0, 24.0, 32.0, 36.0, 42.0, 48.0, 60.0, 72.0];
/// The sizes the print sheet's text can be set in, in points.
pub const SHEET_POINTS: std::ops::RangeInclusive<f64> = 4.0..=200.0;
/// The most paragraphs of running text the sheet takes.
pub const SHEET_PARAGRAPHS: std::ops::RangeInclusive<u8> = 1..=5;

/// What the Print tab's one-page sheet shows: `[print.sheet]`. Every size is in points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SheetPrefs {
    /// The waterfall: a line at each of `sizes`.
    pub waterfall: bool,
    /// The waterfall's lines read the sample text; else the font's name and the line's size.
    pub waterfall_sample: bool,
    pub sizes: Vec<f32>,
    /// The sample text at `sample_size`.
    pub sample: bool,
    pub sample_size: f32,
    /// The characters A to Z, a to z, 0 to 9 and punctuation, at `sample_size`.
    pub characters: bool,
    /// `paragraphs` of running text at `running_size`, beside the waterfall's small sizes.
    pub running: bool,
    pub paragraphs: u8,
    pub running_size: f32,
}

impl Default for SheetPrefs {
    fn default() -> Self {
        SheetPrefs {
            waterfall: true,
            waterfall_sample: true,
            sizes: SHEET_SIZES.to_vec(),
            sample: false,
            sample_size: 18.0,
            characters: true,
            running: true,
            paragraphs: 3,
            running_size: 9.0,
        }
    }
}

/// `points` to the tenth of a point, as the sheets label a size.
fn tenth(points: f32) -> f32 {
    (points * 10.0).round() / 10.0
}

impl SheetPrefs {
    /// These choices with a number for each that is none, as a hand-edited file can hold: such a
    /// size is left out of the waterfall's, and the text sizes take their defaults.
    pub fn numbered(mut self) -> SheetPrefs {
        let defaults = SheetPrefs::default();
        self.sizes.retain(|size| size.is_finite());
        for (points, default) in [(&mut self.sample_size, defaults.sample_size), (&mut self.running_size, defaults.running_size)] {
            if !points.is_finite() {
                *points = default;
            }
        }
        self
    }

    /// The waterfall's sizes, smallest first: the saved ones within [`SHEET_POINTS`], to a tenth of
    /// a point, each once.
    pub fn sizes(&self) -> Vec<f32> {
        let (low, high) = (*SHEET_POINTS.start() as f32, *SHEET_POINTS.end() as f32);
        let mut sizes: Vec<f32> = self.sizes.iter().copied().filter(|size| size.is_finite()).map(|size| tenth(size.clamp(low, high))).collect();
        sizes.sort_by(f32::total_cmp);
        sizes.dedup();
        sizes
    }

    /// `points` within [`SHEET_POINTS`], or `fallback` when it is no number.
    pub fn points(points: f32, fallback: f32) -> f32 {
        if points.is_finite() { points.clamp(*SHEET_POINTS.start() as f32, *SHEET_POINTS.end() as f32) } else { fallback }
    }

    /// The paragraphs of running text, within [`SHEET_PARAGRAPHS`].
    pub fn paragraph_count(&self) -> u8 {
        self.paragraphs.clamp(*SHEET_PARAGRAPHS.start(), *SHEET_PARAGRAPHS.end())
    }
}

/// The copies of a font in more than one place: `[copies]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CopyPrefs {
    /// Font files the library leaves out while their fonts have another copy.
    pub hidden: Vec<PathBuf>,
    /// Font files the library uses before the other copies of their fonts.
    pub chosen: Vec<PathBuf>,
}

impl CopyPrefs {
    /// The choices for the library.
    pub fn choices(&self) -> craft_font_library::CopyChoices {
        craft_font_library::CopyChoices { hidden: self.hidden.iter().cloned().collect(), chosen: self.chosen.iter().cloned().collect() }
    }
}

// Task f-samplebar2.
/// The sample bar at the bottom of the window: `[sample_bar]`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SampleBarPrefs {
    /// The height the user dragged the bar to, in points; none is one line.
    pub height: Option<f32>,
}

/// The details pane's Glyphs tab: `[glyphs]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlyphsPrefs {
    /// The search field and the card of the focused glyph are folded away, so the grid has the room.
    pub tools_folded: bool,
}

/// The library folders: `[folders]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderPrefs {
    /// The name each renamed folder shows instead of its own, by the folder's path.
    pub names: BTreeMap<PathBuf, String>,
}

/// The library sidebar: `[sidebar]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    /// Whether the sidebar shows beside the families.
    pub shown: bool,
    /// The width the user dragged the sidebar to, in points; none is the theme's dock column width.
    pub width: Option<f32>,
    /// The order of the folders under Folders, by name: the library folders and the folders in
    /// each.
    pub folder_order: FolderOrder,
    /// Whether the Collections section shows (Settings › Font List).
    pub show_collections: bool,
    /// Whether the Smart Filters section shows.
    pub show_smart_filters: bool,
    /// Whether the Tags section shows.
    pub show_tags: bool,
}

impl Default for SidebarPrefs {
    fn default() -> Self {
        SidebarPrefs {
            shown: true,
            width: None,
            folder_order: FolderOrder::default(),
            show_collections: true,
            show_smart_filters: true,
            show_tags: true,
        }
    }
}

/// The order folders are listed in by name: the order of the interface's language, numbers by
/// value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FolderOrder {
    /// A to Z.
    #[default]
    Ascending,
    /// Z to A.
    Descending,
}

/// The details pane beside the families: `[details]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetailsPrefs {
    /// The width the user dragged the pane to, in points; none is the pane's default width.
    pub width: Option<f32>,
    /// The tab the pane shows, kept across families.
    pub tab: DetailsTab,
    /// Selecting a family opens the pane; off, only Show Details, Enter and a family's menu open it.
    pub auto_open: bool,
}

impl Default for DetailsPrefs {
    fn default() -> Self {
        DetailsPrefs { width: None, tab: DetailsTab::default(), auto_open: true }
    }
}

/// The tabs of the details pane, in the pane's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DetailsTab {
    /// The family's faces.
    #[default]
    Styles,
    /// The sample at a ladder of sizes, or a paragraph typed to try the face. Saved settings
    /// may name it by either layout.
    #[serde(alias = "waterfall", alias = "tester")]
    Test,
    /// The face's OpenType features.
    Features,
    /// The face's glyphs.
    Glyphs,
    /// A variable family's axes.
    Variable,
    /// One page of a style to print.
    Print,
    /// What the files say about the family and its faces.
    Info,
}

/// The details pane's Test tab: `[tester]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestPrefs {
    /// How the tab shows the face.
    pub layout: TestLayout,
    /// The paragraph the user typed; none shows each family's sample sentence.
    #[serde(deserialize_with = "paragraph_text")]
    pub text: Option<String>,
    /// The size the paragraph is drawn at, in points.
    pub size: f32,
    /// Where the paragraph's lines sit across the tab, in reading order.
    pub align: SampleAlign,
    /// Whether each line shows again under it without the features and axis values.
    pub show_default: bool,
}

impl Default for TestPrefs {
    fn default() -> Self {
        TestPrefs { layout: TestLayout::default(), text: None, size: SAMPLE_SIZE, align: SampleAlign::default(), show_default: false }
    }
}

/// The Test tab's layouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TestLayout {
    /// The list toolbar's sample at a ladder of sizes, one line each.
    #[default]
    Waterfall,
    /// The tab's own paragraph at one size, wrapped and editable.
    Text,
}

/// The details pane's Features tab: `[features]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeaturesPrefs {
    /// What the sample card shows.
    pub sample: FeatureSample,
    /// The size of the sample card's large sample, in points.
    pub size: f32,
}

impl Default for FeaturesPrefs {
    fn default() -> Self {
        FeaturesPrefs { sample: FeatureSample::default(), size: CARD_SAMPLE_SIZE }
    }
}

/// The size the Features and Variable tabs' large samples start at, in points.
const CARD_SAMPLE_SIZE: f32 = 56.0;

/// What the Features tab's sample card shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FeatureSample {
    /// A text the selected feature changes in the face.
    #[default]
    #[serde(alias = "examples")]
    Feature,
    /// The list toolbar's sample text.
    Text,
}

/// The details pane's Variable tab: `[variable]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VariablePrefs {
    /// What the sample card shows.
    pub sample: VariableSample,
    /// The size of the sample card's large sample, in points.
    pub size: f32,
}

impl Default for VariablePrefs {
    fn default() -> Self {
        VariablePrefs { sample: VariableSample::default(), size: CARD_SAMPLE_SIZE }
    }
}

/// What the Variable tab's sample card shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VariableSample {
    /// The family's sample text.
    #[default]
    Sample,
    /// The list toolbar's sample text.
    Text,
}

/// The comparison: `[compare]`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComparePrefs {
    /// The families compared, in the sheet's order.
    pub members: Vec<CompareMember>,
    /// How the sheet lays out its members.
    pub layout: CompareLayout,
    /// Whether baseline, x-height and cap-height lines are drawn across each member.
    pub guides: bool,
}

/// A family in the comparison: `[[compare.members]]`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompareMember {
    /// The family's key, its folded name.
    pub family: String,
    /// The family's name as last seen, which names it when it is gone from the library.
    pub name: String,
    /// The style shown; none shows the family's sample face.
    pub style: Option<String>,
    /// The variation coordinates the user set, by axis tag.
    pub coords: BTreeMap<String, f32>,
}

/// How the comparison sheet lays out its members.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompareLayout {
    /// One member per full-width band, the text on one line at the exact size.
    #[default]
    Rows,
    /// Members side by side, the text wrapped as a paragraph; further rows when the pane is narrow.
    Columns,
}

/// What the app does with active fonts: `[activation]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivationPrefs {
    /// Deactivate every font when the app quits.
    pub deactivate_on_quit: bool,
}

/// Whether the app goes on running: `[startup]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupPrefs {
    /// Closing the window hides it in the system tray, or the macOS menu bar, instead of quitting,
    /// where the app has one ([`crate::tray::AVAILABLE`]).
    pub close_to_tray: bool,
}

impl Default for StartupPrefs {
    fn default() -> Self {
        StartupPrefs { close_to_tray: true }
    }
}

/// How the library's families show: `[library_view]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryView {
    /// A list of families or a grid of tiles.
    pub layout: Layout,
    /// The sample text; empty shows each family's own sample for the scripts it covers.
    #[serde(deserialize_with = "sample_text")]
    pub sample: String,
    /// The sample size in points.
    pub size: f32,
    /// The order of the families.
    pub sort: SortBy,
    /// Samples draw in the background colour on a band of the text colour.
    pub inverted: bool,
    /// Where samples sit across their row or tile.
    pub align: SampleAlign,
    /// Right to left, from the sample bar's RTL switch or a right-to-left language: families that
    /// cover a right-to-left script show that script's sentence, from the right.
    pub rtl: bool,
    /// Symbol, maths and emoji families show in All Fonts, the installed fonts and Recently Added.
    pub show_non_text: bool,
    /// The filter column's choices.
    pub filters: Filters,
    /// The filter column shows beside the families.
    pub filter_column: bool,
    /// The search also lists the collections, tags, smart filters and folders whose names it finds,
    /// over the families.
    pub search_places: bool,
    /// How far the wheel scrolls the families.
    pub scroll_speed: ScrollSpeed,
    /// Letters of the sample text a family lacks show as marked boxes, and its row counts them; off
    /// leaves them to the interface fonts.
    pub mark_missing: bool,
}

impl LibraryView {
    /// Whether a filter narrows the families.
    pub fn filtered(&self) -> bool {
        self.filters.narrows()
    }
}

/// The filter column's choices: `[library_view.filters]`. A list holds a section's ticked
/// choices, any of which a family may match; an empty list keeps every family.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// Where families come from: [`SOURCE_SYSTEM`], [`SOURCE_STORE`] or a library folder's path.
    pub sources: Vec<String>,
    /// Where families stand in activation.
    pub status: ShowFonts,
    /// Category ids ([`Category::id`]).
    pub categories: Vec<String>,
    /// The Language select's choice, an ISO 15924 script code: only families that cover it show.
    /// Choosing one sets the sample text to that script's sentence, unless the user typed their
    /// own, and the reading direction. Empty shows every family.
    pub language: String,
    /// Only families that can draw every character of the sample text show.
    pub every_char: bool,
    /// Properties a family must all have.
    pub properties: Vec<Property>,
    /// The Look section's ranges, at most one per measure; a family's look must be in each.
    pub looks: Vec<LookRange>,
}

/// The source id of the fonts installed on the system.
pub const SOURCE_SYSTEM: &str = "system";
/// The source id of the fonts downloaded into the suite's font store.
pub const SOURCE_STORE: &str = "store";

impl Filters {
    /// Drops a choice of the system's fonts: with them left out of the library, the filter column
    /// doesn't offer them and the choice would find nothing.
    pub(crate) fn drop_system(&mut self) {
        self.sources.retain(|source| source != SOURCE_SYSTEM);
    }

    /// Whether a choice narrows the families.
    pub fn narrows(&self) -> bool {
        !self.sources.is_empty()
            || self.status != ShowFonts::All
            || !self.categories().is_empty()
            || !self.language.trim().is_empty()
            || self.every_char
            || !self.properties.is_empty()
            || self.looks.iter().any(LookRange::narrows)
    }

    /// The ticked categories.
    pub fn categories(&self) -> Vec<Category> {
        self.categories.iter().filter_map(|id| Category::from_id(id)).collect()
    }

    /// The ticked sources.
    pub fn sources(&self) -> Vec<Source> {
        self.sources
            .iter()
            .map(|id| match id.as_str() {
                SOURCE_SYSTEM => Source::System,
                SOURCE_STORE => Source::Store,
                path => Source::Folder(PathBuf::from(path)),
            })
            .collect()
    }
}

/// The id [`Filters::sources`] keeps `source` by.
pub fn source_id(source: &Source) -> String {
    match source {
        Source::System => SOURCE_SYSTEM.to_owned(),
        Source::Store => SOURCE_STORE.to_owned(),
        Source::Folder(path) => path.to_string_lossy().into_owned(),
    }
}

impl Default for LibraryView {
    fn default() -> Self {
        LibraryView {
            layout: Layout::default(),
            sample: String::new(),
            size: SAMPLE_SIZE,
            sort: SortBy::default(),
            inverted: false,
            align: SampleAlign::default(),
            rtl: false,
            show_non_text: false,
            filters: Filters::default(),
            filter_column: true,
            search_places: true,
            scroll_speed: ScrollSpeed::default(),
            mark_missing: true,
        }
    }
}

/// Where a sample sits across its row or tile, in reading order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SampleAlign {
    /// At the reading start.
    #[default]
    Start,
    /// Centred.
    Centre,
    /// At the reading end.
    End,
    /// Wrapped lines run from edge to edge; a paragraph's last line, and a single line, at the
    /// reading start.
    JustifyStart,
    /// Wrapped lines run from edge to edge; a paragraph's last line, and a single line, centred.
    JustifyCentre,
    /// Wrapped lines run from edge to edge; a paragraph's last line, and a single line, at the
    /// reading end.
    JustifyEnd,
}

impl SampleAlign {
    /// Where a line that is not stretched sits: a single line, or a justified paragraph's last.
    pub fn line(self) -> SampleAlign {
        match self {
            SampleAlign::Start | SampleAlign::JustifyStart => SampleAlign::Start,
            SampleAlign::Centre | SampleAlign::JustifyCentre => SampleAlign::Centre,
            SampleAlign::End | SampleAlign::JustifyEnd => SampleAlign::End,
        }
    }

    /// Whether wrapped lines, except each paragraph's last, run from edge to edge.
    pub fn justified(self) -> bool {
        self != self.line()
    }

    /// The same alignment from the other side: the start and the end swap, the centre stays.
    pub fn mirrored(self) -> SampleAlign {
        match self {
            SampleAlign::Start => SampleAlign::End,
            SampleAlign::End => SampleAlign::Start,
            SampleAlign::JustifyStart => SampleAlign::JustifyEnd,
            SampleAlign::JustifyEnd => SampleAlign::JustifyStart,
            centre => centre,
        }
    }
}

/// How the library view lays out its families.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// One family per row.
    #[default]
    List,
    /// Families as tiles.
    Tiles,
}

/// How far the wheel scrolls the families, as `config.toml` spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollSpeed {
    /// Half the system's distance.
    Slow,
    /// The system's distance.
    #[default]
    Normal,
    /// Twice the system's distance.
    Fast,
}

impl ScrollSpeed {
    /// The factor on the system's wheel distance.
    pub fn factor(self) -> f32 {
        match self {
            ScrollSpeed::Slow => 0.5,
            ScrollSpeed::Normal => 1.0,
            ScrollSpeed::Fast => 2.0,
        }
    }
}

/// The order of the library's families, as `config.toml` spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SortBy {
    /// By family name.
    #[default]
    Name,
    /// By family name, from Z to A.
    NameDescending,
    /// The newest first.
    RecentlyAdded,
    /// The most styles first.
    Styles,
}

/// Which of the library's families show by where they stand in activation, as `config.toml`
/// spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShowFonts {
    /// Every family.
    #[default]
    All,
    /// Families with an active face.
    Active,
    /// Families with no active face that are not wholly installed.
    Inactive,
}

impl From<ShowFonts> for Standing {
    fn from(show: ShowFonts) -> Standing {
        match show {
            ShowFonts::All => Standing::Any,
            ShowFonts::Active => Standing::Active,
            ShowFonts::Inactive => Standing::Inactive,
        }
    }
}

impl From<SortBy> for Sort {
    fn from(sort: SortBy) -> Sort {
        match sort {
            SortBy::Name => Sort::Name,
            SortBy::NameDescending => Sort::NameDescending,
            SortBy::RecentlyAdded => Sort::RecentlyAdded,
            SortBy::Styles => Sort::Styles,
        }
    }
}

impl Settings for Prefs {
    const APP_ID: &'static str = SETTINGS_ID;
    const SCHEMA_VERSION: u32 = 1;
}

/// Opens the user's settings. Problems are logged; the store falls back to defaults, section by
/// section, and never fails.
pub fn open() -> SharedSettings<Prefs> {
    let (store, report) = SettingsStore::<Prefs>::open(Location::Auto);
    if report.has_problems() {
        log::warn!("settings: {report:?}");
    }
    SharedSettings::new(store)
}

/// Where the app keeps what is not a setting (the library's own data, the index cache), as the
/// settings' location rules decide it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataPlace {
    /// Nothing is read or written: the settings are isolated or in memory.
    Nowhere,
    /// In these folders and files.
    At {
        /// The folder of the library's data.
        library: PathBuf,
        /// The index cache's file.
        cache: Option<PathBuf>,
        /// The folder of the record of the activated fonts.
        activation: Option<PathBuf>,
        /// The settings folder of a portable copy, which keeps everything of its own in it: its
        /// font store and themes too.
        portable: Option<PathBuf>,
    },
}

impl DataPlace {
    /// The settings folder of a portable copy; `None` for any other.
    pub fn portable(&self) -> Option<&Path> {
        match self {
            DataPlace::At { portable, .. } => portable.as_deref(),
            DataPlace::Nowhere => None,
        }
    }
}

/// Where this copy keeps its data. A portable copy keeps all of it in its settings folder, beside
/// the app. A settings folder named by the environment variable holds the library's data too, so
/// a test profile keeps its own; the index cache and the record of the activated fonts, which are
/// active for the user whatever the profile, stay in the platform's folders. Isolated settings
/// keep nothing.
pub fn data_place() -> DataPlace {
    let resolved = paths::resolve(SETTINGS_ID, &Portable::DEFAULT, &Location::Auto, &Probe::default());
    place_of(resolved, paths::data_dir(SETTINGS_ID), paths::cache_dir(SETTINGS_ID))
}

/// A file in a portable copy's settings folder: the settings themselves, or the library's data.
const PORTABLE_DATA: Portable = Portable { markers: &["config/config.toml", "config/library/config.toml"], dir: Portable::DEFAULT.dir };

/// Where this copy kept its data while it was portable, when it uses the user's folders now and that
/// folder is still beside it. A copy that is portable but can't write there is not such a one.
pub fn left_portable_place() -> Option<DataPlace> {
    left_place_of(&Probe::default(), paths::data_dir(SETTINGS_ID), paths::cache_dir(SETTINGS_ID))
}

/// [`left_portable_place`] for what `probe` finds and the platform's `data` and `cache` folders.
fn left_place_of(probe: &Probe, data: Option<PathBuf>, cache: Option<PathBuf>) -> Option<DataPlace> {
    let now = paths::resolve(SETTINGS_ID, &Portable::DEFAULT, &Location::Auto, probe);
    if now.rule != Rule::Platform || now.warning.is_some() {
        return None;
    }
    let left = paths::resolve(SETTINGS_ID, &PORTABLE_DATA, &Location::Auto, probe);
    (left.rule == Rule::Portable).then(|| place_of(left, data, cache))
}

/// [`data_place`] for the settings folder `resolved` and the platform's `data` and `cache` folders.
fn place_of(resolved: Resolved, data: Option<PathBuf>, cache: Option<PathBuf>) -> DataPlace {
    const CACHE: &str = "library-index.v1.bin";
    const LIBRARY: &str = "library";
    let cache = cache.map(|dir| dir.join(CACHE));
    let activation = data.as_ref().map(|dir| dir.join(craft_font_activation::FOLDER));
    match (resolved.rule, resolved.dir) {
        (Rule::Isolated(_) | Rule::Memory, _) => DataPlace::Nowhere,
        (Rule::Portable, Some(dir)) => DataPlace::At {
            library: dir.join(LIBRARY),
            cache: Some(dir.join(CACHE)),
            activation: Some(dir.join(craft_font_activation::FOLDER).join(this_account())),
            portable: Some(dir),
        },
        (Rule::Override | Rule::EnvVar(_), Some(dir)) => DataPlace::At { library: dir.join(LIBRARY), cache, activation, portable: None },
        _ => match data {
            Some(dir) => DataPlace::At { library: dir.join(LIBRARY), cache, activation, portable: None },
            None => DataPlace::Nowhere,
        },
    }
}

/// A folder for this user in one for this computer. Fonts are activated for one user of one
/// computer, so a portable copy carried to another one starts there with none, and still knows its
/// own when it is back.
pub(crate) fn this_account() -> PathBuf {
    account_of(|name| std::env::var(name).ok())
}

/// [`this_account`] with the environment variables `var` reads. An empty one names nothing.
fn account_of(var: impl Fn(&str) -> Option<String>) -> PathBuf {
    let named = |names: [&str; 2]| names.into_iter().filter_map(&var).find(|value| !value.is_empty()).unwrap_or_default();
    account_folder(&named(["COMPUTERNAME", "HOSTNAME"]), &named(["USERNAME", "USER"]))
}

/// The folder of `user` on `computer`, another one for each pair: a character a folder's name may
/// not hold is written as its number, and so is the `%` that marks one.
fn account_folder(computer: &str, user: &str) -> PathBuf {
    let folder = |name: &str| {
        if name.is_empty() {
            return "%".to_owned();
        }
        name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c.to_string() } else { format!("%{:x}%", u32::from(c)) }).collect()
    };
    Path::new(&folder(computer)).join(folder(user))
}

// Task empty.
/// The first-run notice: `[first_run]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FirstRunPrefs {
    /// The notice was closed, or the user added a folder or opened the free fonts; it never shows
    /// again.
    pub done: bool,
}

// Task f-libset.
/// What the library reads, and where imported fonts go: `[library]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryPrefs {
    /// Files and folders whose names start with a dot are read from the library's folders.
    pub show_hidden: bool,
    /// The fonts installed on the system show beside the library's own.
    pub show_system: bool,
    /// The folder imported fonts are copied into.
    pub standard_folder: Option<PathBuf>,
    // Task f-group.
    /// The styles of a family are one entry in the list; off, each style is its own.
    pub group_families: bool,
}

impl Default for LibraryPrefs {
    fn default() -> Self {
        LibraryPrefs { show_hidden: false, show_system: true, standard_folder: None, group_families: true }
    }
}

/// What importing fonts does: `[import]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportPrefs {
    /// Imported fonts are made active.
    pub activate: bool,
    /// A note over the font list says what the import did; off, it shows only when something
    /// went wrong.
    pub report: bool,
    /// Imported fonts go into a new collection named for the day.
    pub new_collection: bool,
    /// What a folder dropped on the window does.
    pub folders: FolderImport,
    /// A font the library already reads from the very file being imported is handled by
    /// `same_place` without asking.
    pub same_place_silent: bool,
    /// What happens to a font the library already reads from the very file being imported.
    pub same_place: SamePlace,
    /// A font the library already has in another file is handled by `in_library` without
    /// asking.
    pub in_library_silent: bool,
    /// What happens to a font the library already has in another file.
    pub in_library: InLibrary,
}

impl Default for ImportPrefs {
    fn default() -> Self {
        ImportPrefs {
            activate: false,
            report: true,
            new_collection: false,
            folders: FolderImport::default(),
            same_place_silent: false,
            same_place: SamePlace::default(),
            in_library_silent: false,
            in_library: InLibrary::default(),
        }
    }
}

/// What importing a folder does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FolderImport {
    /// The folder is added to the library where it is; nothing is copied.
    #[default]
    InPlace,
    /// Every font in it and its subfolders is copied into the import folder, side by side.
    CopyTogether,
    /// Its fonts are copied into a folder of its name in the import folder, in their subfolders.
    CopyKeepingStructure,
}

/// What happens to a font the library already reads from the very file being imported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SamePlace {
    /// Nothing is copied; the font in the library is used.
    #[default]
    UseExisting,
    /// The library reads the file again, in case it changed.
    ReadAgain,
    /// Nothing is copied or used.
    Skip,
    /// The file is copied into the import folder anyway, as a second copy in the library. Only
    /// the question offers it, for a font dragged from one library folder to another.
    Copy,
}

/// What happens to a font the library already has in another file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InLibrary {
    /// The new one is copied too, with a number after its name.
    Duplicate,
    /// Nothing is copied; the font in the library is used.
    #[default]
    UseExisting,
    /// The new one is written over the file in the import folder.
    Replace,
    /// Nothing is copied or used.
    Skip,
}

#[cfg(test)]
mod tests {
    use craft::font_manager::FontEnv;

    use super::*;

    #[test]
    fn each_user_of_each_computer_has_a_folder_of_their_own() {
        let accounts = [
            ("pc", "alice.smith"),
            ("pc", "alice_smith"),
            ("pc", "alice%2e%smith"),
            ("a-b", "c"),
            ("a", "b-c"),
            ("pc", ".."),
            ("pc", ""),
            ("", "pc"),
        ];
        let folders: std::collections::HashSet<PathBuf> = accounts.iter().map(|(computer, user)| account_folder(computer, user)).collect();
        assert_eq!(folders.len(), accounts.len(), "{folders:?}");
        let empty_first = |name: &str| match name {
            "COMPUTERNAME" => Some(String::new()),
            "HOSTNAME" => Some("pc".to_owned()),
            "USER" => Some("alice".to_owned()),
            _ => None,
        };
        assert_eq!(account_of(empty_first), account_folder("pc", "alice"), "an empty variable names nothing");
        for folder in folders {
            assert!(
                folder.components().all(|part| matches!(part, std::path::Component::Normal(_))) && folder.components().count() == 2,
                "{folder:?}"
            );
        }
    }

    #[test]
    fn a_portable_copy_keeps_everything_of_its_own_in_its_folder_and_an_installed_one_nothing_there() {
        let (own, data, cache) = (Path::new("stick").join("config"), PathBuf::from("data"), PathBuf::from("cache"));
        let place = |rule| place_of(Resolved { dir: Some(own.clone()), rule, warning: None }, Some(data.clone()), Some(cache.clone()));
        let kept = |place: &DataPlace| {
            let DataPlace::At { library, cache, activation, .. } = place else { panic!("the data is kept") };
            vec![library.clone(), cache.clone().expect("a cache"), activation.clone().expect("a record")]
        };
        let portable = place(Rule::Portable);
        let env = |font_store| FontEnv { font_store, ..FontEnv::default() };
        let store = crate::fonts::environment(env(None), &portable).font_store.expect("a font store of its own");
        let named = Some(PathBuf::from("named"));
        assert_eq!(crate::fonts::environment(env(named.clone()), &portable).font_store, named, "the variable names another");
        for path in kept(&portable).into_iter().chain([store]) {
            assert!(path.starts_with(&own), "{} is in the copy's folder", path.display());
        }
        let installed = place(Rule::Platform);
        assert_eq!(crate::fonts::environment(env(None), &installed).font_store, None);
        for path in kept(&installed) {
            assert!(path.starts_with(&data) || path.starts_with(&cache), "{} is in the user's folders", path.display());
        }
    }

    #[test]
    fn the_folder_of_a_copy_that_was_portable_is_found_once_its_markers_are_gone() {
        let beside = std::env::temp_dir().join(format!("fontcraft-left-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&beside);
        let (own, user) = (beside.join(Portable::DEFAULT.dir), beside.join("user"));
        let found = |set: Option<&'static str>| {
            let probe = Probe { env: Box::new(move |_| set.map(Into::into)), exe_dir: Some(beside.clone()), platform_config_dir: Some(user.clone()) };
            left_place_of(&probe, Some(user.clone()), Some(user.clone()))
        };
        std::fs::create_dir_all(&own).expect("the folder is made");
        assert_eq!(found(None), None, "a folder of that name with none of our data");
        for data in ["config.toml", "library/config.toml"] {
            std::fs::create_dir_all(own.join("library")).expect("the folder is made");
            std::fs::write(own.join(data), "").expect("the data is written");
            let place = found(None).unwrap_or_else(|| panic!("{data} tells"));
            assert_eq!(place.portable(), Some(own.as_path()));
            assert_eq!(found(Some("elsewhere")), None, "a test profile");
            for marker in Portable::DEFAULT.markers {
                std::fs::write(beside.join(marker), "").expect("the marker is written");
                assert_eq!(found(None), None, "the copy is portable");
                std::fs::remove_file(beside.join(marker)).expect("the marker is deleted");
            }
            std::fs::remove_file(own.join(data)).expect("the data is deleted");
        }
        std::fs::remove_dir_all(&beside).expect("the folder is deleted");
    }

    #[test]
    fn a_saved_waterfall_or_tester_tab_opens_the_test_tab() {
        for saved in ["waterfall", "tester", "test"] {
            let prefs: Prefs = serde_json::from_str(&format!(r#"{{"details": {{"tab": "{saved}"}}}}"#)).expect("the settings read");
            assert_eq!(prefs.details.tab, DetailsTab::Test, "{saved}");
        }
    }

    /// A hand-edited file can hold `nan`, which never equals itself: the choices read from it do.
    #[test]
    fn sheet_choices_that_are_no_numbers_read_as_ones() {
        let saved = SheetPrefs { sizes: vec![f32::NAN, 8.0, f32::INFINITY], sample_size: f32::NAN, running_size: 11.0, ..SheetPrefs::default() };
        let read = saved.numbered();
        assert_eq!(read, read.clone(), "they equal themselves");
        assert_eq!(read, SheetPrefs { sizes: vec![8.0], running_size: 11.0, ..SheetPrefs::default() }, "the numbers stay");
    }

    #[test]
    fn a_saved_sample_or_paragraph_longer_than_any_real_one_is_cut_as_it_is_read() {
        let long = "word ".repeat(200_000);
        let prefs: Prefs =
            serde_json::from_value(serde_json::json!({ "library_view": { "sample": long }, "tester": { "text": long } })).expect("they read");
        for cut in [&prefs.library_view.sample, prefs.test.text.as_ref().expect("a paragraph")] {
            assert!(!cut.is_empty() && cut.len() < long.len() / 10 && long.starts_with(cut.as_str()), "{} bytes are kept", cut.len());
        }
        let real = "Two lines\nof a sample: 0123456789 čšž 永字八法";
        let prefs: Prefs =
            serde_json::from_value(serde_json::json!({ "library_view": { "sample": real }, "tester": { "text": real } })).expect("they read");
        assert_eq!((prefs.library_view.sample.as_str(), prefs.test.text.as_deref()), (real, Some(real)), "a real one stays whole");
        assert_eq!(Prefs::default(), serde_json::from_str("{}").expect("no settings read"));
    }

    #[test]
    fn a_text_is_cut_at_its_most_characters_or_before_the_one_that_would_lose_its_marks() {
        for (text, most, kept) in [("abc", 3, "abc"), ("abc", 2, "ab"), ("", 2, ""), ("ae\u{301}b", 2, "a"), ("ae\u{301}b", 3, "ae\u{301}")] {
            assert_eq!(within(text, most), kept, "{text:?} within {most}");
        }
        // One letter with more marks than fit is cut among them.
        assert_eq!(within("e\u{301}\u{301}\u{301}", 2), "e\u{301}");
    }
}
