//! The glyphs of the face the Glyphs tab shows, for craft-libs' `GlyphsPanel`: the characters the
//! face maps and the glyphs no character maps, their names, the face's categories, and each glyph
//! drawn as a white image with its coverage in the alpha channel.
//!
//! The face's file, the one the tab names, is read and its character map parsed on a background
//! thread, which wakes the window when it lands. Only the face shown is kept, and it is read again
//! when that file changes.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use craft::behavior::Selection;
use craft::egui::{Color32, ColorImage, Context, Rect};
use craft::font_catalog::{FontOutline, GlyphPen};
use craft::font_manager::glyphs::{CATEGORIES, CellInfo, GlyphCell, GlyphSource, GlyphsPanelSettings};
use craft::ui::contract::{Politeness, announce};
use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
use craft_font_library::{FaceId, FaceRecord, FileEntry, FileKey, ScannedFace};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef, GlyphId, GlyphNames, MetadataProvider as _};

use super::faces::{FaceLoader, MAX_FILE_BYTES};
use super::preview::Tag;
pub mod names;
use crate::words::LibraryWords;

/// The id of the category of glyphs no character maps.
const UNENCODED: &str = "unencoded";
/// The prefix of a search's category id; the query follows it, so each query is its own category
/// and the panel reads its cells again when the query changes.
const SEARCH: &str = "search:";

/// The parsed glyph lists of one face.
pub struct GlyphFace {
    bytes: Arc<[u8]>,
    index: u32,
    /// The characters the face maps, in code point order, each with its glyph id.
    chars: Vec<(char, u32)>,
    /// The glyph ids no character maps, in order.
    unencoded: Vec<u32>,
    /// The scripts the library found the face covers.
    scripts: u128,
}

impl GlyphFace {
    /// Reads the character map of face `index` in `bytes`; `None` when it is not a font.
    pub fn read(bytes: Arc<[u8]>, index: u32, scripts: u128) -> Option<GlyphFace> {
        let font = FontRef::from_index(&bytes, index).ok()?;
        let glyphs = u32::from(font.maxp().ok()?.num_glyphs());
        let mut chars: Vec<(char, u32)> = font
            .charmap()
            .mappings()
            .filter_map(|(code, id)| Some((char::from_u32(code)?, id.to_u32())))
            .filter(|(c, id)| !c.is_control() && *id < glyphs)
            .collect();
        chars.sort_unstable_by_key(|(c, _)| *c);
        chars.dedup_by_key(|(c, _)| *c);
        let mapped: HashSet<u32> = chars.iter().map(|(_, id)| *id).collect();
        let unencoded = (0..glyphs).filter(|id| !mapped.contains(id)).collect();
        Some(GlyphFace { bytes, index, chars, unencoded, scripts })
    }

    fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.bytes, self.index).ok()
    }

    /// The glyph id of `cell`.
    fn glyph_of(&self, cell: GlyphCell) -> Option<u32> {
        match cell {
            GlyphCell::Char(c) => self.chars.binary_search_by_key(&c, |(have, _)| *have).ok().map(|at| self.chars[at].1),
            GlyphCell::Glyph(id) => Some(id),
            _ => None,
        }
    }

    /// The name the font gives glyph `id`; none when the font names no glyphs.
    fn name(&self, id: u32) -> Option<String> {
        let font = self.font()?;
        let names = GlyphNames::new(&font);
        if names.source() == skrifa::GlyphNameSource::Synthesized {
            return None;
        }
        names.get(GlyphId::new(id)).map(|name| name.as_str().to_owned())
    }

    /// The cells of `category`: characters in code point order, then unencoded glyphs.
    fn cells(&self, category: &str) -> Vec<GlyphCell> {
        if let Some(query) = category.strip_prefix(SEARCH) {
            return self.matches(query);
        }
        if category == UNENCODED {
            return self.unencoded.iter().map(|&id| GlyphCell::Glyph(id)).collect();
        }
        let chars = |keep: &dyn Fn(char) -> bool| self.chars.iter().filter(|(c, _)| keep(*c)).map(|(c, _)| GlyphCell::Char(*c)).collect();
        if category == CATEGORIES[0] {
            let mut cells: Vec<GlyphCell> = chars(&|_| true);
            cells.extend(self.unencoded.iter().map(|&id| GlyphCell::Glyph(id)));
            return cells;
        }
        if let Some((_, ranges)) = SCRIPT_RANGES.iter().find(|(code, _)| *code == category) {
            return chars(&|c| in_ranges(c, ranges));
        }
        chars(&|c| in_category(c, category))
    }

    /// The cells a search finds: the character typed, the code point written ("U+0026", "0026"),
    /// the characters whose Unicode names hold the query's words, and the glyphs whose names hold the
    /// query, ignoring case.
    fn matches(&self, query: &str) -> Vec<GlyphCell> {
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let mut found: BTreeSet<char> = BTreeSet::new();
        let mut single = query.chars();
        if let (Some(c), None) = (single.next(), single.next()) {
            found.insert(c);
        }
        if let Some(c) = code_point(query) {
            found.insert(c);
        }
        // Unicode names: every word of the query is a word of the character's name.
        let words = names::query_words(query);
        if !words.is_empty() && query.chars().nth(1).is_some() {
            found.extend(self.chars.iter().map(|(c, _)| *c).filter(|c| names::matches(*c, &words)));
        }
        let mut named: HashSet<u32> = HashSet::new();
        if let Some(font) = self.font() {
            let names = GlyphNames::new(&font);
            if names.source() != skrifa::GlyphNameSource::Synthesized {
                let query = query.to_lowercase();
                named = names.iter().filter(|(_, name)| name.as_str().to_lowercase().contains(&query)).map(|(id, _)| id.to_u32()).collect();
            }
        }
        let mut cells: Vec<GlyphCell> =
            self.chars.iter().filter(|(c, id)| found.contains(c) || named.contains(id)).map(|(c, _)| GlyphCell::Char(*c)).collect();
        cells.extend(self.unencoded.iter().filter(|id| named.contains(id)).map(|&id| GlyphCell::Glyph(id)));
        cells
    }

    /// The face's metrics at the axis values `at`: units per em, ascent and descent.
    fn metrics(&self, at: &[(Tag, f32)]) -> Option<(f32, f32, f32)> {
        let metrics = FontOutline::from_bytes(&self.bytes, self.index, at).ok()?.metrics();
        Some((f32::from(metrics.units_per_em.max(1)), metrics.ascent, metrics.descent))
    }

    /// The glyph of `cell` at the axis values `at`, drawn into a `px`-square image on the face's own baseline, at
    /// [`baseline_share`] of the height: every glyph of the face at one scale, a glyph too wide for
    /// the picture drawn smaller on the same baseline.
    fn picture_on_baseline(&self, cell: GlyphCell, at: &[(Tag, f32)], px: u32) -> Option<ColorImage> {
        let id = self.glyph_of(cell)?;
        let outline = FontOutline::from_bytes(&self.bytes, self.index, at).ok()?;
        let metrics = outline.metrics();
        let mut pen = Flattened::default();
        // A damaged glyph draws what it had before the damage.
        let _ = outline.draw_to(id, &mut pen);
        Some(draw_on_baseline(&pen, f32::from(metrics.units_per_em.max(1)), metrics.ascent, metrics.descent, px as usize))
    }

    /// The glyph of `cell` at the axis values `at`, drawn into a `px`-square image.
    fn picture(&self, cell: GlyphCell, at: &[(Tag, f32)], px: u32) -> Option<ColorImage> {
        let id = self.glyph_of(cell)?;
        let outline = FontOutline::from_bytes(&self.bytes, self.index, at).ok()?;
        let metrics = outline.metrics();
        let mut pen = Flattened::default();
        // A damaged glyph draws what it had before the damage.
        let _ = outline.draw_to(id, &mut pen);
        Some(draw(&pen, f32::from(metrics.units_per_em.max(1)), metrics.ascent, metrics.descent, px as usize))
    }
}

/// The character a query names by its code point: "U+0026", "u+26", "0x26" or bare hexadecimal
/// of two to six digits.
fn code_point(query: &str) -> Option<char> {
    let lower = query.to_ascii_lowercase();
    let digits = lower.strip_prefix("u+").or_else(|| lower.strip_prefix("0x")).unwrap_or(&lower);
    if !(2..=6).contains(&digits.len()) || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    char::from_u32(u32::from_str_radix(digits, 16).ok()?)
}

fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
    let code = c as u32;
    ranges.iter().any(|(from, to)| (*from..=*to).contains(&code))
}

