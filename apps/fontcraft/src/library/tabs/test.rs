//! The details pane's Test tab: the face tried on text, in one of two layouts. Waterfall draws
//! the list toolbar's sample at a ladder of sizes, one line each at its exact size. Text is a
//! paragraph the user types, drawn in the face as it is typed at one size and wrapped to the tab;
//! the paragraph is saved in `[tester]` and is the same for every family, which shows its sample
//! sentence until the user types. Both use the preview's style, features and axis values, and with
//! Show default below each line shows again under it in muted ink without the features and axes.

use std::ops::Range;
use std::sync::Arc;

use craft::behavior::kurbo::Point;
use craft::egui::epaint::text::{CharIndex, PlacedRow};
use craft::egui::{Pos2, Rect, Shape, Ui, UiBuilder, pos2};
use craft::text::ui::editor::{
    CaretAffinity, CaretLine, EditKind, EditorEnd, EditorMode, HostLine, HostRun, TextEditor, TextEditorHost, TextReplacement, TextSelection,
};
use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Segmented};
use craft::ui::contract::{Bind, Entry, Gap, Outcome as _, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Picture, PictureSize, Shade, Text};
use craft::ui::fonts::FontRef;
use craft::ui::layout::GridFit;
use craft::ui::layout_components::{Grid, Row};
use craft::ui::list::ThumbAspect;
use craft::ui::primitives::{ContentPainterCx, FaceRun};
use craft::ui::runtime::env::{Env, Label, UnitKind};
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::style::{DataColor, Span, TypeRole};
use craft::ui::text::NumberField;
use craft::ui::value_drag::Slider;
use craft_font_library::{Coverage, FaceRecord, Family, FamilyKey, Snapshot};

use crate::library::Library;
use crate::library::faces::{Block, Sample, Shown, lay_out_block, paint_block_gaps, paint_exact, sample_face};
use crate::library::facts_cache::Facts;
use crate::library::features_ui;
use crate::library::preview::{Preview, Tag};
use crate::library::samples;
use crate::prefs::{PARAGRAPH_CHARS, SampleAlign, TestLayout, TestPrefs, within};
use crate::words::LibraryWords;

/// The Waterfall's sizes, in points. Sizes over the display's largest drawable size are left out.
const LADDER: [f32; 18] = [8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 21.0, 24.0, 28.0, 32.0, 36.0, 48.0, 60.0, 72.0, 96.0, 120.0];
/// A Waterfall line's band, as a multiple of its size: room for the line gap of most faces.
const LINE_HEIGHT: f32 = 1.4;
/// The Waterfall's columns: the size caption and the sample.
const COLUMNS: [craft::behavior::ColumnWidth; 2] = [craft::behavior::ColumnWidth::Content, craft::behavior::ColumnWidth::fill(1.0).giving_way()];
/// The sizes the paragraph can be drawn at, in points. The glyph atlas holds glyphs up to about this.
const SIZES: std::ops::RangeInclusive<f64> = 8.0..=120.0;

/// Whether the tab is in the pane for `family`. A tab that isn't ready is absent, not disabled.
pub fn ready(snapshot: &Snapshot, family: &Family) -> bool {
    sample_face(snapshot, family).is_some()
}

/// Whether the tab takes the rest of the pane's visible height: the paragraph's editor needs a
/// fixed room; the Waterfall grows with its lines and scrolls with the pane.
pub fn fills_pane(library: &Library) -> bool {
    library.settings.lock().get().test.layout == TestLayout::Text
}

/// Where the keys go when they leave the paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    /// To the control after the paragraph, which has this id: Tab.
    Forward(craft::egui::Id),
    /// To the controls' last one: Shift+Tab and Escape.
    Back,
}

/// The characters `face` maps, which its samples draw; the others show as boxes.
fn coverage_of<'a>(snapshot: &'a Snapshot, face: &FaceRecord) -> Option<&'a Coverage> {
    let (_, scanned) = snapshot.preferred(face)?;
    scanned.traits.as_ref().map(|traits| &traits.coverage).filter(|coverage| !coverage.is_empty())
}

