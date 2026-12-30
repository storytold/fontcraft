//! Documents picked or dropped on the window, over a library of Hack and Ubuntu and the online
//! index of the panel's tests (Amiri, Hack, Noto Sans JP, Ubuntu). Their fonts come from a list in
//! place of the second process, and downloads are recorded, not made.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use craft::egui::{Context, Key, Modifiers};
use craft::ui::runtime::frame;
use craft::ui::testing::Fixture;
use craft_font_activation::{FaceState, Fake, OsError};
use craft_font_documents::{NeededFont, Unread};

use super::documents::{DocumentReading, DocumentStore, Downloads, NotDownloaded, Reason, Wanted};
use super::flow_tests::{Shared, TempFolder, on_screen, open_library, open_over_installed, seen, settle_library_until, temp_folder};
use super::{Action, Library};

const TITLE: &str = "Activate Fonts for a Document?";

type Fonts = Result<Vec<NeededFont>, Unread>;

/// The documents being read, oldest first. One without an answer is still read.
type Desk = Rc<RefCell<Vec<(PathBuf, Option<Fonts>)>>>;

struct Listed(Desk, PathBuf);

impl DocumentReading for Listed {
    fn poll(&self) -> Option<Fonts> {
        self.0.borrow().iter().find(|(path, _)| *path == self.1)?.1.clone()
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.0.borrow_mut().retain(|(path, _)| *path != self.1);
    }
}

#[derive(Default)]
struct Store {
    downloads: Downloads,
    /// The families installed.
    installed: Vec<String>,
    failed: Vec<NotDownloaded>,
}

impl DocumentStore for Store {
    fn downloads(&self) -> Downloads {
        self.downloads
    }

    fn install(&mut self, _: &Context, wanted: Vec<Wanted>) {
        self.installed.extend(wanted.into_iter().map(|want| want.family));
    }

    fn take_failed(&mut self) -> Vec<NotDownloaded> {
        std::mem::take(&mut self.failed)
    }
}

struct Rig {
    fx: Fixture,
    shared: Shared,
    desk: Desk,
    store: Store,
    fake: Arc<Fake>,
    folders: [TempFolder; 2],
}

impl Rig {
    fn new(name: &str, downloads: Downloads) -> Rig {
        let folders = [temp_folder(name), temp_folder(&format!("{name}-ledger"))];
        let fake = Arc::new(Fake::default());
        let (mut fx, shared) = open_library(&folders[0], &folders[1], &fake);
        let desk = Desk::default();
        if let Some(library) = shared.borrow_mut().as_mut() {
            library.set_index(Some(Arc::new(crate::remote::tests::index())));
            let begun = Rc::clone(&desk);
            library.documents.set_read(Box::new(move |_, path| {
                begun.borrow_mut().push((path.clone(), None));
                Box::new(Listed(Rc::clone(&begun), path))
            }));
        }
        settle_library_until(&mut fx, &shared, Library::knows_installed);
        Rig { fx, shared, desk, store: Store { downloads, ..Store::default() }, fake, folders }
    }

    fn library<T>(&self, with: impl FnOnce(&mut Library) -> T) -> T {
        with(self.shared.borrow_mut().as_mut().expect("open"))
    }

    /// What the app does in each frame.
    fn pass(&mut self) {
        if let Some(library) = self.shared.borrow_mut().as_mut() {
            library.follow_documents(self.fx.ctx(), &mut self.store);
        }
        self.fx.settle();
    }

    /// Drops `files` on the window.
    fn drop(&mut self, files: &[&str]) {
        let paths = files.iter().map(|file| std::env::temp_dir().join(file)).collect();
        self.library(|library| library.ask(Action::Import { paths, mark: None }));
        self.pass();
    }

    /// The document being read, by its file name.
    fn reading(&self) -> Vec<String> {
        let name = |path: &Path| path.file_name().expect("a name").to_string_lossy().into_owned();
        self.desk.borrow().iter().map(|(path, _)| name(path)).collect()
    }

