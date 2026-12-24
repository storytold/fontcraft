//! What a face's data says about its look: class, scripts, contrast, x-height, and the automatic
//! tags derived from them. Pure functions over font bytes; nothing here touches the disk.

use serde::{Deserialize, Serialize};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::raw::types::Tag;
use skrifa::{FontRef, MetadataProvider};

use crate::coverage::Coverage;
use crate::face::{FaceFlags, ScannedFace};

/// The design class of a face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Class {
    /// Serif, bracketed or not.
    Serif,
    /// Slab serif.
    Slab,
    /// Sans serif.
    Sans,
    /// Formal or connected script.
    Script,
    /// Monospaced.
    Mono,
    /// Handwriting, marker, brush.
    Handwritten,
    /// Blackletter (fraktur, textura).
    Blackletter,
    /// Decorative, ornamental or symbol faces.
    Decorative,
}

/// What kind of font a family is, for browsing: one per family. Text faces get theirs from their
/// [`Class`]; the others are symbols, maths or emoji. The order is the order groups show in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Category {
    /// Sans serif.
    Sans,
    /// Serif, bracketed or not.
    Serif,
    /// Slab serif.
    Slab,
    /// Monospaced.
    Mono,
    /// Formal script and handwriting.
    ScriptHandwriting,
    /// Decorative and blackletter faces.
    Display,
    /// Symbols, icons and dingbats.
    Symbols,
    /// Maths faces.
    Maths,
    /// Emoji.
    Emoji,
    /// Unclassified: text faces with nothing that tells their kind, and faces not read yet.
    #[default]
    Other,
}

impl Category {
    /// Every category, in group order.
    pub const ALL: [Category; 10] = [
        Category::Sans,
        Category::Serif,
        Category::Slab,
        Category::Mono,
        Category::ScriptHandwriting,
        Category::Display,
        Category::Symbols,
        Category::Maths,
        Category::Emoji,
        Category::Other,
    ];

    /// The name settings files and smart-filter rules use.
    pub fn id(self) -> &'static str {
        match self {
            Category::Sans => "sans",
            Category::Serif => "serif",
            Category::Slab => "slab",
            Category::Mono => "mono",
            Category::ScriptHandwriting => "script",
            Category::Display => "display",
            Category::Symbols => "symbols",
            Category::Maths => "maths",
            Category::Emoji => "emoji",
            Category::Other => "other",
        }
    }

    /// The category with [`Category::id`] `id` (any case).
    pub fn from_id(id: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.id().eq_ignore_ascii_case(id.trim()))
    }

    /// Symbols, maths and emoji: the fonts that are not for setting text, which a view can hide.
    pub fn is_text(self) -> bool {
        !matches!(self, Category::Symbols | Category::Maths | Category::Emoji)
    }

    /// The English words search matches against; empty for [`Category::Other`].
    pub fn search_words(self) -> &'static str {
        match self {
            Category::Sans => "sans",
            Category::Serif => "serif",
            Category::Slab => "slab",
            Category::Mono => "mono",
            Category::ScriptHandwriting => "script handwriting",
            Category::Display => "display",
            Category::Symbols => "symbols icons",
            Category::Maths => "maths",
            Category::Emoji => "emoji",
            Category::Other => "",
        }
    }

    fn of_class(class: Option<Class>) -> Category {
        match class {
            Some(Class::Sans) => Category::Sans,
            Some(Class::Serif) => Category::Serif,
            Some(Class::Slab) => Category::Slab,
            Some(Class::Mono) => Category::Mono,
            Some(Class::Script | Class::Handwritten) => Category::ScriptHandwriting,
            Some(Class::Decorative | Class::Blackletter) => Category::Display,
            None => Category::Other,
        }
    }
}

/// What [`analyze`] found out about one face.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Traits {
    /// The design class, when the tables or the family name state one.
    pub class: Option<Class>,
    /// The kind of font ([`Category`]).
    pub category: Category,
    /// The script the face is mainly for, one `SCRIPT_*` bit; 0 when it maps no script's
    /// characters. Japanese faces have [`SCRIPT_HIRAGANA`], Chinese ones [`SCRIPT_HAN`] and Korean
    /// ones [`SCRIPT_HANGUL`].
    pub primary_script: u128,
    /// The automatic tags of the face, a set of `TAG_*` bits.
    pub auto_tags: u32,
    /// The scripts the face covers, a set of `SCRIPT_*` bits.
    pub scripts: u128,
    /// Thickest over thinnest stroke of the letter `o` (about 1 for monoline, 3 and more for
    /// high contrast), or the value a PANOSE contrast digit stands for; `None` when unknown.
    pub contrast: Option<f32>,
    /// The x-height over the em; `None` when unknown.
    pub x_height: Option<f32>,
    /// Width over normal width: 1.0 is normal.
    pub width_ratio: f32,
    /// 1 to 1000; 400 is regular.
    pub weight: u16,
    /// Italic or oblique.
    pub italic: bool,
    /// The font has variation axes.
    pub variable: bool,
    /// The font has glyphs that draw in colour (COLR, sbix or CBDT); SVG glyphs do not count, as
    /// they are not drawn.
    pub colour: bool,
    /// A short sample made only of characters the face maps, separated by spaces; empty when the
    /// face has Latin letters, which a sample text can use.
    pub own_sample: String,
    /// The characters the face maps.
    pub coverage: Coverage,
}

