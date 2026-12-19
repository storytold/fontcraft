//! A family's tile, as a list row or a grid card. The caption line sits in a band at the top of
//! the picture, over the sample: the tile grid has no caption place above a picture, so the tiles
//! keep no caption of their own, and their name and detail stay their accessible name and
//! description. The activation mark starts the line in its own colour, drawn rather than a tile
//! badge, whose plate would dim it; the favourite star, or while comparing the family's number in
//! the comparison, takes the line's end, where the hover actions show.
//!
//! A row's line reads: the name, the number of styles and the source in muted words, the user's
//! tags as chips, and the automatic looks in muted words; where the line runs out of room the
//! looks go first, then the tags, the source and the styles. Rows are plain bands of the list,
//! each closed by a divider. A card's top line reads the name; its styles and source take a line
//! under the sample.
//!
//! A click on the mark toggles the family's activation and leaves the selection alone. Tiles have
//! no clickable badge, so the painter records where each mark lies ([`MarkSpots`]) and
//! [`follow_mark_press`] reads the grid's press against those places.

use std::cell::RefCell;
use std::ops::RangeInclusive;

use craft::behavior::{IconId, Selection};
use craft::egui::{Context, Id, Pos2, Rect, Vec2};
use craft::i18n::{Direction, Format};
use craft::theme::Opacity;
use craft::theme::variant::Tone;
use craft::ui::contract::{CollectionResponse, Props as _, TooltipAt, TooltipSpec};
use craft::ui::list::ThumbAspect;
use craft::ui::primitives::{ContentPainterCx, Draw, IconSpec, PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::env::Label;
use craft::ui::style::{DataColor, StyleColor, StyleCx, TypeRole, UiTokens};
use craft::ui::tile_grid::{BadgeKind, Tile, TilePartEvent};
use craft_font_library::traits::{TAG_BLACKLETTER, TAG_DECORATIVE, TAG_HANDWRITTEN, TAG_MONO, TAG_SANS, TAG_SCRIPT, TAG_SERIF, TAG_SLAB};
use craft_font_library::{ActivationIndex, Category, Family, FamilyActivity, FamilyKey, MarkId, MarksIndex, Snapshot};

use super::Library;
use super::activation::{Change, Target};
use super::commands::LibraryCommand;
use super::faces::{FaceLoader, Missing, Sample, Shown, paint_line, paint_wrapped_sample, sample_face};
use super::marks_ui::FamilyMarks;
use super::samples;
use super::sources::Sources;
use super::view::{families_id, tag_words};
use crate::prefs::{Layout, LibraryView};
use crate::words::LibraryWords;

/// A list row's sample band, as a multiple of the sample size.
const LIST_BAND: f32 = 1.6;
/// How strongly a tag chip is tinted with its colour, under its words.
const CHIP_TINT: f32 = 0.3;
/// How strongly the error colour tints a family that needs attention, under its caption and sample:
/// light enough that the selection and the text read through it.
const PROBLEM_TINT: f32 = 0.14;
/// The most of a row's caption line its source takes.
const SOURCE_MOST: f32 = 0.4;
/// The automatic tags that name a family's class: a row's category word stands for them.
const CLASS_TAGS: u32 = TAG_SERIF | TAG_SLAB | TAG_SANS | TAG_SCRIPT | TAG_MONO | TAG_HANDWRITTEN | TAG_BLACKLETTER | TAG_DECORATIVE;
/// A card's wish width, as a multiple of the sample size.
const CARD_EMS: f32 = 7.0;
/// The widest card, as a multiple of the theme's card thumbnail; the narrowest is one.
const CARD_MOST: f32 = 3.0;
/// The sample lines a card has room for at least.
const CARD_LINES: f32 = 2.0;
/// A sample line's height as a multiple of its size: room for the line gap of most faces.
const LINE_HEIGHT: f32 = 1.4;

/// The columns of a grid `room` wide whose cards wish to be `CARD_EMS` times the sample size
/// `points` wide, within `widths`, with `gap` between them: as many wish widths as fit, and one
/// at least. A grid of one column would be the list with bigger rows, so where two cards of the
/// narrowest width fit, the cards narrow to show two.
pub(super) fn grid_columns(room: f32, points: f32, widths: RangeInclusive<f32>, gap: f32) -> usize {
    let fit = |width: f32| {
        let fit = ((room + gap) / (width.max(1.0) + gap)).floor();
        if fit.is_finite() && fit >= 1.0 { fit as usize } else { 1 }
    };
    let wish = (points * CARD_EMS).clamp(*widths.start(), *widths.end());
    fit(wish).max(fit(*widths.start()).min(2))
}

/// How the families' tiles are shaped for a grid of a given width.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    /// List rows or grid cards.
    pub layout: Layout,
    /// The columns: one for list rows.
    pub columns: usize,
    /// The picture's width over its height.
    pub aspect: f32,
}