/// Fills the tab's body for the family `key`.
pub fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords, key: &FamilyKey, preview: &mut Preview) {
    let snapshot = Arc::clone(&library.snapshot);
    let Some(family) = snapshot.family(key) else { return };
    let faces: Vec<&FaceRecord> = snapshot.faces_of(family).iter().collect();
    let Some(default) = sample_face(&snapshot, family) else { return };
    let names = library.style_names(&snapshot, &faces, words);
    let saved = library.settings.lock().get().test.clone();
    let mut prefs = saved.clone();
    let mut size = f64::from(prefs.size);
    let list = features_ui::face_entries(library, key, preview);
    let mut face = default;
    let mut back_to = None;
    Row::new().wrap(true).gap(Gap::Item).show(ui, |ui, _| {
        face = super::style_select(ui, words.waterfall_style.clone(), &faces, &names, default, preview);
        let layouts = [Entry::new(TestLayout::Waterfall, words.test_waterfall.clone()), Entry::new(TestLayout::Text, words.test_text.clone())];
        Segmented::new(words.layout.clone(), Bind::bound(&mut prefs.layout), &layouts).show(ui);
        features_ui::names_control(ui, words, ui.scope_id().with("test features"), &list, &mut preview.features);
        if prefs.layout == TestLayout::Text {
            // A slider and its number, side by side like the list toolbar's: a slider field would take
            // the tab's width.
            Slider::new(Bind::bound(&mut size), SIZES).label(words.size.clone()).show(ui);
            let mut typed = Some(size);
            NumberField::new(words.size.clone(), Bind::bound(&mut typed)).range(SIZES).unit_kind(UnitKind::Points).show(ui);
            size = typed.unwrap_or(size);
            crate::library::toolbar::align_select(ui, words, &mut prefs.align);
        }
        let shown = Checkbox::new(Bind::bound(&mut prefs.show_default)).label(words.test_show_default.clone()).show(ui);
        back_to = Some(shown.response().id);
    });
    prefs.size = (size as f32).clamp(*SIZES.start() as f32, *SIZES.end() as f32);
    if prefs != saved {
        if prefs.layout != saved.layout {
            // The pane gives the Text layout a fixed room from the next frame on.
            ui.ctx().request_repaint();
        }
        let next = prefs.clone();
        library.settings.lock().update(|all| all.test = next);
    }
    match prefs.layout {
        TestLayout::Waterfall => waterfall(ui, library, words, family, face, preview, prefs.show_default),
        TestLayout::Text => {
            let target = match paragraph(ui, library, words, family, face, preview, &prefs) {
                Some(Leave::Forward(id)) => Some(id),
                Some(Leave::Back) => back_to,
                None => None,
            };
            if let Some(id) = target {
                focus::request(ui.ctx(), FocusTarget::Id(id));
            }
        }
    }
}

/// The Waterfall: the list toolbar's sample in `face` at each size of the ladder, one line each.
fn waterfall(ui: &mut Ui, library: &Library, words: &LibraryWords, family: &Family, face: &FaceRecord, preview: &Preview, show_default: bool) {
    let snapshot = Arc::clone(&library.snapshot);
    let view = &library.view;
    // Swap Colours is for the font list and the comparison: the ladder keeps the pane's ink on its surface.
    let text = samples::for_family(&view.sample, family.scripts, &family.own_sample, samples::Pick::of(view));
    // A feature turned on shows in the ladder even where the text has none of its characters.
    let text = match library.facts.get(&snapshot, face) {
        Facts::Ready(facts) => features_ui::with_samples(text, &preview.features, &facts),
        _ => text.to_owned(),
    };
    let text = text.as_str();
    let loader = library.faces.clone();
    let covers = coverage_of(&snapshot, face);
    let features: Vec<(Tag, u32)> = preview.features.iter().map(|(tag, value)| (*tag, *value)).collect();
    let coords: Vec<(Tag, f32)> = preview.coords.iter().map(|(tag, value)| (*tag, *value)).collect();
    let largest = FaceRun::largest_size(ui.ctx());
    let width = ui.available_width();
    let bands = if show_default { 2.0 } else { 1.0 };
    Grid::new(&COLUMNS).fill_width().fit(GridFit::Fixed).gap(Gap::Item).show(ui, |ui, _| {
        for size in LADDER.into_iter().filter(|size| *size <= largest) {
            let label = format!("{size}");
            Text::styled(vec![Span::new(label.clone()).tabular()]).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            let name = words.waterfall_line.fill(&[("size", &label), ("text", text)]).to_string();
            let band = size * LINE_HEIGHT;
            let aspect = (width / (band * bands)).max(1.0);
            Picture::painter(name, ThumbAspect::from_ratio(aspect), |cx, rect| {
                let style = cx.style_cx();
                let tokens = style.tokens;
                let (ink, muted) = (style.color(tokens.color.text.normal), style.color(tokens.color.text.muted));
                let Shown::Ready(font) = loader.shown(cx, &snapshot, face, text) else { return };
                let line = Rect::from_min_size(rect.min, craft::egui::vec2(rect.width(), rect.height() / bands));
                let sample = Sample { features: &features, coords: &coords, covers, ..Sample::new(text, &font, size, DataColor::new(ink.egui())) };
                paint_exact(cx, line, sample, SampleAlign::Start);
                if show_default {
                    let plain = Sample { covers, ..Sample::new(text, &font, size, DataColor::new(muted.egui())) };
                    paint_exact(cx, line.translate(craft::egui::vec2(0.0, line.height())), plain, SampleAlign::Start);
                }
            })
            .extent(PictureSize::Fill)
            .show(ui);
        }
    });
}

