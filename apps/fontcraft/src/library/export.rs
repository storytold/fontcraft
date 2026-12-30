//! Fonts for other uses: the CSS `@font-face` rules of a family or a collection, and a
//! collection's font files copied into a folder, as they are or as a web font kit (WOFF2 files,
//! their rules in `fonts.css`, and the licences).

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use craft::egui::Ui;
use craft::font_subset::{Quality, encode_woff2};
use craft::host::{Host, PickId, PickRequest, Picked};
use craft::i18n::Format;
use craft::theme::variant::Tone;
use craft::ui::contract::{Politeness, Show as _, announce};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::commands::{ClipItem, ClipboardHandle, FireSource};
use craft::ui::runtime::env::Env;
use craft_font_library::{FaceFlags, FaceId, FaceRecord, FileEntry, MarkId, ScannedFace, Snapshot, View};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider as _, Tag};

use super::activation::Target;
use super::copies::{fitting_file, shown_file};
use super::{Action, Library, Place};
use crate::words::LibraryWords;

/// The purpose the export folder picker remembers its last folder under.
const PICK_PURPOSE: &str = "export-folder";
/// The web font kit's style sheet.
const KIT_CSS: &str = "fonts.css";

/// What an export makes of a collection's fonts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The font files as they are, with the licence files beside them.
    Files,
    /// Each font as WOFF2, `fonts.css` with their rules, and the licences.
    WebKit,
}

/// An export the menus and buttons ask for, carried out by [`Library::act`].
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Put these `@font-face` rules on the clipboard and say so.
    CopyCss(String),
    /// Ask for the folder to export the collection into.
    Pick(Kind, MarkId),
    /// Export the collection into the folder `into`.
    Start { kind: Kind, collection: MarkId, into: PathBuf },
}

/// One face of a font file as a `@font-face` rule describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    /// Its index in a collection file; 0 in a single font.
    pub index: u32,
    pub family: String,
    pub weight: f32,
    /// Percent of normal.
    pub width: f32,
    pub italic: bool,
    pub variable: bool,
}

/// The faces `faces` as sources of rules, each font file face once: a variable font's named
/// instances stand for the font itself, whose axes its rule spans. `file_of` gives each face's
/// file.
pub fn sources<'a>(
    snapshot: &'a Snapshot,
    faces: impl IntoIterator<Item = &'a FaceRecord>,
    file_of: impl Fn(&'a FaceRecord) -> Option<(&'a FileEntry, &'a ScannedFace)>,
) -> Vec<Source> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for face in faces {
        let Some((file, scanned)) = file_of(face) else { continue };
        if !seen.insert((file.key.path.clone(), scanned.index)) {
            continue;
        }
        let own = file.faces.iter().find(|f| f.index == scanned.index && !f.flags.contains(FaceFlags::INSTANCE)).unwrap_or(scanned);
        let family = snapshot.family_of(face).map_or_else(|| own.family.clone(), |family| snapshot.name_in_font(family).into_owned());
        out.push(Source {
            path: file.key.path.clone(),
            index: own.index,
            family,
            weight: own.weight,
            width: own.width,
            italic: own.flags.contains(FaceFlags::ITALIC),
            variable: own.flags.contains(FaceFlags::VARIABLE),
        });
    }
    out
}

/// The slant a rule gives.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Slant {
    Normal,
    Italic,
    /// An oblique angle range in degrees, clockwise.
    Oblique(f32, f32),
}

/// One `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
struct Rule {
    family: String,
    url: String,
    format: &'static str,
    weight: (f32, f32),
    /// Percent of normal; `None` for a normal width.
    stretch: Option<(f32, f32)>,
    slant: Slant,
}

impl Rule {
    /// The rule of `source` with its file at `url` in `format`; `data`, the file's bytes, gives a
    /// variable font's axis ranges.
    fn of(source: &Source, url: String, format: &'static str, data: Option<&[u8]>) -> Rule {
        let mut rule = Rule {
            family: source.family.clone(),
            url,
            format,
            weight: (source.weight, source.weight),
            stretch: (source.width != 100.0).then_some((source.width, source.width)),
            slant: if source.italic { Slant::Italic } else { Slant::Normal },
        };
        let font = data.filter(|_| source.variable).and_then(|data| FontRef::from_index(data, source.index).ok());
        for axis in font.iter().flat_map(|font| font.axes().iter()) {
            let range = (axis.min_value(), axis.max_value());
            if range.0 >= range.1 {
                continue;
            }
            match axis.tag() {
                tag if tag == Tag::new(b"wght") => rule.weight = range,
                tag if tag == Tag::new(b"wdth") => rule.stretch = Some(range),
                // `slnt` leans counter-clockwise as it grows; CSS angles lean clockwise.
                tag if tag == Tag::new(b"slnt") && !source.italic => rule.slant = Slant::Oblique(-range.1, -range.0),
                _ => {}
            }
        }
        rule
    }

