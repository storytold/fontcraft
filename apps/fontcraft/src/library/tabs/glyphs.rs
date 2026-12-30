//! The details pane's Glyphs tab, from the top: the style, the print row (the glyphs' size on the
//! sheet, Print… and Save as PDF…), the search field beside the cell size, the card of the
//! selected glyph (it large on the face's own baseline, its code point, Unicode name, glyph name
//! and place), the block to show with how many glyphs show, and the grid of the glyphs in outlined
//! cells under a heading for each Unicode block. Double-click or Enter copies a cell's character; a
//! cell's menu and the card's Copy button copy its character, code point, HTML entity or glyph name.

use std::borrow::Cow;
use std::sync::Arc;

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection};
use craft::egui::{Context, CornerRadius, Rect, StrokeKind, Ui, pos2, vec2};
use craft::font_manager::glyphs::{CATEGORIES, GlyphCell, GlyphSource as _, GlyphsWords, ZOOM, glyph_painter};
use craft::theme::variant::Variant;
use craft::ui::buttons::Button;
use craft::ui::contract::{
    Bind, CollectionEvent, Entry, Politeness, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, Trigger, announce,
};
use craft::ui::display::{Picture, PictureSize, Shade, Spinner, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{ThumbAspect, ThumbSize};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::Select;
use craft::ui::primitives::textures::{Priority, Revision, ThumbPaint, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails};
use craft::ui::primitives::{ContentPainterCx, PaintShape, StrokePlace, StrokeWidth};
use craft::ui::runtime::env::{Env, UnitKind};
use craft::ui::runtime::pointer::hover_point_in;
use craft::ui::runtime::{frame, measure};
use craft::ui::style::{DataColor, StyleCx};
use craft::ui::text::{NumberField, TextField};
use craft::ui::tile_grid::{CaptionPlace, GridZoom, PictureEdge, ThumbnailSlider, Tile, TileGrid, TileGroup};
use craft_font_library::{FaceId, FaceRecord, Family, FamilyKey, Snapshot};

use crate::library::commands::LibraryCommand;
use crate::library::faces::sample_face;
use crate::library::glyphs::names;
use crate::library::glyphs::{CategoryNames, CopyWhat, EXTRA, OTHER, Source, Status, copy_text};
use crate::library::preview::Preview;
use crate::library::{Action, Library};
use crate::prefs::GLYPH_SIZES;
use crate::words::LibraryWords;

/// A block's heading and the half-open range of cells it covers.
type Run<'a> = (&'a str, usize, usize);

/// The first of the panel's categories, the whole font.
const ENTIRE_FONT: &str = CATEGORIES[0];
/// The side of the card's glyph, and the width from which the card's facts sit beside it.
const CARD_GLYPH: f32 = 150.0;
const CARD_SIDE_BY_SIDE: f32 = 360.0;
/// Whether the tab is in the pane for `family`. A tab that isn't ready is absent, not disabled.
pub fn ready(snapshot: &Snapshot, family: &Family) -> bool {
    !snapshot.faces_of(family).is_empty()
}

/// The cells as a tile source: a cell's position is its key.
struct Cells<'a>(&'a [GlyphCell]);

impl DisplayOrder<usize> for Cells<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }
}

impl ItemSource<usize> for Cells<'_> {}

/// The face the cells are drawn from: the family and style names key the pictures.
struct Shown<'a> {
    source: &'a Source,
    family: &'a str,
    style: &'a str,
    face: FaceId,
}

/// What the grid reports in a pass.
#[derive(Default)]
struct GridOut {
    activated: Option<GlyphCell>,
    /// The cell a context menu was asked for this pass.
    asked: Option<GlyphCell>,
    /// The grid's response, while a context menu is open on it.
    menu: Option<craft::egui::Response>,
}

/// The heading of `block`.
fn block_name(words: &LibraryWords, block: &str) -> String {
    match block {
        EXTRA => words.glyphs_unencoded.as_str().to_owned(),
        OTHER => words.print_other_block.as_str().to_owned(),
        name => name.to_owned(),
    }
}

