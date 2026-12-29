//! Documents opened in other apps, over a library of Hack and Ubuntu and the online index of the
//! panel's tests (Amiri, Hack, Noto Sans JP, Ubuntu). Openings come from a list in place of the
//! system, and downloads are recorded, not made.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use craft::egui::{Context, Key, Modifiers};
use craft::settings::SharedSettings;
use craft::ui::runtime::frame;
use craft::ui::testing::Fixture;
use craft_font_activation::{FaceState, Fake};
use craft_font_documents::{NeededFont, Opened, Unread};

use super::Library;
use super::documents::{DocumentStore, Downloads, NotDownloaded, Openings, Reason, Wanted};
use super::flow_tests::{Shared, TempFolder, on_screen, open_library_with, open_over_installed, seen, settings, settle_library_until, temp_folder};
use crate::prefs::{DocumentFonts, Prefs};

const TITLE: &str = "Activate Fonts for a Document?";

type Queue = Rc<RefCell<VecDeque<Opened>>>;

struct Listed(Queue);

impl Openings for Listed {
    fn next_opened(&self) -> Option<Opened> {
        self.0.borrow_mut().pop_front()
    }
}

#[derive(Default)]
struct Store {
    downloads: Downloads,
    /// The families installed, and whether for every app.
    installed: Vec<(String, bool)>,
    failed: Vec<NotDownloaded>,
}

impl DocumentStore for Store {
    fn downloads(&self) -> Downloads {
        self.downloads
    }

    fn install(&mut self, _: &Context, wanted: Vec<Wanted>, for_all: bool) {
        self.installed.extend(wanted.into_iter().map(|want| (want.family, for_all)));
    }

    fn take_failed(&mut self) -> Vec<NotDownloaded> {
        std::mem::take(&mut self.failed)
    }
}

struct Rig {
    fx: Fixture,
    shared: Shared,
    prefs: SharedSettings<Prefs>,
    openings: Queue,
    /// How many times watching began.
    watched: Rc<RefCell<usize>>,
    store: Store,
    _folders: [TempFolder; 2],
}

impl Rig {
    fn new(name: &str, mode: DocumentFonts, downloads: Downloads) -> Rig {
        let folders = [temp_folder(name), temp_folder(&format!("{name}-ledger"))];
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.activation.document_fonts = mode);
        let (mut fx, shared) = open_library_with(&folders[0], &folders[1], &Arc::new(Fake::default()), Vec::new(), prefs.clone());
        let (openings, watched) = (Queue::default(), Rc::new(RefCell::new(0)));
        if let Some(library) = shared.borrow_mut().as_mut() {
            library.set_index(Some(Arc::new(crate::remote::tests::index())));
            let (queue, count) = (Rc::clone(&openings), Rc::clone(&watched));
            library.documents.set_start(Box::new(move |_| {
                *count.borrow_mut() += 1;
                Some(Box::new(Listed(Rc::clone(&queue))))
            }));
        }
        settle_library_until(&mut fx, &shared, Library::knows_installed);
        Rig { fx, shared, prefs, openings, watched, store: Store { downloads, ..Store::default() }, _folders: folders }
    }

    /// What the app does before each frame, then the frame.
    fn pass(&mut self) {
        if let Some(library) = self.shared.borrow_mut().as_mut() {
            library.follow_documents(self.fx.ctx(), &mut self.store);
        }
        self.fx.settle();
    }

    fn open(&mut self, file: &str, fonts: Result<Vec<NeededFont>, Unread>) {
        self.openings.borrow_mut().push_back(Opened { path: std::env::temp_dir().join(file), fonts });
        self.pass();
        self.pass();
    }

    fn key(&mut self, key: Key) {
        self.fx.key(key, Modifiers::NONE).settle();
        self.pass();
    }

    fn asked(&self) -> bool {
        on_screen(&self.fx, TITLE)
    }

    /// The families with an active font, once activation is done with what it was asked for.
    fn active(&mut self) -> Vec<String> {
        let settled = |library: &Library| library.snapshot.faces.iter().all(|face| *library.activation.state().face(face.id) != FaceState::Pending);
        settle_library_until(&mut self.fx, &self.shared, settled);
        let held = self.shared.borrow();
        let library = held.as_ref().expect("open");
        let on = |id| matches!(library.activation.state().face(id), FaceState::Active);
        let families = library.snapshot.families.iter();
        families.filter(|family| library.snapshot.faces_of(family).iter().any(|face| on(face.id))).map(|family| family.name.to_string()).collect()
    }
}

