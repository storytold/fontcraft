//! Activation in the window: the decision dialog and the notices.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::egui::{Context, Ui};
use craft::i18n::Format;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Gap, Politeness, Show as _, ShowContainer as _, announce};
use craft::ui::dialog::{
    Dialog, DialogHost, DialogId, DialogResult, DialogStack, PromptAnswer, PromptChoice, StackDialog, StandardPrompt, dialog_id,
};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::words::CommonWords;
use craft::ui::sections::{DialogRole, FooterButton};
use craft_font_activation::conflicts::{Answer, Clash, Conflict, InstalledFace, Origin};
use craft_font_activation::{ActivationState, Answers, Blocked, DamagedFile, Decision, FaceState, OsError, Refused, Resolution, Waiting};
use craft_font_library::{FaceId, FamilyKey, Snapshot};

use super::commands::{LibraryCommand, Reach};
use super::duplicates::face_name;
use super::sources::Sources;
use super::{Library, Place};
use crate::scrolls;
use crate::words::LibraryWords;

/// The key of the decision dialog in the window's dialog stack.
const DIALOG_KEY: &str = "activation-decision";

/// The most blocked fonts the notice names; the Needs Attention view lists them all.
const BLOCKED_NAMED: usize = 3;

/// What the activation dialogs, notices and settings keep between frames.
#[derive(Default)]
pub struct State {
    /// The decision the user last answered or cancelled, so its dialog doesn't open again while
    /// the worker still shows it.
    answered: Option<u64>,
    /// The decision announced to the live region.
    announced: Option<u64>,
    /// The error the user dismissed, with its [`ActivationState::failures`]: the next failure shows
    /// also when it says the same.
    dismissed: Option<(u64, String)>,
    summary: Summary,
    /// Why an activation command had nothing to act on, until it is said.
    pub(super) unmet: Option<Unmet>,
    /// What the notice says of it.
    pub(super) said: Option<Said>,
    /// The settings window, which the Settings command opens.
    pub settings: crate::settings::SettingsWindow,
}

impl State {
    /// Whether `state` holds a decision the user hasn't answered.
    pub(super) fn asks(&self, state: &ActivationState) -> bool {
        state.decision.as_ref().is_some_and(|decision| self.answered != Some(decision.id))
    }

    /// Whether active fonts are missing from the library, as the notices last read it.
    pub(super) fn has_missing(&self) -> bool {
        self.summary.missing > 0
    }

    /// Whether the system refused active fonts, as the notices last read it.
    pub(super) fn has_failed(&self) -> bool {
        self.summary.failed > 0
    }
}

#[cfg(test)]
impl State {
    /// The [`Decision::id`] that the dialog open in `dialogs` asks about.
    pub(crate) fn asked_in(&self, dialogs: &DialogHost) -> Option<u64> {
        dialogs.get::<DecisionDialog>().map(|dialog| dialog.decision.id)
    }
}

/// Why an activation command had nothing to act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unmet {
    /// No family is selected.
    NoSelection,
    /// The place shown, or the sidebar's row, has no font activation can change.
    Nothing,
    /// The fonts are all installed on the system.
    Installed,
}

impl Unmet {
    /// The reason in the user's words.
    pub(super) fn text(self, words: &LibraryWords) -> &Label {
        match self {
            Unmet::NoSelection => &words.activation_select_first,
            Unmet::Nothing => &words.activation_nothing_here,
            Unmet::Installed => &words.installed_always,
        }
    }
}

/// Why the last activation command had nothing to act on, and what the window showed then.
pub(super) struct Said {
    why: Unmet,
    place: Place,
    selected: Vec<FamilyKey>,
}

impl Said {
    /// Whether it still answers what the user sees: the same place and selection, and no font that
    /// activation can change came to a place that had none.
    fn holds(&self, library: &Library) -> bool {
        let filled = matches!(&self.place, Place::Library(view) if library.sidebar.reach(view) == Reach::Changeable);
        self.place == library.place && self.selected == library.selection.items && !(self.why == Unmet::Nothing && filled)
    }
}

