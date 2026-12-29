//! The Print tab: one page of the style the pane shows, black on white, every size at exactly
//! that size. Its choices say what the page shows (the waterfall and its sizes, the sample text,
//! the characters and running text) and are kept in the settings; Print… and Save as PDF… fire
//! their commands, and Defaults puts the choices back.

use std::sync::Arc;

use craft::egui::Ui;
use craft::theme::variant::Variant;
use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, UnitKind};
use craft::ui::style::TypeRole;
use craft::ui::text::{NumberField, TextField};
use craft_font_library::{FaceRecord, Family, FamilyKey, Snapshot};

use crate::library::commands::LibraryCommand;
use crate::library::faces::sample_face;
use crate::library::preview::Preview;
use crate::library::{Library, samples};
use crate::prefs::{SHEET_PARAGRAPHS, SHEET_POINTS, SHEET_SIZES, SheetPrefs};
use crate::words::LibraryWords;

/// Whether the tab has something to print for `family`: a face.
pub fn ready(snapshot: &Snapshot, family: &Family) -> bool {
    !snapshot.faces_of(family).is_empty()
}

/// The sizes as the field writes them: "6, 8, 10.5".
pub fn sizes_text(sizes: &[f32]) -> String {
    let one = |size: &f32| if size.fract() == 0.0 { format!("{size:.0}") } else { format!("{size:.1}") };
    sizes.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// The sizes typed in `text`: its numbers, apart at commas, semicolons or spaces, each within
/// [`SHEET_POINTS`] and once, smallest first. Words and numbers out of reach are left out.
pub fn parse_sizes(text: &str) -> Vec<f32> {
    let typed = SheetPrefs {
        sizes: text.split([',', ';', ' ']).filter_map(|part| part.trim().parse::<f32>().ok()).filter(|size| *size > 0.0).collect(),
        ..SheetPrefs::default()
    };
    typed.sizes()
}

/// The sizes field's text while it is being typed in, and the sizes it was last written from.
#[derive(Clone, Default)]
struct SizesDraft {
    text: String,
    from: Vec<f32>,
}

impl SizesDraft {
    /// The field as the sizes of `sheet` fill it.
    fn of(sheet: &SheetPrefs) -> SizesDraft {
        SizesDraft { text: sizes_text(&sheet.sizes()), from: sheet.sizes.clone() }
    }
}

/// Fills the tab's body for the family `key`.
pub fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords, key: &FamilyKey, preview: &mut Preview) {
    let snapshot = Arc::clone(&library.snapshot);
    let Some(family) = snapshot.family(key) else { return };
    let faces: Vec<&FaceRecord> = snapshot.faces_of(family).iter().collect();
    let Some(default) = sample_face(&snapshot, family) else { return };
    let names = library.style_names(&snapshot, &faces, words);
    let env = Env::of(ui);
    let gap = env.tokens.space.gap.stack;
    let view = &library.view;
    let sample = samples::for_family(samples::typed(&view.sample), family.scripts, &family.own_sample, samples::Pick::of(view)).to_owned();
    let saved = library.settings.lock().get().print.sheet.clone();
    let mut sheet = saved.clone().numbered();

    // The style, shared with the other tabs.
    super::style_select(ui, words.glyphs_style.clone(), &faces, &names, default, preview);
    Text::new(words.print_sheet_intro.clone()).shade(Shade::Muted).show(ui);
    ui.add_space(gap);

    // The waterfall.
    heading(ui, &words.print_waterfall);
    Checkbox::new(Bind::bound(&mut sheet.waterfall)).label(words.print_waterfall_on.clone()).show(ui);
    RadioGroup::new(words.print_waterfall_lines.clone(), Bind::bound(&mut sheet.waterfall_sample)).enabled(sheet.waterfall).show(ui, |ui, _| {
        Row::new().wrap(true).show(ui, |ui, _| {
            Radio::new(false).label(words.print_waterfall_name.clone()).show(ui);
            Radio::new(true).label(words.print_waterfall_sample.clone()).show(ui);
        });
    });
    Text::new(words.print_sizes.clone()).shade(Shade::Muted).show(ui);
    let draft_id = ui.scope_id().with("print-sizes");
    let mut draft: SizesDraft = ui.data(|data| data.get_temp(draft_id)).unwrap_or_default();
    if draft.from != sheet.sizes {
        draft = SizesDraft::of(&sheet);
    }
    let typed = draft.text.clone();
    let mut reset = false;
    Row::new().fill_width().show(ui, |ui, _| {
        TextField::new(words.print_sizes.clone(), Bind::bound(&mut draft.text)).sizing(Sizing::FillWidth).enabled(sheet.waterfall).show(ui);
        reset = Button::new(words.print_sizes_reset.clone()).variant(Variant::SECONDARY).id_salt("print-sizes-reset").show(ui).clicked();
    });
    if reset {
        sheet.sizes = SHEET_SIZES.to_vec();
        draft = SizesDraft::of(&sheet);
    } else if draft.text != typed {
        // A list that reads as no size keeps the last one until it does.
        let sizes = parse_sizes(&draft.text);
        if !sizes.is_empty() {
            sheet.sizes.clone_from(&sizes);
            draft.from = sizes;
        }
    }
    ui.add_space(gap);

    // The sample text and the characters.
    heading(ui, &words.print_sample_text);
    Row::new().wrap(true).show(ui, |ui, _| {
        Checkbox::new(Bind::bound(&mut sheet.sample)).label(words.print_sample_at.clone()).show(ui);
        points_field(ui, words.print_sample_at.as_str(), &mut sheet.sample_size, sheet.sample, "print-sample-size");
    });
    Text::new(format!("\u{201c}{sample}\u{201d}")).shade(Shade::Muted).show(ui);
    Checkbox::new(Bind::bound(&mut sheet.characters)).label(words.print_characters_on.clone()).show(ui);
    ui.add_space(gap);

    // The running text.
    heading(ui, &words.print_running_text);
    let counted = |n: u8| words.print_paragraphs.text(u64::from(n), &n.to_string()).to_string();
    let paragraphs: Vec<Entry<u8>> = SHEET_PARAGRAPHS.map(|n| Entry::new(n, counted(n))).collect();
    let mut count = sheet.paragraph_count();
    Row::new().wrap(true).show(ui, |ui, _| {
        Checkbox::new(Bind::bound(&mut sheet.running)).label(words.print_running_on.clone()).show(ui);
        let label = words.print_running_paragraphs.clone();
        if sheet.running {
            Select::new(label, Bind::bound(&mut count), &paragraphs).id(ui.scope_id().with("print-paragraphs")).show(ui);
        } else {
            super::one_choice(ui, label, &counted(count), TypeRole::Body);
        }
        Text::new(words.print_running_at.clone()).shade(Shade::Muted).show(ui);
        points_field(ui, words.print_running_size.as_str(), &mut sheet.running_size, sheet.running, "print-running-size");
    });
    sheet.paragraphs = count;
    Text::new(words.print_running_note.clone()).shade(Shade::Muted).show(ui);
    ui.add_space(gap);

    // Print, save, or put the choices back.
    let mut defaults = false;
    Row::new().wrap(true).show(ui, |ui, _| {
        Button::new(words.print_button.clone()).command(LibraryCommand::PrintSheet).variant(Variant::PRIMARY).id_salt("print-sheet").show(ui);
        Button::new(words.print_sheet_save_pdf.clone())
            .command(LibraryCommand::SaveSheetPdf)
            .variant(Variant::SECONDARY)
            .id_salt("save-sheet-pdf")
            .show(ui);
        defaults = Button::new(words.print_sheet_defaults.clone()).variant(Variant::SECONDARY).id_salt("print-sheet-defaults").show(ui).clicked();
    });
    if defaults {
        sheet = SheetPrefs::default();
        draft = SizesDraft::of(&sheet);
    }
    ui.data_mut(|data| data.insert_temp(draft_id, draft));
    if sheet != saved {
        library.settings.lock().update(|all| all.print.sheet = sheet);
    }
}