    /// Ends the reading of the document at hand with `fonts`, and waits until they are matched.
    fn answer(&mut self, fonts: Fonts) {
        self.desk.borrow_mut().last_mut().expect("a document is read").1 = Some(fonts);
        let path = self.library(|library| library.documents.current.as_ref().map(|current| current.path.clone()));
        let done = move |library: &Library| library.documents.current.as_ref().map(|current| &current.path) != path.as_ref();
        self.pass();
        settle_library_until(&mut self.fx, &self.shared, done);
        self.pass();
    }

    fn open(&mut self, file: &str, fonts: Fonts) {
        self.drop(&[file]);
        self.answer(fonts);
    }

    fn key(&mut self, key: Key) {
        self.fx.key(key, Modifiers::NONE).settle();
        self.pass();
    }

    fn click(&mut self, name: &str) {
        let found = self.fx.by_label(name).unwrap_or_else(|| panic!("{name} is on screen: {:?}", seen(&self.fx)));
        self.fx.click(&found).settle();
        self.pass();
    }

    fn asked(&self) -> bool {
        on_screen(&self.fx, TITLE)
    }

    #[track_caller]
    fn says(&self, text: &str) {
        assert!(on_screen(&self.fx, text), "{text}: {:?}", seen(&self.fx));
    }

    /// The families with an active font, once activation is done with what it was asked for.
    fn active(&mut self) -> Vec<String> {
        let settled = |library: &Library| library.snapshot.faces.iter().all(|face| *library.activation.state().face(face.id) != FaceState::Pending);
        settle_library_until(&mut self.fx, &self.shared, settled);
        self.library(|library| {
            let on = |id| matches!(library.activation.state().face(id), FaceState::Active);
            let families = library.snapshot.families.iter();
            families.filter(|family| library.snapshot.faces_of(family).iter().any(|face| on(face.id))).map(|family| family.name.to_string()).collect()
        })
    }
}

fn font(name: &str) -> NeededFont {
    NeededFont { family: Some(name.to_owned()), postscript: None }
}

fn exact(postscript: &str, family: &str) -> NeededFont {
    NeededFont { family: Some(family.to_owned()), postscript: Some(postscript.to_owned()) }
}

#[test]
fn the_dialog_lists_library_and_online_fonts_apart_and_enter_activates_and_downloads() {
    let mut rig = Rig::new("docs-ask", Downloads::AllApps);
    rig.open("a.docx", Ok(vec![font("Hack"), font("Noto Sans JP"), font("Nowhere Sans")]));
    let under = |rig: &Rig, heading: &str| {
        let texts = rig.fx.texts();
        // The dialog is painted after the list behind it.
        let top = |name: &str| texts.iter().rev().find(|text| text.text.starts_with(name)).map(|text| text.rect.top());
        let (heading, hack, noto, nowhere) = (top(heading), top("Hack"), top("Noto Sans JP,"), top("Nowhere Sans"));
        let below = |line: Option<f32>| line > heading && heading.is_some();
        (below(hack), below(noto), below(nowhere))
    };
    let heard = frame::take_output(rig.fx.ctx()).announcements;
    assert!(heard.iter().any(|said| said.contains("a.docx")), "the question is announced, with the document's name: {heard:?}");
    assert!(rig.asked());
    assert_eq!(under(&rig, "In your library"), (true, true, true), "{:?}", seen(&rig.fx));
    assert_eq!(under(&rig, "Available online"), (false, true, true), "the library's font is above the online ones: {:?}", seen(&rig.fx));
    assert_eq!(under(&rig, "Not found"), (false, false, true), "a font found nowhere is said to be: {:?}", seen(&rig.fx));
    for name in ["Activate and Download", "Not Now", "Download these fonts for all apps"] {
        assert!(rig.fx.by_label(name).is_some(), "{name} has an accessible name");
    }
    assert!(rig.active().is_empty(), "nothing is activated before the answer");

    rig.key(Key::Enter);
    assert!(!rig.asked());
    assert_eq!(rig.active(), ["Hack"]);
    assert_eq!(rig.store.installed, ["Noto Sans JP"]);
}

