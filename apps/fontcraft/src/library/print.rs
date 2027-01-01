//! Printing: File › Print Specimen…, the Info tab's Print…, the Glyphs tab's Print…, the Print tab's
//! Print… and the comparison's Print… open the Print dialog over a family's specimen, a style's
//! glyphs, a style's one-page sheet or the compared families on one page. The dialog previews the
//! pages; Print sends them to the printer chosen, and Save as PDF asks where to save them. The
//! Glyphs and Print tabs' Save as PDF… ask where to save their sheet without the dialog. Each sheet
//! is laid out and written as PDF off the UI thread.

pub mod sheets;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use craft::egui::{Context, FontData, FontFamily, pos2, vec2};
use craft::host::{Host, PickId, PickRequest, Picked};
use craft::i18n::{DateStyle, DateTime, Format, TimeZone, fmt_plain};
use craft::print::ui::{
    Destination, Duplex, HostedPrint, PrintAnswer, PrintFinish, PrintLayout, PrintSection, PrintSheet, Printer, SheetPage, State,
};
use craft::theme::variant::Tone;
use craft::ui::contract::{Politeness, Show as _, announce};
use craft::ui::dialog::{DialogHost, DialogResult};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, PagerStep, PanePager, Param, ParamKind};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::StyleCx;
use craft_font_library::{FaceId, FamilyKey, Grouping};

use super::preview::Tag;
use super::{Action, Library, samples};
use crate::words::LibraryWords;
use sheets::{Compared, Content, Coords, FaceData, Failure, GlyphLook, PageLook, Paper, Sheet, Written};

/// The purpose the save picker remembers its last folder under.
const SAVE_PURPOSE: &str = "print-pdf";
/// The most bytes of a sheet's name. File systems and print queues take 255; the rest is room for
/// an extension and for what a save dialog adds.
const NAME_BYTES: usize = 200;
/// The dialog's keys of the styles and the paper choices.
const STYLES: &str = "styles";
const PAPER: &str = "paper";
const EVERY: &str = "every";
const THIS: &str = "this";

/// What a sheet shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The family's specimen.
    Specimen,
    /// Every character of one style.
    Glyphs,
    /// One page of one style, as the Print tab sets it.
    Sheet,
    /// The comparison's members on one page.
    Comparison,
}

/// A print asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Open the Print dialog over the `kind` sheet of `family`, in the style `face` (the family's
    /// sample face without one).
    Open { kind: Kind, family: FamilyKey, face: Option<FaceId> },
    /// Ask where to save the `kind` sheet of `family` in the style `face` as PDF, on the paper
    /// last printed on, and save it there, without the Print dialog.
    SaveAs { kind: Kind, family: FamilyKey, face: Option<FaceId> },
    /// Open the Print dialog over the comparison.
    OpenComparison,
    /// Write the sheet of `request` with `choices` as PDF to `into`.
    Save { request: Request, choices: Choices, into: PathBuf },
}

/// One style of a sheet: its name, file and index in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub name: String,
    pub path: PathBuf,
    pub index: u32,
    /// The variation coordinates it is printed at, of [`coords_of`].
    pub coords: Coords,
}

/// Everything a sheet is made from, read from the library on the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub kind: Kind,
    /// The family's name; empty for a comparison, which `compared` names.
    pub family: String,
    /// The family's styles; a glyph sheet's one style.
    pub styles: Vec<Style>,
    /// The style shown first, in `styles`.
    pub shown: usize,
    pub sample: String,
    pub paragraph: String,
    /// How a glyph sheet looks.
    pub look: GlyphLook,
    /// How a one-page sheet looks and what it shows.
    pub page: Box<PageLook>,
    /// A comparison's members, with `styles`: each one's family name and the text it reads.
    pub compared: Vec<(String, String)>,
}