macro_rules! bits {
    ($ty:ty; $($(#[$doc:meta])* $name:ident = $n:expr, $label:expr;)*) => {
        $($(#[$doc])* pub const $name: $ty = 1 << $n;)*
    };
}

bits! { u32;
    /// Serif class.
    TAG_SERIF = 0, "serif";
    /// Slab serif class.
    TAG_SLAB = 1, "slab";
    /// Sans serif class.
    TAG_SANS = 2, "sans";
    /// Script class.
    TAG_SCRIPT = 3, "script";
    /// Monospaced class.
    TAG_MONO = 4, "mono";
    /// Handwritten class.
    TAG_HANDWRITTEN = 5, "handwritten";
    /// Blackletter class.
    TAG_BLACKLETTER = 6, "blackletter";
    /// Decorative class.
    TAG_DECORATIVE = 7, "decorative";
    /// A variable font.
    TAG_VARIABLE = 8, "variable";
    /// An italic or oblique face.
    TAG_ITALIC = 9, "italic";
    /// Weight under 350 at regular width.
    TAG_LIGHT = 10, "light";
    /// Weight from 550.
    TAG_HEAVY = 11, "heavy";
    /// Under 87.5% of normal width.
    TAG_CONDENSED = 12, "condensed";
    /// Over 112.5% of normal width.
    TAG_WIDE = 13, "wide";
    /// Stroke contrast from 3.0.
    TAG_HIGH_CONTRAST = 14, "high contrast";
    /// Stroke contrast under 1.5.
    TAG_MONOLINE = 15, "monoline";
    /// X-height from 0.52 em.
    TAG_BIG_X_HEIGHT = 16, "big x-height";
    /// X-height under 0.45 em.
    TAG_SMALL_X_HEIGHT = 17, "small x-height";
    /// Colour glyphs that draw in colour.
    TAG_COLOUR = 18, "colour";
}

/// Every automatic tag with the English name search matches against, in bit order.
pub fn tag_names() -> &'static [(u32, &'static str)] {
    &[
        (TAG_SERIF, "serif"),
        (TAG_SLAB, "slab"),
        (TAG_SANS, "sans"),
        (TAG_SCRIPT, "script"),
        (TAG_MONO, "mono"),
        (TAG_HANDWRITTEN, "handwritten"),
        (TAG_BLACKLETTER, "blackletter"),
        (TAG_DECORATIVE, "decorative"),
        (TAG_VARIABLE, "variable"),
        (TAG_ITALIC, "italic"),
        (TAG_LIGHT, "light"),
        (TAG_HEAVY, "heavy"),
        (TAG_CONDENSED, "condensed"),
        (TAG_WIDE, "wide"),
        (TAG_HIGH_CONTRAST, "high contrast"),
        (TAG_MONOLINE, "monoline"),
        (TAG_BIG_X_HEIGHT, "big x-height"),
        (TAG_SMALL_X_HEIGHT, "small x-height"),
        (TAG_COLOUR, "colour"),
    ]
}

/// A script a face can cover: its ISO 15924 code, the bit in a script set, the characters
/// that all have to be mapped in the `cmap`, and the blocks whose mapped characters count towards
/// it when the face's main script is decided.
struct ScriptProbe {
    code: &'static str,
    /// The constant's name, `SCRIPT_` and the script's English name: what search accepts besides the code.
    constant: &'static str,
    bit: u128,
    chars: &'static [u32],
    blocks: &'static [(u32, u32)],
}

/// The first code point of an Indic block; every block has the letter KA and vowel sign AA at the
/// same offsets.
const INDIC_KA: u32 = 0x15;
const INDIC_AA: u32 = 0x3E;

const fn indic(block: u32) -> [u32; 2] {
    [block + INDIC_KA, block + INDIC_AA]
}

macro_rules! scripts {
    ($($bit_name:ident = $n:expr, $code:expr, $chars:expr, $blocks:expr;)*) => {
        $(
            #[doc = concat!("The script set bit of ISO 15924 `", $code, "`.")]
            pub const $bit_name: u128 = 1 << $n;
        )*
        const PROBES: &[ScriptProbe] = &[$(ScriptProbe { code: $code, constant: stringify!($bit_name), bit: $bit_name, chars: &$chars, blocks: &$blocks }),*];
    };
}

scripts! {
    SCRIPT_LATIN = 0, "Latn", [0x41, 0x5A, 0x61, 0x7A, 0x45, 0x65], [(0x41, 0x5A), (0x61, 0x7A), (0xC0, 0x24F), (0x1E00, 0x1EFF)];
    SCRIPT_GREEK = 1, "Grek", [0x3B1, 0x3B2, 0x3B3, 0x391, 0x392, 0x393], [(0x370, 0x3FF), (0x1F00, 0x1FFF)];
    SCRIPT_CYRILLIC = 2, "Cyrl", [0x430, 0x431, 0x432, 0x410, 0x411, 0x412], [(0x400, 0x52F), (0x1C80, 0x1C8F), (0x2DE0, 0x2DFF), (0xA640, 0xA69F)];
    SCRIPT_ARMENIAN = 3, "Armn", [0x531, 0x561, 0x562], [(0x530, 0x58F)];
    SCRIPT_GEORGIAN = 4, "Geor", [0x10D0, 0x10D1, 0x10D2], [(0x10A0, 0x10FF), (0x1C90, 0x1CBF), (0x2D00, 0x2D2F)];
    SCRIPT_HEBREW = 5, "Hebr", [0x5D0, 0x5D1, 0x5D2], [(0x590, 0x5FF), (0xFB1D, 0xFB4F)];
    SCRIPT_ARABIC = 6, "Arab", [0x627, 0x628, 0x62A], [(0x600, 0x6FF), (0x750, 0x77F), (0x8A0, 0x8FF), (0xFB50, 0xFDFF), (0xFE70, 0xFEFF)];
    SCRIPT_DEVANAGARI = 7, "Deva", indic(0x0900), [(0x900, 0x97F)];
    SCRIPT_BENGALI = 8, "Beng", indic(0x0980), [(0x980, 0x9FF)];
    SCRIPT_GURMUKHI = 9, "Guru", indic(0x0A00), [(0xA00, 0xA7F)];
    SCRIPT_GUJARATI = 10, "Gujr", indic(0x0A80), [(0xA80, 0xAFF)];
    SCRIPT_ODIA = 11, "Orya", indic(0x0B00), [(0xB00, 0xB7F)];
    SCRIPT_TAMIL = 12, "Taml", indic(0x0B80), [(0xB80, 0xBFF)];
    SCRIPT_TELUGU = 13, "Telu", indic(0x0C00), [(0xC00, 0xC7F)];
    SCRIPT_KANNADA = 14, "Knda", indic(0x0C80), [(0xC80, 0xCFF)];
    SCRIPT_MALAYALAM = 15, "Mlym", indic(0x0D00), [(0xD00, 0xD7F)];
    SCRIPT_THAI = 16, "Thai", [0x0E01, 0x0E32], [(0xE00, 0xE7F)];
    SCRIPT_LAO = 17, "Laoo", [0x0E81, 0x0EB2], [(0xE80, 0xEFF)];
    SCRIPT_TIBETAN = 18, "Tibt", [0x0F40, 0x0F41, 0x0F42], [(0xF00, 0xFFF)];
    SCRIPT_MYANMAR = 19, "Mymr", [0x1000, 0x1001, 0x102C], [(0x1000, 0x109F)];
    SCRIPT_KHMER = 20, "Khmr", [0x1780, 0x1781, 0x17B6], [(0x1780, 0x17FF)];
    SCRIPT_SINHALA = 21, "Sinh", [0x0D9A, 0x0DAF, 0x0DCF], [(0xD80, 0xDFF)];
    SCRIPT_ETHIOPIC = 22, "Ethi", [0x1200, 0x1201, 0x1208], [(0x1200, 0x139F), (0x2D80, 0x2DDF)];
    SCRIPT_HANGUL = 23, "Hang", [0xD55C, 0xAE00, 0xAC00], [(0x1100, 0x11FF), (0x3130, 0x318F), (0xAC00, 0xD7AF)];
    SCRIPT_HIRAGANA = 24, "Hira", [0x3042, 0x3044, 0x3046], [(0x3040, 0x309F)];
    SCRIPT_KATAKANA = 25, "Kana", [0x30A2, 0x30A4, 0x30A6], [(0x30A0, 0x30FF), (0x31F0, 0x31FF), (0xFF66, 0xFF9F)];
    SCRIPT_HAN = 26, "Hani", [0x4E2D, 0x56FD, 0x65E5], [(0x2E80, 0x2FDF), (0x3400, 0x4DBF), (0x4E00, 0x9FFF), (0xF900, 0xFAFF), (0x20000, 0x323AF)];
    SCRIPT_SYMBOLS = 27, "Zsym", [0x2192, 0x2605, 0x2713], [(0x2190, 0x21FF), (0x2300, 0x23FF), (0x25A0, 0x25FF), (0x2600, 0x27BF), (0x2B00, 0x2BFF)];
    SCRIPT_MATH = 28, "Zmth", [0x2211, 0x222B, 0x2264, 0x2260], [(0x2200, 0x22FF), (0x27C0, 0x27EF), (0x2980, 0x2AFF), (0x1D400, 0x1D7FF)];
    SCRIPT_EMOJI = 29, "Zsye", [0x1F600, 0x1F44D, 0x2764], [(0x1F300, 0x1FAFF)];
}

/// How many scripts a script set can hold.
const SCRIPTS: usize = PROBES.len();

/// The scripts that are not writing systems: symbols, maths and emoji.
const NON_TEXT_SCRIPTS: u128 = SCRIPT_SYMBOLS | SCRIPT_MATH | SCRIPT_EMOJI;

/// The scripts of Chinese, Japanese and Korean text.
const CJK_SCRIPTS: u128 = SCRIPT_HAN | SCRIPT_HIRAGANA | SCRIPT_KATAKANA | SCRIPT_HANGUL;

/// The ISO 15924 code and bit of every script a script set can hold, in bit order.
pub fn script_codes() -> impl Iterator<Item = (&'static str, u128)> {
    PROBES.iter().map(|p| (p.code, p.bit))
}

/// The ISO 15924 code of the script `word` names: its code (`Arab`) or its English name
/// (`arabic`, `devanagari`, `han`), in any case. `None` for a script a script set doesn't hold.
pub fn script_code_of(word: &str) -> Option<&'static str> {
    let word = word.trim();
    PROBES
        .iter()
        .find(|p| p.code.eq_ignore_ascii_case(word) || p.constant.strip_prefix("SCRIPT_").is_some_and(|name| name.eq_ignore_ascii_case(word)))
        .map(|p| p.code)
}

/// Name fragments (lowercase) that mark a blackletter face; the tables have no class for it.
const BLACKLETTER: [&str; 7] = ["fraktur", "blackletter", "black letter", "textura", "old english", "schwabacher", "rotunda"];

/// Words (lowercase) of CJK family names that name serif styles (Mincho, Song, Ming, Batang,
/// Myeongjo) and sans styles (Gothic, Hei, Dotum, Gulim); a face's tables rarely say.
const CJK_SERIF: [&str; 6] = ["mincho", "song", "ming", "batang", "myungjo", "myeongjo"];
const CJK_SANS: [&str; 4] = ["gothic", "hei", "dotum", "gulim"];

/// The class of a face from its OS/2 `sFamilyClass` (high byte: the IBM class), the PANOSE
/// digits, the fixed-pitch flag and, last, the family name. `cjk`: the face covers Chinese,
/// Japanese or Korean, so CJK style names count before the tables.
fn classify(family: &str, family_class: i16, panose: [u8; 10], fixed_pitch: bool, cjk: bool) -> Option<Class> {
    let name = family.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    // Whole words of the name, so "Encode Sans" isn't read as a "code" font.
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // PANOSE Latin Text proportion 9 is monospaced.
    if fixed_pitch || (panose[0] == 2 && panose[3] == 9) {
        return Some(Class::Mono);
    }
    if has(&BLACKLETTER) {
        return Some(Class::Blackletter);
    }
    if cjk {
        // Words contain the style name, as in "STSong" or "Microsoft JhengHei".
        let named = |styles: &[&str]| words.iter().any(|w| styles.iter().any(|s| w.contains(s)));
        if named(&CJK_SERIF) {
            return Some(Class::Serif);
        }
        if named(&CJK_SANS) {
            return Some(Class::Sans);
        }
    }
    // PANOSE family kind: 3 Latin Hand Written, 4 Latin Decoratives. 5, Latin Symbol, makes a
    // symbol face, not a class ([`categorize`]).
    match panose[0] {
        3 => return Some(if family_class >> 8 == 10 { Class::Script } else { Class::Handwritten }),
        4 => return Some(Class::Decorative),
        _ => {}
    }
    match family_class >> 8 {
        // 4 is Clarendon: bracketed serifs (Georgia), not slabs. 12, Symbolic, is no class
        // either.
        1..=4 | 7 => return Some(Class::Serif),
        5 => return Some(Class::Slab),
        8 => return Some(Class::Sans),
        9 => return Some(Class::Decorative),
        10 => return Some(if has(&["hand", "marker", "brush", "pen", "chalk"]) { Class::Handwritten } else { Class::Script }),
        _ => {}
    }
    // PANOSE Latin Text serif style: 11-15 are sans (normal, obtuse, perpendicular, flared,
    // rounded); square (6) is a slab; the rest, the square coves (bracketed serifs, as Georgia's)
    // included, are serifs.
    if panose[0] == 2 {
        match panose[1] {
            11..=15 => return Some(Class::Sans),
            6 => return Some(Class::Slab),
            2..=10 => return Some(Class::Serif),
            _ => {}
        }
    }
    // Last, the name.
    if words.iter().any(|w| matches!(*w, "mono" | "monospace" | "monospaced" | "code" | "courier") || w.starts_with("consol")) {
        Some(Class::Mono)
    } else if has(&["slab"]) {
        Some(Class::Slab)
    } else if has(&["sans", "grotesk", "grotesque", "gothic"]) {
        Some(Class::Sans)
    } else if has(&["serif", "roman", "garamond", "times", "bodoni", "baskerville", "caslon"]) {
        Some(Class::Serif)
    } else if has(&["hand", "marker", "brush", "chalk"]) {
        Some(Class::Handwritten)
    } else if has(&["script"]) {
        Some(Class::Script)
    } else {
        None
    }
}

/// A box in font units: left, bottom, right, top.
type Box2 = [f32; 4];

/// The box of each contour of an outline: its on-curve points and the extremes of its curves.
#[derive(Default)]
struct ContourBoxes {
    boxes: Vec<Box2>,
    at: (f32, f32),
}

impl ContourBoxes {
    fn add(&mut self, (x, y): (f32, f32)) {
        if let Some(b) = self.boxes.last_mut() {
            *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    }

    /// Adds the points of the curve from the current point through `controls` to `to` where either coordinate turns.
    fn add_curve(&mut self, controls: &[(f32, f32)], to: (f32, f32)) {
        let mut points = vec![self.at];
        points.extend_from_slice(controls);
        points.push(to);
        let axis = |pick: fn(&(f32, f32)) -> f32| points.iter().map(pick).collect::<Vec<f32>>();
        let (xs, ys) = (axis(|p| p.0), axis(|p| p.1));
        for t in turns(&xs).into_iter().chain(turns(&ys)) {
            self.add((bezier(&xs, t), bezier(&ys, t)));
        }
        self.add(to);
        self.at = to;
    }
}

/// The value at `t` of the Bézier curve with the coordinates `c` (three for a quadratic, four for a cubic).
fn bezier(c: &[f32], t: f32) -> f32 {
    let u = 1.0 - t;
    match c {
        [a, b, d] => u * u * a + 2.0 * u * t * b + t * t * d,
        [a, b, d, e] => u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * d + t * t * t * e,
        _ => 0.0,
    }
}

/// The parameters inside (0, 1) where the Bézier coordinate `c` stops rising or falling.
fn turns(c: &[f32]) -> Vec<f32> {
    let inside = |t: &f32| *t > 0.0 && *t < 1.0;
    match c {
        [a, b, d] => {
            let denominator = a - 2.0 * b + d;
            if denominator == 0.0 { Vec::new() } else { [(a - b) / denominator].into_iter().filter(inside).collect() }
        }
        [a, b, d, e] => {
            // The derivative over 3: qa t² + qb t + qc.
            let (qa, qb, qc) = (-a + 3.0 * b - 3.0 * d + e, 2.0 * (a - 2.0 * b + d), b - a);
            let roots = if qa.abs() < f32::EPSILON {
                if qb == 0.0 { Vec::new() } else { vec![-qc / qb] }
            } else {
                let discriminant = qb * qb - 4.0 * qa * qc;
                if discriminant < 0.0 {
                    Vec::new()
                } else {
                    let root = discriminant.sqrt();
                    vec![(-qb + root) / (2.0 * qa), (-qb - root) / (2.0 * qa)]
                }
            };
            roots.into_iter().filter(inside).collect()
        }
        _ => Vec::new(),
    }
}

impl OutlinePen for ContourBoxes {
    fn move_to(&mut self, x: f32, y: f32) {
        self.boxes.push([x, y, x, y]);
        self.at = (x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.add((x, y));
        self.at = (x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.add_curve(&[(cx0, cy0)], (x, y));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.add_curve(&[(cx0, cy0), (cx1, cy1)], (x, y));
    }

    fn close(&mut self) {}
}

/// The thickest stroke of a ring over its thinnest, from the outer contour's box and the largest box inside it: the
/// widest of the four clearances between them (left, right, top and bottom) over the narrowest, so a counter set off
/// center counts. `None` without an inner contour or with a stroke of no thickness.
fn stroke_ratio(boxes: &[Box2]) -> Option<f32> {
    let area = |b: &Box2| (b[2] - b[0]) * (b[3] - b[1]);
    let outer = boxes.iter().copied().max_by(|a, b| area(a).total_cmp(&area(b)))?;
    let inside = |b: &&Box2| **b != outer && b[0] > outer[0] && b[1] > outer[1] && b[2] < outer[2] && b[3] < outer[3];
    let inner = boxes.iter().filter(inside).max_by(|a, b| area(a).total_cmp(&area(b)))?;
    let clearances = [inner[0] - outer[0], outer[2] - inner[2], inner[1] - outer[1], outer[3] - inner[3]];
    let thin = clearances.iter().copied().fold(f32::INFINITY, f32::min);
    let thick = clearances.iter().copied().fold(0.0, f32::max);
    (thin > 0.0).then_some(thick / thin)
}

/// The contrast a PANOSE contrast digit states for a Latin text face: 2 to 4 low, 5 to 7 medium, 8 and 9 high,
/// as a ratio inside the matching tag band.
fn panose_contrast(panose: [u8; 10]) -> Option<f32> {
    if panose[0] != 2 {
        return None;
    }
    match panose[4] {
        2..=4 => Some(1.0),
        5..=7 => Some(2.0),
        8 | 9 => Some(3.5),
        _ => None,
    }
}

/// The scripts whose key characters the `cmap` maps, as a script set.
fn read_scripts(font: &FontRef<'_>) -> u128 {
    let map = font.charmap();
    let mapped = |c: u32| char::from_u32(c).is_some_and(|c| map.map(c).is_some());
    PROBES.iter().filter(|p| p.chars.iter().copied().all(mapped)).fold(0, |set, p| set | p.bit)
}

/// What one pass over a face's `cmap` counts: mapped characters by script and by kind.
#[derive(Clone, Debug, Default, PartialEq)]
struct CmapCounts {
    /// Mapped characters in each script's blocks, by script bit number.
    scripts: [u32; SCRIPTS],
    /// Every mapped character.
    mapped: u32,
    /// Mapped characters outside ASCII.
    non_ascii: u32,
    /// Private use characters.
    private: u32,
    /// Mathematical alphanumeric symbols (U+1D400–1D7FF).
    math_letters: u32,
    /// Emoji and pictographs (U+1F300–1FAFF, U+2600–27BF).
    emoji: u32,
    /// Letters of any script (Unicode Alphabetic).
    letters: u32,
    /// The mapped code points.
    coverage: Coverage,
}

/// Every probe's blocks as (first, last, script bit number), by first code point.
fn blocks() -> &'static [(u32, u32, usize)] {
    static BLOCKS: std::sync::OnceLock<Vec<(u32, u32, usize)>> = std::sync::OnceLock::new();
    BLOCKS.get_or_init(|| {
        let mut all: Vec<(u32, u32, usize)> =
            PROBES.iter().enumerate().flat_map(|(n, p)| p.blocks.iter().map(move |&(first, last)| (first, last, n))).collect();
        all.sort_unstable();
        all
    })
}

/// The script bit number whose blocks hold `c`.
fn script_of(c: u32) -> Option<usize> {
    let blocks = blocks();
    let at = blocks.partition_point(|b| b.1 < c);
    blocks.get(at).filter(|b| b.0 <= c).map(|b| b.2)
}

fn read_cmap(font: &FontRef<'_>) -> CmapCounts {
    let mut counts = CmapCounts::default();
    let mut mapped = Vec::new();
    for (c, glyph) in font.charmap().mappings() {
        if glyph.to_u32() == 0 {
            continue;
        }
        mapped.push(c);
        counts.mapped += 1;
        counts.non_ascii += u32::from(c >= 0x80);
        let private = matches!(c, 0xE000..=0xF8FF | 0xF_0000..=0x10_FFFD);
        counts.private += u32::from(private);
        counts.math_letters += u32::from((0x1D400..=0x1D7FF).contains(&c));
        counts.emoji += u32::from(matches!(c, 0x1F300..=0x1FAFF | 0x2600..=0x27BF));
        counts.letters += u32::from(!private && char::from_u32(c).is_some_and(char::is_alphabetic));
        if let Some(slot) = script_of(c).and_then(|n| counts.scripts.get_mut(n)) {
            *slot += 1;
        }
    }
    counts.coverage = Coverage::from_code_points(mapped);
    counts
}

/// What a face's tables say about its kind besides the `cmap` mappings.
#[derive(Clone, Copy, Debug, Default)]
struct KindTables {
    /// Glyphs drawn in colour (COLR, sbix or CBDT).
    colour: bool,
    /// A MATH table.
    math: bool,
    /// A Windows symbol `cmap` subtable (platform 3, encoding 0).
    symbol_cmap: bool,
    /// OS/2 `ulCodePageRange1`; 0 when the table has none.
    code_pages: u32,
}

fn read_kind_tables(font: &FontRef<'_>) -> KindTables {
    let symbol_cmap = font.cmap().is_ok_and(|cmap| {
        cmap.encoding_records().iter().any(|r| r.platform_id() == skrifa::raw::tables::cmap::PlatformId::Windows && r.encoding_id() == 0)
    });
    KindTables {
        colour: crate::facts::drawn_in_colour(font),
        math: font.data_for_tag(Tag::new(b"MATH")).is_some(),
        symbol_cmap,
        code_pages: font.os2().ok().and_then(|t| t.ul_code_page_range_1()).unwrap_or(0),
    }
}

/// The lowercase alphanumeric words of a family name.
fn name_words(family: &str) -> Vec<String> {
    family.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// Name words that make a symbol face.
const SYMBOL_WORDS: [&str; 10] = ["symbol", "symbols", "dingbat", "dingbats", "icon", "icons", "ornament", "ornaments", "wingdings", "webdings"];

/// Fewer letters than this, in no probed script, and a face has no letters to speak of.
const FEW_LETTERS: u32 = 20;

/// The category of a face, the first that applies: emoji, maths, symbols, then its text class.
fn categorize(
    words: &[String],
    counts: &CmapCounts,
    scripts: u128,
    tables: KindTables,
    panose: [u8; 10],
    family_class: i16,
    class: Option<Class>,
) -> Category {
    if counts.mapped == 0 {
        return Category::Other;
    }
    if scripts & SCRIPT_EMOJI != 0 && (tables.colour || counts.emoji * 2 >= counts.non_ascii) {
        return Category::Emoji;
    }
    // The table or the letters alone don't decide: the faces of a collection share tables, so the
    // text face beside a maths face has its MATH table and `cmap` too.
    if (tables.math || counts.math_letters >= 200) && words.iter().any(|w| w.starts_with("math")) {
        return Category::Maths;
    }
    let no_letters = scripts & !NON_TEXT_SCRIPTS == 0 && counts.letters < FEW_LETTERS;
    if tables.symbol_cmap
        || counts.private * 2 >= counts.mapped
        || no_letters
        || panose[0] == 5
        || family_class >> 8 == 12
        || words.iter().any(|w| SYMBOL_WORDS.contains(&w.as_str()))
    {
        return Category::Symbols;
    }
    Category::of_class(class)
}

/// Name words that say which script a family is for.
const NAMED_SCRIPTS: [(&str, u128); 36] = [
    ("greek", SCRIPT_GREEK),
    ("cyrillic", SCRIPT_CYRILLIC),
    ("armenian", SCRIPT_ARMENIAN),
    ("georgian", SCRIPT_GEORGIAN),
    ("hebrew", SCRIPT_HEBREW),
    ("arabic", SCRIPT_ARABIC),
    ("naskh", SCRIPT_ARABIC),
    ("kufi", SCRIPT_ARABIC),
    ("nastaliq", SCRIPT_ARABIC),
    ("devanagari", SCRIPT_DEVANAGARI),
    ("bengali", SCRIPT_BENGALI),
    ("bangla", SCRIPT_BENGALI),
    ("gurmukhi", SCRIPT_GURMUKHI),
    ("gujarati", SCRIPT_GUJARATI),
    ("oriya", SCRIPT_ODIA),
    ("odia", SCRIPT_ODIA),
    ("tamil", SCRIPT_TAMIL),
    ("telugu", SCRIPT_TELUGU),
    ("kannada", SCRIPT_KANNADA),
    ("malayalam", SCRIPT_MALAYALAM),
    ("thai", SCRIPT_THAI),
    ("lao", SCRIPT_LAO),
    ("tibetan", SCRIPT_TIBETAN),
    ("myanmar", SCRIPT_MYANMAR),
    ("khmer", SCRIPT_KHMER),
    ("sinhala", SCRIPT_SINHALA),
    ("ethiopic", SCRIPT_ETHIOPIC),
    ("korean", SCRIPT_HANGUL),
    ("kr", SCRIPT_HANGUL),
    ("japanese", SCRIPT_HIRAGANA),
    ("jp", SCRIPT_HIRAGANA),
    ("chinese", SCRIPT_HAN),
    ("sc", SCRIPT_HAN),
    ("tc", SCRIPT_HAN),
    ("hk", SCRIPT_HAN),
    ("cjk", CJK_SCRIPTS),
];

/// OS/2 code page bits: JIS (Japanese), GBK and Big5 (Chinese), Wansung and Johab (Korean).
const CODE_PAGE_JAPANESE: u32 = 1 << 17;
const CODE_PAGE_CHINESE: u32 = 1 << 18 | 1 << 20;
const CODE_PAGE_KOREAN: u32 = 1 << 19 | 1 << 21;

/// The script a face is mainly for, one bit of `scripts`'s kind, from its family name's words,
/// the script set its probes found, its mapped characters per script (by bit number) and its OS/2
/// code pages. The first rule that applies:
///
/// 1. The name names a script the face covers (Hebrew, Arabic, …, JP, SC, KR, CJK).
/// 2. Latin, when the face covers it and maps at least half as many Latin letters as of any other
///    writing system.
/// 3. Chinese, Japanese or Korean when their characters outnumber any other script's: a single
///    CJK code page decides (Japanese only with kana), else Korean when it has more Hangul than
///    Han, else Chinese.
/// 4. The script with the most characters; the symbol, maths and emoji sets count as scripts.
fn primary_of(words: &[String], scripts: u128, counts: &[u32; SCRIPTS], code_pages: u32) -> u128 {
    let count = |bit: u128| counts.get(bit.trailing_zeros() as usize).copied().unwrap_or(0);
    let cjk = || {
        let only = |pages: u32| code_pages & pages != 0 && code_pages & (CODE_PAGE_JAPANESE | CODE_PAGE_CHINESE | CODE_PAGE_KOREAN) & !pages == 0;
        let kana = count(SCRIPT_HIRAGANA) + count(SCRIPT_KATAKANA);
        if only(CODE_PAGE_JAPANESE) && kana > 0 {
            SCRIPT_HIRAGANA
        } else if only(CODE_PAGE_KOREAN) || (!only(CODE_PAGE_CHINESE) && count(SCRIPT_HANGUL) > count(SCRIPT_HAN)) {
            SCRIPT_HANGUL
        } else {
            SCRIPT_HAN
        }
    };
    // A script named on its own goes before "CJK", as in "Noto Sans CJK JP".
    let named: Vec<u128> = words.iter().filter_map(|word| NAMED_SCRIPTS.iter().find(|(name, _)| name == word).map(|(_, bit)| *bit)).collect();
    if let Some(&bit) = named.iter().find(|&&bit| bit != CJK_SCRIPTS && scripts & bit != 0) {
        return bit;
    }
    if named.contains(&CJK_SCRIPTS) && scripts & CJK_SCRIPTS != 0 {
        return cjk();
    }
    // The largest count among the scripts of `set` other than those of `except`, with its bit.
    let largest = |set: u128, except: u128| {
        PROBES
            .iter()
            .filter(|p| p.bit & set != 0 && p.bit & except == 0)
            .map(|p| (count(p.bit), p.bit))
            .fold((0, 0), |best, next| if next.0 > best.0 { next } else { best })
    };
    let text = !NON_TEXT_SCRIPTS;
    if scripts & SCRIPT_LATIN != 0 && count(SCRIPT_LATIN) * 2 >= largest(text, SCRIPT_LATIN).0 {
        return SCRIPT_LATIN;
    }
    let cjk_count = count(SCRIPT_HAN) + count(SCRIPT_HIRAGANA) + count(SCRIPT_KATAKANA) + count(SCRIPT_HANGUL);
    if cjk_count > 0 && cjk_count > largest(text, CJK_SCRIPTS).0 {
        return cjk();
    }
    largest(u128::MAX, 0).1
}

/// The most characters in [`Traits::own_sample`].
const OWN_SAMPLE_LEN: usize = 36;

/// Whether `c` is drawn as a visible mark rather than as spacing, control, format or combining.
fn is_visible(c: char) -> bool {
    !(c.is_control()
        || c.is_whitespace()
        || matches!(u32::from(c), 0xAD | 0x300..=0x36F | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF | 0xE0000..=0xE0FFF))
}

/// Up to [`OWN_SAMPLE_LEN`] visible characters the `cmap` maps, taken at even steps through its
/// code points in order, so a font with several blocks shows all of them.
fn own_sample(font: &FontRef<'_>) -> String {
    let mut mapped: Vec<char> =
        font.charmap().mappings().filter_map(|(c, g)| char::from_u32(c).filter(|c| g.to_u32() != 0 && is_visible(*c))).collect();
    mapped.sort_unstable();
    mapped.dedup();
    let step = mapped.len().div_ceil(OWN_SAMPLE_LEN).max(1);
    let picked: Vec<String> = mapped.iter().step_by(step).take(OWN_SAMPLE_LEN).map(char::to_string).collect();
    picked.join(" ")
}

/// The shape numbers read from outlines and metrics: the x-height over the em and the contrast of `o`.
fn read_shape(font: &FontRef<'_>, face: &ScannedFace, panose: [u8; 10]) -> (Option<f32>, Option<f32>) {
    let Ok(head) = font.head() else { return (None, None) };
    let em = f32::from(head.units_per_em());
    if em <= 0.0 {
        return (None, None);
    }
    let location = font.axes().location(face.variations.iter().map(|(tag, value)| (Tag::new(tag), *value)));
    let map = font.charmap();
    let outlines = font.outline_glyphs();
    let boxes = |c: char| -> Option<Vec<Box2>> {
        let id = map.map(c)?;
        let mut pen = ContourBoxes::default();
        outlines.get(id)?.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::from(&location)), &mut pen).ok()?;
        Some(pen.boxes)
    };
    let metrics = font.metrics(Size::unscaled(), &location);
    let x_top = || boxes('x')?.iter().map(|b| b[3]).reduce(f32::max);
    let x_height = metrics.x_height.filter(|v| *v > 0.0).or_else(x_top).map(|x| x / em);
    let contrast = boxes('o').and_then(|b| stroke_ratio(&b)).or_else(|| panose_contrast(panose));
    (x_height, contrast)
}

/// The automatic tags of a face with these traits (class, weight, width, contrast, x-height, and
/// the italic and variable flags).
fn tags_of(t: &Traits) -> u32 {
    let tags = match t.class {
        Some(Class::Serif) => TAG_SERIF,
        Some(Class::Slab) => TAG_SLAB,
        Some(Class::Sans) => TAG_SANS,
        Some(Class::Script) => TAG_SCRIPT,
        Some(Class::Mono) => TAG_MONO,
        Some(Class::Handwritten) => TAG_HANDWRITTEN,
        Some(Class::Blackletter) => TAG_BLACKLETTER,
        Some(Class::Decorative) => TAG_DECORATIVE,
        None => 0,
    };
    let regular_width = (0.875..=1.125).contains(&t.width_ratio);
    let flags = [
        (t.variable, TAG_VARIABLE),
        (t.colour, TAG_COLOUR),
        (t.italic, TAG_ITALIC),
        (regular_width && t.weight < 350, TAG_LIGHT),
        (t.weight >= 550, TAG_HEAVY),
        (t.width_ratio < 0.875, TAG_CONDENSED),
        (t.width_ratio > 1.125, TAG_WIDE),
        (t.contrast.is_some_and(|c| c >= 3.0), TAG_HIGH_CONTRAST),
        (t.contrast.is_some_and(|c| c < 1.5), TAG_MONOLINE),
        (t.x_height.is_some_and(|x| x >= 0.52), TAG_BIG_X_HEIGHT),
        (t.x_height.is_some_and(|x| x < 0.45), TAG_SMALL_X_HEIGHT),
    ];
    flags.iter().filter(|(on, _)| *on).fold(tags, |acc, (_, bit)| acc | bit)
}

/// The traits of face `index` of the font file `data`, with `face` as the scan read it. `None`
/// when the data cannot be parsed as that face.
pub fn analyze(data: &[u8], index: u32, face: &ScannedFace) -> Option<Traits> {
    let font = FontRef::from_index(data, index).ok()?;
    let os2 = font.os2().ok();
    let family_class = os2.as_ref().map_or(0, |t| t.s_family_class());
    let panose: [u8; 10] = os2.as_ref().and_then(|t| t.panose_10().try_into().ok()).unwrap_or([0; 10]);
    let fixed_pitch = face.flags.contains(FaceFlags::FIXED_PITCH) || font.post().is_ok_and(|p| p.is_fixed_pitch() != 0);
    let scripts = read_scripts(&font);
    // Monospacing, contrast and x-height are read from Latin letters: a face without them (an
    // emoji, symbol or math face, or one for other scripts) gets none of them.
    let letters = scripts & SCRIPT_LATIN != 0;
    let (x_height, contrast) = if letters { read_shape(&font, face, panose) } else { (None, None) };
    let class =
        classify(&face.family, family_class, panose, fixed_pitch, scripts & CJK_SCRIPTS != 0).filter(|class| letters || *class != Class::Mono);
    let mut counts = read_cmap(&font);
    let tables = read_kind_tables(&font);
    let words = name_words(&face.family);
    let category = categorize(&words, &counts, scripts, tables, panose, family_class, class);
    let primary_script = primary_of(&words, scripts, &counts.scripts, tables.code_pages);
    let mut traits = Traits {
        class,
        category,
        primary_script,
        auto_tags: 0,
        scripts,
        contrast,
        x_height,
        width_ratio: if face.width > 0.0 { face.width / 100.0 } else { 1.0 },
        weight: face.weight.clamp(1.0, 1000.0) as u16,
        italic: face.flags.contains(FaceFlags::ITALIC),
        variable: face.flags.contains(FaceFlags::VARIABLE),
        colour: tables.colour,
        own_sample: if letters { String::new() } else { own_sample(&font) },
        coverage: std::mem::take(&mut counts.coverage),
    };
    traits.auto_tags = tags_of(&traits);
    Some(traits)
}

/// The tags that describe a family's look as one face shows it: weight, width, contrast and
/// x-height.
const LOOK_TAGS: u32 = TAG_LIGHT | TAG_HEAVY | TAG_CONDENSED | TAG_WIDE | TAG_HIGH_CONTRAST | TAG_MONOLINE | TAG_BIG_X_HEIGHT | TAG_SMALL_X_HEIGHT;

/// The regular weight.
const REGULAR_WEIGHT: i32 = 400;

/// The face that stands for a family's look: the upright one nearest the regular weight, then
/// nearest the normal width.
fn representative(faces: &[Traits]) -> Option<&Traits> {
    faces.iter().min_by(|a, b| {
        let key = |t: &Traits| (t.italic, (i32::from(t.weight) - REGULAR_WEIGHT).abs());
        key(a).cmp(&key(b)).then((a.width_ratio - 1.0).abs().total_cmp(&(b.width_ratio - 1.0).abs()))
    })
}

/// The value most of `faces` have, leaving out `none`; on a tie, the [`representative`] face's
/// when it is among the most common.
fn most_common<T: Copy + PartialEq>(faces: &[Traits], value: impl Fn(&Traits) -> T, none: T) -> T {
    let mut tally: Vec<(T, usize)> = Vec::new();
    for v in faces.iter().map(&value).filter(|v| *v != none) {
        match tally.iter_mut().find(|(seen, _)| *seen == v) {
            Some(entry) => entry.1 += 1,
            None => tally.push((v, 1)),
        }
    }
    let most = tally.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let tied: Vec<T> = tally.iter().filter(|(_, n)| *n == most).map(|(v, _)| *v).collect();
    let preferred = representative(faces).map(&value).filter(|v| tied.contains(v));
    preferred.or_else(|| tied.first().copied()).unwrap_or(none)
}

/// The category of a family: the one most of its faces have, [`Category::Other`] left out.
pub fn family_category(faces: &[Traits]) -> Category {
    most_common(faces, |t| t.category, Category::Other)
}

/// The main script of a family: the one most of its faces have; 0 when none has one.
pub fn family_primary_script(faces: &[Traits]) -> u128 {
    most_common(faces, |t| t.primary_script, 0)
}

/// The tags of a family. Weight, width, contrast and x-height are those of its [`representative`]
/// face, so a family with a Light style is not a light family; the other tags are those of any of
/// its faces, so one italic face makes the family italic.
pub fn family_tags(faces: &[Traits]) -> u32 {
    let any = faces.iter().fold(0, |tags, t| tags | t.auto_tags) & !LOOK_TAGS;
    any | representative(faces).map_or(0, |t| t.auto_tags & LOOK_TAGS)
}

/// How a family looks, as its [`representative`] face measures: the numbers behind the look tags.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    /// 1 to 1000; 400 is regular.
    pub weight: u16,
    /// Width over normal width: 1.0 is normal.
    pub width_ratio: f32,
    /// The x-height over the em; `None` when unknown.
    pub x_height: Option<f32>,
    /// Thickest over thinnest stroke ([`Traits::contrast`]); `None` when unknown.
    pub contrast: Option<f32>,
}

/// The look of a family with these faces; `None` without an analyzed face.
pub fn family_look(faces: &[Traits]) -> Option<Look> {
    representative(faces).map(|t| Look { weight: t.weight, width_ratio: t.width_ratio, x_height: t.x_height, contrast: t.contrast })
}

/// One measure of a [`Look`], read in a few named steps, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Measure {
    /// The weight, from thin to black, in the steps of the `OS/2` weight classes.
    Weight,
    /// The width, from ultra-condensed to ultra-expanded, in the steps of the `OS/2` width classes.
    Width,
    /// The x-height over the em, from very small to very large; the middle steps are the look
    /// tags' bands.
    XHeight,
    /// Thickest over thinnest stroke, from monoline to very high; the steps hold the values a
    /// PANOSE contrast digit stands for apart.
    Contrast,
}