impl Shape {
    /// The tiles of `layout` for a grid `width` wide at the sample size `points`. A row's picture
    /// is the caption band over a sample band `LIST_BAND` sizes high; a card's holds the caption
    /// band over at least `CARD_LINES` sample lines over its foot line.
    pub(super) fn of(style: &StyleCx<'_>, layout: Layout, width: f32, points: f32) -> Shape {
        let tokens = style.tokens;
        let card = layout == Layout::Tiles;
        let band = Band::of(tokens, card);
        // The grid's equal columns share the width less their gaps, and a tile adds its inset on
        // each side of its picture.
        let (columns, gap) = if card {
            let least = tokens.size.thumb.card;
            let gap = tokens.space.gap.section;
            (grid_columns(width, points, least..=least * CARD_MOST, gap), gap)
        } else {
            (1, 0.0)
        };
        let cell = (width - (columns - 1) as f32 * gap) / columns as f32;
        let picture = (cell - 2.0 * band.inset).max(1.0);
        let sample = if card { CARD_LINES * LINE_HEIGHT * points + 2.0 * tokens.space.gap.tight } else { LIST_BAND * points };
        Shape { layout, columns, aspect: picture / (band.height + sample + band.foot) }
    }
}

/// The caption band at the top of a tile's picture.
struct Band {
    /// The room between the picture's edges and the line, as the tile insets its badges.
    inset: f32,
    /// The height of a tile badge, the caption line centred on it.
    badge: f32,
    /// The band's height, from the picture's top.
    height: f32,
    /// A card's foot line under the sample, to the picture's bottom; none on a row.
    foot: f32,
}

impl Band {
    fn of(tokens: &UiTokens, card: bool) -> Band {
        // A tile insets its badges by its own padding: a card's control padding, a bare tile's
        // tight gap.
        let inset = if card { tokens.space.pad.control } else { tokens.space.gap.tight };
        let caption = tokens.typography.get(TypeRole::Caption).line_height;
        let label = tokens.typography.get(TypeRole::Label).line_height;
        let badge = tokens.size.icon.md.max(caption + 2.0 * tokens.space.pad.chip).max(label);
        let foot = if card { tokens.space.gap.tight + caption + inset } else { 0.0 };
        Band { inset, badge, height: inset + badge + tokens.space.gap.tight, foot }
    }
}

/// How a family meets the sample text.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Fit {
    /// How many distinct characters of the text it can't draw.
    pub missing: u32,
    /// It can't show the text and is shown anyway, dimmed.
    pub dimmed: bool,
}

/// What every family's tile reads.
pub(super) struct Card<'a> {
    pub snapshot: &'a Snapshot,
    pub view: &'a LibraryView,
    pub loader: &'a FaceLoader,
    pub words: &'a LibraryWords,
    pub format: &'a Format,
    pub shape: Shape,
    /// The marks of the shown families.
    pub marks: &'a FamilyMarks,
    /// The shown view is a tag.
    pub in_tag: bool,
    /// Each family's activation.
    pub activation: &'a ActivationIndex,
    /// The user's tags, in the sidebar's order, each with its colour.
    pub user_tags: &'a [(MarkId, String, Option<StyleColor>)],
    /// Which faces the user's tags hold.
    pub index: &'a MarksIndex,
    /// Where each family comes from.
    pub sources: &'a Sources,
    /// The compared families, in order, while comparing; else none.
    pub compared: &'a [FamilyKey],
    /// Where the painters put the activation marks a click toggles.
    pub spots: &'a MarkSpots,
}