/// Fills the tab's body for the family `key`.
pub fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords, key: &FamilyKey, preview: &mut Preview) {
    let snapshot = Arc::clone(&library.snapshot);
    let Some(family) = snapshot.family(key) else { return };
    let faces: Vec<&FaceRecord> = snapshot.faces_of(family).iter().collect();
    let Some(default) = sample_face(&snapshot, family) else { return };
    // The shared style choice picks the face.
    let face = super::shown_face(&faces, default, preview);
    let env = Env::of(ui);
    let gap = env.tokens.space.gap.stack;
    let gw = env.words::<GlyphsWords>();

    // A search shows its matches, else the whole font; the block choice narrows either.
    let glyphs = &mut library.glyphs;
    glyphs.settings.category = Source::search_id(&glyphs.query).unwrap_or_else(|| ENTIRE_FONT.to_owned());
    glyphs.applied.clone_from(&glyphs.query);
    let script_words = words.clone();
    let names = CategoryNames {
        unencoded: words.glyphs_unencoded.as_str().to_owned(),
        search: words.glyphs_matches.fill(&[("query", glyphs.query.trim())]).to_string(),
        no_character: words.glyphs_no_character.as_str().to_owned(),
        script: Box::new(move |code| script_words.script_name(code).as_str().to_owned()),
    };
    let (source, status) = glyphs.source(&snapshot, face, &preview.coords, names);
    measure_again_on_change(ui.ctx(), &mut glyphs.measured, status);

    // The style.
    let mut picked = face.id;
    Row::new().fill_width().show(ui, |ui, _| {
        Text::new(words.glyphs_style.clone()).shade(Shade::Muted).show(ui);
        picked = super::style_select(ui, words.glyphs_style.clone(), &faces, default, preview).id;
    });
    if picked != face.id {
        library.glyphs.target = None;
    }
    ui.add_space(gap);

    // The print row.
    let print_size = library.settings.lock().get().print.glyph_points();
    if let Some(size) = print_row(ui, words, print_size) {
        library.settings.lock().update(|all| all.print.glyph_size = size);
    }
    ui.add_space(gap);

    // The search beside the cell size.
    let glyphs = &mut library.glyphs;
    let mut zoom = f64::from(glyphs.settings.zoom);
    if !(zoom.is_finite() && ZOOM.range().contains(&zoom)) {
        zoom = ZOOM.default_value();
    }
    Row::new().fill_width().show(ui, |ui, _| {
        TextField::search(words.glyphs_search.clone(), Bind::bound(&mut glyphs.query))
            .placeholder(words.glyphs_search_hint.clone())
            // The hint is cut in a narrow pane.
            .tooltip(words.glyphs_search_hint.clone())
            .sizing(Sizing::FillWidth)
            .show(ui);
        ThumbnailSlider::new(gw.zoom.clone(), Bind::bound(&mut zoom), ZOOM).show(ui);
    });
    glyphs.settings.zoom = zoom as f32;
    if glyphs.query != glyphs.applied {
        ui.ctx().request_repaint();
    }
    ui.add_space(gap);

    match status {
        Status::Unavailable => {
            Text::new(words.glyphs_unavailable.clone()).shade(Shade::Muted).show(ui);
            return;
        }
        Status::Loading => {
            let loading = gw.loading.clone();
            Row::new().show(ui, |ui, _| {
                Spinner::new().label(loading.clone()).show(ui);
                Text::new(loading.clone()).shade(Shade::Muted).show(ui);
            });
            return;
        }
        Status::Ready => {}
    }

    // The cells: the whole set, then those of the block chosen.
    let listed = glyphs.cells_of(&source, face.id);
    let all = &listed.cells;
    let chosen = listed.runs.iter().copied().find(|(block, _, _)| *block == glyphs.block);
    if chosen.is_none() && !glyphs.block.is_empty() {
        glyphs.block.clear();
        glyphs.selection = Selection::default();
    }
    // The cells shown, and their runs counted from the first of them.
    let (shown_cells, shown_runs): (&[GlyphCell], Cow<[Run]>) = match chosen {
        Some((block, start, count)) => (&all[start..start + count], Cow::Owned(vec![(block, 0, count)])),
        None => (all, Cow::Borrowed(&listed.runs)),
    };
    // The card always shows the selected cell: with none, the first cell that draws something is
    // selected, so the grid marks and announces the glyph the card shows.
    if glyphs.selection.lead.is_none_or(|at| at >= shown_cells.len())
        && let Some(at) = shown_cells.iter().position(|cell| !matches!(cell, GlyphCell::Char(c) if c.is_whitespace()))
    {
        glyphs.selection = Selection::single(at);
    }

    let family_name = family.name.to_string();
    let shown = Shown { source: &source, family: &family_name, style: &face.style, face: face.id };
    let mut copied: Option<String> = None;
    let focused = glyphs.selection.lead.and_then(|at| shown_cells.get(at).copied().map(|cell| (at, cell)));
    if let Some((at, cell)) = focused {
        copied = card(ui, words, &shown, cell, at, shown_cells);
        ui.add_space(gap);
    }

    // The block to show, and how many glyphs show.
    let current = chosen.map_or("", |(block, _, _)| block);
    let mut block = current;
    Row::new().fill_width().wrap(true).show(ui, |ui, _| {
        let entries: Vec<Entry<&str>> = std::iter::once(Entry::new("", words.glyphs_all_blocks.clone()))
            .chain(listed.runs.iter().map(|&(block, _, _)| Entry::new(block, block_name(words, block))))
            .collect();
        Text::new(words.glyphs_block.clone()).shade(Shade::Muted).show(ui);
        Select::new(words.glyphs_block.clone(), Bind::bound(&mut block), &entries).id(ui.scope_id().with("glyph-block")).show(ui);
        let format = env.format();
        // The total picks the noun's form.
        let total = all.len() as u64;
        let count = words.glyphs_displaying.text(total, &format.integer(total));
        let count = craft::i18n::fmt(&count, &[("shown", &format.integer(shown_cells.len() as u64))]);
        Text::new(count).shade(Shade::Muted).show(ui);
    });
    if block != current {
        glyphs.block = block.to_owned();
        glyphs.selection = Selection::default();
        glyphs.target = None;
        ui.ctx().request_repaint();
    }
    ui.add_space(gap);

    let out = grid(ui, words, &shown, (shown_cells, &*shown_runs), &mut glyphs.selection, &mut glyphs.headings, zoom);

    // The menu stays on the cell it was asked for, whatever the selection does meanwhile.
    if out.asked.is_some() {
        glyphs.target = out.asked;
    }
    if let (Some(opener), Some(cell)) = (&out.menu, glyphs.target) {
        Menu::context(words.glyphs_menu.clone(), opener).show(ui, |ui, _| {
            if let Some(text) = copy_rows(ui, words, &shown, cell) {
                copied = Some(text);
            }
        });
    }
    if let Some(cell) = out.activated {
        glyphs.target = Some(cell);
        match copy_text(cell, CopyWhat::Character) {
            Some(text) => copied = Some(text),
            None => announce(ui.ctx(), words.glyphs_no_character.as_str().to_owned(), Politeness::Polite),
        }
    }
    if let Some(text) = copied {
        library.ask(Action::CopyText(text));
    }
}