/// The Text layout: the saved paragraph in `face`, editable, at the saved size and alignment;
/// with Show default below, the paragraph again under it in muted ink. Reset Text under them.
/// Returns where the keys leave the paragraph for, when they do.
fn paragraph(
    ui: &mut Ui,
    library: &Library,
    words: &LibraryWords,
    family: &Family,
    face: &FaceRecord,
    preview: &Preview,
    prefs: &TestPrefs,
) -> Option<Leave> {
    let snapshot = Arc::clone(&library.snapshot);
    let sentence = samples::for_family(&library.view.sample, family.scripts, &family.own_sample, samples::Pick::of(&library.view));
    let text = prefs.text.clone().unwrap_or_else(|| sentence.to_owned());
    let footer_key = ui.scope_id().with("test footer");
    let selection_key = ui.scope_id().with("test selection");
    let footer: f32 = ui.data(|data| data.get_temp(footer_key)).unwrap_or(0.0);
    let room = ui.available_rect_before_wrap();
    let gap = ui.spacing().item_spacing.y;
    let text_room = Rect::from_min_max(room.min, pos2(room.right(), (room.bottom() - footer - gap).max(room.top())));
    let env = Env::of(ui);
    let room_painter = ContentPainterCx::new(ui.painter_at(text_room), &env, env.ink);
    let covers = coverage_of(&snapshot, face);
    let mut ended = None;
    let mut edited = None;
    match library.faces.shown(&room_painter, &snapshot, face, &text) {
        Shown::Ready(font) => {
            let features: Vec<(Tag, u32)> = preview.features.iter().map(|(tag, value)| (*tag, *value)).collect();
            let coords: Vec<(Tag, f32)> = preview.coords.iter().map(|(tag, value)| (*tag, *value)).collect();
            let style = Style { points: prefs.size, align: prefs.align, features, coords, covers };
            // With the default below, the paragraph takes the height its lines need, up to half the
            // room, and its default follows it.
            let area = if prefs.show_default {
                let half = ((text_room.height() - gap) / 2.0).max(0.0);
                let needed = lay_out(&room_painter, &font, &text, &style, text_room).galley.size().y;
                let top = Rect::from_min_size(text_room.min, craft::egui::vec2(text_room.width(), needed.min(half)));
                let below = Rect::from_min_max(pos2(text_room.left(), top.bottom() + gap), text_room.max);
                let painter = ContentPainterCx::new(ui.painter_at(below), &env, env.ink);
                let cx = painter.style_cx();
                let muted = cx.color(cx.tokens.color.text.muted).egui();
                let plain = Sample { covers, ..Sample::new(&text, &font, prefs.size, DataColor::new(muted)) };
                let block = lay_out_block(&painter, below, plain, prefs.align);
                painter.painter.galley(block.at, Arc::clone(&block.galley), muted);
                paint_block_gaps(&painter, below, &block);
                top
            } else {
                text_room
            };
            let painter = ContentPainterCx::new(ui.painter_at(area), &env, env.ink);
            let mut host = Host::new(&painter, font, text, style, area);
            let chars = host.text.chars().count();
            let mut selection: TextSelection = ui.data(|data| data.get_temp(selection_key)).unwrap_or_default();
            if selection.caret > chars || selection.anchor > chars {
                selection = TextSelection::caret_at(chars);
            }
            // The text is painted under the selection the editor fills, after the editor's edits.
            let slot = painter.painter.add(Shape::Noop);
            let out = TextEditor::new(words.test_text.clone(), &mut host, Bind::bound(&mut selection))
                .mode(EditorMode::FieldLines)
                .returns_focus(false)
                .show_at(ui, area);
            painter.painter.set(slot, Shape::galley(host.block.at, Arc::clone(&host.block.galley), painter.ink()));
            paint_block_gaps(&painter, area, &host.block);
            ui.data_mut(|data| data.insert_temp(selection_key, selection));
            ended = out.ended;
            if out.changed {
                edited = Some(host.text);
                // The paragraph's room follows its lines from the next frame on.
                ui.ctx().request_repaint();
            }
        }
        Shown::Loading => {}
        Shown::TooLarge => unavailable(ui, text_room, words.too_large.clone()),
        Shown::Unavailable => unavailable(ui, text_room, words.unreadable.clone()),
    }
    if let Some(text) = edited {
        library.settings.lock().update(|all| all.test.text = Some(text));
    }

    let below = Rect::from_min_max(pos2(room.left(), text_room.bottom() + gap), room.max);
    let reset = ui.scope_builder(UiBuilder::new().max_rect(below), |ui| Button::new(words.tester_reset.clone()).show(ui)).inner;
    let height = reset.response.rect.height();
    if (height - footer).abs() > 0.5 {
        ui.data_mut(|data| data.insert_temp(footer_key, height));
        ui.ctx().request_repaint();
    }
    if reset.clicked() {
        library.settings.lock().update(|all| all.test.text = None);
        ui.data_mut(|data| data.remove::<TextSelection>(selection_key));
    }
    match ended {
        Some(EditorEnd::Next) => Some(Leave::Forward(reset.response.id)),
        Some(EditorEnd::Previous | EditorEnd::Commit | EditorEnd::Cancel) => Some(Leave::Back),
        _ => None,
    }
}