/// What the notices say, read from the activation state when it changes.
#[derive(Default)]
struct Summary {
    /// The state's and the library's generation and the unavailable folders it was read for.
    key: Option<(u64, u64, Vec<PathBuf>)>,
    /// Each unavailable folder with the active fonts waiting for it.
    waiting: Vec<(PathBuf, usize)>,
    /// Active fonts whose file is gone from the library.
    missing: usize,
    /// Fonts a check refused.
    blocked: usize,
    /// The first of them by name, up to [`BLOCKED_NAMED`].
    blocked_fonts: Vec<BlockedFont>,
    /// Fonts the system refused, and the reasons it gave.
    failed: usize,
    reasons: Vec<OsError>,
}

/// A font a check refused.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BlockedFont {
    name: String,
    file: PathBuf,
    /// The system's font it would replace; `None` when its file is damaged.
    system: Option<PathBuf>,
}

impl BlockedFont {
    /// `face`, refused by `why`; `None` when the library no longer has it.
    fn of(state: &ActivationState, snapshot: &Snapshot, face: FaceId, why: &Blocked) -> Option<BlockedFont> {
        let record = snapshot.face(face)?;
        let file = state.file(face).or_else(|| snapshot.preferred(record).map(|(file, _)| file.key.path.as_path()))?.to_path_buf();
        let system = match why {
            Blocked::Conflict(system) => Some(system.clone()),
            Blocked::Damaged(_) => None,
        };
        Some(BlockedFont { name: face_name(snapshot, record), file, system })
    }

    /// Which font it is, why it is blocked and where its file is.
    fn line(&self, words: &LibraryWords) -> String {
        let file = self.file.display().to_string();
        match &self.system {
            Some(system) => {
                words.act_blocked_system.fill(&[("font", &self.name), ("system", &system.display().to_string()), ("file", &file)]).to_string()
            }
            None => words.act_blocked_damaged.fill(&[("font", &self.name), ("file", &file)]).to_string(),
        }
    }
}

/// The lines under the notice of `blocked` fonts: one for each of the `named`, then how many more
/// there are.
fn blocked_lines(blocked: usize, named: &[BlockedFont], words: &LibraryWords, format: &Format) -> Vec<String> {
    let mut lines: Vec<String> = named.iter().map(|font| font.line(words)).collect();
    let more = blocked.saturating_sub(named.len()) as u64;
    if more > 0 && !named.is_empty() {
        lines.push(words.act_blocked_more.text(more, &format.integer(more)).to_string());
    }
    lines
}

impl Summary {
    fn read(state: &ActivationState, snapshot: &Snapshot, unavailable: &[PathBuf]) -> Summary {
        let mut summary = Summary { key: Some((state.generation, snapshot.generation, unavailable.to_vec())), ..Summary::default() };
        for folder in unavailable {
            let waiting =
                state.wanted_in(folder).into_iter().filter(|&face| matches!(state.face(face), FaceState::Waiting(Waiting::Offline))).count();
            if waiting > 0 {
                summary.waiting.push((folder.clone(), waiting));
            }
        }
        for (id, face) in state.faces() {
            match face {
                FaceState::Waiting(Waiting::Missing) => summary.missing += 1,
                FaceState::Blocked(why) => {
                    summary.blocked += 1;
                    summary.blocked_fonts.extend(BlockedFont::of(state, snapshot, id, why));
                }
                FaceState::Failed(why) => {
                    summary.failed += 1;
                    if !summary.reasons.contains(why) {
                        summary.reasons.push(why.clone());
                    }
                }
                _ => {}
            }
        }
        summary.blocked_fonts.sort();
        summary.blocked_fonts.truncate(BLOCKED_NAMED);
        summary
    }
}