impl Measure {
    /// Every measure, in the order the filter column lists them.
    pub const ALL: [Measure; 4] = [Measure::Weight, Measure::Width, Measure::XHeight, Measure::Contrast];

    /// The id a smart-filter rule names it by.
    pub fn id(self) -> &'static str {
        match self {
            Measure::Weight => "weight",
            Measure::Width => "width",
            Measure::XHeight => "x-height",
            Measure::Contrast => "contrast",
        }
    }

    /// The ids of its steps, lowest first.
    pub fn steps(self) -> &'static [&'static str] {
        match self {
            Measure::Weight => &["thin", "extra-light", "light", "regular", "medium", "semibold", "bold", "extra-bold", "black"],
            Measure::Width => &[
                "ultra-condensed",
                "extra-condensed",
                "condensed",
                "semi-condensed",
                "normal",
                "semi-expanded",
                "expanded",
                "extra-expanded",
                "ultra-expanded",
            ],
            Measure::XHeight => &["very-small", "small", "medium", "large", "very-large"],
            Measure::Contrast => &["monoline", "low", "medium", "high", "very-high"],
        }
    }

    /// The highest step.
    pub fn top(self) -> u8 {
        u8::try_from(self.steps().len().saturating_sub(1)).unwrap_or(u8::MAX)
    }

    /// The step whose id is `id`.
    pub fn step_of_id(self, id: &str) -> Option<u8> {
        self.steps().iter().position(|step| *step == id).and_then(|at| u8::try_from(at).ok())
    }

    /// Where each step but the first starts. Weights and widths step at the midpoints between
    /// the classes; x-height and contrast at the look tags' thresholds.
    fn starts(self) -> &'static [f32] {
        match self {
            Measure::Weight => &[150.0, 250.0, 350.0, 450.0, 550.0, 650.0, 750.0, 850.0],
            Measure::Width => &[0.5625, 0.6875, 0.8125, 0.9375, 1.0625, 1.1875, 1.375, 1.75],
            Measure::XHeight => &[0.40, 0.45, 0.52, 0.57],
            Measure::Contrast => &[1.5, 2.0, 3.0, 5.0],
        }
    }

    /// What `look` measures; `None` when the face had nothing to measure it on.
    pub fn value(self, look: &Look) -> Option<f32> {
        match self {
            Measure::Weight => Some(f32::from(look.weight)),
            Measure::Width => Some(look.width_ratio),
            Measure::XHeight => look.x_height,
            Measure::Contrast => look.contrast,
        }
    }

    /// The step `look` is on; `None` when it has no value for the measure.
    pub fn step(self, look: &Look) -> Option<u8> {
        let value = self.value(look).filter(|v| v.is_finite())?;
        u8::try_from(self.starts().iter().take_while(|start| value >= **start).count()).ok()
    }
}

