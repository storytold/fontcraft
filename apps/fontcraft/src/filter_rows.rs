//! The filter rows the library's and the online browser's filter columns share.

use craft::egui::Ui;
use craft::i18n::Format;
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::env::Label;
use craft::ui::style::TypeRole;

/// A filter row: the named `control` in the room `count` leaves at the row's end, so a long name is
/// cut there (whole in the control's tooltip) and never reaches the count. Both are craft children
/// of the row, so both are centred on its line and the count stands level with the name.
pub(crate) fn counted_row(ui: &mut Ui, count: String, mut control: impl FnMut(&mut Ui)) {
    Row::new().fill_width().gap(Gap::Tight).show(ui, |ui, _| {
        Stack::new().fill_width().gap(Gap::None).show(ui, |ui, _| control(ui));
        Text::new(count.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    });
}

/// A radio group named `label` of `rows`, each a value, its name and how many families it would
/// show, the number at the row's end and in the radio's description. A control high with no gap
/// between rows, as a list's rows stand.
pub(crate) fn radio_column<T: Clone + PartialEq + Send + Sync + 'static>(
    ui: &mut Ui,
    label: Label,
    format: &Format,
    current: &mut T,
    rows: &[(T, Label, u64)],
) {
    RadioGroup::new(label, Bind::bound(current)).show(ui, |ui, _| {
        Stack::new().gap(Gap::None).show(ui, |ui, _| {
            for (value, name, count) in rows {
                let count = format.integer(*count);
                counted_row(ui, count.clone(), |ui| {
                    Radio::new(value.clone()).label(name.clone()).description(count.clone()).tooltip(name.clone()).show(ui);
                });
            }
        });
    });
}