/// Once a pass: sends the user's answer, then opens, refreshes and closes the decision dialog to
/// match the worker's state.
///
/// The worker's decision can go, or give way to another, under the open dialog: the icon's menu
/// turns its fonts off, or the library changes. An answer is only to the decision the dialog showed,
/// which its [`Answers::decision`] names; one to a decision that is gone, with none after it, is
/// dropped. A dialog without a decision closes, and that is no answer.
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords) {
    let answers = dialogs.take::<DecisionDialog>();
    if let Some(DialogResult::Ok(answers)) = answers
        && library.activation.state().decision.is_some()
    {
        library.activation_ui.answered = Some(answers.decision);
        library.activation.request(craft_font_activation::Request::Resolve(answers));
    }
    let Some(decision) = library.activation.state().decision.clone() else {
        library.activation_ui.answered = None;
        if dialogs.cancel::<DecisionDialog>(&library.repaint) {
            // Its result, so it doesn't wait for the next decision.
            let _ = dialogs.take::<DecisionDialog>();
        }
        return;
    };
    if let Some(dialog) = dialogs.get_mut::<DecisionDialog>() {
        dialog.refresh(&decision, words, &library.sources);
    } else if library.activation_ui.answered != Some(decision.id) {
        dialogs.open(DecisionDialog::new(&decision, words, &library.sources));
    }
}

/// The tag of the prompt that asks before many fonts are activated at once: the faces to activate,
/// and the folder they are turned on from.
struct ActivateMany(Vec<FaceId>, Option<PathBuf>);

/// Asks whether to activate `faces`, more than [`super::activation::ASK_ABOVE`] of them at once.
/// The count is the fonts that would be turned on; Cancel is the default, so Return doesn't
/// activate them.
pub(super) fn ask_many(
    library: &Library,
    dialogs: &mut DialogHost,
    words: &LibraryWords,
    cancel: &Label,
    format: &Format,
    faces: Vec<FaceId>,
    folder: Option<PathBuf>,
) {
    let state = library.activation.state();
    let n = faces.iter().filter(|&&face| !super::activation::wanted(state.face(face))).count() as u64;
    let shown = format.integer(n);
    dialogs.open(
        StandardPrompt::custom(words.activate_many_question.text(n, &shown))
            .title(words.activate_many_title.clone())
            .paragraph(words.activate_many_note.clone())
            .button(PromptChoice::Proceed, words.activate_many_yes.text(n, &shown))
            .button(PromptChoice::Cancel, cancel.clone())
            .default_choice(PromptChoice::Cancel)
            .tag(ActivateMany(faces, folder)),
    );
}

/// Activates the fonts the Activate Many Fonts prompt asked about, once the user confirmed it.
pub(super) fn take_many_answer(library: &mut Library, answer: &mut PromptAnswer) {
    if answer.choice == PromptChoice::Proceed
        && let Some(ActivateMany(faces, folder)) = answer.take_tag::<ActivateMany>()
    {
        library.activate_confirmed(faces, folder.as_deref());
    }
}

/// The answers of a cancelled decision: skip every question, and activate no face of a clash.
pub(super) fn skip_all(decision: &Decision) -> Answers {
    let findings = decision.conflicts.faces.iter().filter(|finding| finding.conflict.question().is_some()).map(|finding| Resolution::Finding {
        path: finding.path.clone(),
        face: finding.face,
        answer: Answer::Skip,
    });
    let clashes = decision.conflicts.clashes.iter().map(|clash| Resolution::Clash { postscript: clash.postscript.clone(), pick: None });
    Answers { decision: decision.id, answers: findings.chain(clashes).collect() }
}

/// Once a frame: reads the state for the notices and tells the live region about a decision that
/// opened, a folder that came back and an activation command that had nothing to act on, which a
/// notice says too.
pub(super) fn announce_changes(library: &mut Library, ctx: &Context, words: &LibraryWords, format: &Format) {
    if let Some(unmet) = library.activation_ui.unmet.take() {
        let refused = library.activation.refused(words);
        announce(ctx, refused.as_ref().unwrap_or_else(|| unmet.text(words)).as_str().to_owned(), Politeness::Polite);
        // While activation is refused, a notice says so all the time.
        library.activation_ui.said =
            refused.is_none().then(|| Said { why: unmet, place: library.place.clone(), selected: library.selection.items.clone() });
        ctx.request_repaint();
    }
    let state = library.activation.state_arc();
    let key = (state.generation, library.snapshot.generation, library.status().unavailable.clone());
    if library.activation_ui.summary.key.as_ref() != Some(&key) {
        let summary = Summary::read(&state, &library.snapshot, &key.2);
        let before = std::mem::replace(&mut library.activation_ui.summary, summary);
        for (folder, _) in &before.waiting {
            if !library.activation_ui.summary.waiting.iter().any(|(now, _)| now == folder) {
                announce(ctx, words.act_back.fill(&[("folder", &folder.display().to_string())]).to_string(), Politeness::Polite);
            }
        }
    }
    let Some(decision) = &state.decision else { return };
    if library.activation_ui.announced != Some(decision.id) {
        library.activation_ui.announced = Some(decision.id);
        let n = (asked(decision) + decision.conflicts.clashes.len()) as u64;
        announce(ctx, words.act_decision_needed.text(n, &format.integer(n)).to_string(), Politeness::Assertive);
    }
}