impl<'a> Card<'a> {
    /// The tile of `family`: a caption line with its activation, name, number of styles, source,
    /// a row's tags and looks, and its favourite star, over its sample in its own face; a card
    /// takes its styles and source under the sample. Its description names all of these and the
    /// automatic tags too.
    pub(super) fn tile(&self, family: &'a Family, fit: Fit) -> Tile<'a> {
        let words = self.words;
        let card = self.shape.layout == Layout::Tiles;
        let face = sample_face(self.snapshot, family);
        let faces = self.snapshot.faces_of(family);
        let count = u64::from(family.faces.end - family.faces.start);
        let styles = words.styles.text(count, &self.format.integer(count)).to_string();
        let holds = |id: &MarkId| self.index.members(*id).is_some_and(|members| faces.iter().any(|face| members.contains(&face.id)));
        let chips: Vec<(String, Option<StyleColor>)> =
            self.user_tags.iter().filter(|(id, ..)| holds(id)).map(|(_, name, colour)| (name.clone(), *colour)).collect();
        let auto: Vec<&str> = tag_words(family.auto_tags, words).map(Label::as_str).collect();
        let partly = self.marks.is_partial(&family.key).then(|| if self.in_tag { &words.partly_tag } else { &words.partly_collection }.as_str());
        let favourite = self.marks.is_favourite(&family.key);
        let join = words.detail_join.as_str();
        // A row's looks: the category, and the automatic tags that don't name a class.
        let looks: Vec<&str> = if card {
            Vec::new()
        } else {
            let category = (family.category != Category::Other).then(|| words.category_name(family.category).as_str());
            category.into_iter().chain(tag_words(family.auto_tags & !CLASS_TAGS, words).map(Label::as_str)).collect()
        };

        // The activation mark is painted at the caption's start, so its words end the description.
        let installed = family.installed_origin();
        let activity = self.activation.of(self.snapshot, &family.key);
        let Mark { kind, tone, quiet, tip } =
            if installed.is_some() { Mark::installed(words) } else { activation_mark(&activity, words, self.format) };
        let source = self.sources.family(&family.key);
        let missing = (fit.missing > 0 && self.view.mark_missing)
            .then(|| words.missing_chars.text(u64::from(fit.missing), &self.format.integer(u64::from(fit.missing))).to_string());
        // What puts the family in Needs Attention: the first problem in a word or two on the caption
        // line, each in full in the tooltip and the description.
        let problems = problems(&activity, self.snapshot.family_copies(family));
        let problem = problems.first().map(|(problem, _)| problem.word(words).as_str());
        let explained: Vec<String> = problems.iter().map(|(problem, n)| problem.tip(*n, words, self.format)).collect();
        let mut detail = vec![styles.clone()];
        detail.extend(source.map(str::to_owned));
        detail.extend(problem.map(str::to_owned));
        detail.extend(explained.iter().cloned());
        detail.extend(missing.clone());
        detail.extend(chips.iter().map(|(name, _)| name.clone()));
        detail.extend(auto.iter().map(|word| (*word).to_owned()));
        detail.extend(partly.map(str::to_owned));
        if favourite {
            detail.push(words.favourite_mark.as_str().to_owned());
        }
        let compared = self.compared.iter().position(|key| *key == family.key).map(|at| self.format.integer(at as u64 + 1));
        if let Some(at) = &compared {
            let total = self.format.integer(self.compared.len() as u64);
            detail.push(words.compare_place.fill(&[("at", at), ("total", &total)]).to_string());
        }
        detail.push(tip.as_str().to_owned());
        // The sample lies on the tile itself, with no well of its own: a row is one band of the
        // list and a card one surface, each marked whole when selected.
        let mut tile = Tile::new(family.name.to_string()).detail(detail.join(join)).flat_thumbnail();
        if !explained.is_empty() {
            let mut tip = TooltipSpec::new(Label::from(explained.join("\n")));
            tip.at = TooltipAt::Pointer;
            tile = tile.tooltip(tip);
        }

        // A compared family's number takes the star's place, so its row has no star action over
        // the number; the family menu still marks it a favourite.
        let name = &[("family", &*family.name)];
        tile = match (&compared, favourite) {
            (Some(_), _) => tile,
            (None, true) => tile.action_named(IconId::new("star_filled"), LibraryCommand::ToggleFavourite, words.unfavourite_family.fill(name)),
            (None, false) => tile.action_named(IconId::new("star"), LibraryCommand::ToggleFavourite, words.favourite_family.fill(name)),
        };

        let chips = if card { Vec::new() } else { chips };
        // The quiet mark of a family activation can't change takes no click.
        let toggles = (!quiet).then(|| (family.key.clone(), self.spots));
        let caption = Caption {
            mark: (kind, tone),
            quiet,
            toggles,
            name: &family.name,
            styles,
            source,
            join,
            chips,
            partly,
            missing,
            looks,
            favourite,
            compared,
            card,
            problem,
        };
        let text = samples::for_family(&self.view.sample, family.scripts, &family.own_sample, samples::Pick::of(self.view));
        // A row is one line: the lines of a sample of several run on in it, a space apart.
        let text: std::borrow::Cow<'_, str> =
            if card || !text.contains('\n') { text.into() } else { text.lines().collect::<Vec<_>>().join(" ").into() };
        // Only the user's text can miss characters: a family's own sample is in a script it covers.
        let covers = if self.view.sample.is_empty() { None } else { self.snapshot.sample_coverage(family) };
        // Marked, they are boxes; unmarked, the interface font draws them in the marked colour.
        let missing = if self.view.mark_missing { Missing::Boxes } else { Missing::Letters };
        let (snapshot, loader, points) = (self.snapshot, self.loader, self.view.size);
        let (inverted, align) = (self.view.inverted, self.view.align);
        let paint = move |cx: &ContentPainterCx<'_>, rect: Rect| {
            let style = cx.style_cx();
            let tokens = style.tokens;
            // A family that needs attention lies on a light tint of the error colour, under its
            // caption and sample, in every view.
            if caption.problem.is_some() {
                let tint = style.color(tokens.color.status.bad.solid).egui().gamma_multiply(PROBLEM_TINT);
                cx.with_draw(|draw| draw.data_fill(&PaintShape::Rect(rect, UiTokens::corner(tokens.shape.radius.sm)), DataColor::new(tint)));
            }
            let band = caption.paint(cx, rect);
            let area = Rect::from_min_max(
                Pos2::new(rect.left() + band.inset, rect.top() + band.height),
                Pos2::new(rect.right() - band.inset, rect.bottom() - band.foot),
            );
            if area.width() <= 0.0 || area.height() <= 0.0 {
                return;
            }
            let (ink, note) = if inverted {
                let fill = Rect::from_min_max(Pos2::new(rect.left(), area.top()), Pos2::new(rect.right(), area.bottom()));
                cx.with_draw(|draw| {
                    draw.fill(&PaintShape::Rect(fill, UiTokens::corner(tokens.shape.radius.sm)), style.color(tokens.color.surface.inverse))
                });
                let ink = style.color(tokens.color.text.on_inverse);
                (ink, ink)
            } else {
                (style.color(tokens.color.text.normal), style.color(tokens.color.text.muted))
            };
            let shown = face.map_or(Shown::Unavailable, |face| loader.shown(cx, snapshot, face, &text));
            match shown {
                Shown::Ready(font) => {
                    let sample = Sample { covers, missing, inverted, ..Sample::new(&text, &font, points, DataColor::new(ink.egui())) };
                    if card { paint_wrapped_sample(cx, area, sample, align) } else { paint_line(cx, area, sample, align) }
                }
                // The sample shows once the face lands; the registry wakes the window.
                Shown::Loading => {}
                Shown::TooLarge => stand_in(cx, area, &family.name, &words.too_large, (ink, note)),
                Shown::Unavailable => stand_in(cx, area, &family.name, &words.unreadable, (ink, note)),
            }
        };
        tile.thumb(ThumbAspect::from_ratio(self.shape.aspect), move |cx, rect| {
            if fit.dimmed {
                cx.faded(Opacity::DISABLED, |cx| paint(cx, rect));
            } else {
                paint(cx, rect);
            }
        })
    }
}

