//! The details pane's tabs that preview a family's fonts. Each module says whether its tab is
//! ready for a family and fills the tab's body; `details` lists them. The style picker is shared:
//! a style picked in one tab is the one the others show.

use craft::egui::Ui;
use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::display::{Shade, Text};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft_font_library::{FaceId, FaceRecord};

use crate::library::preview::Preview;

pub mod features;
pub mod glyphs;
mod panel;
pub mod test;
pub mod variable;

/// The face of `faces` the preview shows: the style the user picked, else `default`.
fn shown_face<'a>(faces: &[&'a FaceRecord], default: &'a FaceRecord, preview: &Preview) -> &'a FaceRecord {
    preview.face.and_then(|id| faces.iter().copied().find(|face| face.id == id)).unwrap_or(default)
}

/// The preview tabs' style picker: a select named `label` over `faces`, bound to the preview's
/// style. A family of one style has nothing to pick: its style shows as muted text in the select's
/// place, with no list to open. Returns the face to show.
fn style_select<'a>(ui: &mut Ui, label: Label, faces: &[&'a FaceRecord], default: &'a FaceRecord, preview: &mut Preview) -> &'a FaceRecord {
    let shown = shown_face(faces, default, preview);
    let mut pick: FaceId = shown.id;
    let entries: Vec<Entry<FaceId>> = faces.iter().map(|face| Entry::new(face.id, Label::from(face.style.to_string()))).collect();
    if faces.len() < 2 {
        // Not a disabled select: CraftLibs' select opens its list on a press even while disabled.
        Text::new(Label::from(shown.style.to_string())).shade(Shade::Muted).show(ui);
        return shown;
    }
    Select::new(label, Bind::bound(&mut pick), &entries).show(ui);
    if pick == shown.id {
        return shown;
    }
    preview.face = Some(pick);
    faces.iter().copied().find(|face| face.id == pick).unwrap_or(shown)
}
