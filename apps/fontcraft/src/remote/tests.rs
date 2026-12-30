//! The panel's flows through `FontsPanelView`, against a small index, a font folder made per test and a fake font store.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use craft::egui::{Event, Key, Modifiers, Pos2, Vec2};
use craft::font_catalog::Os;
use craft::font_manager::index::Index;
use craft::font_manager::store::{Call, Conflict, FakeStore, Installer as _};
use craft::font_manager::{Catalog, FontEnv};
use craft::font_store::preview::{Fetch, Previews};
use craft::font_store::{Cancel, FetchError};
use craft::host::{AppInfo, Host, InlineJobs, Jobs, MemorySections};
use craft::ui::contract::Role;
use craft::ui::testing::focus::AccessActionKind;
use craft::ui::testing::{Fixture, Room, Target};

use craft_font_library::{LookRange, Measure};

use super::app::{Detail, FontsPanelSettings, ShowFilter};
use super::samples;
use super::{FontsPanel, FontsPanelView, Options, install_interface_fonts};
use crate::prefs::LibraryView;

const HACK: &str = "ofl/hack/Hack-Regular.ttf";
const UBUNTU: &str = "ufl/ubuntu/Ubuntu-Light.ttf";
const APP: AppInfo = AppInfo { id: "fonts-test", name: "Fonts test", version: "1.0" };