/// Where the shown tiles' activation marks lie this pass, in screen space, as their painters
/// place them: the marks a click toggles.
#[derive(Default)]
pub(super) struct MarkSpots(RefCell<Vec<(FamilyKey, Rect)>>);

/// A primary press that started on a tile's activation mark: its family, and the selection
/// before the press, which the press leaves as it was.
#[derive(Clone)]
struct MarkPress {
    key: FamilyKey,
    before: Selection<FamilyKey>,
}

fn mark_press_id() -> Id {
    families_id().with("mark press")
}

/// The selection to keep should this pass's press land on an activation mark: read before the
/// grid picks the pressed family.
pub(super) fn before_press(ctx: &Context, selection: &Selection<FamilyKey>) -> Option<Selection<FamilyKey>> {
    ctx.input(|input| input.pointer.primary_pressed()).then(|| selection.clone())
}

/// Follows a press on a tile's activation mark, after the grid showed: from the press to its
/// release the selection stays as it was `before` the press and the grid's events are dropped, so
/// the press neither picks, opens the details nor changes the comparison; a click toggles the
/// family's activation, as a double click on the tile does.
pub(super) fn follow_mark_press(
    ctx: &Context,
    library: &mut Library,
    spots: MarkSpots,
    response: &mut CollectionResponse<FamilyKey, TilePartEvent>,
    before: Option<Selection<FamilyKey>>,
) {
    let spots = spots.0.into_inner();
    let spot = |key: &FamilyKey| spots.iter().find(|(at, _)| at == key).map(|(_, rect)| *rect);
    let (origin, pos, released, down, click) = ctx.input(|input| {
        let pointer = &input.pointer;
        let origin = if pointer.primary_pressed() { pointer.press_origin() } else { None };
        (origin, pointer.interact_pos(), pointer.primary_released(), pointer.primary_down(), pointer.could_any_button_be_click())
    });
    let mut press = ctx.data(|data| data.get_temp::<MarkPress>(mark_press_id()));
    // The grid's hovered row says the press reached the tile, not a part of the window over it.
    if let (Some(origin), Some(before)) = (origin, before)
        && let Some(key) = response.hovered.clone().filter(|key| spot(key).is_some_and(|rect| rect.contains(origin)))
    {
        press = Some(MarkPress { key, before });
    }
    #[cfg(test)]
    ctx.data_mut(|data| data.insert_temp(mark_press_id().with("spots"), std::sync::Arc::new(spots.clone())));
    let Some(press) = press else { return };
    response.events.clear();
    if library.selection != press.before {
        library.selection = press.before.clone();
        ctx.request_repaint();
    }
    if released {
        if click && pos.is_some_and(|pos| spot(&press.key).is_some_and(|rect| rect.contains(pos))) {
            library.change_activation(&Target::Families(vec![press.key.clone()]), Change::Toggle);
        }
        ctx.data_mut(|data| data.remove::<MarkPress>(mark_press_id()));
    } else if down {
        ctx.data_mut(|data| data.insert_temp(mark_press_id(), press));
    } else {
        ctx.data_mut(|data| data.remove::<MarkPress>(mark_press_id()));
    }
}

/// Where `key`'s activation mark lay in the last pass, when it takes a click.
#[cfg(test)]
pub(super) fn mark_spot(ctx: &Context, key: &FamilyKey) -> Option<Rect> {
    let spots = ctx.data(|data| data.get_temp::<std::sync::Arc<Vec<(FamilyKey, Rect)>>>(mark_press_id().with("spots")))?;
    spots.iter().find(|(at, _)| at == key).map(|(_, rect)| *rect)
}

/// A tile's caption line: what it shows, in reading order.
struct Caption<'a> {
    /// The activation mark, a glyph or words, and its tone.
    mark: (BadgeKind, Tone),
    /// The mark takes the quiet ink of a mark that can't be changed: nothing in the family can be
    /// activated.
    quiet: bool,
    /// The family a click on the mark toggles, and where the mark's place goes; none for a mark
    /// activation can't change.
    toggles: Option<(FamilyKey, &'a MarkSpots)>,
    name: &'a str,
    /// The number of styles, in muted words.
    styles: String,
    /// Where the family comes from, in muted words after the styles.
    source: Option<&'a str>,
    /// What joins muted words.
    join: &'a str,
    /// A row's user tags, as chips, each in its tag's colour.
    chips: Vec<(String, Option<StyleColor>)>,
    partly: Option<&'a str>,
    /// How many characters of the sample text the family can't draw, in words.
    missing: Option<String>,
    /// A row's automatic looks, in muted words.
    looks: Vec<&'a str>,
    favourite: bool,
    /// The family's place in the comparison while comparing, as its numbered mark shows it.
    compared: Option<String>,
    card: bool,
    /// Why the family needs attention, in a word or two; none when nothing is wrong.
    problem: Option<&'a str>,
}

