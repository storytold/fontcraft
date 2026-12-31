//! Drawing a family's sample in its own face. Each face is a document face of craft-ui's
//! registry, keyed `lib:{FaceId}`: the registry loads it on its job lanes, keeps the faces drawn
//! lately within its budget and wakes the window when one lands. The faces of one file (a
//! collection) share its bytes, so the file is read once while any of them is kept. A face of a
//! file over [`WHOLE_FILE_MAX`] is a cut of the file that holds only the sample's characters,
//! keyed `lib:{FaceId} cut:{hash of the characters}`.
//!
//! The one-line sample layout (`sample_line`, `share`) is adapted from craft-libs'
//! `crates/font-manager/src/panel/faces.rs`, and the cuts from its `faces/cut.rs`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use craft::egui::epaint::text::PlacedRow;
use craft::egui::{Color32, Galley, Pos2, Rect, Vec2};
use craft::font_catalog::{FontFileError, read_single_face};
use craft::font_subset::closure::closure;
use craft::font_subset::codepoints::of_text;
use craft::theme::{ColorTokens, Contrast, Rgba, ensure_contrast, text_contrast_min};
use craft::ui::fonts::{FaceBytes, FaceState, FontRef};
use craft::ui::primitives::{ContentPainterCx, DocRun, DocText, FacesCx, HAlign, PaintShape, StrokeWidth};
use craft::ui::style::DataColor;
use craft_font_library::webfont::MAX_UNPACKED;
use craft_font_library::{Coverage, FaceId, FaceRecord, Family, FileKey, Snapshot, WebFont, font_bytes};
use unicode_segmentation::UnicodeSegmentation as _;

use super::samples::reads_rtl;
use crate::prefs::{SAMPLE_SIZES, SampleAlign};

/// The largest file read whole for its glyphs and facts: a whole CJK family can be hundreds of
/// megabytes.
pub const MAX_FILE_BYTES: u64 = 48 << 20;

/// The largest file a sample is drawn from whole. A face of a larger file is drawn from a cut of
/// the file that holds only the sample's characters, so another text gets a cut of its own.
pub const WHOLE_FILE_MAX: u64 = 8 << 20;

/// The largest face a cut is made from: its own tables, as the bound the library puts on a web
/// font's plain font.
const CUT_FACE_MAX: u64 = MAX_UNPACKED;

/// The most sample texts whose cut characters, and faces whose last cut, are kept; past it they
/// are worked out again.
const CUTS_KEPT: usize = 256;

/// How a family's sample face stands.
pub enum Shown {
    /// Ready to draw in this font.
    Ready(FontRef),
    /// Still loading; the window is woken when it lands.
    Loading,
    /// Its face is over [`CUT_FACE_MAX`], too large even to cut.
    TooLarge,
    /// It could not be read or drawn.
    Unavailable,
}

/// Loads library faces into the registry, sharing the bytes of each file among its faces.
/// A face's cut last drawn: its registry key and the characters it holds.
type LastCut = (String, Arc<CutChars>);

#[derive(Clone, Default)]
pub struct FaceLoader {
    /// The bytes of the files read, while any face the registry keeps holds them. A file put in
    /// another's place has a key of its own, so its faces never get the bytes of the one before it.
    files: Arc<Mutex<HashMap<FileKey, Weak<[u8]>>>>,
    /// The cut characters of each sample text a large file's face was drawn with, so a text drawn
    /// every frame is not worked out again.
    cut_chars: Arc<Mutex<HashMap<String, Arc<CutChars>>>>,
    /// The registry key and characters of each face's cut last drawn: it stands in while the cut
    /// for a new text loads, so a sample being typed stays on screen.
    last_cut: Arc<Mutex<HashMap<FaceId, LastCut>>>,
    /// The faces found over [`CUT_FACE_MAX`] as a cut was made, so they are not read again.
    too_large: Arc<Mutex<HashSet<FaceId>>>,
}

impl FaceLoader {
    /// The bytes of the file `key` (a web font's plain font), shared with the faces that hold them.
    pub fn bytes(&self, key: &FileKey) -> Option<Arc<[u8]>> {
        read_shared(&self.files, key)
    }

    /// The face of `face` in `snapshot` that draws `text`, from its preferred copy; `at` is the
    /// context the caller draws in. The first ask starts the load. A file over
    /// [`WHOLE_FILE_MAX`] gives a cut that holds the characters of `text`; a smaller file's face
    /// draws any text.
    pub fn shown(&self, at: &impl FacesCx, snapshot: &Snapshot, face: &FaceRecord, text: &str) -> Shown {
        self.shown_within(at, snapshot, face, text, WHOLE_FILE_MAX)
    }

    /// [`FaceLoader::shown`], with files up to `whole_file_max` drawn whole.
    fn shown_within(&self, at: &impl FacesCx, snapshot: &Snapshot, face: &FaceRecord, text: &str, whole_file_max: u64) -> Shown {
        let Some((file, scanned)) = snapshot.preferred(face) else { return Shown::Unavailable };
        let whole = format!("lib:{}", face.id);
        let len = file.key.stamp.len;
        let state = if len <= whole_file_max {
            at.document_face(&whole, || {
                let files = Arc::clone(&self.files);
                let key = file.key.clone();
                let (index, coords) = (scanned.index, scanned.variations.clone());
                move || Some(FaceBytes::new(read_shared(&files, &key)?, index).coords(coords))
            })
        } else if self.too_large.lock().unwrap_or_else(PoisonError::into_inner).contains(&face.id) {
            return Shown::TooLarge;
        } else {
            let cut = |key: &str, chars: &Arc<CutChars>| {
                at.document_face(key, || {
                    let source = CutSource { path: file.key.path.clone(), index: scanned.index, id: face.id, too_large: Arc::clone(&self.too_large) };
                    cut_load(source, scanned.variations.clone(), Arc::clone(chars))
                })
            };
            let chars = self.cut_chars(text);
            let key = format!("{whole} cut:{}", chars.key);
            let mut last = self.last_cut.lock().unwrap_or_else(PoisonError::into_inner);
            match cut(&key, &chars) {
                FaceState::Ready(font) => {
                    if last.get(&face.id).is_none_or(|(drawn, _)| *drawn != key) {
                        if last.len() >= CUTS_KEPT {
                            last.clear();
                        }
                        last.insert(face.id, (key, chars));
                    }
                    FaceState::Ready(font)
                }
                // The last cut is asked for only while the registry still holds it, so it is never loaded again.
                FaceState::Loading => match last.get(&face.id) {
                    Some((drawn, chars)) if at.document_face_bytes(drawn).is_some() => cut(drawn, chars),
                    _ => FaceState::Loading,
                },
                state => state,
            }
        };
        match state {
            FaceState::Ready(font) => Shown::Ready(font),
            FaceState::Loading => Shown::Loading,
            _ => Shown::Unavailable,
        }
    }