#[test]
fn downloads_can_be_left_out_of_the_answer() {
    let mut rig = Rig::new("docs-untick", Downloads::AllApps);
    rig.open("a.docx", Ok(vec![font("Hack"), font("Noto Sans JP")]));
    rig.click("Download these fonts for all apps");
    rig.click("Activate");
    assert_eq!(rig.active(), ["Hack"]);
    assert!(rig.store.installed.is_empty());
}

#[test]
fn a_user_who_keeps_new_fonts_in_the_craft_apps_has_to_choose_the_download() {
    let mut rig = Rig::new("docs-craft-only", Downloads::CraftApps);
    rig.open("a.docx", Ok(vec![font("Noto Sans JP")]));
    rig.click("Download these fonts for all apps");
    rig.click("Download");
    assert_eq!(rig.store.installed, ["Noto Sans JP"]);
    rig.open("b.docx", Ok(vec![font("Amiri")]));
    rig.key(Key::Enter);
    assert_eq!(rig.store.installed, ["Noto Sans JP"], "Enter alone downloads nothing");
}

/// A yes to some fonts answers about all of them, and so does one whose download then fails.
#[test]
fn a_document_is_asked_about_again_only_for_a_font_not_answered_about() {
    let mut rig = Rig::new("docs-again", Downloads::AllApps);
    let mut needed = vec![font("Hack"), font("Noto Sans JP")];
    rig.open("a.docx", Ok(needed.clone()));
    rig.click("Download these fonts for all apps");
    rig.click("Activate");
    assert_eq!(rig.active(), ["Hack"]);
    rig.open("a.docx", Ok(needed.clone()));
    assert!(!rig.asked(), "the same document stays answered");
    rig.says("You already answered about the fonts of a.docx.");

    needed.push(font("Ubuntu"));
    rig.open("a.docx", Ok(needed.clone()));
    assert!(rig.asked(), "a font that is new in it is asked about");
    assert!(on_screen(&rig.fx, "Activate"), "and no download with it: {:?}", seen(&rig.fx));
    rig.key(Key::Escape);
    assert_eq!(rig.active(), ["Hack"]);

    rig.open("b.docx", Ok(vec![font("Noto Sans JP")]));
    rig.key(Key::Enter);
    assert_eq!(rig.store.installed, ["Noto Sans JP"], "another document is asked about on its own");
    rig.store.failed = vec![NotDownloaded { family: "Noto Sans JP".to_owned(), reason: Reason::Failed("no connection".to_owned()) }];
    rig.pass();
    rig.pass();
    rig.says("Noto Sans JP: no connection");
    rig.key(Key::Escape);
    rig.open("b.docx", Ok(vec![font("Noto Sans JP")]));
    assert!(!rig.asked(), "the failure was reported, and asks nothing");
    rig.click("Ask Again");
    rig.answer(Ok(vec![font("Noto Sans JP")]));
    assert!(rig.asked(), "the user can still change the answer");
}

#[test]
fn documents_are_read_one_at_a_time_and_a_stop_ends_the_reading() {
    let mut rig = Rig::new("docs-queue", Downloads::AllApps);
    rig.drop(&["a.docx", "b.pdf", "c.indd"]);
    assert_eq!(rig.reading(), ["a.docx"]);
    assert!(rig.library(|library| library.working()), "an update waits for the reading");
    rig.answer(Ok(vec![font("Hack")]));
    assert!(rig.asked());
    assert!(rig.reading().is_empty(), "the next one waits for the answer, which may change what it needs");
    rig.key(Key::Enter);
    assert_eq!(rig.reading(), ["b.pdf"]);
    std::thread::sleep(super::documents_ui::QUIET);
    rig.pass();
    rig.click("Stop");
    assert!(rig.reading().is_empty(), "the process is ended, and the one that waited is not begun");
    assert!(!rig.library(|library| library.working()));
}