/// A part of a row's caption line after the name, which gives way when the line is short.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Styles,
    Source,
    Chip(usize),
    Partly,
    Missing,
    Look(usize),
    Problem,
}

impl Part {
    /// The part's turn to give way: the lowest goes first.
    fn turn(self) -> u8 {
        match self {
            Part::Look(_) => 0,
            Part::Partly => 1,
            Part::Chip(_) => 2,
            Part::Source => 3,
            Part::Styles => 4,
            Part::Missing => 5,
            Part::Problem => 6,
        }
    }
}

impl Caption<'_> {
    /// Paints the line in the band at the top of `rect`, from the activation mark to before
    /// the favourite star, and a card's foot line at its bottom; returns the band.
    fn paint(&self, cx: &ContentPainterCx<'_>, rect: Rect) -> Band {
        let style = cx.style_cx();
        let tokens = style.tokens;
        let band = Band::of(tokens, self.card);
        let (gap, tight) = (tokens.space.gap.inline, tokens.space.gap.tight);
        // The hover actions sit in the end corner a tight gap further in than the band's inset.
        let action = style.button_height().max(tokens.size.icon.md);
        let start = band.inset;
        let end = band.inset + tight + action + gap;
        let rtl = style.direction == Direction::Rtl;
        let (left, right) = if rtl { (end, start) } else { (start, end) };
        let mut line = Line {
            from: rect.left() + left,
            to: rect.right() - right,
            used: 0.0,
            rtl,
            centre: rect.top() + band.inset + band.badge / 2.0,
            full: false,
        };
        let normal = style.color(tokens.color.text.normal);
        let muted = style.color(tokens.color.text.muted);
        // Shape and words carry the activation; the tone only adds to them. A neutral mark takes
        // the text colour, so the empty circle reads as clearly as a filled one. A quiet mark
        // takes the meaningful-mark grey, lighter than any text but held to the non-text minimum.
        let (mark, tone) = &self.mark;
        let ink = match tone {
            _ if self.quiet => style.color(tokens.color.line.mark),
            Tone::Neutral => normal,
            _ => style.tone(*tone),
        };
        cx.with_draw(|draw| {
            let spot = match mark {
                BadgeKind::Glyph(icon) => Some(line.icon(draw, icon, ink, tokens.size.icon.md, gap)),
                BadgeKind::Text(text) => line.text(draw, text.as_str(), TypeRole::Caption, ink, gap, f32::INFINITY),
                _ => None,
            };
            if let (Some(spot), Some((key, spots))) = (spot, &self.toggles) {
                let size = Vec2::new(spot.width().max(band.badge), band.badge);
                spots.0.borrow_mut().push((key.clone(), Rect::from_center_size(Pos2::new(spot.center().x, line.centre), size)));
            }
            if self.card {
                self.paint_problem(draw, &style, &mut line, gap);
                line.text(draw, self.name, TypeRole::BodyStrong, normal, gap, f32::INFINITY);
                self.foot(draw, rect, &band, muted, (gap, rtl));
            } else {
                self.row(draw, &style, &mut line, (normal, muted), gap);
            }
            // A compared family's number takes the star's place while comparing.
            let side = tokens.size.icon.md;
            let x = if rtl { rect.left() + band.inset + tight + action / 2.0 } else { rect.right() - band.inset - tight - action / 2.0 };
            if let Some(number) = &self.compared {
                let centre = Pos2::new(x, line.centre);
                draw.fill(&PaintShape::Circle(centre, side / 2.0), style.color(tokens.color.accent.solid));
                let run = TextRun::new(number.as_str()).role(TypeRole::Caption).color(style.color(tokens.color.text.on_accent));
                let layout = draw.layout(&run, f32::INFINITY);
                let baseline = draw.line_baseline(line.centre, TypeRole::Caption);
                draw.galley(Pos2::new(centre.x - layout.size().x / 2.0, baseline - layout.first_baseline), &layout);
            } else if self.favourite {
                let at = Rect::from_center_size(Pos2::new(x, line.centre), Vec2::splat(side));
                draw.icon(at, &IconSpec::from(IconId::new("star_filled")));
            }
        });
        band
    }

    /// A row's line after the mark: the name, why the family needs attention, then the styles and
    /// source, the missing characters, the tags, the partly word and the looks, as many as the line
    /// has room for. The looks give way first, the last of them first, then the partly word, the
    /// tags, the source, the styles, the missing characters and the problem; the name is cut short
    /// before the problem is.
    fn row(&self, draw: &Draw<'_>, style: &StyleCx<'_>, line: &mut Line, (normal, muted): (StyleColor, StyleColor), gap: f32) {
        let width = |text: &str, role: TypeRole| draw.layout(&TextRun::new(text).role(role), f32::INFINITY).size().x;
        let pad = 2.0 * style.tokens.space.gap.tight;
        let room = line.left();
        // The source follows the styles in one muted run, so its width needs no gap of its own;
        // it takes at most its share of the line, cut short.
        let source = self.source.map(|source| format!("{}{source}", self.join));
        let styles_width = width(&self.styles, TypeRole::Caption);
        let source_width = source.as_deref().map_or(0.0, |source| width(source, TypeRole::Caption).min(room * SOURCE_MOST));
        // Each look after the first joins the one before it, as the source joins the styles.
        let look = |at: usize, word: &str| {
            if at == 0 { width(word, TypeRole::Caption) + gap } else { width(&format!("{}{word}", self.join), TypeRole::Caption) }
        };
        let mut parts: Vec<(Part, f32)> = vec![(Part::Styles, styles_width + gap)];
        if source.is_some() {
            parts.push((Part::Source, source_width));
        }
        if let Some(word) = &self.missing {
            parts.push((Part::Missing, width(word, TypeRole::Caption) + gap));
        }
        let icon = style.tokens.size.icon.sm;
        let problem_width = self.problem.map(|word| icon + style.tokens.space.gap.tight + width(word, TypeRole::Caption) + gap);
        if let Some(problem_width) = problem_width {
            parts.push((Part::Problem, problem_width));
        }
        parts.extend(self.chips.iter().enumerate().map(|(at, (chip, _))| (Part::Chip(at), width(chip, TypeRole::Caption) + pad + gap)));
        if let Some(word) = self.partly {
            parts.push((Part::Partly, width(word, TypeRole::Caption) + gap));
        }
        parts.extend(self.looks.iter().enumerate().map(|(at, word)| (Part::Look(at), look(at, word))));
        let name = width(self.name, TypeRole::BodyStrong) + gap;
        while name + parts.iter().map(|(_, width)| width).sum::<f32>() - gap > room {
            let Some(at) = (0..parts.len()).rev().min_by_key(|&at| parts[at].0.turn()) else { break };
            parts.remove(at);
        }
        let kept = |part: Part| parts.iter().any(|(have, _)| *have == part);

        // The name gives way to the problem, which is cut last.
        let after_name = problem_width.filter(|_| kept(Part::Problem)).unwrap_or(0.0);
        line.text(draw, self.name, TypeRole::BodyStrong, normal, gap, (line.left() - after_name - gap).max(0.0));
        if kept(Part::Problem) {
            self.paint_problem(draw, style, line, gap);
        }
        if kept(Part::Styles) {
            match source.as_deref().filter(|_| kept(Part::Source)) {
                Some(source) => {
                    let run = format!("{}{source}", self.styles);
                    line.text(draw, &run, TypeRole::Caption, muted, gap, styles_width + source_width);
                }
                None => {
                    line.text(draw, &self.styles, TypeRole::Caption, muted, gap, f32::INFINITY);
                }
            }
        }
        if let Some(word) = self.missing.as_deref().filter(|_| kept(Part::Missing)) {
            line.text(draw, word, TypeRole::Caption, muted, gap, f32::INFINITY);
        }
        for (at, (chip, colour)) in self.chips.iter().enumerate() {
            if kept(Part::Chip(at)) {
                line.chip(draw, chip, *colour, style, gap);
            }
        }
        if let Some(word) = self.partly.filter(|_| kept(Part::Partly)) {
            line.text(draw, word, TypeRole::Caption, muted, gap, f32::INFINITY);
        }
        let looks: Vec<&str> = self.looks.iter().enumerate().filter(|(at, _)| kept(Part::Look(*at))).map(|(_, word)| *word).collect();
        if !looks.is_empty() {
            line.text(draw, &looks.join(self.join), TypeRole::Caption, muted, gap, f32::INFINITY);
        }
    }

    /// Paints the warning sign and the problem's word or two next on the line, in the error
    /// colour; nothing when the family has no problem.
    fn paint_problem(&self, draw: &Draw<'_>, style: &StyleCx<'_>, line: &mut Line, gap: f32) {
        let Some(word) = self.problem else { return };
        let tokens = style.tokens;
        let ink = style.color(tokens.color.status.bad.on_neutral);
        line.icon(draw, &IconId::new("warning"), ink, tokens.size.icon.sm, tokens.space.gap.tight);
        line.text(draw, word, TypeRole::Caption, ink, gap, f32::INFINITY);
    }

    /// A card's foot line under the sample: the styles and the source in muted words, the source
    /// cut short at the line's end; left out when less than a badge's width of it would show, and
    /// then the styles cut short. The missing characters' words take the source's place.
    fn foot(&self, draw: &Draw<'_>, rect: Rect, band: &Band, muted: StyleColor, (gap, rtl): (f32, bool)) {
        let caption = band.foot - band.inset;
        let mut line = Line {
            from: rect.left() + band.inset,
            to: rect.right() - band.inset,
            used: 0.0,
            rtl,
            centre: rect.bottom() - band.inset - caption / 2.0,
            full: false,
        };
        let lead = format!("{}{}", self.styles, self.join);
        let room = line.left() - draw.layout(&TextRun::new(lead.as_str()).role(TypeRole::Caption), f32::INFINITY).size().x;
        let after = self.missing.as_deref().or(self.source);
        let both = after.filter(|_| room >= band.badge).map(|after| format!("{lead}{after}"));
        line.text(draw, both.as_deref().unwrap_or(&self.styles), TypeRole::Caption, muted, gap, f32::INFINITY);
    }
}