    fn write(&self, out: &mut String) {
        let range = |(low, high): (f32, f32), unit: &str| if low == high { format!("{low}{unit}") } else { format!("{low}{unit} {high}{unit}") };
        let _ = writeln!(out, "@font-face {{");
        let _ = writeln!(out, "  font-family: {};", quoted(&self.family));
        let _ = writeln!(out, "  src: url({}) format(\"{}\");", quoted(&self.url), self.format);
        let _ = writeln!(out, "  font-weight: {};", range(self.weight, ""));
        let style = match self.slant {
            Slant::Normal => "normal".to_owned(),
            Slant::Italic => "italic".to_owned(),
            Slant::Oblique(low, high) => format!("oblique {}", range((low, high), "deg")),
        };
        let _ = writeln!(out, "  font-style: {style};");
        if let Some(stretch) = self.stretch {
            let _ = writeln!(out, "  font-stretch: {};", range(stretch, "%"));
        }
        let _ = writeln!(out, "  font-display: swap;");
        let _ = writeln!(out, "}}");
    }
}

/// `text` as a CSS string.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' | '\r' => out.push(' '),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The rules as a style sheet, a blank line between them.
fn style_sheet(rules: &[Rule]) -> String {
    let mut out = String::new();
    for (at, rule) in rules.iter().enumerate() {
        if at > 0 {
            out.push('\n');
        }
        rule.write(&mut out);
    }
    out
}

/// The CSS format name of a font file, by its extension.
fn css_format(path: &Path) -> &'static str {
    match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("otf") => "opentype",
        Some("ttc" | "otc") => "collection",
        Some("woff2") => "woff2",
        Some("woff") => "woff",
        _ => "truetype",
    }
}

/// The `@font-face` rules of `sources`, each naming its font file by its file name, so the rules
/// work beside copies of the files. Variable fonts' files are read for their axes.
pub fn css(sources: &[Source]) -> String {
    let rules: Vec<Rule> = sources
        .iter()
        .map(|source| {
            let data = source.variable.then(|| craft_font_library::read_font_file(&source.path).ok()).flatten();
            Rule::of(source, file_name(&source.path), css_format(&source.path), data.as_deref())
        })
        .collect();
    style_sheet(&rules)
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What Copy CSS acts on: the context menu's target, else the selected families, else the
/// collection shown. With it, the folder whose files its rules name: the one shown, unless it acts
/// on a collection.
fn css_faces(library: &mut Library, source: FireSource) -> (Vec<FaceId>, Option<PathBuf>) {
    let menu = if source == FireSource::Menu { library.menu_target.take() } else { None };
    let target = match menu {
        Some(target) => target,
        None if !library.selection.items.is_empty() => Target::Families(library.selection.items.clone()),
        None => match &library.place {
            Place::Library(view @ View::Collection(_)) => Target::View(view.clone()),
            _ => return (Vec::new(), None),
        },
    };
    let folder = library.shown_folder().map(Path::to_path_buf);
    match target {
        Target::Families(keys) => (super::view::faces_of(&library.snapshot, &keys), folder),
        Target::Faces(faces) => (faces, folder),
        Target::View(View::Collection(id)) => (members(library, id), None),
        Target::View(_) => (Vec::new(), None),
    }
}

/// The faces of the collection `id`.
fn members(library: &Library, id: MarkId) -> Vec<FaceId> {
    library.marks.data().collections.iter().find(|c| c.id == id).map(|c| c.members.clone()).unwrap_or_default()
}

/// Copy CSS: puts the `@font-face` rules of the faces it acts on on the clipboard.
pub(super) fn copy_css(library: &mut Library, source: FireSource) {
    let (faces, folder) = css_faces(library, source);
    let (snapshot, state) = (&library.snapshot, library.activation.state());
    let records = faces.iter().filter_map(|&id| snapshot.face(id));
    let text = css(&sources(snapshot, records, |face| shown_file(snapshot, state, &[face], folder.as_deref())));
    if !text.is_empty() {
        library.ask(Action::Export(Ask::CopyCss(text)));
    }
}

/// The `@font-face` rule of the face `face`, for the Info tab's Copy CSS.
pub(super) fn copy_face_css(library: &mut Library, snapshot: &Snapshot, face: &FaceRecord) {
    let text = css(&sources(snapshot, [face], |face| library.file_shown(snapshot, face)));
    if !text.is_empty() {
        library.ask(Action::Export(Ask::CopyCss(text)));
    }
}

/// Export Collection or Export Web Font Kit: asks for a folder for the collection the context
/// menu was opened on, else the collection shown.
pub(super) fn ask_folder(library: &mut Library, source: FireSource, kind: Kind) {
    let menu = if source == FireSource::Menu { library.menu_target.take() } else { None };
    let collection = match (menu, &library.place) {
        (Some(Target::View(View::Collection(id))), _) => id,
        (_, Place::Library(View::Collection(id))) => *id,
        _ => return,
    };
    if !library.exports.busy() {
        library.ask(Action::Export(Ask::Pick(kind, collection)));
    }
}

/// The export running, its folder pick and its outcome.
#[derive(Default)]
pub(crate) struct Exports {
    pick: Option<(PickId, Kind, MarkId)>,
    running: Option<Arc<Running>>,
    /// The last export's outcome, shown until the user dismisses it.
    pub(crate) outcome: Option<Outcome>,
}

impl Exports {
    /// A folder is being picked or an export runs.
    pub(crate) fn busy(&self) -> bool {
        self.pick.is_some() || self.running.is_some()
    }
}

/// How far the running export is, and its outcome once it ends.
#[derive(Default)]
pub(crate) struct Running {
    done: AtomicUsize,
    total: AtomicUsize,
    outcome: Mutex<Option<Outcome>>,
}

/// Why a font was left out of a web font kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// A font collection file, which a WOFF2 file can't hold.
    Collection,
    /// A WOFF 1 file.
    Woff,
}