/// How many findings of `decision` ask the user.
fn asked(decision: &Decision) -> usize {
    decision.conflicts.faces.iter().filter(|finding| finding.conflict.question().is_some()).count()
}

/// The activation notices over the view.
pub(super) fn notices(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let env = Env::of(ui);
    let state = library.activation.state_arc();
    let ledger_unusable = match &state.refused {
        Some(Refused::ReadOnly(craft_font_activation::ReadOnly::Ledger(why))) => Some(why),
        _ => None,
    };
    if let Some(why) = ledger_unusable {
        let reason = craft_font_activation::ReadOnly::Ledger(why.clone()).to_string();
        Notice::new(Tone::Warn, words.act_ledger_text.fill(&[("reason", &reason)]))
            .layout(NoticeLayout::Bar)
            .title(words.act_ledger_title.clone())
            .action(NoticeAction::command(LibraryCommand::RestoreActivationBackup))
            .show(ui);
    } else if let Some(why) = library.activation.refused(words) {
        Notice::new(Tone::Warn, why).layout(NoticeLayout::Bar).show(ui);
    } else if !library.activation.is_running() {
        Notice::new(Tone::Bad, words.trash_no_worker.clone()).layout(NoticeLayout::Bar).show(ui);
    }
    if let Some(folder) = library.activation.elsewhere() {
        Notice::new(Tone::Warn, words.act_old_record.fill(&[("folder", &folder.display().to_string())])).layout(NoticeLayout::Bar).show(ui);
    }
    let error = state.error.clone().map(|error| (state.failures, error));
    if error.is_none() {
        library.activation_ui.dismissed = None;
    } else if let Some((_, why)) = &error
        && library.activation_ui.dismissed != error
        && Notice::new(Tone::Bad, words.act_error.fill(&[("error", why)])).layout(NoticeLayout::Bar).dismiss().show(ui).dismissed
    {
        library.activation_ui.dismissed = error;
    }
    let summary = &library.activation_ui.summary;
    for (folder, count) in &summary.waiting {
        let n = *count as u64;
        Notice::new(Tone::Warn, words.act_waiting.text(n, &env.format().integer(n)))
            .layout(NoticeLayout::Bar)
            .lines([folder.display().to_string()])
            .show(ui);
    }
    if summary.missing > 0 {
        let n = summary.missing as u64;
        Notice::new(Tone::Warn, words.act_missing.text(n, &env.format().integer(n)))
            .layout(NoticeLayout::Bar)
            .action(NoticeAction::command(LibraryCommand::ForgetMissing))
            .show(ui);
    }
    if summary.blocked > 0 {
        let n = summary.blocked as u64;
        Notice::new(Tone::Warn, words.act_blocked.text(n, &env.format().integer(n)))
            .layout(NoticeLayout::Bar)
            .lines(blocked_lines(summary.blocked, &summary.blocked_fonts, words, env.format()))
            .show(ui);
    }
    if !state.not_found.is_empty() {
        let n = state.not_found.len() as u64;
        Notice::new(Tone::Warn, words.act_not_found.text(n, &env.format().integer(n))).layout(NoticeLayout::Bar).show(ui);
    }
    if summary.failed > 0 {
        let n = summary.failed as u64;
        // One sentence for each reason, however many fonts it refused.
        let reasons: BTreeSet<String> = summary.reasons.iter().map(|why| refusal_text(why, words)).collect();
        Notice::new(Tone::Bad, words.act_failed.text(n, &env.format().integer(n)))
            .layout(NoticeLayout::Bar)
            .lines(reasons.into_iter().collect::<Vec<_>>())
            .action(NoticeAction::command(LibraryCommand::RetryActivation))
            .show(ui);
    }
    if library.activation_ui.said.as_ref().is_some_and(|said| !said.holds(library)) {
        library.activation_ui.said = None;
    }
    if let Some(said) = &library.activation_ui.said
        && Notice::new(Tone::Info, said.why.text(words).clone()).layout(NoticeLayout::Bar).dismiss().show(ui).dismissed
    {
        library.activation_ui.said = None;
    }
}