/// Says in `area` why the face can't be drawn.
fn unavailable(ui: &mut Ui, area: Rect, why: Label) {
    ui.scope_builder(UiBuilder::new().max_rect(area), |ui| Text::new(why).shade(Shade::Muted).show(ui));
}

/// How the paragraph is set.
struct Style<'a> {
    points: f32,
    align: SampleAlign,
    features: Vec<(Tag, u32)>,
    coords: Vec<(Tag, f32)>,
    /// The characters the face maps; the others show as boxes.
    covers: Option<&'a Coverage>,
}

/// The paragraph as the editor sees it: laid out in the face as a block in the tab's text
/// area, laid out again after each edit. Geometry is in screen points; the editor is not on a
/// canvas, so its document units are the screen's.
struct Host<'a> {
    painter: &'a ContentPainterCx<'a>,
    font: FontRef,
    text: String,
    style: Style<'a>,
    area: Rect,
    block: Block,
}

impl<'a> Host<'a> {
    fn new(painter: &'a ContentPainterCx<'a>, font: FontRef, text: String, style: Style<'a>, area: Rect) -> Self {
        let block = lay_out(painter, &font, &text, &style, area);
        Host { painter, font, text, style, area, block }
    }

    /// The chars of each laid-out row, without its line break.
    fn rows(&self) -> Vec<Range<usize>> {
        let mut start = 0;
        self.block
            .galley
            .rows
            .iter()
            .map(|placed| {
                let row = start..start + placed.row.glyphs.len();
                start += placed.char_count_including_newline().0;
                row
            })
            .collect()
    }

    /// The laid-out row `line`, placed on the screen: its left edge's x and its top and bottom.
    fn placed(&self, line: usize) -> Option<(&PlacedRow, f32, f32, f32)> {
        let placed = self.block.galley.rows.get(line)?;
        let at = self.block.at;
        Some((placed, at.x + placed.pos.x, at.y + placed.min_y(), at.y + placed.max_y()))
    }

    /// The screen x of the caret before char `column` of row `line`.
    fn x_of(&self, line: usize, column: usize) -> f32 {
        self.placed(line).map_or(self.block.at.x, |(placed, left, ..)| left + placed.row.x_offset(CharIndex(column)))
    }