    /// The characters a cut for `text` holds.
    fn cut_chars(&self, text: &str) -> Arc<CutChars> {
        let mut kept = self.cut_chars.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(chars) = kept.get(text) {
            return Arc::clone(chars);
        }
        if kept.len() >= CUTS_KEPT {
            kept.clear();
        }
        let chars = Arc::new(CutChars::of(text));
        kept.insert(text.to_owned(), Arc::clone(&chars));
        chars
    }
}

/// The characters a cut holds for a sample: the sample's own, their decompositions, the
/// characters every subset carries and those a shortened sample ends with; and their hash, which names the cut in the registry, so texts
/// with the same characters share one cut.
struct CutChars {
    codepoints: BTreeSet<u32>,
    key: String,
}

impl CutChars {
    fn of(text: &str) -> CutChars {
        let chars: Vec<u32> = of_text(text).into_iter().chain([ELLIPSIS, STOPS].iter().flat_map(|end| of_text(end))).collect();
        let codepoints = closure(&chars);
        let mut hasher = DefaultHasher::new();
        codepoints.hash(&mut hasher);
        CutChars { codepoints, key: format!("{:016x}", hasher.finish()) }
    }
}

/// The face a cut is made from: face `index` of the file at `path`, which is face `id` of the
/// library; `too_large` gets `id` when the face is over [`CUT_FACE_MAX`].
struct CutSource {
    path: PathBuf,
    index: u32,
    id: FaceId,
    too_large: Arc<Mutex<HashSet<FaceId>>>,
}

/// The load of `source` cut to `chars`, at the variation `coords`. Only the face's own tables are
/// read; a web font is read whole and unpacked first. `None`, logged, when the file can't be read
/// or changes while it is read, or the face can't be cut.
fn cut_load(source: CutSource, coords: Vec<([u8; 4], f32)>, chars: Arc<CutChars>) -> impl FnOnce() -> Option<FaceBytes> + Send + 'static {
    move || {
        let CutSource { path, index, id, too_large } = source;
        let face = match WebFont::of_file(&path) {
            None => read_single_face(&path, index, CUT_FACE_MAX).map(|face| (face, 0)).map_err(|e| {
                if matches!(e, FontFileError::TooLarge { .. }) {
                    too_large.lock().unwrap_or_else(PoisonError::into_inner).insert(id);
                }
                e.to_string()
            }),
            Some(_) => font_bytes(&path).map(|plain| (plain, index)).map_err(|e| e.to_string()),
        };
        let cut = face.and_then(|(face, index)| craft::font_subset::cut_face(&face, index, &chars.codepoints).map_err(|e| e.to_string()));
        match cut {
            Ok(bytes) => Some(FaceBytes::new(bytes.into(), 0).coords(coords)),
            Err(e) => {
                log::debug!("cut of {}#{index}: {e}", path.display());
                None
            }
        }
    }
}

/// The bytes of the file `key`: the ones a face still holds, or read now, a web font unpacked.
fn read_shared(files: &Mutex<HashMap<FileKey, Weak<[u8]>>>, key: &FileKey) -> Option<Arc<[u8]>> {
    if let Some(bytes) = files.lock().unwrap_or_else(PoisonError::into_inner).get(key).and_then(Weak::upgrade) {
        return Some(bytes);
    }
    let bytes: Arc<[u8]> = match craft_font_library::font_bytes(&key.path) {
        Ok(bytes) => bytes.into(),
        Err(e) => {
            log::debug!("library face {}: {e}", key.path.display());
            return None;
        }
    };
    let mut files = files.lock().unwrap_or_else(PoisonError::into_inner);
    // Two loads of one file may race; the second keeps the first one's bytes.
    if let Some(held) = files.get(key).and_then(Weak::upgrade) {
        return Some(held);
    }
    files.retain(|_, held| held.strong_count() > 0);
    files.insert(key.clone(), Arc::downgrade(&bytes));
    Some(bytes)
}

/// The face a family's sample is drawn in ([`Snapshot::sample_face`]).
pub fn sample_face<'a>(snapshot: &'a Snapshot, family: &Family) -> Option<&'a FaceRecord> {
    snapshot.sample_face(family)
}

/// A sample's text and the face, size, ink, features and variation it is drawn in. Every sample
/// of the app is drawn by this module's painters from one of these.
#[derive(Clone, Copy)]
pub struct Sample<'a> {
    pub text: &'a str,
    pub font: &'a FontRef,
    /// The size asked for, in points.
    pub points: f32,
    /// The ink: the pane's text colour, or the inverse surface's on an inverted sample.
    pub color: DataColor,
    /// Whether the sample is drawn on the inverse surface, which picks the colour missing
    /// characters are marked in.
    pub inverted: bool,
    /// OpenType features over the face's defaults, (tag, value); empty shapes with the defaults.
    pub features: &'a [([u8; 4], u32)],
    /// Variation coordinates over the face's own, (axis tag, value).
    pub coords: &'a [([u8; 4], f32)],
    /// The characters the face maps: each other character of the text is marked as `missing`
    /// says, in the theme's highlight colour. `None` leaves them to the interface
    /// fonts, in the sample's ink.
    pub covers: Option<&'a Coverage>,
    /// How the characters the face lacks show.
    pub missing: Missing,
}

