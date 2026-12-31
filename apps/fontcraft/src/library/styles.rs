//! The details pane's Styles tab: the faces of the pane's family, each a name over its sample,
//! with a toggle for a face that can be activated, a line pointing to Info for a damaged one, and
//! a line saying why for one that couldn't be activated.

use std::sync::Arc;

use craft::egui::Ui;
use craft::theme::Variant;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Gap, Props as _, RowAlign, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Picture, PictureSize, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::style::{DataColor, TypeRole};
use craft_font_activation::{ActivationState, Blocked, FaceState};
use craft_font_library::{Check, FaceId, FaceRecord, FamilyKey, Issue, Snapshot};

use super::Library;
use super::activation::{Change, Target};
use super::activation_ui::refusal_text;
use super::duplicates::face_name;
use super::faces::{FaceLoader, Sample, Shown, paint_line};
use super::samples;
use crate::prefs::{DetailsTab, SampleAlign};
use crate::words::LibraryWords;

/// The width of the details pane at its usual size: the samples are the list size up to here and
/// grow with the width beyond it.
const PANE_WIDTH: f32 = 420.0;
/// The most a sample grows over the list size, reached at twice the pane's usual width.
const GROWTH_CAP: f32 = 2.0;
/// The height of a sample's band over its size in points.
const BAND: f32 = 1.6;

/// Whether FontCraft has a file of one of `faces` registered, which keeps it from being moved on
/// Windows until it is deactivated: also while that waits its turn, or after the system refused it.
fn holds_file(state: &ActivationState, faces: &[&FaceRecord]) -> bool {
    state.registered().values().flatten().any(|held| faces.iter().any(|face| face.id == *held))
}

/// Shows the faces of the family `key`, one block each: the style's name, then its sample across
/// the pane's width.
pub(super) fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords, key: &FamilyKey) {
    let snapshot = Arc::clone(&library.snapshot);
    let Some(family) = snapshot.family(key) else { return };
    library.refresh_sources(words);
    let faces: Vec<&FaceRecord> = snapshot.faces_of(family).iter().collect();
    let name = family.name.to_string();

    if holds_file(library.activation.state(), &faces) && cfg!(windows) {
        Notice::new(Tone::Info, words.styles_windows_note.clone()).layout(NoticeLayout::Bar).show(ui);
    }
    if faces.is_empty() {
        Text::new(words.styles_none.clone()).shade(Shade::Muted).show(ui);
        return;
    }

    let state = library.activation.state();
    let refused = library.activation.refused(words);
    let loader = library.faces.clone();
    let view = library.view.clone();
    let mut toggled: Vec<(FaceId, bool)> = Vec::new();
    let mut show_info = false;
    let scripts = faces.iter().fold(0, |all, face| all | face.scripts);
    let text = samples::for_family(&view.sample, scripts, &family.own_sample, samples::Pick::of(&view));
    let points = view.size * (ui.available_width() / PANE_WIDTH).clamp(1.0, GROWTH_CAP);

    Stack::new().fill_width().gap(Gap::Item).label(words.styles_list.fill(&[("family", &name)])).show(ui, |ui, _| {
        for face in &faces {
            let face_state = face_state(&snapshot, state, face.id);
            let full = face_name(&snapshot, face);
            let damaged = is_damaged(&snapshot, face, face_state);
            // An installed face has no toggle: activation never changes it.
            let change = toggle_for(face_state).filter(|change| face.installed_origin().is_none() && (!damaged || *change == Change::Deactivate));
            Stack::new().fill_width().gap(Gap::Tight).show(ui, |ui, _| {
                Row::new().sizing(Sizing::FillWidth).align(RowAlign::SpaceBetween).show(ui, |ui, _| {
                    Text::new(face.style.to_string()).role(TypeRole::Label).show(ui);
                    if let Some(change) = change {
                        let (button, named, label) = match change {
                            Change::Deactivate => (&words.style_deactivate, &words.style_deactivate_named, &words.deactivate_family),
                            _ => (&words.style_activate, &words.style_activate_named, &words.activate_family),
                        };
                        let enabled = refused.is_none();
                        // The face shows the verb; the name says which style it acts on.
                        if Button::new(named.fill(&[("style", &*face.style)]).to_string())
                            .painted(button.clone())
                            .description(label.fill(&[("family", &full)]).to_string())
                            .variant(Variant::SECONDARY)
                            .enabled(enabled)
                            .show(ui)
                            .clicked()
                        {
                            toggled.push((face.id, change == Change::Activate));
                        }
                    }
                });
                if let Some((line, tone)) = trouble(face_state, words) {
                    Text::new(line).tone(tone).show(ui);
                }
                if damaged {
                    Row::new().wrap(true).gap(Gap::Inline).show(ui, |ui, _| {
                        Text::new(words.style_damaged_row.clone()).tone(Tone::Bad).show(ui);
                        if Button::new(words.style_details.clone())
                            .description(words.style_details_label.fill(&[("family", &full)]).to_string())
                            .variant(Variant::GHOST)
                            .show(ui)
                            .clicked()
                        {
                            show_info = true;
                        }
                    });
                } else {
                    sample(ui, &snapshot, &loader, face, text, points);
                }
            });
        }
    });
    if show_info {
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    }
    for (id, activate) in toggled {
        let change = if activate { Change::Activate } else { Change::Deactivate };
        library.change_activation(&Target::Faces(vec![id]), change);
    }
}