pub(crate) fn index() -> Index {
    let file = |path: &str, size: usize| {
        format!(r#"{{"path":"{path}","size":{size},"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}"#, "0a".repeat(32))
    };
    let family = |name: &str, category: &str, languages: &str, scripts: &str, files: String| {
        format!(
            r#"{{"family":"{name}","designer":"","categories":["{category}"],"languages":[{languages}],"scripts":[{scripts}],"license":"OFL","license_path":null,"files":[{files}]}}"#
        )
    };
    let json = format!(
        r#"{{"schema":1,"version":"1.0","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://cdn.jsdelivr.net/gh/google/fonts@45e3d5269e4a17d823f6d84470bc084dc5ae46f6/","fallback_base_url":"https://raw.githubusercontent.com/google/fonts/45e3d5269e4a17d823f6d84470bc084dc5ae46f6/",
        "languages":[
          {{"id":"ar_Arab","name":"Arabic","autonym":"العربية","script":"Arab","population":1,"historical":false}},
          {{"id":"en_Latn","name":"English","autonym":"English","script":"Latn","population":1,"historical":false}},
          {{"id":"ja_Jpan","name":"Japanese","autonym":"日本語","script":"Jpan","population":1,"historical":false}}],
        "scripts":[{{"id":"Arab","name":"Arabic"}},{{"id":"Jpan","name":"Japanese"}},{{"id":"Latn","name":"Latin"}}],
        "families":[{},{},{},{}]}}"#,
        family("Amiri", "SERIF", "0,1", r#""Arab","Latn""#, file("ofl/amiri/Amiri-Regular.ttf", 1000)),
        family("Hack", "MONOSPACE", "1", r#""Latn""#, file(HACK, epaint_default_fonts::HACK_REGULAR.len())),
        family("Noto Sans JP", "SANS_SERIF", "1,2", r#""Jpan","Latn""#, file("ofl/notosansjp/NotoSansJP[wght].ttf", 1000)),
        family("Ubuntu", "SANS_SERIF", "1", r#""Latn""#, file(UBUNTU, epaint_default_fonts::UBUNTU_LIGHT.len())),
    );
    Index::from_json(json.as_bytes()).unwrap()
}

fn host_with(sections: Arc<MemorySections>, jobs: Arc<dyn Jobs>) -> Arc<Host> {
    Arc::new(Host::builder(APP).settings(sections).jobs(jobs).build())
}

type Task = Box<dyn FnOnce() + Send>;

// The job name of the framework's document-face loads (`craft::ui::fonts`), which the panel's specimens start.
const FACE_JOBS: &str = "craft-document-faces";

/// Keeps the spawned jobs until the test runs them.
#[derive(Default)]
struct Deferred(Mutex<Vec<(String, Task)>>);

impl Jobs for Deferred {
    fn spawn(&self, name: &str, job: Task) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push((name.to_owned(), job));
    }
}

struct Rig {
    fx: Fixture,
    panel: Rc<RefCell<FontsPanel>>,
    store: Arc<FakeStore>,
    woken: Arc<Woken>,
}

/// How long a test waits for another thread before it fails as hung. A result that comes does not depend on it.
const HANG: Duration = Duration::from_secs(10);

/// Counts the repaints asked for from threads other than the test's, as the preview workers ask for one after each
/// result.
#[derive(Default)]
struct Woken {
    count: Mutex<u64>,
    changed: Condvar,
}

impl Woken {
    fn count(&self) -> u64 {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.changed.notify_all();
    }

    /// Waits until a repaint is asked for after [`Woken::count`] was `seen`.
    fn wait_past(&self, seen: u64) {
        let count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        let (count, _) = self.changed.wait_timeout_while(count, HANG, |count| *count == seen).unwrap_or_else(PoisonError::into_inner);
        assert!(*count > seen, "previews kept loading");
    }
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join("fontcraft-panel").join(name);
    let _ = std::fs::remove_dir_all(&root);
    root
}

/// A system with Ubuntu Light installed, an empty font store, and a fake store that can "download" Hack and Ubuntu
/// Light.
fn setup(name: &str) -> Rig {
    setup_with(name, Arc::new(MemorySections::default()))
}

fn setup_with(name: &str, sections: Arc<MemorySections>) -> Rig {
    setup_jobs(name, sections, Arc::new(InlineJobs))
}

fn setup_jobs(name: &str, sections: Arc<MemorySections>, jobs: Arc<dyn Jobs>) -> Rig {
    setup_seeded(name, sections, jobs, |_| {})
}

/// [`setup_jobs`] after `seed` filled the store folder, as families installed by an earlier run.
fn setup_seeded(name: &str, sections: Arc<MemorySections>, jobs: Arc<dyn Jobs>, seed: impl Fn(&Path)) -> Rig {
    let root = root(name);
    let system = root.join("usr/share/fonts");
    std::fs::create_dir_all(&system).unwrap();
    std::fs::write(system.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    let store_dir = root.join("store");
    std::fs::create_dir_all(&store_dir).unwrap();
    seed(&store_dir);
    let files = HashMap::from([
        (HACK.to_owned(), epaint_default_fonts::HACK_REGULAR.to_vec()),
        (UBUNTU.to_owned(), epaint_default_fonts::UBUNTU_LIGHT.to_vec()),
    ]);
    start(&root, Arc::new(FakeStore::new(store_dir, files)), sections, jobs)
}

/// The panel over the system under `root` and `store`, as at a start of the app.
fn start(root: &Path, store: Arc<FakeStore>, sections: Arc<MemorySections>, jobs: Arc<dyn Jobs>) -> Rig {
    let panel = FontsPanel::new(Options::new(catalog(root), store.clone(), Ok(index())));
    show(panel, store, host_with(sections, jobs))
}

/// The fonts installed under `root`, its store folder included.
fn catalog(root: &Path) -> Arc<Catalog> {
    let env = FontEnv { os: Os::Unix, root: root.to_owned(), font_store: Some(root.join("store")), ..FontEnv::default() };
    let catalog = Arc::new(Catalog::new(env).with_font_service(false));
    catalog.rescan();
    catalog
}

/// `panel` over `store`, shown to a window of `host`.
fn show(panel: FontsPanel, store: Arc<FakeStore>, host: Arc<Host>) -> Rig {
    let panel = Rc::new(RefCell::new(panel));
    let shown = Rc::clone(&panel);
    let mut fx = Fixture::new(move |ui| {
        FontsPanelView::new(&mut shown.borrow_mut()).show(ui);
    });
    let woken = Arc::new(Woken::default());
    let (counted, test) = (Arc::clone(&woken), std::thread::current().id());
    fx.ctx().set_repaint_observer(move |_| {
        if std::thread::current().id() != test {
            counted.wake();
        }
    });
    fx.in_room(Room::Window).host(host);
    fx.settle();
    Rig { fx, panel, store, woken }
}

impl Rig {
    fn named(&self, role: Role, name: &str) -> Target {
        self.fx
            .by_role(role)
            .into_iter()
            .find(|target| {
                craft::ui::testing::access::name(self.fx.tree(), target.node)
                    .is_some_and(|found| found == name || found.starts_with(&format!("{name},")))
            })
            .unwrap_or_else(|| panic!("no {role:?} named `{name}` on screen"))
    }

    /// Presses the notice action named `name`: a link beside the message, a button when the actions stack.
    fn click_notice_action(&mut self, name: &str) {
        let target = [Role::LINK, Role::BUTTON]
            .into_iter()
            .find_map(|role| {
                (self.fx.by_role(role).into_iter()).find(|target| craft::ui::testing::access::name(self.fx.tree(), target.node) == Some(name))
            })
            .unwrap_or_else(|| panic!("no notice action `{name}` on screen"));
        self.fx.click(&target);
        self.fx.settle();
    }

    /// Presses the control named `name`.
    fn click(&mut self, name: &str) {
        let target = self.fx.by_label(name).unwrap_or_else(|| panic!("no control `{name}` on screen"));
        self.fx.click(&target);
        self.fx.settle();
    }

    fn type_into(&mut self, name: &str, text: &str) {
        let target = self.fx.by_label(name).unwrap_or_else(|| panic!("no field `{name}` on screen"));
        self.fx.click(&target);
        self.fx.type_text(text);
        self.fx.settle();
    }

    fn key(&mut self, key: Key) {
        self.fx.key(key, Modifiers::NONE);
        self.fx.settle();
    }

    fn present(&self, text: &str) -> bool {
        self.fx.by_label(text).is_some() || self.fx.texts().iter().any(|painted| painted.text == text)
    }

    fn allow(&mut self) {
        self.panel.borrow_mut().set_downloads_allowed(true).unwrap();
        self.fx.settle();
    }

    fn has_installed(&self, family: &str) -> bool {
        self.panel.borrow().installed().iter().any(|f| f.name == family)
    }

    /// Opens the details of the card named `family` with a click.
    fn open(&mut self, family: &str) {
        let card = self.named(Role::LIST_ITEM, family);
        self.fx.click_at(Pos2::new(card.rect.left() + 4.0, card.rect.top() + 4.0));
        self.fx.settle();
        assert_eq!(self.panel.borrow().details_family().as_deref(), Some(family));
    }
}

#[test]
fn nothing_downloads_without_consent() {
    let mut rig = setup("consent");
    assert!(rig.present("Downloads are off"));
    rig.open("Hack");

    rig.click("Install all");
    assert!(rig.present("Download from Google Fonts?"));
    rig.click("Cancel");
    assert!(rig.store.calls().is_empty());
    assert!(!rig.panel.borrow().downloads_allowed());
    assert!(!rig.present("Download from Google Fonts?"));
    rig.key(Key::Escape);

    // Allowed from the note, a preview downloads without asking and installs nothing.
    rig.type_into("Search", "Hack");
    rig.click_notice_action("Allow downloads");
    assert!(rig.panel.borrow().downloads_allowed());
    assert!(!rig.present("Downloads are off"));
    rig.click("Preview");
    assert_eq!(rig.store.calls(), [Call::Download("Hack".into())]);
    assert!(!rig.has_installed("Hack"));
}

#[test]
fn host_settings_update_preserves_panel_state_and_persists() {
    let sections = Arc::new(MemorySections::default());
    let host = host_with(sections.clone(), Arc::new(InlineJobs));
    let mut rig = setup_with("host-settings-update", sections);
    rig.type_into("Search", "Hack");
    rig.open("Hack");
    let results = rig.panel.borrow().results();
    let mut settings = rig.panel.borrow().settings().clone();
    settings.hide_download_note = true;
    rig.panel.borrow_mut().set_settings(settings.clone());
    rig.fx.settle();
    {
        let panel = rig.panel.borrow();
        assert_eq!(panel.settings(), &settings);
        assert_eq!(panel.details_family().as_deref(), Some("Hack"));
        assert_eq!(panel.results(), results);
    }
    assert_eq!(host.setting::<FontsPanelSettings>(), settings);

    // The host can change the persisted section while the panel is hidden.
    let mut other = settings.clone();
    other.hide_download_note = false;
    host.set_setting(&other);
    rig.panel.borrow_mut().set_settings(settings.clone());
    rig.fx.settle();
    assert_eq!(host.setting::<FontsPanelSettings>(), settings);
}

#[test]
fn queued_installs_run_one_runner_in_request_order() {
    let deferred = Arc::new(Deferred::default());
    let mut rig = setup_jobs("queue", Arc::new(MemorySections::default()), deferred.clone());
    rig.allow();
    // Each card offers its own Install; a card whose job is queued shows progress instead, so the second press lands on
    // the next family.
    rig.click("Install");
    rig.click("Install");

    // A host-side settings update must preserve queued installs.
    let mut settings = rig.panel.borrow().settings().clone();
    settings.hide_download_note = true;
    rig.panel.borrow_mut().set_settings(settings);
    rig.fx.settle();

    // The cards' specimens load their faces through the same jobs; only the install runners count here.
    let mut spawned: Vec<Task> = std::mem::take(&mut *deferred.0.lock().unwrap_or_else(PoisonError::into_inner))
        .into_iter()
        .filter(|(name, _)| name != FACE_JOBS)
        .map(|(_, job)| job)
        .collect();
    assert_eq!(spawned.len(), 1, "one runner drains the queue");
    assert!(rig.store.calls().is_empty(), "nothing runs before the runner does");
    spawned.remove(0)();
    assert_eq!(rig.store.calls(), [Call::Install("Amiri".into()), Call::Install("Hack".into()), Call::MakeAvailable("Hack".into())]);
}

#[test]
fn an_install_keeps_the_panel_busy_from_its_request_until_its_runner_has_ended() {
    let deferred = Arc::new(Deferred::default());
    let mut rig = setup_jobs("busy", Arc::new(MemorySections::default()), deferred.clone());
    rig.allow();
    // The runners spawned so far, except the framework's face loads.
    let run_spawned = || {
        let spawned: Vec<Task> = std::mem::take(&mut *deferred.0.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .filter(|(name, _)| name != FACE_JOBS)
            .map(|(_, job)| job)
            .collect();
        let count = spawned.len();
        for runner in spawned {
            runner();
        }
        count
    };
    // The panel's own start-up work comes first.
    run_spawned();
    assert!(!rig.panel.borrow_mut().is_busy(), "nothing was asked for");
    rig.click("Install");
    assert!(rig.panel.borrow_mut().is_busy(), "the install waits for its runner");
    assert_eq!(run_spawned(), 1, "one runner drains the queue");
    // No pass of the panel has read the job's result yet, and the install is over all the same.
    assert!(!rig.panel.borrow_mut().is_busy(), "the install ended");
}

impl Rig {
    /// The names of the family cards on screen.
    fn cards(&self) -> Vec<String> {
        (self.fx.by_role(Role::LIST_ITEM).into_iter())
            .filter_map(|target| craft::ui::testing::access::name(self.fx.tree(), target.node).map(str::to_owned))
            .collect()
    }
}

/// With the keyboard on a card, Cmd/Ctrl+F puts it in the search field: typed text searches.
#[test]
fn find_puts_the_keyboard_in_the_search_field() {
    let mut rig = setup("find");
    let card = rig.named(Role::LIST_ITEM, "Hack");
    rig.fx.click_at(Pos2::new(card.rect.left() + 4.0, card.rect.top() + 4.0));
    rig.fx.settle();
    rig.fx.key(Key::F, Modifiers::COMMAND);
    rig.fx.settle();
    rig.fx.type_text("Ubuntu");
    rig.fx.settle();
    let cards = rig.cards();
    assert!(!cards.is_empty() && cards.iter().all(|name| !name.starts_with("Hack")), "the search keeps only Ubuntu: {cards:?}");
}

/// A press outside the details sheet closes it and reaches nothing below: the card under it does not open.
#[test]
fn a_press_outside_the_details_sheet_closes_it() {
    let mut rig = setup("outside");
    let other = rig.fx.by_role(Role::LIST_ITEM).into_iter().last().expect("a second card");
    rig.open("Hack");
    rig.fx.click_at(Pos2::new(other.rect.left() + 4.0, other.rect.bottom() - 4.0));
    rig.fx.settle();
    assert_eq!(rig.panel.borrow().details_family(), None, "the sheet closed and no other family opened");
}

#[test]
fn installs_are_copied_to_the_system_fonts_folder_unless_kept_in_craft_apps() {
    let mut rig = setup("os-copy");
    rig.allow();
    let conflict = Conflict { postscript: Some("Hack-Regular".into()), path: PathBuf::from("/fonts/Hack-Regular.ttf") };
    rig.store.refuse_next(vec![conflict]);
    rig.open("Hack");
    rig.click("Install all");
    assert_eq!(rig.store.calls(), [Call::Install("Hack".into()), Call::MakeAvailable("Hack".into())]);
    assert!(rig.has_installed("Hack"));
    assert!(rig.present("Not copied to your system's fonts folder: /fonts/Hack-Regular.ttf already has the font name Hack-Regular"));

    // The setting decides what Install does from now on; Hack stays as it is.
    rig.key(Key::Escape);
    // The switch is the filter column's last, below the filters it shares with the library.
    let column = rig.fx.by_label("Monospaced").expect("the filter column shows").center();
    rig.fx.frame(vec![Event::PointerMoved(column)]).frame(vec![craft::ui::testing::pointer::wheel(-100_000.0)]).settle();
    rig.click("Keep fonts in Craft apps only");
    assert!(rig.store.craft_apps_only());
    assert_eq!(rig.store.calls().len(), 2);
    rig.open("Hack");
    rig.click("Remove all");
    rig.click("Install all");
    assert_eq!(rig.store.calls()[2..], [Call::Remove("Hack".into()), Call::Install("Hack".into())]);
    assert!(rig.present("Kept in Craft apps only"));

    // The details switch copies it after all.
    rig.click("Make available to all apps");
    assert_eq!(rig.store.calls().last(), Some(&Call::MakeAvailable("Hack".into())));
    assert!(rig.present("Available to all apps"));
}

#[test]
fn each_family_keeps_its_system_fonts_choice_across_starts() {
    // Ubuntu, installed by an earlier run with no choice recorded, follows the default.
    let seed = |dir: &Path| {
        std::fs::create_dir_all(dir.join("Ubuntu")).unwrap();
        std::fs::write(dir.join("Ubuntu/Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    };
    let mut rig = setup_seeded("os-choice", Arc::new(MemorySections::default()), Arc::new(InlineJobs), seed);
    assert_eq!(rig.store.calls(), [Call::MakeAvailable("Ubuntu".into())]);

    rig.allow();
    rig.open("Hack");
    rig.click("More install all options");
    rig.click("Install for Craft apps only");
    assert_eq!(rig.store.calls()[1..], [Call::Install("Hack".into())]);
    assert!(rig.present("Kept in Craft apps only"));

    // The next start copies neither: Hack is kept in Craft apps, Ubuntu is there already.
    let root = std::env::temp_dir().join("fontcraft-panel").join("os-choice");
    let again = start(&root, rig.store.clone(), Arc::new(MemorySections::default()), Arc::new(InlineJobs));
    assert_eq!(again.store.calls().len(), 2);
}

#[test]
fn a_panel_that_does_not_share_at_start_copies_nothing_until_asked() {
    // Ubuntu, installed by an earlier run with no copy in the system's fonts folder: where the store
    // travels with the app, the system on this computer has none of its files.
    let root = root("os-no-start-copy");
    let store_dir = root.join("store");
    std::fs::create_dir_all(store_dir.join("Ubuntu")).unwrap();
    std::fs::write(store_dir.join("Ubuntu/Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    let store = Arc::new(FakeStore::new(store_dir, HashMap::new()));
    let mut panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(index())));
    panel.share_at_start(false);
    let mut rig = show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)));
    assert!(rig.store.calls().is_empty(), "nothing is copied at start");

    rig.open("Ubuntu");
    rig.click("Make available to all apps");
    assert_eq!(rig.store.calls(), [Call::MakeAvailable("Ubuntu".into())]);
}

/// A single click on a card's name area opens its details; a click on its Install control does only its own thing.
#[test]
fn a_single_click_on_a_card_opens_its_details() {
    let mut rig = setup("card-click");
    rig.allow();
    rig.type_into("Search", "Hack");
    rig.click("Install");
    assert_eq!(rig.panel.borrow().details_family(), None, "a press on a card's control opens no details");
    let card = rig.named(Role::LIST_ITEM, "Hack");
    rig.fx.click_at(Pos2::new(card.rect.left() + 4.0, card.rect.top() + 4.0));
    rig.fx.settle();
    assert_eq!(rig.panel.borrow().details_family().as_deref(), Some("Hack"));
}

/// A card's Install menu installs for the choice picked, and the press on it opens no details.
#[test]
fn a_cards_install_menu_chooses_where_the_fonts_go() {
    let mut rig = setup("card-menu");
    rig.allow();
    rig.type_into("Search", "Hack");
    rig.click("More install options");
    rig.click("Install for Craft apps only");
    assert_eq!(rig.store.calls(), [Call::Install("Hack".into())]);
    assert_eq!(rig.panel.borrow().details_family(), None);
}

/// A preview service that answers every subset with the same small font, and logs what it answered. While held it
/// answers nothing, and a request cancelled meanwhile is logged as cancelled instead.
#[derive(Default)]
struct FakeService {
    answered: Mutex<Vec<String>>,
    cancelled: Mutex<Vec<String>>,
    /// Requests that reached the service, notified on `arrived` as each one does.
    started: Mutex<usize>,
    arrived: Condvar,
    held: AtomicBool,
    /// Answers sample subsets with HTTP 404, as for a sample text the service doesn't have.
    no_samples: AtomicBool,
    /// Answers every subset with HTTP 500.
    failing: AtomicBool,
    /// Answers the subsets of these families, by number, with HTTP 404.
    refused: Mutex<Vec<usize>>,
}

impl Fetch for FakeService {
    fn get(&self, url: &str, _: u64, cancel: &Cancel) -> Result<Vec<u8>, FetchError> {
        *self.started.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.arrived.notify_all();
        while self.held.load(Ordering::SeqCst) && !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
        if cancel.is_cancelled() {
            self.cancelled.lock().unwrap_or_else(PoisonError::into_inner).push(url.to_owned());
            return Err(FetchError::Cancelled);
        }
        self.answered.lock().unwrap_or_else(PoisonError::into_inner).push(url.to_owned());
        if self.no_samples.load(Ordering::SeqCst) && url.contains("/sample-") {
            return Err(FetchError::Failed("HTTP 404".into()));
        }
        let refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|n| url.contains(&format!("/{n:02x}")));
        if refused {
            return Err(FetchError::Failed("HTTP 404".into()));
        }
        if self.failing.load(Ordering::SeqCst) {
            return Err(FetchError::Failed("HTTP 500".into()));
        }
        Ok(include_bytes!("testdata/Tiny-glyf.woff2").to_vec())
    }
}

impl FakeService {
    /// The URLs answered since the last call.
    fn urls(&self) -> Vec<String> {
        std::mem::take(&mut *self.answered.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The requests that reached the service.
    fn started(&self) -> usize {
        *self.started.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until a request has reached the service.
    fn wait_started(&self) {
        let started = self.started.lock().unwrap_or_else(PoisonError::into_inner);
        let (started, _) = self.arrived.wait_timeout_while(started, HANG, |started| *started == 0).unwrap_or_else(PoisonError::into_inner);
        assert!(*started > 0, "the service was asked");
    }

    /// The numbers of the families whose `subset` the URLs of `answered` name: `sample`, `ascii`, or `u/` for typed
    /// characters.
    fn numbers(answered: &[String], subset: &str) -> Vec<usize> {
        let mut numbers: Vec<usize> = answered
            .iter()
            .filter_map(|url| url.split_once("/v1/faces/"))
            .filter(|(_, path)| path[64..].starts_with(&format!("/list/{subset}")))
            .map(|(_, path)| usize::from_str_radix(&path[..2], 16).unwrap())
            .collect();
        numbers.sort_unstable();
        numbers
    }
}

const SERVICE: &str = "http://127.0.0.1:9";
const SAMPLE: &str = "Sphinx of black quartz, judge my vow";

/// An index of `families` with `SAMPLE` as the sample text of Latin.
fn service_index(families: &str) -> Index {
    Index::from_json(service_json(families).as_bytes()).unwrap()
}

fn service_json(families: &str) -> String {
    format!(
        r#"{{"schema":1,"version":"1.2","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://cdn.jsdelivr.net/gh/google/fonts@45e3d5269e4a17d823f6d84470bc084dc5ae46f6/",
        "languages":[{{"id":"en_Latn","name":"English","script":"Latn","population":1}}],
        "scripts":[{{"id":"Latn","name":"Latin"}}],
        "samples":{{"Latn":{{"text":"{SAMPLE}","method":"udhr","language":"en_Latn"}}}},
        "families":[{families}]}}"#
    )
}

/// Sixty Latin families, `Family 01` to `Family 60`, whose one file's sha256 starts with the family's number in hex.
fn latin_index() -> Index {
    let families: Vec<String> = (1..=60)
        .map(|n| {
            format!(
                r#"{{"family":"Family {n:02}","categories":["SANS_SERIF"],"languages":[0],"scripts":["Latn"],"license":"OFL","sample_script":"Latn",
                "files":[{{"path":"ofl/family{n}/Family-Regular.ttf","size":1000,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}]}}"#,
                format!("{n:02x}").repeat(32)
            )
        })
        .collect();
    service_index(&families.join(","))
}

/// The panel over `index` with no installed fonts and previews from `service`, whose address is not set yet.
fn service_rig(name: &str, service: &Arc<FakeService>, index: Index) -> Rig {
    let root = root(name);
    std::fs::create_dir_all(root.join("store")).unwrap();
    let store = Arc::new(FakeStore::new(root.join("store"), HashMap::new()));
    let previews = Previews::new(store.clone()).with_fetcher(service.clone()).with_cache(None);
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(index))).with_previews(previews);
    show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)))
}