/// Why the system refused a font, as one plain sentence; the system's own words only where it
/// gave nothing more specific.
pub(super) fn refusal_text(why: &OsError, words: &LibraryWords) -> String {
    match why {
        OsError::Conflict(_) => words.refusal_conflict.as_str().to_owned(),
        OsError::Damaged(_) => words.refusal_damaged.as_str().to_owned(),
        OsError::Unsupported(reason) | OsError::Failed(reason) => words.refusal_other.fill(&[("reason", reason.trim())]).to_string(),
    }
}

/// One question about a face whose name another font has.
struct FindingRow {
    path: PathBuf,
    face: FaceId,
    title: String,
    lines: Vec<String>,
    options: [Answer; 2],
    answer: Answer,
}

/// A clash within the request: one of several files.
struct ClashRow {
    clash: Clash,
    title: String,
    /// The file of each face, with its version, for the choice.
    labels: Vec<(FaceId, String)>,
    pick: FaceId,
}

/// A face that can't be activated and has no choice.
struct BlockedRow {
    title: String,
    lines: Vec<String>,
}

/// The decision dialog: one row per question, and the damaged files below them.
pub struct DecisionDialog {
    decision: Arc<Decision>,
    findings: Vec<FindingRow>,
    clashes: Vec<ClashRow>,
    blocked: Vec<BlockedRow>,
    damaged: Vec<(String, Vec<String>)>,
    open: bool,
}

impl DecisionDialog {
    fn new(decision: &Arc<Decision>, words: &LibraryWords, sources: &Sources) -> DecisionDialog {
        let mut dialog = DecisionDialog {
            decision: Arc::clone(decision),
            findings: Vec::new(),
            clashes: Vec::new(),
            blocked: Vec::new(),
            damaged: Vec::new(),
            open: true,
        };
        dialog.fill(words, sources);
        dialog
    }

    /// Takes the rows of `decision` when it changed, keeping the answers already given to
    /// questions that remain.
    fn refresh(&mut self, decision: &Arc<Decision>, words: &LibraryWords, sources: &Sources) {
        if decision.id == self.decision.id {
            return;
        }
        let findings = std::mem::take(&mut self.findings);
        let clashes = std::mem::take(&mut self.clashes);
        self.decision = Arc::clone(decision);
        self.fill(words, sources);
        for row in &mut self.findings {
            if let Some(old) = findings.iter().find(|old| old.path == row.path && old.face == row.face && row.options.contains(&old.answer)) {
                row.answer = old.answer.clone();
            }
        }
        for row in &mut self.clashes {
            if let Some(old) = clashes.iter().find(|old| old.clash.postscript == row.clash.postscript)
                && row.labels.iter().any(|(face, _)| *face == old.pick)
            {
                row.pick = old.pick;
            }
        }
    }

