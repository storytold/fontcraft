//! The printed sheets: a family's specimen and a style's glyphs, laid out on the paper and written
//! as PDF with their fonts embedded (only the glyphs the pages use).
//!
//! Layout first makes each page a list of [`Item`]s, measured with the fonts' own advances, so the
//! page count is known before anything is written; the footers then name it.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use craft::i18n::Format;
use craft::pdf::write::backend::color::rgb;
use craft::pdf::write::backend::geom::{PathBuilder, Point};
use craft::pdf::write::backend::page::PageSettings;
use craft::pdf::write::backend::paint::{Fill, Stroke};
use craft::pdf::write::backend::text::{Font, GlyphId, KrillaGlyph, TextDirection};
use craft::pdf::write::backend::{SerializeSettings, surface::Surface};
use craft::pdf::write::{self, Metadata, WriteError, Writer};
use craft::text::{bidi, segment};
use craft_font_library::coverage;
use skrifa::instance::{Location, LocationRef, Size};
use skrifa::outline::pen::ControlBoundsPen;
use skrifa::outline::{DrawSettings, OutlineGlyphCollection};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

use crate::library::details::ignorable;
use crate::library::preview::axis_text;
use crate::library::samples::{self, reads_rtl};
use crate::prefs::{DEFAULT_GLYPH_SIZE, GLYPH_SIZES, SheetPrefs};
use crate::words::LibraryWords;

/// The paper a sheet is laid out on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paper {
    #[default]
    A4,
    Letter,
}

impl Paper {
    pub const ALL: [Paper; 2] = [Paper::A4, Paper::Letter];

    /// Width and height in points.
    pub fn size(self) -> (f32, f32) {
        match self {
            Paper::A4 => (595.28, 841.89),
            Paper::Letter => (612.0, 792.0),
        }
    }

    /// The key the dialog and the settings keep it under.
    pub fn key(self) -> &'static str {
        match self {
            Paper::A4 => "a4",
            Paper::Letter => "letter",
        }
    }

    pub fn from_key(key: &str) -> Option<Paper> {
        Paper::ALL.into_iter().find(|paper| paper.key() == key)
    }

    /// The usual paper where the language tag `tag` (such as `en-US`) is spoken: Letter in the
    /// Americas' Letter countries and the Philippines, A4 elsewhere and without a region.
    pub fn for_language(tag: &str) -> Paper {
        const LETTER: [&str; 9] = ["US", "CA", "MX", "PH", "CL", "CO", "VE", "GT", "PR"];
        let region = tag.split(['-', '_']).skip(1).find(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_alphabetic()));
        match region {
            Some(region) if LETTER.iter().any(|letter| letter.eq_ignore_ascii_case(region)) => Paper::Letter,
            _ => Paper::A4,
        }
    }
}

/// The variation coordinates a style is drawn at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coords {
    /// The style's own: a named instance's values. An axis it doesn't name is at its default.
    pub own: Vec<([u8; 4], f32)>,
    /// Those it is drawn at: its own with the axes the user moved over them. None draws the font's
    /// default instance.
    pub at: Vec<([u8; 4], f32)>,
}

/// A font as read from its file.
#[derive(Clone)]
pub struct FaceData {
    pub style: String,
    pub data: Arc<[u8]>,
    pub index: u32,
    pub coords: Coords,
}

/// What a sheet shows.
#[derive(Clone)]
pub enum Content {
    /// A family's specimen: the style at `shown` of `faces` on the first page, then, with
    /// `every_style` and more than one style, a section for each style.
    Specimen { faces: Vec<FaceData>, shown: usize, every_style: bool, sample: String, paragraph: String },
    /// Every character of one style in a grid of outlined cells, grouped by Unicode block, with
    /// its code point under it.
    Glyphs(FaceData, GlyphLook),
    /// One page of one style: its waterfall, sample text, characters and running text, as the Print
    /// tab chooses them, always on a single page.
    Page(FaceData, PageLook),
    /// The comparison: each member in a tile of a fixed grid of two columns and three rows, its
    /// text at [`COMPARE_SIZE`], on a single page.
    Compare(Vec<Compared>, GlyphLook),
}

/// A member of a printed comparison.
#[derive(Clone)]
pub struct Compared {
    pub family: String,
    /// None when its file can't be read.
    pub face: Option<FaceData>,
    /// What its tile reads: the sample text or the preview sentence the comparison shows.
    pub text: String,
}

/// How a one-page sheet looks and what it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct PageLook {
    /// What the page shows, as the Print tab sets it.
    pub options: SheetPrefs,
    /// The sample text the waterfall and the sample line read.
    pub sample: String,
    /// The family's own sample, in a script it covers: the running text of a font that draws
    /// neither the placeholder nor `sample`.
    pub own: String,
    /// How many styles the family has.
    pub styles: usize,
    /// The font file's format, such as OTF; empty leaves it out.
    pub format: String,
    /// The colour of the headings and rules: see [`paper_accent`].
    pub accent: Rgb,
    /// The date in the top corner, written out; none leaves the corner empty.
    pub date: Option<String>,
}

impl Default for PageLook {
    fn default() -> Self {
        PageLook {
            options: SheetPrefs::default(),
            sample: String::new(),
            own: String::new(),
            styles: 1,
            format: String::new(),
            accent: DARK_GRAY,
            date: None,
        }
    }
}

/// How a glyph sheet looks.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphLook {
    /// The glyphs' size in points, within [`GLYPH_SIZES`].
    pub size: f32,
    /// The font file's format, such as OTF; empty leaves it out.
    pub format: String,
    /// The colour of the headings and the cells' outlines: see [`paper_accent`].
    pub accent: Rgb,
    /// The date in the top corner, written out; none leaves the corner empty.
    pub date: Option<String>,
}

impl Default for GlyphLook {
    fn default() -> Self {
        GlyphLook { size: DEFAULT_GLYPH_SIZE, format: String::new(), accent: DARK_GRAY, date: None }
    }
}

/// The headings' colour when the theme's accent is too pale for white paper.
const DARK_GRAY: Rgb = [64, 64, 64];

/// The theme's `accent` as the sheet's headings and outlines show it on white paper: itself when
/// text in it reads on white (4.5:1), else dark gray.
pub fn paper_accent(accent: Rgb) -> Rgb {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * linear(accent[0]) + 0.7152 * linear(accent[1]) + 0.0722 * linear(accent[2]);
    if 1.05 / (luminance + 0.05) >= 4.5 { accent } else { DARK_GRAY }
}

/// `color` mixed with white paper: `part` of it, the rest white.
fn on_paper(color: Rgb, part: f32) -> Rgb {
    color.map(|c| (f32::from(c) * part + 255.0 * (1.0 - part)).round().clamp(0.0, 255.0) as u8)
}

/// A sheet to write.
#[derive(Clone)]
pub struct Sheet {
    pub family: String,
    pub content: Content,
    pub paper: Paper,
    /// The interface's faces in their order, for the headings, notes and code points. What none of
    /// them draws is set in the sheet's own fonts.
    pub labels: Vec<FaceData>,
    pub words: LibraryWords,
    pub format: Arc<Format>,
}

/// A written sheet.
#[derive(Debug)]
pub struct Written {
    pub pdf: Vec<u8>,
    pub pages: usize,
    /// The families of a comparison the sheet leaves out, as their fonts can't be read or embedded.
    pub left_out: Vec<String>,
}

/// Why a sheet could not be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The font of this style, or of each of these, can't be read or embedded.
    Font(String),
    /// The PDF can't be written: the writer's own message, for the log.
    Pdf(String),
}

impl From<WriteError> for Failure {
    fn from(e: WriteError) -> Self {
        Failure::Pdf(e.to_string())
    }
}

/// The margin round each page, in points.
const MARGIN: f32 = 48.0;
/// The width of a rule across the page, in points.
const RULE_WIDTH: f32 = 0.5;
/// The waterfall's sizes, smallest first; the page takes as many as fit.
const WATERFALL: [f32; 12] = [8.0, 9.0, 10.0, 12.0, 14.0, 18.0, 24.0, 30.0, 36.0, 48.0, 60.0, 72.0];
/// Room for the size beside each waterfall line, and the size's own size.
const SIZE_COLUMN: f32 = 34.0;
const SIZE_LABEL: f32 = 7.0;
/// The most of its size a digit of a label is tall: a line lower than that at [`SIZE_LABEL`] has a
/// smaller label, which keeps clear of the next line's.
const DIGIT_HEIGHT: f32 = 0.8;
/// The glyph grid's cells: the narrowest a cell may be, as a multiple of the glyphs' size and in
/// points; the height of a glyph's box, as a multiple of the glyphs' size; and the room between a
/// glyph's box and its cell's edges and code point.
const CELL_WIDTH_PER_SIZE: f32 = 2.2;
const CELL_MIN_WIDTH: f32 = 22.0;
const GLYPH_BOX: f32 = 1.4;
const GLYPH_GAP: f32 = 3.0;
/// The size of the footers, and the least room between a footer's title and what ends its line.
const FOOTER_SIZE: f32 = 7.0;
const FOOTER_GAP: f32 = 12.0;
/// The size of a cell's code point and of the section headings.
const CODE_SIZE: f32 = 5.5;
const HEADING_SIZE: f32 = 7.0;
/// The width of the rule under the glyph sheet's title.
const TITLE_RULE_WIDTH: f32 = 1.5;
/// The size of the glyph sheet's title.
const TITLE_SIZE: f32 = 26.0;
/// The most lines the character summary takes.
const CHARACTER_LINES: usize = 4;
/// The most lines a style's paragraph takes in the every-style sections.
const SECTION_LINES: usize = 3;

/// The least difference between two axis values that tells them apart.
const SAME_VALUE: f32 = 0.005;
/// What ends a text cut to its room.
const ELLIPSIS: &str = "\u{2026}";
/// What parts the facts, and the names, on a line of them.
const FACT_JOIN: &str = " \u{b7} ";
const NAME_JOIN: &str = ", ";

/// A colour on the page: red, green and blue.
pub type Rgb = [u8; 3];

const INK: Rgb = [0, 0, 0];
const MUTED: Rgb = [96, 96, 96];
const RULE: Rgb = [180, 180, 180];

/// A font ready to measure and to embed.
struct Face {
    data: Arc<[u8]>,
    index: u32,
    /// The instance it is measured at.
    location: Location,
    font: Font,
    /// The axes drawn away from the style's own values, each with the value it is drawn at.
    moved: Vec<([u8; 4], f32)>,
    /// What the shaper keeps of the face, read once.
    shaping: harfrust::ShaperData,
    /// The same instance, for the shaper.
    instance: harfrust::ShaperInstance,
    upem: f32,
    ascent: f32,
    descent: f32,
}

impl Face {
    /// Opens the font. One whose tables stop a reader halfway fails as one that can't be read.
    fn load(face: &FaceData) -> Result<Face, Failure> {
        let opened: Result<Face, Failure> = write::guard(|| {
            let open = Face::open(face)?;
            open.run_width("Aa", false, 1.0);
            Ok(open)
        });
        opened.map_err(|_| Failure::Font(face.style.clone()))
    }

    fn open(face: &FaceData) -> Result<Face, Failure> {
        let unreadable = || Failure::Font(face.style.clone());
        let parsed = FontRef::from_index(&face.data, face.index).map_err(|_| unreadable())?;
        // Only the axes the face has: a family can hold variable and static files.
        let axes = parsed.axes();
        let coords: Vec<([u8; 4], f32)> =
            face.coords.at.iter().copied().filter(|(tag, value)| value.is_finite() && axes.get_by_tag(skrifa::Tag::new(tag)).is_some()).collect();
        let location = axes.location(coords.iter().map(|(tag, value)| (skrifa::Tag::new(tag), *value)));
        let own = |tag: &[u8; 4]| {
            let named = face.coords.own.iter().find(|(own, _)| own == tag).map(|(_, value)| *value);
            named.or_else(|| axes.get_by_tag(skrifa::Tag::new(tag)).map(|axis| axis.default_value()))
        };
        let moved = coords.iter().copied().filter(|(tag, value)| own(tag).is_none_or(|own| (own - value).abs() >= SAME_VALUE)).collect();
        let metrics = parsed.metrics(Size::unscaled(), LocationRef::from(&location));
        let variations = (!coords.is_empty()).then_some(coords.as_slice());
        let font = write::font(&face.data, face.index, variations).map_err(|_| unreadable())?;
        let shaped = harfrust::FontRef::from_index(&face.data, face.index).map_err(|_| unreadable())?;
        let shaping = harfrust::ShaperData::new(&shaped);
        let instance = harfrust::ShaperInstance::from_variations(&shaped, coords.iter().map(|(tag, value)| (harfrust::Tag::new(tag), *value)));
        Ok(Face {
            data: Arc::clone(&face.data),
            index: face.index,
            location,
            font,
            moved,
            shaping,
            instance,
            upem: f32::from(metrics.units_per_em.max(1)),
            ascent: metrics.ascent,
            descent: metrics.descent,
        })
    }

    fn parsed(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.data, self.index).ok()
    }

    /// The width of `run`, all of one direction, shaped right to left when `rtl`.
    fn run_width(&self, run: &str, rtl: bool, size: f32) -> f32 {
        let Ok(font) = harfrust::FontRef::from_index(&self.data, self.index) else { return 0.0 };
        let shaper = self.shaping.shaper(&font).instance(Some(&self.instance)).build();
        let mut buffer = harfrust::UnicodeBuffer::new();
        buffer.push_str(run);
        buffer.guess_segment_properties();
        buffer.set_direction(if rtl { harfrust::Direction::RightToLeft } else { harfrust::Direction::LeftToRight });
        let shaped = shaper.shape(buffer, harfrust::ShapeOptions::new());
        let units: i32 = shaped.glyph_positions().iter().map(|at| at.x_advance).sum();
        units as f32 * size / self.upem
    }

    /// The distance between lines at `size`.
    fn line(&self, size: f32) -> f32 {
        ((self.ascent - self.descent) / self.upem).max(1.0) * size * 1.15
    }

    /// The height above the baseline at `size`.
    fn above(&self, size: f32) -> f32 {
        (self.ascent / self.upem).clamp(0.5, 1.5) * size
    }
}

/// A text to set at one size. Its reading order is resolved once, over all of it, so each line cut
/// from it keeps the order the whole gives it, whatever the line itself starts or ends with.
struct Passage<'t> {
    order: bidi::Paragraph<'t>,
    /// Whether it reads right to left.
    rtl: bool,
    size: f32,
    /// The face of each part of the text, in its order.
    faces: Vec<(Range<usize>, usize)>,
    /// The face that draws the ellipsis where the text is cut; none leaves it out.
    ellipsis: Option<usize>,
}

impl<'t> Passage<'t> {
    fn text(&self) -> &'t str {
        self.order.text()
    }

    /// All of the text but the spaces at its end.
    fn all(&self) -> Range<usize> {
        0..self.text().trim_end().len()
    }

    /// The runs of the line `line`, a range of the text, left to right as the line shows them: each
    /// of one direction and one face, by craft's bidirectional algorithm (UAX #9), so Latin words
    /// and digits in an Arabic line keep their own order.
    fn runs(&self, line: Range<usize>) -> Vec<Run> {
        let mut runs = Vec::new();
        for of_level in self.order.visual_runs(line) {
            let rtl = of_level.is_rtl();
            let parts = self.faces.iter().filter_map(|(part, face)| {
                let range = part.start.max(of_level.range.start)..part.end.min(of_level.range.end);
                (!range.is_empty()).then_some(Run { range, rtl, face: *face })
            });
            let from = runs.len();
            runs.extend(parts);
            if rtl {
                runs[from..].reverse();
            }
        }
        runs
    }
}

/// A piece of a text in one direction and one face.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    range: Range<usize>,
    /// Whether it reads right to left.
    rtl: bool,
    face: usize,
}

/// A line cut from a [`Passage`]: its text, with the ellipsis where it has one, and the runs that
/// draw it, left to right.
#[derive(Clone, Debug)]
struct Line {
    text: String,
    runs: Vec<Run>,
    /// Whether its passage reads right to left.
    rtl: bool,
    size: f32,
    width: f32,
}

/// One thing drawn on a page; `face` indexes the sheet's faces.
enum Item {
    Text {
        face: usize,
        size: f32,
        x: f32,
        y: f32,
        text: String,
        /// The pieces of `text` drawn, left to right, each with whether it reads right to left.
        runs: Vec<(Range<usize>, bool)>,
        color: Rgb,
    },
    Glyph {
        face: usize,
        size: f32,
        x: f32,
        y: f32,
        glyph: u32,
        advance: f32,
        text: String,
    },
    Rule {
        x0: f32,
        x1: f32,
        y: f32,
        color: Rgb,
        width: f32,
    },
    /// A rule down the page, from `y0` to `y1`.
    Column {
        x: f32,
        y0: f32,
        y1: f32,
        color: Rgb,
    },
    /// A rectangle's outline: its top left corner and size.
    Frame {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Rgb,
    },
}