/// How a sample shows the characters its face lacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Missing {
    /// Each as a filled box in its place, never in another font.
    #[default]
    Boxes,
    /// Each in the interface font, in the marked colour.
    Letters,
}

impl<'a> Sample<'a> {
    /// `text` in `font` at `points` in `color`, with the face's default features and variation.
    pub fn new(text: &'a str, font: &'a FontRef, points: f32, color: DataColor) -> Self {
        Sample { text, font, points, color, inverted: false, features: &[], coords: &[], covers: None, missing: Missing::Boxes }
    }
}

/// The opacity of the highlight colour a missing character's box is filled with: a tint that
/// shows the box on light and dark themes alike.
const BOX_FILL: f32 = 0.3;

/// The colours missing characters are marked in for a sample, `inverted` or not: that of the letter
/// or the outline ([`mark_colour`]), and the box's fill, a tint of it.
fn missing_colours(painter: &ContentPainterCx<'_>, inverted: bool) -> (Color32, Color32) {
    let style = painter.style_cx();
    let mark = style.color(mark_colour(&style.tokens.color, style.contrast(), inverted)).egui();
    (mark, mark.gamma_multiply(BOX_FILL))
}

/// The colour a missing character's letter or outline takes. On the panel it is the accent's text
/// colour, which every theme keeps readable there; on an inverted sample it is the accent's
/// indicator colour, as far from the surface as text has to be.
pub(super) fn mark_colour(colors: &ColorTokens, contrast: Contrast, inverted: bool) -> Rgba {
    if inverted { on_inverse(colors, colors.accent.indicator, text_contrast_min(contrast)) } else { colors.accent.text }
}

/// `colour` for a mark on an inverted sample: made lighter or darker where it has less than the
/// contrast `least` to the inverse surface, which themes pair with the text drawn on it alone.
pub(super) fn on_inverse(colors: &ColorTokens, colour: Rgba, least: f64) -> Rgba {
    ensure_contrast(colour, colors.surface.inverse, least)
}

/// How a sample's size meets its band.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fit {
    /// The size asked for, or smaller where the ink would cross the band's top or bottom.
    Band,
    /// The size asked for, always; ink past the band is clipped.
    Exact,
}

/// How a sample's text is broken into lines.
#[derive(Clone, Copy)]
struct Breaks {
    /// The width lines wrap at, or one line where it is `None`.
    wrap: Option<f32>,
    /// One line, cut with an ellipsis where `wrap` does not fit it.
    elide: bool,
    /// The side of the widest line the others keep to.
    side: Side,
    /// Wrapped lines, except each paragraph's last, run the whole of `wrap`.
    justify: bool,
}

impl Breaks {
    /// One whole line.
    const LINE: Breaks = Breaks { wrap: None, elide: false, side: Side::Left, justify: false };

    /// Lines wrapped at `width`, placed by `align` in the direction of `text`.
    fn wrapped(width: f32, align: SampleAlign, text: &str) -> Breaks {
        Breaks { wrap: Some(width), elide: false, side: side_of(align, text), justify: align.justified() }
    }
}

/// A laid-out sample.
struct Laid {
    galley: Arc<Galley>,
    /// The first line's baseline, from the layout's top.
    first_baseline: f32,
    /// The character that stands in for each character the face lacks, whose glyphs get a box.
    gap: Option<char>,
    /// The outline and the fill the boxes are drawn in.
    marks: (Color32, Color32),
    /// The size in points the sample is laid out at.
    size: f32,
}

impl Laid {
    fn size(&self) -> craft::egui::Vec2 {
        self.galley.size()
    }

    /// Whether every line ends inside `height`.
    fn fits(&self, height: f32) -> bool {
        self.galley.rows.last().is_none_or(|row| row.max_y() <= height)
    }
}

/// The width of `sample` on one line at its size, in points.
pub fn text_width(painter: &ContentPainterCx<'_>, sample: Sample<'_>) -> f32 {
    lay_out(painter, &sample, sample.points, Breaks::LINE).size().x
}

/// The one layout of a sample's text: `sample` at `size` points, broken by `breaks`. Each
/// sample's direction is its own text's, whatever the interface's.
fn lay_out(painter: &ContentPainterCx<'_>, sample: &Sample<'_>, size: f32, breaks: Breaks) -> Laid {
    let face = |text: &'_ str| DocRun::new(text.to_owned(), sample.font.clone(), size, sample.color).coords(sample.coords).features(sample.features);
    let marks = missing_colours(painter, sample.inverted);
    let letters = sample.missing == Missing::Letters;
    let gap = sample.covers.filter(|_| !letters).and_then(|covers| stand_in_for(sample.text, covers));
    let runs: Vec<DocRun<'_>> = match (gap, sample.covers) {
        (None, Some(covers)) if letters && sample.text.chars().any(|c| lacks(covers, c)) => {
            // Runs of what the face draws, and of what it lacks in the interface face, marked.
            let missing = |text: &str| DocRun::new(text.to_owned(), FontRef::proportional(), size, DataColor::new(marks.0));
            let mut runs = Vec::new();
            let mut from = 0;
            let mut lacking = false;
            for (at, c) in sample.text.char_indices() {
                // Spaces stay with the run they are in.
                let lacks_c = if c.is_whitespace() { lacking } else { lacks(covers, c) };
                if lacks_c != lacking {
                    if from < at {
                        let part = &sample.text[from..at];
                        runs.push(if lacking { missing(part) } else { face(part) });
                    }
                    from = at;
                    lacking = lacks_c;
                }
            }
            if from < sample.text.len() {
                let part = &sample.text[from..];
                runs.push(if lacking { missing(part) } else { face(part) });
            }
            runs
        }
        (Some(gap), Some(covers)) => {
            // Runs of what the face draws, and a clear stand-in in the interface face for each
            // character it lacks, which the interface fonts would otherwise draw.
            let stand_in = DocRun::new(gap.to_string(), FontRef::proportional(), size, DataColor::new(Color32::TRANSPARENT));
            let mut runs = Vec::new();
            let mut from = 0;
            for (at, c) in sample.text.char_indices() {
                if lacks(covers, c) {
                    if from < at {
                        runs.push(face(&sample.text[from..at]));
                    }
                    runs.push(stand_in.clone());
                    from = at + c.len_utf8();
                }
            }
            if from < sample.text.len() {
                runs.push(face(&sample.text[from..]));
            }
            runs
        }
        _ => vec![DocRun::new(sample.text, sample.font.clone(), size, sample.color).coords(sample.coords).features(sample.features)],
    };
    let doc = DocText { wrap: breaks.wrap, align: breaks.side.align(), elide: breaks.elide, ..DocText::new(&runs) };
    let laid = painter.layout(&doc);
    let mut galley = laid.galley;
    if let (true, Some(width)) = (breaks.justify, breaks.wrap) {
        justify(&mut galley, width, breaks.side);
    }
    Laid { galley, first_baseline: laid.first_baseline, gap, marks, size }
}