/// What an export did.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub kind: Kind,
    /// The collection's name.
    pub name: String,
    pub into: PathBuf,
    /// Font files written.
    pub fonts: usize,
    /// Licence files written.
    pub licences: usize,
    /// Fonts left out, by file name.
    pub skipped: Vec<(String, Skip)>,
    /// Files that could not be read or written, by file name, with the system's message.
    pub failed: Vec<(String, String)>,
    /// Faces of the collection the library no longer has.
    pub missing: usize,
}

/// One export: the collection's faces as sources, and the folder.
pub struct Job {
    pub kind: Kind,
    pub name: String,
    pub sources: Vec<Source>,
    pub missing: usize,
    pub into: PathBuf,
}

/// The file names an export has used in its folder, so a clash gets " 2", " 3"… added.
struct Names {
    into: PathBuf,
    used: HashSet<String>,
}

impl Names {
    /// `name`, or the first free numbered form of it.
    fn take(&mut self, name: &str) -> String {
        let (stem, ext) = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
            _ => (name, String::new()),
        };
        let mut candidate = name.to_owned();
        let mut n = 2;
        while self.used.contains(&candidate.to_lowercase()) || self.into.join(&candidate).exists() {
            candidate = format!("{stem} {n}{ext}");
            n += 1;
        }
        self.used.insert(candidate.to_lowercase());
        candidate
    }
}

/// Whether the file `name` is a licence: its name says licence, OFL, EULA or copying, and it is
/// text, Markdown, HTML or PDF.
fn is_licence(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.starts_with('.') {
        return false;
    }
    let (stem, ext) = lower.rsplit_once('.').unwrap_or((&lower, ""));
    matches!(ext, "" | "txt" | "md" | "html" | "htm" | "pdf") && ["licen", "ofl", "eula", "copying"].iter().any(|word| stem.contains(word))
}

/// The licence files in `folder`, by name.
fn licence_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| is_licence(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path())
        .collect();
    files.sort();
    files
}

/// The licence a font's `name` table gives: its copyright, licence description and licence URL;
/// `None` when it has no licence description or URL.
fn name_licence(data: &[u8], index: u32) -> Option<String> {
    let font = FontRef::from_index(data, index).ok()?;
    let text = |id: StringId| font.localized_strings(id).english_or_first().map(|s| s.to_string()).filter(|s| !s.trim().is_empty());
    let (description, url) = (text(StringId::LICENSE_DESCRIPTION), text(StringId::LICENSE_URL));
    if description.is_none() && url.is_none() {
        return None;
    }
    Some([text(StringId::COPYRIGHT_NOTICE), description, url].into_iter().flatten().collect::<Vec<_>>().join("\n\n"))
}