    /// The char of row `line` nearest the screen x `x`, in the host's text.
    fn char_at(&self, rows: &[Range<usize>], line: usize, x: f32) -> usize {
        let Some(((placed, left, ..), chars)) = self.placed(line).zip(rows.get(line)) else { return 0 };
        chars.start + placed.row.char_at(x - left).0.min(chars.len())
    }

    /// The baseline of row `line` on the screen.
    fn baseline(&self, line: usize) -> f32 {
        let Some((placed, _, top, bottom)) = self.placed(line) else { return self.block.at.y };
        placed.row.glyphs.first().map_or(bottom, |glyph| top + glyph.pos.y)
    }
}

/// The text of `host` laid out in its face for its area.
fn lay_out(painter: &ContentPainterCx<'_>, font: &FontRef, text: &str, style: &Style<'_>, area: Rect) -> Block {
    let sample = Sample {
        features: &style.features,
        coords: &style.coords,
        covers: style.covers,
        ..Sample::new(text, font, style.points, DataColor::new(painter.ink()))
    };
    lay_out_block(painter, area, sample, style.align)
}

/// The row holding `offset`; at a soft wrap, the row ending there for an upstream caret.
fn row_of(rows: &[Range<usize>], offset: usize, affinity: CaretAffinity) -> usize {
    if affinity == CaretAffinity::Upstream
        && let Some(line) = rows.windows(2).position(|pair| pair[0].end == offset && pair[1].start == offset)
    {
        return line;
    }
    rows.iter().rposition(|row| row.start <= offset).unwrap_or(0)
}

/// The side of a soft wrap `offset` on row `line` belongs to: upstream at the end of a row that
/// the next one continues.
fn side_at(rows: &[Range<usize>], offset: usize, line: usize) -> CaretAffinity {
    let shared = rows.get(line).is_some_and(|row| row.end == offset) && rows.get(line + 1).is_some_and(|next| next.start == offset);
    if shared { CaretAffinity::Upstream } else { CaretAffinity::Downstream }
}

/// The byte of char `at` in `text`, or its end.
fn byte_of(text: &str, at: usize) -> usize {
    text.char_indices().nth(at).map_or(text.len(), |(byte, _)| byte)
}