/// Notes how the face stands (`status`) in a measuring run, and runs the pass again when it stands
/// otherwise in a real run, as when the face landed after the run that measured the spinner. The
/// pane's bounded body keeps the height a measuring run found and takes it again in later frames,
/// so the grid would stay clipped to the spinner's height; the pass run again measures the body
/// with what it shows.
fn measure_again_on_change(ctx: &Context, measured: &mut Option<Status>, status: Status) {
    if measure::active(ctx) {
        *measured = Some(status);
    } else if measured.is_some_and(|was| was != status) {
        if frame::discardable(ctx) {
            frame::discard_pass(ctx, "the glyph face changed since the tab was measured");
        } else {
            // The frame's last pass paints as it is: the next frame's first pass runs again.
            ctx.request_repaint();
        }
    }
}

/// The print row: the glyphs' size on the sheet, then Print… and Save as PDF…, which fire their
/// commands and are off while a sheet is being printed or saved. Returns the size the user typed.
fn print_row(ui: &mut Ui, words: &LibraryWords, size: f32) -> Option<f32> {
    let ids = ui.scope_id().with("glyph-print");
    let shown = Some(f64::from(size));
    let mut typed = shown;
    Row::new().id(ids).fill_width().wrap(true).show(ui, |ui, _| {
        Text::new(words.glyphs_print_at.clone()).shade(Shade::Muted).show(ui);
        NumberField::new(words.glyphs_print_at.clone(), Bind::bound(&mut typed))
            .range(GLYPH_SIZES)
            .unit_kind(UnitKind::Points)
            .id(ids.with("size"))
            .show(ui);
        Button::new(words.print_button.clone()).command(LibraryCommand::PrintGlyphs).variant(Variant::SECONDARY).id_salt("print-glyphs").show(ui);
        Button::new(words.glyphs_save_pdf.clone())
            .command(LibraryCommand::SaveGlyphsPdf)
            .variant(Variant::SECONDARY)
            .id_salt("save-glyphs-pdf")
            .show(ui);
    });
    let typed = typed.filter(|typed| Some(*typed) != shown)?;
    Some(typed.clamp(*GLYPH_SIZES.start(), *GLYPH_SIZES.end()) as f32)
}