    /// The rows of the decision; `sources` names the collection of an installed web download.
    fn fill(&mut self, words: &LibraryWords, sources: &Sources) {
        let decision = Arc::clone(&self.decision);
        self.findings.clear();
        self.clashes.clear();
        self.blocked.clear();
        for finding in &decision.conflicts.faces {
            let title = finding.name.clone();
            let mine = detail(words, &finding.path, decision.version(&finding.path, finding.face), None);
            let mut lines = vec![words.act_in_library.fill(&[("detail", &mine)]).to_string()];
            let (options, answer) = match &finding.conflict {
                Conflict::WithInstalled { others, generic, remembered: false } => {
                    for other in others {
                        lines.push(words.act_on_system.fill(&[("detail", &installed_detail(words, &decision, other, sources))]).to_string());
                    }
                    lines.extend(generic.as_ref().map(|name| words.act_generic_name.fill(&[("name", name)]).to_string()));
                    ([Answer::Skip, Answer::ActivateAnyway], Answer::Skip)
                }
                Conflict::WithActive(active) => {
                    for ours in active {
                        let version = ours.face.and_then(|face| decision.version(&ours.path, face));
                        lines.push(words.act_active_ours.fill(&[("detail", &detail(words, &ours.path, version, None))]).to_string());
                    }
                    ([Answer::KeepActive, Answer::UseThis], Answer::KeepActive)
                }
                Conflict::OsShipped(other) => {
                    lines.push(words.act_on_system.fill(&[("detail", &installed_detail(words, &decision, other, sources))]).to_string());
                    lines.push(words.act_blocked_line.as_str().to_owned());
                    self.blocked.push(BlockedRow { title, lines });
                    continue;
                }
                Conflict::Installed(_) | Conflict::WithInstalled { remembered: true, .. } => continue,
            };
            self.findings.push(FindingRow { path: finding.path.clone(), face: finding.face, title, lines, options, answer });
        }
        for clash in &decision.conflicts.clashes {
            let labels: Vec<(FaceId, String)> =
                clash.faces.iter().map(|f| (f.face, detail(words, &f.path, decision.version(&f.path, f.face), None))).collect();
            let Some(pick) = clash.faces.first().map(|f| f.face) else { continue };
            self.clashes.push(ClashRow { clash: clash.clone(), title: clash.postscript.clone(), labels, pick });
        }
        self.damaged = decision.damaged.iter().map(|file| (file.path.display().to_string(), issue_lines(file, words))).collect();
    }

    /// The answers the rows hold.
    fn answers(&self) -> Answers {
        let findings = self.findings.iter().map(|row| Resolution::Finding { path: row.path.clone(), face: row.face, answer: row.answer.clone() });
        let clashes = self.clashes.iter().map(|row| Resolution::Clash { postscript: row.clash.postscript.clone(), pick: Some(row.pick) });
        Answers { decision: self.decision.id, answers: findings.chain(clashes).collect() }
    }

    fn body(&mut self, ui: &mut Ui, words: &LibraryWords) {
        scrolls::nested(ui, Stack::new().fill(), Gap::Row, |ui| {
            Text::new(words.act_decision_note.clone()).show(ui);
            let mut apply: Option<(usize, Answer)> = None;
            let rows = self.findings.len();
            for at in 0..rows {
                ui.push_id(at, |ui| {
                    let like = self.findings.iter().filter(|other| other.options == self.findings[at].options).count();
                    let row = &mut self.findings[at];
                    Stack::new().show(ui, |ui, _| {
                        Text::new(row.title.clone()).show(ui);
                        for line in &row.lines {
                            Text::new(line.clone()).show(ui);
                        }
                        Row::new().show(ui, |ui, _| {
                            let entries: Vec<Entry<Answer>> = row.options.iter().map(|a| Entry::new(a.clone(), answer_word(a, words))).collect();
                            let label = words.act_answer_for.fill(&[("font", &row.title)]);
                            Segmented::new(Label::from(label.to_string()), Bind::bound(&mut row.answer), &entries).show(ui);
                            if like > 1 && Button::new(words.act_apply_all.clone()).show(ui).clicked() {
                                apply = Some((at, row.answer.clone()));
                            }
                        });
                    });
                });
            }
            if let Some((from, answer)) = apply {
                let options = self.findings[from].options.clone();
                for row in self.findings.iter_mut().filter(|row| row.options == options) {
                    row.answer = answer.clone();
                }
            }
            for (at, row) in self.clashes.iter_mut().enumerate() {
                ui.push_id(("clash", at), |ui| {
                    Stack::new().show(ui, |ui, _| {
                        Text::new(words.act_clash.fill(&[("font", &row.title)]).to_string()).show(ui);
                        let entries: Vec<Entry<FaceId>> = row.labels.iter().map(|(face, label)| Entry::new(*face, label.clone())).collect();
                        let label = words.act_clash_pick.fill(&[("font", &row.title)]);
                        Select::new(Label::from(label.to_string()), Bind::bound(&mut row.pick), &entries).show(ui);
                    });
                });
            }
            for row in &self.blocked {
                Notice::new(Tone::Warn, row.title.clone()).layout(NoticeLayout::Inline).lines(row.lines.clone()).show(ui);
            }
            if !self.damaged.is_empty() {
                Text::new(words.act_damaged_title.clone()).show(ui);
                Text::new(words.act_damaged_note.clone()).show(ui);
                for (path, reasons) in &self.damaged {
                    Notice::new(Tone::Bad, path.clone()).layout(NoticeLayout::Inline).lines(reasons.clone()).show(ui);
                }
            }
        });
    }
}