impl TextEditorHost for Host<'_> {
    fn text(&self) -> &str {
        &self.text
    }

    /// What would make the paragraph longer than [`PARAGRAPH_CHARS`] is left out of `text`.
    fn replace(&mut self, range: Range<usize>, text: &str, _kind: EditKind) -> Option<TextReplacement> {
        let kept = self.text.chars().count().saturating_sub(range.len());
        let text = within(text, PARAGRAPH_CHARS.saturating_sub(kept));
        let (from, to) = (byte_of(&self.text, range.start), byte_of(&self.text, range.end));
        self.text.replace_range(from..to, text);
        self.block = lay_out(self.painter, &self.font, &self.text, &self.style, self.area);
        let end = range.start + text.chars().count();
        Some(TextReplacement::new(range.start..end, TextSelection::caret_at(end)))
    }

    fn hit(&mut self, at: Point) -> (usize, usize) {
        let rows = self.rows();
        let y = at.y as f32;
        let last = rows.len().saturating_sub(1);
        let line = (0..rows.len()).find(|line| self.placed(*line).is_some_and(|(.., bottom)| y <= bottom)).unwrap_or(last);
        (self.char_at(&rows, line, at.x as f32), line)
    }

    fn caret(&mut self, offset: usize, affinity: CaretAffinity) -> Option<CaretLine> {
        let rows = self.rows();
        let line = row_of(&rows, offset, affinity);
        let chars = rows.get(line)?;
        let x = f64::from(self.x_of(line, offset.saturating_sub(chars.start).min(chars.len())));
        let (_, _, top, bottom) = self.placed(line)?;
        Some(CaretLine::new(Point::new(x, f64::from(top)), Point::new(x, f64::from(bottom))))
    }

    fn selection_quads(&mut self, range: Range<usize>) -> Vec<[Point; 4]> {
        let rows = self.rows();
        let mut quads = Vec::new();
        for (line, chars) in rows.iter().enumerate() {
            let (from, to) = (range.start.max(chars.start), range.end.min(chars.end));
            let Some((placed, left, top, bottom)) = self.placed(line).filter(|_| from < to) else { continue };
            let (top, bottom) = (f64::from(top), f64::from(bottom));
            for span in placed.row.x_ranges(CharIndex(from - chars.start)..CharIndex(to - chars.start)) {
                let (x0, x1) = (f64::from(left + span.min), f64::from(left + span.max));
                quads.push([Point::new(x0, top), Point::new(x1, top), Point::new(x1, bottom), Point::new(x0, bottom)]);
            }
        }
        quads
    }

    fn underline_segments(&mut self, range: Range<usize>) -> Vec<[Point; 2]> {
        let rows = self.rows();
        let mut segments = Vec::new();
        for (line, chars) in rows.iter().enumerate() {
            let (from, to) = (range.start.max(chars.start), range.end.min(chars.end));
            let Some((placed, left, _, bottom)) = self.placed(line).filter(|_| from < to) else { continue };
            let baseline = self.baseline(line);
            let y = f64::from(baseline + (bottom - baseline) / 3.0);
            for span in placed.row.x_ranges(CharIndex(from - chars.start)..CharIndex(to - chars.start)) {
                segments.push([Point::new(f64::from(left + span.min), y), Point::new(f64::from(left + span.max), y)]);
            }
        }
        segments
    }

    fn lines(&mut self) -> Vec<HostLine> {
        let rows = self.rows();
        let mut lines = Vec::with_capacity(rows.len());
        for (line, chars) in rows.into_iter().enumerate() {
            let Some((placed, left, top, bottom)) = self.placed(line) else { continue };
            // The row's own characters: the layout holds a stand-in for each one the face lacks.
            let text: String = self.text.chars().skip(chars.start).take(chars.len()).collect();
            let rect = Rect::from_min_max(Pos2::new(left, top), Pos2::new(left + placed.row.size.x, bottom));
            // One run per stretch of glyphs in one direction.
            let mut runs: Vec<HostRun> = Vec::new();
            let mut stretch: Option<(usize, bool, Vec<f32>, Vec<f32>)> = None;
            let bytes: Vec<usize> = text.char_indices().map(|(byte, _)| byte).chain(std::iter::once(text.len())).collect();
            for (at, glyph) in placed.row.glyphs.iter().enumerate() {
                let rtl = glyph.is_rtl();
                if let Some((start, was, positions, widths)) = stretch.take_if(|(_, was, ..)| *was != rtl) {
                    runs.push(HostRun::new(bytes[start]..bytes[at], was, positions, widths));
                }
                let (_, _, positions, widths) = stretch.get_or_insert_with(|| (at, rtl, Vec::new(), Vec::new()));
                positions.push(glyph.pos.x);
                widths.push(glyph.advance_width);
            }
            if let Some((start, rtl, positions, widths)) = stretch {
                runs.push(HostRun::new(bytes[start]..text.len(), rtl, positions, widths));
            }
            let baseline = self.baseline(line);
            lines.push(HostLine::new(text, chars, rect, baseline, runs));
        }
        lines
    }

    fn line_range(&mut self, line: usize) -> Range<usize> {
        let rows = self.rows();
        rows.get(line.min(rows.len().saturating_sub(1))).cloned().unwrap_or(0..0)
    }

    fn line_step(&mut self, offset: usize, affinity: CaretAffinity, lines: i32) -> (usize, CaretAffinity) {
        let rows = self.rows();
        let line = row_of(&rows, offset, affinity);
        let Some(chars) = rows.get(line) else { return (offset, affinity) };
        let x = self.x_of(line, offset.saturating_sub(chars.start).min(chars.len()));
        let last = rows.len().saturating_sub(1);
        let target = line.saturating_add_signed(lines as isize).min(last);
        let to = self.char_at(&rows, target, x);
        (to, side_at(&rows, to, target))
    }

    fn line_edge(&mut self, offset: usize, affinity: CaretAffinity, end: bool) -> (usize, CaretAffinity) {
        let rows = self.rows();
        let line = row_of(&rows, offset, affinity);
        let Some(chars) = rows.get(line) else { return (offset, affinity) };
        if end { (chars.end, side_at(&rows, chars.end, line)) } else { (chars.start, CaretAffinity::Downstream) }
    }
}