/// Whether the face of `covers` lacks `c`, which then shows as a box. Spaces and controls are
/// left to the layout.
fn lacks(covers: &Coverage, c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && !covers.contains(c)
}

/// The character that stands in for those of `text` the face of `covers` lacks: one the face
/// lacks too, so each of its glyphs in the layout is a stand-in. `None` when the face has
/// every character of `text`, or every candidate. A candidate with no ink (the figure space) comes
/// first: the interface face's glyph for a visible character would count in the fit of the
/// sample to its band, and shrink a sample whose own face has a tall line.
fn stand_in_for(text: &str, covers: &Coverage) -> Option<char> {
    const CANDIDATES: [char; 4] = ['\u{2007}', '\u{25A1}', '\u{FFFD}', '\u{2610}'];
    if !text.chars().any(|c| lacks(covers, c)) {
        return None;
    }
    CANDIDATES.into_iter().find(|c| !covers.contains(*c) && !text.contains(*c))
}

/// The height of a missing character's box, as a share of the sample's size: about a capital's.
const BOX_HEIGHT: f32 = 0.7;

/// Draws a filled, outlined box over each stand-in of `laid`, laid out with its top left at `at`.
fn paint_gaps(painter: &ContentPainterCx<'_>, clip: Rect, at: Pos2, laid: &Laid) {
    let Some(gap) = laid.gap else { return };
    painter.clipped(clip, |cx| {
        cx.with_draw(|draw| {
            // A box is as tall as a capital of the sample face at its size and stands on the
            // sample face's baseline in its row. The stand-in glyph's own ascent and baseline
            // belong to the interface face.
            let height = laid.size * BOX_HEIGHT;
            for placed in &laid.galley.rows {
                let row_baseline = placed.row.glyphs.iter().find(|glyph| glyph.chr != gap).map(|glyph| glyph.pos.y);
                for glyph in placed.row.glyphs.iter().filter(|glyph| glyph.chr == gap) {
                    let baseline = at + placed.pos.to_vec2() + Vec2::new(glyph.pos.x, row_baseline.unwrap_or(glyph.pos.y));
                    let width = glyph.advance_width * 0.8;
                    let left = baseline.x + (glyph.advance_width - width) / 2.0;
                    let rect = Rect::from_min_max(Pos2::new(left, baseline.y - height), Pos2::new(left + width, baseline.y));
                    let (outline, fill) = laid.marks;
                    draw.data_fill(&PaintShape::Rect(rect, Default::default()), DataColor::new(fill));
                    draw.stroke(&PaintShape::Rect(rect, Default::default()), StrokeWidth::Thin, DataColor::new(outline));
                }
            }
        });
    });
}

/// The text the interface face's line is laid out with for a band's baseline: any letter gives
/// the face's line.
const BASELINE_PROBE: &str = "x";

/// The most times a sample is laid out smaller to fit its band. A glyph's ink covers whole device
/// pixels, so a face scaled by the ratio its ink crossed by can still cross by a pixel; the next
/// step settles it.
const FIT_STEPS: usize = 3;

/// A sample laid out for its band: the layout and the baseline it sits on, below the band's top.
struct SampleLine {
    /// The sample at the size it is drawn at.
    laid: Laid,
    /// The band's baseline, from its top.
    baseline: f32,
}

/// `sample` for a band `band` high, cut with an ellipsis where `room` does not fit it; without
/// `room` it stays whole, for the painter to clip. Every face sits on one baseline: that of the
/// interface face's line at the asked size centred in the band. With [`Fit::Band`] the sample is
/// laid out at its size, or, where its ink would cross the band's top or bottom from that
/// baseline, at the largest size whose ink stays inside the band; with [`Fit::Exact`] always at its
/// size.
fn sample_line(painter: &ContentPainterCx<'_>, sample: Sample<'_>, band: f32, room: Option<f32>, fit: Fit) -> SampleLine {
    let probe = [DocRun::new(BASELINE_PROBE, FontRef::proportional(), sample.points, sample.color)];
    let line = painter.layout(&DocText::new(&probe));
    let baseline = (band - line.size().y) / 2.0 + line.first_baseline;
    let breaks = Breaks { wrap: room, elide: room.is_some(), ..Breaks::LINE };
    let mut size = sample.points;
    let mut laid = lay_out(painter, &sample, size, breaks);
    if fit == Fit::Band {
        for _ in 0..FIT_STEPS {
            let ink = laid.galley.mesh_bounds;
            if !ink.is_positive() {
                break;
            }
            let above = laid.first_baseline - ink.top();
            let below = ink.bottom() - laid.first_baseline;
            let share = share(baseline, above).min(share(band - baseline, below));
            if share >= 1.0 || share <= 0.0 {
                break;
            }
            size *= share;
            laid = lay_out(painter, &sample, size, breaks);
        }
    }
    SampleLine { laid, baseline }
}

