//! The question about the fonts of a document, and what is said of its reading.

use std::path::Path;
use std::sync::mpsc::{TryRecvError, channel};
use std::time::Duration;

use craft::egui::{Context, Ui};
use craft::host::Host;
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Gap, Politeness, Props as _, Scroll, Show as _, ShowContainer as _, announce};
use craft::ui::dialog::{Dialog, DialogHost, DialogId, DialogResult, DialogStack, StackDialog, StandardPrompt, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft_font_documents::{NeededFont, Unread};

use super::Library;
use super::documents::{Current, Downloads, Matched, Offer, Outcome, Reason, Step, Stuck, file_name};
use crate::words::LibraryWords;

const DIALOG_KEY: &str = "document-fonts";
/// How long a document is read before a notice says so.
pub(super) const QUIET: Duration = Duration::from_millis(400);

/// Once a pass: carries out the answer, reports the downloads that failed, and moves the documents
/// on. The next one is begun once the question about the last is answered, so it is matched with
/// what that changed.
pub(super) fn pump(library: &mut Library, host: &Host, dialogs: &mut DialogHost, words: &LibraryWords) {
    if let Some(result) = dialogs.take::<DocumentFontsDialog>() {
        if let Some((path, fonts)) = library.documents.asked.take() {
            library.documents.answered.entry(path).or_default().extend(fonts);
        }
        if let DialogResult::Ok(answer) = result {
            library.activate_confirmed(answer.offer.faces(), None);
            if answer.download {
                library.documents.downloads.extend(answer.offer.online.into_iter().map(|font| font.wanted));
            }
        }
        library.repaint.request_repaint();
    }
    if !library.documents.failed.is_empty() {
        let failed = std::mem::take(&mut library.documents.failed);
        let lines = failed.iter().map(|font| {
            let reason = match &font.reason {
                Reason::InTheWay => words.document_fonts_in_the_way.clone(),
                Reason::Off => words.document_fonts_turned_off.clone(),
                Reason::Unlisted => words.document_fonts_unlisted.clone(),
                Reason::Failed(error) => Label::from(error.clone()),
            };
            font_line(words, &font.family, &reason)
        });
        dialogs.open(StandardPrompt::custom(words.document_fonts_failed.clone()).lines(lines.map(Label::from).collect::<Vec<_>>()));
    }
    if library.documents.quitting || dialogs.is_open::<DocumentFontsDialog>() {
        return;
    }
    let Some(Current { path, step, since }) = library.documents.current.take() else {
        library.documents.begin_next(&library.repaint);
        return;
    };
    let step = match step {
        Step::Reading(reading) => match reading.poll() {
            Some(Ok(fonts)) => Step::Read(fonts),
            Some(Err(why)) => return tell(library, true, vec![unread_text(&file_name(&path), &why, words)]),
            None => Step::Reading(reading),
        },
        Step::Matching(matched) => match matched.try_recv() {
            Ok(matched) => return ask(library, dialogs, words, &path, matched),
            Err(TryRecvError::Empty) => Step::Matching(matched),
            // Its thread ended without an answer.
            Err(TryRecvError::Disconnected) => {
                return tell(library, true, vec![unread_text(&file_name(&path), &Unread::Stopped, words)]);
            }
        },
        read @ Step::Read(_) => read,
    };
    let step = match step {
        Step::Read(fonts) => {
            if let Some(why) = library.activation.refused(words) {
                return tell(library, true, vec![why.as_str().to_owned()]);
            }
            // What the library reads wakes the window when it is done.
            if library.knows_installed() && library.status.progress.is_none() { matching(library, host, &path, fonts) } else { Step::Read(fonts) }
        }
        step => step,
    };
    library.documents.current = Some(Current { path, step, since });
}

/// Matches `fonts` off the window's thread.
fn matching(library: &Library, host: &Host, path: &Path, fonts: Vec<NeededFont>) -> Step {
    let (send, receive) = channel();
    let matcher = library.matcher();
    let answered = library.documents.answered.get(path).cloned().unwrap_or_default();
    let wake = library.repaint.clone();
    host.jobs().spawn(
        "document-fonts",
        Box::new(move || {
            let _ = send.send(matcher.matched(fonts, &answered));
            wake.request_repaint();
        }),
    );
    Step::Matching(receive)
}

/// Asks about the document at `path`, or says why there is nothing to ask.
fn ask(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, path: &Path, matched: Matched) {
    let Matched { none, offer, answered } = matched;
    let file = file_name(path);
    let downloads = library.documents.can_download;
    if offer.helps(downloads.offered()) {
        announce(&library.repaint, words.document_fonts_announce.fill(&[("file", &file)]).to_string(), Politeness::Assertive);
        library.documents.asked = Some((path.to_path_buf(), offer.fonts.clone()));
        // A font the document's app is to show has to go to every app, which a user who keeps new
        // fonts in the Craft apps has to choose.
        let download = downloads == Downloads::AllApps && !offer.online.is_empty();
        dialogs.open(DocumentFontsDialog { file, download, downloads, offer, open: true });
        library.repaint.request_repaint();
        return;
    }
    let mut lines = Vec::new();
    if !offer.fonts.is_empty() {
        lines.push(words.document_fonts_unmet.fill(&[("file", &file)]).to_string());
        let why = if downloads == Downloads::Unsupported { &words.document_fonts_own_only } else { &words.document_fonts_turned_off };
        lines.extend(offer.online.iter().map(|font| font_line(words, &font.wanted.family, why)));
        lines.extend(stuck_lines(words, &offer));
        lines.extend(offer.missing.iter().map(|name| font_line(words, name, &words.document_fonts_nowhere)));
    }
    if answered {
        lines.push(words.document_fonts_answered.fill(&[("file", &file)]).to_string());
        library.documents.outcome.answered.push(path.to_path_buf());
    }
    if lines.is_empty() {
        let text = if none { &words.document_fonts_none } else { &words.document_fonts_all_active };
        lines.push(text.fill(&[("file", &file)]).to_string());
    }
    tell(library, !offer.fonts.is_empty(), lines);
}

/// Adds `lines` to what the notice says, and reads them out.
fn tell(library: &mut Library, trouble: bool, lines: Vec<String>) {
    announce(&library.repaint, lines.join(" "), Politeness::Polite);
    let outcome = &mut library.documents.outcome;
    outcome.trouble |= trouble;
    outcome.lines.extend(lines);
    library.repaint.request_repaint();
}

fn font_line(words: &LibraryWords, family: &str, reason: &Label) -> String {
    words.document_fonts_failed_line.fill(&[("family", family), ("reason", reason.as_str())]).to_string()
}

fn stuck_lines(words: &LibraryWords, offer: &Offer) -> Vec<String> {
    let reason = |why: Stuck| match why {
        Stuck::InSystem => &words.document_fonts_in_system,
        Stuck::InTheWay => &words.document_fonts_in_the_way,
        Stuck::Damaged => &words.document_fonts_damaged,
        Stuck::Away => &words.document_fonts_away,
        Stuck::Refused => &words.document_fonts_refused,
    };
    offer.stuck.iter().map(|(name, why)| font_line(words, name, reason(*why))).collect()
}

/// The document being read, with a way to stop it, and what came of the last ones, until
/// dismissed.
pub(super) fn notices(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    if let Some(current) = &library.documents.current {
        let left = QUIET.saturating_sub(current.since.elapsed());
        if left.is_zero() {
            let text = words.document_fonts_reading.fill(&[("file", &file_name(&current.path))]).to_string();
            let stop = NoticeAction::new(words.document_fonts_stop.clone());
            if Notice::new(Tone::Info, text).layout(NoticeLayout::Bar).action(stop).show(ui).action.is_some() {
                library.documents.stop();
            }
        } else {
            ui.ctx().request_repaint_after(left);
        }
    }
    let outcome = &library.documents.outcome;
    let Some((first, rest)) = outcome.lines.split_first() else { return };
    let tone = if outcome.trouble { Tone::Warn } else { Tone::Info };
    let mut notice = Notice::new(tone, first.clone()).layout(NoticeLayout::Bar).lines(rest.to_vec()).dismiss();
    if !outcome.answered.is_empty() {
        notice = notice.action(NoticeAction::new(words.document_fonts_ask_again.clone()));
    }
    let shown = notice.show(ui);
    if shown.action.is_some() {
        let paths = std::mem::take(&mut library.documents.outcome).answered;
        for path in &paths {
            library.documents.answered.remove(path);
        }
        library.open_documents(paths);
    } else if shown.dismissed {
        library.documents.outcome = Outcome::default();
    }
}

/// What the user agreed to.
pub(super) struct Answer {
    offer: Offer,
    download: bool,
}

/// Lists a document's fonts that aren't active: the library's, then those to download.
pub(super) struct DocumentFontsDialog {
    file: String,
    offer: Offer,
    downloads: Downloads,
    /// Download the online fonts too.
    download: bool,
    open: bool,
}

impl DocumentFontsDialog {
    /// Whether there is something to say yes to.
    fn does_something(&self) -> bool {
        !self.offer.library.is_empty() || self.download
    }

    fn answer(&self) -> Answer {
        Answer { offer: self.offer.clone(), download: self.download }
    }

    fn body(&mut self, ui: &mut Ui, words: &LibraryWords) {
        let units = Env::of(ui).units();
        let (offer, downloads) = (&self.offer, self.downloads);
        let download = &mut self.download;
        Stack::new().fill().scroll(Scroll::vertical()).show(ui, |ui, _| {
            Text::new(Label::from(words.document_fonts_text.fill(&[("file", &self.file)]).to_string())).show(ui);
            if !offer.library.is_empty() {
                let names: Vec<String> = offer.library.iter().map(|font| font.name.clone()).collect();
                list(ui, &words.document_fonts_library, &names);
            }
            if !offer.online.is_empty() {
                let line = |font: &super::documents::FromOnline| {
                    let size = units.file_size(font.size);
                    let parts = [("family", font.wanted.family.as_str()), ("source", font.source.as_str()), ("size", size.as_str())];
                    words.document_fonts_download_line.fill(&parts).to_string()
                };
                list(ui, &words.document_fonts_online, &offer.online.iter().map(line).collect::<Vec<_>>());
                if downloads.offered() {
                    Checkbox::new(Bind::bound(download)).label(words.document_fonts_download.clone()).show(ui);
                } else {
                    let why =
                        if downloads == Downloads::Unsupported { &words.document_fonts_download_own } else { &words.document_fonts_download_off };
                    Notice::new(Tone::Info, why.clone()).layout(NoticeLayout::Inline).show(ui);
                }
            }
            if !offer.stuck.is_empty() {
                list(ui, &words.document_fonts_stuck, &stuck_lines(words, offer));
            }
            if !offer.missing.is_empty() {
                list(ui, &words.document_fonts_missing, &offer.missing);
            }
        });
    }
}

/// `lines` under the heading `title`.
fn list(ui: &mut Ui, title: &Label, lines: &[String]) {
    Stack::new().id_salt(title.as_str()).gap(Gap::Tight).label(title.clone()).show(ui, |ui, _| {
        Text::new(title.clone()).role(TypeRole::Heading).show(ui);
        for line in lines {
            Text::new(Label::from(line.clone())).show(ui);
        }
    });
}

impl StackDialog for DocumentFontsDialog {
    type Result = Answer;

    fn id(&self) -> DialogId {
        dialog_id(DIALOG_KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(DIALOG_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<Answer>> {
        let words = Env::of(ui).words::<LibraryWords>().clone();
        let yes = match (self.offer.library.is_empty(), self.download) {
            (false, false) => &words.document_fonts_activate,
            (false, true) => &words.document_fonts_activate_download,
            (true, _) => &words.document_fonts_download_only,
        };
        let mut yes = FooterButton::new(yes.clone(), DialogRole::Accept);
        if !self.does_something() {
            yes = yes.enabled(false).disabled_reason(words.document_fonts_pick_none.clone());
        }
        let mut open = self.open;
        let shown = Dialog::new(words.document_fonts_title.clone())
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([yes, FooterButton::new(words.document_fonts_not_now.clone(), DialogRole::Cancel)])
            .show(ui, |ui, _| self.body(ui, &words));
        self.open = open;
        shown.output.closed.map(|_| match shown.output.picked {
            Some(0) => DialogResult::Ok(self.answer()),
            _ => DialogResult::Cancel,
        })
    }

    fn confirm(&mut self, _: &Context) -> Option<Answer> {
        self.does_something().then(|| self.answer())
    }
}

/// Says why the fonts of `file` are not known.
fn unread_text(file: &str, why: &Unread, words: &LibraryWords) -> String {
    let reason = match why {
        Unread::NotSupported | Unread::NotListed => &words.document_unread_not_listed,
        Unread::Protected => &words.document_unread_protected,
        Unread::TooLarge => &words.document_unread_too_large,
        Unread::InCloud => &words.document_unread_in_cloud,
        Unread::Unreachable(_) => &words.document_unread_unreachable,
        Unread::Damaged(_) | Unread::Stopped => &words.document_unread_damaged,
    };
    words.document_unread.fill(&[("file", file), ("reason", reason.as_str())]).to_string()
}