impl Rig {
    /// Sets the preview service and the previews setting, as a host's settings page does.
    fn set_previews(&mut self, on: bool) {
        self.store.set_preview_service(Some(SERVICE)).unwrap();
        self.store.set_previews_enabled(on).unwrap();
        self.panel.borrow_mut().reload_preview_settings();
        self.fx.settle();
    }

    /// Runs passes until the panel has fetched what it asks for and asks for nothing more. While a preview is on its
    /// way, the next pass waits for the repaint its worker asks for once the result is ready.
    fn load(&mut self) {
        let mut quiet = 0;
        for _ in 0..500 {
            let seen = self.woken.count();
            self.fx.frame(Vec::new());
            if self.panel.borrow().loading_previews() {
                quiet = 0;
                self.woken.wait_past(seen);
                continue;
            }
            quiet += 1;
            if quiet == 3 {
                return;
            }
        }
        panic!("previews kept loading");
    }

    /// Changes the library's view, which the panel follows.
    fn view(&mut self, change: impl FnOnce(&mut LibraryView)) {
        let mut view = self.panel.borrow().view.clone();
        change(&mut view);
        self.panel.borrow_mut().follow_view(&view);
        self.fx.settle();
    }

    /// Types `text` as the sample, waits for the pause and loads what it asks for.
    fn sample(&mut self, text: &str) {
        self.view(|view| view.sample = text.to_owned());
        self.fx.advance(1.0);
        self.load();
    }