/// The share of `ink` that `room` holds, at most all of it.
fn share(room: f32, ink: f32) -> f32 {
    if ink > room { room / ink } else { 1.0 }
}

/// `name` in its own face on one line in the band `rect`, at the reading start of `rect`, cut
/// with an ellipsis where it is wider, smaller where its ink would cross the band.
pub fn paint_name(painter: &ContentPainterCx<'_>, rect: Rect, name: Sample<'_>) {
    let line = sample_line(painter, name, rect.height(), Some(rect.width()), Fit::Band);
    place(painter, rect, line, name.text, SampleAlign::Start);
}

/// `sample` on one line in the band `rect`, placed across `rect` by `align`, smaller where its ink
/// would cross the band's top or bottom ([`sample_line`]). A sample wider than `rect` starts at its
/// reading start and is clipped at the other edge, as type on a page runs off it. The sample keeps
/// its own direction whatever the interface's: its reading start is the right edge for a
/// right-to-left sample.
pub fn paint_line(painter: &ContentPainterCx<'_>, rect: Rect, sample: Sample<'_>, align: SampleAlign) {
    let line = sample_line(painter, sample, rect.height(), None, Fit::Band);
    place(painter, rect, line, sample.text, align);
}

/// [`paint_line`] at exactly the asked size: ink past the band is clipped, never shrunk. For
/// previews whose size is the point, such as a waterfall of sizes.
pub fn paint_exact(painter: &ContentPainterCx<'_>, rect: Rect, sample: Sample<'_>, align: SampleAlign) {
    let line = sample_line(painter, sample, rect.height(), None, Fit::Exact);
    place(painter, rect, line, sample.text, align);
}

/// The baseline [`paint_exact`] puts `sample` on in the band `rect`, as its distance below the
/// band's top.
pub fn exact_baseline(painter: &ContentPainterCx<'_>, rect: Rect, sample: Sample<'_>) -> f32 {
    sample_line(painter, sample, rect.height(), None, Fit::Exact).baseline
}

/// The least share of its size a wrapped sample shrinks to so that all of it fits its rect. No
/// sample shrinks below the smallest sample size a user can choose ([`SAMPLE_SIZES`]).
const LEAST_WRAPPED_SHARE: f32 = 0.5;

/// The halvings of the size range a wrapped sample's fit is found in. Each lays the sample out at a
/// size of its own, whose glyphs take room in the font atlas, so they are few and stop on whole
/// points, which the tiles share.
const WRAP_FIT_STEPS: usize = 3;

/// What a shortened sample ends with, and what it ends with in a face without that character.
const ELLIPSIS: &str = "…";
const STOPS: &str = "...";

/// `sample` wrapped to the width of `rect`, the lines placed across `rect` by `align` and the block
/// centred in its height. All of the text shows: where its lines at its size are more than the
/// height holds, it is set at a smaller size in whole points, down to [`LEAST_WRAPPED_SHARE`] of
/// it, the largest found in [`WRAP_FIT_STEPS`] whose lines all fit. A text that doesn't fit even
/// then shows as much of its start as does, ended with an ellipsis. Blank lines at the end of the
/// text are no part of it. A face whose first line does not fit the height shows on one line ([`paint_line`]).
pub fn paint_wrapped_sample(painter: &ContentPainterCx<'_>, rect: Rect, sample: Sample<'_>, align: SampleAlign) {
    let sample = Sample { text: sample.text.trim_end(), ..sample };
    let breaks = Breaks::wrapped(rect.width(), align, sample.text);
    let height = rect.height();
    let fits = |laid: &Laid| laid.fits(height);
    let at = |size: f32| lay_out(painter, &sample, size, breaks);
    let whole = at(sample.points);
    let laid = if fits(&whole) {
        whole
    } else {
        let floor = (*SAMPLE_SIZES.start() as f32).min(sample.points);
        let least = at((sample.points * LEAST_WRAPPED_SHARE).ceil().max(floor).min(sample.points));
        if fits(&least) {
            // Between the least size, which fits, and the asked one, which doesn't.
            let (mut fitting, mut over) = (least, sample.points);
            for _ in 0..WRAP_FIT_STEPS {
                let middle = ((fitting.size + over) / 2.0).floor();
                if middle <= fitting.size {
                    break;
                }
                let laid = at(middle);
                if fits(&laid) { fitting = laid } else { over = laid.size }
            }
            fitting
        } else {
            let Some(cut) = shortened(&least, sample, height, |text| lay_out(painter, &Sample { text, ..sample }, least.size, breaks)) else {
                paint_line(painter, rect, sample, align);
                return;
            };
            cut
        }
    };
    let rows = &laid.galley.rows;
    let Some(last) = rows.iter().take_while(|row| row.max_y() <= height).last() else {
        paint_line(painter, rect, sample, align);
        return;
    };
    let block_height = last.max_y();
    let top = rect.top() + (height - block_height) / 2.0;
    let block = Rect::from_min_size(Pos2::new(rect.left(), top), craft::egui::vec2(rect.width(), block_height));
    let x = rect.left() + (rect.width() - laid.size().x).max(0.0) * breaks.side.share();
    let clip = block.intersect(painter.painter.clip_rect());
    painter.painter.with_clip_rect(clip).galley(Pos2::new(x, top), Arc::clone(&laid.galley), painter.ink());
    paint_gaps(painter, clip, Pos2::new(x, top), &laid);
}