fn font(name: &str) -> NeededFont {
    NeededFont { family: Some(name.to_owned()), postscript: None }
}

fn exact(postscript: &str, family: &str) -> NeededFont {
    NeededFont { family: Some(family.to_owned()), postscript: Some(postscript.to_owned()) }
}

#[test]
fn documents_are_watched_only_while_the_setting_is_on() {
    let mut rig = Rig::new("docs-off", DocumentFonts::Off, Downloads::AllApps);
    rig.open("a.docx", Ok(vec![font("Hack")]));
    assert_eq!(*rig.watched.borrow(), 0, "nothing is watched while the setting is off");
    assert!(!rig.asked());

    rig.prefs.lock().update(|prefs| prefs.activation.document_fonts = DocumentFonts::Ask);
    rig.pass();
    rig.pass();
    assert_eq!(*rig.watched.borrow(), 1, "watching begins once");
    let watching = Rc::strong_count(&rig.openings);
    assert!(rig.asked(), "the dialog asks: {:?}", seen(&rig.fx));

    rig.key(Key::Escape);
    rig.prefs.lock().update(|prefs| prefs.activation.document_fonts = DocumentFonts::Off);
    rig.pass();
    assert!(Rc::strong_count(&rig.openings) < watching, "turning it off ends the watching");
    rig.open("b.docx", Ok(vec![font("Ubuntu")]));
    assert!(!rig.asked());
}

#[test]
fn the_dialog_lists_library_and_online_fonts_apart_and_enter_activates_and_downloads() {
    let mut rig = Rig::new("docs-ask", DocumentFonts::Ask, Downloads::CraftApps);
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
    assert_eq!(rig.store.installed, [("Noto Sans JP".to_owned(), true)], "a font kept in the Craft apps would not help the document's app");
}

#[test]
fn downloads_can_be_left_out_of_the_answer() {
    let mut rig = Rig::new("docs-untick", DocumentFonts::Ask, Downloads::AllApps);
    rig.open("a.docx", Ok(vec![font("Hack"), font("Noto Sans JP")]));
    let tick = rig.fx.by_label("Download these fonts for all apps").expect("the choice");
    rig.fx.click(&tick).settle();
    let yes = rig.fx.by_label("Activate").expect("the button says what is left to do");
    rig.fx.click(&yes).settle();
    rig.pass();
    assert_eq!(rig.active(), ["Hack"]);
    assert!(rig.store.installed.is_empty());
}

#[test]
fn a_document_answered_with_no_changes_nothing_and_is_not_asked_about_again() {
    let mut rig = Rig::new("docs-no", DocumentFonts::Ask, Downloads::AllApps);
    rig.open("a.docx", Ok(vec![font("Hack"), font("Noto Sans JP")]));
    assert!(rig.asked());
    rig.key(Key::Escape);
    assert!(rig.active().is_empty());
    assert!(rig.store.installed.is_empty());
    rig.open("a.docx", Ok(vec![font("Hack")]));
    assert!(!rig.asked(), "the same document stays answered");
    rig.open("b.docx", Ok(vec![font("Hack")]));
    assert!(rig.asked(), "another document is asked about");
}

#[test]
fn without_asking_fonts_are_activated_and_downloaded_at_once() {
    let mut rig = Rig::new("docs-silent", DocumentFonts::WithoutAsking, Downloads::AllApps);
    rig.open("a.docx", Ok(vec![exact("Ubuntu-Light", "Ubuntu"), font("Noto Sans JP")]));
    assert!(!rig.asked());
    assert_eq!(rig.active(), ["Ubuntu"]);
    assert_eq!(rig.store.installed, [("Noto Sans JP".to_owned(), false)]);

    rig.store.downloads = Downloads::CraftApps;
    rig.open("b.docx", Ok(vec![font("Amiri")]));
    assert_eq!(rig.store.installed.len(), 1, "with new fonts kept in the Craft apps nothing is downloaded unasked");
}