    /// The numbers of the family cards on screen.
    fn numbers(&self) -> Vec<usize> {
        let numbers = self.cards().iter().filter_map(|name| name.strip_prefix("Family ")?.get(..2)?.parse().ok()).collect();
        sorted(numbers)
    }

    /// Scrolls the cards by `points`.
    fn scroll(&mut self, points: f32) {
        let cards = self.named(Role::LIST, "Families").center();
        self.fx.frame(vec![Event::PointerMoved(cards)]).frame(vec![craft::ui::testing::pointer::wheel(-points)]);
        for _ in 0..4 {
            self.fx.advance(0.5);
            self.fx.frame(Vec::new());
        }
        self.fx.settle();
    }
}

fn sorted(mut numbers: Vec<usize>) -> Vec<usize> {
    numbers.sort_unstable();
    numbers
}

/// The cards on screen and round them draw from the preview service without a click, and the typed text too; a card that
/// scrolls away is not asked for any more.
#[test]
fn previews_follow_the_screen_and_the_typed_text() {
    let service = Arc::new(FakeService::default());
    let mut rig = service_rig("previews", &service, latin_index());
    assert!(service.urls().is_empty(), "no service, no request");
    assert!(rig.present("Preview"), "the whole-family preview is offered");
    rig.set_previews(false);
    assert!(!rig.panel.borrow().loading_previews() && service.urls().is_empty(), "previews are off");

    rig.set_previews(true);
    rig.load();
    assert!(!rig.panel.borrow().downloads_allowed(), "installs are still not allowed");
    assert!(rig.present("Nothing is installed until you allow downloads."));
    assert!(!rig.present("Preview"), "no session download while the service previews");
    let shown = rig.numbers();
    let answered = service.urls();
    let samples = FakeService::numbers(&answered, "sample-");
    assert!(shown.len() > 1 && shown.len() < 20, "{shown:?}");
    assert!(shown.iter().all(|n| samples.contains(n)) && samples.len() > shown.len(), "the screen, then the rows below it: {samples:?}");
    assert!(samples.len() < 60, "not the whole catalogue: {samples:?}");
    assert_eq!(FakeService::numbers(&answered, "ascii"), shown, "ASCII for the screen");

    rig.sample("Hello, world");
    assert!(service.urls().is_empty(), "the ASCII subsets have typed ASCII");
    rig.sample("สวัสดี");
    assert_eq!(FakeService::numbers(&service.urls(), "u/"), shown, "one subset of the typed characters per row on screen");

    service.held.store(true, Ordering::SeqCst);
    rig.scroll(6.0 * 400.0);
    assert!(rig.panel.borrow().loading_previews());
    let passed = rig.numbers();
    // The first wheel goes to the end of the list as its unshown cards are estimated, the second to its end.
    rig.scroll(100_000.0);
    rig.scroll(100_000.0);
    service.held.store(false, Ordering::SeqCst);
    rig.load();
    let last = rig.numbers();
    assert!(passed[0] > shown[shown.len() - 1] && last[0] > passed[passed.len() - 1] && last.contains(&60), "{shown:?} {passed:?} {last:?}");
    let answered = FakeService::numbers(&service.urls(), "u/");
    assert!(!answered.is_empty() && answered.iter().all(|n| last.contains(n)), "rows that left were asked for: {answered:?} {last:?}");
}

/// A resize and a search that keep the cards on screen cancel nothing that is being fetched.
#[test]
fn a_resize_and_a_search_cancel_no_preview() {
    let service = Arc::new(FakeService::default());
    service.held.store(true, Ordering::SeqCst);
    let mut rig = service_rig("previews-kept", &service, latin_index());
    rig.set_previews(true);
    service.wait_started();
    let shown = rig.numbers();
    rig.fx.room(Room::Window.size() + Vec2::new(40.0, 120.0)).settle();
    rig.type_into("Search", "Family");
    service.held.store(false, Ordering::SeqCst);
    rig.load();
    assert!(shown.iter().all(|n| rig.numbers().contains(n)), "the cards stayed on screen: {shown:?} {:?}", rig.numbers());
    let cancelled = std::mem::take(&mut *service.cancelled.lock().unwrap_or_else(PoisonError::into_inner));
    assert!(cancelled.is_empty(), "{cancelled:?}");
    let samples = FakeService::numbers(&service.urls(), "sample-");
    assert!(shown.iter().all(|n| samples.contains(n)), "{shown:?} {samples:?}");
}