/// The start of `sample`'s text and an ellipsis, laid out by `lay_out`: as many of its characters,
/// each whole with its marks, as leave every line inside `height`. `whole` is the whole text laid
/// out the same way. `None` when not even one character fits.
fn shortened(whole: &Laid, sample: Sample<'_>, height: f32, lay_out: impl Fn(&str) -> Laid) -> Option<Laid> {
    let rows = whole.galley.rows.iter().take_while(|row| row.max_y() <= height);
    let chars: usize = rows.map(|row| row.char_count_including_newline().0).sum();
    let ellipsis = if sample.covers.is_none_or(|covers| !ELLIPSIS.chars().any(|c| lacks(covers, c))) { ELLIPSIS } else { STOPS };
    let end = sample.text.char_indices().nth(chars).map_or(sample.text.len(), |(at, _)| at);
    // The lines that fit are full, so the last characters make room for the ellipsis: a text
    // without spaces has no word to drop, so they go one at a time.
    starts(sample.text, end).map(|kept| lay_out(&format!("{kept}{ellipsis}"))).find(|laid| laid.fits(height))
}

/// The starts of `text` up to the byte `end`, longest first, each ending in a whole character as
/// readers see it (a letter with its marks, a flag) that isn't a space.
fn starts(text: &str, end: usize) -> impl Iterator<Item = &str> {
    let ends: Vec<usize> = text
        .grapheme_indices(true)
        .filter(|(_, character)| !character.trim().is_empty())
        .map(|(at, character)| at + character.len())
        .take_while(|to| *to <= end)
        .collect();
    ends.into_iter().rev().filter_map(move |to| text.get(..to))
}

/// A sample laid out as a block of lines, and where the block's top left sits.
pub struct Block {
    pub galley: Arc<Galley>,
    pub at: Pos2,
    /// The stand-in for the characters the face lacks; its ink and the size it is laid out at follow.
    pub gap: Option<char>,
    marks: (Color32, Color32),
    size: f32,
}

/// Draws a filled, outlined box, inside `clip`, over each character of `block` its face lacks: the
/// galley leaves them blank. The galley itself is painted by the caller.
pub fn paint_block_gaps(painter: &ContentPainterCx<'_>, clip: Rect, block: &Block) {
    let laid = Laid { galley: Arc::clone(&block.galley), first_baseline: 0.0, gap: block.gap, marks: block.marks, size: block.size };
    paint_gaps(painter, clip, block.at, &laid);
}

/// `sample` at exactly its size, wrapped to the width of `rect` from its top, the lines placed
/// across `rect` by `align` in the text's own direction. For text typed in the face: lines that
/// don't fit the height run past it rather than shrink.
pub fn lay_out_block(painter: &ContentPainterCx<'_>, rect: Rect, sample: Sample<'_>, align: SampleAlign) -> Block {
    let breaks = Breaks::wrapped(rect.width(), align, sample.text);
    let side = breaks.side;
    let laid = lay_out(painter, &sample, sample.points, breaks);
    let x = rect.left() + (rect.width() - laid.size().x).max(0.0) * side.share();
    Block { galley: laid.galley, at: Pos2::new(x, rect.top()), gap: laid.gap, marks: laid.marks, size: laid.size }
}

/// The side of a sample's band its lines keep to.
#[derive(Clone, Copy)]
enum Side {
    Left,
    Centre,
    Right,
}

impl Side {
    /// The share of the free room before the line.
    fn share(self) -> f32 {
        match self {
            Side::Left => 0.0,
            Side::Centre => 0.5,
            Side::Right => 1.0,
        }
    }

    /// The text alignment that keeps to this side in a left-to-right layout.
    fn align(self) -> HAlign {
        match self {
            Side::Left => HAlign::Start,
            Side::Centre => HAlign::Center,
            Side::Right => HAlign::End,
        }
    }
}

/// The side `align` puts `text` at, read in the text's own direction.
fn side_of(align: SampleAlign, text: &str) -> Side {
    let at_end = match align.line() {
        SampleAlign::Start | SampleAlign::JustifyStart => false,
        SampleAlign::End | SampleAlign::JustifyEnd => true,
        SampleAlign::Centre | SampleAlign::JustifyCentre => return Side::Centre,
    };
    if at_end == reads_rtl(text) { Side::Left } else { Side::Right }
}

/// Stretches each wrapped row of `galley` that ends inside a paragraph to `width`: its first ink
/// at the left edge, its last at the right, the room left over shared out between the spaces
/// among its words. The other rows (a paragraph's last, and a row without a space between its
/// words) keep to `side`. Unchanged unless some row stretches.
fn justify(galley: &mut Arc<Galley>, width: f32, side: Side) {
    let count = galley.rows.len();
    let stretches = |at: usize, placed: &PlacedRow| at + 1 < count && !placed.ends_with_newline;
    if !galley.rows.iter().enumerate().any(|(at, placed)| stretches(at, placed) && words_of(placed).is_some()) {
        return;
    }
    let galley = Arc::make_mut(galley);
    let pixels = galley.pixels_per_point.max(f32::EPSILON);
    let snap = |x: f32| (x * pixels).round() / pixels;
    for (at, placed) in galley.rows.iter_mut().enumerate() {
        let words = if stretches(at, placed) { words_of(placed) } else { None };
        let Some((first, last, spaces)) = words else {
            placed.pos.x = snap((width - placed.size.x).max(0.0) * side.share());
            continue;
        };
        let row = Arc::make_mut(&mut placed.row);
        let order: Vec<usize> = row.visual_order().collect();
        let left = row.glyphs[order[first]].pos.x;
        let ink = row.glyphs[order[last]].max_x() - left;
        let per_space = (width - ink).max(0.0) / spaces as f32;
        let mut passed = 0;
        for (seen, &index) in order.iter().enumerate() {
            let glyph = &mut row.glyphs[index];
            let dx = snap(per_space * passed as f32 - left);
            if seen > first && seen < last && glyph.chr.is_whitespace() {
                passed += 1;
            }
            glyph.pos.x += dx;
            if !glyph.uv_rect.is_nothing() {
                let from = glyph.first_vertex as usize;
                for vertex in row.visuals.mesh.vertices.iter_mut().skip(from).take(4) {
                    vertex.pos.x += dx;
                }
            }
        }
        row.size.x = width;
        row.visuals.mesh_bounds = row.visuals.mesh.calc_bounds();
        placed.pos.x = 0.0;
    }
    galley.rect = galley.rows.iter().fold(Rect::ZERO, |rect, placed| rect.union(placed.rect()));
    galley.mesh_bounds =
        galley.rows.iter().fold(Rect::NOTHING, |bounds, placed| bounds.union(placed.visuals.mesh_bounds.translate(placed.pos.to_vec2())));
}