impl Item {
    /// The face it is drawn in; none for a line or a frame.
    fn face(&self) -> Option<usize> {
        match self {
            Item::Text { face, .. } | Item::Glyph { face, .. } => Some(*face),
            Item::Rule { .. } | Item::Column { .. } | Item::Frame { .. } => None,
        }
    }
}

/// How the pages' footers read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Footer {
    /// The title and "Page 1 of 2".
    Pages,
    /// A rule in this colour, then the title and "1 / 2".
    Ruled(Rgb),
    /// A rule in this colour, then the title and the app's name: a sheet of one page.
    Named(Rgb),
}

/// One of the interface's faces, loaded once a label needs it.
struct LabelFace {
    data: FaceData,
    tried: bool,
    /// Its place in [`Layout::faces`], once loaded.
    face: Option<usize>,
}

impl LabelFace {
    /// Whether it draws every character of `text`, which [`maps_all`] judges.
    fn draws(&self, text: &str) -> bool {
        FontRef::from_index(&self.data.data, self.data.index).is_ok_and(|font| maps_all(&font, text))
    }
}

/// The pages being laid out, and the faces they draw with: the sheet's own first, then the
/// interface's, each as a label first needs it.
struct Layout {
    faces: Vec<Face>,
    /// How many of `faces` are the sheet's own.
    own: usize,
    labels: Vec<LabelFace>,
    /// The face the labels' heights are measured by: the interface's first, or the sheet's own
    /// first without one.
    label: usize,
    /// The place in the sheet of the member each of a comparison's own faces belongs to.
    members: Vec<usize>,
    width: f32,
    height: f32,
    pages: Vec<Vec<Item>>,
    /// The sheet's name: the PDF's title, and the start of each footer.
    title: String,
    footer: Footer,
    /// See [`Written::left_out`].
    left_out: Vec<String>,
}

impl Layout {
    fn right(&self) -> f32 {
        self.width - MARGIN
    }

    fn bottom(&self) -> f32 {
        // The footer's line sits in the margin.
        self.height - MARGIN
    }

    fn room(&self) -> f32 {
        self.right() - MARGIN
    }

    fn new_page(&mut self) {
        self.pages.push(Vec::new());
    }

    fn put(&mut self, item: Item) {
        if self.pages.is_empty() {
            self.new_page();
        }
        if let Some(page) = self.pages.last_mut() {
            page.push(item);
        }
    }

    /// `text` in `face` at `size`, in the direction it reads.
    fn passage<'t>(&self, face: usize, size: f32, text: &'t str) -> Passage<'t> {
        self.directed(face, size, text, reads_rtl(text))
    }

    /// `text` in `face` at `size`, right to left when `rtl`.
    fn directed<'t>(&self, face: usize, size: f32, text: &'t str, rtl: bool) -> Passage<'t> {
        let ellipsis = draws_all(&self.faces[face], ELLIPSIS).then_some(face);
        Passage { order: order(text, rtl), rtl, size, faces: vec![(0..text.len(), face)], ellipsis }
    }

    /// The label `text` at `size`, each part of it in the first face that draws it: see
    /// [`Layout::choose`].
    fn label_passage<'t>(&mut self, size: f32, text: &'t str, own: usize) -> Passage<'t> {
        let faces = self.choose(text, own);
        let ellipsis = self.drawing(ELLIPSIS, own);
        let rtl = reads_rtl(text);
        Passage { order: order(text, rtl), rtl, size, faces, ellipsis }
    }

    /// The faces the label `text` is set in, each with the part of the text it draws. The names and
    /// facts of a list choose on their own: each takes the first face that draws all of it. One
    /// that no face draws goes word by word, and such a word character by character; what no face
    /// draws at all stays in the interface's first.
    fn choose(&mut self, text: &str, own: usize) -> Vec<(Range<usize>, usize)> {
        let mut chosen: Vec<(Range<usize>, usize)> = Vec::new();
        let mut add = |range: Range<usize>, face: usize| match chosen.last_mut() {
            Some((last, of)) if *of == face => last.end = range.end,
            _ => chosen.push((range, face)),
        };
        for part in listed(text) {
            if let Some(face) = self.drawing(&text[part.clone()], own) {
                add(part, face);
                continue;
            }
            let mut start = part.start;
            for word in text[part].split_inclusive(char::is_whitespace) {
                let range = start..start + word.len();
                start = range.end;
                if let Some(face) = self.drawing(word, own) {
                    add(range, face);
                    continue;
                }
                let mut from = range.start;
                for to in segment::emergency_breaks(text, range.clone()).into_iter().chain([range.end]) {
                    let character = &text[from..to];
                    let base = character.chars().next().map_or(0, char::len_utf8);
                    let face = self.drawing(character, own).or_else(|| self.drawing(&character[..base], own));
                    add(from..to, face.unwrap_or(self.label));
                    from = to;
                }
            }
        }
        chosen
    }

    /// The first face that draws all of `text`: the interface's in their order, then the sheet's
    /// own `own`, then its others.
    fn drawing(&mut self, text: &str, own: usize) -> Option<usize> {
        for at in 0..self.labels.len() {
            if self.labels[at].draws(text)
                && let Some(face) = self.load_label(at)
            {
                return Some(face);
            }
        }
        std::iter::once(own).chain(0..self.own).find(|&at| self.faces.get(at).is_some_and(|face| draws_all(face, text)))
    }

    /// The place in `faces` of the interface's face `at`, which is loaded on its first use. None
    /// when it can't be read.
    fn load_label(&mut self, at: usize) -> Option<usize> {
        let label = self.labels.get_mut(at)?;
        if !label.tried {
            label.tried = true;
            if let Ok(face) = Face::load(&label.data) {
                self.faces.push(face);
                label.face = Some(self.faces.len() - 1);
            }
        }
        label.face
    }

    /// The width of the line `line` of `passage` as the page draws it: each run shaped on its own,
    /// so joined letters and ligatures take their own advances.
    fn width(&self, passage: &Passage<'_>, line: Range<usize>) -> f32 {
        let text = passage.text();
        passage.runs(line).iter().map(|run| self.faces[run.face].run_width(&text[run.range.clone()], run.rtl, passage.size)).sum()
    }

    /// The line `line` of `passage`.
    fn line(&self, passage: &Passage<'_>, line: Range<usize>) -> Line {
        let width = self.width(passage, line.clone());
        let mut runs = passage.runs(line.clone());
        for run in &mut runs {
            run.range = run.range.start - line.start..run.range.end - line.start;
        }
        Line { text: passage.text()[line].to_owned(), runs, rtl: passage.rtl, size: passage.size, width }
    }

    /// All of `passage` on one line.
    fn whole(&self, passage: &Passage<'_>) -> Line {
        self.line(passage, passage.all())
    }

    /// The start of `passage`, up to the last character that fits in `room`.
    fn cut(&self, passage: &Passage<'_>, room: f32) -> Range<usize> {
        let all = passage.all();
        if self.width(passage, all.clone()) <= room {
            return all;
        }
        let text = passage.text();
        let breaks = segment::emergency_breaks(text, all);
        let end = breaks.into_iter().take_while(|&end| self.width(passage, 0..end) <= room).last().unwrap_or(0);
        0..text[..end].trim_end().len()
    }

    /// The start of `passage`, up to the last whole word that fits in `room`; a first word too long
    /// for it is cut where it runs out.
    fn cut_words(&self, passage: &Passage<'_>, room: f32) -> Range<usize> {
        let fits = |end: usize| self.width(passage, 0..end) <= room;
        let (text, all) = (passage.text(), passage.all());
        if fits(all.end) {
            return all;
        }
        let (mut at, mut end) = (0, 0);
        for word in text.split_inclusive(char::is_whitespace) {
            at += word.len();
            let tried = text[..at].trim_end().len();
            if !fits(tried) {
                break;
            }
            end = tried;
        }
        if end == 0 { self.cut(passage, room) } else { 0..end }
    }

    /// `passage` on one line, cut to `room` with "…" at its end where it doesn't fit.
    fn elided(&self, passage: &Passage<'_>, room: f32) -> Line {
        let whole = self.whole(passage);
        if whole.width <= room {
            return whole;
        }
        let Some(face) = passage.ellipsis else { return self.line(passage, self.cut(passage, room)) };
        let width = self.faces[face].run_width(ELLIPSIS, passage.rtl, passage.size);
        let mut line = self.line(passage, self.cut(passage, room - width));
        let start = line.text.len();
        line.text.push_str(ELLIPSIS);
        let run = Run { range: start..line.text.len(), rtl: passage.rtl, face };
        // A line ends on the side its passage reads towards.
        let at = if passage.rtl { 0 } else { line.runs.len() };
        line.runs.insert(at, run);
        line.width += width;
        line
    }

    /// `passage` broken into lines of at most `room`, the first `most` of them: at spaces, and
    /// between the characters of a word too long for a line. A character wider than `room` is left
    /// out.
    fn wrap(&self, passage: &Passage<'_>, room: f32, most: usize) -> Vec<Range<usize>> {
        let text = passage.text();
        let fits = |line: Range<usize>| self.width(passage, line) <= room;
        let mut lines = Vec::new();
        // The line being filled; empty before its first word.
        let mut line = 0..0;
        let mut at = 0;
        for word in text.split_inclusive(char::is_whitespace) {
            if lines.len() >= most {
                break;
            }
            let word = at..at + word.len();
            at = word.end;
            let word = word.start..word.start + text[word].trim_end().len();
            if word.is_empty() {
                continue;
            }
            if !line.is_empty() {
                if fits(line.start..word.end) {
                    line.end = word.end;
                    continue;
                }
                lines.push(line);
            }
            if fits(word.clone()) {
                line = word;
                continue;
            }
            line = word.start..word.start;
            let mut from = word.start;
            for to in segment::emergency_breaks(text, word.clone()).into_iter().chain([word.end]) {
                if lines.len() >= most {
                    break;
                }
                if fits(line.start..to) {
                    line.end = to;
                } else {
                    if !line.is_empty() {
                        lines.push(line);
                    }
                    line = if fits(from..to) { from..to } else { to..to };
                }
                from = to;
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines.truncate(most);
        lines
    }

    /// The lines [`Layout::wrap`] breaks `passage` into.
    fn lines(&self, passage: &Passage<'_>, room: f32, most: usize) -> Vec<Line> {
        self.wrap(passage, room, most).into_iter().map(|line| self.line(passage, line)).collect()
    }

    /// What draws `line` from `x` with its baseline at `y`, left to right: an item for each stretch
    /// in one face.
    fn items(&self, line: &Line, x: f32, y: f32, color: Rgb) -> Vec<Item> {
        let mut x = x;
        let mut items = Vec::new();
        for stretch in line.runs.chunk_by(|a, b| a.face == b.face) {
            let Some(face) = stretch.first().map(|run| run.face) else { continue };
            let runs = stretch.iter().map(|run| (run.range.clone(), run.rtl)).collect();
            items.push(Item::Text { face, size: line.size, x, y, text: line.text.clone(), runs, color });
            x += stretch.iter().map(|run| self.faces[face].run_width(&line.text[run.range.clone()], run.rtl, line.size)).sum::<f32>();
        }
        items
    }

    fn draw(&mut self, line: &Line, x: f32, y: f32, color: Rgb) {
        for item in self.items(line, x, y, color) {
            self.put(item);
        }
    }

    /// Draws `line`, of text set in the font the sheet shows, with its baseline at `y` in the span
    /// of a start and a width: from its start, or ending at its end when the text reads right to
    /// left, as the reading start is on the right.
    fn sample(&mut self, line: &Line, y: f32, (x, room): (f32, f32), color: Rgb) {
        let x = if line.rtl { x + room - line.width } else { x };
        self.draw(line, x, y, color);
    }

    /// Draws the label `text` with its baseline at `y` in the span of a start and a width: from its
    /// start in every language, as the sheet's plan is the same in all of them, and cut to the
    /// width with an ellipsis. `own` is the sheet's face that draws what the interface's can't.
    /// Returns where the label ends.
    fn label_in(&mut self, size: f32, y: f32, (x, room): (f32, f32), text: &str, color: Rgb, own: usize) -> f32 {
        let passage = self.label_passage(size, text, own);
        let line = self.elided(&passage, room);
        self.draw(&line, x, y, color);
        x + line.width
    }

    /// Draws the label `text` at the start of a line of the page, as [`Layout::label_in`] does.
    fn label_line(&mut self, size: f32, y: f32, text: &str, color: Rgb, own: usize) -> f32 {
        self.label_in(size, y, (MARGIN, self.room()), text, color, own)
    }

    /// Draws the label `text` with its baseline at `y`, ending at the right margin.
    fn label_end(&mut self, size: f32, y: f32, text: &str, color: Rgb) {
        let passage = self.label_passage(size, text, 0);
        let line = self.whole(&passage);
        self.draw(&line, self.right() - line.width, y, color);
    }

    /// Draws as much of `passage` as fits, in whole words with `words`, as a line of the waterfall
    /// with its baseline at `y` in the span of a start and a width: `points`, its size, small in a
    /// column at the left, or at the right with `from_right`, then the line, which starts or ends
    /// beside it whichever way its own text reads. The size is never set in the font, which may lack
    /// digits, nor at the line's size, which may leave it no room.
    fn size_line(&mut self, y: f32, points: &str, passage: &Passage<'_>, words: bool, from_right: bool, (x, room): (f32, f32)) {
        let (own, room) = (passage.faces.first().map_or(0, |(_, face)| *face), room - SIZE_COLUMN);
        let cut = if words { self.cut_words(passage, room) } else { self.cut(passage, room) };
        let line = self.line(passage, cut);
        let label = self.label_passage(SIZE_LABEL.min(self.faces[own].line(passage.size) / DIGIT_HEIGHT), points, own);
        let label = self.elided(&label, SIZE_COLUMN - 2.0);
        let end = x + SIZE_COLUMN + room;
        let (label_x, line_x) = if from_right { (end - label.width, end - SIZE_COLUMN - line.width) } else { (x, x + SIZE_COLUMN) };
        self.draw(&label, label_x, y, MUTED);
        self.draw(&line, line_x, y, INK);
    }

    /// The footer of page `at` of `count`, from 0: a rule where the sheet has one, the title, cut to
    /// the room, and what ends the line.
    fn footer(&mut self, at: usize, count: usize, words: &LibraryWords, format: &Format) -> Vec<Item> {
        let numbers = [("n", format.integer(at as u64 + 1)), ("count", format.integer(count as u64))];
        let numbers = numbers.iter().map(|(key, value)| (*key, value.as_str())).collect::<Vec<_>>();
        let (end, rule) = match self.footer {
            Footer::Pages => (words.print_page.fill(&numbers), None),
            Footer::Ruled(color) => (words.print_page_short.fill(&numbers), Some(color)),
            Footer::Named(color) => (crate::NAME.to_owned(), Some(color)),
        };
        let y = self.height - MARGIN / 2.0;
        let mut items = Vec::new();
        if let Some(color) = rule {
            items.push(Item::Rule { x0: MARGIN, x1: self.right(), y: y - 12.0, color, width: RULE_WIDTH });
        }
        let passage = self.label_passage(FOOTER_SIZE, &end, 0);
        let end = self.whole(&passage);
        let end_x = self.right() - end.width;
        items.extend(self.items(&end, end_x, y, MUTED));
        let title = self.title.clone();
        let passage = self.label_passage(FOOTER_SIZE, &title, 0);
        let title = self.elided(&passage, end_x - FOOTER_GAP - MARGIN);
        items.extend(self.items(&title, MARGIN, y, MUTED));
        items
    }

    /// The pages as PDF; with `only`, just what is drawn in that face.
    fn pdf(&self, only: Option<usize>) -> Result<Vec<u8>, Failure> {
        write::guard(|| {
            let title = Some(self.title.clone());
            let metadata = Metadata { creator: crate::NAME.to_owned(), producer: crate::NAME.to_owned(), title, ..Metadata::default() };
            let mut writer = Writer::new(SerializeSettings::default(), metadata);
            for items in &self.pages {
                let settings = PageSettings::from_wh(self.width, self.height).ok_or_else(|| Failure::Pdf("paper size".to_owned()))?;
                let mut page = writer.document_mut().start_page_with(settings);
                let mut surface = page.surface();
                for item in items.iter().filter(|item| only.is_none() || item.face() == only) {
                    draw(&mut surface, &self.faces, item);
                }
                surface.finish();
                page.finish();
            }
            writer.finish().map_err(Failure::from)
        })
    }

    /// The faces that open but can't be embedded: those whose own part of the pages can't be
    /// written. The PDF writer says only that a font failed, not which.
    fn unfit(&self) -> Vec<usize> {
        (0..self.faces.len()).filter(|&face| self.pdf(Some(face)).is_err()).collect()
    }
}

fn paint(color: Rgb) -> rgb::Color {
    rgb::Color::new(color[0], color[1], color[2])
}

/// Strokes `path` in `color`, `width` wide.
fn stroke(surface: &mut Surface<'_>, path: PathBuilder, color: Rgb, width: f32) {
    if let Some(path) = path.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(Stroke { paint: paint(color).into(), width, ..Stroke::default() }));
        surface.draw_path(&path);
        surface.set_stroke(None);
    }
}