/// The caption line as it fills: the room between `from` and `to`, of which `used` is taken from
/// the reading start, and the line's centre.
struct Line {
    from: f32,
    to: f32,
    used: f32,
    rtl: bool,
    centre: f32,
    /// A part was cut: the line has no more room.
    full: bool,
}

impl Line {
    /// The room left on the line.
    fn left(&self) -> f32 {
        (self.to - self.from - self.used).max(0.0)
    }

    /// The left edge of a part `width` wide placed next on the line.
    fn place(&mut self, width: f32, gap: f32) -> f32 {
        let x = if self.rtl { self.to - self.used - width } else { self.from + self.used };
        self.used += width + gap;
        x
    }

    /// Paints `icon` `side` square next on the line in `color`; returns where it lies.
    fn icon(&mut self, draw: &Draw<'_>, icon: &IconId, color: StyleColor, side: f32, gap: f32) -> Rect {
        let x = self.place(side, gap);
        let at = Rect::from_center_size(Pos2::new(x + side / 2.0, self.centre), Vec2::splat(side));
        draw.icon(at, &IconSpec::from(icon.clone()).color(color));
        at
    }

    /// Paints `text` next on the line, at most `most` wide, cut with an ellipsis where it ends;
    /// returns where it lies.
    fn text(&mut self, draw: &Draw<'_>, text: &str, role: TypeRole, color: StyleColor, gap: f32, most: f32) -> Option<Rect> {
        if self.full || text.is_empty() {
            return None;
        }
        let run = TextRun::new(text).role(role).color(color);
        let room = self.left().min(most);
        let mut layout = draw.layout(&run, f32::INFINITY);
        if layout.size().x > room {
            // Cut by the line's end rather than by `most`: nothing more fits after it.
            self.full = most >= self.left();
            layout = draw.layout(&run.elide(), room);
        }
        let baseline = draw.line_baseline(self.centre, TypeRole::Label);
        let x = self.place(layout.size().x, gap);
        draw.galley(Pos2::new(x, baseline - layout.first_baseline), &layout);
        Some(Rect::from_center_size(Pos2::new(x + layout.size().x / 2.0, self.centre), layout.size()))
    }