impl Request {
    /// The sheet's name, for its file and its job in the print queue, cut to [`NAME_BYTES`]. A
    /// comparison is named by the families it shows: all but those `left_out`.
    fn name(&self, left_out: &[String], words: &LibraryWords) -> String {
        let name = match self.styles.get(self.shown) {
            _ if self.kind == Kind::Comparison => {
                let mut left_out = left_out.to_vec();
                let shown = self.compared.iter().map(|(family, _)| family.as_str()).filter(|family| {
                    // Two families can share a name: each one left out takes one of it.
                    let gone = left_out.iter().position(|out| out == family);
                    gone.map(|at| left_out.swap_remove(at)).is_none()
                });
                let shown = shown.collect::<Vec<_>>().join(", ");
                fmt_plain(words.print_compare_name.as_str(), &[("families", &shown)])
            }
            Some(style) if !style.name.eq_ignore_ascii_case("regular") => format!("{} {}", self.family, style.name),
            _ => self.family.clone(),
        };
        if name.len() <= NAME_BYTES {
            return name;
        }
        let end = name.char_indices().map(|(at, _)| at).take_while(|at| *at <= NAME_BYTES).last().unwrap_or(0);
        name[..end].trim_end_matches([' ', ',']).to_owned()
    }
}

/// The dialog's choices that change the pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    pub paper: Paper,
    pub every_style: bool,
}

/// Lists the printers; tests replace the system's spooler.
pub type Discover = Arc<dyn Fn() -> Vec<Printer> + Send + Sync>;

/// What a print or a save did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub pages: usize,
    /// The families the pages leave out, as their fonts couldn't be read.
    pub left_out: Vec<String>,
    pub done: Result<Done, Fail>,
}

/// Why a print or a save failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    /// The sheet couldn't be made: what went wrong.
    Sheet(String),
    /// The printing system's message.
    Print(String),
    /// The system's message.
    Save(String),
}

/// Where the pages went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Done {
    Printed(String),
    Saved(PathBuf),
}

/// The preview's pages, laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Laid {
    pages: usize,
    /// As [`Outcome::left_out`].
    left_out: Vec<String>,
}

/// The open dialog's sheet, the preview's pages, and the job under way.
#[derive(Default)]
pub(crate) struct Printing {
    /// The sheet the open dialog prints.
    open: Option<Request>,
    /// The page the preview shows, from 0.
    page: usize,
    /// The preview's choices, and its pages once laid out.
    preview: Option<(Choices, Option<Result<Laid, Failure>>)>,
    previewing: Option<Receiver<Result<Laid, Failure>>>,
    /// The printer list being read.
    discovering: bool,
    /// The save picker's question, and what it saves.
    pick: Option<(PickId, Request, Choices)>,
    running: Option<Receiver<Outcome>>,
    /// The last print's or save's outcome, until the user dismisses it.
    pub(crate) outcome: Option<Outcome>,
    discover: Option<Discover>,
}

impl Printing {
    /// Lists printers with `discover` in place of the system's spooler.
    #[cfg(test)]
    pub(crate) fn set_discover(&mut self, discover: Discover) {
        self.discover = Some(discover);
    }

    /// The sheet the open dialog prints.
    #[cfg(test)]
    pub(crate) fn open_request(&self) -> Option<Request> {
        self.open.clone()
    }

    /// Whether the open dialog still waits for the printers or for its first pages. Either can change
    /// its height, which moves its buttons.
    #[cfg(test)]
    pub(crate) fn loading(&self) -> bool {
        self.open.is_some() && (self.discovering || !matches!(&self.preview, Some((_, Some(_)))))
    }

    /// Whether a print or a save runs.
    pub(crate) fn busy(&self) -> bool {
        self.running.is_some() || self.pick.is_some()
    }
}

/// The variation coordinates every sheet prints a face at, as the window draws it: the face's `own`
/// values, a named instance's, with `moved`, the axes the user moved, over them.
pub(super) fn coords_of(own: &[(Tag, f32)], moved: &BTreeMap<Tag, f32>) -> Coords {
    let mut at: BTreeMap<Tag, f32> = own.iter().copied().collect();
    at.extend(moved);
    Coords { own: own.to_vec(), at: at.into_iter().collect() }
}