/// The reading order of `text`, a paragraph that reads right to left when `rtl`.
fn order(text: &str, rtl: bool) -> bidi::Paragraph<'_> {
    bidi::Paragraph::new(text, if rtl { bidi::Direction::Rtl } else { bidi::Direction::Ltr })
}

/// The names or facts `text` lists, and what parts them, in order and covering it.
fn listed(text: &str) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = 0;
    while let Some((at, join)) = [FACT_JOIN, NAME_JOIN].into_iter().filter_map(|join| Some((start + text[start..].find(join)?, join))).min() {
        let next = at + join.len();
        parts.extend([start..at, at..next]);
        start = next;
    }
    parts.push(start..text.len());
    parts.retain(|part| !part.is_empty());
    parts
}

/// How many lines `step` apart fit in `room`.
fn fitting(room: f32, step: f32) -> usize {
    // The tolerance is for the sums of steps a room may be made of.
    (room / step + 0.001).floor().max(0.0) as usize
}

fn draw(surface: &mut Surface<'_>, faces: &[Face], item: &Item) {
    match item {
        Item::Text { face, size, x, y, text, runs, color } => {
            surface.set_fill(Some(Fill { paint: paint(*color).into(), ..Fill::default() }));
            // The PDF writer shapes a text in one direction, so each run of one direction is drawn
            // on its own, left to right as the line shows them.
            let face = &faces[*face];
            let mut at = *x;
            for (range, rtl) in runs {
                let run = &text[range.clone()];
                let direction = if *rtl { TextDirection::RightToLeft } else { TextDirection::LeftToRight };
                surface.draw_text(Point::from_xy(at, *y), face.font.clone(), *size, run, false, direction);
                at += face.run_width(run, *rtl, *size);
            }
        }
        Item::Glyph { face, size, x, y, glyph, advance, text } => {
            surface.set_fill(Some(Fill { paint: paint(INK).into(), ..Fill::default() }));
            let glyphs = [KrillaGlyph::new(GlyphId::new(*glyph), *advance, 0.0, 0.0, 0.0, 0..text.len(), None)];
            surface.draw_glyphs(Point::from_xy(*x, *y), &glyphs, faces[*face].font.clone(), text, *size, false);
        }
        Item::Rule { x0, x1, y, color, width } => {
            let mut path = PathBuilder::new();
            path.move_to(*x0, *y);
            path.line_to(*x1, *y);
            stroke(surface, path, *color, *width);
        }
        Item::Column { x, y0, y1, color } => {
            let mut path = PathBuilder::new();
            path.move_to(*x, *y0);
            path.line_to(*x, *y1);
            stroke(surface, path, *color, RULE_WIDTH);
        }
        Item::Frame { x, y, w, h, color } => {
            let mut path = PathBuilder::new();
            path.move_to(*x, *y);
            path.line_to(*x + *w, *y);
            path.line_to(*x + *w, *y + *h);
            path.line_to(*x, *y + *h);
            path.close();
            stroke(surface, path, *color, RULE_WIDTH);
        }
    }
}

/// Every one of `styles` loaded; the first that can't be read fails.
fn load(styles: &[FaceData]) -> Result<Vec<Face>, Failure> {
    styles.iter().map(Face::load).collect()
}

/// An empty layout of `sheet` in `faces`, its own.
fn layout_for(sheet: &Sheet, faces: Vec<Face>, title: String) -> Layout {
    let (width, height) = sheet.paper.size();
    let own = faces.len();
    let labels: Vec<LabelFace> = sheet.labels.iter().map(|data| LabelFace { data: data.clone(), tried: false, face: None }).collect();
    let (pages, members, left_out) = (Vec::new(), Vec::new(), Vec::new());
    let mut out = Layout { faces, own, labels, label: 0, members, width, height, pages, title, footer: Footer::Pages, left_out };
    let first = (0..out.labels.len()).find_map(|at| out.load_label(at));
    out.label = first.unwrap_or(0);
    out
}

/// The family and style as a sheet's title, on one line: the style left out when it is the regular one.
fn title(family: &str, style: &str) -> String {
    let regular = style.trim().is_empty() || style.eq_ignore_ascii_case("regular");
    samples::one_line(&if regular { family.to_owned() } else { format!("{family} {style}") })
}

/// `chars` as one text, a zero-width non-joiner after each right-to-left character, so a list of
/// Arabic letters shows each letter's own form rather than joining into a word.
fn apart(chars: impl Iterator<Item = char>) -> String {
    let mut text = String::new();
    for c in chars {
        text.push(c);
        if reads_rtl(c.encode_utf8(&mut [0; 4])) {
            text.push('\u{200c}');
        }
    }
    text
}

/// Whether `c` stands on its own in a line of characters: no controls, spaces, private-use
/// characters, those that draw nothing, such as joiners and direction overrides, or those that
/// belong to the character before them, such as the marks and vowel signs of any script.
fn shows_alone(c: char) -> bool {
    let after_a_letter = format!("x{c}");
    let extends = segment::emergency_breaks(&after_a_letter, 0..after_a_letter.len()).is_empty();
    !(c.is_control() || c.is_whitespace() || extends || ignorable(c) || (0xE000..=0xF8FF).contains(&u32::from(c)))
}

/// The characters `face` maps, in code point order, with their glyphs.
fn characters(face: &Face) -> Vec<(char, u32)> {
    let Some(font) = face.parsed() else { return Vec::new() };
    let mut mapped: Vec<(char, u32)> = font.charmap().mappings().filter_map(|(code, gid)| Some((char::from_u32(code)?, gid.to_u32()))).collect();
    mapped.sort_unstable();
    mapped.dedup_by_key(|(c, _)| *c);
    mapped
}

/// `parts` on one line of facts; empty ones are left out.
fn facts_line(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(FACT_JOIN)
}

/// `style` and the axes drawn away from it, each by its tag and value: "Bold", "wght 650".
fn style_facts(face: &Face, style: &str) -> Vec<String> {
    let moved = face.moved.iter().map(|(tag, value)| format!("{} {}", String::from_utf8_lossy(tag).trim_end(), axis_text(*value)));
    std::iter::once(style.to_owned()).chain(moved).collect()
}

/// Writes `sheet` as PDF. A font that opens but can't be embedded counts as one that can't be read:
/// it is left out of a comparison, and a sheet of its own fails with its style's name. One of the
/// interface's is passed over for the next.
pub fn write(sheet: &Sheet) -> Result<Written, Failure> {
    let mut sheet = Cow::Borrowed(sheet);
    // Each turn after the first has fewer fonts.
    loop {
        let layout = write::guard(|| lay_out(&sheet))?;
        let error = match layout.pdf(None) {
            Ok(pdf) => return Ok(Written { pdf, pages: layout.pages.len(), left_out: layout.left_out }),
            Err(error) => error,
        };
        let unfit = layout.unfit();
        if unfit.is_empty() {
            return Err(error);
        }
        leave_out(sheet.to_mut(), &layout, &unfit)?;
    }
}

/// Lays out the pages of `sheet`, each with its footer.
fn lay_out(sheet: &Sheet) -> Result<Layout, Failure> {
    let mut layout = match &sheet.content {
        Content::Specimen { faces, shown, every_style, sample, paragraph } => {
            specimen(sheet, faces, (*shown).min(faces.len().saturating_sub(1)), *every_style, sample, paragraph)?
        }
        Content::Glyphs(face, look) => glyph_sheet(sheet, face, look)?,
        Content::Page(face, look) => page_layout(sheet, face, look)?,
        Content::Compare(members, look) => compare_layout(sheet, members, look)?,
    };
    if layout.pages.is_empty() {
        layout.new_page();
    }
    let count = layout.pages.len();
    for at in 0..count {
        let footer = layout.footer(at, count, &sheet.words, &sheet.format);
        layout.pages[at].extend(footer);
    }
    Ok(layout)
}

/// Takes the fonts `unfit` of `layout`, which `sheet` was laid out as, out of the sheet. Fails with
/// their styles' names when they are what the sheet shows.
fn leave_out(sheet: &mut Sheet, layout: &Layout, unfit: &[usize]) -> Result<(), Failure> {
    let (own, labels): (Vec<usize>, Vec<usize>) = unfit.iter().copied().partition(|face| *face < layout.own);
    if !own.is_empty() {
        let failed = |styles: Vec<&str>| Err(Failure::Font(styles.join(NAME_JOIN)));
        match &mut sheet.content {
            Content::Compare(members, _) => {
                for at in own.iter().filter_map(|face| layout.members.get(*face)) {
                    if let Some(member) = members.get_mut(*at) {
                        member.face = None;
                    }
                }
            }
            Content::Specimen { faces, .. } => {
                let faces = &*faces;
                return failed(own.iter().filter_map(|at| faces.get(*at)).map(|face| face.style.as_str()).collect());
            }
            Content::Glyphs(face, _) | Content::Page(face, _) => return failed(vec![face.style.as_str()]),
        }
    }
    let mut used = layout.labels.iter().map(|label| label.face);
    sheet.labels.retain(|_| !used.next().flatten().is_some_and(|face| labels.contains(&face)));
    Ok(())
}

fn specimen(sheet: &Sheet, styles: &[FaceData], shown: usize, every_style: bool, sample: &str, paragraph: &str) -> Result<Layout, Failure> {
    let Some(style) = styles.get(shown) else { return Err(Failure::Font(String::new())) };
    let name = title(&sheet.family, &style.style);
    let sections = every_style && styles.len() > 1;
    let mut out = layout_for(sheet, load(styles)?, if sections { samples::one_line(&sheet.family) } else { name.clone() });
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    out.new_page();

    // The title and the facts.
    let mut y = MARGIN + out.faces[label].above(22.0);
    out.label_line(22.0, y, &name, INK, shown);
    y += out.faces[label].line(9.0) + 4.0;
    let facts = facts_line(style_facts(&out.faces[shown], &style.style).into_iter().chain(credits(&out.faces[shown], words)));
    out.label_line(9.0, y, &facts, MUTED, shown);
    y += 10.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: RULE, width: RULE_WIDTH });
    y += 18.0;

    // What goes under the waterfall, measured first: the characters, then the paragraph in at most
    // half of what they leave, so that whatever the sample's length the waterfall has the rest.
    let room = out.room();
    let heading = out.faces[label].line(10.0) + 4.0;
    let (running_step, characters_step) = (out.faces[shown].line(10.0), out.faces[shown].line(14.0));
    let mapped = characters(&out.faces[shown]);
    let shown_chars = apart(mapped.iter().map(|(c, _)| *c).filter(|c| shows_alone(*c)).take(400));
    let mut below = 2.0 * (heading + 14.0) + out.faces[label].line(9.0);
    let left = out.bottom() - y - below;
    let char_lines = out.lines(&out.passage(shown, 14.0, &shown_chars), room, CHARACTER_LINES.min(fitting(left, characters_step)));
    below += char_lines.len() as f32 * characters_step;
    let left = out.bottom() - y - below;
    let paragraph_lines = out.lines(&out.passage(shown, 10.0, paragraph), room, fitting(left / 2.0, running_step));
    below += paragraph_lines.len() as f32 * running_step;

    // The waterfall: each size on a line, as many sizes as fit.
    let mut used = 0.0;
    for size in WATERFALL {
        let step = out.faces[shown].line(size);
        if y + used + step + below > out.bottom() {
            break;
        }
        let baseline = y + used + out.faces[shown].above(size);
        let points = words.print_points.fill(&[("size", &format.integer(size as i64))]);
        let passage = out.passage(shown, size, sample);
        out.size_line(baseline, &points, &passage, false, passage.rtl, (MARGIN, room));
        used += step;
    }
    y += used + 14.0;

    // The paragraph.
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y: y - 8.0, color: RULE, width: RULE_WIDTH });
    y += out.faces[label].above(10.0);
    out.label_line(10.0, y, words.print_paragraph.as_str(), MUTED, shown);
    y += heading - out.faces[label].above(10.0) + out.faces[shown].above(10.0);
    for line in &paragraph_lines {
        out.sample(line, y, (MARGIN, room), INK);
        y += running_step;
    }
    y += 14.0;

    // The characters: how many, and the first of them.
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y: y - 8.0, color: RULE, width: RULE_WIDTH });
    y += out.faces[label].above(10.0);
    out.label_line(10.0, y, words.print_characters.as_str(), MUTED, shown);
    y += heading - out.faces[label].above(10.0) + out.faces[label].above(9.0);
    let count = mapped.len() as u64;
    out.label_line(9.0, y, &words.glyphs_count.text(count, &format.integer(count)), MUTED, shown);
    y += out.faces[label].line(9.0) - out.faces[label].above(9.0) + out.faces[shown].above(14.0);
    for line in &char_lines {
        out.sample(line, y, (MARGIN, room), INK);
        y += characters_step;
    }

    // Every style: a section for each, as many pages as they take.
    if sections {
        out.new_page();
        let mut y = MARGIN;
        for (at, face) in styles.iter().enumerate() {
            let lines = out.lines(&out.passage(at, 9.0, paragraph), room, SECTION_LINES);
            let height = out.faces[label].line(11.0) + out.faces[at].line(20.0) + lines.len() as f32 * out.faces[at].line(9.0) + 16.0;
            if y + height > out.bottom() && y > MARGIN {
                out.new_page();
                y = MARGIN;
            }
            y += out.faces[label].above(11.0);
            let named = facts_line(style_facts(&out.faces[at], &face.style));
            out.label_line(11.0, y, &named, MUTED, at);
            y += out.faces[label].line(11.0) - out.faces[label].above(11.0) + out.faces[at].above(20.0);
            let line = out.passage(at, 20.0, sample);
            let line = out.line(&line, out.cut(&line, room));
            out.sample(&line, y, (MARGIN, room), INK);
            y += out.faces[at].line(20.0) - out.faces[at].above(20.0) + out.faces[at].above(9.0);
            for line in &lines {
                out.sample(line, y, (MARGIN, room), INK);
                y += out.faces[at].line(9.0);
            }
            y += 8.0;
            out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: RULE, width: RULE_WIDTH });
            y += 12.0;
        }
    }
    Ok(out)
}