/// Whether `c` is in the panel's category `category`, by its code point.
fn in_category(c: char, category: &str) -> bool {
    let code = c as u32;
    match category {
        "Punctuation" => (c.is_ascii_punctuation() && !"$+<=>^`|~".contains(c)) || "¡§¶·¿«»".contains(c) || (0x2010..=0x205E).contains(&code),
        "Numbers" => c.is_numeric() && !(0x2070..=0x209F).contains(&code) && !"¹²³".contains(c),
        "Currency" => "$¢£¤¥".contains(c) || (0x20A0..=0x20CF).contains(&code),
        "Symbols" => {
            "©®°¦¨¯´¸µ".contains(c) || (0x2100..=0x218F).contains(&code) || (0x2300..=0x2BFF).contains(&code) && !(0x2766..=0x2767).contains(&code)
        }
        "Math Symbols" => "+<=>|~¬±×÷".contains(c) || code == 0x2212 || (0x2200..=0x22FF).contains(&code) || (0x27C0..=0x27EF).contains(&code),
        "Arrows" => (0x2190..=0x21FF).contains(&code) || (0x27F0..=0x27FF).contains(&code) || (0x2900..=0x297F).contains(&code),
        "Latin" => c.is_alphabetic() && (code < 0x250 || (0x1E00..=0x1EFF).contains(&code) || (0x2C60..=0x2C7F).contains(&code)),
        "Greek" => (0x370..=0x3FF).contains(&code) || (0x1F00..=0x1FFF).contains(&code),
        "Cyrillic" => (0x400..=0x52F).contains(&code) || (0x2DE0..=0x2DFF).contains(&code) || (0xA640..=0xA69F).contains(&code),
        "Letterlike Symbols" => (0x2100..=0x214F).contains(&code),
        "Superscripts and Subscripts" => "¹²³ªº".contains(c) || (0x2070..=0x209F).contains(&code),
        "Ornaments" => (0x2766..=0x2767).contains(&code) || (0x2619..=0x2619).contains(&code) || (0x1F650..=0x1F67F).contains(&code),
        _ => false,
    }
}

/// The blocks of each script the library probes that has a category of its own. Latin, Greek,
/// Cyrillic, symbols and maths are among the panel's own categories.
const SCRIPT_RANGES: &[(&str, &[(u32, u32)])] = &[
    ("Armn", &[(0x0530, 0x058F), (0xFB13, 0xFB17)]),
    ("Geor", &[(0x10A0, 0x10FF), (0x1C90, 0x1CBF), (0x2D00, 0x2D2F)]),
    ("Hebr", &[(0x0590, 0x05FF), (0xFB1D, 0xFB4F)]),
    ("Arab", &[(0x0600, 0x06FF), (0x0750, 0x077F), (0x0870, 0x08FF), (0xFB50, 0xFDFF), (0xFE70, 0xFEFF)]),
    ("Deva", &[(0x0900, 0x097F), (0xA8E0, 0xA8FF)]),
    ("Beng", &[(0x0980, 0x09FF)]),
    ("Guru", &[(0x0A00, 0x0A7F)]),
    ("Gujr", &[(0x0A80, 0x0AFF)]),
    ("Orya", &[(0x0B00, 0x0B7F)]),
    ("Taml", &[(0x0B80, 0x0BFF), (0x11FC0, 0x11FFF)]),
    ("Telu", &[(0x0C00, 0x0C7F)]),
    ("Knda", &[(0x0C80, 0x0CFF)]),
    ("Mlym", &[(0x0D00, 0x0D7F)]),
    ("Thai", &[(0x0E00, 0x0E7F)]),
    ("Laoo", &[(0x0E80, 0x0EFF)]),
    ("Tibt", &[(0x0F00, 0x0FFF)]),
    ("Mymr", &[(0x1000, 0x109F), (0xA9E0, 0xA9FF), (0xAA60, 0xAA7F)]),
    ("Khmr", &[(0x1780, 0x17FF), (0x19E0, 0x19FF)]),
    ("Sinh", &[(0x0D80, 0x0DFF), (0x111E0, 0x111FF)]),
    ("Ethi", &[(0x1200, 0x139F), (0x2D80, 0x2DDF), (0xAB00, 0xAB2F)]),
    ("Hang", &[(0x1100, 0x11FF), (0x3130, 0x318F), (0xA960, 0xA97F), (0xAC00, 0xD7FF)]),
    ("Hira", &[(0x3040, 0x309F), (0x1B100, 0x1B12F)]),
    ("Kana", &[(0x30A0, 0x30FF), (0x31F0, 0x31FF), (0xFF65, 0xFF9F)]),
    ("Hani", &[(0x2E80, 0x2FDF), (0x3005, 0x3007), (0x3400, 0x4DBF), (0x4E00, 0x9FFF), (0xF900, 0xFAFF), (0x20000, 0x3FFFF)]),
    ("Zsye", &[(0x2600, 0x27BF), (0x1F000, 0x1FAFF)]),
];

/// The script category ids `scripts` gives a face, in the library's probe order.
fn script_categories(scripts: u128) -> impl Iterator<Item = &'static str> {
    let covered: Vec<&str> = craft_font_library::traits::script_codes().filter(|(_, bit)| scripts & bit != 0).map(|(code, _)| code).collect();
    SCRIPT_RANGES.iter().map(|(code, _)| *code).filter(move |code| covered.contains(code))
}

/// The names the source gives its own categories, in the interface's language.
pub struct CategoryNames {
    /// "Unencoded glyphs".
    pub unencoded: String,
    /// The search's category name for the query.
    pub search: String,
    /// The note of a cell no character maps.
    pub no_character: String,
    /// The display name of each script code.
    pub script: Box<dyn Fn(&str) -> String + Send + Sync>,
}