/// The sheet of `kind` for `family` in the style `face`, from the library.
fn request(library: &Library, kind: Kind, key: &FamilyKey, face: Option<FaceId>) -> Option<Request> {
    let snapshot = &library.snapshot;
    let family = snapshot.family(key)?;
    let default = snapshot.sample_face(family)?;
    let faces = snapshot.faces_of(family);
    let shown_id = face.filter(|id| faces.iter().any(|f| f.id == *id)).unwrap_or(default.id);
    // The style the preview tabs show: the family's sample face where none is picked or the one picked is gone.
    let preview = &library.details.preview;
    let held = preview.face.filter(|id| faces.iter().any(|f| f.id == *id)).unwrap_or(default.id);
    let unmoved = BTreeMap::new();
    let mut styles = Vec::new();
    let mut shown = 0;
    for face in faces {
        let Some((file, scanned)) = library.file_shown(snapshot, face) else { continue };
        if face.id == shown_id {
            shown = styles.len();
        } else if kind != Kind::Specimen {
            continue;
        }
        let moved = preview.moved(key, face.id, held).unwrap_or(&unmoved);
        let coords = coords_of(&scanned.variations, moved);
        styles.push(Style { name: face.style.to_string(), path: file.key.path.clone(), index: scanned.index, coords });
    }
    if styles.is_empty() {
        return None;
    }
    let view = &library.view;
    let pick = samples::Pick::of(view);
    let typed = samples::typed(&view.sample);
    let sample = samples::one_line(samples::for_family(typed, family.scripts, &family.own_sample, pick));
    let own = samples::one_line(samples::for_family("", family.scripts, &family.own_sample, pick));
    // The pangrams make a paragraph of a Latin sample; another sample is repeated.
    let paragraph = if typed.is_empty() && sample == samples::PANGRAM { samples::SENTENCES[..6].join(" ") } else { [sample.as_str(); 4].join(" ") };
    let look = glyph_look(library, styles.get(shown).map(|style| style.path.as_path()));
    let page = Box::new(PageLook {
        options: library.settings.lock().get().print.sheet.clone(),
        sample: sample.clone(),
        own,
        styles: faces.len(),
        format: look.format.clone(),
        accent: look.accent,
        date: look.date.clone(),
    });
    // The family without the style, which an entry of one style has in its name: the sheet adds it.
    let name = match (snapshot.grouping, snapshot.preferred(default)) {
        (Grouping::Styles, Some((_, scanned))) => scanned.family.clone(),
        _ => family.name.to_string(),
    };
    Some(Request { kind, family: name, styles, shown, sample, paragraph, look, page, compared: Vec::new() })
}

/// How a glyph sheet of the file at `path` looks: the size last chosen, the file's format, the
/// theme's accent as paper shows it, and today's date on the system's clock, as the user's region
/// writes dates.
pub(super) fn glyph_look(library: &Library, path: Option<&std::path::Path>) -> GlyphLook {
    let size = library.settings.lock().get().print.glyph_points();
    let format = path.and_then(|path| path.extension()).map(|ext| ext.to_string_lossy().to_uppercase()).unwrap_or_default();
    let ctx = &library.repaint;
    let env = Env::of_root(ctx);
    let accent = StyleCx::of_env(ctx, &env).color(env.tokens.color.accent.indicator).egui();
    let date = Some(env.dates().format(DateTime::from_system(std::time::SystemTime::now(), TimeZone::Local), DateStyle::DATE));
    GlyphLook { size, format, accent: sheets::paper_accent([accent.r(), accent.g(), accent.b()]), date }
}

/// The interface's faces in the order it falls back through them, which the sheets' headings and
/// notes are drawn in.
fn label_faces(ctx: &Context) -> Vec<Arc<FontData>> {
    ctx.fonts(|fonts| {
        let definitions = fonts.definitions();
        let names = definitions.families.get(&FontFamily::Proportional).into_iter().flatten();
        names.filter_map(|name| definitions.font_data.get(name).cloned()).collect()
    })
}