impl StackDialog for DecisionDialog {
    type Result = Answers;

    fn id(&self) -> DialogId {
        dialog_id(DIALOG_KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(DIALOG_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<Answers>> {
        let env = Env::of(ui);
        let words = env.words::<LibraryWords>().clone();
        let cancel = env.words::<CommonWords>().cancel.clone();
        let mut open = self.open;
        let shown = Dialog::new(words.act_decision_title.clone())
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([FooterButton::new(words.act_activate.clone(), DialogRole::Accept), FooterButton::new(cancel, DialogRole::Cancel)])
            .show(ui, |ui, _| self.body(ui, &words));
        self.open = open;
        shown.output.closed.map(|_| match shown.output.picked {
            Some(0) => DialogResult::Ok(self.answers()),
            // An answer too, which names the decision it is to.
            _ => DialogResult::Ok(skip_all(&self.decision)),
        })
    }

    fn confirm(&mut self, _: &Context) -> Option<Answers> {
        Some(self.answers())
    }
}

fn answer_word(answer: &Answer, words: &LibraryWords) -> Label {
    match answer {
        Answer::Skip => words.act_answer_skip.clone(),
        Answer::ActivateAnyway => words.act_answer_anyway.clone(),
        Answer::KeepActive => words.act_answer_keep.clone(),
        Answer::UseThis => words.act_answer_use.clone(),
        Answer::Pick(_) => words.act_answer_use.clone(),
    }
}

/// "version · path · origin", with what is known.
fn detail(words: &LibraryWords, path: &Path, version: Option<&str>, origin: Option<String>) -> String {
    let join = words.detail_join.as_str();
    let parts: Vec<String> = version.map(str::to_owned).into_iter().chain([path.display().to_string()]).chain(origin).collect();
    parts.join(join)
}

/// The detail of an installed face, whose origin names the collection a web download came from.
fn installed_detail(words: &LibraryWords, decision: &Decision, other: &InstalledFace, sources: &Sources) -> String {
    let version = other.face.and_then(|face| decision.version(&other.path, face));
    let origin = match other.origin {
        Origin::OsShipped => words.act_origin_os.as_str().to_owned(),
        Origin::FontStore => match sources.download(&other.path) {
            Some(source) => words.act_origin_download.fill(&[("source", source)]).to_string(),
            None => words.act_origin_store.as_str().to_owned(),
        },
        Origin::User => words.act_origin_user.as_str().to_owned(),
    };
    detail(words, &other.path, version, Some(origin))
}

/// The reasons a damaged file can't be activated, in words.
fn issue_lines(file: &DamagedFile, words: &LibraryWords) -> Vec<String> {
    file.issues.iter().map(|issue| super::styles::issue_text(issue, words)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(name: &str, conflict: Conflict) -> craft_font_activation::conflicts::Finding {
        craft_font_activation::conflicts::Finding {
            path: PathBuf::from(format!("/library/{name}.ttf")),
            face: FaceId(name.len() as u128),
            name: name.to_owned(),
            conflict,
        }
    }

    /// The notice names each blocked font with its file and the reason, and says how many it left out.
    #[test]
    fn the_blocked_notice_names_fonts_files_and_reasons_and_counts_the_rest() {
        let (words, format) = (LibraryWords::default(), Format::from_tag("en"));
        let damaged = BlockedFont { name: "Alpha Regular".to_owned(), file: PathBuf::from("/fonts/Alpha.ttf"), system: None };
        let conflict =
            BlockedFont { name: "Beta Bold".to_owned(), file: PathBuf::from("/fonts/Beta.ttf"), system: Some(PathBuf::from("/system/B.ttf")) };
        let named = [damaged, conflict];
        let lines = blocked_lines(named.len(), &named, &words, &format);
        assert_eq!(lines.len(), named.len(), "nothing is left out: {lines:?}");
        for (font, line) in named.iter().zip(&lines) {
            assert!(line.contains(&font.name) && line.contains(&font.file.display().to_string()), "{line}");
        }
        assert!(lines[1].contains("/system/B.ttf") && !lines[0].contains("/system/"), "only the second would replace a system font: {lines:?}");
        assert!(lines[0].contains("damaged") && !lines[1].contains("damaged"), "only the first is damaged: {lines:?}");
        let more = blocked_lines(named.len() + 4, &named, &words, &format);
        assert_eq!(more.len(), named.len() + 1);
        assert!(more.last().is_some_and(|line| line.contains('4') && line.contains(words.attention_view.as_str())), "{more:?}");
        assert!(blocked_lines(1, &[], &words, &format).is_empty(), "a font the library lost has no line");
    }

    /// Answers chosen in the rows go to the worker as written, and a cancelled decision skips
    /// every question and activates no face of a clash.
    #[test]
    fn chosen_answers_and_cancel_make_the_resolve_payload() {
        let installed = InstalledFace { path: PathBuf::from("/system/A.ttf"), index: 0, face: None, origin: Origin::User };
        let with_installed = Conflict::WithInstalled { others: vec![installed], generic: None, remembered: false };
        let with_active = Conflict::WithActive(Vec::new());
        let decision = Decision {
            id: 7,
            conflicts: craft_font_activation::conflicts::Conflicts {
                faces: vec![finding("A", with_installed.clone()), finding("BB", with_installed), finding("CCC", with_active)],
                clashes: vec![Clash {
                    postscript: "DDDD".into(),
                    faces: [1, 2]
                        .map(|n| craft_font_activation::conflicts::BatchFace {
                            path: PathBuf::from(format!("/library/D{n}.ttf")),
                            index: 0,
                            face: FaceId(10 + n),
                        })
                        .into(),
                }],
            },
            damaged: Vec::new(),
            versions: Default::default(),
        };
        let words = LibraryWords::default();
        let mut dialog = DecisionDialog::new(&Arc::new(decision.clone()), &words, &Sources::new(None));
        assert_eq!(dialog.findings.len(), 3);
        assert!(
            dialog
                .findings
                .iter()
                .all(|row| Some(row.answer.clone())
                    == decision.conflicts.faces.iter().find(|f| f.path == row.path).and_then(|f| f.conflict.question()))
        );

        dialog.findings[0].answer = Answer::ActivateAnyway;
        dialog.findings[2].answer = Answer::UseThis;
        let sent = dialog.answers();
        assert_eq!(sent.decision, 7);
        let answer_of = |name: &str| {
            sent.answers.iter().find_map(|r| match r {
                Resolution::Finding { path, answer, .. } if path.ends_with(format!("{name}.ttf")) => Some(answer.clone()),
                _ => None,
            })
        };
        assert_eq!(answer_of("A"), Some(Answer::ActivateAnyway));
        assert_eq!(answer_of("BB"), Some(Answer::Skip));
        assert_eq!(answer_of("CCC"), Some(Answer::UseThis));

        assert!(sent.answers.iter().any(|r| matches!(r, Resolution::Clash { pick: Some(_), .. })));

        let cancelled = skip_all(&decision);
        assert_eq!(cancelled.decision, 7);
        assert_eq!(cancelled.answers.len(), 4);
        assert!(
            cancelled.answers.iter().all(|r| matches!(r, Resolution::Finding { answer: Answer::Skip, .. } | Resolution::Clash { pick: None, .. }))
        );
    }
}