/// The grid of `cells` in outlined cells, a heading over each block of `runs`, its scroll bar always shown;
/// reports the cell activated and the one a menu is open for. `headings` holds where the blocks'
/// headings were in the last pass, and takes where they are in this one.
fn grid(
    ui: &mut Ui,
    words: &LibraryWords,
    shown: &Shown,
    (cells, runs): (&[GlyphCell], &[Run]),
    selection: &mut Selection<usize>,
    headings: &mut Vec<Rect>,
    zoom: f64,
) -> GridOut {
    let env = Env::of(ui);
    let gw = env.words::<GlyphsWords>();
    let ctx = ui.ctx().clone();
    let mut out = GridOut::default();
    if cells.is_empty() {
        Text::new(words.glyphs_empty.clone()).shade(Shade::Muted).show(ui);
        return out;
    }
    // The cells drawn as selected.
    let chosen = selection.clone();
    // A heading stays at the grid's top over the cells that scroll under it, and takes the presses
    // there, while the grid counts the pointer as over the cell.
    let to_screen = ctx.layer_transform_to_global(ui.layer_id()).unwrap_or_default();
    let on_heading = headings.iter().any(|&heading| hover_point_in(&ctx, to_screen * heading).is_some());
    // The group headers are keyed after the cells, whose keys are their positions.
    let groups: Vec<TileGroup<usize>> = runs
        .iter()
        .enumerate()
        .map(|(at, &(block, start, count))| TileGroup::new(cells.len() + at, start, count, block_name(words, block)))
        .collect();
    let grid = TileGrid::<usize>::new(gw.grid.clone())
        .thumb_size(ThumbSize::Medium)
        .zoom(GridZoom::Fixed(zoom))
        .caption(CaptionPlace::None)
        .select(SelectMode::Single)
        .picture_edge(PictureEdge::Framed)
        .groups(&groups)
        .selection(Bind::bound(selection))
        .show_items(ui, &Cells(cells), &mut |key, item| {
            let cell = cells[*key];
            let info = shown.source.describe("", "", cell);
            let name = match cell {
                GlyphCell::Char(c) => gw.cell.fill(&[("char", &c.to_string()), ("code", &format!("{:04X}", u32::from(c)))]),
                GlyphCell::Glyph(id) => {
                    let gid = id.to_string();
                    gw.glyph_cell.fill(&[("name", info.name.as_deref().unwrap_or(gid.as_str())), ("gid", gid.as_str())])
                }
                _ => String::new(),
            };
            // Drawn flat: the cell paints its own box and edge, so the selection is a border on the
            // box, not a ring round it.
            let painter = cell_painter(&ctx, shown, cell, chosen.contains(key), item.row.hovered && !on_heading);
            let tile = Tile::new(name).flat_thumbnail().thumb(ThumbAspect::SQUARE, painter);
            let tip = match cell {
                GlyphCell::Char(c) => names::name_of(c),
                _ => info.note,
            };
            match tip {
                Some(tip) => tile.tooltip(tip),
                None => tile,
            }
        });
    *headings = grid.headers.iter().map(|&(_, heading)| heading).collect();
    for event in &grid.response.events {
        match event {
            CollectionEvent::Activate(key) => out.activated = cells.get(*key).copied().or(out.activated),
            CollectionEvent::ContextMenu(request) => out.asked = cells.get(request.key).copied(),
            _ => {}
        }
    }
    if grid.response.menu.is_some() {
        out.menu = Some(grid.response.response.clone());
    }
    out
}