#[test]
fn an_app_that_quits_asks_nothing_new() {
    let mut rig = Rig::new("docs-quit", Downloads::AllApps);
    rig.drop(&["a.docx"]);
    rig.library(|library| library.documents.quitting = true);
    rig.desk.borrow_mut()[0].1 = Some(Ok(vec![font("Hack")]));
    for _ in 0..5 {
        rig.pass();
    }
    assert!(!rig.asked());
    rig.library(|library| library.documents.stop());
    assert!(rig.reading().is_empty());
}

#[test]
fn a_document_with_nothing_to_ask_about_says_why() {
    let mut rig = Rig::new("docs-told", Downloads::Off);
    rig.open("locked.pdf", Err(Unread::Protected));
    rig.says("The fonts of locked.pdf aren't known: the document has a password.");
    rig.open("plain.pdf", Ok(Vec::new()));
    rig.says("plain.pdf needs no fonts besides those it contains.");
    rig.open("a.docx", Ok(vec![font("Noto Sans JP"), font("Nowhere Sans")]));
    assert!(!rig.asked(), "there is nothing to say yes to");
    rig.says("Noto Sans JP: font downloads are turned off in Settings › Online.");
    rig.says("Nowhere Sans: it isn't in your library or online.");
    rig.open("b.docx", Ok(vec![font("Hack")]));
    rig.key(Key::Enter);
    assert_eq!(rig.active(), ["Hack"]);
    rig.open("c.docx", Ok(vec![font("Hack")]));
    assert!(!rig.asked());
    rig.says("All fonts c.docx uses are active.");
}

#[test]
fn a_document_that_waited_offers_no_download_once_downloads_are_off() {
    let mut rig = Rig::new("docs-turned-off", Downloads::AllApps);
    rig.drop(&["a.docx", "b.docx"]);
    let needed = || Ok(vec![font("Hack"), font("Noto Sans JP")]);
    rig.answer(needed());
    rig.key(Key::Escape);
    rig.store.downloads = Downloads::Off;
    rig.answer(needed());
    assert!(rig.asked(), "the second document is asked about");
    rig.says("Font downloads are turned off in Settings › Online, so these aren't downloaded.");
    rig.key(Key::Enter);
    assert_eq!(rig.active(), ["Hack"]);
    assert!(rig.store.installed.is_empty());
}