/// An index of "Example" in some weights and an Italic, by weight alone, and of `many`, a family of one file with 51
/// named styles.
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
    let instances: Vec<String> =
        (0..=super::activation::ASK_ABOVE).map(|n| format!(r#"{{"name":"Style {n}","coordinates":{{"wght":400}}}}"#)).collect();
    let many = file("Many-Regular", 400).replace(r#""instances":[]"#, &format!(r#""instances":[{}]"#, instances.join(",")));
    let italic = file("Example-Italic", 400).replace(r#""style":"normal""#, r#""style":"italic""#);
    let families = [
        family("Example", vec![file("Example-Regular", 400), file("Example-Light", 300), file("Example-ExtraLight", 200), italic]),
        family("Hack", vec![file("Hack-Heavy", 900)]),
        family("Many", vec![many]),
    ];
    let json = format!(
        r#"{{"schema":1,"version":"1.0","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://example.com/","fallback_base_url":"https://example.org/","languages":[],"scripts":[],"families":[{}]}}"#,
        families.join(",")
    );
    Arc::new(craft::font_manager::index::Index::from_json(json.as_bytes()).expect("an index"))
}

#[test]
fn a_download_of_very_many_styles_is_asked_about() {
    let mut rig = Rig::new("docs-many", DocumentFonts::WithoutAsking, Downloads::AllApps);
    if let Some(library) = rig.shared.borrow_mut().as_mut() {
        library.set_index(Some(styles_index()));
    }
    rig.open("a.docx", Ok(vec![font("Many")]));
    assert!(rig.asked());
    assert!(rig.store.installed.is_empty());
}

#[test]
fn a_style_online_comes_before_another_style_of_the_family_unless_that_is_in_its_way() {
    let mut rig = Rig::new("docs-style", DocumentFonts::WithoutAsking, Downloads::AllApps);
    let offer = |rig: &Rig, needed: &[NeededFont]| {
        let mut held = rig.shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_index(Some(styles_index()));
        let offer = library.offer_for(needed);
        let online: Vec<String> = offer.online.iter().map(|font| font.wanted.family.clone()).collect();
        (offer.library.len(), online, offer.missing)
    };
    let heavy = [exact("Hack-Heavy", "Hack")];
    assert_eq!(offer(&rig, &heavy), (0, vec!["Hack".to_owned()], vec![]), "the library has another style only");
    assert_eq!(offer(&rig, &[font("Example Light")]), (0, vec!["Example".to_owned()], vec![]), "found by its weight");
    assert_eq!(offer(&rig, &[font("Example Extra Light")]).1, ["Example"]);
    assert_eq!(offer(&rig, &[font("Example Italic")]).1, ["Example"]);
    assert_eq!(offer(&rig, &[font("Example Black")]).2, ["Example Black"]);
    let refused = (1, vec![], vec!["Hack-Heavy".to_owned()]);
    assert_eq!(offer(&rig, &[font("Hack"), heavy[0].clone()]), refused, "the library's style would be in its way");
    assert_eq!(offer(&rig, &[heavy[0].clone(), font("Hack")]), refused, "in either order");

    rig.open("a.docx", Ok(vec![font("Hack")]));
    assert_eq!(rig.active(), ["Hack"]);
    assert_eq!(offer(&rig, &heavy), (0, vec![], vec!["Hack-Heavy".to_owned()]), "a download would be refused");
}

#[test]
fn a_waiting_question_offers_no_download_once_downloads_are_off() {
    let mut rig = Rig::new("docs-turned-off", DocumentFonts::Ask, Downloads::AllApps);
    for file in ["a.docx", "b.docx"] {
        rig.open(file, Ok(vec![font("Hack"), font("Noto Sans JP")]));
    }
    rig.store.downloads = Downloads::Off;
    rig.pass();
    rig.key(Key::Escape);
    rig.pass();
    assert!(rig.asked(), "the second document is asked about");
    assert!(on_screen(&rig.fx, "Font downloads are turned off in Settings › Online, so these aren't downloaded."), "{:?}", seen(&rig.fx));
}

#[test]
fn with_downloads_off_online_fonts_are_named_but_never_downloaded() {
    let mut rig = Rig::new("docs-no-net", DocumentFonts::Ask, Downloads::Off);
    rig.open("a.docx", Ok(vec![font("Noto Sans JP")]));
    assert!(!rig.asked(), "there is nothing to say yes to");
    rig.open("b.docx", Ok(vec![font("Hack"), font("Noto Sans JP")]));
    assert!(on_screen(&rig.fx, "Font downloads are turned off in Settings › Online, so these aren't downloaded."), "{:?}", seen(&rig.fx));
    rig.key(Key::Enter);
    assert_eq!(rig.active(), ["Hack"]);
    assert!(rig.store.installed.is_empty());
}

#[test]
fn a_document_whose_fonts_are_active_is_not_asked_about() {
    let mut rig = Rig::new("docs-active", DocumentFonts::WithoutAsking, Downloads::AllApps);
    rig.open("a.docx", Ok(vec![font("Hack")]));
    assert_eq!(rig.active(), ["Hack"]);
    rig.prefs.lock().update(|prefs| prefs.activation.document_fonts = DocumentFonts::Ask);
    rig.open("b.docx", Ok(vec![font("Hack")]));
    assert!(!rig.asked());
}

#[test]
fn an_installed_font_is_there_and_a_weight_is_found_under_its_own_family_name() {
    let folders = [temp_folder("docs-installed"), temp_folder("docs-installed-ledger"), temp_folder("docs-installed-system")];
    let (_fx, shared, key) = open_over_installed(&folders[0], &folders[1], &folders[2], &Arc::new(Fake::default()));
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let installed = library.snapshot.family(&key).expect("listed").name.to_string();
    let offer = library.offer_for(&[font(&installed), font("Ubuntu Light"), font("Ubuntu Black")]);
    assert_eq!(offer.library.iter().map(|font| font.name.as_str()).collect::<Vec<_>>(), ["Ubuntu Light"]);
    assert_eq!(offer.missing, ["Ubuntu Black"], "a weight the library lacks is not said to be there");
}

#[test]
fn settings_say_which_document_could_not_be_read_and_which_downloads_failed() {
    let mut rig = Rig::new("docs-unread", DocumentFonts::Ask, Downloads::AllApps);
    rig.open("locked.pdf", Err(Unread::Protected));
    assert!(!rig.asked());
    if let Some(library) = rig.shared.borrow_mut().as_mut() {
        library.activation_ui.settings.open_on("activation");
    }
    rig.pass();
    assert!(on_screen(&rig.fx, "The fonts of locked.pdf aren't known: the document has a password."), "{:?}", seen(&rig.fx));
    rig.key(Key::Escape);

    rig.store.failed = vec![NotDownloaded { family: "Amiri".to_owned(), reason: Reason::Failed("no connection".to_owned()) }];
    rig.pass();
    rig.pass();
    assert!(on_screen(&rig.fx, "Amiri: no connection"), "{:?}", seen(&rig.fx));
}

#[test]
fn the_settings_switch_to_asking_to_activating_unasked_and_off() {
    let mut rig = Rig::new("docs-settings", DocumentFonts::Off, Downloads::AllApps);
    if let Some(library) = rig.shared.borrow_mut().as_mut() {
        library.documents.sight = Some(craft_font_documents::Sight::Full);
        library.activation_ui.settings.open_on("activation");
    }
    rig.pass();
    let mode = |rig: &Rig| rig.prefs.lock().get().activation.document_fonts;
    let press = |rig: &mut Rig, name: &str| {
        let row = rig.fx.by_label(name).unwrap_or_else(|| panic!("{name} is in Settings: {:?}", seen(&rig.fx)));
        rig.fx.click(&row).settle();
        rig.pass();
    };
    press(&mut rig, "Ask before activating");
    assert_eq!(mode(&rig), DocumentFonts::Off, "the question can't be turned off before the feature is on");
    press(&mut rig, "Activate fonts when a document needs them");
    assert_eq!(mode(&rig), DocumentFonts::Ask, "turning it on asks at first");
    press(&mut rig, "Ask before activating");
    assert_eq!(mode(&rig), DocumentFonts::WithoutAsking);
    press(&mut rig, "Activate fonts when a document needs them");
    assert_eq!(mode(&rig), DocumentFonts::Off);
}