/// Paints a glyph cell: its box, then the box's own edge, then the glyph. The edge is a thin frame
/// line at rest, the muted line while `hovered`, and a thick accent border while the cell is
/// selected. Drawn inside the box, the border covers no neighbour and doesn't grow the box, so it
/// reads at the grid's smallest size too.
fn cell_painter<'s>(ctx: &Context, shown: &Shown<'s>, cell: GlyphCell, selected: bool, hovered: bool) -> impl Fn(&ContentPainterCx, Rect) + use<'s> {
    let glyph = glyph_painter(ctx, shown.source, shown.family, shown.style, cell);
    move |cx: &ContentPainterCx<'_>, rect: Rect| {
        let style = cx.style_cx();
        let colors = &style.tokens.color;
        let well = colors.surface.sunken;
        let (width, line) = match (selected, hovered) {
            (true, _) => (StrokeWidth::Thick, colors.accent.indicator),
            (false, true) => (StrokeWidth::Thin, colors.text.muted),
            (false, false) => (StrokeWidth::Thin, colors.line.frame),
        };
        let shape = PaintShape::Rect(rect, CornerRadius::ZERO);
        cx.with_draw(|draw| {
            draw.fill(&shape, style.color(well));
            draw.stroke_placed(&shape, StrokePlace::Inside, width, style.color(line));
        });
        glyph(cx, rect);
    }
}

/// A card picture's key: the face and the cell.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CardKey {
    face: FaceId,
    cell: GlyphCell,
}

/// The card's pictures of a [`Source`], on the face's own baseline.
struct CardPictures<'a>(&'a Source);

impl ThumbSource<CardKey> for CardPictures<'_> {
    fn revision(&self, _: &CardKey, _: &ThumbRequest) -> Revision {
        Revision::new(self.0.face_revision())
    }

    fn render(&self, key: &CardKey, request: &ThumbRequest) -> ThumbRender {
        match self.0.card_picture(key.cell, request.side) {
            Some(image) => ThumbRender::Ready(image),
            None => ThumbRender::Blank,
        }
    }
}

/// Paints the card's glyph over a line at the face's baseline, across the picture: the glyph
/// picture puts the baseline at [`Source::card_baseline`] of its height, so the line stands
/// exactly where the glyph stands.
fn card_painter<'s>(ctx: &Context, shown: &Shown<'s>, cell: GlyphCell) -> impl Fn(&ContentPainterCx, Rect) + use<'s> {
    let thumbs = Thumbnails::<CardKey>::in_context(ctx, "fontcraft-glyph-card", ThumbnailOptions::new());
    let ctx = ctx.clone();
    let (source, key) = (shown.source, CardKey { face: shown.face, cell });
    let baseline = source.card_baseline();
    move |cx: &ContentPainterCx<'_>, rect: Rect| {
        let side = rect.width().min(rect.height());
        let rect = Rect::from_center_size(rect.center(), vec2(side, side));
        if let Some(share) = baseline {
            let style = cx.style_cx();
            let y = rect.top() + share * side;
            let line = PaintShape::Path(vec![pos2(rect.left(), y), pos2(rect.right(), y)]);
            cx.with_draw(|draw| draw.stroke(&line, StrokeWidth::Thin, style.color(style.tokens.color.line.border)));
        }
        let request = ThumbRequest::for_cell(side, ctx.pixels_per_point());
        let picture = thumbs.state(&ctx, &CardPictures(source), &key, &request, Priority::VISIBLE);
        thumbs.paint(cx, rect, &picture, &ThumbPaint::default().checker(false).tint(DataColor::new(cx.ink())));
    }
}