/// Reads the fonts of `request` and writes its sheet with `choices`.
fn make(request: &Request, choices: Choices, labels: &[Arc<FontData>], words: LibraryWords, language: &str) -> Result<Written, Failure> {
    let read = |style: &Style| match craft_font_library::font_bytes(&style.path) {
        Ok(bytes) => Ok(FaceData { style: style.name.clone(), data: bytes.into(), index: style.index, coords: style.coords.clone() }),
        Err(_) => Err(Failure::Font(style.name.clone())),
    };
    let content = match request.kind {
        Kind::Glyphs => Content::Glyphs(read(request.styles.get(request.shown).ok_or(Failure::Font(String::new()))?)?, request.look.clone()),
        Kind::Sheet => Content::Page(read(request.styles.get(request.shown).ok_or(Failure::Font(String::new()))?)?, (*request.page).clone()),
        Kind::Comparison => {
            let members = request.styles.iter().zip(&request.compared);
            let compared = members.map(|(style, (family, text))| Compared { family: family.clone(), face: read(style).ok(), text: text.clone() });
            Content::Compare(compared.collect(), request.look.clone())
        }
        Kind::Specimen if choices.every_style && request.styles.len() > 1 => Content::Specimen {
            faces: request.styles.iter().map(read).collect::<Result<_, _>>()?,
            shown: request.shown,
            every_style: true,
            sample: request.sample.clone(),
            paragraph: request.paragraph.clone(),
        },
        Kind::Specimen => Content::Specimen {
            faces: vec![read(request.styles.get(request.shown).ok_or(Failure::Font(String::new()))?)?],
            shown: 0,
            every_style: false,
            sample: request.sample.clone(),
            paragraph: request.paragraph.clone(),
        },
    };
    let labels = labels.iter().map(|label| {
        let bytes: &[u8] = (*label.font).as_ref();
        FaceData { style: String::new(), data: Arc::from(bytes), index: label.index, coords: Coords::default() }
    });
    let format = Arc::new(Format::from_tag(language));
    let sheet = Sheet { family: request.family.clone(), content, paper: choices.paper, labels: labels.collect(), words, format };
    let written = sheets::write(&sheet);
    if let Err(Failure::Pdf(error)) = &written {
        log::warn!("a sheet can't be written as PDF: {error}");
    }
    written
}

/// What `failure` says.
fn failure_text(failure: &Failure, words: &LibraryWords) -> String {
    match failure {
        Failure::Font(style) => words.print_font_failed.fill(&[("style", style)]),
        Failure::Pdf(_) => words.print_pdf_failed.as_str().to_owned(),
    }
}

/// Carries out `ask` for [`Library::act`].
pub(super) fn carry_out(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords, ask: Ask) {
    match ask {
        Ask::Open { kind, family, face } => open(library, host, dialogs, words, kind, &family, face),
        Ask::OpenComparison => {
            if let Some(request) = super::compare::print_request(library) {
                open_dialog(library, host, dialogs, words, request);
            }
        }
        Ask::SaveAs { kind, family, face } => save_as(library, host, words, kind, &family, face),
        Ask::Save { request, choices, into } => start(library, host, words, request, choices, Target::File(into), JobSettings::default()),
    }
}

/// Asks where to save the sheet as PDF, on the paper last printed on.
fn save_as(library: &mut Library, host: &Host, words: &LibraryWords, kind: Kind, family: &FamilyKey, face: Option<FaceId>) {
    if library.printing.busy() {
        return;
    }
    let Some(request) = request(library, kind, family, face) else { return };
    let saved = library.settings.lock().get().print.clone();
    let paper = Paper::from_key(&saved.paper).unwrap_or_else(|| Paper::for_language(host.language_code()));
    let choices = Choices { paper, every_style: kind == Kind::Specimen && saved.every_style };
    ask_where(library, host, words, request, choices, &[]);
}

/// Opens the save picker for the PDF of `request`, which leaves `left_out` out; its answer starts
/// the save.
fn ask_where(library: &mut Library, host: &Host, words: &LibraryWords, request: Request, choices: Choices, left_out: &[String]) {
    if library.printing.pick.is_none() {
        let pick = PickRequest::save(SAVE_PURPOSE)
            .title(words.print_save_title.as_str())
            .filter(words.print_pdf_filter.as_str(), &["pdf"])
            .file_name(format!("{}.pdf", safe_name(&request.name(left_out, words))));
        library.printing.pick = Some((host.files().pick(pick), request, choices));
    }
}