    /// Paints `text` next on the line in an outlined chip; a chip that doesn't fit whole is left
    /// out and ends the line. A chip with a `colour` (a tag's) is outlined in it over a tint of it,
    /// its words in the normal ink so they keep their contrast in every theme.
    fn chip(&mut self, draw: &Draw<'_>, text: &str, colour: Option<StyleColor>, style: &StyleCx<'_>, gap: f32) {
        if self.full {
            return;
        }
        let tokens = style.tokens;
        let pad = tokens.space.gap.tight;
        // Uncoloured, as quiet as the muted words beside it: muted ink in a container's border.
        let ink = if colour.is_some() { tokens.color.text.normal } else { tokens.color.text.muted };
        let run = TextRun::new(text).role(TypeRole::Caption).color(style.color(ink));
        let layout = draw.layout(&run, f32::INFINITY);
        let width = layout.size().x + 2.0 * pad;
        if width > self.left() {
            self.full = true;
            return;
        }
        let height = layout.size().y + 2.0 * tokens.space.pad.chip;
        let x = self.place(width, gap);
        let rect = Rect::from_min_size(Pos2::new(x, self.centre - height / 2.0), Vec2::new(width, height));
        let shape = PaintShape::Rect(rect, UiTokens::corner(tokens.shape.radius.sm));
        match colour {
            Some(colour) => {
                draw.data_fill(&shape, DataColor::new(colour.egui().gamma_multiply(CHIP_TINT)));
                draw.stroke(&shape, StrokeWidth::Thin, colour);
            }
            None => draw.stroke(&shape, StrokeWidth::Thin, style.color(tokens.color.line.border)),
        }
        let baseline = draw.line_baseline(self.centre, TypeRole::Label);
        draw.galley(Pos2::new(x + pad, baseline - layout.first_baseline), &layout);
    }
}

/// Why a family needs attention: what puts it in the Needs Attention view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    /// Wanted styles held back because their file is damaged.
    Damaged,
    /// Wanted styles the system refused.
    Refused,
    /// Wanted styles held back because they would shadow a font of the system.
    Conflict,
    /// Wanted styles whose file can't be reached.
    Missing,
    /// The family's fonts are in more than one file of the library.
    Duplicates,
}

/// The problems of a family with `activity` and `copies` copies of its fonts, most pressing
/// first, each with the number of styles (or, for duplicates, files) it concerns: empty exactly
/// when the family is not in Needs Attention.
pub(super) fn problems(activity: &FamilyActivity, copies: usize) -> Vec<(Problem, u64)> {
    let mut all: Vec<(Problem, u64)> = [
        (Problem::Damaged, activity.damaged),
        (Problem::Refused, activity.failed),
        (Problem::Conflict, activity.conflict),
        (Problem::Missing, activity.waiting),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(problem, n)| (problem, u64::from(n)))
    .collect();
    if copies > 1 {
        all.push((Problem::Duplicates, copies as u64));
    }
    all
}