/// The `GlyphSource` over the face shown, made for each pass.
pub struct Source {
    face: Option<Arc<GlyphFace>>,
    /// The axis values the glyphs are drawn at.
    at: Vec<(Tag, f32)>,
    ready: bool,
    /// Changes when a face lands.
    landed: u64,
    revision: u64,
    query: String,
    names: CategoryNames,
}

impl Source {
    /// The glyph of `cell` drawn for the card into a `px`-square image: every glyph of the face at
    /// one scale on one baseline, at [`Source::card_baseline`] of the picture's height.
    pub fn card_picture(&self, cell: GlyphCell, px: u32) -> Option<ColorImage> {
        self.face.as_ref()?.picture_on_baseline(cell, &self.at, px)
    }

    /// Where the card's pictures put the face's baseline, as a share of their height from the top.
    pub fn card_baseline(&self) -> Option<f32> {
        let (units_per_em, ascent, descent) = self.face.as_ref()?.metrics(&self.at)?;
        Some(baseline_share(units_per_em, ascent, descent))
    }

    /// Changes when the face shown or its axis values change, so pictures made from it are made again.
    pub fn face_revision(&self) -> u64 {
        self.revision
    }

    /// The search's category id for `query`; none for an empty query.
    pub fn search_id(query: &str) -> Option<String> {
        let query = query.trim();
        (!query.is_empty()).then(|| format!("{SEARCH}{query}"))
    }
}

impl GlyphSource for Source {
    fn cells(&self, _family: &str, _style: &str, category: &str) -> Vec<GlyphCell> {
        self.face.as_ref().map(|face| face.cells(category)).unwrap_or_default()
    }

    fn glyph(&self, _family: &str, _style: &str, cell: GlyphCell, px: u32) -> Option<ColorImage> {
        self.face.as_ref()?.picture(cell, &self.at, px)
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn revision(&self) -> u64 {
        self.revision
    }

    fn categories(&self, _family: &str, _style: &str) -> Vec<(String, String)> {
        let Some(face) = &self.face else { return Vec::new() };
        let mut categories: Vec<(String, String)> =
            script_categories(face.scripts).map(|code| (code.to_owned(), (self.names.script)(code))).collect();
        if !face.unencoded.is_empty() {
            categories.push((UNENCODED.to_owned(), self.names.unencoded.clone()));
        }
        if let Some(id) = Source::search_id(&self.query) {
            categories.push((id, self.names.search.clone()));
        }
        categories
    }

    fn describe(&self, _family: &str, _style: &str, cell: GlyphCell) -> CellInfo {
        let mut info = CellInfo::default();
        let Some(face) = &self.face else { return info };
        info.gid = face.glyph_of(cell);
        info.name = info.gid.and_then(|id| face.name(id));
        if matches!(cell, GlyphCell::Glyph(_)) {
            info.note = Some(self.names.no_character.clone());
        }
        info
    }
}

/// How the face shown stands.
#[derive(Clone)]
enum Load {
    Loading,
    Ready(Arc<GlyphFace>),
    /// Its file can't be read, is over [`MAX_FILE_BYTES`], or is not a font.
    Unavailable,
}

/// The face shown and how far its reading is.
#[derive(Default)]
struct Shown {
    /// The face with the file it is read from, as the library read that.
    face: Option<((FaceId, Option<FileKey>), Load)>,
    /// The axis values its glyphs are drawn at.
    at: Vec<(Tag, f32)>,
    /// Counts the faces that landed, whose cells are listed anew.
    landed: u64,
    /// Counts the faces that landed and the changes of `at`, so the panel draws its pictures again.
    revision: u64,
}

/// The block value of the glyphs no character maps.
pub const EXTRA: &str = "\u{1}extra";
/// The block value of characters outside the blocks named.
pub const OTHER: &str = "\u{1}other";

/// The block `cell` is listed under: its Unicode block, [`OTHER`] or [`EXTRA`].
fn block_key(cell: GlyphCell) -> &'static str {
    match cell {
        GlyphCell::Char(c) => unicode_blocks::find_unicode_block(c).map_or(OTHER, |block| block.name()),
        _ => EXTRA,
    }
}

/// `cells` in the order the grid lists them: the characters in code point order, so each Unicode
/// block is one run, then the characters in no block, then the extra glyphs.
fn by_block(cells: &[GlyphCell]) -> Vec<GlyphCell> {
    let rank = |cell: &GlyphCell| match block_key(*cell) {
        OTHER => 1,
        EXTRA => 2,
        _ => 0,
    };
    let mut ordered = cells.to_vec();
    // A stable sort keeps code point order within each rank.
    ordered.sort_by_key(rank);
    ordered
}