/// An index of "Example" in some weights and an Italic, by weight alone.
fn styles_index() -> Arc<craft::font_manager::index::Index> {
    let file = |name: &str, weight: u16| {
        let (sha, folder) = ("0a".repeat(32), name.split('-').next().unwrap_or_default().to_lowercase());
        format!(
            r#"{{"path":"ofl/{folder}/{name}.ttf","size":10,"sha256":"{sha}","style":"normal","weight":{weight},"axes":[{{"tag":"wght","min":100,"max":900}}],"instances":[],"postscript":["{name}"]}}"#
        )
    };
    let family = |name: &str, files: Vec<String>| {
        let files = files.join(",");
        format!(
            r#"{{"family":"{name}","designer":"","categories":["SERIF"],"languages":[],"scripts":[],"license":"OFL","license_path":null,"files":[{files}]}}"#
        )
    };
    let italic = file("Example-Italic", 400).replace(r#""style":"normal""#, r#""style":"italic""#);
    let families = [
        family("Example", vec![file("Example-Regular", 400), file("Example-Light", 300), file("Example-ExtraLight", 200), italic]),
        family("Hack", vec![file("Hack-Heavy", 900)]),
    ];
    let json = format!(
        r#"{{"schema":1,"version":"1.0","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://example.com/","fallback_base_url":"https://example.org/","languages":[],"scripts":[],"families":[{}]}}"#,
        families.join(",")
    );
    Arc::new(craft::font_manager::index::Index::from_json(json.as_bytes()).expect("an index"))
}

#[test]
fn a_style_online_comes_before_another_style_of_the_family_unless_that_is_in_its_way() {
    let mut rig = Rig::new("docs-style", Downloads::AllApps);
    let offer = |rig: &Rig, needed: &[NeededFont]| {
        let mut held = rig.shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_index(Some(styles_index()));
        let offer = library.matcher().offer(needed);
        let online: Vec<String> = offer.online.iter().map(|font| font.wanted.family.clone()).collect();
        let stuck: Vec<String> = offer.stuck.into_iter().map(|(name, why)| format!("{name}: {why:?}")).collect();
        (offer.library.len(), online, stuck, offer.missing)
    };
    let heavy = [exact("Hack-Heavy", "Hack")];
    assert_eq!(offer(&rig, &heavy), (0, vec!["Hack".to_owned()], vec![], vec![]), "the library has another style only");
    assert_eq!(offer(&rig, &[font("Example Light")]), (0, vec!["Example".to_owned()], vec![], vec![]), "found by its weight");
    assert_eq!(offer(&rig, &[font("Example Extra Light")]).1, ["Example"]);
    assert_eq!(offer(&rig, &[font("Example Italic")]).1, ["Example"]);
    assert_eq!(offer(&rig, &[font("Example Black")]).3, ["Example Black"]);
    let in_the_way = || vec!["Hack-Heavy: InTheWay".to_owned()];
    let refused = (1, vec![], in_the_way(), vec![]);
    assert_eq!(offer(&rig, &[font("Hack"), heavy[0].clone()]), refused, "the library's style would be in its way");
    assert_eq!(offer(&rig, &[heavy[0].clone(), font("Hack")]), refused, "in either order");

    rig.open("a.docx", Ok(vec![font("Hack")]));
    rig.key(Key::Enter);
    assert_eq!(rig.active(), ["Hack"]);
    assert_eq!(offer(&rig, &heavy), (0, vec![], in_the_way(), vec![]), "a download would be refused");
}

#[test]
fn an_installed_font_is_there_and_a_weight_is_found_under_its_own_family_name() {
    let folders = [temp_folder("docs-installed"), temp_folder("docs-installed-ledger"), temp_folder("docs-installed-system")];
    let (_fx, shared, key) = open_over_installed(&folders[0], &folders[1], &folders[2], &Arc::new(Fake::default()));
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let installed = library.snapshot.family(&key).expect("listed").name.to_string();
    let offer = library.matcher().offer(&[font(&installed), font("Ubuntu Light"), font("Ubuntu Black")]);
    assert_eq!(offer.library.iter().map(|font| font.name.as_str()).collect::<Vec<_>>(), ["Ubuntu Light"]);
    assert_eq!(offer.missing, ["Ubuntu Black"], "a weight the library lacks is not said to be there");
}

/// Offline, damaged or refused: the library has the font, so "Not found" would be wrong.
#[test]
fn a_library_font_that_can_t_be_activated_is_listed_with_its_reason() {
    let mut rig = Rig::new("docs-stuck", Downloads::AllApps);
    let index = styles_index();
    rig.library(|library| library.set_index(Some(index)));
    rig.fake.fail(rig.folders[0].0.join("Ubuntu-Light.ttf"), OsError::Damaged("the file's tables disagree".to_owned()));
    rig.open("a.docx", Ok(vec![font("Ubuntu")]));
    rig.key(Key::Enter);
    assert!(rig.active().is_empty(), "the system refuses it");
    rig.key(Key::Escape);
    rig.open("b.docx", Ok(vec![font("Ubuntu")]));
    assert!(!rig.asked(), "it would only fail again");
    rig.says("Ubuntu: its file is damaged.");
}