fn glyph_sheet(sheet: &Sheet, style: &FaceData, look: &GlyphLook) -> Result<Layout, Failure> {
    let name = title(&sheet.family, &style.style);
    let footer = sheet.words.print_glyphs_footer.fill(&[("name", &name)]);
    let mut out = layout_for(sheet, vec![Face::load(style)?], footer);
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    let accent = look.accent;
    let outline = on_paper(accent, 0.3);
    out.footer = Footer::Ruled(outline);
    // Spaces and controls draw nothing, so they get no cell.
    let mapped: Vec<(char, u32)> = characters(&out.faces[0]).into_iter().filter(|(c, _)| !c.is_control() && !c.is_whitespace()).collect();
    let size = if look.size.is_finite() { look.size.clamp(*GLYPH_SIZES.start() as f32, *GLYPH_SIZES.end() as f32) } else { DEFAULT_GLYPH_SIZE };

    // The grid: as many columns as cells of the narrowest width fit, stretched to the room.
    let columns = ((out.room() / (size * CELL_WIDTH_PER_SIZE).max(CELL_MIN_WIDTH)).floor() as usize).max(1);
    let cell_width = out.room() / columns as f32;
    // Each cell: a glyph's box with the code point under it.
    let glyph_box = Area { width: cell_width - 2.0 * GLYPH_GAP, height: size * GLYPH_BOX };
    let code_above = out.faces[label].above(CODE_SIZE);
    let cell_height = GLYPH_GAP + glyph_box.height + GLYPH_GAP + out.faces[label].line(CODE_SIZE) + 1.0;
    let face = &out.faces[0];
    let (upem, ascent, descent) = (face.upem, face.ascent, face.descent);
    // The baseline the glyphs share in their boxes, as far down the box as the face's ascent
    // reaches down its height.
    let span = ascent - descent;
    let shared = if span > 0.0 { (ascent / span).clamp(0.5, 0.9) } else { 0.8 } * glyph_box.height;
    let (advances, inks) = match face.parsed() {
        Some(font) => {
            let location = LocationRef::from(&face.location);
            let metrics = font.glyph_metrics(Size::unscaled(), location);
            let outlines = font.outline_glyphs();
            mapped
                .iter()
                .map(|(_, gid)| {
                    let gid = skrifa::GlyphId::new(*gid);
                    let advance = metrics.advance_width(gid).unwrap_or(0.0);
                    (advance, ink(&outlines, gid, location).unwrap_or([0.0, descent, advance, ascent]))
                })
                .unzip()
        }
        None => (vec![0.0; mapped.len()], vec![[0.0, descent, 0.0, ascent]; mapped.len()]),
    };
    let sections = sections(mapped.iter().map(|(c, _)| *c), words.print_other_block.as_str());

    // The heading: the sheet's kind and the date, the name in the font itself when it can draw
    // it, the facts, and a strong rule.
    out.new_page();
    let mut y = MARGIN + out.faces[label].above(HEADING_SIZE);
    out.label_line(HEADING_SIZE, y, &words.print_glyph_overview.as_str().to_uppercase(), accent, 0);
    if let Some(date) = &look.date {
        out.label_end(HEADING_SIZE, y, date, MUTED);
    }
    y = out.title_line(y, &name);
    y += out.faces[label].line(9.0) + 8.0;
    let count = mapped.len() as u64;
    let facts = facts_line(style_facts(&out.faces[0], &style.style).into_iter().chain([
        look.format.clone(),
        words.glyphs_count.text(count, &format.integer(count)).to_string(),
        words.print_points.fill(&[("size", &size_text(format, size))]),
    ]));
    out.label_line(9.0, y, &facts, MUTED, 0);
    y += 12.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: INK, width: TITLE_RULE_WIDTH });
    y += 18.0;

    // Each block: its name and count over a rule, then its cells, a row at a time.
    let heading = out.heading_height();
    for (block, ats) in &sections {
        // A block's name stays with its first row.
        if y + heading + cell_height > out.bottom() {
            out.new_page();
            y = MARGIN;
        }
        y = out.section(y, &format!("{block}{FACT_JOIN}{}", format.integer(ats.len() as u64)), accent, outline);
        for row in ats.chunks(columns) {
            if y + cell_height > out.bottom() {
                out.new_page();
                y = MARGIN;
            }
            for column in 0..columns {
                let left = MARGIN + column as f32 * cell_width;
                out.put(Item::Frame { x: left, y, w: cell_width, h: cell_height, color: outline });
                let Some(&at) = row.get(column) else { continue };
                let (c, glyph) = mapped[at];
                let advance = advances[at] / upem;
                let ink = inks[at].map(|unit| unit / upem);
                let placed = glyph_box.fit(ink, size, shared);
                let (x, baseline) = (left + GLYPH_GAP + placed.x, y + GLYPH_GAP + placed.baseline);
                out.put(Item::Glyph { face: 0, size: placed.size, x, y: baseline, glyph, advance, text: c.to_string() });
                let code = format!("{:04X}", u32::from(c));
                let code = out.whole(&out.passage(label, CODE_SIZE, &code));
                let code_y = y + GLYPH_GAP + glyph_box.height + GLYPH_GAP + code_above;
                out.draw(&code, left + (cell_width - code.width) / 2.0, code_y, MUTED);
            }
            y += cell_height;
        }
        y += 12.0;
    }
    Ok(out)
}

/// `size`, in points, as the sheets write it: a whole number, or with one decimal.
fn size_text(format: &Format, size: f32) -> String {
    if size.fract() == 0.0 { format.integer(size as i64) } else { format.number(f64::from(size), 1) }
}

/// The largest size the one-page sheet sets beside its running text; larger ones take the width.
const SMALL_SIZE: f32 = 24.0;
/// The room between the small sizes and the running text.
const COLUMN_GAP: f32 = 18.0;
/// The room after each section of the one-page sheet.
const SECTION_GAP: f32 = 14.0;
/// The most lines the one-page sheet's sample text takes.
const SAMPLE_LINES: usize = 3;
/// The characters the one-page sheet shows, a line each: those the font maps.
const CHARACTER_ROWS: [&str; 3] = [
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "abcdefghijklmnopqrstuvwxyz",
    "0123456789 .,:;!?\u{a1}\u{bf}'\"\u{2018}\u{2019}\u{201c}\u{201d}\u{ab}\u{bb}-\u{2013}\u{2014}()[]{}/&@#%*+=<>$\u{20ac}\u{a3}",
];
/// The one-page sheet's characters of the right-to-left scripts, for a sheet whose sample reads
/// right to left: the Arabic letters with the Persian and Urdu ones, a space apart so they show
/// their own forms rather than join; the Arabic-Indic digits; the Hebrew letters.
const RTL_CHARACTER_ROWS: [&str; 3] = [
    "\u{627} \u{628} \u{67e} \u{62a} \u{62b} \u{62c} \u{686} \u{62d} \u{62e} \u{62f} \u{630} \u{631} \u{632} \u{698} \u{633} \u{634} \u{635} \u{636} \u{637} \u{638} \u{639} \u{63a} \u{641} \u{642} \u{643} \u{6a9} \u{6af} \u{644} \u{645} \u{646} \u{647} \u{648} \u{64a} \u{6cc}",
    "\u{660}\u{661}\u{662}\u{663}\u{664}\u{665}\u{666}\u{667}\u{668}\u{669}",
    "\u{5d0}\u{5d1}\u{5d2}\u{5d3}\u{5d4}\u{5d5}\u{5d6}\u{5d7}\u{5d8}\u{5d9}\u{5da}\u{5db}\u{5dc}\u{5dd}\u{5de}\u{5df}\u{5e0}\u{5e1}\u{5e2}\u{5e3}\u{5e4}\u{5e5}\u{5e6}\u{5e7}\u{5e8}\u{5e9}\u{5ea}",
];
/// The running text: the printers' placeholder, which reads as text without being read.
const LOREM: [&str; 5] = [
    "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.",
    "Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur. Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum.",
    "Sed ut perspiciatis unde omnis iste natus error sit voluptatem accusantium doloremque laudantium, totam rem aperiam, eaque ipsa quae ab illo inventore veritatis et quasi architecto beatae vitae dicta sunt explicabo.",
    "Nemo enim ipsam voluptatem quia voluptas sit aspernatur aut odit aut fugit, sed quia consequuntur magni dolores eos qui ratione voluptatem sequi nesciunt. Neque porro quisquam est, qui dolorem ipsum quia dolor sit amet.",
    "Ut enim ad minima veniam, quis nostrum exercitationem ullam corporis suscipit laboriosam, nisi ut aliquid ex ea commodi consequatur. Quis autem vel eum iure reprehenderit qui in ea voluptate velit esse quam nihil molestiae consequatur.",
];

/// The facts of a font's `name` table, each on one line: its designer, foundry and version, as the
/// sheets write them.
fn credits(face: &Face, words: &LibraryWords) -> Vec<String> {
    let Some(font) = face.parsed() else { return Vec::new() };
    let text = |id: StringId| {
        font.localized_strings(id).english_or_first().map(|s| samples::one_line(&s.to_string()).trim().to_owned()).filter(|s| !s.is_empty())
    };
    let mut parts = Vec::new();
    if let Some(name) = text(StringId::DESIGNER) {
        parts.push(words.print_designer.fill(&[("name", &name)]));
    }
    if let Some(name) = text(StringId::MANUFACTURER) {
        parts.push(words.print_foundry.fill(&[("name", &name)]));
    }
    if let Some(version) = text(StringId::VERSION_STRING) {
        // What follows a semicolon is the build's own notes.
        let version = version.split(';').next().unwrap_or_default();
        let version = version.strip_prefix("Version ").unwrap_or(version).trim().to_owned();
        if !version.is_empty() {
            parts.push(words.print_version.fill(&[("version", &version)]));
        }
    }
    parts
}

impl Layout {
    /// A section's heading at `y`: its name in the accent, then a rule to the right margin. Returns
    /// where the section's content starts.
    fn section(&mut self, y: f32, name: &str, accent: Rgb, outline: Rgb) -> f32 {
        let baseline = y + self.faces[self.label].above(HEADING_SIZE);
        let after = self.label_line(HEADING_SIZE, baseline, &name.to_uppercase(), accent, 0) + 8.0;
        if after < self.right() {
            self.put(Item::Rule { x0: after, x1: self.right(), y: baseline - HEADING_SIZE * 0.3, color: outline, width: RULE_WIDTH });
        }
        y + self.heading_height()
    }

    fn heading_height(&self) -> f32 {
        self.faces[self.label].line(HEADING_SIZE) + 4.0
    }

    /// The title `name` of a sheet of one style under the heading's line at `y`: in the font itself
    /// when it can draw it, else as a label. Returns its baseline.
    fn title_line(&mut self, y: f32, name: &str) -> f32 {
        let itself = draws_all(&self.faces[0], name);
        let y = y + self.faces[if itself { 0 } else { self.label }].above(TITLE_SIZE) + 4.0;
        if itself {
            let line = self.elided(&self.passage(0, TITLE_SIZE, name), self.room());
            self.sample(&line, y, (MARGIN, self.room()), INK);
        } else {
            self.label_line(TITLE_SIZE, y, name, INK, 0);
        }
        y
    }
}

/// Lays out the one-page sheet of `style`. Whatever `look` asks for, it fits one page: the sample
/// text and the characters are measured first and cut to the page, the waterfall then takes its
/// sizes, smallest first, while they fit, and the running text fills the column beside the small
/// sizes, or the rest of the page when there are none or they leave it no line.
fn page_layout(sheet: &Sheet, style: &FaceData, look: &PageLook) -> Result<Layout, Failure> {
    let name = title(&sheet.family, &style.style);
    let mut out = layout_for(sheet, vec![Face::load(style)?], name.clone());
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    let options = &look.options;
    let accent = look.accent;
    let outline = on_paper(accent, 0.3);
    out.footer = Footer::Named(outline);
    let room = out.room();

    // The heading, as the glyph sheet's: the kind and the date, the name in the font itself when
    // it can draw it, the facts, and a strong rule.
    out.new_page();
    let mut y = MARGIN + out.faces[label].above(HEADING_SIZE);
    out.label_line(HEADING_SIZE, y, &words.print_sheet_heading.as_str().to_uppercase(), accent, 0);
    if let Some(date) = &look.date {
        out.label_end(HEADING_SIZE, y, date, MUTED);
    }
    y = out.title_line(y, &name);
    y += out.faces[label].line(9.0) + 8.0;
    let styles = look.styles.max(1) as u64;
    let mut facts = style_facts(&out.faces[0], &style.style);
    facts.extend([words.styles.text(styles, &format.integer(styles)).to_string(), look.format.clone()]);
    facts.extend(credits(&out.faces[0], words));
    out.label_line(9.0, y, &facts_line(facts), MUTED, 0);
    y += 12.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: INK, width: TITLE_RULE_WIDTH });
    y += 18.0;
    let bottom = out.bottom();
    let heading = out.heading_height();

    // The sample text and the characters, cut to the page.
    let size = SheetPrefs::points(options.sample_size, 18.0);
    let sample = out.passage(0, size, &look.sample);
    let mut sample_lines = if options.sample { out.lines(&sample, room, SAMPLE_LINES) } else { Vec::new() };
    let mut char_lines = Vec::new();
    if options.characters
        && let Some(font) = out.faces[0].parsed()
    {
        let charmap = font.charmap();
        let latin = CHARACTER_ROWS.iter().map(|row| (false, row));
        let own = RTL_CHARACTER_ROWS.iter().filter(|_| sample.rtl).map(|row| (true, row));
        for (rtl, row) in latin.chain(own) {
            let mapped: String = row.chars().filter(|c| *c == ' ' || charmap.map(*c).is_some()).collect();
            char_lines.extend(out.lines(&out.directed(0, size, mapped.trim(), rtl), room, usize::MAX));
        }
    }
    let step = out.faces[0].line(size);
    let samples_height = |lines: usize| if lines == 0 { 0.0 } else { heading + lines as f32 * step + SECTION_GAP };
    while y + samples_height(sample_lines.len() + char_lines.len()) > bottom {
        if char_lines.pop().is_none() && sample_lines.pop().is_none() {
            break;
        }
    }
    let samples = samples_height(sample_lines.len() + char_lines.len());

    // The waterfall: its sizes, smallest first, while they fit above the samples. With running
    // text, the small sizes take the column a line starts in, the left one or for a sample that
    // reads right to left the right one, and the text the other.
    let running_size = SheetPrefs::points(options.running_size, 9.0);
    let column = (room - COLUMN_GAP) / 2.0;
    let sizes = if options.waterfall { options.sizes() } else { Vec::new() };
    let mut kept = Vec::new();
    let mut used = heading;
    for size in sizes {
        let step = out.faces[0].line(size);
        if y + used + step + SECTION_GAP + samples > bottom {
            break;
        }
        kept.push(size);
        used += step;
    }
    let paragraphs = if options.running { running_text(&out.faces[0], look) } else { Vec::new() };
    // The running text stands beside the small sizes where they are tall enough for a line of it.
    let small: f32 = kept.iter().filter(|size| **size <= SMALL_SIZE).map(|size| out.faces[0].line(*size)).sum();
    let beside = !paragraphs.is_empty() && fitting(small, out.faces[0].line(running_size)) > 0;
    if !kept.is_empty() {
        y = out.section(y, words.print_waterfall.as_str(), accent, outline);
        let top = y;
        let by_name = !options.waterfall_sample && draws_all(&out.faces[0], &name);
        // A font that can't draw its own name shows the sample instead.
        let reads = if options.waterfall_sample { look.sample.as_str() } else { readable_sample(&out.faces[0], look) };
        // The name of a font for a script that reads right to left stands where its sample would,
        // but reads its own way: a Latin name keeps its full stop at its end.
        let (reads, from_right) = (if by_name { name.as_str() } else { reads }, reads_rtl(reads));
        let columns = (MARGIN, MARGIN + column + COLUMN_GAP);
        let (small_x, running_x) = if from_right { (columns.1, columns.0) } else { columns };
        for size in &kept {
            let span = if beside && *size <= SMALL_SIZE { (small_x, column) } else { (MARGIN, room) };
            let baseline = y + out.faces[0].above(*size);
            out.size_line(baseline, &size_text(format, *size), &out.passage(0, *size, reads), true, from_right, span);
            y += out.faces[0].line(*size);
            if beside && *size <= SMALL_SIZE && kept.iter().all(|next| next <= size || *next > SMALL_SIZE) {
                // The running text beside the small sizes, as much of it as their height holds.
                out.put(Item::Column { x: columns.1 - COLUMN_GAP / 2.0, y0: top, y1: y, color: RULE });
                running(&mut out, &paragraphs, running_size, (running_x, column), (top, y));
            }
        }
        y += SECTION_GAP;
    }

    // The sample text and the characters.
    if !sample_lines.is_empty() || !char_lines.is_empty() {
        y = out.section(y, words.print_sample_text.as_str(), accent, outline);
        for line in sample_lines.iter().chain(&char_lines) {
            out.sample(line, y + out.faces[0].above(size), (MARGIN, room), INK);
            y += step;
        }
        y += SECTION_GAP;
    }

    // Without small sizes to stand beside, the running text takes the rest of the page.
    if !paragraphs.is_empty() && !beside && y + heading + out.faces[0].line(running_size) <= bottom {
        let top = out.section(y, words.print_running_text.as_str(), accent, outline);
        running(&mut out, &paragraphs, running_size, (MARGIN, room), (top, bottom));
    }
    Ok(out)
}

/// The size every member of a printed comparison is set in, in points: the same on paper for each,
/// so the faces compare at a reading size.
pub const COMPARE_SIZE: f32 = 12.0;
/// The columns and rows of a printed comparison's grid: room for the comparison's most members.
const COMPARE_COLUMNS: usize = 2;
const COMPARE_ROWS: usize = 3;
/// The most members a printed comparison holds: its grid's tiles.
const MOST_COMPARED: usize = COMPARE_COLUMNS * COMPARE_ROWS;
/// The room inside a comparison tile's outline.
const TILE_PAD: f32 = 10.0;
/// The most times a tile doubles its text to fill itself: thousands of repeats, past what a tile
/// holds of any text wide enough to see.
const MOST_DOUBLINGS: usize = 12;