/// The runs of `cells`, ordered by [`by_block`]: each block's key, first cell and count.
fn runs(cells: &[GlyphCell]) -> Vec<(&'static str, usize, usize)> {
    let mut runs: Vec<(&'static str, usize, usize)> = Vec::new();
    for (at, cell) in cells.iter().enumerate() {
        let block = block_key(*cell);
        match runs.last_mut() {
            Some((last, _, count)) if *last == block => *count += 1,
            _ => runs.push((block, at, 1)),
        }
    }
    runs
}

/// The cells of a category as the grid lists them.
#[derive(Default)]
pub struct Listed {
    /// The characters block by block, then the extra glyphs.
    pub cells: Vec<GlyphCell>,
    /// Each block's key, first cell and count, in the order of `cells`.
    pub runs: Vec<(&'static str, usize, usize)>,
}

impl Listed {
    fn new(cells: &[GlyphCell]) -> Self {
        let cells = by_block(cells);
        let runs = runs(&cells);
        Listed { cells, runs }
    }
}

/// What the cells shown were read for: the face, the category and the count of faces landed. The axis
/// values change no cell.
type CellsKey = (FaceId, String, u64);

/// What the Glyphs tab keeps between frames: the face it reads, the panel's settings, the search,
/// and the cell the copy commands act on.
pub struct Glyphs {
    shown: Arc<Mutex<Shown>>,
    loader: FaceLoader,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// The panel's category, zoom and recent glyphs, for this session.
    pub settings: GlyphsPanelSettings,
    /// The search field's text.
    pub query: String,
    /// The query the panel's category was last set from.
    pub applied: String,
    /// The cell the copy commands act on: the one last activated or whose menu was opened.
    pub target: Option<GlyphCell>,
    /// The grid's selection, by position in the cells shown. The card shows its lead.
    pub selection: Selection<usize>,
    /// Where the grid's block headings were in the last pass, in its layer.
    pub headings: Vec<Rect>,
    /// The Unicode block the grid shows; empty shows every block.
    pub block: String,
    /// The cells of the category shown, with what they were read for.
    cells: Option<(CellsKey, Arc<Listed>)>,
}

/// Whether the tab can show its grid.
pub enum Status {
    /// The face is being read.
    Loading,
    /// The face is read.
    Ready,
    /// The face can't be shown.
    Unavailable,
}

impl Glyphs {
    /// The state over `loader`'s file bytes; `wake` runs when a face has been read.
    pub fn new(loader: FaceLoader, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Glyphs {
            shown: Arc::default(),
            loader,
            wake,
            settings: GlyphsPanelSettings::default(),
            query: String::new(),
            applied: String::new(),
            target: None,
            selection: Selection::default(),
            headings: Vec::new(),
            block: String::new(),
            cells: None,
        }
    }

    /// The cells of the category shown, read again when the face or the category changes or a face
    /// lands; a new set clears the selection.
    pub fn cells_of(&mut self, source: &Source, face: FaceId) -> Arc<Listed> {
        let key = (face, self.settings.category.clone(), source.landed);
        if self.cells.as_ref().is_none_or(|(have, _)| *have != key) {
            let cells = Arc::new(Listed::new(&source.cells("", "", &key.1)));
            self.cells = Some((key, cells));
            self.selection = Selection::default();
        }
        self.cells.as_ref().map(|(_, cells)| Arc::clone(cells)).unwrap_or_default()
    }

    /// The source over `face` as `file` holds it, drawn at its own axis values with `moved`, the
    /// axes the user moved, over them; the category names are in `names`. The first ask for a face,
    /// or for another file of it, starts reading it and forgets what was read before.
    pub fn source(
        &self,
        face: &FaceRecord,
        file: Option<(&FileEntry, &ScannedFace)>,
        moved: &BTreeMap<Tag, f32>,
        names: CategoryNames,
    ) -> (Source, Status) {
        let own = file.map_or(&[][..], |(_, scanned)| scanned.variations.as_slice());
        let at = super::print::coords_of(own, moved).at;
        let load = self.load(face, file);
        let (landed, revision) = {
            let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
            if shown.at != at {
                shown.at.clone_from(&at);
                shown.revision += 1;
            }
            (shown.landed, shown.revision)
        };
        let status = match &load {
            Load::Loading => Status::Loading,
            Load::Ready(_) => Status::Ready,
            Load::Unavailable => Status::Unavailable,
        };
        let ready = !matches!(load, Load::Loading);
        let face = match load {
            Load::Ready(face) => Some(face),
            _ => None,
        };
        (Source { face, at, ready, landed, revision, query: self.query.clone(), names }, status)
    }

    fn load(&self, face: &FaceRecord, file: Option<(&FileEntry, &ScannedFace)>) -> Load {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(((id, from), load)) = &shown.face
            && *id == face.id
            && from.as_ref() == file.map(|(file, _)| &file.key)
        {
            return load.clone();
        }
        let asked = (face.id, file.map(|(file, _)| file.key.clone()));
        let Some((file, scanned)) = file.filter(|(file, _)| file.key.stamp.len <= MAX_FILE_BYTES) else {
            shown.face = Some((asked, Load::Unavailable));
            return Load::Unavailable;
        };
        shown.face = Some((asked.clone(), Load::Loading));
        let (path, index, scripts) = (file.key.path.clone(), scanned.index, face.scripts);
        let (held, loader, wake) = (Arc::clone(&self.shown), self.loader.clone(), Arc::clone(&self.wake));
        let job = move || {
            let read = loader.bytes(&path).and_then(|bytes| GlyphFace::read(bytes, index, scripts));
            let load = read.map_or(Load::Unavailable, |face| Load::Ready(Arc::new(face)));
            let mut shown = held.lock().unwrap_or_else(PoisonError::into_inner);
            // A face or a file asked for since then keeps its place.
            if shown.face.as_ref().is_some_and(|(have, _)| *have == asked) {
                shown.face = Some((asked, load));
                shown.landed += 1;
                shown.revision += 1;
            }
            drop(shown);
            wake();
        };
        if std::thread::Builder::new().name("face-glyphs".to_owned()).spawn(job).is_err() {
            shown.face = None;
            return Load::Unavailable;
        }
        Load::Loading
    }
}

/// What a copy command puts on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyWhat {
    /// The character itself.
    Character,
    /// Its code point, as "U+0026".
    CodePoint,
    /// An HTML character reference: the named one for the few common characters, else hexadecimal.
    HtmlEntity,
}

/// The characters whose HTML reference is a name.
const NAMED_ENTITIES: &[(char, &str)] = &[
    ('&', "amp"),
    ('<', "lt"),
    ('>', "gt"),
    ('"', "quot"),
    ('\u{a0}', "nbsp"),
    ('©', "copy"),
    ('®', "reg"),
    ('™', "trade"),
    ('€', "euro"),
    ('£', "pound"),
    ('¥', "yen"),
    ('§', "sect"),
    ('°', "deg"),
    ('±', "plusmn"),
    ('×', "times"),
    ('÷', "divide"),
    ('–', "ndash"),
    ('—', "mdash"),
    ('…', "hellip"),
    ('«', "laquo"),
    ('»', "raquo"),
];

/// The HTML character reference of `c`.
fn html_entity(c: char) -> String {
    match NAMED_ENTITIES.iter().find(|(have, _)| *have == c) {
        Some((_, name)) => format!("&{name};"),
        None => format!("&#x{:X};", u32::from(c)),
    }
}

/// The text a copy of `cell` puts on the clipboard; none for a glyph no character maps.
pub fn copy_text(cell: GlyphCell, what: CopyWhat) -> Option<String> {
    let GlyphCell::Char(c) = cell else { return None };
    Some(match what {
        CopyWhat::Character => c.to_string(),
        CopyWhat::CodePoint => format!("U+{:04X}", u32::from(c)),
        CopyWhat::HtmlEntity => html_entity(c),
    })
}

/// Puts `text` on the clipboard and says so in a polite live region.
pub fn copy(ctx: &Context, words: &LibraryWords, text: &str) {
    ClipboardHandle::of(ctx).put(&[ClipItem::Text(text.into())]);
    announce(ctx, words.glyphs_copied.fill(&[("text", text)]).to_string(), Politeness::Polite);
}

/// A glyph outline flattened to line segments, in font units with y up.
#[derive(Default)]
struct Flattened {
    edges: Vec<((f32, f32), (f32, f32))>,
    start: (f32, f32),
    at: (f32, f32),
}

/// The most segments one glyph may flatten to; a hostile outline stops growing there.
const MAX_EDGES: usize = 100_000;
/// The segments each curve is flattened to.
const CURVE_STEPS: usize = 12;

impl Flattened {
    fn line(&mut self, to: (f32, f32)) {
        if self.edges.len() < MAX_EDGES {
            self.edges.push((self.at, to));
        }
        self.at = to;
    }

    fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let mut points = self.edges.iter().flat_map(|(a, b)| [*a, *b]);
        let first = points.next()?;
        Some(points.fold((first.0, first.1, first.0, first.1), |(x0, y0, x1, y1), (x, y)| (x0.min(x), y0.min(y), x1.max(x), y1.max(y))))
    }
}