/// The service is not asked for the files of a source the user added, which offer the whole-family preview.
#[test]
fn a_family_of_an_added_source_is_not_asked_of_the_service() {
    let service = Arc::new(FakeService::default());
    let file = format!(
        r#"{{"path":"ofl/added/Added-Regular.ttf","size":1000,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}"#,
        "ef".repeat(32)
    );
    let family = format!(
        r#"{{"family":"Added","categories":["SANS_SERIF"],"languages":[0],"scripts":["Latn"],"license":"OFL","sample_script":"Latn","files":[{file}]}}"#
    );
    let index = Index::from_user_bytes(service_json(&family).as_bytes(), "https://fonts.example.org/index.json").unwrap();
    let mut rig = service_rig("previews-added", &service, index);
    rig.set_previews(true);
    rig.load();
    rig.sample("Hello, world");
    assert!(rig.present("Preview"), "the card offers the whole-family preview");
    rig.open("Added");
    rig.load();
    rig.named(Role::BUTTON, "Preview");
    assert_eq!(service.started(), 0, "{:?}", service.urls());
}

/// A sample the service has not (another text) is asked for as the sample's characters, once.
#[test]
fn a_sample_the_service_lacks_falls_back_to_its_characters_once() {
    let service = Arc::new(FakeService::default());
    service.no_samples.store(true, Ordering::SeqCst);
    let mut rig = service_rig("previews-404", &service, latin_index());
    rig.set_previews(true);
    rig.load();
    let shown = rig.numbers();
    assert_eq!(FakeService::numbers(&service.urls(), "u/"), shown, "one subset of the sample's characters per row on screen");
    rig.fx.advance(60.0);
    rig.load();
    assert!(FakeService::numbers(&service.urls(), "sample-").is_empty(), "the sample is not asked for again");
}

/// A family the service can't draw offers the whole-family preview, and the panel names the server that failed.
#[test]
fn a_failing_preview_service_is_named_and_previews_are_offered() {
    let service = Arc::new(FakeService::default());
    service.failing.store(true, Ordering::SeqCst);
    let mut rig = service_rig("previews-failing", &service, latin_index());
    rig.set_previews(true);
    rig.load();
    assert!(!service.urls().is_empty());
    assert!(rig.present("Font previews are unavailable"));
    assert!(rig.fx.texts().iter().any(|painted| painted.text.contains(SERVICE)), "the notice names the server");
    assert!(rig.present("Preview"), "the card offers the whole-family preview");
    rig.open("Family 01");
    // The sheet's is a button, a card's a link.
    rig.named(Role::BUTTON, "Preview");
}

/// One family: a variable upright file with three named instances, whose sha256 is `ab…`, and a static italic, `cd…`.
fn variable_index() -> Index {
    variable_index_of(&[("Thin", 100), ("Regular", 400), ("Bold", 700)])
}

/// [`variable_index`] with the variable file's named instances `named`, each a name and a weight.
fn variable_index_of(named: &[(&str, u32)]) -> Index {
    let file = |path: &str, sha: &str, style: &str, more: &str| {
        format!(r#"{{"path":"ofl/varia/{path}","size":1000,"sha256":"{}","style":"{style}","weight":400,"postscript":[],{more}}}"#, sha.repeat(32))
    };
    let instance = |name: &str, weight: u32| format!(r#"{{"name":"{name}","coordinates":{{"wght":{weight}}}}}"#);
    let instances = named.iter().map(|&(name, weight)| instance(name, weight)).collect::<Vec<_>>().join(",");
    let axes = format!(r#""axes":[{{"tag":"wght","min":100,"max":900}}],"instances":[{instances}],"list_instance":1"#);
    let files = [file("Varia[wght].ttf", "ab", "normal", &axes), file("Varia-Italic.ttf", "cd", "italic", r#""axes":[]"#)].join(",");
    service_index(&format!(
        r#"{{"family":"Varia","categories":["SANS_SERIF"],"languages":[0],"scripts":["Latn"],"license":"OFL","sample_script":"Latn","files":[{files}]}}"#
    ))
}

/// Every style of a variable file draws from one subset, whatever its axis sliders say.
#[test]
fn a_variable_family_draws_one_subset_at_every_axis_value() {
    let service = Arc::new(FakeService::default());
    let mut rig = service_rig("previews-variable", &service, variable_index());
    rig.set_previews(true);
    rig.load();
    service.urls();
    rig.open("Varia");
    rig.load();
    let urls = service.urls();
    let var: Vec<&String> = urls.iter().filter(|url| url.contains("/var/")).collect();
    assert!(var.len() == 1 && var[0].contains(&"ab".repeat(32)) && var[0].contains("/var/sample-"), "one subset for the variable file: {urls:?}");
    assert!(urls.iter().any(|url| url.contains(&"cd".repeat(32)) && url.contains("/list/sample-")), "the static italic's own: {urls:?}");
    for style in ["Thin", "Regular", "Bold", "Italic"] {
        assert!(rig.present(style), "no {style} row");
    }

    rig.fx.type_text("9");
    assert!(rig.present("400"), "no field of the sheet has the keyboard when it opens");
    let weight = rig.named(Role::SLIDER, "Weight");
    assert!(rig.present("400") && !rig.present("401"));
    rig.fx.access(AccessActionKind::Increment, &weight);
    rig.load();
    assert!(rig.present("401"), "the slider moved");
    assert!(service.urls().is_empty(), "the slider asked for another subset");
}

/// The styles of a font not installed are named as they are once it is: short names spelled out, but
/// for those that would then read alike.
#[test]
fn a_named_instance_of_a_font_not_installed_shows_as_it_does_once_installed() {
    for (at, (named, shown)) in [
        (&[("Th", 100), ("R", 400), ("Bd", 700)][..], ["Thin", "Regular", "Bold"]),
        (&[("Lt", 300), ("Bd", 700), ("Bold", 701)], ["Light", "Bd", "Bold"]),
        (&[("L", 300), ("R", 400), ("B", 700)], ["L", "R", "B"]),
    ]
    .into_iter()
    .enumerate()
    {
        let service = Arc::new(FakeService::default());
        let mut rig = service_rig(&format!("instance-names-{at}"), &service, variable_index_of(named));
        rig.set_previews(true);
        rig.load();
        rig.open("Varia");
        rig.load();
        for style in shown {
            assert!(rig.present(style), "no {style} row for {named:?}");
        }
    }
}

/// With downloads off, a family's NOTICE is offered in its sheet and not read until the user asks.
#[test]
fn a_notice_is_read_only_when_asked_while_downloads_are_off() {
    let file = format!(
        r#"{{"path":"apache/a/A-Regular.ttf","size":1000,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}"#,
        "aa".repeat(32)
    );
    let notice = format!(r#"{{"path":"apache/a/NOTICE","size":10,"sha256":"{}"}}"#, "bb".repeat(32));
    let family = format!(
        r#"{{"family":"Noticed","categories":["SANS_SERIF"],"languages":[0],"scripts":["Latn"],"license":"APACHE2","notice_file":{notice},"files":[{file}]}}"#
    );
    let root = root("notice");
    let files = HashMap::from([("apache/a/NOTICE".to_owned(), b"Copyright Noticed".to_vec())]);
    let store = Arc::new(FakeStore::new(root.join("store"), files));
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(service_index(&family))));
    let mut rig = show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)));
    rig.open("Noticed");
    assert!(!rig.panel.borrow().downloads_allowed());
    rig.named(Role::BUTTON, "Show notice");
    assert!(!rig.present("Copyright Noticed"), "the text is not read");
    assert!(!rig.present("Retry"), "nor was a read refused");

    rig.allow();
    assert!(rig.fx.texts().iter().any(|painted| painted.text.contains("Copyright Noticed")), "read once downloads are allowed");
}

/// The preview service leaves out of a subset what the font lacks (its test font has the A and no B): the card and the
/// style's row say so, unless the marks are off. A family's own sample is never judged.
#[test]
fn a_font_not_installed_says_which_typed_characters_it_lacks() {
    let service = Arc::new(FakeService::default());
    let mut rig = service_rig("missing-characters", &service, latin_index());
    rig.set_previews(true);
    rig.load();
    let says = |rig: &Rig| rig.cards().iter().filter(|name| name.contains("Missing")).count();
    assert_eq!(says(&rig), 0, "no text is typed");
    rig.sample("A");
    assert_eq!(says(&rig), 0, "the font has it: {:?}", rig.cards());
    rig.sample("AB");
    assert!(rig.cards().iter().all(|name| name.contains("Missing 1 character")), "{:?}", rig.cards());

    rig.open("Family 01");
    rig.load();
    assert!(rig.present("Family 01 Regular: AB · Missing 1 character"), "the sheet's row says so");
    rig.key(Key::Escape);

    rig.view(|view| view.mark_missing = false);
    assert_eq!(says(&rig), 0, "the marks are off");
}

/// "Only fonts with every character" takes out the families whose preview shows they lack one, and says how many it
/// could not look at.
#[test]
fn only_fonts_with_every_character_leaves_out_what_the_previews_show_to_lack_one() {
    let service = Arc::new(FakeService::default());
    *service.refused.lock().unwrap() = vec![2];
    let mut rig = service_rig("every-character", &service, latin_index());
    rig.set_previews(true);
    rig.view(|view| view.filters.every_char = true);
    rig.sample("A");
    assert_eq!(rig.panel.borrow().results().len(), 60, "every family has the A, or may");
    rig.sample("AB");
    assert_eq!(rig.panel.borrow().results(), ["Family 02"], "the one the service has no preview of may have both");
    assert!(rig.present("1 family · 1 not checked yet"), "{:?}", rig.fx.texts().iter().map(|t| t.text.clone()).collect::<Vec<_>>());
    rig.view(|view| view.filters.every_char = false);
    assert_eq!(rig.panel.borrow().results().len(), 60);
}

/// With right-to-left samples an Arabic family shows its own sentence, so the typed text it lacks a character of takes
/// it out no more.
#[test]
fn a_family_that_shows_its_own_right_to_left_sentence_is_not_judged_by_the_typed_text() {
    let family = |name: &str, script: &str, n: &str| {
        format!(
            r#"{{"family":"{name}","categories":["SANS_SERIF"],"languages":[0],"scripts":["{script}"],"license":"OFL","files":[{{"path":"ofl/{n}/{n}-Regular.ttf","size":1000,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}]}}"#,
            n.repeat(32)
        )
    };
    let service = Arc::new(FakeService::default());
    let index = service_index(&[family("Arabic One", "Arab", "0a"), family("Latin One", "Latn", "0b")].join(","));
    let mut rig = service_rig("rtl-own-sample", &service, index);
    rig.set_previews(true);
    rig.view(|view| view.filters.every_char = true);
    rig.sample("AB");
    assert!(rig.panel.borrow().results().is_empty(), "both lack the B: {:?}", rig.panel.borrow().results());
    rig.view(|view| view.rtl = true);
    rig.load();
    assert_eq!(rig.panel.borrow().results(), ["Arabic One"]);
    assert_eq!(rig.panel.borrow().unchecked(), 0, "there is nothing to check");
}

/// A font of the system that only shares its name with one of the index can have other characters, so the index's font
/// says nothing about it.
#[test]
fn a_system_font_is_not_marked_by_what_the_font_of_its_name_online_lacks() {
    let service = Arc::new(FakeService::default());
    let root = root("system-namesake");
    let system = root.join("usr/share/fonts");
    std::fs::create_dir_all(&system).unwrap();
    std::fs::create_dir_all(root.join("store")).unwrap();
    std::fs::write(system.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    let store = Arc::new(FakeStore::new(root.join("store"), HashMap::new()));
    let previews = Previews::new(store.clone()).with_fetcher(service.clone()).with_cache(None);
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(index()))).with_previews(previews);
    let mut rig = show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)));
    rig.set_previews(true);
    rig.sample("AB");
    let says = |family: &str| rig.cards().iter().any(|name| name.starts_with(family) && name.contains("Missing"));
    assert!(says("Hack"), "{:?}", rig.cards());
    assert!(!says("Ubuntu"), "Ubuntu has the B: {:?}", rig.cards());

    // Nor does what was read of the index's font before the system got one of its name.
    std::fs::write(system.join("Hack-Regular.ttf"), epaint_default_fonts::HACK_REGULAR).unwrap();
    rig.panel.borrow().catalog.rescan();
    rig.view(|view| view.filters.every_char = true);
    rig.load();
    assert_eq!(rig.panel.borrow().results(), ["Hack", "Ubuntu"]);
}

