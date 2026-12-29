//! The details pane's tabs that preview a family's fonts. Each module says whether its tab is
//! ready for a family and fills the tab's body; `details` lists them. The style picker is shared:
//! a style picked in one tab is the one the others show.

use craft::egui::Ui;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::style::TypeRole;
use craft_font_library::{FaceId, FaceRecord};

use crate::library::preview::Preview;

pub mod features;
pub mod glyphs;
mod panel;
pub mod print;
pub mod test;
pub mod variable;

/// The face of `faces` the preview shows: the style the user picked, else `default`.
fn shown_face<'a>(faces: &[&'a FaceRecord], default: &'a FaceRecord, preview: &Preview) -> &'a FaceRecord {
    preview.face.and_then(|id| faces.iter().copied().find(|face| face.id == id)).unwrap_or(default)
}

/// The one value `value` a choice has now, where its select named `label` would stand: muted text
/// on one line, in a group of that name, with no list to open. Not a disabled select: a press opens
/// the list of one inside a split pane, as the details pane and the comparison are, because the
/// pane senses the press for the controls in it whether they are on or off.
pub(super) fn one_choice(ui: &mut Ui, label: impl Into<Label>, value: &str, role: TypeRole) {
    Row::new().label(label).show(ui, |ui, _| {
        Text::new(Label::from(value.to_owned())).role(role).shade(Shade::Muted).elide(Elide::End).show(ui);
    });
}

/// The preview tabs' style picker: a select named `label` over `faces`, which go by `names`
/// ([`Library::style_names`]), bound to the preview's style; for a family of one style,
/// [`one_choice`]. A style picked shows at its own values. Returns the face to show.
///
/// [`Library::style_names`]: crate::library::Library::style_names
fn style_select<'a>(
    ui: &mut Ui,
    label: Label,
    faces: &[&'a FaceRecord],
    names: &[String],
    default: &'a FaceRecord,
    preview: &mut Preview,
) -> &'a FaceRecord {
    let shown = shown_face(faces, default, preview);
    let mut pick: FaceId = shown.id;
    let entries: Vec<Entry<FaceId>> = faces.iter().zip(names).map(|(face, name)| Entry::new(face.id, Label::from(name.clone()))).collect();
    if faces.len() < 2 {
        one_choice(ui, label, &shown.style, TypeRole::Body);
        return shown;
    }
    Select::new(label, Bind::bound(&mut pick), &entries).show(ui);
    if pick == shown.id {
        return shown;
    }
    preview.pick(pick);
    faces.iter().copied().find(|face| face.id == pick).unwrap_or(shown)
}