impl GlyphPen for Flattened {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = (x, y);
        self.start = self.at;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.line((x, y));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p0 = self.at;
        for i in 1..=CURVE_STEPS {
            let t = i as f32 / CURVE_STEPS as f32;
            let u = 1.0 - t;
            let (a, b, c) = (u * u, 2.0 * u * t, t * t);
            self.line((a * p0.0 + b * x1 + c * x, a * p0.1 + b * y1 + c * y));
        }
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p0 = self.at;
        for i in 1..=CURVE_STEPS {
            let t = i as f32 / CURVE_STEPS as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line((a * p0.0 + b * x1 + c * x2 + d * x, a * p0.1 + b * y1 + c * y2 + d * y));
        }
    }

    fn close(&mut self) {
        let start = self.start;
        if self.at != start {
            self.line(start);
        }
    }
}

/// The share of the picture the em takes.
const EM_SHARE: f32 = 0.75;
/// The share of the picture's width a glyph may take before it is drawn smaller.
const WIDTH_SHARE: f32 = 0.96;

/// `outline` drawn into a `side`-pixel square: the em at [`EM_SHARE`] of it (less when the font's
/// line is taller), the font's line centred vertically on a shared baseline, the ink centred
/// horizontally.
fn draw(outline: &Flattened, units_per_em: f32, ascent: f32, descent: f32, side: usize) -> ColorImage {
    let px = side as f32;
    let line = (ascent - descent).max(units_per_em);
    let mut scale = (EM_SHARE * px / units_per_em).min(px / line);
    let Some((x0, _, x1, _)) = outline.bounds() else { return ColorImage::filled([side, side], Color32::TRANSPARENT) };
    if (x1 - x0) * scale > WIDTH_SHARE * px {
        scale = WIDTH_SHARE * px / (x1 - x0);
    }
    let baseline = (px - (ascent - descent) * scale) / 2.0 + ascent * scale;
    let dx = (px - (x1 - x0) * scale) / 2.0 - x0 * scale;
    let mut coverage = Coverage::new(side, side);
    for &((ax, ay), (bx, by)) in &outline.edges {
        coverage.line((ax * scale + dx, baseline - ay * scale), (bx * scale + dx, baseline - by * scale));
    }
    coverage.image()
}