/// The panel over `index` with previews from `service` and the system's fonts folder under the returned root, which
/// holds no font yet.
fn system_rig(name: &str, service: &Arc<FakeService>, index: Index) -> (Rig, PathBuf) {
    let root = root(name);
    let system = root.join("usr/share/fonts");
    std::fs::create_dir_all(&system).unwrap();
    std::fs::create_dir_all(root.join("store")).unwrap();
    let store = Arc::new(FakeStore::new(root.join("store"), HashMap::new()));
    let previews = Previews::new(store.clone()).with_fetcher(service.clone()).with_cache(None);
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(index))).with_previews(previews);
    (show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs))), system)
}

/// A font installed or removed leaves what the previews showed of the other families as it was: the families already
/// found to lack a character stay out of the list.
#[test]
fn a_font_installed_later_does_not_bring_back_the_families_found_to_lack_a_character() {
    let service = Arc::new(FakeService::default());
    // The previews of families 20 and up are refused, so they can't be checked and stay; the ones before them lack the B.
    *service.refused.lock().unwrap() = (20..=60).collect();
    let (mut rig, system) = system_rig("install-keeps-lacking", &service, latin_index());
    rig.set_previews(true);
    rig.view(|view| view.filters.every_char = true);
    rig.sample("AB");
    assert_eq!(rig.panel.borrow().results().len(), 41, "the 19 that lack the B left");

    // The next pass after another font appears still leaves them out.
    std::fs::write(system.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    rig.panel.borrow().catalog.rescan();
    rig.fx.frame(Vec::new());
    assert_eq!(rig.panel.borrow().results().len(), 41, "they don't come back until they are looked at again");
    rig.load();
    assert_eq!(rig.panel.borrow().results().len(), 41);
}

/// With right-to-left samples and no text typed, the language filtered by gives its own sentence where it reads right to
/// left, not the one of its script.
#[test]
fn a_right_to_left_language_shows_its_own_sentence_in_place_of_its_scripts() {
    let file = format!(
        r#"{{"path":"ofl/naskh/Naskh-Regular.ttf","size":1000,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}"#,
        "0a".repeat(32)
    );
    let family = format!(r#"{{"family":"Naskh","categories":["SANS_SERIF"],"languages":[0],"scripts":["Arab"],"license":"OFL","files":[{file}]}}"#);
    let json = format!(
        r#"{{"schema":1,"version":"1.2","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://cdn.jsdelivr.net/gh/google/fonts@45e3d5269e4a17d823f6d84470bc084dc5ae46f6/",
        "languages":[{{"id":"ur_Arab","name":"Urdu","script":"Arab","population":1}}],
        "scripts":[{{"id":"Arab","name":"Arabic"}}],
        "families":[{family}]}}"#
    );
    let service = Arc::new(FakeService::default());
    let mut rig = service_rig("rtl-language-sample", &service, Index::from_json(json.as_bytes()).unwrap());
    rig.view(|view| view.rtl = true);
    let shown = |rig: &Rig| {
        let panel = rig.panel.borrow();
        let index = panel.index().unwrap();
        panel.family_sample(&index, &index.families()[0])
    };
    assert_eq!(Some(shown(&rig).as_str()), samples::for_script("Arab"), "no language: the script's sentence");
    rig.panel.borrow_mut().query.language = Some(0);
    let urdu = samples::for_language("ur_Arab").unwrap();
    assert_eq!(shown(&rig), urdu);
    assert_ne!(Some(urdu), samples::for_script("Arab"), "the language has a sentence of its own");
    rig.view(|view| view.sample = "AB".to_owned());
    assert_eq!(Some(shown(&rig).as_str()), samples::for_script("Arab"), "typed text keeps its present path: the language isn't read");
}