/// The visual positions of the first and last glyph of `placed` with ink, and how many spaces lie
/// between them; `None` for a row without such a space.
fn words_of(placed: &PlacedRow) -> Option<(usize, usize, usize)> {
    let order: Vec<usize> = placed.visual_order().collect();
    let inked = |&(_, &index): &(usize, &usize)| !placed.glyphs[index].chr.is_whitespace();
    let first = order.iter().enumerate().find(inked)?.0;
    let last = order.iter().enumerate().rev().find(inked)?.0;
    let spaces = order[first..last].iter().filter(|&&index| placed.glyphs[index].chr.is_whitespace()).count();
    (spaces > 0).then_some((first, last, spaces))
}

/// Paints `line` on its baseline in `rect`, placed across it by `align` in the direction of `text`,
/// or from its reading start where it is wider than `rect`; clipped to `rect`.
fn place(painter: &ContentPainterCx<'_>, rect: Rect, line: SampleLine, text: &str, align: SampleAlign) {
    let free = rect.width() - line.laid.size().x;
    let side = if free < 0.0 { side_of(SampleAlign::Start, text) } else { side_of(align, text) };
    let at = Pos2::new(rect.left() + free * side.share(), rect.top() + line.baseline - line.laid.first_baseline);
    let clip = rect.intersect(painter.painter.clip_rect());
    painter.painter.with_clip_rect(clip).galley(at, Arc::clone(&line.laid.galley), painter.ink());
    paint_gaps(painter, clip, at, &line.laid);
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use craft::egui::Color32;
    use craft::host::{AppInfo, Host, ManualJobs};
    use craft::ui::runtime::env::Env;
    use craft::ui::testing::Frames;
    use craft_font_library::{Installed, scan};
    use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};
    use skrifa::MetadataProvider as _;

    use super::*;
    use crate::library::flow_tests::temp_folder;

    /// Runs `measure` in a frame over a painter whose document face is Ubuntu Light, once the
    /// face has loaded.
    fn with_face<R>(measure: impl Fn(&ContentPainterCx<'_>, &FontRef) -> R) -> R {
        let jobs = Arc::new(ManualJobs::new());
        let host = Arc::new(Host::builder(AppInfo { id: "faces-test", name: "Faces test", version: "0" }).jobs(jobs.clone()).build());
        let mut frames = Frames::new();
        frames.host(host);
        let out = RefCell::new(None);
        for _ in 0..2 {
            frames.frame(Vec::new(), |ui| {
                let env = Env::of(ui);
                let cx = ContentPainterCx::new(ui.painter().clone(), &env, env.ink);
                let state = cx.document_face("test:ubuntu", || || Some(FaceBytes::new(Arc::from(UBUNTU_LIGHT), 0)));
                if let FaceState::Ready(font) = state {
                    *out.borrow_mut() = Some(measure(&cx, &font));
                }
            });
            jobs.run_all();
        }
        out.into_inner().expect("the face loaded")
    }

    /// A band shorter than a 40-point sample's ink, though taller than its capitals.
    const BAND: f32 = 30.0;

    #[test]
    fn features_change_the_sample_and_only_band_fitting_shrinks_it() {
        let ink = DataColor::new(Color32::BLACK);
        let (plain, proportional, absent, (tall, tall_ink), band, exact) = with_face(|cx, font| {
            let size = |sample: &Sample<'_>| lay_out(cx, sample, sample.points, Breaks::LINE);
            let figures = Sample::new("1111", font, 40.0, ink);
            let tall = Sample::new("Égy", font, 40.0, ink);
            let fitted = |fit| sample_line(cx, tall, BAND, None, fit).laid.size();
            let whole = size(&tall);
            (
                size(&figures).size(),
                size(&Sample { features: &[(*b"pnum", 1)], ..figures }).size(),
                size(&Sample { features: &[(*b"smcp", 1)], ..figures }).size(),
                (whole.size(), whole.galley.mesh_bounds.height()),
                fitted(Fit::Band),
                fitted(Fit::Exact),
            )
        });
        // Ubuntu's figures are tabular by default; proportional ones make "1" narrower.
        assert!(proportional.x < plain.x, "pnum narrows the figures: {proportional:?} against {plain:?}");
        // A feature the face lacks lays out as the default does, line height and all.
        assert_eq!(absent, plain, "the feature path lays out like the default one");
        assert!(tall_ink > BAND, "the sample's ink is taller than the band");
        assert!(band.x < tall.x, "a band shorter than the ink shrinks a fitted sample");
        assert_eq!(exact, tall, "an exact sample keeps its size in the same band");
    }

    /// Document faces loaded on the caller's thread as they are first asked for, by key.
    #[derive(Default)]
    struct Loads(RefCell<HashMap<String, Option<FaceBytes>>>);

    impl FacesCx for Loads {
        fn document_face<L>(&self, key: &str, job: impl FnOnce() -> L) -> FaceState
        where
            L: FnOnce() -> Option<FaceBytes> + Send + 'static,
        {
            match self.0.borrow_mut().entry(key.to_owned()).or_insert_with(|| job()()) {
                Some(_) => FaceState::Ready(FontRef::named(key)),
                None => FaceState::Unavailable,
            }
        }

        fn document_face_bytes(&self, key: &str) -> Option<FaceBytes> {
            self.0.borrow().get(key).cloned().flatten()
        }
    }

    #[test]
    fn a_text_is_shortened_by_whole_characters_and_never_ends_in_a_space() {
        // A letter with an accent after it, a consonant with its vowel sign, a flag, and a family
        // joined out of four people.
        let characters = ["a", "e\u{301}", "\u{915}\u{93F}", "\u{E01}\u{E33}", "🇹🇼", "👨\u{200D}👩\u{200D}👧\u{200D}👦"];
        let text = characters.join(" ");
        let whole: Vec<String> = (1..=characters.len()).rev().map(|n| characters[..n].join(" ")).collect();
        assert_eq!(starts(&text, text.len()).collect::<Vec<_>>(), whole);
        // A line can end inside a character: what is kept ends before it.
        for (end, _) in text.char_indices() {
            let kept: Vec<&str> = starts(&text, end).collect();
            assert!(kept.iter().all(|kept| kept.len() <= end && whole.iter().any(|whole| whole == kept)), "{end}: {kept:?}");
        }
        assert_eq!(starts("abc", 2).collect::<Vec<_>>(), ["ab", "a"]);
        assert_eq!(starts(" \n", 2).count(), 0);
    }

    #[test]
    fn a_cut_holds_the_ellipsis_a_shortened_sample_ends_with() {
        let cut = CutChars::of("永").codepoints;
        assert!(['永', '…', '.'].iter().all(|c| cut.contains(&u32::from(*c))), "{cut:?}");
    }

    #[test]
    fn a_face_of_a_file_over_the_whole_file_limit_is_drawn_from_a_cut_for_its_sample() {
        let fonts = temp_folder("faces-cut");
        std::fs::write(fonts.0.join("Hack-Regular.ttf"), HACK_REGULAR).expect("a font is written");
        let roots = [fonts.0.clone()];
        let snapshot = Snapshot::build(0, &roots, Arc::new(Installed::default()), scan(&roots).into_iter().map(Arc::new));
        let face = snapshot.families.first().and_then(|family| snapshot.faces_of(family).first()).expect("the face is listed");
        let file = HACK_REGULAR.len() as u64;
        let (loader, registry, text) = (FaceLoader::default(), Loads::default(), "Hamburg");
        let drawn = |whole_file_max: u64| {
            assert!(matches!(loader.shown_within(&registry, &snapshot, face, text, whole_file_max), Shown::Ready(_)), "the sample is drawn");
            let loads = registry.0.borrow();
            let (key, bytes) = loads.iter().find_map(|(key, bytes)| Some((key.clone(), bytes.clone()?))).expect("a face is loaded");
            drop(loads);
            registry.0.borrow_mut().clear();
            (key, bytes)
        };
        let (key, cut) = drawn(file - 1);
        assert!(key.contains(" cut:"), "a file over the limit is cut: {key}");
        let font = skrifa::FontRef::from_index(&cut.bytes, cut.index).expect("the cut is a font");
        assert!(text.chars().all(|c| font.charmap().map(c).is_some()), "the cut draws the sample");
        assert!(font.charmap().map('Q').is_none(), "the cut holds only the sample's characters");
        assert!(cut.bytes.len() as u64 * 4 < file, "the registry holds far less than the file");
        let (key, whole) = drawn(file);
        assert!(!key.contains(" cut:") && whole.bytes.len() as u64 == file, "a file at the limit is drawn whole");
    }

    #[test]
    fn a_font_put_in_the_place_of_another_is_drawn_and_read_from_its_own_file() {
        let fonts = temp_folder("faces-replaced");
        let path = fonts.0.join("Font.ttf");
        let roots = [fonts.0.clone()];
        let (loader, registry) = (FaceLoader::default(), Loads::default());
        // What the sample is drawn from, and what the Glyphs and Info tabs read. The registry keeps
        // the face before, as it does while its budget lasts.
        let read = |font: &[u8]| {
            std::fs::write(&path, font).expect("a font is written");
            let snapshot = Snapshot::build(0, &roots, Arc::new(Installed::default()), scan(&roots).into_iter().map(Arc::new));
            let face = snapshot.families.first().and_then(|family| snapshot.faces_of(family).first()).expect("the face is listed");
            assert!(matches!(loader.shown(&registry, &snapshot, face, "Hamburg"), Shown::Ready(_)), "the sample is drawn");
            let drawn = registry.document_face_bytes(&format!("lib:{}", face.id)).expect("the face is loaded").bytes;
            let (file, _) = snapshot.preferred(face).expect("the face has a file");
            (drawn, loader.bytes(&file.key).expect("the file is read"))
        };
        for font in [HACK_REGULAR, epaint_default_fonts::UBUNTU_LIGHT] {
            let (drawn, bytes) = read(font);
            assert!(*drawn == *font, "the sample is drawn from the file that is there now");
            assert!(*bytes == *font, "the glyphs and facts are those of the file that is there now");
            assert!(Arc::ptr_eq(&drawn, &bytes), "one file's bytes are shared");
        }
    }

    /// Right to left on, a sample at the start keeps to the right whatever it reads; off, to the side
    /// its first letter reads from, whichever line that is on.
    #[test]
    fn a_sample_keeps_to_the_side_its_first_letter_reads_from() {
        use crate::library::samples::{Pick, align_for};
        let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627}";
        let on = Pick { rtl: true };
        let right = |align, text: &str| side_of(align, text).share() > 0.5;
        for start in ["", "1.\n", "\n", "\u{2014}\r\n", "7\u{2028}", "7\u{2029}", "1.\n2.\n"] {
            let (rtl, ltr) = (format!("{start}{arabic}\nHello"), format!("{start}Hello\n{arabic}"));
            for align in [SampleAlign::Start, SampleAlign::JustifyStart] {
                assert!(right(align, &rtl), "{rtl:?}");
                assert!(!right(align, &ltr), "{ltr:?}");
                for text in [&rtl, &ltr] {
                    assert!(right(align_for(align, text, on), text), "right to left on: {text:?}");
                }
            }
            assert!(!right(SampleAlign::End, &rtl), "{rtl:?}");
        }
        for text in ["", "123", "\u{661}\u{662}\u{663}", "\u{2067}\u{645}\u{2069}"] {
            assert!(right(align_for(SampleAlign::Start, text, on), text), "right to left on: {text:?}");
        }
    }
}