/// The scale of a face's em in a picture `px` high, per pixel, and where its baseline sits from the
/// top: the em at [`EM_SHARE`] of the picture (less when the font's line is taller), the line
/// centred.
fn baseline_scale(units_per_em: f32, ascent: f32, descent: f32, px: f32) -> (f32, f32) {
    let line = (ascent - descent).max(units_per_em);
    let scale = (EM_SHARE * px / units_per_em).min(px / line);
    (scale, (px - (ascent - descent) * scale) / 2.0 + ascent * scale)
}

/// Where [`draw_on_baseline`] puts a face's baseline, as a share of the picture's height from the top.
fn baseline_share(units_per_em: f32, ascent: f32, descent: f32) -> f32 {
    baseline_scale(units_per_em, ascent, descent, 1.0).1
}

/// `outline` drawn into a `side`-pixel square on the face's baseline at [`baseline_share`] of the
/// height, the ink centred horizontally; a glyph too wide for the square is drawn smaller, still
/// standing on the baseline.
fn draw_on_baseline(outline: &Flattened, units_per_em: f32, ascent: f32, descent: f32, side: usize) -> ColorImage {
    let px = side as f32;
    let (mut scale, baseline) = baseline_scale(units_per_em, ascent, descent, px);
    let Some((x0, _, x1, _)) = outline.bounds() else { return ColorImage::filled([side, side], Color32::TRANSPARENT) };
    if (x1 - x0) * scale > WIDTH_SHARE * px {
        scale = WIDTH_SHARE * px / (x1 - x0);
    }
    let dx = (px - (x1 - x0) * scale) / 2.0 - x0 * scale;
    let mut coverage = Coverage::new(side, side);
    for &((ax, ay), (bx, by)) in &outline.edges {
        coverage.line((ax * scale + dx, baseline - ay * scale), (bx * scale + dx, baseline - by * scale));
    }
    coverage.image()
}

/// Signed-area coverage of a filled outline: each edge adds the area it sweeps to the cells it
/// crosses, and a running sum along the rows gives each pixel's coverage. Overlapping contours
/// that wind the same way add up and are capped at full, so the fill is nonzero.
struct Coverage {
    width: usize,
    height: usize,
    /// One cell per pixel, and room after the last row for an edge on the right border.
    area: Vec<f32>,
}

