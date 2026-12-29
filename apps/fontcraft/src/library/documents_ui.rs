//! The question about the fonts of a document another app opened.

use craft::egui::{Context, Ui};
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Gap, Politeness, Props as _, Scroll, Show as _, ShowContainer as _, announce};
use craft::ui::dialog::{Dialog, DialogHost, DialogId, DialogResult, DialogStack, StackDialog, StandardPrompt, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft_font_documents::Unread;

use super::Library;
use super::documents::{Downloads, Offer, Reason, Trouble, file_name};
use crate::prefs::DocumentFonts;
use crate::words::LibraryWords;

const DIALOG_KEY: &str = "document-fonts";

/// Once a pass: carries out the answer, asks about the next document once no other dialog of this
/// kind is open, and reports the downloads that failed.
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords) {
    match dialogs.take::<DocumentFontsDialog>() {
        Some(DialogResult::Ok(answer)) => {
            library.activate_confirmed(answer.offer.faces(), None);
            if answer.download {
                let wanted = answer.offer.online.into_iter().map(|font| font.wanted).collect();
                library.documents.downloads.push((wanted, true));
                library.repaint.request_repaint();
            }
        }
        Some(_) => library.documents.declined.extend(library.documents.asked.take()),
        None => {}
    }
    if !library.documents.failed.is_empty() {
        let failed = std::mem::take(&mut library.documents.failed);
        let lines = failed.iter().map(|font| {
            let reason = match &font.reason {
                Reason::InTheWay => words.document_fonts_in_the_way.as_str(),
                Reason::Off => words.document_fonts_turned_off.as_str(),
                Reason::Unlisted => words.document_fonts_unlisted.as_str(),
                Reason::Failed(error) => error,
            };
            Label::from(words.document_fonts_failed_line.fill(&[("family", font.family.as_str()), ("reason", reason)]).to_string())
        });
        dialogs.open(StandardPrompt::custom(words.document_fonts_failed.clone()).lines(lines.collect::<Vec<_>>()));
    }
    let on = library.settings.lock().get().activation.document_fonts != DocumentFonts::Off;
    if !on || dialogs.get::<DocumentFontsDialog>().is_some() {
        return;
    }
    if let Some((path, offer)) = library.next_offer() {
        let file = file_name(&path);
        announce(&library.repaint, words.document_fonts_announce.fill(&[("file", &file)]).to_string(), Politeness::Assertive);
        let downloads = library.documents.can_download;
        library.documents.asked = Some(path);
        dialogs.open(DocumentFontsDialog { file, download: downloads.offered() && !offer.online.is_empty(), downloads, offer, open: true });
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
        if self.offer.library.is_empty() && !self.download {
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
        Some(self.answer())
    }
}

/// What Settings says of the last document whose fonts could not all be found.
pub(crate) fn trouble_text(file: &str, trouble: &Trouble, words: &LibraryWords) -> String {
    let reason = match trouble {
        Trouble::Missing(fonts) => return words.act_documents_not_found.fill(&[("file", file), ("fonts", &fonts.join(", "))]).to_string(),
        Trouble::Unread(Unread::NotSupported | Unread::NotListed) => &words.act_documents_not_listed,
        Trouble::Unread(Unread::Protected) => &words.act_documents_protected,
        Trouble::Unread(Unread::TooLarge) => &words.act_documents_too_large,
        Trouble::Unread(Unread::Unreachable(_)) => &words.act_documents_unreachable,
        Trouble::Unread(Unread::Damaged(_)) => &words.act_documents_damaged,
    };
    words.act_documents_unread.fill(&[("file", file), ("reason", reason.as_str())]).to_string()
}
