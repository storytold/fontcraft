//! Scrolling areas whose content keeps clear of the scroll bar. The app's bars always show at their whole width
//! ([`crate::look`]), and a plain scrolling area takes only that width from its content, which then touches the bar.

use craft::behavior::Axis;
use craft::egui::{Sense, Ui, Vec2};
use craft::ui::contract::{Gap, Pad, PadEdges, Scroll, ShowContainer as _};
use craft::ui::layout::view_room;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::Panel;

/// Shows `body` in `column`, padded and scrolling. The padding at the sides scrolls with the content, so the bar stands
/// at the column's edge and the padding is between it and the content. `gap` is the one between the rows of `body`.
pub fn padded(ui: &mut Ui, column: Stack<'_>, gap: Gap, mut body: impl FnMut(&mut Ui)) {
    column.pad(Pad::Regular).pad_edges(PadEdges::Block).scroll(Scroll::vertical()).show(ui, |ui, _| {
        Stack::new().fill_width().pad(Pad::Regular).pad_edges(PadEdges::Inline).gap(gap).show(ui, |ui, _| body(ui));
    });
}

/// Shows `body` in a panel named `name`, padded with its content in a column inside the panel's own scrolling body, so
/// the padding at the sides scrolls with the content. `body` gets the height the panel shows for the column's content,
/// the panel's view less the column's padding above and below. The window fixes that height, where the column's own
/// view grows with its content.
pub fn panel(ui: &mut Ui, name: Label, mut body: impl FnMut(&mut Ui, f32)) {
    Panel::new(name).pad(Pad::None).show(ui, |ui, _| {
        let pad = Env::of(ui).tokens.space.pad.regular;
        let shown = (room_in_view(ui) - 2.0 * pad).max(0.0);
        padded(ui, Stack::new().fill(), Gap::Row, |ui| body(ui, shown));
    });
}

/// The height the scrolling area around `ui` shows from here down, also in the run that measures its content, whose
/// clip has no end.
fn room_in_view(ui: &Ui) -> f32 {
    view_room(ui, &Env::of(ui), Axis::Y).unwrap_or_else(|| ui.clip_rect().height())
}

/// Shows `body` in `column`, a scrolling area inside something else's padding, a row's gap clear of the bar. `gap` is
/// the one between the rows of `body`.
pub fn nested(ui: &mut Ui, column: Stack<'_>, gap: Gap, mut body: impl FnMut(&mut Ui)) {
    column.scroll(Scroll::vertical()).show(ui, |ui, _| clear_of_bar(ui, gap, &mut body));
}

/// Shows `body` a row's gap short of the end edge, where the bar of the scrolling area around it is. The gap stays
/// while the content fits and no bar shows: the area takes the bar's lane only once its content overflows, so a gap that
/// came and went with the bar would depend on the last pass's overflow and move the wrapping of the text a pass behind
/// it. With one gap throughout, the bar's lane is all that changes when it appears.
pub fn clear_of_bar(ui: &mut Ui, gap: Gap, mut body: impl FnMut(&mut Ui)) {
    Row::new().fill_width().gap(Gap::Row).show(ui, |ui, _| {
        Stack::new().fill_width().gap(gap).show(ui, |ui, _| body(ui));
        ui.allocate_exact_size(Vec2::ZERO, Sense::hover());
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use craft::egui::{Rect, Shape, vec2};
    use craft::ui::style::ScrollBarRest;
    use craft::ui::testing::Fixture;

    use super::*;

    /// Shows the content it is given in a scrolling area.
    type Area = fn(&mut Ui, &mut dyn FnMut(&mut Ui));

    /// Where the rows of `area` lie, and its bar, in a small window with the app's bars.
    fn rows_and_bar(area: Area) -> (Rect, Rect) {
        let (rows, thick) = (Rc::new(Cell::new(Rect::NOTHING)), Rc::new(Cell::new(0.0)));
        let (row, bar) = (Rc::clone(&rows), Rc::clone(&thick));
        let mut fx = Fixture::new(move |ui| {
            bar.set(Env::of(ui).tokens.size.handle.sm);
            area(ui, &mut |ui| {
                let size = vec2(ui.available_width(), 1000.0);
                row.set(ui.allocate_exact_size(size, Sense::hover()).0);
            });
        });
        fx.root_value(ScrollBarRest::Solid);
        fx.room(vec2(200.0, 100.0)).settle();
        let bars = fx.frame_clipped_shapes().into_iter().filter_map(|(_, shape)| match shape {
            Shape::Rect(shape) if (shape.rect.width() - thick.get()).abs() < 0.5 => Some(shape.rect),
            _ => None,
        });
        (rows.get(), bars.reduce(Rect::union).expect("the area shows its bar"))
    }

    #[test]
    fn the_content_of_a_scrolling_area_stands_clear_of_its_bar() {
        let areas: [Area; 2] =
            [|ui, body| padded(ui, Stack::new().fill(), Gap::Row, body), |ui, body| nested(ui, Stack::new().fill(), Gap::Row, body)];
        for area in areas {
            let (rows, bar) = rows_and_bar(area);
            assert!(rows.width() > bar.width(), "the rows have room: {rows:?}");
            assert!(bar.left() - rows.right() >= bar.width() / 2.0, "the rows {rows:?} leave a gap before the bar {bar:?}");
        }
    }
}