#[cfg(test)]
mod tests {
    use epaint_default_fonts::{HACK_REGULAR, NOTO_EMOJI_REGULAR, UBUNTU_LIGHT};

    use super::*;
    use crate::id::FaceId;

    fn analyzed(data: &[u8], family: &str) -> Traits {
        let face = ScannedFace {
            id: FaceId(0),
            index: 0,
            family: family.to_owned(),
            localized_families: Vec::new(),
            style: String::new(),
            postscript_name: None,
            weight: 400.0,
            width: 100.0,
            variations: Vec::new(),
            flags: FaceFlags::default(),
            version: None,
            designer: None,
            manufacturer: None,
            traits: None,
        };
        analyze(data, 0, &face).expect("fixture parses")
    }

    #[test]
    fn colour_tag_follows_the_drawn_colour_tables() {
        use crate::facts::tests::{u16s, with_tables};
        // An empty COLR v0 table: version, no base glyph records, no layers.
        let colr = u16s(&[0, 0, 0, 0, 0, 0, 0]);
        let svg = u16s(&[0, 0, 0, 0, 0]);
        let coloured = with_tables(HACK_REGULAR, &[(b"COLR", colr)]);
        let svg_only = with_tables(HACK_REGULAR, &[(b"SVG ", svg)]);
        assert!(analyzed(&coloured, "Hack").auto_tags & TAG_COLOUR != 0);
        assert_eq!(analyzed(HACK_REGULAR, "Hack").auto_tags & TAG_COLOUR, 0);
        // SVG glyphs are not drawn, so they do not make a colour font.
        assert_eq!(analyzed(&svg_only, "Hack").auto_tags & TAG_COLOUR, 0);
    }