/// Lays out the comparison: the heading as the one-page sheet's, then a grid of two columns and
/// three rows filling the rest of the page. The members take its tiles in order, left to right and
/// top to bottom, and the tiles past the last member stay empty. Each tile names its member and
/// reads its text at [`COMPARE_SIZE`], repeated until the tile is full. A member whose font can't
/// be read is left out and named in [`Layout::left_out`]; with none left the sheet fails. The names
/// the interface's faces can't draw are set in the members' own.
fn compare_layout(sheet: &Sheet, members: &[Compared], look: &GlyphLook) -> Result<Layout, Failure> {
    let (mut drawn, mut places, mut faces, mut left_out) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (at, member) in members.iter().take(MOST_COMPARED).enumerate() {
        match member.face.as_ref().and_then(|face| Face::load(face).ok()) {
            Some(face) => {
                drawn.push((samples::one_line(&member.family), member));
                places.push(at);
                faces.push(face);
            }
            None => left_out.push(member.family.clone()),
        }
    }
    if drawn.is_empty() {
        return Err(Failure::Font(left_out.join(NAME_JOIN)));
    }
    let names: Vec<String> = drawn.iter().map(|(name, _)| name.clone()).collect();
    let mut out = layout_for(sheet, faces, sheet.words.print_compare_name.fill(&[("families", &names.join(NAME_JOIN))]));
    out.members = places;
    out.left_out = left_out;
    let (words, format, label) = (&sheet.words, &sheet.format, out.label);
    let accent = look.accent;
    let outline = on_paper(accent, 0.3);
    out.footer = Footer::Named(outline);

    out.new_page();
    let mut y = MARGIN + out.faces[label].above(HEADING_SIZE);
    out.label_line(HEADING_SIZE, y, &words.print_compare_heading.as_str().to_uppercase(), accent, 0);
    if let Some(date) = &look.date {
        out.label_end(HEADING_SIZE, y, date, MUTED);
    }
    y += out.faces[label].above(TITLE_SIZE) + 4.0;
    // The members are named on the line under the title, which a long list of names would overrun.
    out.label_line(TITLE_SIZE, y, words.comparison.as_str(), INK, 0);
    y += out.faces[label].line(9.0) + 8.0;
    let points = words.print_points.fill(&[("size", &size_text(format, COMPARE_SIZE))]);
    // The size comes first, as a long list of names is cut at the line's end.
    out.label_line(9.0, y, &facts_line([points].into_iter().chain(names)), MUTED, 0);
    y += 12.0;
    out.put(Item::Rule { x0: MARGIN, x1: out.right(), y, color: INK, width: TITLE_RULE_WIDTH });
    y += 18.0;

    let (columns, rows) = (COMPARE_COLUMNS as f32, COMPARE_ROWS as f32);
    let width = (out.room() - (columns - 1.0) * COLUMN_GAP) / columns;
    let height = ((out.bottom() - y) - (rows - 1.0) * COLUMN_GAP) / rows;
    for (at, (name, member)) in drawn.into_iter().enumerate() {
        let left = MARGIN + (at % COMPARE_COLUMNS) as f32 * (width + COLUMN_GAP);
        let top = y + (at / COMPARE_COLUMNS) as f32 * (height + COLUMN_GAP);
        out.put(Item::Frame { x: left, y: top, w: width, h: height, color: outline });
        let (x, room, bottom) = (left + TILE_PAD, width - 2.0 * TILE_PAD, top + height - TILE_PAD);

        // The member's name, and its style and credits under it.
        let mut baseline = top + TILE_PAD + out.faces[label].above(9.0);
        out.label_in(9.0, baseline, (x, room), &name, INK, at);
        baseline += out.faces[label].line(7.0) + 2.0;
        let style = member.face.as_ref().map_or("", |face| face.style.as_str());
        let about = facts_line(style_facts(&out.faces[at], style).into_iter().chain(credits(&out.faces[at], words)));
        out.label_in(7.0, baseline, (x, room), &about, MUTED, at);
        baseline += 6.0;
        out.put(Item::Rule { x0: x, x1: x + room, y: baseline, color: outline, width: RULE_WIDTH });

        // The text, as many whole lines as the tile holds.
        let step = out.faces[at].line(COMPARE_SIZE);
        let start = baseline + 6.0;
        let fits = fitting(bottom - start, step);
        let text = member.text.trim();
        if fits == 0 || text.is_empty() {
            continue;
        }
        // Twice as long each time, until it is longer than the tile; a text without a width never is.
        let mut doublings = if out.whole(&out.passage(at, COMPARE_SIZE, text)).width > 0.0 { MOST_DOUBLINGS } else { 0 };
        let mut filled = text.to_owned();
        let lines = loop {
            let lines = out.lines(&out.passage(at, COMPARE_SIZE, &filled), room, fits + 1);
            if lines.len() > fits || doublings == 0 {
                break lines;
            }
            doublings -= 1;
            filled = format!("{filled} {filled}");
        };
        for (row, line) in lines.iter().take(fits).enumerate() {
            let baseline = start + row as f32 * step + out.faces[at].above(COMPARE_SIZE);
            out.sample(line, baseline, (x, room), INK);
        }
    }
    Ok(out)
}

/// The paragraphs of a one-page sheet's running text in `face`: the placeholder where the sample
/// reads left to right and the face draws the placeholder's letters. Otherwise the sample repeated,
/// as a font for another script is read in its own; the family's own sample where the face draws
/// that one and not the sample. Empty without a sample.
fn running_text(face: &Face, look: &PageLook) -> Vec<String> {
    let count = usize::from(look.options.paragraph_count());
    if !reads_rtl(&look.sample) && LOREM.iter().all(|paragraph| draws_letters(face, paragraph)) {
        return LOREM.iter().take(count).map(|paragraph| (*paragraph).to_owned()).collect();
    }
    let text = readable_sample(face, look).trim();
    if text.is_empty() { Vec::new() } else { vec![[text; 4].join(" "); count] }
}

/// What a sheet reads in `face` where the user asked for no sample: the sample, or the family's own
/// where the face draws that one and not the sample.
fn readable_sample<'a>(face: &Face, look: &'a PageLook) -> &'a str {
    if draws_letters(face, &look.own) && !draws_letters(face, &look.sample) { &look.own } else { &look.sample }
}

/// Draws the running text `paragraphs` at `size`, `width` wide from `x`, from `top` down to
/// `bottom`: as many of their lines as fit, a half line between paragraphs. A paragraph that reads
/// right to left is set from the right.
fn running(out: &mut Layout, paragraphs: &[String], size: f32, (x, width): (f32, f32), (top, bottom): (f32, f32)) {
    let step = out.faces[0].line(size);
    let mut y = top;
    for paragraph in paragraphs {
        for line in out.lines(&out.passage(0, size, paragraph), width, fitting(bottom - y, step)) {
            out.sample(&line, y + out.faces[0].above(size), (x, width), INK);
            y += step;
        }
        y += step / 2.0;
    }
}

/// The characters `chars`, in code point order, as sections: each Unicode block's run of them
/// under its name, then those in no block under `other`. Each section holds the characters'
/// places in `chars`. Block names are Unicode's own and stay in English, as code point names do.
fn sections(chars: impl Iterator<Item = char>, other: &str) -> Vec<(String, Vec<usize>)> {
    let mut sections: Vec<(String, Vec<usize>)> = Vec::new();
    let mut outside = Vec::new();
    for (at, c) in chars.enumerate() {
        let Some(block) = unicode_blocks::find_unicode_block(c) else {
            outside.push(at);
            continue;
        };
        match sections.last_mut() {
            Some((name, ats)) if name == block.name() => ats.push(at),
            _ => sections.push((block.name().to_owned(), vec![at])),
        }
    }
    if !outside.is_empty() {
        sections.push((other.to_owned(), outside));
    }
    sections
}

/// The control box of glyph `gid`'s outline at `location` in font units, `[x_min, y_min, x_max,
/// y_max]` with y up: it holds the ink. None for a glyph without an outline, such as a bitmap or an
/// empty glyph.
fn ink(outlines: &OutlineGlyphCollection<'_>, gid: skrifa::GlyphId, location: LocationRef<'_>) -> Option<[f32; 4]> {
    let mut pen = ControlBoundsPen::new();
    outlines.get(gid)?.draw(DrawSettings::unhinted(Size::unscaled(), location), &mut pen).ok()?;
    let bounds = pen.bounding_box()?;
    Some([bounds.x_min, bounds.y_min, bounds.x_max, bounds.y_max])
}

/// A glyph's box in a cell, in points.
#[derive(Clone, Copy, Debug)]
struct Area {
    width: f32,
    height: f32,
}

/// Where a glyph is drawn in its box: its size, and its origin and baseline from the box's left
/// and top.
#[derive(Clone, Copy, Debug)]
struct Placed {
    size: f32,
    x: f32,
    baseline: f32,
}

impl Area {
    /// Places a glyph whose ink spans `ink` (`[x_min, y_min, x_max, y_max]` in ems, y up) at
    /// `size`, centred across the box. It sits on the baseline the glyphs share, `shared` below
    /// the box's top, while its ink fits there; otherwise it is centred in the box, drawn smaller
    /// when it is wider or taller than the box.
    fn fit(self, ink: [f32; 4], size: f32, shared: f32) -> Placed {
        let [x_min, y_min, x_max, y_max] = ink;
        let (wide, tall) = (x_max - x_min, y_max - y_min);
        let fits = |scale: f32| wide * scale <= self.width && tall * scale <= self.height;
        let on_shared = fits(size) && y_max * size <= shared && shared - y_min * size <= self.height;
        let size = if fits(size) {
            size
        } else {
            let room = |have: f32, ink: f32| if ink > 0.0 { have / ink } else { f32::INFINITY };
            size.min(room(self.width, wide)).min(room(self.height, tall))
        };
        let baseline = if on_shared { shared } else { self.height / 2.0 + (y_max + y_min) / 2.0 * size };
        Placed { size, x: self.width / 2.0 - (x_min + x_max) / 2.0 * size, baseline }
    }
}

/// Whether `face` draws every character of `text`, as [`maps_all`] judges.
fn draws_all(face: &Face, text: &str) -> bool {
    face.parsed().is_some_and(|font| maps_all(&font, text))
}

/// Whether `font` maps every character of `text` but its spaces and those that draw nothing, such as
/// joiners and the marks that isolate a name in a right-to-left sentence.
fn maps_all(font: &FontRef<'_>, text: &str) -> bool {
    let charmap = font.charmap();
    text.chars().filter(|c| !c.is_whitespace() && !ignorable(*c)).all(|c| charmap.map(c).is_some())
}

/// Whether `face` draws every letter, digit and symbol of `text`, which has some; spaces, common
/// punctuation and format characters don't count.
fn draws_letters(face: &Face, text: &str) -> bool {
    let Some(font) = face.parsed() else { return false };
    let charmap = font.charmap();
    let letters = coverage::text_chars(text);
    !letters.is_empty() && letters.into_iter().all(|c| charmap.map(c).is_some())
}

#[cfg(test)]
mod tests {
    use craft::theme::variant::Tone;
    use epaint_default_fonts::{HACK_REGULAR, NOTO_EMOJI_REGULAR, UBUNTU_LIGHT};

    use super::*;
    use crate::library::print::{Done, Outcome, outcome_text};