/// `name` with the characters file systems refuse replaced.
fn safe_name(name: &str) -> String {
    name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '-' } else { c }).collect()
}

/// Carries out `job`, counting each font in `progress` and calling `wake` after each.
pub fn run(job: &Job, progress: &Running, wake: &dyn Fn()) -> Outcome {
    let mut outcome = Outcome {
        kind: job.kind,
        name: job.name.clone(),
        into: job.into.clone(),
        fonts: 0,
        licences: 0,
        skipped: Vec::new(),
        failed: Vec::new(),
        missing: job.missing,
    };
    if let Err(e) = std::fs::create_dir_all(&job.into) {
        outcome.failed.push((job.into.display().to_string(), e.to_string()));
        return outcome;
    }
    let mut names = Names { into: job.into.clone(), used: HashSet::new() };
    let mut files: Vec<&Path> = Vec::new();
    for source in &job.sources {
        if !files.contains(&source.path.as_path()) {
            files.push(&source.path);
        }
    }
    progress.total.store(files.len(), Ordering::Relaxed);
    let mut rules = Vec::new();
    // The licence texts of the fonts in folders without a licence file, by family.
    let mut named: BTreeMap<String, String> = BTreeMap::new();
    for path in &files {
        let name = file_name(path);
        match job.kind {
            Kind::Files => match std::fs::copy(path, job.into.join(names.take(&name))) {
                Ok(_) => outcome.fonts += 1,
                Err(e) => outcome.failed.push((name, e.to_string())),
            },
            Kind::WebKit => match craft_font_library::read_font_file(path) {
                Ok(data) => {
                    let of_file: Vec<&Source> = job.sources.iter().filter(|source| source.path == *path).collect();
                    match kit_font(&data, &name, &mut names, &job.into) {
                        Ok(written) => {
                            outcome.fonts += 1;
                            rules.extend(of_file.iter().map(|source| Rule::of(source, written.clone(), "woff2", Some(&data))));
                            if path.parent().is_some_and(|folder| licence_files(folder).is_empty()) {
                                for source in &of_file {
                                    if let Some(text) = name_licence(&data, source.index) {
                                        named.entry(source.family.clone()).or_insert(text);
                                    }
                                }
                            }
                        }
                        Err(KitError::Skip(skip)) => outcome.skipped.push((name, skip)),
                        Err(KitError::Failed(e)) => outcome.failed.push((name, e)),
                    }
                }
                Err(e) => outcome.failed.push((name, e.to_string())),
            },
        }
        progress.done.fetch_add(1, Ordering::Relaxed);
        wake();
    }
    if job.kind == Kind::WebKit && !rules.is_empty() {
        let name = names.take(KIT_CSS);
        if let Err(e) = std::fs::write(job.into.join(&name), style_sheet(&rules)) {
            outcome.failed.push((name, e.to_string()));
        }
        for (family, text) in named {
            let name = names.take(&safe_name(&format!("{family} licence.txt")));
            match std::fs::write(job.into.join(&name), text) {
                Ok(()) => outcome.licences += 1,
                Err(e) => outcome.failed.push((name, e.to_string())),
            }
        }
    }
    let mut folders: Vec<&Path> = Vec::new();
    for folder in files.iter().filter_map(|path| path.parent()) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    for licence in folders.into_iter().flat_map(licence_files) {
        let name = file_name(&licence);
        match std::fs::copy(&licence, job.into.join(names.take(&name))) {
            Ok(_) => outcome.licences += 1,
            Err(e) => outcome.failed.push((name, e.to_string())),
        }
    }
    outcome
}

/// Why a web font kit can't hold a font file that starts with `data`; `None` when it can.
fn kit_skips(data: &[u8]) -> Option<Skip> {
    match data.get(..4) {
        Some(b"ttcf") => Some(Skip::Collection),
        Some(b"wOFF") => Some(Skip::Woff),
        _ => None,
    }
}

/// Whether the font file at `path` can be read and a web font kit can hold it.
fn kit_holds(path: &Path) -> bool {
    let mut head = [0; 4];
    std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut head)).is_ok() && kit_skips(&head).is_none()
}

enum KitError {
    Skip(Skip),
    Failed(String),
}