/// A family installed only on the system draws from the system's font, so its sheet asks the preview service for no
/// subset of the index's files.
#[test]
fn the_details_of_a_family_installed_only_on_the_system_ask_for_no_previews() {
    let file = |n: &str| {
        format!(
            r#"{{"path":"ofl/ubuntu/Ubuntu-{n}.ttf","size":1000,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":[]}}"#,
            n.repeat(32)
        )
    };
    let family = format!(
        r#"{{"family":"Ubuntu","categories":["SANS_SERIF"],"languages":[0],"scripts":["Latn"],"license":"OFL","files":[{},{}]}}"#,
        file("0a"),
        file("0b")
    );
    let service = Arc::new(FakeService::default());
    let (mut rig, system) = system_rig("system-only-details", &service, service_index(&family));
    std::fs::write(system.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    rig.panel.borrow().catalog.rescan();
    rig.set_previews(true);
    rig.sample("AB");
    service.urls();
    rig.open("Ubuntu");
    rig.load();
    assert_eq!(service.urls(), Vec::<String>::new(), "nothing of the sheet is drawn from the service");
}

/// The library's filters narrow the catalogue by what the index says of its families, counted as the library counts.
#[test]
fn the_library_s_filters_narrow_the_catalogue() {
    let mut rig = setup("shared-filters");
    let results = |rig: &Rig| rig.panel.borrow().results();
    rig.view(|view| view.filters.categories = vec!["mono".to_owned()]);
    assert_eq!(results(&rig), ["Hack"]);
    assert_eq!(rig.panel.borrow().counts.category(craft_font_library::Category::Sans), 2, "a category counts what choosing it would show");
    rig.view(|view| {
        view.filters.categories.clear();
        view.filters.language = "Hani".to_owned();
    });
    assert_eq!(results(&rig), ["Noto Sans JP"], "Japanese writes with Han characters");
    rig.view(|view| {
        view.filters.language.clear();
        view.filters.looks = vec![LookRange { measure: Measure::Weight, from: 8, to: 8 }];
    });
    assert!(results(&rig).is_empty(), "every file is a Regular: {:?}", results(&rig));
    // A range the index has no figures for would hide every font, so it stays the library's own.
    rig.view(|view| view.filters.looks = vec![LookRange { measure: Measure::XHeight, from: 1, to: 1 }]);
    assert_eq!(results(&rig).len(), 4);
}

/// A host reads each source's families and sets the Source and Show filters, which the panel's controls show.
#[test]
fn a_host_sets_the_source_and_show_filters() {
    let mut rig = setup("host-filters");
    let counts = rig.panel.borrow().source_counts();
    let counted: Vec<_> = counts.iter().map(|c| (c.id.as_str(), c.name.as_str(), c.families, c.installed)).collect();
    assert_eq!(counted, [("google/fonts", "Google Fonts", 4, 1)]);

    rig.panel.borrow_mut().set_show_filter(ShowFilter::NotInstalled);
    rig.fx.settle();
    assert_eq!(rig.panel.borrow().results(), ["Amiri", "Hack", "Noto Sans JP"]);
    rig.panel.borrow_mut().set_source(Some("notofonts"));
    rig.fx.settle();
    assert!(rig.panel.borrow().results().is_empty());
    rig.click("Clear Filters");
    assert_eq!((rig.panel.borrow().source(), rig.panel.borrow().show_filter()), (None, ShowFilter::All));
    assert_eq!(rig.panel.borrow().results().len(), 4);
    assert_eq!(rig.panel.borrow().source_counts(), counts, "the counts don't follow the filters");
}

/// The sample lookup recognizes both canonical `he` and legacy `iw` tags.
#[test]
fn samples_support_hebrew_and_legacy_iw() {
    let expected = Some("דג סקרן שט בים מאוכזב ולפתע מצא חברה");
    assert_eq!(samples::for_language("he_Hebr"), expected);
    assert_eq!(samples::for_language("iw_Hebr"), expected);
    assert_eq!(samples::for_language("iw-IL"), expected);
    assert_eq!(samples::for_script("hebr"), expected);

    let ctx = craft::egui::Context::default();
    install_interface_fonts(&ctx, "he", &[]);
}

/// Hack in Google Fonts and in Craft Fonts, with the same PostScript name in each.
fn two_source_index() -> Index {
    let file = format!(
        r#"{{"path":"{HACK}","size":{},"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":["Hack-Regular"]}}"#,
        epaint_default_fonts::HACK_REGULAR.len(),
        "0a".repeat(32)
    );
    let hack = format!(r#"{{"family":"Hack","categories":["MONOSPACE"],"languages":[],"scripts":["Latn"],"license":"OFL","files":[{file}]}}"#);
    let google = format!(
        r#"{{"schema":1,"version":"1.0","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://cdn.jsdelivr.net/gh/google/fonts@45e3d5269e4a17d823f6d84470bc084dc5ae46f6/","fallback_base_url":"https://raw.githubusercontent.com/google/fonts/45e3d5269e4a17d823f6d84470bc084dc5ae46f6/",
        "languages":[],"scripts":[{{"id":"Latn","name":"Latin"}}],"families":[{hack}]}}"#
    );
    let craft = format!(
        r#"{{"schema":1,"version":"1.3","source":"artcraft-fonts","source_info":{{"id":"artcraft-fonts","name":"Craft Fonts","file_urls":["https://fonts.example.org/{{path}}"]}},"commit":"{}",
        "languages":[],"scripts":[{{"id":"Latn","name":"Latin"}}],"families":[{hack}]}}"#,
        "0".repeat(40)
    );
    Index::merge([Index::from_json(google.as_bytes()).unwrap(), Index::from_json(craft.as_bytes()).unwrap()])
}

#[test]
fn a_family_installed_from_another_collection_with_the_same_postscript_names_is_named_and_can_be_shown() {
    let root = root("same-name");
    std::fs::create_dir_all(root.join("usr/share/fonts")).unwrap();
    // Google Fonts' Hack, installed in the store by an earlier run.
    let store_dir = root.join("store");
    std::fs::create_dir_all(store_dir.join("hack")).unwrap();
    std::fs::write(store_dir.join("hack/Hack-Regular.ttf"), epaint_default_fonts::HACK_REGULAR).unwrap();
    let index = two_source_index();
    assert_eq!(index.sources().len(), 2, "{:?}", index.problems());
    let at = |source: &str| index.families().iter().position(|f| f.source == source).unwrap();
    let (google, craft) = (at("google/fonts"), at("artcraft-fonts"));
    let store = Arc::new(FakeStore::new(store_dir, HashMap::new()));
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(index)));
    let mut rig = show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)));

    rig.panel.borrow_mut().detail = Some(Detail::Family(craft));
    rig.fx.settle();
    assert!(rig.present("Also installed from Google Fonts"));
    rig.click_notice_action("Show Hack from Google Fonts");
    assert_eq!(rig.panel.borrow().detail, Some(Detail::Family(google)));
    // Google Fonts' Hack is the one installed: its own sheet warns of nothing.
    assert!(!rig.present("Also installed from Google Fonts"));
}

#[test]
fn installing_a_family_installed_from_another_collection_asks_and_replace_leaves_one_installed() {
    let root = root("replace");
    std::fs::create_dir_all(root.join("usr/share/fonts")).unwrap();
    // Google Fonts' Hack, installed in the store by an earlier run.
    let store_dir = root.join("store");
    std::fs::create_dir_all(store_dir.join("hack")).unwrap();
    std::fs::write(store_dir.join("hack/Hack-Regular.ttf"), epaint_default_fonts::HACK_REGULAR).unwrap();
    let index = two_source_index();
    let craft = index.families().iter().position(|f| f.source == "artcraft-fonts").unwrap();
    let files = HashMap::from([(HACK.to_owned(), epaint_default_fonts::HACK_REGULAR.to_vec())]);
    let store = Arc::new(FakeStore::new(store_dir, files));
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(index)));
    let mut rig = show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)));
    rig.allow();
    let hack_faces = |rig: &Rig| rig.panel.borrow().installed().iter().filter(|f| f.name == "Hack").map(|f| f.faces.len()).sum::<usize>();
    assert_eq!(hack_faces(&rig), 1);

    // The Craft Fonts card isn't installed: it names where its name was installed from, and offers Install.
    assert!(rig.present("Installed from Google Fonts"), "the card names the other collection");
    rig.panel.borrow_mut().detail = Some(Detail::Family(craft));
    rig.fx.settle();
    assert!(rig.present("Installed from Google Fonts"), "the sheet names the other collection");

    rig.click("Install all");
    assert!(rig.present("Replace Hack?"));
    assert!(rig.present("Hack is already installed from Google Fonts. Replace it with the Craft Fonts version?"));
    rig.key(Key::Escape);
    assert!(!rig.present("Replace Hack?"), "Escape cancels");
    // The start-up copy of Google Fonts' Hack into the OS user font folder is all the store was asked to do.
    let installs_or_removals = |calls: Vec<Call>| calls.into_iter().filter(|c| matches!(c, Call::Install(_) | Call::Remove(_))).count();
    assert_eq!(installs_or_removals(rig.store.calls()), 0, "a cancelled replacement changes nothing: {:?}", rig.store.calls());

    rig.click("Install all");
    rig.click("Replace");
    let calls: Vec<Call> = rig.store.calls().into_iter().filter(|c| matches!(c, Call::Install(_) | Call::Remove(_))).collect();
    assert_eq!(calls, [Call::Remove("Hack".into()), Call::Install("Hack".into())], "the other collection's family goes first");
    rig.fx.settle();
    assert_eq!(hack_faces(&rig), 1, "one Hack is installed after the replacement");
}