fn open(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords, kind: Kind, family: &FamilyKey, face: Option<FaceId>) {
    if dialogs.get::<HostedPrint>().is_some() {
        return;
    }
    let Some(request) = request(library, kind, family, face) else { return };
    open_dialog(library, host, dialogs, words, request);
}

/// Opens the Print dialog over `request`. It stays closed while a print or a save runs, as what it
/// would start could not.
fn open_dialog(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords, request: Request) {
    if library.printing.busy() || dialogs.get::<HostedPrint>().is_some() {
        return;
    }
    let kind = request.kind;
    let saved = library.settings.lock().get().print.clone();
    let paper = Paper::from_key(&saved.paper).unwrap_or_else(|| Paper::for_language(host.language_code()));
    let mut fields = DialogFields::new();
    fields.set(PAPER, FieldValue::Text(paper.key().to_owned()));
    let mut params = Vec::new();
    if kind == Kind::Specimen && request.styles.len() > 1 {
        let every = if saved.every_style { EVERY } else { THIS };
        fields.set(STYLES, FieldValue::Text(every.to_owned()));
        let choices = vec![(THIS.to_owned(), words.print_this_style.clone()), (EVERY.to_owned(), words.print_every_style.clone())];
        params.push(Param::new(STYLES, words.print_styles.clone(), ParamKind::radio(choices, Some(every.to_owned()))));
    }
    let papers = vec![(Paper::A4.key().to_owned(), words.print_a4.clone()), (Paper::Letter.key().to_owned(), words.print_letter.clone())];
    params.push(Param::new(PAPER, words.print_paper.clone(), ParamKind::choice(papers, Some(paper.key().to_owned()))));
    let title = match kind {
        Kind::Specimen => words.print_specimen_title.clone(),
        Kind::Glyphs => words.print_glyphs_title.clone(),
        Kind::Sheet => words.print_sheet_title.clone(),
        Kind::Comparison => words.print_compare_title.clone(),
    };
    let dialog = HostedPrint::new(State::default(), fields, vec![PrintSection::new(words.print_section.clone(), params)])
        .layout(PrintLayout::Document)
        .title(title);
    dialogs.open(dialog);
    let printing = &mut library.printing;
    printing.open = Some(request);
    printing.page = 0;
    printing.preview = None;
    printing.previewing = None;
}

/// The choices in the dialog's `fields`.
fn choices_of(fields: &DialogFields) -> Choices {
    Choices { paper: fields.text(PAPER).and_then(Paper::from_key).unwrap_or_default(), every_style: fields.text(STYLES) == Some(EVERY) }
}

/// Serves the open dialog and reads the answers of the save picker and the job; each frame, from
/// [`Library::act`].
pub(super) fn pump(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords) {
    match dialogs.take::<HostedPrint>() {
        Some(DialogResult::Ok(answer)) => finish(library, host, words, answer),
        Some(_) => library.printing.open = None,
        None => serve(library, host, dialogs, words),
    }
    if let Some((id, _, _)) = &library.printing.pick
        && let Some(picked) = host.files().take_answer(*id)
        && let Some((_, request, choices)) = library.printing.pick.take()
    {
        match picked {
            Picked::Saved { path: into, .. } => library.ask(Action::Print(Ask::Save { request, choices, into })),
            Picked::Cancelled => {}
            Picked::Unavailable(error) | Picked::Failed(error) => {
                let outcome = Outcome { pages: 0, left_out: Vec::new(), done: Err(Fail::Save(error)) };
                announce(&library.repaint, outcome_text(&outcome, words).0, Politeness::Polite);
                library.printing.outcome = Some(outcome);
            }
            other => log::warn!("save picker: {other:?}"),
        }
    }
    let ended = match &library.printing.running {
        Some(running) => match running.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Disconnected) => Some(Outcome { pages: 0, left_out: Vec::new(), done: Err(Fail::Print(String::new())) }),
            Err(TryRecvError::Empty) => None,
        },
        None => None,
    };
    if let Some(outcome) = ended {
        library.printing.running = None;
        let (text, _) = outcome_text(&outcome, words);
        announce(&library.repaint, text, Politeness::Polite);
        library.printing.outcome = Some(outcome);
    }
}