/// Writes the font file `data`, named `name`, into `into` as WOFF2; the written file's name.
fn kit_font(data: &[u8], name: &str, names: &mut Names, into: &Path) -> Result<String, KitError> {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if let Some(skip) = kit_skips(data) {
        return Err(KitError::Skip(skip));
    }
    let woff2 = match data.get(..4) {
        Some(b"wOF2") => data.to_vec(),
        _ => encode_woff2(data, Quality::Static).map_err(|e| KitError::Failed(e.to_string()))?,
    };
    let written = names.take(&format!("{stem}.woff2"));
    std::fs::write(into.join(&written), woff2).map_err(|e| KitError::Failed(e.to_string()))?;
    Ok(written)
}

/// Starts or follows exports for [`Library::act`]: `ask` asked this pass.
pub(super) fn carry_out(library: &mut Library, host: &Host, words: &LibraryWords, ask: Ask) {
    match ask {
        Ask::CopyCss(text) => {
            ClipboardHandle::of(&library.repaint).put(&[ClipItem::Text(text.into())]);
            announce(&library.repaint, words.export_css_copied.as_str().to_owned(), Politeness::Polite);
        }
        Ask::Pick(kind, collection) => {
            if !library.exports.busy() {
                let title = match kind {
                    Kind::Files => &words.export_pick_folder,
                    Kind::WebKit => &words.export_pick_kit,
                };
                let id = host.files().pick(PickRequest::folder(PICK_PURPOSE).title(title.as_str()));
                library.exports.pick = Some((id, kind, collection));
            }
        }
        Ask::Start { kind, collection, into } => start(library, host, kind, collection, into),
    }
}

fn start(library: &mut Library, host: &Host, kind: Kind, collection: MarkId, into: PathBuf) {
    if library.exports.running.is_some() {
        return;
    }
    let Some(name) = library.marks.data().collections.iter().find(|c| c.id == collection).map(|c| c.name.clone()) else { return };
    let faces = members(library, collection);
    let (snapshot, state) = (Arc::clone(&library.snapshot), library.activation.state_arc());
    let running = Arc::new(Running::default());
    library.exports.running = Some(Arc::clone(&running));
    library.exports.outcome = None;
    let wake = library.repaint.clone();
    host.jobs().spawn(
        "font-export",
        Box::new(move || {
            let records: Vec<&FaceRecord> = faces.iter().filter_map(|&id| snapshot.face(id)).collect();
            let missing = faces.len() - records.len();
            // The files Copy CSS names, but for the ones that can't be read or a kit can't hold.
            let sources = sources(&snapshot, records, |face| match kind {
                Kind::Files => fitting_file(&snapshot, &state, face, |file| std::fs::File::open(&file.key.path).is_ok()),
                Kind::WebKit => fitting_file(&snapshot, &state, face, |file| kit_holds(&file.key.path)),
            });
            let job = Job { kind, name, sources, missing, into };
            let outcome = run(&job, &running, &|| wake.request_repaint());
            *running.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
            wake.request_repaint();
        }),
    );
}

/// Reads the folder picker's answer and the running export's end; each frame, from
/// [`Library::act`].
pub(super) fn pump(library: &mut Library, host: &Host, words: &LibraryWords, format: &Format) {
    if let Some((id, kind, collection)) = library.exports.pick
        && let Some(picked) = host.files().take_answer(id)
    {
        library.exports.pick = None;
        match picked {
            Picked::Paths(mut paths) if !paths.is_empty() => library.ask(Action::Export(Ask::Start { kind, collection, into: paths.remove(0) })),
            Picked::Cancelled => {}
            other => log::warn!("export folder picker: {other:?}"),
        }
    }
    let ended = library.exports.running.as_ref().and_then(|running| running.outcome.lock().unwrap_or_else(PoisonError::into_inner).take());
    if let Some(outcome) = ended {
        library.exports.running = None;
        let (text, _) = outcome_text(&outcome, words, format);
        announce(&library.repaint, text, Politeness::Polite);
        library.exports.outcome = Some(outcome);
    }
}

/// The running export's progress for the status bar: its text and the share done.
pub(super) fn progress(library: &Library, words: &LibraryWords, format: &Format) -> Option<(String, Option<f32>)> {
    let running = library.exports.running.as_ref()?;
    let (done, total) = (running.done.load(Ordering::Relaxed), running.total.load(Ordering::Relaxed));
    let text = words.export_progress.fill(&[("done", &format.integer(done as u64)), ("total", &format.integer(total as u64))]);
    Some((text, (total > 0).then_some(done as f32 / total as f32)))
}