    #[test]
    fn hack_is_mono_and_ubuntu_is_sans() {
        let hack = analyzed(HACK_REGULAR, "Hack");
        assert_eq!(hack.class, Some(Class::Mono));
        assert!(hack.auto_tags & TAG_MONO != 0);
        let ubuntu = analyzed(UBUNTU_LIGHT, "Ubuntu");
        assert_eq!(ubuntu.class, Some(Class::Sans));
        assert!(ubuntu.auto_tags & TAG_SANS != 0);
        for t in [&hack, &ubuntu] {
            assert!(t.scripts & SCRIPT_LATIN != 0 && t.scripts & SCRIPT_CYRILLIC != 0);
        }

        // An emoji face has no letters to be monospaced, monoline or tall in.
        let emoji = analyzed(NOTO_EMOJI_REGULAR, "Noto Emoji");
        assert!(emoji.scripts & SCRIPT_EMOJI != 0 && emoji.scripts & SCRIPT_LATIN == 0);
        // A face without Latin gets a sample of characters it maps; one with Latin gets none.
        assert!(ubuntu.own_sample.is_empty());
        let map = FontRef::from_index(NOTO_EMOJI_REGULAR, 0).expect("fixture parses").charmap();
        let chars: Vec<char> = emoji.own_sample.split(' ').flat_map(str::chars).collect();
        assert!(!chars.is_empty() && chars.len() <= OWN_SAMPLE_LEN, "sample: {:?}", emoji.own_sample);
        assert!(chars.iter().all(|c| is_visible(*c) && map.map(*c).is_some()));
        let letter_tags = TAG_MONO | TAG_HIGH_CONTRAST | TAG_MONOLINE | TAG_BIG_X_HEIGHT | TAG_SMALL_X_HEIGHT;
        assert_eq!(emoji.auto_tags & letter_tags, 0, "emoji tags: {:#x}", emoji.auto_tags);

        // A family's weight and width are its regular face's; italic is any face's.
        let face = |weight: u16, width_ratio: f32, italic: bool| {
            let mut t = Traits { weight, width_ratio, italic, ..ubuntu.clone() };
            t.auto_tags = tags_of(&t);
            t
        };
        let family = [face(300, 1.0, false), face(900, 1.0, false), face(400, 0.75, false), face(400, 1.0, true), face(400, 1.0, false)];
        let tags = family_tags(&family);
        assert_eq!(tags & (TAG_LIGHT | TAG_HEAVY | TAG_CONDENSED), 0, "family tags: {tags:#x}");
        assert!(tags & TAG_ITALIC != 0 && tags & TAG_SANS != 0);
        // A family of only light faces is light.
        assert!(family_tags(&[face(300, 1.0, false), face(300, 1.0, true)]) & TAG_LIGHT != 0);
    }