    /// Every line of a text in both directions, wherever it is broken, shows the order the whole
    /// text gives it: the punctuation, digits and isolates at a line's edges don't turn round. Each
    /// is drawn as runs of one direction, so no part of it comes out reversed.
    #[test]
    fn a_wrapped_line_keeps_the_order_its_paragraph_gives_it() {
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}";
        let texts = [
            format!("{arabic} Hello, world"),
            format!("{arabic} Hello 123 {arabic}"),
            format!("Hello {arabic}\u{60c} world {arabic}\u{60c} Hello"),
            format!("{arabic} 123 456 789 {arabic}"),
            format!("Hello \u{2067}{arabic} world, (Hello) {arabic}\u{2069} world"),
            format!("{arabic} \u{202a}Hello, world, 123 {arabic}\u{202c}, Hello"),
            format!("{arabic} (Hello) [123]. {arabic}!"),
            "Hello, world of letters".to_owned(),
        ];
        let sheet = sheet(Content::Glyphs(face("Regular", HACK_REGULAR), GlyphLook::default()));
        let out = layout_for(&sheet, vec![Face::load(&face("Regular", HACK_REGULAR)).expect("the font opens")], String::new());
        for text in &texts {
            let direction = if reads_rtl(text) { bidi::Direction::Rtl } else { bidi::Direction::Ltr };
            let whole = bidi::Paragraph::new(text, direction);
            let passage = out.passage(0, 10.0, text);
            for letters in [1.5, 4.0, 7.0, 9.0, 13.0, 100.0] {
                let room = letters * out.faces[0].run_width("H", false, 10.0);
                let breaks = out.wrap(&passage, room, usize::MAX);
                for (range, line) in breaks.iter().zip(out.lines(&passage, room, usize::MAX)) {
                    assert_eq!(line.text, text[range.clone()], "the line is that part of the text");
                    let want: Vec<_> = whole
                        .visual_runs(range.clone())
                        .iter()
                        .map(|run| (run.range.start - range.start..run.range.end - range.start, run.is_rtl()))
                        .collect();
                    let drawn: Vec<_> = out
                        .items(&line, 0.0, 0.0, INK)
                        .into_iter()
                        .flat_map(|item| if let Item::Text { runs, .. } = item { runs } else { Vec::new() })
                        .collect();
                    assert_eq!(drawn, want, "{:?} of {text:?}", line.text);
                    assert!(line.width <= room + 0.01, "{:?} fits", line.text);
                }
                let kept: String = breaks.iter().map(|range| &text[range.clone()]).collect();
                let letters = |text: &str| text.split_whitespace().collect::<String>();
                assert_eq!(letters(&kept), letters(text), "no letter is lost");
            }
        }
    }

    /// A line cut short ends in the ellipsis on the side its text reads towards.
    #[test]
    fn a_cut_line_ends_in_an_ellipsis_where_its_text_reads_to() {
        let sheet = sheet(Content::Glyphs(face("Regular", HACK_REGULAR), GlyphLook::default()));
        let out = layout_for(&sheet, vec![Face::load(&face("Regular", HACK_REGULAR)).expect("the font opens")], String::new());
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627} Hello \u{645}\u{631}\u{62d}\u{628}\u{627}";
        for (text, first) in [("Hello, world of letters", false), (arabic, true)] {
            let room = 9.0 * out.faces[0].run_width("H", false, 10.0);
            let line = out.elided(&out.passage(0, 10.0, text), room);
            let at = line.runs.iter().position(|run| &line.text[run.range.clone()] == ELLIPSIS).expect("the line is cut");
            assert_eq!(at, if first { 0 } else { line.runs.len() - 1 }, "{line:?}");
            assert!(line.width <= room + 0.01, "it fits its room with the ellipsis: {line:?}");
        }
    }

    /// Each part of a label is set in the first face that draws it: the interface's in their order,
    /// then the member's own; a part no face draws whole, word by word and then by characters.
    #[test]
    fn a_label_takes_the_first_face_that_draws_each_part() {
        let (own, first, second) = (0, 1, 2);
        let mut sheet = sheet(Content::Glyphs(face("Regular", HACK_REGULAR), GlyphLook::default()));
        // Hack draws box drawing, which the others lack; Noto Emoji the rocket, which the others lack.
        sheet.labels = vec![face("", UBUNTU_LIGHT), face("", NOTO_EMOJI_REGULAR)];
        let (boxes, rocket) = ("\u{2554}\u{2557}", "\u{1f680}");
        let cases: [(String, Vec<(&str, usize)>); 7] = [
            ("Bold".to_owned(), vec![("Bold", first)]),
            (format!("Bold, {rocket}"), vec![("Bold, ", first), (rocket, second)]),
            (format!("{boxes} \u{b7} Bold \u{b7} {rocket}"), vec![(boxes, own), (" \u{b7} Bold \u{b7} ", first), (rocket, second)]),
            (format!("Hello {boxes}"), vec![("Hello \u{2554}\u{2557}", own)]),
            (format!("{rocket} {boxes}"), vec![("\u{1f680} ", second), (boxes, own)]),
            (format!("a{rocket}{boxes}"), vec![("a", first), (rocket, second), (boxes, own)]),
            ("Bold\u{200d} \u{2068}x\u{2069}".to_owned(), vec![("Bold\u{200d} \u{2068}x\u{2069}", first)]),
        ];
        let regular = Face::load(&face("Regular", HACK_REGULAR)).expect("the font opens");
        let mut out = layout_for(&sheet, vec![regular], String::new());
        assert!(!out.labels[0].draws(boxes) && !out.labels[1].draws(boxes) && !out.labels[0].draws(rocket) && !draws_all(&out.faces[0], rocket));
        for (text, want) in cases {
            let chosen = out.choose(&text, own);
            let chosen: Vec<_> = chosen.into_iter().map(|(range, face)| (&text[range], face)).collect();
            assert_eq!(chosen, want, "{text:?}");
        }
    }

    fn at_values(values: &[([u8; 4], f32)]) -> Coords {
        Coords { own: Vec::new(), at: values.to_vec() }
    }

    /// The facts name the axes drawn away from the style's own values, and no other.
    #[test]
    fn the_facts_name_the_axes_moved_from_the_style() {
        let facts = |own: &[([u8; 4], f32)], at: &[([u8; 4], f32)]| {
            let style = FaceData { coords: Coords { own: own.to_vec(), at: at.to_vec() }, ..face("Bold", SLIDER) };
            style_facts(&Face::load(&style).expect("the font opens"), "Bold")
        };
        assert_eq!(facts(&CONDENSED_BLACK, &CONDENSED_BLACK), ["Bold"], "an instance at its own values");
        assert_eq!(facts(&CONDENSED_BLACK, &[(*b"wght", 650.0), (*b"wdth", 75.0)]), ["Bold", "wght 650"], "with one axis moved");
        assert_eq!(facts(&[], &[(*b"wght", 400.0), (*b"wdth", 100.0)]), ["Bold"], "the font's defaults, held for every axis");
        assert_eq!(facts(&[], &[(*b"wght", 650.5)]), ["Bold", "wght 650.5"], "an axis the style doesn't name");
        assert_eq!(facts(&[], &[(*b"XXXX", 5.0), (*b"wght", f32::NAN)]), ["Bold"], "an axis the font lacks, and no number");
    }

    #[test]
    fn an_every_style_section_names_the_axes_moved_from_its_style() {
        let coords = Coords { own: vec![(*b"wght", 700.0)], at: vec![(*b"wght", 650.0)] };
        let faces = [face("Regular", SLIDER), FaceData { coords, ..face("Bold", SLIDER) }];
        let mut sheet = sheet(specimen(faces.to_vec(), true));
        sheet.labels = vec![face("", HACK_REGULAR)];
        let layout = super::specimen(&sheet, &faces, 0, true, "AAAA", "AAAA").expect("laid out");
        let named = layout.pages[1..].iter().flatten().any(|item| matches!(item, Item::Text { text, .. } if text.contains("wght 650")));
        assert!(named, "the section says it isn't the plain Bold");
    }

    #[test]
    fn an_axis_value_reads_as_it_is_set() {
        let said = |value: f32| {
            let coords = Coords { own: Vec::new(), at: vec![(*b"wght", value)] };
            let style = FaceData { coords, ..face("Bold", SLIDER) };
            style_facts(&Face::load(&style).expect("the font opens"), "Bold")
        };
        assert_eq!(said(0.25), ["Bold", "wght 0.25"]);
        assert_eq!(said(1000.0), ["Bold", "wght 1000"]);
    }

    /// The lines of `layout` set in `face`, each with where it starts and ends.
    fn placed(layout: &Layout, face: usize) -> Vec<(String, f32, f32)> {
        let lines = layout.pages.iter().flatten().filter_map(|item| match item {
            Item::Text { face: at, size, x, text, runs, .. } if *at == face => {
                let width: f32 = runs.iter().map(|(range, rtl)| layout.faces[*at].run_width(&text[range.clone()], *rtl, *size)).sum();
                let mut runs = runs.clone();
                runs.sort_by_key(|(range, _)| range.start);
                Some((runs.into_iter().map(|(range, _)| &text[range]).collect(), *x, *x + width))
            }
            _ => None,
        });
        lines.collect()
    }

    /// Every line of a paragraph that reads right to left ends at the right of its room, also one
    /// that starts with a Latin word or holds only Latin; and those of a Latin paragraph start at
    /// the left whatever they start with.
    #[test]
    fn the_lines_a_paragraph_wraps_into_keep_its_direction() {
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}";
        let latin = "Hello, world of letters";
        let near = |a: f32, b: f32| (a - b).abs() < 0.1;
        for (sample, rtl) in
            [(format!("{arabic} {latin} {latin} {arabic} {latin}"), true), (format!("{latin} {arabic} {arabic} {arabic} {latin}"), false)]
        {
            let options = SheetPrefs { sample: true, sample_size: 60.0, waterfall: false, characters: false, ..SheetPrefs::default() };
            let look = PageLook { options, sample: sample.clone(), ..PageLook::default() };
            let mut sheet = sheet(Content::Page(face("Regular", HACK_REGULAR), look.clone()));
            sheet.labels = vec![face("", HACK_REGULAR)];
            let layout = page_layout(&sheet, &face("Regular", HACK_REGULAR), &look).expect("the sheet is laid out");
            let lines: Vec<_> = placed(&layout, 0).into_iter().skip(1).filter(|(text, ..)| sample.contains(text.as_str())).collect();
            assert!(lines.iter().any(|(text, ..)| reads_rtl(text) != rtl), "a line starts the other way: {lines:?}");
            for (text, left, right) in &lines {
                assert!(if rtl { near(*right, layout.right()) } else { near(*left, MARGIN) }, "{text:?} is set from its paragraph's side");
            }

            let member = Compared { family: "Hack".to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: sample };
            let layout = compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out");
            let lines = placed(&layout, 0);
            assert!(lines.iter().any(|(text, ..)| reads_rtl(text) != rtl), "a line starts the other way: {lines:?}");
            let edge = |line: &(String, f32, f32)| if rtl { line.2 } else { line.1 };
            assert!(lines.iter().all(|line| near(edge(line), edge(&lines[0]))), "the tile's lines share the paragraph's side: {lines:?}");
        }
    }

    /// A label in a language that reads right to left stands where every other language's does: at
    /// its line's start, clear of the rule after a heading. Only a size goes with the line it
    /// stands beside, which reads right to left here: it is in its column at the right.
    #[test]
    fn right_to_left_interface_labels_keep_their_place() {
        let hebrew = |word: &str| craft::ui::runtime::env::Label::from(format!("\u{5e7}\u{5d5} {word}"));
        let mut sheet = sheet(specimen(vec![face("Regular", HACK_REGULAR)], false));
        sheet.labels = vec![face("", HACK_REGULAR)];
        sheet.words = LibraryWords {
            print_points: craft::i18n::WordTemplate::new("{size} \u{5e0}\u{5e7}\u{5f3}"),
            print_paragraph: hebrew("1"),
            print_characters: hebrew("2"),
            print_glyph_overview: hebrew("3"),
            print_sheet_heading: hebrew("4"),
            print_waterfall: hebrew("5"),
            print_sample_text: hebrew("6"),
            ..LibraryWords::default()
        };
        let style = face("Regular", HACK_REGULAR);
        let sample = crate::library::samples::RightToLeft::Hebrew.text();
        let look = PageLook { sample: sample.to_owned(), ..PageLook::default() };
        let layouts = [
            super::specimen(&sheet, std::slice::from_ref(&style), 0, false, sample, sample).expect("the specimen is laid out"),
            glyph_sheet(&sheet, &style, &GlyphLook::default()).expect("the glyph sheet is laid out"),
            page_layout(&sheet, &style, &look).expect("the sheet is laid out"),
        ];
        for layout in layouts {
            let labels: Vec<_> = placed(&layout, layout.label).into_iter().filter(|(text, ..)| text.contains('\u{5e7}')).collect();
            assert!(!labels.is_empty(), "the sheet has labels in the language");
            let is_size = |text: &str| text.contains('\u{5f3}') && !text.contains('\u{b7}');
            let (sizes, others): (Vec<_>, Vec<_>) = labels.iter().partition(|(text, ..)| is_size(text));
            assert!(others.iter().all(|(_, left, _)| (left - MARGIN).abs() < 0.1), "each starts at the margin: {others:?}");
            let column = layout.right() - SIZE_COLUMN;
            assert!(sizes.iter().all(|(_, left, right)| *left >= column && *right <= layout.right() + 0.1), "a size stays in its column: {sizes:?}");
            for item in layout.pages.iter().flatten() {
                let Item::Text { face, y: baseline, text, .. } = item else { continue };
                let Some((_, _, end)) = labels.iter().find(|(label, ..)| *face == layout.label && label == text) else { continue };
                let crossed = layout
                    .pages
                    .iter()
                    .flatten()
                    .any(|item| matches!(item, Item::Rule { x0, y, .. } if x0 < end && *y < *baseline && *y > baseline - HEADING_SIZE * 0.6));
                assert!(!crossed, "no rule runs through {text:?}");
            }
        }
    }

    /// Listed Arabic letters are kept from joining; Latin ones are left as they are.
    #[test]
    fn listed_right_to_left_letters_are_kept_apart() {
        let arabic = apart("\u{628}\u{62a}".chars());
        assert!(arabic.contains('\u{200c}'), "the letters are kept apart: {arabic:?}");
        assert_eq!(arabic.chars().filter(|c| *c != '\u{200c}').collect::<String>(), "\u{628}\u{62a}", "and none is lost");
        assert_eq!(apart("AB".chars()), "AB");
    }

    /// A tiny font of a few glyphs.
    const SLIDER: &[u8] = include_bytes!("../testdata/SliderTest-Variable.ttf");

    fn face(style: &str, data: &[u8]) -> FaceData {
        FaceData { style: style.to_owned(), data: Arc::from(data), index: 0, coords: Coords::default() }
    }

    fn sheet(content: Content) -> Sheet {
        Sheet {
            family: "Hack".to_owned(),
            content,
            paper: Paper::A4,
            labels: Vec::new(),
            words: LibraryWords::default(),
            format: Arc::new(Format::from_tag("en")),
        }
    }

    fn specimen(faces: Vec<FaceData>, every_style: bool) -> Content {
        let sample = crate::library::samples::PANGRAM.to_owned();
        Content::Specimen { faces, shown: 0, every_style, sample: sample.clone(), paragraph: [sample.as_str(); 4].join(" ") }
    }

    fn pages(written: &Written) -> usize {
        craft::pdf::open_slice(&written.pdf, None).expect("the PDF opens").pages().len()
    }

    #[test]
    fn a_specimen_takes_one_page_and_every_style_of_a_large_family_takes_more() {
        let one = write(&sheet(specimen(vec![face("Regular", HACK_REGULAR)], false))).expect("the specimen is written");
        assert_eq!((one.pages, pages(&one)), (1, 1), "one style fits on one page");
        let styles: Vec<FaceData> = (0..24).map(|at| face(&format!("Style {at}"), HACK_REGULAR)).collect();
        let all = write(&sheet(specimen(styles, true))).expect("the family's specimen is written");
        assert!(pages(&all) > 1, "a family of many styles runs over more pages");
        assert_eq!(all.pages, pages(&all), "the footers count the pages the PDF has");
    }

    /// However long the sample, the first page holds the waterfall, the paragraph and the characters.
    #[test]
    fn a_long_sample_keeps_the_specimen_on_its_page() {
        let faces = [face("Regular", HACK_REGULAR)];
        for repeats in [1, 12, 40, 400] {
            let sample = [crate::library::samples::PANGRAM; 400][..repeats].join(" ");
            let paragraph = [sample.as_str(); 4].join(" ");
            let layout = super::specimen(&sheet(specimen(faces.to_vec(), false)), &faces, 0, false, &sample, &paragraph).expect("laid out");
            let bottom = layout.bottom();
            let mut sizes = Vec::new();
            for item in layout.pages.iter().flatten() {
                if let Item::Text { y, text, size, .. } = item {
                    assert!(*y <= bottom + 0.5, "{repeats} times: {text:?} runs below the page");
                    sizes.push(*size);
                }
            }
            assert!(sizes.contains(&WATERFALL[0]) && sizes.contains(&24.0), "{repeats} times: the waterfall keeps its room: {sizes:?}");
            assert!(placed(&layout, 0).iter().any(|(text, ..)| text.starts_with("!\"#")), "{repeats} times: the characters show");
        }
    }

    /// What a reader sees as one character stays whole where a word is broken over lines.
    #[test]
    fn a_long_word_breaks_between_whole_characters() {
        let technologist = "\u{1f469}\u{200d}\u{1f4bb}";
        let options = SheetPrefs { sample: true, sample_size: 60.0, waterfall: false, characters: false, running: false, ..SheetPrefs::default() };
        let look = PageLook { options, sample: technologist.repeat(30), ..PageLook::default() };
        let style = face("Regular", HACK_REGULAR);
        let lines = set_in_font(&page_layout(&sheet(Content::Page(style.clone(), look.clone())), &style, &look).expect("the sheet is laid out"));
        let lines: Vec<&String> = lines.iter().filter(|(size, _)| *size == 60.0).map(|(_, text)| text).collect();
        assert!(lines.len() > 1, "the word takes several lines: {lines:?}");
        assert!(lines.iter().all(|line| line.replace(technologist, "").is_empty()), "each line holds whole ones: {lines:?}");
    }

    #[test]
    fn a_glyph_sheet_has_more_pages_for_a_font_of_more_characters() {
        let small = write(&sheet(Content::Glyphs(face("Regular", SLIDER), GlyphLook::default()))).expect("the glyph sheet is written");
        let large = write(&sheet(Content::Glyphs(face("Regular", HACK_REGULAR), GlyphLook::default()))).expect("the glyph sheet is written");
        assert_eq!(pages(&small), 1, "a few characters fit on one page");
        assert!(pages(&large) > pages(&small), "a font of many characters takes more pages");
    }

    /// The heaviest, narrowest instance of the variable font.
    const CONDENSED_BLACK: [([u8; 4], f32); 2] = [(*b"wght", 900.0), (*b"wdth", 75.0)];

    #[test]
    fn a_glyph_sheet_measures_the_glyphs_at_the_instance_it_draws() {
        let at = |coords: &[([u8; 4], f32)]| {
            let style = FaceData { coords: at_values(coords), ..face("Regular", SLIDER) };
            let layout = glyph_sheet(&sheet(Content::Glyphs(style.clone(), GlyphLook::default())), &style, &GlyphLook::default());
            let layout = layout.expect("the glyph sheet is laid out");
            let glyphs = layout.pages.iter().flatten().filter_map(|item| match item {
                Item::Glyph { text, advance, x, .. } => {
                    assert!((advance - layout.faces[0].run_width(text, false, 1.0)).abs() < 0.01, "{text} takes the advance the shaper gives it");
                    Some((*advance, *x))
                }
                _ => None,
            });
            glyphs.collect::<Vec<_>>()
        };
        assert_ne!(at(&[]), at(&CONDENSED_BLACK), "the instance has its own widths");
    }

    #[test]
    fn larger_glyphs_take_more_pages_and_the_footers_count_them() {
        let at = |size: f32| {
            let look = GlyphLook { size, ..GlyphLook::default() };
            write(&sheet(Content::Glyphs(face("Regular", HACK_REGULAR), look))).expect("the glyph sheet is written")
        };
        let (small, large) = (at(8.0), at(36.0));
        assert!(pages(&large) > pages(&small), "bigger cells hold fewer glyphs a page");
        assert_eq!(large.pages, pages(&large), "the footers count the pages the PDF has");
    }

    /// The one-page sheet of Hack with `options`, laid out.
    fn page(options: SheetPrefs) -> Layout {
        let look = PageLook { options, sample: crate::library::samples::PANGRAM.to_owned(), ..PageLook::default() };
        page_layout(&sheet(Content::Page(face("Regular", HACK_REGULAR), look.clone())), &face("Regular", HACK_REGULAR), &look)
            .expect("the sheet is laid out")
    }

    /// The sizes the sheet's own font is set in below the heading, each with what it reads.
    fn set_in_font(layout: &Layout) -> Vec<(f32, String)> {
        let below = layout
            .pages
            .iter()
            .flatten()
            .find_map(|item| match item {
                Item::Rule { y, width, .. } if *width == TITLE_RULE_WIDTH => Some(*y),
                _ => None,
            })
            .expect("the heading ends in a rule");
        layout
            .pages
            .iter()
            .flatten()
            .filter_map(|item| match item {
                Item::Text { face: 0, size, text, y, .. } if *y > below => Some((*size, text.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_one_page_sheet_stays_on_one_page_whatever_it_is_asked_to_hold() {
        let crowded = SheetPrefs {
            sizes: (1..=40).map(|at| at as f32 * 5.0).collect(),
            sample: true,
            sample_size: 120.0,
            paragraphs: 5,
            running_size: 4.0,
            ..SheetPrefs::default()
        };
        let written = write(&sheet(Content::Page(
            face("Regular", HACK_REGULAR),
            PageLook { options: crowded.clone(), sample: crate::library::samples::PANGRAM.to_owned(), ..PageLook::default() },
        )))
        .expect("the sheet is written");
        assert_eq!((written.pages, pages(&written)), (1, 1), "a crowded sheet still takes one page");
        let layout = page(crowded);
        let bottom = layout.bottom();
        for item in layout.pages.iter().flatten() {
            if let Item::Text { y, size, .. } = item {
                assert!(*y <= bottom + 0.5, "a line at {size} pt runs below the page's text area");
            }
        }
        let shown: Vec<f32> = set_in_font(&layout).iter().map(|(size, _)| *size).collect();
        assert!(shown.contains(&5.0) && !shown.contains(&200.0), "the waterfall keeps its small sizes and drops the ones that don't fit");
    }

    #[test]
    fn the_sheet_shows_what_its_options_ask_for() {
        let sizes = vec![7.0, 31.0];
        let on = set_in_font(&page(SheetPrefs {
            sizes: sizes.clone(),
            waterfall_sample: false,
            sample: false,
            characters: false,
            running: false,
            ..SheetPrefs::default()
        }));
        for size in &sizes {
            assert!(on.iter().any(|(at, text)| at == size && text.contains("Hack")), "the waterfall names the font at {size} pt");
        }
        let off =
            set_in_font(&page(SheetPrefs { waterfall: false, sizes, sample: false, characters: false, running: false, ..SheetPrefs::default() }));
        assert!(off.is_empty(), "with everything off the page has nothing below its heading: {off:?}");

        let running =
            set_in_font(&page(SheetPrefs { waterfall: false, sample: false, characters: false, running_size: 9.5, ..SheetPrefs::default() }));
        assert!(running.iter().any(|(size, text)| *size == 9.5 && text.contains("Lorem")), "the running text is set at its size");
        let more = set_in_font(&page(SheetPrefs {
            waterfall: false,
            sample: false,
            characters: false,
            paragraphs: 5,
            running_size: 9.5,
            ..SheetPrefs::default()
        }));
        assert!(more.len() > running.len(), "more paragraphs take more lines");

        let sample = set_in_font(&page(SheetPrefs {
            waterfall: false,
            sample: true,
            sample_size: 21.0,
            characters: true,
            running: false,
            ..SheetPrefs::default()
        }));
        assert!(sample.iter().any(|(size, text)| *size == 21.0 && text.contains("quick")), "the sample text is set at its size");
        assert!(sample.iter().any(|(size, text)| *size == 21.0 && text.contains("ABC")), "the characters are set at the sample's size");
    }

    /// A font without the letters of its own name or of the placeholder shows its sample instead,
    /// and its own sample where it can't draw the typed one either: in the waterfall as in the
    /// running text.
    #[test]
    fn a_font_that_lacks_the_placeholder_s_letters_reads_its_sample() {
        let style = face("Regular", NOTO_EMOJI_REGULAR);
        let own = "\u{2600}\u{2601}\u{2660}\u{2663}";
        for sample in [own, "\u{416}\u{416}\u{416}"] {
            let options = SheetPrefs { sizes: vec![8.0, 30.0], waterfall_sample: false, characters: false, ..SheetPrefs::default() };
            let look = PageLook { options, sample: sample.to_owned(), own: own.to_owned(), ..PageLook::default() };
            let mut sheet = sheet(Content::Page(style.clone(), look.clone()));
            sheet.labels = vec![face("", HACK_REGULAR)];
            let shown = set_in_font(&page_layout(&sheet, &style, &look).expect("the sheet is laid out"));
            assert!(shown.iter().any(|(size, text)| *size == 30.0 && text == own), "the waterfall shows a sample the font draws: {shown:?}");
            assert!(shown.iter().all(|(_, text)| !text.contains("Hack") && !text.contains("Lorem")), "no name or placeholder: {shown:?}");
            assert!(shown.iter().any(|(size, text)| *size == 9.0 && text.contains(own)), "the running text is one the font draws: {shown:?}");
        }
    }

    /// The size of every waterfall line, also of one the font's own digits would fit on, is a small
    /// label at one edge of the page with the line beside it: at the left, or at the right where the
    /// font's sample reads right to left.
    #[test]
    fn every_waterfall_line_has_its_size_small_beside_it() {
        let near = |a: f32, b: f32| (a - b).abs() < 0.1;
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}";
        for (sample, rtl) in [("Quick brown fox", false), (arabic, true)] {
            for waterfall_sample in [true, false] {
                let sizes = vec![7.0, 31.0, 61.0];
                let options =
                    SheetPrefs { sizes: sizes.clone(), waterfall_sample, sample: false, characters: false, running: false, ..SheetPrefs::default() };
                let look = PageLook { options, sample: sample.to_owned(), ..PageLook::default() };
                let style = face("Regular", HACK_REGULAR);
                let mut sheet = sheet(Content::Page(style.clone(), look.clone()));
                sheet.labels = vec![face("", HACK_REGULAR)];
                let layout = page_layout(&sheet, &style, &look).expect("the sheet is laid out");
                let shown = set_in_font(&layout);
                assert!(shown.iter().all(|(_, text)| !text.contains(char::is_numeric)), "no size is set in the font: {shown:?}");
                let labels = placed(&layout, layout.label);
                let lines: Vec<_> = placed(&layout, 0).into_iter().rev().take(sizes.len()).collect();
                assert_eq!(shown.len(), sizes.len(), "a line at each size: {shown:?}");
                for (size, (text, left, right)) in sizes.iter().rev().zip(&lines) {
                    let label = labels.iter().find(|(text, ..)| *text == size.to_string());
                    let (_, start, end) = label.unwrap_or_else(|| panic!("{size} has its label: {labels:?}"));
                    if rtl {
                        assert!(near(*end, layout.right()) && right < start, "{text:?} ends left of its size at the right margin");
                    } else {
                        assert!(near(*start, MARGIN) && end < left, "{text:?} starts right of its size at the left margin");
                    }
                }
                let label_sizes = layout.pages.iter().flatten().filter_map(|item| match item {
                    Item::Text { face, size, text, .. } if *face == layout.label && text.parse::<f32>().is_ok() => Some(*size),
                    _ => None,
                });
                let label_sizes: Vec<f32> = label_sizes.collect();
                // The small size itself, not `SIZE_LABEL`, so a larger one is noticed.
                assert!(label_sizes.len() == sizes.len() && label_sizes.iter().all(|size| near(*size, 7.0)), "the labels are small: {label_sizes:?}");
                let edge = |line: &(String, f32, f32)| if rtl { line.2 } else { line.1 };
                assert!(lines.iter().all(|line| near(edge(line), edge(&lines[0]))), "the lines share an edge: {lines:?}");
            }
        }
    }

    /// The digits of the size labels are at most as tall as the step to the next line, also at the
    /// smallest sizes, whose lines are closer together than a label at its own size is tall.
    #[test]
    fn the_size_labels_of_the_closest_lines_stand_clear_of_each_other() {
        let sizes = vec![4.0, 4.1, 4.2, 12.0];
        let layout = page(SheetPrefs { sizes: sizes.clone(), sample: false, characters: false, running: false, ..SheetPrefs::default() });
        let labels: Vec<(f32, f32)> = sizes
            .iter()
            .map(|wanted| {
                let label = layout.pages.iter().flatten().find_map(|item| match item {
                    Item::Text { face, size, y, text, .. } if *face == layout.label && *text == wanted.to_string() => Some((*size, *y)),
                    _ => None,
                });
                label.unwrap_or_else(|| panic!("{wanted} has its label"))
            })
            .collect();
        for pair in labels.windows(2) {
            let ((_, above), (size, below)) = (pair[0], pair[1]);
            // The step from a slightly smaller line is a little less than the line's own height.
            assert!(size * DIGIT_HEIGHT <= (below - above) * 1.01, "a label of {size} pt fits in {} pt", below - above);
        }
        assert_eq!(labels[3].0, SIZE_LABEL, "a line with room has the label at its own size");
    }

    /// Running text too large for a line beside the small sizes takes the page's width under them.
    #[test]
    fn running_text_with_no_room_beside_the_small_sizes_stands_under_them() {
        let options = SheetPrefs { sizes: vec![6.0, 8.0], running_size: 40.0, sample: false, characters: false, ..SheetPrefs::default() };
        let shown = set_in_font(&page(options));
        assert!(shown.iter().any(|(size, text)| *size == 40.0 && text.contains("Lorem")), "the running text shows: {shown:?}");
    }

    #[test]
    fn a_size_between_two_points_is_labelled_as_it_is() {
        for waterfall_sample in [true, false] {
            let layout =
                page(SheetPrefs { sizes: vec![10.5], waterfall_sample, sample: false, characters: false, running: false, ..SheetPrefs::default() });
            assert!(placed(&layout, 0).iter().any(|(text, ..)| text.contains("10.5")), "the waterfall says 10.5: {:?}", placed(&layout, 0));
        }
    }

    #[test]
    fn small_sizes_share_their_rows_with_the_running_text() {
        let layout = page(SheetPrefs { sizes: vec![8.0, 10.0], sample: false, characters: false, ..SheetPrefs::default() });
        let x_of = |wanted: &str| {
            layout.pages.iter().flatten().find_map(|item| match item {
                Item::Text { face: 0, x, text, .. } if text.contains(wanted) => Some(*x),
                _ => None,
            })
        };
        let (line, lorem) = (x_of("quick").expect("a waterfall line"), x_of("Lorem").expect("the running text"));
        assert!(lorem > line + 100.0, "the running text stands in its own column right of the small sizes");
        assert!(layout.pages.iter().flatten().any(|item| matches!(item, Item::Column { .. })), "a rule parts the columns");
    }

    /// For a sample that reads right to left the small sizes take the right column, so every size
    /// stands at the right margin, and the running text the left one.
    #[test]
    fn beside_running_text_the_small_sizes_of_a_right_to_left_sample_stand_at_the_right() {
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}";
        for waterfall_sample in [true, false] {
            let options = SheetPrefs { sizes: vec![8.0, 10.0, 48.0], waterfall_sample, sample: false, characters: false, ..SheetPrefs::default() };
            let look = PageLook { options, sample: arabic.to_owned(), ..PageLook::default() };
            let style = face("Regular", HACK_REGULAR);
            let mut sheet = sheet(Content::Page(style.clone(), look.clone()));
            sheet.labels = vec![face("", HACK_REGULAR)];
            let layout = page_layout(&sheet, &style, &look).expect("the sheet is laid out");
            let rule = layout.pages.iter().flatten().find_map(|item| match item {
                Item::Column { x, .. } => Some(*x),
                _ => None,
            });
            let rule = rule.expect("a rule parts the columns");
            let labels = placed(&layout, layout.label);
            for size in ["8", "10", "48"] {
                let (_, left, right) = labels.iter().find(|(text, ..)| text == size).unwrap_or_else(|| panic!("{size} is labelled: {labels:?}"));
                assert!(*left > rule && (right - layout.right()).abs() < 0.1, "{size} stands at the right margin: {labels:?}");
            }
            let of_size = |wanted: f32| {
                let lines = layout.pages.iter().flatten().filter_map(move |item| match item {
                    Item::Text { face: 0, size, x, .. } if *size == wanted => Some(*x),
                    _ => None,
                });
                lines.collect::<Vec<f32>>()
            };
            let (small, running) = (of_size(8.0), of_size(SheetPrefs::points(look.options.running_size, 9.0)));
            assert!(!small.is_empty() && small.iter().all(|x| *x > rule), "the small line is right of the rule: {small:?}");
            assert!(!running.is_empty() && running.iter().all(|x| *x < rule), "the running text is left of it: {running:?}");
        }
    }

    /// A font's Latin name beside a right-to-left sample's sizes keeps its punctuation at its end.
    #[test]
    fn a_latin_name_reads_left_to_right_where_the_sample_reads_right_to_left() {
        let options =
            SheetPrefs { sizes: vec![12.0], waterfall_sample: false, sample: false, characters: false, running: false, ..SheetPrefs::default() };
        let look = PageLook { options, sample: "\u{645}\u{631}\u{62d}\u{628}\u{627}".to_owned(), ..PageLook::default() };
        let style = face("Bold!", HACK_REGULAR);
        let mut sheet = sheet(Content::Page(style.clone(), look.clone()));
        sheet.labels = vec![face("", HACK_REGULAR)];
        let layout = page_layout(&sheet, &style, &look).expect("the sheet is laid out");
        let drawn = layout.pages.iter().flatten().find_map(|item| match item {
            Item::Text { face: 0, size, text, runs, .. } if *size == 12.0 => {
                Some(runs.iter().map(|(range, _)| &text[range.clone()]).collect::<String>())
            }
            _ => None,
        });
        assert!(drawn.as_deref().is_some_and(|drawn| drawn.ends_with("Bold!")), "drawn from left to right: {drawn:?}");
    }

    #[test]
    fn a_pale_accent_prints_dark_gray_and_a_deep_one_as_itself() {
        let deep = [40, 60, 160];
        assert_eq!(paper_accent(deep), deep, "a deep accent reads on white paper");
        assert_ne!(paper_accent([250, 230, 120]), [250, 230, 120], "a pale accent would not read on white paper");
    }

    /// Characters that draw nothing stay out of the specimen's list; a direction override would
    /// turn the rest of its line round.
    #[test]
    fn characters_without_a_shape_stay_out_of_the_list() {
        for c in ['\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{200d}', '\u{301}', '\n', ' '] {
            assert!(!shows_alone(c), "{c:?}");
        }
        for c in ['A', '\u{5d0}', '\u{627}', '\u{2014}', '\u{1f600}'] {
            assert!(shows_alone(c), "{c:?}");
        }
    }

    /// A mark would print on the character before it.
    #[test]
    fn marks_of_every_script_stay_out_of_the_list() {
        for c in ['\u{5b0}', '\u{5c1}', '\u{610}', '\u{64e}', '\u{651}', '\u{670}', '\u{6d6}', '\u{94d}', '\u{e31}', '\u{301}'] {
            assert!(!shows_alone(c), "{c:?}");
        }
        for c in ['A', '\u{5d0}', '\u{627}', '\u{661}', '\u{e01}', '\u{905}'] {
            assert!(shows_alone(c), "{c:?}");
        }
    }

    #[test]
    fn characters_in_no_block_share_one_section_after_the_blocks() {
        // U+2FE0 and U+2FFFD lie between blocks; the others are in blocks.
        let chars = ['A', 'B', '\u{2FE0}', '\u{3042}', '\u{1F600}', '\u{2FFFD}'];
        let sections = sections(chars.into_iter(), "Other");
        let others: Vec<usize> = sections.iter().enumerate().filter(|(_, (name, _))| name == "Other").map(|(at, _)| at).collect();
        assert_eq!(others, [sections.len() - 1], "one section of characters in no block, after the blocks");
        assert_eq!(sections[sections.len() - 1].1, [2, 5], "it holds every character in no block");
        let mut names: Vec<&str> = sections.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), sections.len(), "each block is one section");
    }

    #[test]
    fn a_glyph_stays_inside_its_box() {
        let area = Area { width: 20.0, height: 14.0 };
        let (size, shared) = (10.0, 11.0);
        let inside = |ink: [f32; 4]| {
            let placed = area.fit(ink, size, shared);
            let [x_min, y_min, x_max, y_max] = ink.map(|em| em * placed.size);
            let (left, right) = (placed.x + x_min, placed.x + x_max);
            let (top, bottom) = (placed.baseline - y_max, placed.baseline - y_min);
            assert!(left >= 0.0 && right <= area.width && top >= 0.0 && bottom <= area.height, "{ink:?} drawn inside its box: {placed:?}");
            placed
        };
        let plain = inside([0.05, 0.0, 0.6, 0.7]);
        assert!(plain.size == size && plain.baseline == shared, "a glyph that fits keeps its size and the shared baseline");
        assert!(inside([0.0, -0.2, 0.6, 1.8]).size < size, "a glyph taller than its box is drawn smaller");
        assert!(inside([0.0, 0.0, 2.6, 0.7]).size < size, "a glyph wider than its box is drawn smaller");
        inside([0.0, -0.6, 0.5, 0.5]);
        inside([-0.3, 0.6, -0.05, 0.8]);
    }

    /// The comparison of `count` members of Hack, laid out.
    fn comparison(count: usize) -> Layout {
        let members: Vec<Compared> = (0..count)
            .map(|at| Compared {
                family: format!("Family {at}"),
                face: Some(face("Regular", HACK_REGULAR)),
                text: crate::library::samples::PANGRAM.to_owned(),
            })
            .collect();
        let look = GlyphLook::default();
        let mut sheet = sheet(Content::Compare(Vec::new(), look.clone()));
        sheet.labels = vec![face("", HACK_REGULAR)];
        compare_layout(&sheet, &members, &look).expect("the comparison is laid out")
    }

    #[test]
    fn a_comparison_is_one_page_of_a_tile_per_member_each_filled_with_its_text_at_one_size() {
        for count in 1..=MOST_COMPARED + 2 {
            let layout = comparison(count);
            assert_eq!(layout.pages.len(), 1, "{count} members fit on one page");
            let tiles: Vec<(f32, f32, f32, f32)> = layout
                .pages
                .iter()
                .flatten()
                .filter_map(|item| match item {
                    Item::Frame { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                    _ => None,
                })
                .collect();
            assert_eq!(tiles.len(), count.min(MOST_COMPARED), "a tile for each member, and no more than the grid holds");
            assert!(tiles.windows(2).all(|pair| pair[0].2 == pair[1].2 && pair[0].3 == pair[1].3), "the tiles are equal");
            let set: Vec<(usize, f32, f32, f32)> = layout
                .pages
                .iter()
                .flatten()
                .filter_map(|item| match item {
                    Item::Text { face, size, x, y, .. } if *face < tiles.len() => Some((*face, *size, *x, *y)),
                    _ => None,
                })
                .collect();
            for (at, tile) in tiles.iter().enumerate() {
                let lines: Vec<_> = set.iter().filter(|(face, ..)| *face == at).collect();
                assert!(lines.len() > 2, "member {at}'s text is repeated to fill its tile");
                assert!(lines.iter().all(|(_, size, ..)| *size == COMPARE_SIZE), "every member is set at the one size");
                assert!(
                    lines.iter().all(|(_, _, x, y)| *x >= tile.0 && *x < tile.0 + tile.2 && *y > tile.1 && *y < tile.1 + tile.3),
                    "member {at}'s text stays in its own tile"
                );
            }
        }
        let (one, six) = (comparison(1), comparison(MOST_COMPARED));
        let frame = |layout: &Layout| {
            layout.pages.iter().flatten().find_map(|item| match item {
                Item::Frame { w, h, .. } => Some((*w, *h)),
                _ => None,
            })
        };
        assert_eq!(frame(&one), frame(&six), "the grid is fixed: one member takes the first tile, not the page");
    }

    /// A short text fills its tile as a long one does, on either paper.
    #[test]
    fn a_short_text_fills_its_tile() {
        for paper in Paper::ALL {
            let mut sheet = sheet(Content::Compare(Vec::new(), GlyphLook::default()));
            sheet.labels = vec![face("", HACK_REGULAR)];
            sheet.paper = paper;
            let lines = |text: &str| {
                let member = Compared { family: "Hack".to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: text.to_owned() };
                placed(&compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out"), 0).len()
            };
            assert_eq!(lines("i"), lines(crate::library::samples::PANGRAM), "every line the tile holds");
        }
    }

    #[test]
    fn a_member_whose_font_can_t_be_read_is_left_out_and_with_none_left_the_comparison_fails() {
        let member = |family: &str, face: Option<FaceData>| Compared { family: family.to_owned(), face, text: "Text".to_owned() };
        let unread = || vec![member("Gone", None), member("Broken", Some(face("Regular", b"not a font")))];
        let content = |members| sheet(Content::Compare(members, GlyphLook::default()));
        let mut members = unread();
        members.push(member("Hack", Some(face("Regular", HACK_REGULAR))));
        let layout = compare_layout(&content(Vec::new()), &members, &GlyphLook::default()).expect("the others are laid out");
        assert_eq!(layout.pages.iter().flatten().filter(|item| matches!(item, Item::Frame { .. })).count(), 1, "one tile");
        assert!(layout.title.contains("Hack") && !layout.title.contains("Gone"), "the sheet names what it shows: {}", layout.title);
        assert!(placed(&layout, 0).iter().all(|(text, ..)| !text.contains("Gone") && !text.contains("Broken")), "and only that");

        let written = write(&content(members)).expect("the others are written");
        let done = Ok(Done::Saved("Comparison.pdf".into()));
        let (said, tone) = outcome_text(&Outcome { pages: written.pages, left_out: written.left_out, done }, &LibraryWords::default());
        assert!(said.contains("Gone") && said.contains("Broken") && !said.contains("Hack"), "the notice names those left out: {said}");
        assert_eq!(tone, Tone::Warn, "and is a warning");

        let Err(Failure::Font(named)) = write(&content(unread())) else { panic!("with nothing to compare the sheet fails") };
        assert!(named.contains("Gone") && named.contains("Broken"), "the failure names the families: {named}");
    }

    /// `font` with its table `tag` under a name no reader looks for.
    fn without_table(font: &[u8], tag: &[u8; 4]) -> Vec<u8> {
        let mut damaged = font.to_vec();
        let count = usize::from(u16::from_be_bytes([damaged[4], damaged[5]]));
        let at = (0..count).map(|n| 12 + n * 16).find(|&at| &damaged[at..at + 4] == tag).expect("the font has the table");
        damaged[at + 3] = b'?';
        damaged
    }

    /// A damaged font never fails the others of a comparison, and fails a sheet of its own as a font
    /// that can't be read, whichever table it lacks and whenever that shows.
    #[test]
    fn a_damaged_font_is_left_out_of_a_comparison_and_named_by_a_sheet_of_its_own() {
        for tag in [b"head", b"hhea", b"hmtx", b"maxp", b"loca", b"glyf", b"cmap", b"name", b"post", b"OS/2"] {
            let table = String::from_utf8_lossy(tag);
            let damaged = face("Damaged", &without_table(HACK_REGULAR, tag));
            let member = |family: &str, face: FaceData| Compared { family: family.to_owned(), face: Some(face), text: "Text".to_owned() };
            let members = vec![member("Broken", damaged.clone()), member("Ubuntu", face("Light", UBUNTU_LIGHT))];
            let mut compared = sheet(Content::Compare(members, GlyphLook::default()));
            compared.labels = vec![face("", UBUNTU_LIGHT)];
            let written = write(&compared).unwrap_or_else(|e| panic!("without {table}: the other member is written: {e:?}"));
            assert!(!written.left_out.contains(&"Ubuntu".to_owned()), "without {table}: the whole font stays");
            if tag == b"loca" {
                assert!(Face::load(&damaged).is_ok(), "a font without loca opens");
                assert_eq!(written.left_out, ["Broken"], "and is left out as it can't be embedded");
            }
            let look = PageLook { sample: "Text".to_owned(), ..PageLook::default() };
            for content in [
                specimen(vec![damaged.clone()], false),
                // Not beside the whole Hack: the PDF writer tells fonts apart by their checksum and measures, which are the
                // same, and embeds the whole one for both.
                specimen(vec![face("Light", UBUNTU_LIGHT), damaged.clone()], true),
                Content::Glyphs(damaged.clone(), GlyphLook::default()),
                Content::Page(damaged.clone(), look.clone()),
            ] {
                let mut alone = sheet(content);
                alone.labels = vec![face("", UBUNTU_LIGHT)];
                match write(&alone) {
                    Ok(_) => assert_ne!(tag, b"loca", "a font without loca can't be embedded"),
                    Err(failure) => assert_eq!(failure, Failure::Font("Damaged".to_owned()), "without {table}: the style is named"),
                }
            }
        }
    }

    /// A family whose name the interface's face can't draw is named in its own.
    #[test]
    fn a_name_the_label_face_lacks_is_set_in_the_member_s_own() {
        let member = Compared { family: "Hack".to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: "Text".to_owned() };
        let mut sheet = sheet(Content::Compare(Vec::new(), GlyphLook::default()));
        sheet.labels = vec![face("", NOTO_EMOJI_REGULAR)];
        let layout = compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out");
        assert!(placed(&layout, 0).iter().any(|(text, ..)| text == "Hack"), "{:?}", placed(&layout, 0));
    }

    /// The tile's name and the line of names under the title end in an ellipsis where they are cut.
    #[test]
    fn a_long_name_in_a_comparison_ends_in_an_ellipsis() {
        let long = "Quite a Long Name for a Family ".repeat(8);
        let member = Compared { family: long.trim().to_owned(), face: Some(face("Regular", HACK_REGULAR)), text: "Text".to_owned() };
        let mut sheet = sheet(Content::Compare(Vec::new(), GlyphLook::default()));
        sheet.labels = vec![face("", HACK_REGULAR)];
        let layout = compare_layout(&sheet, &[member], &GlyphLook::default()).expect("the comparison is laid out");
        let names: Vec<_> = placed(&layout, layout.label).into_iter().filter(|(text, ..)| text.contains("Quite a Long")).collect();
        assert_eq!(names.len(), 2, "the name shows twice: {names:?}");
        assert!(names.iter().all(|(text, _, right)| text.ends_with('\u{2026}') && *right <= layout.right() + 0.1), "{names:?}");
    }

    /// A line break in a font's own names reads as a space, so its facts stay one line.
    #[test]
    fn the_facts_read_a_font_s_names_on_one_line() {
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
        let (plain, broken) = (utf16("Source Foundry"), utf16("Source\nFoundry"));
        let mut font = HACK_REGULAR.to_vec();
        let places: Vec<usize> = (0..font.len() - plain.len()).filter(|&at| font[at..].starts_with(&plain)).collect();
        assert!(!places.is_empty(), "Hack names its foundry");
        for at in places {
            font[at..at + broken.len()].copy_from_slice(&broken);
        }
        let named = credits(&Face::load(&face("Regular", &font)).expect("the font opens"), &LibraryWords::default());
        assert!(named.iter().any(|fact| fact.contains("Source Foundry")) && named.iter().all(|fact| !fact.contains('\n')), "{named:?}");
    }

    #[test]
    fn a_long_title_stops_short_of_what_ends_the_footer() {
        let mut layout = comparison(1);
        layout.title = "Comparison of a family with a long name, ".repeat(6);
        let footer = layout.footer(0, 1, &LibraryWords::default(), &Format::from_tag("en"));
        layout.pages = vec![footer];
        let texts = placed(&layout, layout.label);
        let (end, title) = (&texts[0], &texts[1]);
        assert!(end.0 == crate::NAME && title.0.starts_with("Comparison"), "{texts:?}");
        assert!(title.2 < end.1 && title.2 > layout.width / 2.0, "the title takes the room up to it: {texts:?}");
    }

    /// Writes sheets to look over to the folder `FONTCRAFT_SHEETS_DIR` names, and does nothing
    /// without it. Each font file in its folder `fonts` adds a sheet in that font's own script, named
    /// after the file, and one of mixed Arabic and Latin text where the font draws Arabic. The sheets
    /// of the Hebrew interface take their labels from the first of those files that draws Hebrew.
    #[test]
    fn sheets_to_look_over_are_written_to_the_folder_the_environment_names() {
        use crate::library::samples::{self, PANGRAM, RightToLeft, SENTENCES};

        let Some(folder) = std::env::var_os("FONTCRAFT_SHEETS_DIR").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&folder).expect("the folder is made");
        let mut fonts: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder.join("fonts"))
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter_map(|path| Some((path.file_stem()?.to_string_lossy().into_owned(), std::fs::read(&path).ok()?)))
            .collect();
        fonts.sort();
        let labels: Vec<FaceData> = std::iter::once(face("", UBUNTU_LIGHT)).chain(fonts.iter().map(|(_, data)| face("", data))).collect();
        let save_in = |words: &LibraryWords, name: &str, family: &str, paper: Paper, content: Content| {
            let sheet = Sheet { family: family.to_owned(), paper, labels: labels.clone(), words: words.clone(), ..sheet(content) };
            let written = write(&sheet).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            std::fs::write(folder.join(format!("{name}.pdf")), &written.pdf).expect("the sheet is saved");
            written
        };
        let english = LibraryWords::default();
        let save = |name: &str, family: &str, paper: Paper, content: Content| save_in(&english, name, family, paper, content);
        let accent = [40, 60, 160];
        let date = Some("22 December 2026".to_owned());
        let look = || GlyphLook { format: "TTF".to_owned(), accent, date: date.clone(), ..GlyphLook::default() };
        let page = |sample: &str, sample_size: f32, waterfall_sample: bool| {
            let sizes = vec![6.0, 8.0, 10.5, 14.0, 18.0, 24.0, 36.0];
            let options = SheetPrefs { sizes, sample: true, sample_size, waterfall_sample, ..SheetPrefs::default() };
            let (sample, own) = (sample.to_owned(), sample.to_owned());
            PageLook { options, own, sample, styles: 3, format: "TTF".to_owned(), accent, date: date.clone() }
        };
        let at = |style: &str, data: &[u8], coords: &[([u8; 4], f32)]| FaceData { coords: at_values(coords), ..face(style, data) };
        let bold = [(*b"wght", 700.0)];

        let two_lines = samples::one_line("First line of two\nand the second line");
        save("bold-page-a4", "Slider Test", Paper::A4, Content::Page(at("Bold", SLIDER, &bold), page(&two_lines, 18.0, false)));
        save("bold-page-letter", "Slider Test", Paper::Letter, Content::Page(at("Bold", SLIDER, &bold), page(&two_lines, 18.0, true)));
        save("condensed-black-glyphs", "Slider Test", Paper::A4, Content::Glyphs(at("Condensed Black", SLIDER, &CONDENSED_BLACK), look()));
        let faces = vec![at("Regular", SLIDER, &[]), at("Bold", SLIDER, &bold), at("Condensed Black", SLIDER, &CONDENSED_BLACK)];
        let (sample, paragraph) = (PANGRAM.to_owned(), SENTENCES[..4].join(" "));
        save("instances-specimen", "Slider Test", Paper::A4, Content::Specimen { faces, shown: 1, every_style: true, sample, paragraph });
        let symbols = page("\u{2600} \u{2601} \u{2660} \u{2663}", 18.0, false);
        save("symbols-page", "Noto Emoji", Paper::A4, Content::Page(face("Regular", NOTO_EMOJI_REGULAR), symbols));
        let mixed = [RightToLeft::ArabicLatin.text(); 2].join(" ");
        save("mixed-page", "Hack", Paper::A4, Content::Page(face("Regular", HACK_REGULAR), page(&mixed, 40.0, true)));
        // Wrapped at several sizes, with punctuation, digits and brackets where the lines break.
        let paragraph = "\u{645}\u{631}\u{62d}\u{628}\u{627} (Hello, world) 123, 456! \u{645}\u{631}\u{62d}\u{628}\u{627}\u{60c} Hello, ".repeat(3);
        for size in [28.0, 34.0, 52.0] {
            let content = Content::Page(face("Regular", HACK_REGULAR), page(paragraph.trim(), size, true));
            save(&format!("mixed-paragraph-{size}"), "Hack", Paper::A4, content);
        }

        let label = |text: &str| craft::ui::runtime::env::Label::from(text.to_owned());
        let hebrew = LibraryWords {
            print_points: craft::i18n::WordTemplate::new("{size} \u{5e0}\u{5e7}\u{5f3}"),
            print_sheet_heading: label("\u{5d3}\u{5d5}\u{5d2}\u{5de}\u{5ea} \u{5d2}\u{5d5}\u{5e4}\u{5df}"),
            print_glyph_overview: label("\u{5e1}\u{5e7}\u{5d9}\u{5e8}\u{5ea} \u{5d2}\u{5dc}\u{5d9}\u{5e4}\u{5d9}\u{5dd}"),
            print_waterfall: label("\u{5de}\u{5e4}\u{5dc} \u{5d2}\u{5d3}\u{5dc}\u{5d9}\u{5dd}"),
            print_sample_text: label("\u{5d8}\u{5e7}\u{5e1}\u{5d8} \u{5dc}\u{5d3}\u{5d5}\u{5d2}\u{5de}\u{5d4}"),
            print_running_text: label("\u{5d8}\u{5e7}\u{5e1}\u{5d8} \u{5e8}\u{5e5}"),
            print_paragraph: label("\u{5e4}\u{5e1}\u{5e7}\u{5d4}"),
            print_characters: label("\u{5ea}\u{5d5}\u{5d5}\u{5d9}\u{5dd}"),
            ..LibraryWords::default()
        };
        let regular = || face("Regular", HACK_REGULAR);
        let (sample, paragraph) = (PANGRAM.to_owned(), SENTENCES[..4].join(" "));
        save_in(&hebrew, "hebrew-interface-page", "Hack", Paper::A4, Content::Page(regular(), page(PANGRAM, 18.0, false)));
        save_in(&hebrew, "hebrew-interface-glyphs", "Hack", Paper::A4, Content::Glyphs(regular(), look()));
        let specimen = Content::Specimen { faces: vec![regular()], shown: 0, every_style: false, sample, paragraph };
        save_in(&hebrew, "hebrew-interface-specimen", "Hack", Paper::A4, specimen);

        let damaged = without_table(HACK_REGULAR, b"loca");
        let members = [("Hack", HACK_REGULAR), ("Damaged", damaged.as_slice()), ("Ubuntu", UBUNTU_LIGHT)];
        let members =
            members.map(|(family, data)| Compared { family: family.to_owned(), face: Some(face("Regular", data)), text: PANGRAM.to_owned() });
        let written = save("comparison-without-a-damaged-font", "Comparison", Paper::A4, Content::Compare(members.into(), look()));
        assert_eq!(written.left_out, ["Damaged"]);

        for (name, paper) in [("comparison-a4", Paper::A4), ("comparison-letter", Paper::Letter)] {
            let texts = [PANGRAM, "Aa", mixed.as_str(), PANGRAM, "Aa", mixed.as_str()];
            let fonts = [HACK_REGULAR, UBUNTU_LIGHT, HACK_REGULAR, SLIDER, SLIDER, UBUNTU_LIGHT];
            let members = texts.into_iter().zip(fonts).enumerate().map(|(n, (text, font))| Compared {
                family: format!("A Family With Quite a Long Name {}", n + 1),
                face: Some(at("Bold", font, &bold)),
                text: text.to_owned(),
            });
            save(name, "Comparison", paper, Content::Compare(members.collect(), look()));
        }

        for (name, data) in &fonts {
            let style = at("Bold", data, &bold);
            let Ok(loaded) = Face::load(&style) else { continue };
            let own = samples::SCRIPTS.into_iter().chain(["Zsye"]).filter_map(samples::for_script);
            let own = [PANGRAM].into_iter().chain(own).find(|text| draws_letters(&loaded, text)).unwrap_or(PANGRAM);
            save(name, name, Paper::A4, Content::Page(style.clone(), page(own, 18.0, false)));
            if draws_letters(&loaded, RightToLeft::Arabic.text()) {
                save(&format!("{name}-mixed"), name, Paper::A4, Content::Page(style, page(&mixed, 40.0, true)));
            }
        }
    }
}