/// Lists the printers when the dialog asks, lays out the pages for its choices and shows them.
fn serve(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords) {
    let Some(dialog) = dialogs.get_mut::<HostedPrint>() else { return };
    let Some(request) = library.printing.open.clone() else { return };
    let printing = &mut library.printing;
    if dialog.take_refresh() && !printing.discovering {
        let discover =
            printing.discover.clone().unwrap_or_else(|| Arc::new(|| craft::print::printer_queues().into_iter().map(Printer::from).collect()));
        let (tx, rx) = channel();
        let wake = library.repaint.clone();
        host.jobs().spawn(
            "printers",
            Box::new(move || {
                let _ = tx.send(discover());
                wake.request_repaint();
            }),
        );
        dialog.listen(rx);
        printing.discovering = true;
    }
    let state = dialog.state();
    if printing.discovering && !state.discovering() {
        printing.discovering = false;
    }
    // With no printer to print on, the dialog saves as PDF.
    let none_found = !printing.discovering && state.printers.is_empty();
    if none_found && matches!(&state.settings.destination, Destination::Printer(name) if name.is_empty()) {
        dialog.state_mut().settings.destination = Destination::File;
    }

    let choices = choices_of(dialog.fields());
    if printing.preview.as_ref().is_none_or(|(laid_out, _)| *laid_out != choices) {
        printing.preview = Some((choices, None));
        printing.page = 0;
        let (tx, rx) = channel();
        let (labels, words, language, wake) =
            (label_faces(&library.repaint), words.clone(), host.language_code().to_owned(), library.repaint.clone());
        let request = request.clone();
        host.jobs().spawn(
            "print-preview",
            Box::new(move || {
                let laid = |written: Written| Laid { pages: written.pages, left_out: written.left_out };
                let _ = tx.send(make(&request, choices, &labels, words, &language).map(laid));
                wake.request_repaint();
            }),
        );
        printing.previewing = Some(rx);
    }
    if let Some(rx) = &printing.previewing {
        match rx.try_recv() {
            Ok(laid_out) => {
                if let Some((_, pages)) = &mut printing.preview {
                    *pages = Some(laid_out);
                }
                printing.previewing = None;
            }
            Err(TryRecvError::Disconnected) => printing.previewing = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    let laid = match &printing.preview {
        Some((_, Some(Ok(laid)))) => Some(laid),
        _ => None,
    };
    let count = laid.map_or(0, |laid| laid.pages);
    match dialog.take_preview_step() {
        Some(PagerStep::Back) => printing.page = printing.page.saturating_sub(1),
        Some(PagerStep::Next) => printing.page = (printing.page + 1).min(count.saturating_sub(1)),
        _ => {}
    }

    let (width, height) = choices.paper.size();
    let paper = vec2(width, height);
    let paper_name = match choices.paper {
        Paper::A4 => &words.print_a4,
        Paper::Letter => &words.print_letter,
    };
    let readout = |pages: usize| {
        let counted = words.print_pages.text(pages as u64, &pages.to_string());
        Label::from(words.print_readout.fill(&[("paper", paper_name.as_str()), ("pages", &counted)]))
    };
    let mut sheet = match &printing.preview {
        Some((_, Some(Ok(laid)))) => {
            let corners = [pos2(0.0, 0.0), pos2(width, 0.0), pos2(width, height), pos2(0.0, height)];
            PrintSheet::pages(paper, vec![SheetPage::new(corners, (printing.page + 1).to_string())], readout(laid.pages))
        }
        Some((_, Some(Err(failure)))) => PrintSheet::message(paper, Label::from(failure_text(failure, words)), paper_name.clone()),
        _ => PrintSheet::message(paper, words.print_laying_out.clone(), paper_name.clone()),
    };
    let mut notes = Vec::new();
    if let Some(laid) = laid.filter(|laid| !laid.left_out.is_empty()) {
        notes.push(Label::from(left_out_text(&laid.left_out, words)));
    }
    if none_found {
        notes.push(words.print_no_printers.clone());
    }
    if !notes.is_empty() {
        sheet = sheet.notes(notes);
    }
    dialog.set_sheet(sheet);
    dialog.set_preview_pager((count > 1).then(|| PanePager {
        shown: printing.page + 1,
        count,
        back: printing.page > 0,
        next: printing.page + 1 < count,
        ..PanePager::default()
    }));
    // A failed layout can't be printed. A comparison waits for its layout, which says who is left out.
    let failed = matches!(&printing.preview, Some((_, Some(Err(_)))));
    dialog.set_settings_valid(!failed && (request.kind != Kind::Comparison || laid.is_some()));
}

/// Where a job's pages go.
enum Target {
    Printer(String),
    File(PathBuf),
}

/// The print queue's settings of a job.
#[derive(Default)]
struct JobSettings {
    copies: u32,
    collate: bool,
    duplex: Option<craft::print::Duplex>,
    grayscale: bool,
}

/// Prints the dialog's sheet, or asks where to save it.
fn finish(library: &mut Library, host: &Host, words: &LibraryWords, answer: PrintAnswer) {
    let Some(request) = library.printing.open.take() else { return };
    if answer.finish != PrintFinish::Print {
        return;
    }
    let choices = choices_of(&answer.fields);
    library.settings.lock().update(|all| {
        all.print.paper = choices.paper.key().to_owned();
        if request.kind == Kind::Specimen && request.styles.len() > 1 {
            all.print.every_style = choices.every_style;
        }
    });
    let settings = answer.settings;
    match settings.destination {
        Destination::Printer(name) => {
            let duplex = settings.duplex.map(|duplex| match duplex {
                Duplex::LongEdge => craft::print::Duplex::LongEdge,
                Duplex::ShortEdge => craft::print::Duplex::ShortEdge,
                _ => craft::print::Duplex::Off,
            });
            let job = JobSettings { copies: settings.copies, collate: settings.collate, duplex, grayscale: settings.grayscale };
            start(library, host, words, request, choices, Target::Printer(name), job);
        }
        _ => {
            let left_out = match &library.printing.preview {
                Some((_, Some(Ok(laid)))) => laid.left_out.clone(),
                _ => Vec::new(),
            };
            ask_where(library, host, words, request, choices, &left_out);
        }
    }
}

/// `name` without the characters file systems refuse.
fn safe_name(name: &str) -> String {
    let safe: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    if safe.trim().is_empty() { crate::NAME.to_owned() } else { safe.trim().to_owned() }
}

/// Writes the sheet of `request` and sends it to `target` in the background.
fn start(library: &mut Library, host: &Host, words: &LibraryWords, request: Request, choices: Choices, target: Target, job: JobSettings) {
    if library.printing.running.is_some() {
        return;
    }
    let (tx, rx) = channel();
    let (labels, words, language, wake) = (label_faces(&library.repaint), words.clone(), host.language_code().to_owned(), library.repaint.clone());
    host.jobs().spawn(
        "print",
        Box::new(move || {
            let outcome = match make(&request, choices, &labels, words.clone(), &language) {
                Err(failure) => Outcome { pages: 0, left_out: Vec::new(), done: Err(Fail::Sheet(failure_text(&failure, &words))) },
                Ok(written) => {
                    let done = match target {
                        Target::File(into) => {
                            craft::atomic::atomic_write(&into, &written.pdf).map(|()| Done::Saved(into)).map_err(|e| Fail::Save(e.to_string()))
                        }
                        Target::Printer(name) => {
                            let queue = craft::print::Job {
                                printer: (!name.is_empty()).then(|| name.clone()),
                                copies: job.copies.max(1),
                                collate: job.collate,
                                duplex: job.duplex,
                                grayscale: job.grayscale,
                                title: request.name(&written.left_out, &words),
                                ..craft::print::Job::default()
                            };
                            craft::print::submit(&written.pdf, &queue).map(|_| Done::Printed(name)).map_err(|e| Fail::Print(e.to_string()))
                        }
                    };
                    Outcome { pages: written.pages, left_out: written.left_out, done }
                }
            };
            let _ = tx.send(outcome);
            wake.request_repaint();
        }),
    );
    library.printing.running = Some(rx);
    library.printing.outcome = None;
}

/// Says that a sheet leaves the families `left_out` out.
fn left_out_text(left_out: &[String], words: &LibraryWords) -> String {
    words.print_left_out.fill(&[("families", &left_out.join(", "))])
}

/// What `outcome` says, and its tone: a warning that names them where families were left out.
fn outcome_text(outcome: &Outcome, words: &LibraryWords) -> (String, Tone) {
    let pages = words.print_pages.text(outcome.pages as u64, &outcome.pages.to_string());
    let done = |text: String| {
        if outcome.left_out.is_empty() {
            return (text, Tone::Good);
        }
        (format!("{text} {}", left_out_text(&outcome.left_out, words)), Tone::Warn)
    };
    match &outcome.done {
        Ok(Done::Printed(printer)) => done(words.print_sent.fill(&[("pages", &pages), ("printer", printer)])),
        Ok(Done::Saved(file)) => done(words.print_saved.fill(&[("pages", &pages), ("file", &file.display().to_string())])),
        Err(Fail::Print(error)) => (words.print_failed.fill(&[("error", error)]), Tone::Bad),
        Err(Fail::Save(error)) => (words.print_save_failed.fill(&[("error", error)]), Tone::Bad),
        Err(Fail::Sheet(error)) => (error.clone(), Tone::Bad),
    }
}

/// The last print's or save's outcome as a notice over the families, until the user dismisses it.
pub(super) fn notices(ui: &mut craft::egui::Ui, library: &mut Library, words: &LibraryWords) {
    let Some(outcome) = &library.printing.outcome else { return };
    let (text, tone) = outcome_text(outcome, words);
    if Notice::new(tone, text).layout(NoticeLayout::Bar).dismiss().show(ui).dismissed {
        library.printing.outcome = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The comparison's request for `families`.
    fn comparison(families: &[&str]) -> Request {
        Request {
            kind: Kind::Comparison,
            family: String::new(),
            styles: Vec::new(),
            shown: 0,
            sample: String::new(),
            paragraph: String::new(),
            look: GlyphLook::default(),
            page: Box::default(),
            compared: families.iter().map(|family| ((*family).to_owned(), "Text".to_owned())).collect(),
        }
    }

    /// The name goes to the file system and the print queue, which take 255 bytes.
    #[test]
    fn a_sheet_of_many_long_names_has_a_name_short_enough_for_a_file() {
        let words = LibraryWords::default();
        let long = "\u{6e90}\u{30ce}\u{89d2}\u{30b4}\u{30b7}\u{30c3}\u{30af} Sans Display Extended";
        let whole = format!("Comparison of {}", [long; 6].join(", "));
        let name = comparison(&[long; 6]).name(&[], &words);
        assert!(name.len() < 250 && whole.starts_with(&name) && name.len() > 150, "{name}");
    }

    /// The file and the job in the print queue name the families the sheet shows.
    #[test]
    fn a_comparison_is_named_by_the_families_it_shows() {
        let words = LibraryWords::default();
        let named = |left_out: &[&str]| {
            let left_out: Vec<String> = left_out.iter().map(|family| (*family).to_owned()).collect();
            comparison(&["Broken", "Hack", "Twin", "Twin"]).name(&left_out, &words)
        };
        assert_eq!(named(&[]), "Comparison of Broken, Hack, Twin, Twin");
        assert_eq!(named(&["Broken"]), "Comparison of Hack, Twin, Twin");
        assert_eq!(named(&["Twin", "Broken"]), "Comparison of Hack, Twin", "one of two of a name is left out");
    }

    /// The PDF writer's own message stays in the log.
    #[test]
    fn a_failure_is_said_in_words() {
        let words = LibraryWords::default();
        let said = failure_text(&Failure::Pdf("Font(Font {..}, \"subset\")".to_owned()), &words);
        assert!(!said.contains("subset") && !said.is_empty(), "{said}");
        assert!(failure_text(&Failure::Font("Bold".to_owned()), &words).contains("Bold"), "a font that failed is named");
    }
}