    #[test]
    fn categories_and_main_scripts_of_real_faces() {
        use crate::facts::tests::{u16s, with_tables};
        let ubuntu = analyzed(UBUNTU_LIGHT, "Ubuntu");
        assert_eq!((ubuntu.category, ubuntu.primary_script), (Category::Sans, SCRIPT_LATIN));
        let hack = analyzed(HACK_REGULAR, "Hack");
        assert_eq!((hack.category, hack.primary_script), (Category::Mono, SCRIPT_LATIN));
        let emoji = analyzed(NOTO_EMOJI_REGULAR, "Noto Emoji");
        assert_eq!(emoji.category, Category::Emoji);
        assert!(emoji.primary_script & NON_TEXT_SCRIPTS != 0);

        // A MATH table makes a maths face of one named so; the text face of a collection that
        // shares the table stays text.
        let math = with_tables(HACK_REGULAR, &[(b"MATH", u16s(&[1, 0, 0, 0, 0]))]);
        assert_eq!(analyzed(&math, "Hack Math").category, Category::Maths);
        assert_eq!(analyzed(&math, "Hack").category, Category::Mono);

        // A Windows symbol cmap: U+F020–F07E to glyphs 1 and up, as old symbol fonts map them.
        let delta = 1u16.wrapping_sub(0xF020);
        let subtable = u16s(&[4, 32, 0, 4, 4, 1, 0, 0xF07E, 0xFFFF, 0, 0xF020, 0xFFFF, delta, 1, 0, 0]);
        let mut cmap = u16s(&[0, 1, 3, 0, 0, 12]);
        cmap.extend(subtable);
        let symbols = with_tables(HACK_REGULAR, &[(b"cmap", cmap)]);
        assert_eq!(analyzed(&symbols, "Hack").category, Category::Symbols);
    }