/// The text in `face` on one line across the room's width.
fn sample(ui: &mut Ui, snapshot: &Arc<Snapshot>, loader: &FaceLoader, face: &FaceRecord, text: &str, points: f32) {
    let aspect = (ui.available_width() / (points * BAND)).max(1.0);
    let (snapshot, loader, record) = (Arc::clone(snapshot), loader.clone(), face.clone());
    let owned = text.to_owned();
    Picture::painter(text.to_owned(), ThumbAspect::from_ratio(aspect), move |cx, rect| {
        if let Shown::Ready(font) = loader.shown(cx, &snapshot, &record, &owned) {
            paint_line(cx, rect, Sample::new(&owned, &font, points, DataColor::new(cx.ink())), SampleAlign::Start);
        }
    })
    .extent(PictureSize::Fill)
    .show(ui);
}

/// Where the activation of `face` stands: installed for a face with no copy in the library,
/// which activation never sees.
fn face_state<'a>(snapshot: &Snapshot, state: &'a ActivationState, face: FaceId) -> &'a FaceState {
    static INSTALLED: FaceState = FaceState::Installed;
    match snapshot.face(face) {
        Some(record) if !record.in_library() => &INSTALLED,
        _ => state.face(face),
    }
}

/// Whether `face` can't be activated for its file's damage.
fn is_damaged(snapshot: &Snapshot, face: &FaceRecord, state: &FaceState) -> bool {
    matches!(state, FaceState::Blocked(Blocked::Damaged(_)))
        || snapshot.preferred(face).is_some_and(|(file, _)| matches!(file.check, Some(Check::Damaged(_))))
}

/// The line under the name of a wanted face that isn't active, in its tone: why the system or a
/// check refused it, or that its file can't be reached. A damaged file has a line of its own.
fn trouble(state: &FaceState, words: &LibraryWords) -> Option<(String, Tone)> {
    let refused = |reason: &str| words.style_refused_row.fill(&[("reason", reason)]).to_string();
    match state {
        FaceState::Failed(why) => Some((refused(&refusal_text(why, words)), Tone::Bad)),
        FaceState::Blocked(Blocked::Conflict(_)) => Some((refused(words.refusal_system_font.as_str()), Tone::Bad)),
        FaceState::Waiting(_) => Some((words.style_waiting_row.as_str().to_owned(), Tone::Neutral)),
        _ => None,
    }
}

/// What a toggle of a face in `state` does: `None` while it can't change.
fn toggle_for(state: &FaceState) -> Option<Change> {
    match state {
        FaceState::Inactive | FaceState::Implied => Some(Change::Activate),
        FaceState::Active | FaceState::Waiting(_) | FaceState::Blocked(_) | FaceState::Failed(_) => Some(Change::Deactivate),
        FaceState::Pending | FaceState::Installed | FaceState::Unsupported(_) => None,
    }
}

/// One English phrase for `issue`, without a capital or a full stop.
pub fn issue_text(issue: &Issue, words: &LibraryWords) -> String {
    let tag = |tag: &[u8; 4]| String::from_utf8_lossy(tag).trim_end().to_owned();
    match issue {
        Issue::Unreadable => words.issue_unreadable.as_str().to_owned(),
        Issue::TooManyTables => words.issue_too_many_tables.as_str().to_owned(),
        Issue::TableOutsideFile(t) => words.issue_table_outside.fill(&[("table", &tag(t))]).to_string(),
        Issue::TablesOverlap(a, b) => words.issue_tables_overlap.fill(&[("first", &tag(a)), ("second", &tag(b))]).to_string(),
        Issue::MissingTable(t) => words.issue_missing_table.fill(&[("table", &tag(t))]).to_string(),
        Issue::NoOutlines => words.issue_no_outlines.as_str().to_owned(),
        Issue::UnreadableTable(t) => words.issue_unreadable_table.fill(&[("table", &tag(t))]).to_string(),
        Issue::BadMagic => words.issue_bad_magic.as_str().to_owned(),
        Issue::BadUnitsPerEm(units) => words.issue_bad_units.fill(&[("units", &units.to_string())]).to_string(),
        Issue::LocaNotAscending => words.issue_loca_order.as_str().to_owned(),
        Issue::LocaPastGlyf => words.issue_loca_past.as_str().to_owned(),
        Issue::GlyphCountMismatch => words.issue_glyph_count.as_str().to_owned(),
        Issue::CmapGlyphOutOfRange => words.issue_cmap_range.as_str().to_owned(),
        Issue::NoPostScriptName => words.issue_no_ps_name.as_str().to_owned(),
        Issue::BadPostScriptName => words.issue_bad_ps_name.as_str().to_owned(),
        Issue::ChecksumMismatch(t) => words.issue_checksum.fill(&[("table", &tag(t))]).to_string(),
        Issue::AdjustmentWrong => words.issue_adjustment.as_str().to_owned(),
        Issue::MissingOptionalTable(t) => words.issue_optional_table.fill(&[("table", &tag(t))]).to_string(),
        Issue::NoWindowsFamilyName => words.issue_no_windows_family.as_str().to_owned(),
        Issue::NoVersion => words.issue_no_version.as_str().to_owned(),
    }
}