impl Problem {
    /// A word or two for the row.
    fn word(self, words: &LibraryWords) -> &Label {
        match self {
            Problem::Damaged => &words.problem_damaged,
            Problem::Refused => &words.problem_refused,
            Problem::Conflict => &words.problem_conflict,
            Problem::Missing => &words.problem_missing,
            Problem::Duplicates => &words.problem_duplicates,
        }
    }

    /// What is wrong in full, for `n` styles or files.
    fn tip(self, n: u64, words: &LibraryWords, format: &Format) -> String {
        let count = format.integer(n);
        match self {
            Problem::Damaged => words.problem_damaged_tip.text(n, &count),
            Problem::Refused => words.problem_refused_tip.text(n, &count),
            Problem::Conflict => words.problem_conflict_tip.text(n, &count),
            Problem::Missing => words.problem_missing_tip.text(n, &count),
            Problem::Duplicates => words.problem_duplicates_tip.text(n, &count),
        }
        .to_string()
    }
}
/// A family's activation mark: its glyph or words, tone and description, and whether it takes
/// the quiet ink of a mark activation can't change.
struct Mark {
    kind: BadgeKind,
    tone: Tone,
    quiet: bool,
    tip: Label,
}

impl Mark {
    /// The mark of a family nothing of which can be activated, because what it holds is installed
    /// on the system: a quiet checked circle, always available.
    fn installed(words: &LibraryWords) -> Mark {
        Mark { kind: BadgeKind::Glyph(IconId::new("success")), tone: Tone::Neutral, quiet: true, tip: words.badge_installed_tip.clone() }
    }
}

/// The mark of a family's activation, from its library faces: an empty circle when nothing is
/// active, a filled mark when every face that can be is active, the count of active faces when
/// some are, a clock while a change is pending. A family with nothing to activate but installed
/// faces takes the quiet installed mark. A wanted face that isn't active turns it to the warning
/// tone, with a glyph and a name that say so.
fn activation_mark(activity: &FamilyActivity, words: &LibraryWords, format: &Format) -> Mark {
    let (on, total) = (activity.on(), activity.activatable());
    if total == 0 && activity.installed > 0 && activity.pending == 0 && !activity.needs_attention() {
        return Mark::installed(words);
    }
    let counts = [("on", format.integer(on)), ("total", format.integer(total))];
    let counts: Vec<(&str, &str)> = counts.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let partly = words.badge_partly.fill(&counts).to_string();
    let (kind, tip) = if activity.pending > 0 {
        (BadgeKind::Glyph(IconId::new("clock")), words.badge_pending.clone())
    } else if total > 0 && on >= total {
        (BadgeKind::Glyph(IconId::new("success")), words.badge_active.clone())
    } else if on > 0 {
        (BadgeKind::Text(Label::from(words.badge_count.fill(&counts).to_string())), Label::from(partly.clone()))
    } else if activity.needs_attention() {
        (BadgeKind::Glyph(IconId::new("warning")), words.badge_attention.clone())
    } else {
        (BadgeKind::Glyph(IconId::new("circle")), words.badge_inactive.clone())
    };
    if !activity.needs_attention() {
        let tone = if on > 0 { Tone::Good } else { Tone::Neutral };
        return Mark { kind, tone, quiet: false, tip };
    }
    let kind = if matches!(kind, BadgeKind::Text(_)) { kind } else { BadgeKind::Glyph(IconId::new("warning")) };
    let tip = if on > 0 {
        format!("{}{}{}", words.badge_attention.as_str(), words.outcome_join.as_str(), partly)
    } else {
        words.badge_attention.as_str().to_owned()
    };
    Mark { kind, tone: Tone::Warn, quiet: false, tip: Label::from(tip) }
}

/// The family name in the interface's face over a `note`, for a family whose own face isn't
/// drawn, in the inks of the name and of the note.
fn stand_in(cx: &ContentPainterCx<'_>, rect: Rect, name: &str, note: &Label, (ink, muted): (StyleColor, StyleColor)) {
    let (name_band, note_band) = rect.split_top_bottom_at_fraction(0.5);
    cx.with_draw(|draw| {
        draw.text(name_band, &TextRun::new(name).role(TypeRole::BodyStrong).color(ink).elide());
        draw.text(note_band, &TextRun::new(note.as_str()).role(TypeRole::Caption).color(muted).elide());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_room_gives_more_columns_and_a_larger_size_fewer() {
        let (widths, gap) = (120.0..=360.0, 16.0);
        let at = |room: f32, points: f32| grid_columns(room, points, widths.clone(), gap);
        assert!(at(1600.0, 32.0) > at(800.0, 32.0));
        assert!(at(1600.0, 64.0) < at(1600.0, 32.0));
        // A pane narrower than one card still shows one column.
        assert_eq!(at(50.0, 120.0), 1);
        // A room too narrow for two cards of the wish width shows two narrower ones where they fit.
        let two = 2.0 * widths.start() + gap;
        assert!(at(two, 64.0) >= 2 && at(two - 1.0, 64.0) == 1);
    }
}