/// The card of the selected glyph, outlined: it large on the face's baseline, its code point,
/// Unicode name, glyph name and place among `cells` (`at`), and Copy. Returns the text a Copy menu
/// row picked.
fn card(ui: &mut Ui, words: &LibraryWords, shown: &Shown, cell: GlyphCell, at: usize, cells: &[GlyphCell]) -> Option<String> {
    let env = Env::of(ui);
    let pad = env.tokens.space.pad.regular;
    let info = shown.source.describe("", "", cell);
    let code = match cell {
        GlyphCell::Char(c) => format!("U+{:04X}", u32::from(c)),
        GlyphCell::Glyph(id) => words.glyphs_card_id.fill(&[("gid", &id.to_string())]).to_string(),
        _ => String::new(),
    };
    let format = env.format();
    let character = matches!(cell, GlyphCell::Char(_));
    // The characters are listed before the extra glyphs, so a character's total stops at them.
    let total = if character { cells.partition_point(|cell| matches!(cell, GlyphCell::Char(_))) } else { cells.len() };
    let place = [("at", format.integer(at as u64 + 1)), ("total", format.integer(total as u64))];
    let place: Vec<(&str, &str)> = place.iter().map(|(key, value)| (*key, value.as_str())).collect();
    let place = if character { words.glyphs_card_place.fill(&place) } else { words.glyphs_card_place_glyphs.fill(&place) };
    let ctx = ui.ctx().clone();
    let mut copied = None;
    let room = ui.available_width();
    let side_by_side = room >= CARD_SIDE_BY_SIDE;
    let inner = ui.allocate_ui(vec2(room, 0.0), |ui| {
        let frame = craft::egui::Frame::NONE.inner_margin(pad);
        frame.show(ui, |ui| {
            ui.set_width((room - 2.0 * pad).max(0.0));
            let picture = |ui: &mut Ui| {
                let side = CARD_GLYPH.min(ui.available_width()).max(0.0);
                ui.allocate_ui(vec2(side, side), |ui| {
                    Picture::painter(words.glyphs_card.clone(), ThumbAspect::SQUARE, card_painter(&ctx, shown, cell))
                        .extent(PictureSize::Fill)
                        .show(ui);
                });
            };
            let facts = |ui: &mut Ui, copied: &mut Option<String>| {
                Stack::new().show(ui, |ui, _| {
                    Text::new(code.clone()).show(ui);
                    if let GlyphCell::Char(c) = cell
                        && let Some(unicode) = names::name_of(c)
                    {
                        Text::new(unicode).show(ui);
                    }
                    if let Some(name) = &info.name {
                        Text::new(words.glyphs_card_font_name.fill(&[("name", name)])).shade(Shade::Muted).show(ui);
                    }
                    Text::new(place.clone()).shade(Shade::Muted).show(ui);
                    let opener = Button::new(words.glyphs_copy.clone()).trailing_icon(IconId::new("chevron_down")).show(ui);
                    Menu::new(words.glyphs_copy.clone()).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
                        if let Some(text) = copy_rows(ui, words, shown, cell) {
                            *copied = Some(text);
                        }
                    });
                });
            };
            if side_by_side {
                Row::new().show(ui, |ui, _| {
                    picture(ui);
                    facts(ui, &mut copied);
                });
            } else {
                Stack::new().show(ui, |ui, _| {
                    picture(ui);
                    facts(ui, &mut copied);
                });
            }
        });
    });
    let style = StyleCx::of_env(ui.ctx(), &env);
    let stroke = craft::egui::Stroke::new(env.tokens.stroke.thin, style.color(env.tokens.color.line.border).egui());
    ui.painter().rect_stroke(inner.response.rect, env.tokens.shape.radius.surface, stroke, StrokeKind::Inside);
    copied
}

/// The four copy rows of a glyph's menu; returns the text of the one that ran.
fn copy_rows(ui: &mut Ui, words: &LibraryWords, shown: &Shown, cell: GlyphCell) -> Option<String> {
    let mut picked = None;
    let character = matches!(cell, GlyphCell::Char(_));
    for (label, what) in [
        (&words.glyphs_copy_character, CopyWhat::Character),
        (&words.glyphs_copy_code_point, CopyWhat::CodePoint),
        (&words.glyphs_copy_entity, CopyWhat::HtmlEntity),
    ] {
        if MenuItem::new(label.clone()).enabled(character).show(ui).ran {
            picked = copy_text(cell, what);
        }
    }
    let name = shown.source.describe("", "", cell).name;
    if MenuItem::new(words.glyphs_copy_name.clone()).enabled(name.is_some()).show(ui).ran {
        picked = name;
    }
    picked
}