/// What `outcome` says, and its problems as lines.
fn outcome_text(outcome: &Outcome, words: &LibraryWords, format: &Format) -> (String, Vec<String>) {
    let count = |n: usize| format.integer(n as u64);
    let fonts = words.export_font_files.text(outcome.fonts as u64, &count(outcome.fonts));
    let licences = words.export_licence_files.text(outcome.licences as u64, &count(outcome.licences));
    let folder = outcome.into.display().to_string();
    let args = [("fonts", fonts.as_str()), ("licences", licences.as_str()), ("collection", outcome.name.as_str()), ("folder", folder.as_str())];
    let text = match outcome.kind {
        _ if outcome.fonts == 0 => words.export_nothing.fill(&args),
        Kind::Files if outcome.licences > 0 => words.export_copied_licences.fill(&args),
        Kind::Files => words.export_copied.fill(&args),
        Kind::WebKit => words.export_kit_made.fill(&args),
    };
    let mut lines = Vec::new();
    if outcome.missing > 0 {
        lines.push(words.export_missing.text(outcome.missing as u64, &count(outcome.missing)));
    }
    for (file, skip) in &outcome.skipped {
        let why = match skip {
            Skip::Collection => &words.export_skip_collection,
            Skip::Woff => &words.export_skip_woff,
        };
        lines.push(words.export_not_exported.fill(&[("file", file), ("why", why.as_str())]));
    }
    for (file, why) in &outcome.failed {
        lines.push(words.export_not_exported.fill(&[("file", file), ("why", why)]));
    }
    (text, lines)
}

/// The last export's outcome as a notice over the families, until the user dismisses it.
pub(super) fn notices(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let Some(outcome) = &library.exports.outcome else { return };
    let env = Env::of(ui);
    let (text, lines) = outcome_text(outcome, words, env.format());
    let tone = match (outcome.fonts, lines.is_empty()) {
        (0, _) => Tone::Bad,
        (_, true) => Tone::Good,
        (_, false) => Tone::Warn,
    };
    if Notice::new(tone, text).lines(lines).layout(NoticeLayout::Bar).dismiss().show(ui).dismissed {
        library.exports.outcome = None;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_font_library::{Installed, Snapshot, scan};
    use epaint_default_fonts::HACK_REGULAR;

    use super::*;
    use crate::library::flow_tests::temp_folder;

    /// The value of each `property:` line of `css`, in order.
    fn values<'a>(css: &'a str, property: &str) -> Vec<&'a str> {
        css.lines().filter_map(|line| line.trim().strip_prefix(property)?.strip_prefix(':')).map(|v| v.trim().trim_end_matches(';')).collect()
    }

    #[test]
    fn a_static_family_gets_a_rule_per_style_and_a_variable_font_one_rule_with_its_axis_ranges() {
        let fonts = temp_folder("export-css");
        std::fs::write(fonts.0.join("Hack-Regular.ttf"), HACK_REGULAR).expect("a font is written");
        std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
        let roots = [fonts.0.clone()];
        let snapshot = Snapshot::build(0, &roots, Arc::new(Installed::default()), scan(&roots).into_iter().map(Arc::new));
        let family = |name: &str| snapshot.families.iter().find(|f| &*f.name == name).expect("the family is listed");

        let hack = snapshot.faces_of(family("Hack"));
        let text = css(&sources(&snapshot, hack, |face| snapshot.preferred(face)));
        assert_eq!(text.matches("@font-face").count(), hack.len(), "one rule per style: {text}");
        let weights: Vec<String> = hack.iter().map(|face| face.weight.to_string()).collect();
        assert_eq!(values(&text, "font-weight"), weights, "each rule has its style's weight");
        assert!(values(&text, "src").iter().all(|src| src.contains("Hack-Regular.ttf")), "the rules name the file: {text}");

        let slider = snapshot.faces_of(family("Slider Test"));
        assert!(slider.len() > 1, "the variable font's named instances are faces of their own");
        let text = css(&sources(&snapshot, slider, |face| snapshot.preferred(face)));
        assert_eq!(text.matches("@font-face").count(), 1, "one rule for the one font file: {text}");
        for property in ["font-weight", "font-stretch"] {
            let value = values(&text, property);
            let range: Vec<f32> =
                value.first().expect("the rule has the property").split(' ').filter_map(|v| v.trim_end_matches('%').parse().ok()).collect();
            assert!(range.len() == 2 && range[0] < range[1], "{property} spans the axis: {text}");
        }
    }
}