    #[test]
    fn private_use_faces_are_symbols_whatever_their_class() {
        let latin = CmapCounts { mapped: 300, non_ascii: 250, private: 200, letters: 52, ..CmapCounts::default() };
        let category = categorize(&name_words("Hack"), &latin, SCRIPT_LATIN, KindTables::default(), [0; 10], 0, Some(Class::Mono));
        assert_eq!(category, Category::Symbols);
        let text = CmapCounts { private: 20, ..latin };
        let category = categorize(&name_words("Hack"), &text, SCRIPT_LATIN, KindTables::default(), [0; 10], 0, Some(Class::Mono));
        assert_eq!(category, Category::Mono);
    }

    /// Mapped counts by script bit.
    fn counts(of: &[(u128, u32)]) -> [u32; SCRIPTS] {
        let mut counts = [0; SCRIPTS];
        for &(bit, n) in of {
            counts[bit.trailing_zeros() as usize] = n;
        }
        counts
    }

    #[test]
    fn the_main_script_follows_name_then_counts_then_code_pages() {
        let words = |name: &str| name_words(name);
        let latin_greek = SCRIPT_LATIN | SCRIPT_GREEK | SCRIPT_CYRILLIC;
        let european = counts(&[(SCRIPT_LATIN, 600), (SCRIPT_GREEK, 200), (SCRIPT_CYRILLIC, 400)]);
        assert_eq!(primary_of(&words("Text Sans"), latin_greek, &european, 0), SCRIPT_LATIN);
        // A name that names a covered script beats Latin; one that names a missing script doesn't.
        assert_eq!(primary_of(&words("Text Sans Greek"), latin_greek, &european, 0), SCRIPT_GREEK);
        assert_eq!(primary_of(&words("Text Sans Hebrew"), latin_greek, &european, 0), SCRIPT_LATIN);

        // A CJK face with full Latin is for its CJK script.
        let cjk = SCRIPT_LATIN | SCRIPT_HAN | SCRIPT_HIRAGANA | SCRIPT_KATAKANA;
        let chinese = counts(&[(SCRIPT_LATIN, 300), (SCRIPT_HAN, 7000), (SCRIPT_HIRAGANA, 80), (SCRIPT_KATAKANA, 90)]);
        assert_eq!(primary_of(&words("Ming Light"), cjk, &chinese, 0), SCRIPT_HAN);
        assert_eq!(primary_of(&words("Ming Light"), cjk, &chinese, CODE_PAGE_JAPANESE), SCRIPT_HIRAGANA);
        assert_eq!(primary_of(&words("Ming Light"), cjk, &chinese, CODE_PAGE_JAPANESE | CODE_PAGE_CHINESE), SCRIPT_HAN);
        assert_eq!(primary_of(&words("Pan CJK JP"), cjk, &chinese, CODE_PAGE_CHINESE), SCRIPT_HIRAGANA);
        let korean = counts(&[(SCRIPT_LATIN, 300), (SCRIPT_HAN, 4800), (SCRIPT_HANGUL, 2400)]);
        let hangul = SCRIPT_LATIN | SCRIPT_HAN | SCRIPT_HANGUL;
        assert_eq!(primary_of(&words("Batang"), hangul, &korean, CODE_PAGE_KOREAN), SCRIPT_HANGUL);
        assert_eq!(primary_of(&words("Batang"), hangul, &korean, 0), SCRIPT_HAN);

        // Without letters, the symbol set with the most characters.
        let arrows = counts(&[(SCRIPT_SYMBOLS, 300), (SCRIPT_MATH, 40)]);
        assert_eq!(primary_of(&words("Arrows"), SCRIPT_SYMBOLS | SCRIPT_MATH, &arrows, 0), SCRIPT_SYMBOLS);
        assert_eq!(primary_of(&words("Blank"), 0, &[0; SCRIPTS], 0), 0);
    }

    #[test]
    fn a_family_takes_the_category_most_of_its_faces_have() {
        let ubuntu = analyzed(UBUNTU_LIGHT, "Ubuntu");
        let face = |category: Category, weight: u16| Traits { category, weight, ..ubuntu.clone() };
        let faces = [face(Category::Display, 400), face(Category::Sans, 700), face(Category::Sans, 300), face(Category::Other, 500)];
        assert_eq!(family_category(&faces), Category::Sans);
        // A tie goes to the regular face.
        assert_eq!(family_category(&faces[..2]), Category::Display);
        assert_eq!(family_category(&[face(Category::Other, 400)]), Category::Other);
    }
}