/// A section's name over its choices.
fn heading(ui: &mut Ui, name: &craft::ui::runtime::env::Label) {
    Text::new(name.as_str().to_uppercase()).role(TypeRole::SectionCaption).shade(Shade::Muted).show(ui);
}

/// A size in points named `label`, within [`SHEET_POINTS`]; off while its choice is.
fn points_field(ui: &mut Ui, label: &str, points: &mut f32, enabled: bool, salt: &str) {
    let shown = Some(f64::from(*points));
    let mut typed = shown;
    NumberField::new(label.to_owned(), Bind::bound(&mut typed))
        .range(SHEET_POINTS)
        .unit_kind(UnitKind::Points)
        .enabled(enabled)
        .id(ui.scope_id().with(salt))
        .show(ui);
    if let Some(typed) = typed.filter(|typed| Some(*typed) != shown) {
        *points = typed.clamp(*SHEET_POINTS.start(), *SHEET_POINTS.end()) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_sizes, sizes_text};

    #[test]
    fn typed_sizes_read_as_their_numbers_smallest_first_and_each_once() {
        assert_eq!(parse_sizes("12, 6;8 8  10.5"), [6.0, 8.0, 10.5, 12.0], "commas, semicolons and spaces part the sizes");
        assert_eq!(parse_sizes("6, big, -3, 0"), [6.0], "words and sizes below nothing are left out");
        assert_eq!(parse_sizes("10.25, 10.3, 9.96"), [10.0, 10.3], "sizes go to the tenth of a point the sheet labels them with");
        assert!(parse_sizes("1, 999").iter().all(|size| (4.0..=200.0).contains(size)), "sizes out of reach come within it");
        assert_eq!(parse_sizes(&sizes_text(&[6.0, 10.5, 72.0])), [6.0, 10.5, 72.0], "the field reads back the sizes it writes");
    }
}