/// One family, `name`, from Google Fonts, whose file is Hack's under the PostScript name Hack-Regular.
fn renamed_hack_index(name: &str) -> Index {
    let file = format!(
        r#"{{"path":"{HACK}","size":{},"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":["Hack-Regular"]}}"#,
        epaint_default_fonts::HACK_REGULAR.len(),
        "0a".repeat(32)
    );
    let json = format!(
        r#"{{"schema":1,"version":"1.0","source":"google/fonts","commit":"45e3d5269e4a17d823f6d84470bc084dc5ae46f6","base_url":"https://cdn.jsdelivr.net/gh/google/fonts@45e3d5269e4a17d823f6d84470bc084dc5ae46f6/","fallback_base_url":"https://raw.githubusercontent.com/google/fonts/45e3d5269e4a17d823f6d84470bc084dc5ae46f6/",
        "languages":[],"scripts":[{{"id":"Latn","name":"Latin"}}],
        "families":[{{"family":"{name}","categories":["MONOSPACE"],"languages":[],"scripts":["Latn"],"license":"OFL","files":[{file}]}}]}}"#
    );
    Index::from_json(json.as_bytes()).unwrap()
}

#[test]
fn installing_a_family_whose_postscript_name_a_system_font_has_is_refused() {
    let root = root("refuse-system");
    let system = root.join("usr/share/fonts");
    std::fs::create_dir_all(&system).unwrap();
    std::fs::write(system.join("Hack-Regular.ttf"), epaint_default_fonts::HACK_REGULAR).unwrap();
    let store_dir = root.join("store");
    std::fs::create_dir_all(&store_dir).unwrap();
    let files = HashMap::from([(HACK.to_owned(), epaint_default_fonts::HACK_REGULAR.to_vec())]);
    let store = Arc::new(FakeStore::new(store_dir, files));
    let panel = FontsPanel::new(Options::new(catalog(&root), store.clone(), Ok(renamed_hack_index("Mono Code"))));
    let mut rig = show(panel, store, host_with(Arc::new(MemorySections::default()), Arc::new(InlineJobs)));
    rig.allow();

    rig.click("Install");
    assert!(rig.present("Can't install Mono Code"));
    assert!(rig.present(
        "Hack is installed on this system outside the font store, so it can't be replaced from here. Remove it with your system's font tools, then install again."
    ));
    rig.click("OK");
    assert!(!rig.present("Can't install Mono Code"));
    assert!(rig.store.calls().is_empty(), "nothing is installed or removed");
}

/// A host with its own search field searches the catalogue from it, and the panel leaves its own field out.
#[test]
fn a_host_s_search_field_searches_the_catalogue_in_place_of_the_panel_s_own() {
    let mut rig = setup("host-search");
    assert!(rig.fx.by_label("Search").is_some(), "on its own the panel has its search field");
    let all = rig.panel.borrow().results();
    rig.panel.borrow_mut().search_from_host("Hack");
    rig.fx.settle();
    let found = rig.panel.borrow().results();
    assert!(!found.is_empty() && found.len() < all.len(), "the host's text searches the catalogue: {found:?} of {all:?}");
    assert!(rig.fx.by_label("Search").is_none(), "the panel leaves its own field out");
}

/// Installs for a document run while the panel doesn't show, reach every app though new fonts stay in the Craft apps,
/// and what fails is handed on once.
#[test]
fn a_documents_fonts_install_for_every_app_while_the_panel_is_not_shown() {
    use crate::library::documents::{Downloads, NotDownloaded, Reason, Wanted};
    let rig = setup("for-document");
    let ctx = rig.fx.ctx().clone();
    let mut panel = rig.panel.borrow_mut();
    let wanted = |family: &str| [Wanted { source: panel_source(), family: family.to_owned() }];
    rig.store.allow_downloads(false).unwrap();
    assert_eq!(panel.downloads_for_documents(), Downloads::Off);
    panel.install_for_document(&ctx, None, &wanted("Hack"), true);
    assert!(!rig.store.calls().iter().any(|call| matches!(call, Call::Install(_))), "downloads are off");
    assert_eq!(panel.take_document_failures(), [NotDownloaded { family: "Hack".into(), reason: Reason::Off }]);

    rig.store.allow_downloads(true).unwrap();
    rig.store.set_craft_apps_only(true).unwrap();
    assert_eq!(panel.downloads_for_documents(), Downloads::CraftApps);
    rig.store.fail_next("no connection");
    panel.install_for_document(&ctx, None, &wanted("Hack"), true);
    let failed = |panel: &mut FontsPanel| {
        let started = std::time::Instant::now();
        while panel.documents_wait() && started.elapsed() < HANG {
            let failed = panel.take_document_failures();
            if !failed.is_empty() {
                return failed;
            }
            std::thread::yield_now();
        }
        assert!(!panel.documents_wait(), "the install ended");
        panel.take_document_failures()
    };
    assert_eq!(failed(&mut panel), [NotDownloaded { family: "Hack".into(), reason: Reason::Failed("no connection".into()) }]);
    panel.install_for_document(&ctx, None, &wanted("Hack"), true);
    assert_eq!(failed(&mut panel), []);
    assert!(rig.store.calls().contains(&Call::MakeAvailable("Hack".into())));

    // Ubuntu is installed on the system: it can't be replaced.
    panel.install_for_document(&ctx, None, &wanted("Ubuntu"), true);
    assert_eq!(failed(&mut panel), [NotDownloaded { family: "Ubuntu".into(), reason: Reason::InTheWay }]);

    // The index may lose a family while the user is asked.
    panel.install_for_document(&ctx, None, &wanted("Gone Sans"), true);
    assert_eq!(failed(&mut panel), [NotDownloaded { family: "Gone Sans".into(), reason: Reason::Unlisted }]);
}

/// Another job of the family, such as its preview, doesn't stand in for the install, nor does its end count as the
/// install's.
#[test]
fn a_documents_font_installs_after_a_job_the_family_already_has() {
    use crate::library::documents::Wanted;
    let deferred = Arc::new(Deferred::default());
    let rig = setup("for-document-queue");
    let host = host_with(Arc::new(MemorySections::default()), deferred.clone());
    let ctx = rig.fx.ctx().clone();
    let mut panel = rig.panel.borrow_mut();
    panel.set_downloads_allowed(true).unwrap();
    let hack = index().families().iter().position(|family| family.family == "Hack").unwrap();
    panel.ask_unchecked(Some(&host), crate::remote::app::Pending::Preview(hack));
    let wanted = [Wanted { source: panel_source(), family: "Hack".to_owned() }];
    panel.install_for_document(&ctx, Some(&host), &wanted, true);
    let jobs = std::mem::take(&mut *deferred.0.lock().unwrap_or_else(PoisonError::into_inner));
    jobs.into_iter().for_each(|(_, job)| job());
    panel.take_document_failures();
    assert!(!panel.documents_wait());
    for call in [Call::Download("Hack".into()), Call::MakeAvailable("Hack".into())] {
        assert!(rig.store.calls().contains(&call), "{call:?} is not in {:?}", rig.store.calls());
    }
}

fn panel_source() -> String {
    index().families()[0].source.clone()
}