impl Coverage {
    fn new(width: usize, height: usize) -> Self {
        Coverage { width, height, area: vec![0.0; width * height + 2] }
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32)) {
        if from.1 == to.1 || !(from.0.is_finite() && from.1.is_finite() && to.0.is_finite() && to.1.is_finite()) {
            return;
        }
        let (dir, p0, p1) = if from.1 < to.1 { (1.0, from, to) } else { (-1.0, to, from) };
        let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
        let right = self.width as f32 - 1e-3;
        let top = p0.1.max(0.0);
        let mut x = p0.0 + (top - p0.1) * dxdy;
        let end = p1.1.min(self.height as f32);
        let mut row = top as usize;
        while (row as f32) < end {
            let dy = ((row + 1) as f32).min(p1.1) - (row as f32).max(p0.1);
            let next = x + dxdy * dy;
            let d = dy * dir;
            let (left, far) = if x < next { (x, next) } else { (next, x) };
            let (left, far) = (left.clamp(0.0, right), far.clamp(0.0, right));
            let start = row * self.width;
            let floor = left.floor();
            let (first, last) = (floor as usize, far.ceil() as usize);
            if last <= first + 1 {
                let mid = (left + far) / 2.0 - floor;
                self.area[start + first] += d - d * mid;
                self.area[start + first + 1] += d * mid;
            } else {
                let s = 1.0 / (far - left);
                let first_part = left - floor;
                let a0 = 0.5 * s * (1.0 - first_part) * (1.0 - first_part);
                let last_part = far - far.ceil() + 1.0;
                let am = 0.5 * s * last_part * last_part;
                self.area[start + first] += d * a0;
                if last == first + 2 {
                    self.area[start + first + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - first_part);
                    self.area[start + first + 1] += d * (a1 - a0);
                    for cell in first + 2..last - 1 {
                        self.area[start + cell] += d * s;
                    }
                    let a2 = a1 + (last - first - 3) as f32 * s;
                    self.area[start + last - 1] += d * (1.0 - a2 - am);
                }
                self.area[start + last] += d * am;
            }
            x = next;
            row += 1;
        }
    }

    /// White with the coverage in the alpha channel.
    fn image(&self) -> ColorImage {
        let mut sum = 0.0f32;
        let pixels = self.area[..self.width * self.height]
            .iter()
            .map(|area| {
                sum += area;
                // design: allow(a coverage mask, not a colour: the glyph panel tints it with the theme's ink)
                Color32::WHITE.gamma_multiply_u8((sum.abs().min(1.0) * 255.0).round() as u8)
            })
            .collect();
        ColorImage::new([self.width, self.height], pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lowest inked row of `image`.
    fn ink_bottom(image: &ColorImage) -> Option<usize> {
        (0..image.size[1]).rev().find(|row| (0..image.size[0]).any(|x| image.pixels[row * image.size[0] + x].a() > 127))
    }

    /// A box standing on the baseline, `width` units wide and `height` high.
    fn standing_box(width: f32, height: f32) -> Flattened {
        let mut pen = Flattened::default();
        pen.move_to(0.0, 0.0);
        pen.line_to(width, 0.0);
        pen.line_to(width, height);
        pen.line_to(0.0, height);
        pen.close();
        pen
    }

    /// The card's line is drawn at `baseline_share` of the picture: a glyph standing on the
    /// baseline ends there, a narrow one and one too wide for the picture alike, in fonts of
    /// different metrics.
    #[test]
    fn a_glyph_on_the_baseline_ends_at_the_card_line() {
        let side = 200;
        for (upem, ascent, descent) in [(1000.0, 800.0, -200.0), (2048.0, 1900.0, -500.0), (1000.0, 1100.0, -400.0)] {
            let line = (baseline_share(upem, ascent, descent) * side as f32).round() as usize;
            for width in [300.0, 6000.0] {
                let image = draw_on_baseline(&standing_box(width, 500.0), upem, ascent, descent, side);
                let bottom = ink_bottom(&image).expect("the box draws");
                assert!(bottom + 1 == line || bottom == line, "box {width} wide ends at row {bottom}, line at {line}");
            }
        }
    }

    /// A square from (2, 2) to (6, 6) in a 8-pixel picture covers its inside fully and nothing
    /// outside, whichever way it winds.
    #[test]
    fn a_square_is_covered_inside_and_not_outside() {
        for clockwise in [false, true] {
            let mut coverage = Coverage::new(8, 8);
            let mut corners = [(2.0, 2.0), (6.0, 2.0), (6.0, 6.0), (2.0, 6.0)];
            if clockwise {
                corners.reverse();
            }
            for at in 0..4 {
                coverage.line(corners[at], corners[(at + 1) % 4]);
            }
            let image = coverage.image();
            let alpha = |x: usize, y: usize| image.pixels[y * 8 + x].a();
            assert_eq!(alpha(3, 3), 255, "inside");
            assert_eq!(alpha(1, 3), 0, "left of it");
            assert_eq!(alpha(7, 3), 0, "right of it");
            assert_eq!(alpha(3, 7), 0, "below it");
        }
    }
}
