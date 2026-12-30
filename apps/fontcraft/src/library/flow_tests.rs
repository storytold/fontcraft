//! The library in a headless window: a folder of two fonts, a new collection, one family added to
//! it the way the family menu adds it, the collection's view, and the collection activated
//! through its context menu's command.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft::behavior::press::MULTI_CLICK_TIME;
use craft::behavior::{DisplayOrder as _, Selection};
use craft::egui::{Key, Modifiers, Rect, vec2};
use craft::font_manager::store::{Installer, NoStore, SuiteStore};
use craft::font_manager::{Catalog, FontEnv};
use craft::font_store::Network;
use craft::host::{AppInfo, Files, Host, Picked, ScriptedFiles};
use craft::settings::{Location, SettingsStore, SharedSettings};
use craft::ui::contract::{CommandSet as _, Role};
use craft::ui::runtime::commands::{CommandState, FireSource};
use craft::ui::runtime::egui::access::NodeKey;
use craft::ui::runtime::env::{Env, RootEnv, WindowKey};
use craft::ui::runtime::frame;
use craft::ui::runtime::words::CommonWords;
use craft::ui::shell::{AppShell, WindowDialogs};
use craft::ui::testing::{Fixture, Room, pointer};
use craft_font_activation::ledger::BACKUP;
use craft_font_activation::{Fake, OsError};
use craft_font_library::{FamilyKey, Grouping, MarksStore, Standing, View};
use epaint_default_fonts::{EGUI_ICONS, HACK_REGULAR, NOTO_EMOJI_REGULAR, UBUNTU_LIGHT};
use skrifa::MetadataProvider as _;
use skrifa::raw::TableProvider as _;

use super::activation::{Setup, Target};
use super::commands::{Commands, LibraryCommand};
use super::marks_ui::{Edit, Mark, Request};
use super::{Action, Library, Place, Problem, compare, details, duplicates, layout, sidebar, view};
use crate::prefs::{DetailsTab, FeatureSample, Layout, Prefs, ScrollSpeed, TestLayout, VariableSample};
use crate::words::LibraryWords;

/// How long the library service may take to read the folder, and the activation worker to
/// handle a request.
const READ_WAIT: Duration = Duration::from_secs(20);

/// A folder of its own under the system's temporary folder, removed when dropped.
pub(crate) struct TempFolder(pub(crate) PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Shared = Rc<RefCell<Option<Library>>>;

/// The suite's look, in memory, as the window's settings write it.
type Look = Rc<RefCell<crate::look::SuiteLook>>;

/// The window the app shows over `library`: the sidebar beside the families, and the dialogs.
fn window(
    library: Shared,
    host: Arc<Host>,
    settings: SharedSettings<Prefs>,
    mut store: Arc<dyn Installer>,
    look: Look,
) -> impl FnMut(&mut craft::egui::Ui) + 'static {
    let language = crate::language::Language::new(Arc::new(crate::words::catalogs()), crate::language::AUTOMATIC);
    move |ui| {
        let mut held = library.borrow_mut();
        let Some(library) = held.as_mut() else { return };
        library.sync(true);
        let env = Env::of(ui);
        let words = env.words::<LibraryWords>().clone();
        let cancel = env.words::<CommonWords>().cancel.clone();
        let body_words = words.clone();
        let settings = &settings;
        AppShell::new(WindowKey::main())
            .body(move |ui, _, library: &mut Library| {
                super::toolbar::over_bottom_bar(
                    ui,
                    settings,
                    library,
                    |library| library,
                    |ui, library| {
                        library.release_held_details(ui.ctx());
                        let shown = library.fit_panes(ui);
                        layout::panes(
                            ui,
                            settings,
                            shown,
                            library,
                            sidebar::show,
                            |ui, library| {
                                view::notices(ui, library, &body_words);
                                if library.place == Place::Compare {
                                    compare::show(ui, library, &body_words);
                                } else {
                                    view::families(ui, library, &body_words);
                                }
                            },
                            details::show,
                        );
                    },
                );
            })
            .show(ui, library);
        library.save_view();
        library.announce_activation(ui.ctx(), &words, env.format());
        crate::settings::show(ui, library, settings, &mut look.borrow_mut(), &mut store, &language);
        WindowDialogs::of(ui.ctx(), &WindowKey::main()).with(|dialogs| library.act(&host, dialogs, &words, &cancel, env.format()));
    }
}

/// Whether `name` is on screen: a control's accessible name, or painted text.
fn on_screen(fx: &Fixture, name: &str) -> bool {
    fx.by_label(name).is_some() || fx.texts().iter().any(|painted| painted.text == name)
}

/// The painted texts, for a failure's message.
fn seen(fx: &Fixture) -> Vec<String> {
    fx.texts().iter().map(|painted| painted.text.clone()).collect()
}

/// A temporary folder named for this process and `what`, empty.
pub(crate) fn temp_folder(what: &str) -> TempFolder {
    let folder = TempFolder(std::env::temp_dir().join(format!("fontcraft-{what}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&folder.0);
    std::fs::create_dir_all(&folder.0).expect("the folder is made");
    folder
}

/// A folder of two fonts, Hack and Ubuntu, and a library of it in a headless window, activating
/// through `fake` with its ledger in `ledger`.
pub(super) fn open_library(fonts: &TempFolder, ledger: &TempFolder, fake: &Arc<Fake>) -> (Fixture, Shared) {
    open_library_over(fonts, ledger, fake, Vec::new())
}

/// [`open_library`] with the font files `installed` on the system.
fn open_library_over(fonts: &TempFolder, ledger: &TempFolder, fake: &Arc<Fake>, installed: Vec<PathBuf>) -> (Fixture, Shared) {
    open_library_with(fonts, ledger, fake, installed, settings())
}

/// Settings kept in memory alone.
fn settings() -> SharedSettings<Prefs> {
    SharedSettings::new(SettingsStore::<Prefs>::open(Location::Memory).0)
}

/// [`open_library_over`] with the app's settings in `settings`.
fn open_library_with(
    fonts: &TempFolder,
    ledger: &TempFolder,
    fake: &Arc<Fake>,
    installed: Vec<PathBuf>,
    settings: SharedSettings<Prefs>,
) -> (Fixture, Shared) {
    open_library_in(fonts, ledger, fake, installed, settings, Arc::new(NoStore))
}

/// [`open_library_with`] over the font `store`.
fn open_library_in(
    fonts: &TempFolder,
    ledger: &TempFolder,
    fake: &Arc<Fake>,
    installed: Vec<PathBuf>,
    settings: SharedSettings<Prefs>,
    store: Arc<dyn Installer>,
) -> (Fixture, Shared) {
    open_library_on(fonts, ledger, fake, installed, settings, store, None)
}

/// [`open_library_in`] with the host's file pickers answered by `files`.
fn open_library_on(
    fonts: &TempFolder,
    ledger: &TempFolder,
    fake: &Arc<Fake>,
    installed: Vec<PathBuf>,
    settings: SharedSettings<Prefs>,
    store: Arc<dyn Installer>,
    files: Option<Arc<dyn Files>>,
) -> (Fixture, Shared) {
    let (fx, shared, _) = open_library_looking(fonts, ledger, fake, installed, settings, store, files);
    (fx, shared)
}

/// [`open_library_on`], with the suite's look the window's settings write.
fn open_library_looking(
    fonts: &TempFolder,
    ledger: &TempFolder,
    fake: &Arc<Fake>,
    installed: Vec<PathBuf>,
    settings: SharedSettings<Prefs>,
    store: Arc<dyn Installer>,
    files: Option<Arc<dyn Files>>,
) -> (Fixture, Shared, Look) {
    let look = Rc::new(RefCell::new(crate::look::SuiteLook::memory()));
    std::fs::write(fonts.0.join("Hack-Regular.ttf"), HACK_REGULAR).expect("a font is written");
    std::fs::write(fonts.0.join("Ubuntu-Light.ttf"), UBUNTU_LIGHT).expect("a font is written");
    // A test may have put more fonts in the folder; each is a family of its own.
    let fonts_in = std::fs::read_dir(&fonts.0).map_or(2, Iterator::count);
    let mut marks = MarksStore::in_memory();
    marks.add_folder(&fonts.0).expect("the folder is added");
    let mut builder = Host::builder(AppInfo { id: "flow-test", name: "Flow test", version: "0" });
    if let Some(files) = files {
        builder = builder.files(files);
    }
    let host = Arc::new(builder.build());
    let shared: Shared = Rc::new(RefCell::new(None));
    let mut fx = Fixture::new(window(Rc::clone(&shared), Arc::clone(&host), settings.clone(), store, Rc::clone(&look)));
    fx.in_room(Room::Window).host(Arc::clone(&host));
    let setup = Setup::with_installed(Box::new(Arc::clone(fake)), ledger.0.clone(), installed);
    *shared.borrow_mut() = Some(Library::with_marks(fx.ctx(), "en", marks, None, setup, settings));
    // The library lists both families once the service has read the folder.
    let started = Instant::now();
    loop {
        fx.settle();
        let read = |library: &Library| library.snapshot.families.iter().filter(|f| f.in_library()).count() == fonts_in;
        if shared.borrow().as_ref().is_some_and(read) || started.elapsed() > READ_WAIT {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    fx.settle();
    (fx, shared, look)
}

/// The key of the family named `name`.
pub(super) fn family(library: &Library, name: &str) -> FamilyKey {
    library.snapshot.families.iter().find(|f| &*f.name == name).map(|f| f.key.clone()).expect("the family is listed")
}

fn names(library: &mut Library) -> Vec<String> {
    let families = library.families();
    (0..families.len()).filter_map(|at| families.family(at).map(|f| f.name.to_string())).collect()
}

#[test]
fn a_family_added_to_a_new_collection_is_all_its_view_lists() {
    let (fonts, ledger) = (temp_folder("flow"), temp_folder("flow-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let mut listed = names(shared.borrow_mut().as_mut().expect("the library is open"));
    listed.sort();
    assert_eq!(listed, ["Hack", "Ubuntu"]);
    assert!(on_screen(&fx, "Hack") && on_screen(&fx, "Ubuntu"), "both families are on screen: {:?}", seen(&fx));

    // New Collection, then the family menu's Add to Collection for Hack.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewCollection, FireSource::Menu);
    fx.settle();
    fx.key(Key::Enter, Modifiers::NONE).settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let collection = library.marks.data().collections.first().map(|c| c.id).expect("the collection is made");
        let hack = library.snapshot.families.iter().find(|f| &*f.name == "Hack").map(|f| f.key.clone()).expect("Hack is listed");
        let faces = view::faces_of(&library.snapshot, &[hack]);
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(collection), faces))));
    }
    fx.settle();

    // A family that the next view won't list is selected.
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let ubuntu = library.snapshot.families.iter().find(|f| &*f.name == "Ubuntu").map(|f| f.key.clone()).expect("Ubuntu is listed");
        library.selection = Selection::single(ubuntu);
    }
    fx.settle();

    // Picking the collection in the sidebar lists Hack alone.
    let name = shared.borrow().as_ref().and_then(|l| l.marks.data().collections.first().map(|c| c.name.clone())).expect("named");
    let row = {
        let tree = fx.tree();
        // The button that makes the next collection has the name a new collection is given.
        let row = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some(name.as_str()) && tree.role_of(key) != Some(Role::BUTTON));
        row.and_then(|key| fx.target(key)).expect("the collection is in the sidebar")
    };
    fx.click(&row).settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert!(matches!(library.place, Place::Library(View::Collection(_))), "the collection is shown: {:?}", library.place);
    assert_eq!(names(library), ["Hack"]);
    assert!(library.selection.items.is_empty(), "the selection holds only shown families: {:?}", library.selection.items);
    assert_eq!(library.shown, (1, 0));
    drop(held);
    fx.settle();
    assert!(on_screen(&fx, "Hack") && !on_screen(&fx, "Ubuntu"), "only the collection's family is on screen: {:?}", seen(&fx));
}

#[test]
fn dragging_the_sidebar_s_divider_saves_its_width_and_a_new_window_opens_at_it() {
    let (fonts, ledger) = (temp_folder("resize"), temp_folder("resize-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, _shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    let sidebar_width = |fx: &Fixture| fx.by_label("Library sidebar").expect("the sidebar is named").rect.width();
    let before = sidebar_width(&fx);
    assert_eq!(prefs.lock().get().sidebar.width, None, "the sidebar starts at the theme's width");

    let divider = fx.by_label("Resize sidebar").expect("the divider is named");
    fx.drag(&divider, vec2(60.0, 0.0)).settle();
    let after = sidebar_width(&fx);
    assert!((after - before - 60.0).abs() < 2.0, "the sidebar follows the drag: {before} to {after}");
    let saved = prefs.lock().get().sidebar.width.expect("the width is saved");
    assert!((saved - after).abs() < 2.0, "the saved width is the shown one: {saved}, {after}");

    let (fx, _shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    assert!((sidebar_width(&fx) - saved).abs() < 2.0, "a new window opens the sidebar at the saved width");
}

#[test]
fn hiding_the_sidebar_by_its_command_keeps_the_selection_and_a_new_window_opens_without_it() {
    let (fonts, ledger) = (temp_folder("hide-sidebar"), temp_folder("hide-sidebar-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    let hack = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.selection = Selection::single(hack.clone());
        hack
    };
    fx.settle();
    let families_width = |fx: &Fixture| fx.by_label("Font families").expect("the families are named").rect.width();
    assert!(fx.by_label("Library sidebar").is_some(), "the sidebar starts shown");
    let before = families_width(&fx);

    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ToggleSidebar, FireSource::Key);
    fx.settle();
    assert!(fx.by_label("Library sidebar").is_none(), "the sidebar is hidden");
    assert!(families_width(&fx) > before, "the families take the sidebar's room");
    assert_eq!(shared.borrow().as_ref().expect("open").selection.items, [hack], "the family stays selected");
    assert!(!prefs.lock().get().sidebar.shown, "the choice is in the settings");

    let (fx, _shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    assert!(fx.by_label("Library sidebar").is_none(), "a new window opens without the sidebar");
}

#[test]
fn activating_a_collection_from_its_menu_activates_its_families_alone() {
    let (fonts, ledger) = (temp_folder("activate"), temp_folder("activate-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let (hack, ubuntu) = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let (hack, ubuntu) = (family(library, "Hack"), family(library, "Ubuntu"));
        let collection = library.marks.create_collection("Posters", 0).expect("the collection is made");
        let faces = view::faces_of(&library.snapshot, std::slice::from_ref(&hack));
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(collection), faces))));
        assert_eq!(library.query_counts().active, 0, "nothing is active yet");
        (hack, ubuntu)
    };
    fx.settle();
    let active = |library: &Library, key: &FamilyKey| library.activation.index().of(&library.snapshot, key);
    // The collection's context menu runs Activate with the collection as its target.
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let collection = library.marks.data().collections.first().map(|c| c.id).expect("made");
        library.menu_target = Some(Target::View(View::Collection(collection)));
        library.run(fx.ctx(), LibraryCommand::Activate, FireSource::Menu);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack_now = active(library, &hack);
        assert!(hack_now.on() > 0 && hack_now.on() >= hack_now.activatable(), "every face of Hack is active: {hack_now:?}");
        assert!(!active(library, &ubuntu).is_active(), "Ubuntu, outside the collection, stays inactive");
        assert!(!fake.registered().is_empty(), "the system registered the file");
        assert_eq!(library.query_counts().active, 1, "the sidebar counts one active family");
        library.place = Place::Library(View::Active);
        assert_eq!(names(library), ["Hack"]);
        library.selection = Selection::single(hack.clone());
    }
    fx.settle();
    assert!(fx.by_label("Active in all apps").is_some(), "the details pane's switch says Hack is active: {:?}", seen(&fx));

    // Its command deactivates the selected family again.
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.run(fx.ctx(), LibraryCommand::ToggleActive, FireSource::Key);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert!(!active(library, &hack).is_active(), "Hack is inactive again");
    assert!(fake.registered().is_empty(), "nothing stays registered");
    assert_eq!(library.query_counts().active, 0);
}

#[test]
fn the_details_pane_shows_the_selected_family_s_styles_and_toggles_a_face() {
    let (fonts, ledger) = (temp_folder("styles"), temp_folder("styles-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let hack = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.selection = Selection::single(hack.clone());
        hack
    };
    fx.settle();
    let toggle = fx.by_label("Activate Regular").expect("the pane lists the family's face with its toggle, named for the style");
    fx.click(&toggle).settle();
    {
        let held = shared.borrow();
        assert!(held.as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    assert!(!fake.registered().is_empty(), "the system registered the file");
    assert!(fx.by_label("Deactivate Regular").is_some(), "the face's toggle turns to deactivate: {:?}", seen(&fx));

    let close = fx.by_label("Close Details").expect("the pane has a close button");
    fx.click(&close).settle();
    run_fired(&mut fx, &shared);
    assert!(fx.by_label("Deactivate Regular").is_none(), "the pane is closed");
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert!(!library.panes_shown().details);
    assert_eq!(library.selection.items, [hack], "the family stays selected");
}

/// Runs the library commands the window fired since the last call, as the app does with its
/// frame output, then lets the window settle.
pub(super) fn run_fired(fx: &mut Fixture, shared: &Shared) {
    let fired = frame::take_output(fx.ctx()).fired;
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        for fired in fired {
            if let Some(command) = LibraryCommand::from_ref(&fired.command) {
                library.run(fx.ctx(), command, fired.source);
            }
        }
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
}

#[test]
fn a_double_click_on_a_family_toggles_its_activation_and_leaves_the_keys_on_the_families_where_enter_keeps_it() {
    let (fonts, ledger) = (temp_folder("double-click"), temp_folder("double-click-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    // The tile's name starts with the family's and goes on with its description.
    let tile = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("Hack, ")));
        node.and_then(|node| fx.target(node)).expect("Hack's tile is on screen")
    };
    fx.press(&tile).release(&tile).press(&tile).release(&tile).settle();
    run_fired(&mut fx, &shared);
    assert!(!fake.registered().is_empty(), "the double click activated Hack");

    let pane = fx.by_label("Details").expect("the details pane shows the selected family").rect;
    let focus_in_pane = |fx: &Fixture| {
        let tree = fx.tree();
        fx.focused_stop().and_then(|(id, _)| tree.bounds_of(NodeKey::of(id))).is_some_and(|rect| pane.contains_rect(rect))
    };
    assert!(!focus_in_pane(&fx), "the keys stay on the families after the double click");
    fx.key(Key::Enter, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    assert!(!fake.registered().is_empty(), "Enter leaves Hack active");
}

#[test]
fn a_click_on_a_family_opens_the_details_pane_once_a_double_click_can_no_longer_follow() {
    let (fonts, ledger) = (temp_folder("click-details"), temp_folder("click-details-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let tile = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("Hack, ")));
        node.and_then(|node| fx.target(node)).expect("Hack's tile is on screen")
    };
    fx.click(&tile).settle();
    let details = |shared: &Shared| shared.borrow().as_ref().expect("open").panes_shown().details;
    assert!(!details(&shared), "the pane waits while a second click could follow");
    fx.advance(MULTI_CLICK_TIME).settle();
    assert!(details(&shared), "the pane opens on the clicked family");
    assert!(fake.registered().is_empty(), "one click activates nothing");
}

#[test]
fn after_a_click_on_a_family_the_arrows_move_through_the_families_and_enter_and_escape_cross_to_details() {
    let (fonts, ledger) = (temp_folder("family-keys"), temp_folder("family-keys-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let tile = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("Hack, ")));
        node.and_then(|node| fx.target(node)).expect("Hack's tile is on screen")
    };
    let on_list = |fx: &Fixture| fx.focused_stop().is_some_and(|(id, _)| id == view::families_id());
    let focus_in = |fx: &Fixture, area: craft::egui::Rect| {
        let tree = fx.tree();
        fx.focused_stop().and_then(|(id, _)| tree.bounds_of(NodeKey::of(id))).is_some_and(|rect| area.contains_rect(rect))
    };
    let lead = |shared: &Shared| shared.borrow().as_ref().and_then(Library::selection_lead);
    let (hack, ubuntu) = {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        (family(library, "Hack"), family(library, "Ubuntu"))
    };

    // The details pane opens once a double click can no longer follow.
    fx.click(&tile).advance(MULTI_CLICK_TIME).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(lead(&shared), Some(hack), "the click selects Hack");
    let pane = fx.by_label("Details").expect("the details pane shows").rect;
    assert!(on_list(&fx), "the click leaves the keys on the families");

    fx.key(Key::ArrowDown, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(lead(&shared), Some(ubuntu.clone()), "Down moves to the next family");
    assert_eq!(shared.borrow().as_ref().expect("open").selection.items, std::slice::from_ref(&ubuntu), "and selects it");
    assert!(on_list(&fx), "the keys stay on the families");

    fx.key(Key::Enter, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    assert!(focus_in(&fx, pane), "Enter takes the keys into the details pane");

    // Escape is Close Details' key; the window here has no keymap, so the command runs as the key
    // would fire it.
    let close = |fx: &mut Fixture| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::CloseDetails, FireSource::Key);
        fx.settle();
    };
    close(&mut fx);
    assert!(on_list(&fx), "Escape takes the keys back to the families");
    assert_eq!(lead(&shared), Some(ubuntu), "on the family they left");
    assert!(shared.borrow().as_ref().expect("open").panes_shown().details, "the details pane stays open");
    close(&mut fx);
    assert!(!shared.borrow().as_ref().expect("open").panes_shown().details, "Escape on the families closes the pane");
    assert!(on_list(&fx), "and the keys stay on the families");
}

/// `font` with one byte of its glyph data changed: a different face with the same names.
pub(crate) fn edited(font: &[u8]) -> Vec<u8> {
    edited_by(font, 1)
}

/// [`edited`], a different face for each `by`.
fn edited_by(font: &[u8], by: u8) -> Vec<u8> {
    with_table(font, b"glyf", |table| table[table.len() / 2] ^= by)
}

/// `Hack` under the name `name`, as long as its own.
fn hack_named(name: &str) -> Vec<u8> {
    let wide = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    assert_eq!(name.len(), 4, "the name takes the room of the font's own");
    with_table(HACK_REGULAR, b"name", |table| {
        for (from, to) in [(wide("Hack"), wide(name)), (b"Hack".to_vec(), name.as_bytes().to_vec())] {
            for at in 0..=table.len() - from.len() {
                if table[at..].starts_with(&from) {
                    table[at..at + to.len()].copy_from_slice(&to);
                }
            }
        }
    })
}

/// `font` with its table `tag` changed by `change`.
fn with_table(font: &[u8], tag: &[u8; 4], change: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut font = font.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == tag).expect("the table");
    let (offset, len) = (be32(&font, record + 8) as usize, be32(&font, record + 12) as usize);
    change(&mut font[offset..offset + len]);
    let mut table = font[offset..offset + len].to_vec();
    table.resize(len.next_multiple_of(4), 0);
    let sum = table.chunks(4).fold(0u32, |sum, w| sum.wrapping_add(be32(w, 0)));
    font[record + 4..record + 8].copy_from_slice(&sum.to_be_bytes());
    font
}

/// Activates Hack, whose name an installed font has, and waits until the decision dialog shows.
fn ask_about_hack(fx: &mut Fixture, shared: &Shared) {
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.change_activation(&Target::Families(vec![hack]), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    fx.settle();
    assert!(on_screen(fx, "Activate anyway"), "the decision dialog is open: {:?}", seen(fx));
}

#[test]
fn a_decision_answered_with_activate_anyway_activates_the_font() {
    let (fonts, ledger, system) = (temp_folder("decide"), temp_folder("decide-ledger"), temp_folder("decide-system"));
    std::fs::write(system.0.join("Hack-Regular.ttf"), edited(HACK_REGULAR)).expect("an installed font is written");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library_over(&fonts, &ledger, &fake, vec![system.0.join("Hack-Regular.ttf")]);
    ask_about_hack(&mut fx, &shared);
    let row = fx.by_label("Activate anyway").expect("the choice is offered");
    fx.click(&row).settle();
    let button = fx.by_label("Activate").expect("the dialog's button");
    fx.click(&button).settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the answer");
    assert!(!fake.registered().is_empty(), "the font is active beside the installed one");
}

#[test]
fn cancelling_a_decision_skips_every_font_in_it() {
    let (fonts, ledger, system) = (temp_folder("cancel"), temp_folder("cancel-ledger"), temp_folder("cancel-system"));
    std::fs::write(system.0.join("Hack-Regular.ttf"), edited(HACK_REGULAR)).expect("an installed font is written");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library_over(&fonts, &ledger, &fake, vec![system.0.join("Hack-Regular.ttf")]);
    ask_about_hack(&mut fx, &shared);
    fx.key(Key::Escape, Modifiers::NONE).settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the answer");
    library.sync(true);
    assert!(fake.registered().is_empty(), "nothing is active");
    assert!(library.activation.state().decision.is_none(), "the decision is closed");
}

/// The worker's question can give way to another between the pass that shows it and the user's answer,
/// which is no answer to the other one.
#[test]
fn cancelling_a_question_leaves_the_one_that_took_its_place_open() {
    let (fonts, ledger, system) = (temp_folder("replaced"), temp_folder("replaced-ledger"), temp_folder("replaced-system"));
    std::fs::write(system.0.join("Hack-Regular.ttf"), edited(HACK_REGULAR)).expect("an installed font is written");
    let (mut fx, shared) = open_library_over(&fonts, &ledger, &Arc::new(Fake::default()), vec![system.0.join("Hack-Regular.ttf")]);
    ask_about_hack(&mut fx, &shared);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.deactivate_all();
        let hack = family(library, "Hack");
        library.change_activation(&Target::Families(vec![hack]), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the requests");
    }
    fx.key(Key::Escape, Modifiers::NONE).settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the answer");
    }
    fx.settle();
    assert!(on_screen(&fx, "Activate anyway"), "the new question is asked: {:?}", seen(&fx));
}

/// A dismissed error stays away while the app only looks at the fonts again, and the same failure of
/// another request shows.
#[test]
fn a_dismissed_activation_error_shows_again_with_the_next_failure() {
    let (fonts, ledger) = (temp_folder("dismiss-error"), temp_folder("dismiss-error-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    activate_hack(&mut fx, &shared);
    // A folder in the place of the ledger's backup, so no change is saved.
    let _ = std::fs::remove_file(ledger.0.join(BACKUP));
    std::fs::create_dir(ledger.0.join(BACKUP)).expect("the folder is made");
    let run = |fx: &mut Fixture, ask: fn(&mut Library)| {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            ask(library);
            assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        }
        fx.settle();
    };
    let told = |fx: &Fixture| fx.texts().iter().any(|painted| painted.text.contains("couldn't be saved"));
    run(&mut fx, Library::deactivate_all);
    assert!(told(&fx), "{:?}", seen(&fx));
    let dismiss = fx.by_label("Dismiss").expect("the notice can be closed");
    fx.click(&dismiss).settle();
    assert!(!told(&fx), "closing takes the notice away");
    run(&mut fx, Library::rescan);
    assert!(!told(&fx), "nothing failed since");
    run(&mut fx, Library::deactivate_all);
    assert!(told(&fx), "another request failed: {:?}", seen(&fx));
}

/// Activates Hack and waits until the worker is done.
fn activate_hack(fx: &mut Fixture, shared: &Shared) {
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.change_activation(&Target::Families(vec![hack]), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
}

#[test]
fn removing_a_folder_says_how_many_active_fonts_it_deactivates_and_deactivates_them() {
    let (fonts, ledger) = (temp_folder("remove"), temp_folder("remove-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    activate_hack(&mut fx, &shared);
    assert!(!fake.registered().is_empty(), "Hack is active");
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks().data().folders.first().map(|f| f.id).expect("the folder is in the library");
        library.ask(Action::AskRemove(id));
    }
    fx.settle();
    fx.settle();
    let line = seen(&fx).into_iter().find(|text| text.contains("1 ") && text.contains("deactivated"));
    assert!(line.is_some(), "the prompt counts the active fonts: {:?}", seen(&fx));
    let confirm = fx.by_label("Remove").expect("the prompt's button");
    fx.click(&confirm).settle();
    fx.settle();
    assert!(shared.borrow().as_ref().expect("open").marks().data().folders.is_empty(), "the folder is removed");
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    assert!(fake.registered().is_empty(), "the folder's active fonts are deactivated");
}

#[test]
fn a_notice_names_an_offline_folder_that_holds_an_active_font_until_it_is_back() {
    let (fonts, ledger) = (temp_folder("offline"), temp_folder("offline-ledger"));
    let away = fonts.0.with_extension("away");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    activate_hack(&mut fx, &shared);
    let folder = fonts.0.display().to_string();
    let lines = |fx: &Fixture| fx.texts().iter().filter(|painted| painted.text.contains(&folder)).count();
    let rescan = |fx: &mut Fixture, until: &dyn Fn(&Library) -> bool| {
        shared.borrow().as_ref().expect("open").service.rescan();
        let started = Instant::now();
        loop {
            fx.settle();
            if until(shared.borrow().as_ref().expect("open")) || started.elapsed() > READ_WAIT {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let held = shared.borrow();
        assert!(held.as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker settles");
        drop(held);
        fx.settle();
        fx.settle();
    };
    assert_eq!(lines(&fx), 0, "no notice names the folder while it is there: {:?}", seen(&fx));

    std::fs::rename(&fonts.0, &away).expect("the folder goes away");
    rescan(&mut fx, &|library| !library.status().unavailable.is_empty());
    let offline = lines(&fx);
    assert!(offline >= 2, "both the folder notice and the active-font notice name it: {:?}", seen(&fx));

    std::fs::rename(&away, &fonts.0).expect("the folder is back");
    rescan(&mut fx, &|library| library.status().unavailable.is_empty());
    assert_eq!(lines(&fx), 0, "the notices go away: {:?}", seen(&fx));
}

#[test]
fn typing_in_the_test_tab_s_paragraph_edits_its_text_in_the_face_and_widens_its_line() {
    let (fonts, ledger) = (temp_folder("paragraph"), temp_folder("paragraph-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.settings.lock().update(|prefs| {
            prefs.details.tab = DetailsTab::Test;
            prefs.test.layout = TestLayout::Text;
            prefs.test.text = Some("i".to_owned());
        });
    }
    // The editor shows once the family's face has loaded.
    let started = Instant::now();
    let editor = loop {
        fx.settle();
        if let Some(editor) = fx.by_role(Role::MULTILINE_TEXT_INPUT).into_iter().next() {
            break editor;
        }
        assert!(started.elapsed() < READ_WAIT, "the paragraph shows: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    };
    let line_width = |fx: &Fixture| {
        let tree = fx.tree();
        let editor = fx.by_role(Role::MULTILINE_TEXT_INPUT).into_iter().next().expect("the paragraph stays");
        tree.children_of(editor.node).into_iter().filter_map(|run| tree.bounds_of(run)).map(|rect| rect.width()).fold(0.0, f32::max)
    };
    let before = line_width(&fx);
    fx.click(&editor).settle();
    fx.type_text("WW").settle();
    let saved = shared.borrow().as_ref().expect("open").settings.lock().get().test.text.clone();
    assert_eq!(saved.as_deref(), Some("iWW"), "the typed letters are saved after the text");
    assert!(line_width(&fx) > before, "the line grew with the letters: {before} before");
}

#[test]
fn compared_families_fill_the_comparison_up_to_the_limit_and_its_place_closes_onto_the_one_before() {
    let (fonts, ledger) = (temp_folder("compare"), temp_folder("compare-ledger"));
    std::fs::write(fonts.0.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let before = Place::Library(View::Folder(fonts.0.clone()));
    let names = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.place = before.clone();
        let listed = names(library);
        assert_eq!(listed.len(), 3, "the folder lists three families: {listed:?}");
        let keys = listed.iter().map(|name| family(library, name)).collect();
        library.selection = Selection::new(keys, None, None);
        listed
    };
    fx.settle();

    // Compare turns compare mode on with the three selected.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Compare, FireSource::Menu);
    fx.settle();
    {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert!(library.comparing());
        assert_eq!(library.compare.members().len(), 3);
    }

    // Three more fill it; a seventh is refused with a notice, and the six stay saved.
    let ghost = |name: &str| FamilyKey::of(name);
    let add = |fx: &mut Fixture, keys: Vec<FamilyKey>| {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.menu_target = Some(Target::Families(keys));
        library.run(fx.ctx(), LibraryCommand::CompareFamilies, FireSource::Menu);
    };
    add(&mut fx, vec![ghost("Fourth"), ghost("Fifth"), ghost("Sixth")]);
    fx.settle();
    add(&mut fx, vec![ghost("Seventh")]);
    fx.settle();
    {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert_eq!(library.compare.members().len(), compare::MOST);
        assert!(!library.compare.members().iter().any(|m| m.family == ghost("Seventh")), "the seventh is not added");
        assert_eq!(library.problem(), Some(&Problem::ComparisonFull));
        assert_eq!(library.settings.lock().get().compare.members.len(), compare::MOST);
    }

    // Show Comparison gives the comparison its own place and ends compare mode.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ShowComparison, FireSource::Menu);
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Compare);
    for name in &names {
        assert!(on_screen(&fx, name), "{name} is in the comparison: {:?}", seen(&fx));
    }

    // Escape closes the comparison onto the place shown before it, out of compare mode.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::CloseComparison, FireSource::Key);
    fx.settle();
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert_eq!(library.place, before);
    assert!(!library.comparing(), "compare mode ended with the comparison's own place");
}

/// The family list's tile whose accessible name starts with `name` and a comma.
fn family_tile(fx: &Fixture, name: &str) -> craft::ui::testing::Target {
    let tree = fx.tree();
    let list = tree.bounds_of(NodeKey::of(view::families_id())).expect("the families show");
    let prefix = format!("{name}, ");
    let node = tree.keys().into_iter().find(|&key| {
        tree.name_of(key).is_some_and(|named| named.starts_with(&prefix)) && tree.bounds_of(key).is_some_and(|rect| list.contains_rect(rect))
    });
    node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("{name}'s tile is in the list"))
}

/// The names of the tiles the comparison's sheet shows.
fn sheet_names(fx: &Fixture) -> Vec<String> {
    let tree = fx.tree();
    let Some(sheet) = tree.bounds_of(NodeKey::of(compare::members_id())) else { return Vec::new() };
    let inside = |key| tree.bounds_of(key).is_some_and(|rect| sheet.contains_rect(rect) && rect != sheet);
    tree.keys().into_iter().filter(|&key| inside(key)).filter_map(|key| tree.name_of(key).map(str::to_owned)).collect()
}

#[test]
fn in_compare_mode_clicks_put_families_in_the_comparison_beside_the_list_and_take_them_out_and_escape_leaves() {
    let (fonts, ledger) = (temp_folder("compare-mode"), temp_folder("compare-mode-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let (hack, ubuntu) = {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        (family(library, "Hack"), family(library, "Ubuntu"))
    };
    let members =
        |shared: &Shared| -> Vec<FamilyKey> { shared.borrow().as_ref().expect("open").compare.members().iter().map(|m| m.family.clone()).collect() };
    let on_list = |fx: &Fixture| fx.focused_stop().is_some_and(|(id, _)| id == view::families_id());

    // The toolbar's Compare button turns compare mode on; with nothing selected the comparison is empty.
    let toggle = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some("Compare") && tree.role_of(key) != Some(Role::MENU_ITEM));
        node.and_then(|node| fx.target(node)).expect("the toolbar has the Compare button")
    };
    fx.click(&toggle).settle();
    run_fired(&mut fx, &shared);
    assert!(shared.borrow().as_ref().expect("open").comparing(), "the button turns compare mode on");
    assert!(members(&shared).is_empty());

    fx.click(&family_tile(&fx, "Hack")).settle();
    run_fired(&mut fx, &shared);
    fx.click(&family_tile(&fx, "Ubuntu")).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(members(&shared), [hack.clone(), ubuntu.clone()], "each click adds its family");
    let sheet = sheet_names(&fx);
    for name in ["Hack, ", "Ubuntu, "] {
        assert!(sheet.iter().any(|shown| shown.starts_with(name)), "the pane beside the list shows {name}: {sheet:?}");
    }

    fx.click(&family_tile(&fx, "Hack")).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(members(&shared), std::slice::from_ref(&ubuntu), "a click on a member takes it out");
    assert!(fake.registered().is_empty(), "single clicks activate nothing");
    assert!(on_list(&fx), "the keys stay on the families");

    // Escape is Close Comparison's key; the window here has no keymap, so the command runs as the key
    // would fire it.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::CloseComparison, FireSource::Key);
    fx.settle();
    {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert!(!library.comparing(), "Escape leaves compare mode");
        assert!(!library.panes_shown().comparing, "the details pane shows the details again");
    }
    assert_eq!(members(&shared), [ubuntu], "the comparison stays");
    assert!(on_list(&fx), "and the keys stay on the families");
}

#[test]
fn compare_in_a_family_s_menu_turns_compare_mode_on_with_that_family() {
    let (fonts, ledger) = (temp_folder("compare-menu"), temp_folder("compare-menu-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let hack = family(shared.borrow().as_ref().expect("open"), "Hack");

    fx.advance(1.0);
    let at = family_tile(&fx, "Hack").center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let item = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some("Compare") && tree.role_of(key) == Some(Role::MENU_ITEM));
        node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("the family menu has Compare: {:?}", seen(&fx)))
    };
    fx.click(&item).settle();
    run_fired(&mut fx, &shared);
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert!(library.comparing(), "Compare turns compare mode on");
    assert_eq!(library.compare.members().iter().map(|m| &m.family).collect::<Vec<_>>(), [&hack], "with the family the menu was on");
}

/// The centre of the glyph grid's first cell, once the grid has stopped moving: the face's
/// characters arrive from a background thread and the details pane lays out again as it fills.
fn steady_glyph_cell(fx: &mut Fixture) -> craft::egui::Pos2 {
    settle_until(fx, |fx| fx.by_label("!, U+0021").is_some());
    let centre = |fx: &Fixture| {
        let cell = fx.by_label("!, U+0021").expect("the grid lists the face's characters by name and code point");
        fx.visible(&cell).expect("the grid's first row is in view").rect.center()
    };
    let mut last = centre(fx);
    let mut steady = 0;
    let started = Instant::now();
    while steady < 10 && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(20));
        fx.settle();
        let now = centre(fx);
        steady = if now == last { steady + 1 } else { 0 };
        last = now;
    }
    last
}

/// Settles `fx` until `done` or the read wait runs out.
fn settle_until(fx: &mut Fixture, done: impl Fn(&Fixture) -> bool) {
    let started = Instant::now();
    while !done(fx) && started.elapsed() < READ_WAIT {
        fx.settle();
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn double_clicking_a_glyph_copies_its_character_and_unencoded_glyphs_are_listed() {
    let (fonts, ledger) = (temp_folder("glyphs"), temp_folder("glyphs-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    let cell = steady_glyph_cell(&mut fx);

    // Each frame of a double click, keeping what any of them put on the clipboard.
    let mut copied = Vec::new();
    for events in
        [vec![pointer::moved(cell), pointer::press(cell)], vec![pointer::release(cell)], vec![pointer::press(cell)], vec![pointer::release(cell)]]
    {
        fx.frame(events);
        copied.extend(fx.copied().iter().cloned());
    }
    assert_eq!(copied, ["!"], "the double click copies the cell's character");

    // Hack has glyphs no character maps: they get a block of their own.
    let font = skrifa::FontRef::new(HACK_REGULAR).expect("a font");
    let mapped: std::collections::HashSet<u32> = font.charmap().mappings().map(|(_, id)| id.to_u32()).collect();
    let first = (0..u32::from(font.maxp().expect("maxp").num_glyphs())).find(|id| !mapped.contains(id)).expect("an unencoded glyph");
    let name = skrifa::GlyphNames::new(&font).get(skrifa::GlyphId::new(first)).expect("a name").as_str().to_owned();
    shared.borrow_mut().as_mut().expect("open").glyphs.block = super::glyphs::EXTRA.to_owned();
    let label = format!("{name}, glyph {first}");
    settle_until(&mut fx, |fx| fx.by_label(&label).is_some());
    assert!(fx.by_label(&label).is_some(), "the unencoded glyph is listed by its name and id: {:?}", seen(&fx));
}

/// A library of Hack and Ubuntu over a system with the egui icons font installed, once the installed family
/// is listed; returns its key.
fn open_over_installed(fonts: &TempFolder, ledger: &TempFolder, system: &TempFolder, fake: &Arc<Fake>) -> (Fixture, Shared, FamilyKey) {
    let installed = system.0.join("egui-icons.ttf");
    std::fs::write(&installed, EGUI_ICONS).expect("an installed font is written");
    let (mut fx, shared) = open_library_over(fonts, ledger, fake, vec![installed]);
    let started = Instant::now();
    let key = loop {
        fx.settle();
        let held = shared.borrow();
        let found =
            held.as_ref().and_then(|library| library.snapshot.families.iter().find(|f| f.installed_origin().is_some()).map(|f| f.key.clone()));
        if let Some(key) = found {
            break key;
        }
        assert!(started.elapsed() < READ_WAIT, "the installed family is listed");
        drop(held);
        std::thread::sleep(Duration::from_millis(50));
    };
    fx.settle();
    (fx, shared, key)
}

#[test]
fn activating_a_selection_with_an_installed_family_activates_only_the_library_s_fonts() {
    let (fonts, ledger, system) = (temp_folder("mixed"), temp_folder("mixed-ledger"), temp_folder("mixed-system"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let counts = library.query_counts();
        assert_eq!((counts.all, counts.installed, counts.library), (3, 1, 2), "All Fonts lists the installed family beside the library's");
        let mut selection = Selection::default();
        selection.items = library.snapshot.families.iter().map(|f| f.key.clone()).collect();
        library.selection = selection;
        library.run(fx.ctx(), LibraryCommand::Activate, FireSource::Key);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert!(!fake.registered().is_empty(), "the library's fonts are active");
    let system_path = system.0.display().to_string();
    assert!(!format!("{:?}", fake.calls()).contains(&system_path), "the system never hears of the installed file: {:?}", fake.calls());
    let installed = library.activation.index().of(&library.snapshot, &icons);
    assert!(installed.installed > 0 && installed.activatable() == 0, "the installed family stays installed: {installed:?}");
    assert_eq!(library.query_counts().active, 2, "the library's two families are active");
}

#[test]
fn the_activation_commands_are_off_and_say_why_where_they_have_nothing_to_act_on() {
    let (fonts, ledger, system) = (temp_folder("installed-only"), temp_folder("installed-only-ledger"), temp_folder("installed-only-system"));
    let fake = Arc::new(Fake::default());
    let (_fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &fake);
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let activate = |commands: &Commands| commands.states().get(&LibraryCommand::Activate.into()).cloned().expect("Activate has a state");

    let cases = [
        (Place::Library(View::All), Selection::single(icons), &words.installed_always),
        (Place::Library(View::All), Selection::default(), &words.activation_select_first),
        (Place::Catalogue { source: None }, Selection::default(), &words.activation_nothing_here),
    ];
    for (place, selection, why) in cases {
        (library.place, library.selection) = (place.clone(), selection);
        commands.update(library, &words);
        let off = CommandState::new().enabled(false).hint(why.as_str());
        assert_eq!(activate(&commands), off, "Activate is off and says why in {place:?}");
    }

    library.place = Place::Library(View::All);
    library.selection = Selection::single(family(library, "Hack"));
    commands.update(library, &words);
    assert!(activate(&commands).is_enabled(), "a library family can be activated");
}

#[test]
fn all_fonts_hides_symbol_fonts_and_counts_them_until_they_are_asked_for() {
    let (fonts, ledger, system) = (temp_folder("hidden"), temp_folder("hidden-ledger"), temp_folder("hidden-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        assert!(!library.families().keys().any(|key| *key == icons), "the icon font is hidden");
        assert_eq!(library.hidden, 1, "the status bar counts the hidden font");
    }

    shared.borrow_mut().as_mut().expect("open").view.show_non_text = true;
    fx.settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert!(library.families().keys().any(|key| *key == icons), "the icon font shows when asked for");
    assert_eq!(library.hidden, 0);
}

#[test]
fn a_view_with_nothing_to_list_says_that_it_hides_the_fonts_that_match() {
    let (fonts, ledger, system) = (temp_folder("empty-hidden"), temp_folder("empty-hidden-ledger"), temp_folder("empty-hidden-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    let name = {
        let held = shared.borrow();
        let families = &held.as_ref().expect("open").snapshot.families;
        families.iter().find(|family| family.key == icons).map(|family| family.name.to_string()).expect("the icon font is known")
    };
    let hidden = |fx: &Fixture| fx.texts().iter().any(|painted| painted.text.contains("hidden here"));
    let mut look = |search: String, sources: Vec<String>| {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.search = search;
            library.view.filters.sources = sources;
        }
        fx.settle();
        fx.settle();
        assert!(names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "nothing is listed");
        (hidden(&fx), seen(&fx))
    };
    let (told, texts) = look(format!("=\"{name}\""), Vec::new());
    assert!(told, "a search that finds only the hidden font: {texts:?}");
    let (told, texts) = look(String::new(), vec![crate::prefs::SOURCE_SYSTEM.to_owned()]);
    assert!(told, "filters that keep only the hidden font: {texts:?}");
    let (told, texts) = look("garamnd".to_owned(), Vec::new());
    assert!(!told, "a search that finds nothing at all: {texts:?}");
}

#[test]
fn an_empty_view_counts_the_fonts_it_hides_whatever_the_sample_text_is() {
    let (fonts, ledger, system) = (temp_folder("hidden-sample"), temp_folder("hidden-sample-ledger"), temp_folder("hidden-sample-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let name = library.snapshot.families.iter().find(|family| family.key == icons).map(|family| family.name.to_string());
        library.search = format!("=\"{}\"", name.expect("the icon font is known"));
        // The icon font has no kana.
        library.view.sample = "あ".to_owned();
    }
    fx.settle();
    fx.settle();
    assert!(names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "nothing is listed");
    assert!(fx.texts().iter().any(|painted| painted.text.contains("hidden here")), "the message names the hidden font: {:?}", seen(&fx));
}

/// The menu item named `name` of the menu open in `fx`.
fn menu_item(fx: &Fixture, name: &str) -> craft::ui::testing::Target {
    let tree = fx.tree();
    let node = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some(name) && tree.role_of(key) == Some(Role::MENU_ITEM));
    node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("the menu has {name}: {:?}", seen(fx)))
}

/// The sidebar row whose name starts with `start`, and its name.
pub(super) fn sidebar_row(fx: &Fixture, start: &str) -> Option<(craft::ui::testing::Target, String)> {
    let list = fx.by_label("Places")?;
    let tree = fx.tree();
    let key = tree.keys().into_iter().find(|&key| {
        tree.name_of(key).is_some_and(|name| name.starts_with(start)) && fx.target(key).is_some_and(|row| list.rect.contains_rect(row.rect))
    })?;
    Some((fx.target(key)?, tree.name_of(key)?.to_owned()))
}

/// Renames the sidebar row `row` through its menu's Rename to `name`.
fn rename_row(fx: &mut Fixture, row: &craft::ui::testing::Target, name: &str) {
    let at = row.center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let item = menu_item(fx, "Rename");
    fx.click(&item).settle();
    if name.is_empty() {
        fx.key(Key::Backspace, Modifiers::NONE);
    } else {
        fx.type_text(name);
    }
    fx.key(Key::Enter, Modifiers::NONE).settle();
}

#[test]
fn a_library_folder_shows_by_its_name_alone_and_renaming_it_shows_its_new_name_until_the_name_is_cleared() {
    let (fonts, ledger) = (temp_folder("rename-folder"), temp_folder("rename-folder-ledger"));
    let prefs = settings();
    let (mut fx, _shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let folder = sidebar::folder_name(&fonts.0);
    let (row, own) = sidebar_row(&fx, &folder).unwrap_or_else(|| panic!("the folder is in the sidebar: {:?}", seen(&fx)));
    assert_eq!(own, folder, "a folder no other shares a name with shows by its name alone, not where it is");

    rename_row(&mut fx, &row, "Client work");
    assert_eq!(prefs.lock().get().folders.names.get(&fonts.0).map(String::as_str), Some("Client work"), "the name is in the settings");
    let (row, _) = sidebar_row(&fx, "Client work").unwrap_or_else(|| panic!("the sidebar shows the new name: {:?}", seen(&fx)));
    assert!(sidebar_row(&fx, &folder).is_none(), "the folder's own label is gone");

    rename_row(&mut fx, &row, "");
    assert!(prefs.lock().get().folders.names.is_empty(), "an empty name is forgotten");
    let back = sidebar_row(&fx, &folder).map(|(_, name)| name);
    assert_eq!(back.as_deref(), Some(own.as_str()), "the folder shows its own label again");
}

#[test]
fn reset_shows_beside_the_features_list_while_a_feature_is_ticked_and_the_list_stays_put() {
    let (fonts, ledger) = (temp_folder("features"), temp_folder("features-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let set_tab = |tab| {
        let held = shared.borrow();
        held.as_ref().expect("open").settings.lock().update(|prefs| prefs.details.tab = tab);
    };
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
    }
    set_tab(DetailsTab::Features);
    widen_details(&mut fx, &shared);
    // The tab is in the pane once the face's tables have been read.
    let started = Instant::now();
    while fx.by_label("Fractions").is_none() {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Features tab lists the face's features: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(fx.by_label("Reset to defaults").is_none(), "nothing to reset before a tick");
    // Where the card's title, its help line and a row stand.
    let places = |fx: &Fixture| {
        let at = |pick: &dyn Fn(&str) -> bool| fx.texts().iter().find(|painted| pick(&painted.text)).map(|painted| painted.rect);
        let title = at(&|text| text.contains("features in Ubuntu"));
        let help = at(&|text| text.starts_with("Features are switches"));
        (title, help, fx.by_label("Use Fractions").map(|row| row.rect))
    };
    let start = places(&fx);
    assert!(start.0.is_some() && start.1.is_some(), "the card shows its title and help: {:?}", seen(&fx));
    let check = fx.by_label("Use Fractions").expect("the row has a checkbox");
    fx.click(&check).settle();
    assert!(
        shared.borrow().as_ref().expect("open").details.preview.features.get(b"frac").is_some_and(|&value| value != 0),
        "the choice is in the preview"
    );
    assert_eq!(places(&fx), start, "ticking moves nothing");
    let reset = fx.by_label("Reset to defaults").expect("the list has Reset to defaults");
    fx.click(&reset).settle();
    assert!(shared.borrow().as_ref().expect("open").details.preview.features.is_empty(), "the features are cleared");
    assert!(fx.by_label("Reset to defaults").is_none(), "Reset hides again");
    assert_eq!(places(&fx), start, "resetting moves nothing");
}

#[test]
fn text_typed_in_the_preview_toolbar_is_every_family_s_sample() {
    let (fonts, ledger) = (temp_folder("preview"), temp_folder("preview-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let field = fx.by_label("Sample text").expect("the preview toolbar has the sample text field");
    fx.click(&field).settle();
    fx.type_text("Wq").settle();
    assert_eq!(shared.borrow().as_ref().expect("open").view.sample, "Wq", "the typed text is the sample");
    let samples = fx.texts().iter().filter(|painted| painted.text == "Wq").count();
    assert!(samples >= 2, "both families show the typed text: {:?}", seen(&fx));
}

#[test]
fn ticking_two_categories_shows_the_families_of_both_and_counts_follow_and_clear_shows_them_all_again() {
    let (fonts, ledger) = (temp_folder("category"), temp_folder("category-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let words = LibraryWords::default();
    let (folder, ubuntu) = {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        let ubuntu = library.snapshot.families.iter().find(|f| &*f.name == "Ubuntu").map(|f| f.category).expect("Ubuntu is listed");
        (craft_font_library::Source::Folder(fonts.0.clone()), ubuntu)
    };
    let folder_count = |shared: &Shared| shared.borrow_mut().as_mut().expect("open").facet_counts().source(&folder);
    let before = folder_count(&shared);
    let column = fx.by_label("Filters").expect("the filter column shows beside the families").rect;
    let mono = fx.by_label("Mono").expect("the column offers Mono");
    assert!(column.contains_rect(mono.rect), "in the filter column");
    fx.click(&mono).settle();
    assert_eq!(names(shared.borrow_mut().as_mut().expect("open")), ["Hack"], "the category narrows the families");
    assert!(folder_count(&shared) < before, "the folder's count follows the category");

    let other = fx.by_label(words.category_name(ubuntu).as_str()).expect("the column offers Ubuntu's category");
    fx.click(&other).settle();
    let mut listed = names(shared.borrow_mut().as_mut().expect("open"));
    listed.sort();
    assert_eq!(listed, ["Hack", "Ubuntu"], "a second category adds its families");
    assert_eq!(folder_count(&shared), before);

    fx.click(&mono).settle();
    let clear = fx.by_label("Clear Filters").expect("the column offers Clear Filters");
    fx.click(&clear).settle();
    let library = &mut *shared.borrow_mut();
    let library = library.as_mut().expect("open");
    assert!(!library.view.filtered(), "Clear unticks every choice");
    assert_eq!(names(library).len(), 2, "every family shows again");
}

#[test]
fn a_click_on_a_family_s_activation_mark_toggles_it_and_leaves_the_selection_alone() {
    let (fonts, ledger) = (temp_folder("mark-click"), temp_folder("mark-click-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let (hack, ubuntu) = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let (hack, ubuntu) = (family(library, "Hack"), family(library, "Ubuntu"));
        library.selection = Selection::single(ubuntu.clone());
        (hack, ubuntu)
    };
    fx.settle();
    let mark = super::cards::mark_spot(fx.ctx(), &hack).expect("Hack's row shows its activation mark");
    fx.click_at(mark.center()).settle();
    {
        let held = shared.borrow();
        assert!(held.as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    assert!(!fake.registered().is_empty(), "the click on the mark activated Hack");
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert_eq!(library.selection.items, [ubuntu], "the selection stays on Ubuntu");
    assert!(!library.selection.contains(&hack));
}

#[test]
fn a_filter_chip_takes_out_its_own_choice_and_the_chips_go_with_the_last_one() {
    let (fonts, ledger) = (temp_folder("chips"), temp_folder("chips-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.filters.categories = vec![craft_font_library::Category::Mono.id().to_owned()];
        library.view.filters.status = crate::prefs::ShowFonts::Inactive;
        library.run(fx.ctx(), LibraryCommand::ToggleFilters, FireSource::Key);
    }
    fx.settle();
    assert!(fx.by_label("Filters").is_none(), "the filter column is closed");
    assert!(fx.by_label("Mono").is_some() && fx.by_label("Inactive").is_some(), "the chips name the category and the status");
    let mono = fx.by_label("Remove \u{201c}Mono\u{201d}").expect("the category's chip has its remove button");

    fx.click(&mono).settle();
    {
        let held = shared.borrow();
        let filters = &held.as_ref().expect("open").view.filters;
        assert!(filters.categories.is_empty(), "the chip took out its category");
        assert_eq!(filters.status, crate::prefs::ShowFonts::Inactive, "and left the status");
    }
    assert!(fx.by_label("Mono").is_none() && fx.by_label("Inactive").is_some(), "the chip went and the other stays");

    // Focus moved on to the status chip's remove button, which the keyboard presses.
    fx.key(Key::Space, Modifiers::NONE).settle();
    assert!(!shared.borrow().as_ref().expect("open").view.filtered(), "the keyboard took out the status");
    assert!(fx.by_label("Inactive").is_none() && fx.by_label("Clear Filters").is_none(), "no chips show without a filter");
}

#[test]
fn a_narrowing_window_closes_the_filter_column_first_then_the_sidebar_which_the_top_bar_shows_over_the_families() {
    let (fonts, ledger) = (temp_folder("narrow"), temp_folder("narrow-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let families = |fx: &Fixture| fx.by_label("Font families").expect("the families show").rect;
    let height = 720.0;
    assert!(fx.by_label("Filters").is_some() && fx.by_label("Library sidebar").is_some(), "a wide window shows both");

    // Narrow the window until the filter column gives way.
    let mut width = 1120.0;
    let mut column = fx.by_label("Filters").expect("shown").rect.width();
    let mut before = families(&fx).width();
    while fx.by_label("Filters").is_some() {
        assert!(width > 200.0, "the filter column gives way before the window is tiny");
        column = fx.by_label("Filters").expect("shown").rect.width();
        before = families(&fx).width();
        width -= 20.0;
        fx.room(vec2(width, height)).settle();
    }
    assert!(fx.by_label("Library sidebar").is_some(), "the sidebar stays while the filter column goes");
    let after = families(&fx).width();
    assert!(after > before && after > column, "the families take the column's room: {before} to {after}, column {column}");
    assert!(shared.borrow().as_ref().expect("open").view.filter_column, "the user's choice to show the column stays");
    let on_list = |fx: &Fixture| fx.focused_stop().is_some_and(|(id, _)| id == view::families_id());
    let run = |fx: &mut Fixture, command: LibraryCommand| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Key);
        fx.settle();
    };

    // The Filters button, not pressed now, shows the column over the families; Escape closes it.
    assert!(!shared.borrow().as_ref().expect("open").filters_visible(), "the Filters button is not pressed");
    run(&mut fx, LibraryCommand::ToggleFilters);
    let over = fx.by_label("Filters").expect("the Filters button shows the column").rect;
    assert!(over.intersect(families(&fx)).width() > 1.0, "over the families");
    assert!(shared.borrow().as_ref().expect("open").view.filter_column, "and saves nothing");
    run(&mut fx, LibraryCommand::CloseRegionOver);
    assert!(fx.by_label("Filters").is_none() && on_list(&fx), "Escape closes it and takes the keys to the families");

    // Narrower still, the sidebar gives way; the top bar's button shows it over the families.
    while fx.by_label("Library sidebar").is_some() {
        assert!(width > 100.0, "the sidebar gives way before the window is tiny");
        width -= 20.0;
        fx.room(vec2(width, height)).settle();
    }
    assert!(families(&fx).width() > 0.0, "the families still show");
    run(&mut fx, LibraryCommand::ToggleSidebar);
    let sidebar = fx.by_label("Library sidebar").expect("the top bar's button shows the sidebar").rect;
    assert!(sidebar.intersect(families(&fx)).width() > 1.0, "over the families");
    assert!(prefs.lock().get().sidebar.shown, "the saved choice to show the sidebar stays");
    run(&mut fx, LibraryCommand::ToggleFilters);
    assert!(
        fx.by_label("Filters").is_some() && fx.by_label("Library sidebar").is_none(),
        "the filter column takes the sidebar's place over the families"
    );
    run(&mut fx, LibraryCommand::CloseRegionOver);
    assert!(fx.by_label("Filters").is_none() && on_list(&fx), "Escape closes it");

    // A wide window shows every region again beside the families.
    fx.room(vec2(1120.0, height)).settle();
    assert!(fx.by_label("Filters").is_some(), "the filter column comes back");
    let sidebar = fx.by_label("Library sidebar").expect("the sidebar comes back").rect;
    assert!(sidebar.intersect(families(&fx)).width() < 1.0, "beside the families");
}

#[test]
fn japanese_text_hides_the_latin_fonts_and_show_them_brings_them_back_dimmed_with_their_gaps_counted() {
    let (fonts, ledger) = (temp_folder("unfit"), temp_folder("unfit-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let field = fx.by_label("Sample text").expect("the preview toolbar has the sample text field");
    fx.click(&field).settle();
    // Hack and Ubuntu draw Latin, Greek and Cyrillic, and none of these eight characters.
    fx.type_text("日本語のテキスト").settle();
    assert!(names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "neither font can show the text");
    // With every font hidden, the empty list says why in place of the line over it.
    assert!(on_screen(&fx, "No font can draw this text"), "the empty list says why: {:?}", seen(&fx));

    let show = fx.by_label("Show Them").expect("the message offers to show them");
    fx.click(&show).settle();
    run_fired(&mut fx, &shared);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let families = library.families();
        assert_eq!(families.len(), 2, "both fonts are back");
        assert!((0..2).all(|at| families.fit(at).dimmed && families.fit(at).missing == 8), "dimmed, each missing every character");
    }
    assert!(on_screen(&fx, "Missing 8 characters"), "a row says how many characters its font misses: {:?}", seen(&fx));
    let hide = fx.by_label("Hide them").expect("the line offers to hide them again");
    fx.click(&hide).settle();
    assert!(names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "hidden again");
}

#[test]
fn the_family_s_facts_show_at_the_top_of_the_info_tab_and_not_over_the_tabs() {
    let (fonts, ledger) = (temp_folder("info-facts"), temp_folder("info-facts-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    assert!(fx.by_label("Details tabs").is_some(), "the pane shows its tabs");
    assert!(!on_screen(&fx, "Category"), "the Styles tab's pane has no family facts: {:?}", seen(&fx));

    shared.borrow().as_ref().expect("open").settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    fx.settle();
    let fact = |fx: &Fixture, name: &str| fx.texts().iter().find(|painted| painted.text == name).map(|painted| painted.rect.top());
    let category = fact(&fx, "Category").unwrap_or_else(|| panic!("the Info tab lists the family's category: {:?}", seen(&fx)));
    let postscript = fact(&fx, "PostScript name").unwrap_or_else(|| panic!("the Info tab lists the file facts: {:?}", seen(&fx)));
    assert!(on_screen(&fx, "TTF"), "the family's format is listed: {:?}", seen(&fx));
    assert!(category < postscript, "the family's facts come before the files'");
}

#[test]
fn ctrl_tab_in_the_details_pane_shows_the_next_tab_and_ctrl_shift_tab_the_previous_one_wrapping_round() {
    let (fonts, ledger) = (temp_folder("tab-keys"), temp_folder("tab-keys-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    // Enter on a family puts the keys in the pane; Show Details would hide the pane that shows.
    shared.borrow_mut().as_mut().expect("open").open_details();
    fx.settle();
    let tab = |shared: &Shared| shared.borrow().as_ref().expect("open").settings.lock().get().details.tab;
    assert_eq!(tab(&shared), DetailsTab::Styles);

    fx.key(Key::Tab, Modifiers::CTRL).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(tab(&shared), DetailsTab::Test, "Ctrl+Tab shows the tab after Styles");
    fx.key(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(tab(&shared), DetailsTab::Styles, "Ctrl+Shift+Tab shows the tab before");
    fx.key(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(tab(&shared), DetailsTab::Info, "before the first tab comes the last");
}

#[test]
fn picking_an_instance_in_the_variable_tab_sets_every_axis_and_moving_a_slider_shows_custom() {
    let (fonts, ledger) = (temp_folder("variable"), temp_folder("variable-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Variable);
    }
    let started = Instant::now();
    while fx.by_label("Style").is_none() {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Variable tab shows the instance picker: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    let coords = || shared.borrow().as_ref().expect("open").details.preview.coords.clone();
    let select = fx.by_label("Style").expect("the instance picker");
    fx.click(&select).settle();
    let option = fx.by_label("Condensed Black").unwrap_or_else(|| panic!("the instances are listed: {:?}", seen(&fx)));
    fx.click(&option).settle();
    assert_eq!(coords().get(b"wght"), Some(&900.0), "the instance sets the weight");
    assert_eq!(coords().get(b"wdth"), Some(&75.0), "the instance sets the width");
    let field = fx.by_label("Weight").expect("the weight field");
    fx.click(&field).settle();
    fx.key(Key::A, Modifiers::COMMAND).type_text("650").key(Key::Enter, Modifiers::NONE).settle();
    assert_eq!(coords().get(b"wght"), Some(&650.0), "the typed weight is in the preview");
    assert!(on_screen(&fx, "Custom"), "a slider value that matches no instance shows Custom: {:?}", seen(&fx));
}

/// Each sheet, the comparison's too, prints a named instance at its own values with the axes the
/// user moved over them, and every sample on one line.
#[test]
fn a_named_instance_prints_at_its_values_with_the_moved_axes_over_them() {
    let (fonts, ledger) = (temp_folder("print-instance"), temp_folder("print-instance-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let slider = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        library.view.sample = "One\nTwo".to_owned();
        library.show_unfit = true;
        let slider = family(library, "Slider Test");
        library.selection = Selection::single(slider.clone());
        let snapshot = Arc::clone(&library.snapshot);
        let faces = snapshot.faces_of(snapshot.family(&slider).expect("listed"));
        let black = faces.iter().find(|face| &*face.style == "Condensed Black").expect("the instance is a style");
        library.details.preview.of(&slider).face = Some(black.id);
        library.add_to_comparison(vec![slider.clone()]);
        library.set_member_style(&slider, &black.style);
        slider
    };
    // The coordinates and the sample `command`'s sheet prints the shown style at.
    let mut printed = |command: LibraryCommand| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
        fx.settle();
        let request = shared.borrow().as_ref().expect("open").printing.open_request().expect("the Print dialog opens");
        let cancel = fx.by_label("Cancel").expect("the dialog can be closed");
        fx.click(&cancel).settle();
        let text = request.compared.first().map_or(request.sample.clone(), |(_, text)| text.clone());
        assert_eq!(text, "One Two", "{command:?} sets the sample on one line");
        request.styles[request.shown].coords.at.clone()
    };
    let sheets = [LibraryCommand::PrintSpecimen, LibraryCommand::PrintGlyphs, LibraryCommand::PrintSheet, LibraryCommand::PrintComparison];
    for command in sheets {
        assert_eq!(printed(command), [(*b"wdth", 75.0), (*b"wght", 900.0)], "{command:?} prints the instance");
    }
    let moved = BTreeMap::from([(*b"wght", 650.0)]);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.details.preview.of(&slider).coords = moved.clone();
        library.set_member_coords(&slider, moved);
    }
    for command in sheets {
        assert_eq!(printed(command), [(*b"wdth", 75.0), (*b"wght", 650.0)], "{command:?} keeps the instance's width under the moved weight");
    }
}

/// The axes moved on one style are that style's: a style picked in any tab shows, and prints, at
/// its own values.
#[test]
fn a_style_picked_in_a_tab_shows_and_prints_at_its_own_values() {
    let (fonts, ledger) = (temp_folder("print-pick"), temp_folder("print-pick-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let slider = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        let slider = family(library, "Slider Test");
        library.selection = Selection::single(slider.clone());
        slider
    };
    widen_details(&mut fx, &shared);
    for tab in [DetailsTab::Print, DetailsTab::Glyphs, DetailsTab::Test] {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let preview = library.details.preview.of(&slider);
            preview.face = None;
            // As the Variable tab keeps them: a value for every axis.
            preview.coords = BTreeMap::from([(*b"wght", 400.0), (*b"wdth", 100.0)]);
            library.settings.lock().update(|prefs| prefs.details.tab = tab);
        }
        fx.settle();
        settle_until(&mut fx, |fx| fx.by_label("Style").is_some());
        let select = fx.by_label("Style").expect("the style choice");
        fx.click(&select).settle();
        let option = fx.by_label("Condensed Black").unwrap_or_else(|| panic!("{tab:?}: the styles are listed: {:?}", seen(&fx)));
        fx.click(&option).settle();
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintSheet, FireSource::Menu);
        fx.settle();
        let request = shared.borrow().as_ref().expect("open").printing.open_request().expect("the dialog opens");
        assert_eq!(request.styles[request.shown].coords.at, [(*b"wdth", 75.0), (*b"wght", 900.0)], "picked in the {tab:?} tab");
        let cancel = fx.by_label("Cancel").expect("the dialog can be closed");
        fx.click(&cancel).settle();
    }
}

/// The values set in the Variable tab are printed, whatever style the preview held before.
#[test]
fn a_weight_set_in_the_variable_tab_prints_whatever_style_was_held() {
    use craft_font_library::FaceId;

    let (fonts, ledger) = (temp_folder("print-slider"), temp_folder("print-slider-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let slider = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        let slider = family(library, "Slider Test");
        library.selection = Selection::single(slider.clone());
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Variable);
        slider
    };
    widen_details(&mut fx, &shared);
    // None, and a style the tab can't show, as a static one or one whose file changed.
    for held_face in [None, Some(FaceId(1))] {
        {
            let mut held = shared.borrow_mut();
            let preview = held.as_mut().expect("open").details.preview.of(&slider);
            preview.face = held_face;
            preview.coords.clear();
        }
        fx.settle();
        let weight = |fx: &Fixture| fx.by_role(Role::SLIDER).into_iter().find(|slider| fx.tree().name_of(slider.node) == Some("Weight"));
        settle_until(&mut fx, |fx| weight(fx).is_some());
        let track = weight(&fx).expect("the weight slider");
        fx.drag(&track, vec2(track.rect.width() / 2.0, 0.0)).settle();
        let set = shared.borrow_mut().as_mut().expect("open").details.preview.of(&slider).coords.get(b"wght").copied();
        let set = set.expect("the slider sets a weight");
        assert!(set > 400.0, "heavier than the font's own: {set}");
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintSheet, FireSource::Menu);
        fx.settle();
        let request = shared.borrow().as_ref().expect("open").printing.open_request().expect("the dialog opens");
        let at = &request.styles[request.shown].coords.at;
        assert!(at.contains(&(*b"wght", set)), "held {held_face:?}: {at:?}, not {set}");
        let cancel = fx.by_label("Cancel").expect("the dialog can be closed");
        fx.click(&cancel).settle();
    }
}

/// A sheet names a style once, however the library lists the styles.
#[test]
fn a_sheet_of_a_style_listed_on_its_own_names_the_style_once() {
    let (fonts, ledger) = (temp_folder("print-single"), temp_folder("print-single-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").set_group_families(false);
    settle_library_until(&mut fx, &shared, |library| library.snapshot.grouping == Grouping::Styles);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        library.selection = Selection::single(family(library, "Ubuntu Light"));
    }
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintSpecimen, FireSource::Menu);
    fx.settle();
    let request = shared.borrow().as_ref().expect("open").printing.open_request().expect("the dialog opens");
    assert_eq!((request.family.as_str(), request.styles[request.shown].name.as_str()), ("Ubuntu", "Light"));
}

/// A style picked in the comparison by the name it shows is the one shown, and it is saved and
/// copied by its name in the font.
#[test]
fn a_style_picked_by_the_name_it_shows_is_the_one_compared_and_leaves_by_its_name_in_the_font() {
    use craft_font_library::{FaceFlags, FaceId, Snapshot};
    let (fonts, ledger) = (temp_folder("short-styles"), temp_folder("short-styles-ledger"));
    let (_fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let plain = Arc::clone(&library.snapshot);
    let hack = plain.family(&family(library, "Hack")).expect("listed");
    let (entry, _) = plain.preferred(&plain.faces_of(hack)[0]).expect("read");
    for styles in [[("R", 400.0, false), ("BdIt", 700.0, true)], [("B", 400.0, false), ("B", 700.0, false)]] {
        let files: Vec<_> = (1u128..)
            .zip(styles)
            .map(|(n, (style, weight, italic))| {
                let mut entry = entry.clone();
                entry.key.path = fonts.0.join(format!("{n}.ttf"));
                entry.faces.truncate(1);
                let face = &mut entry.faces[0];
                (face.id, face.family, face.style, face.weight) = (FaceId(n), "Short".into(), style.into(), weight);
                face.postscript_name = Some(format!("Short-{n}"));
                face.flags = face.flags.with(FaceFlags::ITALIC, italic);
                Arc::new(entry)
            })
            .collect();
        let build = |grouping| Arc::new(Snapshot::build_with(1, &plain.roots, Arc::default(), files.clone(), Arc::default(), grouping));
        library.snapshot = build(Grouping::Families);
        library.clear_comparison();
        let key = family(library, "Short");
        library.add_to_comparison(vec![key.clone()]);
        let snapshot = Arc::clone(&library.snapshot);
        let short = snapshot.family(&key).expect("listed");
        for face in snapshot.faces_of(short) {
            library.set_member_style(&key, &face.style);
            let saved = library.compare.members()[0].style.clone().expect("a style is saved");
            assert_eq!(*saved, *snapshot.style_in_font(face));
            assert_eq!(snapshot.styled(short, &saved).map(|found| &found.style), Some(&face.style), "{styles:?}");
        }
        let single = build(Grouping::Styles);
        for entry in &single.families {
            let own = single.name_in_font(entry).into_owned();
            assert_eq!(super::commands::family_names(&single, std::slice::from_ref(&entry.key)), own);
            let css = super::export::css(&super::export::sources(&single, single.faces_of(entry), |face| single.preferred(face)));
            assert!(css.contains(&format!("font-family: \"{own}\"")), "{css}");
        }
    }
}

/// A style picked for a member shows and prints at its own values, not at the axes moved on the one before.
#[test]
fn a_style_picked_in_the_comparison_prints_at_its_own_values() {
    let (fonts, ledger) = (temp_folder("compare-pick"), temp_folder("compare-pick-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        let slider = family(library, "Slider Test");
        library.add_to_comparison(vec![slider.clone()]);
        library.set_member_coords(&slider, BTreeMap::from([(*b"wght", 400.0), (*b"wdth", 100.0)]));
        library.set_member_style(&slider, "Condensed Black");
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintComparison, FireSource::Menu);
    fx.settle();
    let request = shared.borrow().as_ref().expect("open").printing.open_request().expect("the dialog opens");
    assert_eq!(request.styles[0].coords.at, [(*b"wdth", 75.0), (*b"wght", 900.0)]);
}

/// A member saved without its family's name gets it as soon as the library has the family.
#[test]
fn a_member_saved_without_its_name_gets_it_once_the_library_has_the_family() {
    let (fonts, ledger) = (temp_folder("compare-name"), temp_folder("compare-name-ledger"));
    let prefs = settings();
    let family = FamilyKey::of("Hack").0.to_string();
    prefs.lock().update(|prefs| {
        prefs.compare.members = vec![crate::prefs::CompareMember { family, ..crate::prefs::CompareMember::default() }];
    });
    let (mut fx, _shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    fx.settle();
    assert_eq!(prefs.lock().get().compare.members[0].name, "Hack");
}

/// Names filled in on a new listing leave the rest of the saved comparison, another window's too.
#[test]
fn a_new_listing_keeps_the_comparison_another_window_saved() {
    let (fonts, ledger) = (temp_folder("compare-merged"), temp_folder("compare-merged-ledger"));
    let prefs = settings();
    let member = |name: &str| crate::prefs::CompareMember { family: FamilyKey::of(name).0.to_string(), ..Default::default() };
    prefs.lock().update(|prefs| prefs.compare.members = vec![member("Hack")]);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    fx.settle();
    // As a save that merged the other window's settings leaves them.
    prefs.lock().update(|prefs| prefs.compare.members = vec![member("Hack"), member("Ubuntu")]);
    let generation = |shared: &Shared| shared.borrow().as_ref().expect("open").snapshot.generation;
    let before = generation(&shared);
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_until(&mut fx, |_| generation(&shared) != before);
    assert_ne!(generation(&shared), before, "the font is listed");
    assert_eq!(prefs.lock().get().compare.members.len(), 2);
}

/// The families a comparison has room for are the first saved; the others stay saved.
#[test]
fn a_new_listing_keeps_the_saved_members_past_the_comparison_s_limit() {
    let (fonts, ledger) = (temp_folder("compare-past"), temp_folder("compare-past-ledger"));
    let prefs = settings();
    let member = |family: String| crate::prefs::CompareMember { family, ..Default::default() };
    let saved: Vec<String> = (0..compare::MOST).map(|at| format!("gone {at}")).chain([FamilyKey::of("Hack").0.to_string()]).collect();
    prefs.lock().update(|prefs| prefs.compare.members = saved.iter().cloned().map(member).collect());
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").compare.members().len(), compare::MOST);
    let kept = prefs.lock().get().compare.members.clone();
    assert_eq!(kept.iter().map(|member| member.family.clone()).collect::<Vec<_>>(), saved);
    assert_eq!(kept.last().map(|member| member.name.as_str()), Some("Hack"), "each saved member gets its family's name");
}

/// Another grouping keeps the family another window saved since this one last read the settings.
#[test]
fn another_grouping_keeps_a_comparison_saved_since_this_window_read_the_settings() {
    let (fonts, ledger, folder) = (temp_folder("regroup-stale"), temp_folder("regroup-stale-ledger"), temp_folder("regroup-stale-settings"));
    let open = || SharedSettings::new(SettingsStore::<Prefs>::open_at(&folder.0).0);
    let member = |name: &str| crate::prefs::CompareMember { family: FamilyKey::of(name).0.to_string(), ..Default::default() };
    let first = open();
    first.lock().update(|prefs| prefs.compare.members = vec![member("Hack")]);
    assert!(first.lock().flush().is_ok(), "the first window saves");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), first.clone());
    fx.settle();
    assert!(first.lock().flush().is_ok(), "nothing of the first window waits");
    let second = open();
    second.lock().update(|prefs| prefs.compare.members.push(member("Ubuntu")));
    assert!(second.lock().flush().is_ok(), "the second window saves");

    let grouping = |shared: &Shared| shared.borrow().as_ref().expect("open").snapshot.grouping;
    let before = grouping(&shared);
    shared.borrow_mut().as_mut().expect("open").set_group_families(false);
    settle_until(&mut fx, |_| grouping(&shared) != before);
    assert_ne!(grouping(&shared), before, "the styles are listed on their own");
    assert!(first.lock().flush().is_ok(), "the first window saves");
    let saved = open().lock().get().compare.members.clone();
    assert_eq!(saved.len(), 2, "{saved:?}");
}

/// Another grouping moves the saved comparison onto the new entries, with the families another window added.
#[test]
fn another_grouping_keeps_the_comparison_another_window_saved() {
    let (fonts, ledger) = (temp_folder("compare-regroup"), temp_folder("compare-regroup-ledger"));
    let prefs = settings();
    let member = |name: &str| crate::prefs::CompareMember { family: FamilyKey::of(name).0.to_string(), ..Default::default() };
    prefs.lock().update(|prefs| prefs.compare.members = vec![member("Hack")]);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    fx.settle();
    prefs.lock().update(|prefs| prefs.compare.members = vec![member("Hack"), member("Ubuntu")]);
    let grouping = |shared: &Shared| shared.borrow().as_ref().expect("open").snapshot.grouping;
    let before = grouping(&shared);
    shared.borrow_mut().as_mut().expect("open").set_group_families(false);
    settle_until(&mut fx, |_| grouping(&shared) != before);
    assert_ne!(grouping(&shared), before, "the styles are listed on their own");
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let saved = prefs.lock().get().compare.members.clone();
    assert_eq!(saved.len(), 2);
    assert!(saved.iter().all(|member| library.snapshot.family(&FamilyKey(Arc::from(member.family.as_str()))).is_some()), "{saved:?}");
}

/// The Glyphs tab draws the style it names.
#[test]
fn the_glyphs_of_a_named_style_are_drawn_at_its_values() {
    use super::glyphs::CategoryNames;
    use craft::font_manager::glyphs::GlyphCell;

    let (fonts, ledger) = (temp_folder("glyph-axes"), temp_folder("glyph-axes-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (_fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let snapshot = Arc::clone(&library.snapshot);
    let slider = snapshot.family(&family(library, "Slider Test")).expect("listed");
    let drawn = |style: &str, moved: &BTreeMap<super::preview::Tag, f32>| {
        let face = snapshot.faces_of(slider).iter().find(|face| *face.style == *style).expect("a named style");
        let started = Instant::now();
        loop {
            let names =
                CategoryNames { unencoded: String::new(), search: String::new(), no_character: String::new(), script: Box::new(str::to_owned) };
            let (source, _) = library.glyphs.source(&snapshot, face, moved, names);
            if let Some(picture) = source.card_picture(GlyphCell::Char('A'), 64) {
                return (picture.pixels, source.face_revision());
            }
            assert!(started.elapsed() < READ_WAIT, "the face is read");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let (unmoved, bold) = (BTreeMap::new(), BTreeMap::from([(*b"wght", 700.0)]));
    let regular = drawn("Regular", &unmoved);
    let moved = drawn("Regular", &bold);
    assert!(moved.0 != regular.0, "a moved axis shows in the glyphs");
    assert_ne!(moved.1, regular.1, "and the pictures are made again");
    assert!(drawn("Condensed Black", &unmoved).0 != regular.0, "each style has its own shapes");
    assert!(drawn("Bold", &unmoved).0 == moved.0, "a style is drawn as its values are");
}

/// The columns follow the tallest sample, down as well as up.
#[test]
fn compared_columns_are_as_high_as_their_tallest_sample_needs() {
    let (fonts, ledger) = (temp_folder("compare-columns"), temp_folder("compare-columns-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        let member = |name: &str| crate::prefs::CompareMember { family: FamilyKey::of(name).0.to_string(), ..crate::prefs::CompareMember::default() };
        prefs.compare.members = vec![member("Hack"), member("Ubuntu")];
        prefs.compare.layout = crate::prefs::CompareLayout::Columns;
        prefs.library_view.sample = "Aa".to_owned();
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    shared.borrow_mut().as_mut().expect("open").show_comparison();
    fx.settle();
    let height = |fx: &Fixture| {
        let tree = fx.tree();
        let sheet = tree.bounds_of(NodeKey::of(compare::members_id())).expect("the comparison shows");
        let tiles = tree.keys().into_iter().filter(|&key| tree.name_of(key).is_some_and(|name| name.starts_with("Hack, ")));
        tiles.filter_map(|key| tree.bounds_of(key)).find(|rect| sheet.contains(rect.min)).map_or(0.0, |rect| rect.height())
    };
    let size = shared.borrow().as_ref().expect("open").view.size;
    let show = |text: &str| shared.borrow_mut().as_mut().expect("open").view.sample = text.to_owned();
    let long = [super::samples::PANGRAM; 6].join(" ");
    show(&long);
    settle_until(&mut fx, |fx| height(fx) > 4.0 * size);
    let tall = height(&fx);
    show("Aa");
    settle_until(&mut fx, |fx| height(fx) < tall - 2.0 * size);
    let short = height(&fx);
    assert!(short < tall - 2.0 * size, "one line takes less than a paragraph: {short}, {tall}");
    show(&long);
    settle_until(&mut fx, |fx| height(fx) > short + 2.0 * size);
    assert!(height(&fx) > short + 2.0 * size, "and the columns grow back with the text");
}

/// Reset and Defaults write their sizes in the field, whatever it holds.
#[test]
fn reset_and_defaults_fill_an_emptied_sizes_field() {
    let (fonts, ledger) = (temp_folder("print-reset"), temp_folder("print-reset-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Print);
    }
    widen_details(&mut fx, &shared);
    settle_until(&mut fx, |fx| fx.by_label("Sizes (pt)").is_some());
    let shows = |fx: &Fixture| fx.texts().iter().any(|painted| painted.text.starts_with("6, 8, 10"));
    assert!(shows(&fx), "the field starts with the sizes: {:?}", seen(&fx));
    for button in ["Reset", "Defaults"] {
        let field = fx.by_label("Sizes (pt)").expect("the sizes field");
        fx.click(&field).settle();
        fx.key(Key::A, Modifiers::COMMAND).key(Key::Backspace, Modifiers::NONE).settle();
        assert!(!shows(&fx), "the field is empty");
        let button_at = fx.by_label(button).unwrap_or_else(|| panic!("the {button} button: {:?}", seen(&fx)));
        fx.click(&button_at).settle();
        assert!(shows(&fx), "{button} writes the sizes: {:?}", seen(&fx));
    }
}

/// The first two families of the list, in its order.
fn first_two(shared: &Shared) -> (FamilyKey, FamilyKey) {
    let mut held = shared.borrow_mut();
    let families = held.as_mut().expect("open").families();
    (families.key(0), families.key(1))
}

#[test]
fn widen_folds_the_list_and_filter_column_away_and_back_to_list_brings_them_back_on_the_same_family() {
    let (fonts, ledger) = (temp_folder("widen"), temp_folder("widen-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let (first, second) = first_two(&shared);
    shared.borrow_mut().as_mut().expect("open").selection = Selection::single(second.clone());
    fx.room(vec2(1280.0, 720.0)).settle();
    let lead = |shared: &Shared| shared.borrow().as_ref().and_then(Library::selection_lead);
    let list_shows = |fx: &Fixture| fx.by_label("Font families").is_some() && fx.by_label("Filters").is_some();
    let on_list = |fx: &Fixture| fx.focused_stop().is_some_and(|(id, _)| id == view::families_id());
    let run = |fx: &mut Fixture, command: LibraryCommand| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Key);
        fx.settle();
    };
    assert!(list_shows(&fx), "the list and the filter column show beside the pane");
    let beside = fx.by_label("Details").expect("the pane shows").rect.width();

    let widen = fx.by_label("Widen").expect("the pane's header offers Widen");
    fx.click(&widen).settle();
    run_fired(&mut fx, &shared);
    assert!(fx.by_label("Font families").is_none() && fx.by_label("Filters").is_none(), "the list and the filter column fold away");
    assert!(fx.by_label("Library sidebar").is_some(), "the sidebar stays");
    assert!(fx.by_label("Details").expect("the pane shows").rect.width() > beside, "the pane takes their room");
    let back = fx.by_label("Back to list").expect("the button reads Back to list");
    fx.click(&back).settle();
    run_fired(&mut fx, &shared);
    assert!(list_shows(&fx), "Back to list brings the list and the filter column back");
    assert_eq!(lead(&shared), Some(second.clone()), "on the same family");

    // Cmd+Enter widens, and Escape folds back with the keys on the list and the pane still open.
    run(&mut fx, LibraryCommand::WidenDetails);
    assert!(fx.by_label("Font families").is_none(), "Widen Details folds the list away");
    run(&mut fx, LibraryCommand::CloseDetails);
    assert!(list_shows(&fx) && on_list(&fx), "Escape folds it back and gives the list the keys");
    assert!(fx.by_label("Details").is_some(), "the pane stays open");

    // A click on the sidebar row of the place shown folds it back too.
    run(&mut fx, LibraryCommand::WidenDetails);
    let row = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("All Fonts")));
        node.and_then(|node| fx.target(node)).expect("the sidebar's All Fonts row shows")
    };
    fx.click(&row).settle();
    fx.settle();
    assert!(list_shows(&fx), "a click in the sidebar folds the list back");
    assert_eq!(lead(&shared), Some(second), "on the same family");

    // In a window with no room for the pane beside the list, Enter shows it widened.
    fx.room(vec2(420.0, 720.0)).settle();
    assert!(fx.by_label("Details").is_none(), "the pane gives way in a narrow window");
    shared.borrow_mut().as_mut().expect("open").selection = Selection::single(first.clone());
    run(&mut fx, LibraryCommand::ShowDetails);
    assert!(fx.by_label("Details").is_some() && fx.by_label("Font families").is_none(), "Show Details opens it widened");
    run(&mut fx, LibraryCommand::WidenDetails);
    assert!(fx.by_label("Font families").is_some() && fx.by_label("Details").is_none(), "Back to list returns to the list alone");
    assert_eq!(lead(&shared), Some(first), "on the same family");
}

#[test]
fn next_and_previous_family_while_widened_follow_the_list_s_order() {
    let (fonts, ledger) = (temp_folder("widen-step"), temp_folder("widen-step-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let (first, second) = first_two(&shared);
    shared.borrow_mut().as_mut().expect("open").selection = Selection::single(first.clone());
    fx.settle();
    let lead = |shared: &Shared| shared.borrow().as_ref().and_then(Library::selection_lead);
    let run = |fx: &mut Fixture, command: LibraryCommand| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Key);
        fx.settle();
    };
    run(&mut fx, LibraryCommand::WidenDetails);
    let next = fx.by_label("Next Family").expect("the widened header has the next family arrow");
    fx.click(&next).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(lead(&shared), Some(second.clone()), "the arrow moves to the next family of the list");
    assert!(fx.by_label("Font families").is_none(), "and the pane stays widened");
    run(&mut fx, LibraryCommand::NextFamily);
    assert_eq!(lead(&shared), Some(second), "the last family has no next one");
    run(&mut fx, LibraryCommand::PreviousFamily);
    assert_eq!(lead(&shared), Some(first), "Previous Family moves back");
}

#[test]
fn show_default_below_in_the_test_tab_draws_each_waterfall_line_again_under_it() {
    let (fonts, ledger) = (temp_folder("waterfall-default"), temp_folder("waterfall-default-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let text = "Hamburgefonstiv";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.view.sample = text.to_owned();
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Test);
    }
    // The ladder's lines in the details pane, top to bottom, by width: under its tabs, beside the
    // list's rows of the same text.
    let widths = |fx: &Fixture| -> Vec<f32> {
        let Some(tabs) = fx.by_label("Styles").map(|tabs| tabs.rect) else { return Vec::new() };
        let mut lines: Vec<_> = fx
            .texts()
            .iter()
            .filter(|painted| painted.text == text && painted.rect.right() > tabs.left() && painted.rect.top() > tabs.bottom())
            .map(|painted| (painted.rect.top(), painted.rect.width()))
            .collect();
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        lines.into_iter().map(|(_, width)| width).collect()
    };
    let started = Instant::now();
    while widths(&fx).len() < 2 {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Waterfall draws the sample: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    let before = widths(&fx);
    assert!(before.windows(2).all(|pair| (pair[0] - pair[1]).abs() >= 0.5), "one line to a size: {before:?}");

    let check = fx.by_label("Show default below").expect("the tab has Show default below");
    fx.click(&check).settle();
    let after = widths(&fx);
    assert!(after.len() >= 2 && after.len() % 2 == 0, "each line has its default under it: {after:?}");
    assert!(after.chunks(2).all(|pair| (pair[0] - pair[1]).abs() < 0.5), "a line's default is the same text at its size: {after:?}");
}

#[test]
fn ticking_the_selected_feature_reshapes_the_sample_and_its_css_while_without_and_with_stay_off_and_on() {
    let (fonts, ledger) = (temp_folder("feature-compare"), temp_folder("feature-compare-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let text = "Pay 1/4 now";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.view.sample = text.to_owned();
        library.settings.lock().update(|prefs| {
            prefs.details.tab = DetailsTab::Features;
            prefs.features.sample = FeatureSample::Text;
        });
    }
    widen_details(&mut fx, &shared);
    let started = Instant::now();
    while fx.by_label("Use Fractions").is_none() {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Features tab lists the face's features: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    let row = fx.by_label("Fractions").expect("listed");
    fx.click(&row).settle();
    assert!(on_screen(&fx, "Without frac") && on_screen(&fx, "With frac"), "a click on the row selects the feature: {:?}", seen(&fx));
    // The tab's samples of the text, under the pane's tabs: the large sample, then Without and With.
    let widths = |fx: &Fixture| -> Vec<f32> {
        let tabs = fx.by_label("Styles").expect("the details pane's tabs").rect;
        let mut lines: Vec<_> = fx
            .texts()
            .iter()
            .filter(|painted| painted.text == text && painted.rect.right() > tabs.left() && painted.rect.top() > tabs.bottom())
            .map(|painted| (painted.rect.top(), painted.rect.left(), painted.rect.width()))
            .collect();
        lines.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        lines.into_iter().map(|(_, _, width)| width).collect()
    };
    let before = widths(&fx);
    assert_eq!(before.len(), 3, "the large sample, Without and With: {:?}", seen(&fx));
    assert!((before[1] - before[2]).abs() >= 0.5, "With shows the change Without lacks: {before:?}");
    assert!(on_screen(&fx, "font-feature-settings: normal;"), "no tick differs from the defaults: {:?}", seen(&fx));

    let check = fx.by_label("Use Fractions").expect("the row has a checkbox");
    fx.click(&check).settle();
    let after = widths(&fx);
    assert_eq!(after.len(), 3, "the samples stay: {:?}", seen(&fx));
    assert!((after[0] - before[0]).abs() >= 0.5, "the tick reshapes the large sample: {before:?} then {after:?}");
    assert!(
        (after[1] - before[1]).abs() < 0.5 && (after[2] - before[2]).abs() < 0.5,
        "Without stays off and With stays on: {before:?} then {after:?}"
    );
    let declaration = seen(&fx).into_iter().find(|seen| seen.starts_with("font-feature-settings:")).expect("the CSS bar");
    assert!(declaration.contains("frac") && !declaration.contains("normal"), "the CSS names the tick: {declaration}");

    let at = fx.by_label("Copy CSS").expect("the CSS bar has Copy CSS").rect.center();
    let mut copied = Vec::new();
    for events in [vec![pointer::moved(at)], vec![pointer::press(at)], vec![pointer::release(at)], Vec::new(), Vec::new()] {
        fx.frame(events);
        copied.extend(fx.copied().iter().cloned());
    }
    assert!(copied.contains(&declaration), "Copy CSS copies the declaration: {copied:?}");
}

/// Widens the details pane, so the Features tab shows its list beside the cards.
fn widen_details(fx: &mut Fixture, shared: &Shared) {
    fx.settle();
    let ctx = fx.ctx().clone();
    shared.borrow_mut().as_mut().expect("open").run(&ctx, LibraryCommand::WidenDetails, FireSource::Key);
    fx.settle();
}

#[test]
fn moving_an_axis_slider_changes_the_css_and_the_current_sample_while_the_default_stays() {
    let (fonts, ledger) = (temp_folder("variable-css"), temp_folder("variable-css-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    // The font draws every letter as one box, whose advance grows with the weight.
    let text = "AAAA";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
        library.view.sample = text.to_owned();
        library.settings.lock().update(|prefs| {
            prefs.details.tab = DetailsTab::Variable;
            prefs.variable.sample = VariableSample::Text;
        });
    }
    widen_details(&mut fx, &shared);
    let weight = |fx: &Fixture| fx.by_role(Role::SLIDER).into_iter().find(|slider| fx.tree().name_of(slider.node) == Some("Weight"));
    let started = Instant::now();
    while weight(&fx).is_none() {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Variable tab shows the weight slider: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    // The tab's samples of the text, under the pane's tabs: the large sample, then Default and Current.
    let widths = |fx: &Fixture| -> Vec<f32> {
        let tabs = fx.by_label("Styles").expect("the details pane's tabs").rect;
        let mut lines: Vec<_> = fx
            .texts()
            .iter()
            .filter(|painted| painted.text == text && painted.rect.right() > tabs.left() && painted.rect.top() > tabs.bottom())
            .map(|painted| (painted.rect.top(), painted.rect.left(), painted.rect.width()))
            .collect();
        lines.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        lines.into_iter().map(|(_, _, width)| width).collect()
    };
    let before = widths(&fx);
    assert_eq!(before.len(), 3, "the large sample, Default and Current: {:?}", seen(&fx));
    assert!(on_screen(&fx, "font-variation-settings: normal;"), "no axis differs from its default: {:?}", seen(&fx));

    let slider = weight(&fx).expect("the weight slider");
    fx.drag(&slider, vec2(slider.rect.width() / 2.0, 0.0)).settle();
    let after = widths(&fx);
    assert_eq!(after.len(), 3, "the samples stay: {:?}", seen(&fx));
    assert!(after[2] > before[2] + 0.5, "Current follows the heavier weight: {before:?} then {after:?}");
    assert!((after[1] - before[1]).abs() < 0.5, "Default stays at the defaults: {before:?} then {after:?}");
    let declaration = seen(&fx).into_iter().find(|seen| seen.starts_with("font-variation-settings:")).expect("the CSS bar");
    assert!(declaration.contains("\"wght\"") && !declaration.contains("normal"), "the CSS names the moved axis: {declaration}");
}

// Task empty: the first-run notice and the empty views.

/// A library with no folder, over the system's fonts alone: Hack, installed, in a headless window
/// with the app's settings in `settings`.
fn open_first_run(fonts: &TempFolder, ledger: &TempFolder, settings: SharedSettings<Prefs>) -> (Fixture, Shared) {
    let hack = fonts.0.join("Hack-Regular.ttf");
    std::fs::write(&hack, HACK_REGULAR).expect("a font is written");
    let host = Arc::new(Host::builder(AppInfo { id: "flow-test", name: "Flow test", version: "0" }).build());
    let shared: Shared = Rc::new(RefCell::new(None));
    let look = Rc::new(RefCell::new(crate::look::SuiteLook::memory()));
    let mut fx = Fixture::new(window(Rc::clone(&shared), Arc::clone(&host), settings.clone(), Arc::new(NoStore), look));
    fx.in_room(Room::Window).host(Arc::clone(&host));
    let setup = Setup::with_installed(Box::new(Arc::new(Fake::default())), ledger.0.clone(), vec![hack]);
    *shared.borrow_mut() = Some(Library::with_marks(fx.ctx(), "en", MarksStore::in_memory(), None, setup, settings));
    let started = Instant::now();
    loop {
        fx.settle();
        if shared.borrow_mut().as_mut().is_some_and(|library| !names(library).is_empty()) || started.elapsed() > READ_WAIT {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    fx.settle();
    (fx, shared)
}

#[test]
fn the_first_run_notice_shows_over_the_system_fonts_until_closed_and_stays_closed() {
    const NOTICE: &str = "These are the fonts on this computer";
    let (fonts, ledger) = (temp_folder("first-run"), temp_folder("first-run-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_first_run(&fonts, &ledger, prefs.clone());
    assert!(on_screen(&fx, NOTICE), "a fresh start shows the notice: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Add a folder of your fonts") && on_screen(&fx, "Browse free fonts"), "with its two actions");
    assert!(!names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "the system's fonts are listed under it");

    let dismiss = fx.by_label("Dismiss").expect("the notice can be closed");
    fx.click(&dismiss).settle();
    assert!(!on_screen(&fx, NOTICE), "closing takes the notice away");
    assert!(prefs.lock().get().first_run.done, "the settings remember it");
    drop((fx, shared));

    let (fx, _shared) = open_first_run(&fonts, &temp_folder("first-run-again"), prefs);
    assert!(!on_screen(&fx, NOTICE), "a new window doesn't show it again: {:?}", seen(&fx));
}

#[test]
fn each_empty_view_says_why_it_is_empty_and_clear_search_lists_the_fonts_again() {
    type Before = fn(&mut Library, &craft::egui::Context);
    type After = fn(&mut Library);
    let none: Before = |_, _| {};
    let cases: [(&str, Before, After, &str); 6] = [
        (
            "collection",
            |library, ctx| library.run(ctx, LibraryCommand::NewCollection, FireSource::Menu),
            |library| {
                let id = library.marks.data().collections.first().map(|c| c.id).expect("the collection is made");
                library.place = Place::Library(View::Collection(id));
            },
            "No fonts in this collection yet",
        ),
        (
            "tag",
            |library, ctx| library.run(ctx, LibraryCommand::NewTag, FireSource::Menu),
            |library| {
                let id = library.marks.data().tags.first().map(|t| t.id).expect("the tag is made");
                library.place = Place::Library(View::Tag(id));
            },
            "No fonts have this tag yet",
        ),
        ("favourites", none, |library| library.place = Place::Library(View::Favourites), "No favourites yet"),
        ("filters", none, |library| library.view.filters.status = crate::prefs::ShowFonts::Active, "No fonts match these filters"),
        ("sample", none, |library| library.view.sample = "\u{f40}\u{f72}\u{f42}".to_owned(), "No font can draw this text"),
        ("search", none, |library| library.search = "garamnd".to_owned(), "No fonts match \u{201c}garamnd\u{201d}"),
    ];
    for (name, before, after, message) in cases {
        let (fonts, ledger) = (temp_folder(&format!("empty-{name}")), temp_folder(&format!("empty-{name}-ledger")));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        before(shared.borrow_mut().as_mut().expect("open"), fx.ctx());
        fx.settle();
        fx.key(Key::Enter, Modifiers::NONE).settle();
        after(shared.borrow_mut().as_mut().expect("open"));
        fx.settle();
        assert!(names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "{name}: the view lists nothing");
        assert!(on_screen(&fx, message), "{name}: the view says why: {:?}", seen(&fx));
        if name == "search" {
            let clear = fx.by_label("Clear Search").expect("the message offers Clear Search");
            fx.click(&clear).settle();
            run_fired(&mut fx, &shared);
            assert!(!names(shared.borrow_mut().as_mut().expect("open")).is_empty(), "Clear Search lists the fonts again");
            assert!(!on_screen(&fx, message), "and the message goes");
        }
    }
}

/// A font store in `dir` over no system fonts, with downloads on by default as the app has them.
fn store_in(dir: &TempFolder) -> Option<SuiteStore> {
    let env = FontEnv { font_store: Some(dir.0.clone()), ..FontEnv::default() };
    SuiteStore::for_user(Arc::new(Catalog::new(env))).map(|store| store.with_default_network(Network::On))
}

#[test]
fn a_damaged_style_says_so_in_one_line_instead_of_a_sample_and_cannot_be_activated() {
    let (fonts, ledger) = (temp_folder("styles-damaged"), temp_folder("styles-damaged-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    // Hack's glyph count disagrees with its tables.
    let mut broken = HACK_REGULAR.to_vec();
    let count = usize::from(u16::from_be_bytes([broken[4], broken[5]]));
    let record = (0..count).map(|i| 12 + 16 * i).find(|&r| &broken[r..r + 4] == b"maxp").expect("a maxp table");
    let at = u32::from_be_bytes(broken[record + 8..record + 12].try_into().expect("four bytes")) as usize + 4;
    let glyphs = u16::from_be_bytes([broken[at], broken[at + 1]]);
    broken[at..at + 2].copy_from_slice(&(glyphs + 100).to_be_bytes());
    std::fs::write(fonts.0.join("Hack-Regular.ttf"), broken).expect("the font is damaged");
    let hack = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.service.rescan();
        library.selection = Selection::single(family(library, "Hack"));
        family(library, "Hack")
    };
    let line = "Can't be used: the file is damaged.";
    let started = Instant::now();
    while !on_screen(&fx, line) {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the style's block says it is damaged: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(fx.by_label("Activate Regular").is_none(), "a damaged style has no toggle");
    assert!(!on_screen(&fx, "Installed on this computer"), "the Styles tab has no installed line");
    drop(hack);
}

// Task tabs (E4): the Features list's room at both widths, and the Variable tab's one style choice.

/// The feature rows' checkboxes, top to bottom.
fn feature_ticks(fx: &Fixture) -> Vec<craft::ui::testing::Target> {
    let tree = fx.tree();
    let mut ticks: Vec<_> = tree
        .keys()
        .into_iter()
        .filter(|&key| tree.name_of(key).is_some_and(|name| name.starts_with("Use ")))
        .filter_map(|key| fx.target(key))
        .collect();
    ticks.sort_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
    ticks
}

#[test]
fn the_features_list_runs_beside_the_css_when_wide_and_scrolls_under_a_fixed_sample_when_narrow() {
    let (fonts, ledger) = (temp_folder("features-room"), temp_folder("features-room-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Features);
    }
    widen_details(&mut fx, &shared);
    let started = Instant::now();
    while feature_ticks(&fx).is_empty() {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Features tab lists the face's features: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    let tree = fx.tree();
    let list = tree
        .keys()
        .into_iter()
        .find(|&key| tree.name_of(key).is_some_and(|name| name.ends_with("in Ubuntu")) && tree.role_of(key) != Some(Role::LABEL));
    let list = list.and_then(|key| fx.target(key)).expect("the feature list");
    let css = fx.by_label("CSS for the ticked features").expect("the CSS bar");
    assert!(css.rect.left() > list.rect.right(), "the CSS sits in the column beside the list");
    assert!(list.rect.bottom() > css.rect.top(), "the list runs down beside the CSS");

    fx.room(vec2(760.0, 600.0)).settle();
    let pane = fx.by_label("Details").expect("the pane shows").rect;
    let ticks = feature_ticks(&fx);
    let shown = ticks.iter().filter(|tick| tick.rect.bottom() <= pane.bottom()).count();
    assert!(ticks.len() >= 3, "Ubuntu has features enough to fill the room: {}", ticks.len());
    assert!(shown >= 3, "several feature rows show under the sample: {shown} of {}", ticks.len());
    // The sample stays in view while the list scrolls under it.
    let strip = fx.by_label("Feature sample").expect("the sample strip").rect;
    let first = ticks[0].rect;
    fx.frame(vec![pointer::moved(first.center()), pointer::wheel(-200.0)]).settle();
    assert!(feature_ticks(&fx)[0].rect.top() < first.top(), "the list scrolled");
    assert_eq!(fx.by_label("Feature sample").expect("the sample strip").rect, strip, "the sample strip stays put");
}

#[test]
fn the_variable_tab_has_one_style_choice_and_reset_to_defaults_brings_back_the_plain_style() {
    let (fonts, ledger) = (temp_folder("variable-style"), temp_folder("variable-style-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Variable);
    }
    widen_details(&mut fx, &shared);
    let started = Instant::now();
    while fx.by_label("Weight").is_none() {
        fx.settle();
        assert!(started.elapsed() < READ_WAIT, "the Variable tab shows its axes: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
    }
    let tabs = fx.by_label("Styles").expect("the details pane's tabs").rect;
    let bar = fx.by_label("Samples").expect("the sample bar").rect;
    let choices: Vec<_> =
        fx.by_role(Role::COMBO_BOX).into_iter().filter(|select| select.rect.top() > tabs.bottom() && select.rect.bottom() < bar.top()).collect();
    assert_eq!(choices.len(), 1, "the tab has one select: {:?}", seen(&fx));
    assert_eq!(fx.tree().name_of(choices[0].node), Some("Style"), "named Style, as in the other tabs");
    let face = || shared.borrow().as_ref().expect("open").details.preview.face;
    let plain = face();
    let select = fx.by_label("Style").expect("the style choice");
    fx.click(&select).settle();
    let option = fx.by_label("Condensed Black").unwrap_or_else(|| panic!("the styles are listed: {:?}", seen(&fx)));
    fx.click(&option).settle();
    assert_ne!(face(), plain, "the picked style is the one every tab shows");
    let reset = fx.by_label("Reset to defaults").expect("the CSS bar's reset");
    fx.click(&reset).settle();
    assert_eq!(face(), plain, "the style drawn at the defaults is shown again");
    assert!(on_screen(&fx, "font-variation-settings: normal;"), "no axis differs from its default: {:?}", seen(&fx));
    assert!(!on_screen(&fx, "Custom"), "the choice names the style: {:?}", seen(&fx));
}

#[test]
fn escape_while_naming_a_new_collection_takes_it_back_and_enter_keeps_it() {
    let (fonts, ledger) = (temp_folder("new-collection-escape"), temp_folder("new-collection-escape-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let collections = |shared: &Shared| shared.borrow().as_ref().expect("open").marks.data().collections.len();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewCollection, FireSource::Menu);
    fx.settle();
    assert_eq!(collections(&shared), 1, "the new collection waits for its name");
    fx.key(Key::Escape, Modifiers::NONE).settle();
    assert_eq!(collections(&shared), 0, "Escape cancels the new collection");

    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewCollection, FireSource::Menu);
    fx.settle();
    fx.key(Key::Enter, Modifiers::NONE).settle();
    assert_eq!(collections(&shared), 1, "Enter keeps it under its name");
}

#[test]
fn a_style_the_system_refused_says_so_in_the_header_the_styles_tab_and_one_plain_line_of_the_notice() {
    let (fonts, ledger) = (temp_folder("said-no"), temp_folder("said-no-ledger"));
    let fake = Arc::new(Fake::default());
    fake.fail(fonts.0.join("Hack-Regular.ttf"), OsError::Damaged("the file's tables disagree".to_owned()));
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    let toggle = fx.by_label("Activate Regular").expect("the style's button names the style");
    fx.click(&toggle).settle();
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    settle_until(&mut fx, |fx| on_screen(fx, "1 font couldn't be activated or deactivated."));
    assert!(on_screen(&fx, "1 style couldn't be activated or deactivated"), "the header names the refusal: {:?}", seen(&fx));
    let why = "Couldn't be activated or deactivated. The system says the font file is damaged.";
    assert!(on_screen(&fx, why), "the style's block says why: {:?}", seen(&fx));
    let reasons = fx.texts().iter().filter(|painted| painted.text == "The system says the font file is damaged.").count();
    assert_eq!(reasons, 1, "the notice gives the reason once: {:?}", seen(&fx));
}

#[test]
fn the_glyph_the_card_shows_is_the_grid_s_selected_cell() {
    let (fonts, ledger) = (temp_folder("glyph-selected"), temp_folder("glyph-selected-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    settle_until(&mut fx, |fx| fx.by_label("!, U+0021").is_some());
    assert!(on_screen(&fx, "U+0021"), "the card shows the first glyph that draws: {:?}", seen(&fx));
    let cell = fx.by_label("!, U+0021").expect("the grid lists the glyph");
    assert_eq!(fx.tree().selected_of(cell.node), Some(true), "the grid marks the card's glyph as selected");
}

#[test]
fn an_active_family_s_menu_offers_deactivate_alone() {
    let (fonts, ledger) = (temp_folder("active-menu"), temp_folder("active-menu-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let has_item = |fx: &Fixture, name: &str| {
        let tree = fx.tree();
        tree.keys().into_iter().any(|key| tree.name_of(key) == Some(name) && tree.role_of(key) == Some(Role::MENU_ITEM))
    };
    activate_hack(&mut fx, &shared);
    fx.advance(1.0);
    let at = family_tile(&fx, "Hack").center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let items = |fx: &Fixture| {
        let tree = fx.tree();
        tree.keys()
            .into_iter()
            .filter(|&key| tree.role_of(key) == Some(Role::MENU_ITEM))
            .filter_map(|key| tree.name_of(key).map(str::to_owned))
            .collect::<Vec<_>>()
    };
    assert!(has_item(&fx, "Deactivate") && !has_item(&fx, "Activate"), "an active family offers Deactivate alone: {:?}", items(&fx));
}

#[test]
fn tab_reaches_the_sidebar_s_divider_before_the_details_pane_s() {
    let (fonts, ledger) = (temp_folder("divider-order"), temp_folder("divider-order-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    let mut order: Vec<String> = Vec::new();
    for _ in 0..80 {
        fx.key(Key::Tab, Modifiers::NONE).settle();
        let tree = fx.tree();
        if let Some(name) = tree.name_of(tree.focused_key()).filter(|name| name.starts_with("Resize ")) {
            if order.iter().any(|seen| seen == name) {
                break;
            }
            order.push(name.to_owned());
        }
    }
    // The sample bar's divider spans the window over the panes, so it comes before theirs.
    assert_eq!(order, ["Resize sample bar", "Resize sidebar", "Resize details"], "the dividers come in Tab order as they stand, left to right");
}

#[test]
fn a_compared_family_s_row_shows_its_number_without_the_favourite_star_over_it() {
    let (fonts, ledger) = (temp_folder("compare-star"), temp_folder("compare-star-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let star = |fx: &Fixture, name: &str| fx.by_label(&format!("Add {name} to Favourites")).is_some();
    // Each row has its star action while nothing is compared.
    fx.advance(1.0);
    fx.frame(vec![pointer::moved(family_tile(&fx, "Hack").center())]).settle();
    assert!(star(&fx, "Hack"), "a row has its star action: {:?}", seen(&fx));

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.run(fx.ctx(), LibraryCommand::Compare, FireSource::Key);
    }
    fx.settle();
    fx.frame(vec![pointer::moved(family_tile(&fx, "Hack").center())]).settle();
    assert!(shared.borrow().as_ref().expect("open").comparing(), "compare mode is on");
    assert!(!star(&fx, "Hack"), "the compared row has no star action over its number");
    fx.frame(vec![pointer::moved(family_tile(&fx, "Ubuntu").center())]).settle();
    assert!(star(&fx, "Ubuntu"), "a row outside the comparison keeps its star action");
}

#[test]
fn in_right_to_left_a_latin_sample_wider_than_its_row_starts_at_the_row_s_left_edge() {
    let (fonts, ledger) = (temp_folder("rtl-sample"), temp_folder("rtl-sample-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let text = "Hamburgefonstiv quick brown foxes jump over lazy dogs again and again";
    fx.direction(craft::i18n::Direction::Rtl);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.sample = text.to_owned();
        library.view.size = 48.0;
    }
    // With the filter column open and then closed, each sample runs off its row's right edge, the
    // end of a left-to-right text, and keeps its first letters.
    for _ in 0..2 {
        fx.settle();
        let rows: Vec<(f32, f32)> = fx
            .frame_clipped_shapes()
            .into_iter()
            .filter_map(|(clip, shape)| match shape {
                craft::egui::Shape::Text(shown) if shown.galley.job.text == text && shown.galley.size().x > clip.width() => {
                    Some((clip.left(), shown.pos.x + shown.galley.rect.left()))
                }
                _ => None,
            })
            .collect();
        assert!(!rows.is_empty(), "the samples are wider than their rows: {:?}", seen(&fx));
        assert!(rows.iter().all(|(edge, start)| start >= edge), "each sample starts inside its row: {rows:?}");
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ToggleFilters, FireSource::Key);
    }
}

#[test]
fn the_sample_bar_runs_under_the_sidebar_and_the_families_and_stays_for_the_comparison() {
    let (fonts, ledger) = (temp_folder("sample-bar"), temp_folder("sample-bar-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let fields = |fx: &Fixture| {
        let tree = fx.tree();
        tree.keys().into_iter().filter(|&key| tree.name_of(key) == Some("Sample text")).filter_map(|key| tree.bounds_of(key)).collect::<Vec<_>>()
    };
    let list = fx.by_label("Font families").expect("the families show").rect;
    let sidebar = fx.by_label("Library sidebar").expect("the sidebar shows").rect;
    let bar = fx.by_label("Sample bar").expect("the window has the sample bar").rect;
    assert_eq!(fields(&fx).len(), 1, "one sample field");
    assert!(fields(&fx)[0].top() >= list.bottom() && bar.top() >= sidebar.bottom(), "the sample bar is under the sidebar and the families");
    assert!(bar.left() <= sidebar.left() && bar.right() >= list.right(), "the sample bar spans the sidebar and the families");

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.run(fx.ctx(), LibraryCommand::Compare, FireSource::Key);
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ShowComparison, FireSource::Menu);
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Compare);
    let sheet = fx.tree().bounds_of(NodeKey::of(compare::members_id())).expect("the comparison shows");
    let shown = fields(&fx);
    assert_eq!(shown.len(), 1, "the comparison has no sample field of its own");
    assert!(shown[0].top() >= sheet.bottom(), "the sample field is under the comparison");
}

#[test]
fn choosing_a_block_shows_only_its_glyphs_and_the_count_says_so() {
    let (fonts, ledger) = (temp_folder("glyph-block"), temp_folder("glyph-block-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    settle_until(&mut fx, |fx| fx.by_label("!, U+0021").is_some());
    assert!(fx.by_label("Find a glyph").is_some() && on_screen(&fx, "U+0021"), "search and card show: {:?}", seen(&fx));
    let count = |fx: &Fixture| seen(fx).into_iter().find(|text| text.starts_with("Displaying ")).expect("the count shows");
    let all = count(&fx);

    // Latin-1 Supplement holds ¡ and not !.
    shared.borrow_mut().as_mut().expect("open").glyphs.block = "Latin-1 Supplement".to_owned();
    settle_until(&mut fx, |fx| fx.by_label("!, U+0021").is_none());
    assert!(fx.by_label("¡, U+00A1").is_some(), "the block's characters are listed: {:?}", seen(&fx));
    assert!(fx.by_label("!, U+0021").is_none(), "other blocks' characters are not");
    assert_ne!(count(&fx), all, "the count follows the block");
}

#[test]
fn searching_a_character_name_finds_the_character() {
    let (fonts, ledger) = (temp_folder("glyph-name"), temp_folder("glyph-name-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    settle_until(&mut fx, |fx| fx.by_label("!, U+0021").is_some());
    shared.borrow_mut().as_mut().expect("open").glyphs.query = "Ampersand".to_owned();
    settle_until(&mut fx, |fx| fx.by_label("!, U+0021").is_none());
    assert!(fx.by_label("&, U+0026").is_some(), "the ampersand is listed: {:?}", seen(&fx));
    assert!(on_screen(&fx, "AMPERSAND"), "the card shows the Unicode name: {:?}", seen(&fx));
}

/// Records the files asked to show in a file manager.
#[derive(Default)]
struct Recorded(std::sync::Mutex<Vec<PathBuf>>);

impl super::reveal::Revealer for Recorded {
    fn reveal(&self, path: &std::path::Path) {
        self.0.lock().expect("the record is open").push(path.to_path_buf());
    }
}

#[test]
fn show_in_folder_in_a_family_s_menu_asks_the_file_manager_for_that_family_s_file_and_says_when_it_is_gone() {
    let (fonts, ledger) = (temp_folder("reveal"), temp_folder("reveal-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let record = Arc::new(Recorded::default());
    shared.borrow_mut().as_mut().expect("open").set_revealer(record.clone());

    fx.advance(1.0);
    let at = family_tile(&fx, "Hack").center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let item = menu_item(&fx, "Show in Folder");
    fx.click(&item).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    assert_eq!(*record.0.lock().expect("open"), [fonts.0.join("Hack-Regular.ttf")], "the family's file is shown");

    std::fs::remove_file(fonts.0.join("Ubuntu-Light.ttf")).expect("the file is removed");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Reveal(fonts.0.join("Ubuntu-Light.ttf")));
    fx.settle();
    assert_eq!(record.0.lock().expect("open").len(), 1, "a missing file is not shown");
    let held = shared.borrow();
    assert!(matches!(held.as_ref().expect("open").problem(), Some(Problem::FileMissing(_))), "the window says the file is gone");
}

// Task f-libset.
/// Opens the settings window on the page named `name`: the smallest control of that name, since
/// the window's panes may share it.
fn open_settings_page(fx: &mut Fixture, shared: &Shared, name: &str) {
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Settings, FireSource::Key);
    fx.settle();
    fx.settle();
    settings_page(fx, name);
}

/// The control `name` of the open Settings page, scrolled to near the window's middle, or as near as the page goes.
fn scrolled_to(fx: &mut Fixture, name: &str) -> craft::ui::testing::Target {
    let find = |fx: &Fixture| fx.by_label(name).unwrap_or_else(|| panic!("the page has {name}: {:?}", seen(fx)));
    let middle = Room::Window.size().y / 2.0;
    let mut control = find(fx);
    for _ in 0..20 {
        let off = control.rect.center().y - middle;
        if off.abs() < 40.0 {
            break;
        }
        let at = craft::egui::pos2(control.rect.center().x, middle);
        fx.frame(vec![pointer::moved(at), pointer::wheel(-off)]).settle();
        let next = find(fx);
        let moved = (next.rect.center().y - control.rect.center().y).abs();
        control = next;
        if moved < 0.5 {
            break;
        }
    }
    control
}

/// Shows the page `name` of the open Settings window.
fn settings_page(fx: &mut Fixture, name: &str) {
    let tree = fx.tree();
    let page = tree
        .keys()
        .into_iter()
        .filter(|&key| tree.name_of(key) == Some(name))
        .filter_map(|key| fx.target(key))
        .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
        .unwrap_or_else(|| panic!("the {name} page is listed: {:?}", seen(fx)));
    fx.click(&page).settle();
}

#[test]
fn turning_on_hidden_fonts_in_settings_lists_the_fonts_of_a_dot_folder() {
    let (fonts, ledger) = (temp_folder("dot-folder"), temp_folder("dot-folder-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let dot = fonts.0.join(".kept");
    std::fs::create_dir_all(&dot).expect("the dot-folder is made");
    std::fs::write(dot.join("Hack-Edited.ttf"), edited(HACK_REGULAR)).expect("a font is written");
    let listed = |library: &Library| library.folder_tree().iter().any(|node| node.path == dot);
    shared.borrow().as_ref().expect("open").service.rescan();
    fx.settle();
    assert!(!listed(shared.borrow().as_ref().expect("open")), "a dot-folder is skipped by default");

    open_settings_page(&mut fx, &shared, "Library");
    let check = fx.by_label("Show hidden fonts").unwrap_or_else(|| panic!("the setting is named: {:?}", seen(&fx)));
    fx.click(&check).settle();
    assert!(prefs.lock().get().library.show_hidden, "the choice is in the settings");
    let started = Instant::now();
    while !listed(shared.borrow().as_ref().expect("open")) && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    assert!(listed(shared.borrow().as_ref().expect("open")), "the dot-folder's font is in the library");
}

#[test]
fn use_as_standard_folder_in_a_folder_s_menu_marks_its_row_and_the_library_page_shows_it() {
    let (fonts, ledger) = (temp_folder("standard"), temp_folder("standard-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let folder = sidebar::folder_name(&fonts.0);
    let marked = |fx: &Fixture| {
        let (row, _) = sidebar_row(fx, &folder).unwrap_or_else(|| panic!("the folder is in the sidebar: {:?}", seen(fx)));
        fx.tree().description_of(row.node).is_some_and(|text| text.contains("Standard folder"))
    };
    assert!(!marked(&fx), "no folder is the standard one at first");

    let (row, _) = sidebar_row(&fx, &folder).expect("the folder row");
    let at = row.center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let item = menu_item(&fx, "Use as Standard Folder");
    fx.click(&item).settle();
    assert_eq!(prefs.lock().get().library.standard_folder.as_ref(), Some(&fonts.0), "the choice is in the settings");
    assert!(marked(&fx), "the row says it is the standard folder");

    open_settings_page(&mut fx, &shared, "Library");
    let path = fonts.0.display().to_string();
    assert!(fx.texts().iter().any(|painted| painted.text == path), "the Library page names the folder: {:?}", seen(&fx));
}

#[test]
fn rescan_finds_a_font_written_into_a_folder_that_reported_no_change() {
    let (fonts, ledger) = (temp_folder("rescan"), temp_folder("rescan-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let in_library = |library: &Library| library.snapshot.families.iter().filter(|f| f.in_library()).count();
    {
        // A service that hears of no change and polls no folder while the test runs.
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let options = craft_font_library::service::Options {
            watch: craft_font_library::watch::WatchMode::Poll,
            poll_every: Duration::from_secs(3600),
            ..craft_font_library::service::Options::default()
        };
        library.service = craft_font_library::service::LibraryService::start(super::roots_of(&library.marks), options, Arc::new(|| {}));
    }
    // The new service's own first look lists both fonts: its folder walk is over before the file
    // is written, so only a rescan can find it.
    let scanned = |library: &Library| {
        let own = library.service.library_snapshot();
        own.families.iter().filter(|f| f.in_library()).count() == 2 && library.service.status().progress.is_none()
    };
    settle_until(&mut fx, |_| shared.borrow().as_ref().is_some_and(|library| scanned(library) && in_library(library) == 2));
    assert!(scanned(shared.borrow().as_ref().expect("open")), "the new service read the folder");
    std::fs::write(fonts.0.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
    fx.settle();
    assert_eq!(in_library(shared.borrow().as_ref().expect("open")), 2, "nothing reported the new file");

    fx.key(Key::F5, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    settle_until(&mut fx, |_| shared.borrow().as_ref().is_some_and(|library| in_library(library) == 3));
    assert_eq!(in_library(shared.borrow().as_ref().expect("open")), 3, "the rescan found the new font");
}

#[test]
fn keyboard_shortcuts_lists_each_command_with_its_keys_under_its_menu() {
    let (fonts, ledger) = (temp_folder("shortcuts"), temp_folder("shortcuts-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.key(Key::F1, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    assert!(on_screen(&fx, "Keyboard Shortcuts"), "the list opens: {:?}", seen(&fx));

    // Its search finds a command by its name; the row shows both its keys, under its menu.
    let search = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("Search")));
        node.and_then(|node| fx.target(node)).expect("the list has a search field")
    };
    fx.click(&search).type_text("rescan").settle();
    let at = |fx: &Fixture, text: &str| fx.texts().iter().find(|painted| painted.text == text).map(|painted| painted.rect);
    let row = at(&fx, "Rescan Folders").unwrap_or_else(|| panic!("the search finds Rescan Folders: {:?}", seen(&fx)));
    let key = at(&fx, "F5").unwrap_or_else(|| panic!("its F5 is listed: {:?}", seen(&fx)));
    assert!(key.top() < row.bottom() && row.top() < key.bottom(), "F5 is on the command's row");
    let menu = at(&fx, "File").unwrap_or_else(|| panic!("the row's menu heads it: {:?}", seen(&fx)));
    assert!(menu.bottom() <= row.top(), "the File menu's heading is over the row");
    assert!(!on_screen(&fx, "Copy Family Name"), "the search hides the other commands: {:?}", seen(&fx));
}

#[test]
fn space_toggles_the_selected_family_s_activation_but_types_a_space_in_the_sample_field() {
    let (fonts, ledger) = (temp_folder("space"), temp_folder("space-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let tile = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("Hack, ")));
        node.and_then(|node| fx.target(node)).expect("Hack's tile is on screen")
    };
    fx.click(&tile).advance(MULTI_CLICK_TIME).settle();
    assert_eq!(shared.borrow().as_ref().expect("open").selection.items.len(), 1, "Hack is selected");

    let sample = fx.by_label("Sample text").expect("the sample bar's field");
    fx.click(&sample).settle();
    fx.type_text("A").type_key(Key::Space, " ").type_text("B").settle();
    run_fired(&mut fx, &shared);
    assert_eq!(shared.borrow().as_ref().expect("open").view.sample, "A B", "the field took the space");
    assert!(fake.registered().is_empty(), "a space typed in the field activates nothing");

    fx.click(&tile).advance(MULTI_CLICK_TIME).settle();
    fx.type_key(Key::Space, " ").settle();
    run_fired(&mut fx, &shared);
    assert!(!fake.registered().is_empty(), "Space in the families activated Hack");
    fx.type_key(Key::Space, " ").settle();
    run_fired(&mut fx, &shared);
    assert!(fake.registered().is_empty(), "Space again deactivated it");
}

/// Opens the sample bar's Samples menu and picks `item`, from the submenu `submenu` when given.
fn pick_sample(fx: &mut Fixture, submenu: Option<&str>, item: &str) {
    let opener = fx.by_label("Samples").expect("the sample bar has the Samples menu");
    fx.click(&opener).settle();
    if let Some(submenu) = submenu {
        let row = fx.by_label(submenu).unwrap_or_else(|| panic!("the Samples menu has {submenu}: {:?}", seen(fx)));
        fx.frame(vec![pointer::moved(row.center())]).idle(1);
        fx.settle();
    }
    let item = menu_item(fx, item);
    fx.click(&item).settle();
}

#[test]
fn a_right_to_left_sample_from_the_samples_menu_is_every_row_s_text_drawn_from_the_row_s_right() {
    let (fonts, ledger) = (temp_folder("rtl-preset"), temp_folder("rtl-preset-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").view.size = 12.0;
    fx.settle();
    // The room each sample containing `part` leaves in its row of the list before and after it.
    let room = |fx: &mut Fixture, part: &str| -> Vec<(f32, f32)> {
        let list = fx.by_label("Font families").expect("the families show").rect;
        fx.frame_clipped_shapes()
            .into_iter()
            .filter_map(|(clip, shape)| match shape {
                craft::egui::Shape::Text(shown) if list.contains(clip.center()) && shown.galley.job.text.contains(part) => {
                    let rect = shown.galley.rect.translate(shown.pos.to_vec2());
                    Some((rect.left() - clip.left(), clip.right() - rect.right()))
                }
                _ => None,
            })
            .collect()
    };

    pick_sample(&mut fx, None, "Pack my box with five dozen liquor jugs.");
    let latin = room(&mut fx, "Pack my box");
    assert!(latin.len() >= 2 && latin.iter().all(|(before, after)| before < after), "a Latin sample starts at the left: {latin:?}");

    pick_sample(&mut fx, Some("Right to Left"), "Arabic and Latin");
    let text = super::samples::RightToLeft::ArabicLatin.text();
    assert_eq!(shared.borrow().as_ref().expect("open").view.sample, text, "the preset is the sample text");
    // Neither font draws Arabic, so the rows show the Latin words between boxes for the rest.
    let mixed = room(&mut fx, "Hello, world!");
    assert!(mixed.len() >= 2 && mixed.iter().all(|(before, after)| before > after), "the sample starts at the right: {mixed:?}");
}

#[test]
fn justified_lines_of_a_wrapped_tile_but_the_last_end_at_the_same_x() {
    let (fonts, ledger) = (temp_folder("justify"), temp_folder("justify-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let text = "Sphinx of black quartz, judge my vow. Pack my box with five dozen liquor jugs.";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.layout = crate::prefs::Layout::Tiles;
        library.view.sample = text.to_owned();
        // Large enough that the tiles set the text smaller, on more lines, and still whole.
        library.view.size = 28.0;
    }
    fx.settle();
    // Where the ink of each line of each tile's sample ends, from the sample's left.
    let ends = |fx: &mut Fixture| -> Vec<Vec<f32>> {
        let list = fx.by_label("Font families").expect("the families show").rect;
        fx.frame_clipped_shapes()
            .into_iter()
            .filter_map(|(clip, shape)| match shape {
                craft::egui::Shape::Text(shown) if list.contains(clip.center()) && shown.galley.job.text == text => Some(
                    shown
                        .galley
                        .rows
                        .iter()
                        .map(|placed| {
                            let ink = placed.glyphs.iter().filter(|glyph| !glyph.chr.is_whitespace());
                            placed.pos.x + ink.map(|glyph| glyph.max_x()).fold(0.0, f32::max)
                        })
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    };
    let spread = |lines: &[f32]| {
        let stretched = &lines[..lines.len() - 1];
        stretched.iter().copied().fold(f32::MIN, f32::max) - stretched.iter().copied().fold(f32::MAX, f32::min)
    };
    let ragged = ends(&mut fx);
    assert!(!ragged.is_empty() && ragged.iter().all(|lines| lines.len() >= 3), "each tile wraps the sample: {ragged:?}");
    assert!(ragged.iter().any(|lines| spread(lines) > 1.0), "at the start, the lines end where their words do: {ragged:?}");

    let select = fx.by_label("Alignment").expect("the sample bar has the alignment select");
    fx.click(&select).settle();
    let tree = fx.tree();
    let justify = ["Justify, Last Line at Start", "Justify, Last Line Centred", "Justify, Last Line at End"];
    let listed = tree.keys().into_iter().filter(|&key| tree.name_of(key).is_some_and(|name| justify.contains(&name))).count();
    assert_eq!(listed, 3, "the select offers the three justified alignments: {:?}", seen(&fx));
    let option = fx.by_label(justify[0]).expect("the select lists Justify, Last Line at Start");
    fx.click(&option).settle();
    assert_eq!(shared.borrow().as_ref().expect("open").view.align, crate::prefs::SampleAlign::JustifyStart);

    let justified = ends(&mut fx);
    assert!(!justified.is_empty(), "the tiles show the sample: {:?}", seen(&fx));
    // The drawn glyphs moved with the lines: each line's mesh ends where its last letter does.
    for (clip, shape) in fx.frame_clipped_shapes() {
        if let craft::egui::Shape::Text(shown) = shape
            && shown.galley.job.text == text
            && clip.width() > 0.0
        {
            for placed in &shown.galley.rows {
                let end = placed.glyphs.iter().filter(|glyph| !glyph.chr.is_whitespace()).map(|glyph| glyph.max_x()).fold(0.0, f32::max);
                assert!((placed.visuals.mesh_bounds.right() - end).abs() < 3.0, "the glyphs are drawn where the line puts them");
            }
        }
    }
    for lines in &justified {
        assert!(spread(lines) <= 1.0, "every line but the last ends at the same x: {lines:?}");
        let last = lines[lines.len() - 1];
        assert!(last < lines[0] - 1.0, "the last line keeps to the start: {lines:?}");
    }
}

/// `font` with `from` in its names spelled `to` (as long) and its `OS/2` weight class `weight`: a
/// family of its own at that weight.
fn reweighed(font: &[u8], from: &str, to: &str, weight: u16) -> Vec<u8> {
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut font = font.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let span = |font: &[u8], tag: &[u8; 4]| {
        let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == tag).expect("the table is there");
        (record, be32(font, record + 8) as usize, be32(font, record + 12) as usize)
    };
    let (_, name_at, name_len) = span(&font, b"name");
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (old, new) in [(from.as_bytes().to_vec(), to.as_bytes().to_vec()), (wide(from), wide(to))] {
        let mut at = name_at;
        while at + old.len() <= name_at + name_len {
            if font[at..at + old.len()] == old[..] {
                font[at..at + old.len()].copy_from_slice(&new);
            }
            at += 1;
        }
    }
    let (_, os2_at, _) = span(&font, b"OS/2");
    font[os2_at + 4..os2_at + 6].copy_from_slice(&weight.to_be_bytes());
    for tag in [b"name", b"OS/2"] {
        let (record, offset, len) = span(&font, tag);
        let mut table = font[offset..offset + len].to_vec();
        table.resize(len.next_multiple_of(4), 0);
        let sum = table.chunks(4).fold(0u32, |sum, w| sum.wrapping_add(be32(w, 0)));
        font[record + 4..record + 8].copy_from_slice(&sum.to_be_bytes());
    }
    font
}

#[test]
fn a_weight_range_from_bold_up_keeps_the_bold_family_and_its_chip_brings_the_others_back() {
    use craft::ui::testing::focus::AccessActionKind;

    let (fonts, ledger) = (temp_folder("look"), temp_folder("look-ledger"));
    std::fs::write(fonts.0.join("Heft-Bold.ttf"), reweighed(HACK_REGULAR, "Hack", "Heft", 700)).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let all = |shared: &Shared| {
        let mut listed = names(shared.borrow_mut().as_mut().expect("open"));
        listed.sort();
        listed
    };
    assert_eq!(all(&shared), ["Hack", "Heft", "Ubuntu"], "the bold family is a family of its own");

    // A window tall enough for the whole filter column; the weight range's lower thumb, set the
    // way assistive technology sets it, to Bold.
    fx.room(vec2(1120.0, 1600.0)).settle();
    let lower = fx.by_label("Weight, Minimum").expect("the Look section offers a weight range");
    let bold = craft_font_library::Measure::Weight.step_of_id("bold").expect("bold is a weight step");
    fx.access(AccessActionKind::SetValue(f64::from(bold)), &lower).settle();
    assert_eq!(all(&shared), ["Heft"], "bold and up keeps the bold family and drops the regular and light ones");

    let chip = fx.by_label("Remove \u{201c}Weight: Bold to Black\u{201d}").expect("the range has its chip");
    fx.click(&chip).settle();
    assert!(!shared.borrow().as_ref().expect("open").view.filtered(), "the chip took out the range");
    assert_eq!(all(&shared), ["Hack", "Heft", "Ubuntu"], "every family shows again");
}

/// Exports the collection `collection` of the library in `shared` into `into` and waits for the
/// outcome.
fn export_collection(
    fx: &mut Fixture,
    shared: &Shared,
    kind: super::export::Kind,
    collection: craft_font_library::MarkId,
    into: PathBuf,
) -> super::export::Outcome {
    shared.borrow_mut().as_mut().expect("open").ask(Action::Export(super::export::Ask::Start { kind, collection, into }));
    let started = Instant::now();
    loop {
        fx.settle();
        if let Some(outcome) = shared.borrow().as_ref().and_then(|library| library.exports.outcome.clone()) {
            return outcome;
        }
        assert!(started.elapsed() < READ_WAIT, "the export ends");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn exporting_a_collection_copies_its_font_files_and_licence_into_a_folder_and_makes_a_web_font_kit() {
    let (fonts, ledger) = (temp_folder("export"), temp_folder("export-ledger"));
    let (into, kit) = (temp_folder("export-into"), temp_folder("export-kit"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    std::fs::write(fonts.0.join("OFL.txt"), "licence").expect("a licence is written");
    std::fs::write(into.0.join("Hack-Regular.ttf"), "already there").expect("a file is in the way");
    let collection = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks.create_collection("Code", 0).expect("the collection is made");
        let faces = view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(id), faces))));
        id
    };
    fx.settle();

    let outcome = export_collection(&mut fx, &shared, super::export::Kind::Files, collection, into.0.clone());
    assert_eq!((outcome.fonts, outcome.licences), (1, 1), "the collection's one font and the licence beside it: {outcome:?}");
    assert!(outcome.failed.is_empty() && outcome.missing == 0, "{outcome:?}");
    assert_eq!(std::fs::read(into.0.join("Hack-Regular 2.ttf")).expect("the font is copied beside the file in the way"), HACK_REGULAR);
    assert!(into.0.join("OFL.txt").is_file(), "the licence is copied");
    assert!(!into.0.join("Ubuntu-Light.ttf").exists(), "a font outside the collection stays");

    shared.borrow_mut().as_mut().expect("open").exports.outcome = None;
    let outcome = export_collection(&mut fx, &shared, super::export::Kind::WebKit, collection, kit.0.clone());
    assert_eq!(outcome.fonts, 1, "{outcome:?}");
    let woff2 = std::fs::read(kit.0.join("Hack-Regular.woff2")).expect("the font is in WOFF2");
    assert!(woff2.starts_with(b"wOF2") && woff2.len() < HACK_REGULAR.len(), "a compressed WOFF2 file");
    let css = std::fs::read_to_string(kit.0.join("fonts.css")).expect("the rules are written");
    assert!(css.contains("url(\"Hack-Regular.woff2\") format(\"woff2\")"), "the rules point at the kit's files: {css}");
    assert!(kit.0.join("OFL.txt").is_file(), "the licence comes along");
}

/// Deletes the files handed to the trash, and records each with how many fonts the activation backend
/// still held as it was handed over.
struct RecordedTrash {
    fake: Arc<Fake>,
    moved: std::sync::Mutex<Vec<(PathBuf, usize)>>,
}

impl super::trash::Trasher for RecordedTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<super::trash::Trashed>, String>> {
        let mut moved = self.moved.lock().expect("the record is open");
        paths
            .iter()
            .map(|path| {
                moved.push((path.clone(), self.fake.registered().len()));
                std::fs::remove_file(path).map(|()| None).map_err(|e| e.to_string())
            })
            .collect()
    }
}

#[test]
fn moving_an_active_family_to_the_trash_deactivates_it_before_its_file_goes() {
    let (fonts, ledger) = (temp_folder("trash"), temp_folder("trash-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let record = Arc::new(RecordedTrash { fake: Arc::clone(&fake), moved: std::sync::Mutex::default() });
    shared.borrow_mut().as_mut().expect("open").set_trasher(record.clone());
    activate_hack(&mut fx, &shared);
    assert!(!fake.registered().is_empty(), "Hack is active");

    let at = family_tile(&fx, "Hack").center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let item = menu_item(&fx, "Move to Trash…");
    fx.click(&item).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    assert!(on_screen(&fx, "Move Hack (1 file) to the Trash?"), "the prompt names what goes: {:?}", seen(&fx));
    assert!(record.moved.lock().expect("open").is_empty(), "nothing moves before the answer");
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    settle_until(&mut fx, |_| !record.moved.lock().expect("open").is_empty());
    assert_eq!(*record.moved.lock().expect("open"), [(fonts.0.join("Hack-Regular.ttf"), 0)], "Hack's file goes once nothing is active");
    assert!(fake.registered().is_empty(), "Hack stays inactive");
}

#[test]
fn move_to_trash_is_off_for_a_system_font_and_says_why() {
    let (fonts, ledger, system) = (temp_folder("trash-system"), temp_folder("trash-system-ledger"), temp_folder("trash-system-fonts"));
    let (_fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let trash = |commands: &Commands| commands.states().get(&LibraryCommand::MoveToTrash.into()).cloned().expect("Move to Trash has a state");

    library.selection = Selection::single(icons);
    commands.update(library, &words);
    assert_eq!(trash(&commands), CommandState::new().enabled(false).hint(words.trash_unmovable.as_str()), "a system font can't go");

    library.selection = Selection::single(family(library, "Hack"));
    commands.update(library, &words);
    assert!(trash(&commands).is_enabled(), "a library font can");
}

// Task f-woff: web fonts in the library.

#[test]
fn a_woff2_file_in_a_library_folder_lists_its_family_draws_its_sample_and_names_its_format() {
    let (fonts, ledger) = (temp_folder("woff2"), temp_folder("woff2-ledger"));
    let plain = include_bytes!("testdata/SliderTest-Variable.ttf");
    let packed = craft::font_subset::encode_woff2(plain, craft::font_subset::Quality::OnDemand).expect("the font is packed");
    std::fs::write(fonts.0.join("SliderTest-Variable.woff2"), packed).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let text = "AAAA";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
        library.view.sample = text.to_owned();
    }
    let drawn = |fx: &Fixture| {
        let tile = family_tile(fx, "Slider Test").rect;
        fx.texts().iter().any(|painted| painted.text == text && tile.intersects(painted.rect))
    };
    settle_until(&mut fx, drawn);
    assert!(drawn(&fx), "the family's tile draws the sample in its face: {:?}", seen(&fx));

    shared.borrow().as_ref().expect("open").settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    fx.settle();
    assert!(on_screen(&fx, "WOFF2"), "the Info tab names the format: {:?}", seen(&fx));
}

#[test]
fn a_woff2_file_without_names_is_activated_under_its_file_name_and_info_says_so() {
    let (fonts, ledger) = (temp_folder("woff2-unnamed"), temp_folder("woff2-unnamed-ledger"));
    let mut plain = include_bytes!("testdata/SliderTest-Variable.ttf").to_vec();
    let tables = usize::from(u16::from_be_bytes([plain[4], plain[5]]));
    let name = (0..tables).map(|i| 12 + 16 * i).find(|&at| plain[at..at + 4] == *b"name").expect("the font has names");
    plain[name + 3] = b'~';
    let packed = craft::font_subset::encode_woff2(&plain, craft::font_subset::Quality::OnDemand).expect("the font is packed");
    std::fs::write(fonts.0.join("From File.woff2"), packed).expect("a font is written");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let unnamed = family(library, "From File");
        library.change_activation(&Target::Families(vec![unnamed.clone()]), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        library.selection = Selection::single(unnamed);
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    }
    let registered: Vec<_> = fake.registered().into_iter().collect();
    assert_eq!(registered.len(), 1, "{registered:?}");
    let copy = std::fs::read(registered[0].file()).expect("the plain font is written");
    assert!(!craft_font_library::check(&copy).is_damaged(), "{:?}", craft_font_library::check(&copy));
    assert_eq!(craft_font_library::read_file(registered[0].file()).expect("it is read").faces[0].family, "From File");

    let says = |fx: &Fixture| seen(fx).iter().any(|text| text.starts_with("The font has no family name inside."));
    settle_until(&mut fx, says);
    assert!(says(&fx), "{:?}", seen(&fx));
}

/// Whether `library` has the face of the family `name` registered from the file at `path`.
fn active_from(library: &Library, name: &str, path: &std::path::Path) -> bool {
    let key = family(library, name);
    let snapshot = &library.snapshot;
    let face = snapshot.family(&key).and_then(|family| snapshot.faces_of(family).first()).map(|face| face.id);
    face.is_some_and(|face| library.activation.state().wanted_in(path).contains(&face))
}

#[test]
fn a_font_in_two_folders_lists_both_copies_in_info_and_use_hide_and_show_pick_the_copy() {
    let (fonts, ledger) = (temp_folder("copies"), temp_folder("copies-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let other = fonts.0.join("Other");
    std::fs::create_dir_all(&other).expect("the folder is made");
    std::fs::write(other.join("Hack-Regular.ttf"), HACK_REGULAR).expect("a copy is written");
    let (first, second) = (fonts.0.join("Hack-Regular.ttf"), other.join("Hack-Regular.ttf"));
    shared.borrow().as_ref().expect("open").service.rescan();
    let copies = |shared: &Shared| {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        let key = family(library, "Hack");
        library.snapshot.family(&key).map_or(0, |family| library.snapshot.family_copies(family))
    };
    settle_until(&mut fx, |_| copies(&shared) == 2);
    assert_eq!(copies(&shared), 2, "the library sees both copies");
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.change_activation(&Target::Families(vec![hack.clone()]), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        library.selection = Selection::single(hack);
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    }
    // Room for the whole Info tab, so its buttons need no scrolling.
    fx.room(vec2(1120.0, 2400.0));
    fx.settle();
    let folder = |path: &std::path::Path| path.parent().expect("in a folder").display().to_string();
    assert!(on_screen(&fx, &folder(&first)) && on_screen(&fx, &folder(&second)), "each copy shows its folder: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Active") && on_screen(&fx, "Not in use"), "each copy says where it stands: {:?}", seen(&fx));
    assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &first), "the shorter path is the copy in use");

    let use_copy = fx.by_label("Use This Copy").expect("the copy not in use can be used");
    fx.click(&use_copy);
    settle_until(&mut fx, |_| active_from(shared.borrow().as_ref().expect("open"), "Hack", &second));
    assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &second), "the picked copy is the active one");

    // The first row is the copy in use; hiding it makes the other the one in use.
    let hide = fx.by_label("Hide This Copy").expect("either copy can be hidden");
    fx.click(&hide);
    settle_until(&mut fx, |fx| on_screen(fx, "Hidden copies"));
    assert!(on_screen(&fx, "Hidden copies"), "the hidden copy is listed apart: {:?}", seen(&fx));
    assert!(fx.by_label("Hide This Copy").is_none(), "the last copy can't be hidden");
    assert_eq!(copies(&shared), 1, "the library leaves the hidden copy out");
    settle_until(&mut fx, |_| active_from(shared.borrow().as_ref().expect("open"), "Hack", &first));
    assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &first), "the font stays active from the copy left");

    let show = fx.by_label("Show").expect("the hidden copy can be shown");
    fx.click(&show);
    settle_until(&mut fx, |fx| !on_screen(fx, "Hidden copies"));
    assert!(!on_screen(&fx, "Hidden copies"), "nothing is hidden: {:?}", seen(&fx));
    assert_eq!(copies(&shared), 2, "the library lists both copies again");
}

/// Settles the window until `done` holds of the library, or the read wait is over.
pub(super) fn settle_library_until(fx: &mut Fixture, shared: &Shared, done: impl Fn(&Library) -> bool) {
    let started = Instant::now();
    while !shared.borrow().as_ref().is_some_and(&done) && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    fx.settle();
}

#[test]
fn a_font_file_dropped_on_a_collection_is_copied_into_the_standard_folder_and_joins_the_collection() {
    let (fonts, ledger, incoming) = (temp_folder("import"), temp_folder("import-ledger"), temp_folder("import-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.library.standard_folder = Some(fonts.0.clone()));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let dropped = incoming.0.join("egui-icons.ttf");
    std::fs::write(&dropped, EGUI_ICONS).expect("a font is written");
    let collection = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks.create_collection("Emoji", 0).expect("the collection is made");
        library.ask(Action::Import { paths: vec![dropped.clone()], mark: Some(Mark::Collection(id)) });
        id
    };
    let copy = fonts.0.join("egui-icons.ttf");
    // The family of the copy's first face, once the library has read it.
    let imported = |library: &Library| {
        let file = library.snapshot.files.iter().find(|file| file.key.path == copy)?;
        let face = library.snapshot.face(file.faces.first()?.id)?;
        library.snapshot.family_of(face).filter(|family| family.in_library()).map(|family| family.key.clone())
    };
    let listed = |library: &Library| imported(library).is_some();
    settle_library_until(&mut fx, &shared, listed);

    assert_eq!(std::fs::read(&copy).ok().as_deref(), Some(EGUI_ICONS), "the file is copied under its own name");
    assert!(dropped.is_file(), "the dropped file stays where it was");
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let family = imported(library).expect("the family is in the library");
    let faces = view::faces_of(&library.snapshot, &[family]);
    let members = &library.marks.data().collections.iter().find(|c| c.id == collection).expect("the collection").members;
    assert!(!faces.is_empty() && faces.iter().all(|face| members.contains(face)), "the collection holds the imported family");
    drop(held);
    assert!(fx.texts().iter().any(|painted| painted.text.starts_with("Imported 1 font into")), "the note says so: {:?}", seen(&fx));
}

#[test]
fn importing_a_font_already_in_the_standard_folder_asks_and_skip_leaves_the_folder_as_it_was() {
    let (fonts, ledger, incoming) = (temp_folder("import-again"), temp_folder("import-again-ledger"), temp_folder("import-again-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.library.standard_folder = Some(fonts.0.clone()));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let before = |folder: &std::path::Path| {
        let mut files: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(folder)
            .expect("listed")
            .filter_map(Result::ok)
            .map(|e| (e.path(), std::fs::read(e.path()).unwrap_or_default()))
            .collect();
        files.sort();
        files
    };
    let was = before(&fonts.0);
    let dropped = incoming.0.join("Hack-Regular.ttf");
    std::fs::write(&dropped, HACK_REGULAR).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![dropped], mark: None });
    let started = Instant::now();
    while !on_screen(&fx, "Fonts Already in the Library") && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    assert!(on_screen(&fx, "Fonts Already in the Library"), "the dialog asks: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Replace the file in the import folder"), "Replace is offered for a font in the import folder");
    let working = || shared.borrow().as_ref().expect("open").working();
    assert!(working(), "an update waits for the import before it closes the app");

    let skip = fx.by_label("Skip them").unwrap_or_else(|| panic!("Skip is offered: {:?}", seen(&fx)));
    fx.click(&skip).settle();
    let import = fx.by_label("Import").unwrap_or_else(|| panic!("the dialog's Import button: {:?}", seen(&fx)));
    fx.click(&import).settle();
    let started = Instant::now();
    while !on_screen(&fx, "1 font skipped.") && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    assert!(!on_screen(&fx, "Fonts Already in the Library"), "the dialog is closed");
    assert!(on_screen(&fx, "1 font skipped."), "the note says the font was skipped: {:?}", seen(&fx));
    assert_eq!(before(&fonts.0), was, "the standard folder is unchanged");
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
    assert!(!working(), "the import is over");
}

/// #27: a font opened from the file manager is copied in unless the library or the system has it, and shows selected
/// whatever the list was narrowed to. Opening a file the library reads asks nothing.
#[test]
fn a_font_file_opened_from_the_file_manager_shows_selected_and_is_copied_only_when_it_is_new() {
    #[derive(Clone, Copy, Debug)]
    enum From {
        Outside,
        /// From outside, with "skip" for the fonts the library has.
        Skipped,
        Library,
        System,
        /// Installed, while the list leaves the system's fonts out.
        HiddenSystem,
    }
    for (from, name, bytes, family, copies) in [
        (From::Outside, "egui-icons.ttf", EGUI_ICONS, "emoji", 1),
        (From::Outside, "Same Hack.ttf", HACK_REGULAR, "Hack", 0),
        (From::Skipped, "Same Hack.ttf", HACK_REGULAR, "Hack", 0),
        (From::Library, "Hack-Regular.ttf", HACK_REGULAR, "Hack", 0),
        (From::System, "Emoji.ttf", NOTO_EMOJI_REGULAR, "Noto Emoji", 0),
        (From::HiddenSystem, "Emoji.ttf", NOTO_EMOJI_REGULAR, "Noto Emoji", 0),
    ] {
        let (fonts, ledger, outside, system) =
            (temp_folder("open"), temp_folder("open-ledger"), temp_folder("open-from"), temp_folder("open-system"));
        let prefs = settings();
        prefs.lock().update(|prefs| {
            prefs.library.standard_folder = Some(fonts.0.clone());
            prefs.import.in_library =
                if matches!(from, From::Skipped) { crate::prefs::InLibrary::Skip } else { crate::prefs::InLibrary::UseExisting };
            prefs.import.in_library_silent = !matches!(from, From::Library | From::System);
            prefs.library.show_system = !matches!(from, From::HiddenSystem);
        });
        let opened = match from {
            From::Outside | From::Skipped => &outside,
            From::Library => &fonts,
            From::System | From::HiddenSystem => &system,
        };
        let opened = opened.0.join(name);
        std::fs::write(&opened, bytes).expect("a font is written");
        let other = system.0.join("Other.ttf");
        std::fs::write(&other, EGUI_ICONS).expect("a font is written");
        let installed = if matches!(from, From::System | From::HiddenSystem) { vec![opened.clone(), other.clone()] } else { Vec::new() };
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), installed, prefs);
        let files = || std::fs::read_dir(&fonts.0).expect("listed").count();
        let before = files();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.search = "ubuntu".to_owned();
            library.place = Place::Library(View::Favourites);
            library.ask(Action::OpenFonts(vec![opened]));
        }
        settle_library_until(&mut fx, &shared, |library| !library.selection.items.is_empty());

        assert!(!on_screen(&fx, "Fonts Already in the Library"), "{from:?} {name}: nothing is asked");
        assert_eq!(files(), before + copies, "{from:?} {name}: files in the library's folder");
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let selected: Vec<FamilyKey> = library.selection.items.to_vec();
        let [key] = selected.as_slice() else { panic!("{from:?} {name}: one family is selected, not {selected:?}") };
        let shown = library.snapshot.family(key).map(|family| family.name.to_string()).expect("the family is in the library");
        assert!(names(library).contains(&shown), "{from:?} {name}: the list shows {shown}");
        assert_eq!(shown, family, "{from:?} {name}: the family opened is the one selected");
        let lists_other = library.snapshot.files.iter().any(|file| file.key.path == other);
        assert_eq!(lists_other, matches!(from, From::System), "{from:?} {name}: the system's other fonts stay as the settings have them");
    }
}

/// The library learns that a font is an emoji font only once it has read its characters.
#[test]
fn an_opened_emoji_font_stays_listed_once_the_library_knows_what_it_is() {
    let (fonts, ledger, system) = (temp_folder("open-late"), temp_folder("open-late-ledger"), temp_folder("open-late-system"));
    let emoji = system.0.join("Emoji.ttf");
    std::fs::write(&emoji, NOTO_EMOJI_REGULAR).expect("a font is written");
    let (mut fx, shared) = open_library_over(&fonts, &ledger, &Arc::new(Fake::default()), vec![emoji.clone()]);
    shared.borrow_mut().as_mut().expect("open").ask(Action::OpenFonts(vec![emoji]));
    let known = |library: &Library| !library.view.filters.categories.is_empty();
    settle_library_until(&mut fx, &shared, known);

    for searched in [false, true] {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            super::import::show_as_text(library);
            if searched {
                library.place = Place::Library(View::Favourites);
            }
        }
        fx.settle();
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        assert_eq!(known(library), !searched, "the filter follows only while the list is as it was shown");
        assert_eq!(names(library).contains(&"Noto Emoji".to_owned()), !searched);
    }
}

/// A font with a file in two folders shows in the folder of the file that was opened, also when
/// the library reads that folder through a link.
#[test]
fn an_opened_copy_shows_in_its_own_folder() {
    for (linked, second) in [(false, false), (false, true), (cfg!(unix), true)] {
        let (fonts, ledger, outside) = (temp_folder("open-copy"), temp_folder("open-copy-ledger"), temp_folder("open-copy-from"));
        let (folder, link) = (outside.0.join("Second"), outside.0.join("Link"));
        std::fs::create_dir(&folder).expect("a folder is made");
        std::fs::write(folder.join("Hack-Regular.ttf"), HACK_REGULAR).expect("a font is written");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&folder, &link).expect("the link is made");
        let added = if linked { link } else { folder.clone() };
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        shared.borrow_mut().as_mut().expect("open").add_folders(vec![added.clone()]);
        settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path.starts_with(&added)));

        let (opened, shown) = if second { (&folder, &added) } else { (&fonts.0, &fonts.0) };
        shared.borrow_mut().as_mut().expect("open").ask(Action::OpenFonts(vec![opened.join("Hack-Regular.ttf")]));
        settle_library_until(&mut fx, &shared, |library| !library.selection.items.is_empty());
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert_eq!(library.place, Place::Library(View::Folder(shown.clone())), "linked {linked}, second {second}");
        assert!(!on_screen(&fx, "Fonts Already in the Library"), "linked {linked}: nothing is asked");
    }
}

/// A second copy of an opened font shows in the folder it was copied to, once the library reads it.
#[test]
fn an_opened_font_copied_as_a_duplicate_shows_in_the_folder_of_the_copy() {
    let (fonts, ledger, outside) = (temp_folder("open-twice"), temp_folder("open-twice-ledger"), temp_folder("open-twice-from"));
    let first = outside.0.join("First");
    std::fs::create_dir(&first).expect("a folder is made");
    let opened = outside.0.join("Icons.ttf");
    for path in [&first.join("Icons.ttf"), &opened] {
        std::fs::write(path, EGUI_ICONS).expect("a font is written");
    }
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.library.standard_folder = Some(fonts.0.clone());
        prefs.import.in_library = crate::prefs::InLibrary::Duplicate;
        prefs.import.in_library_silent = true;
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    shared.borrow_mut().as_mut().expect("open").add_folders(vec![first.clone()]);
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path.starts_with(&first)));

    shared.borrow_mut().as_mut().expect("open").ask(Action::OpenFonts(vec![opened]));
    settle_library_until(&mut fx, &shared, |library| !library.selection.items.is_empty());
    assert!(fonts.0.join("Icons.ttf").exists(), "the font is copied");
    assert_shown_in(&shared, "emoji", &fonts.0);
}

/// Asserts that only `family` is selected, in the list of `folder`.
fn assert_shown_in(shared: &Shared, family: &str, folder: &Path) {
    let library = shared.borrow();
    let library = library.as_ref().expect("open");
    let selected: Vec<_> =
        library.selection.items.iter().filter_map(|key| library.snapshot.family(key)).map(|family| family.name.to_string()).collect();
    assert_eq!(selected, [family]);
    assert_eq!(library.place, Place::Library(View::Folder(folder.to_path_buf())));
}

/// The library reads a hidden file through a link of another name: opening the file shows that font.
#[cfg(unix)]
#[test]
fn an_opened_file_the_library_reads_under_another_name_is_only_shown() {
    let (fonts, ledger) = (temp_folder("open-alias"), temp_folder("open-alias-ledger"));
    let (hidden, alias) = (fonts.0.join(".Actual.ttf"), fonts.0.join("Alias.ttf"));
    std::fs::write(&hidden, EGUI_ICONS).expect("a font is written");
    std::os::unix::fs::symlink(&hidden, &alias).expect("the link is made");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == alias));
    let files = || std::fs::read_dir(&fonts.0).expect("listed").count();
    let before = files();

    shared.borrow_mut().as_mut().expect("open").ask(Action::OpenFonts(vec![hidden]));
    settle_library_until(&mut fx, &shared, |library| !library.selection.items.is_empty());
    assert!(!on_screen(&fx, "Fonts Already in the Library"), "nothing is asked");
    assert_eq!(files(), before, "nothing is copied");
    assert_shown_in(&shared, "emoji", &fonts.0);
}

#[test]
fn an_opened_font_the_library_has_is_shown_without_an_import_folder_and_a_new_one_asks_for_it() {
    #[derive(Clone, Copy, Debug)]
    enum ImportFolder {
        /// None is chosen, and the app has none of its own.
        None,
        /// The standard folder is gone, as on a drive that is not connected.
        Gone,
        /// A file is in the place of the app's own folder, so it can't be made.
        Blocked,
    }
    for (state, together) in
        [ImportFolder::None, ImportFolder::Gone, ImportFolder::Blocked].into_iter().flat_map(|state| [(state, false), (state, true)])
    {
        let (fonts, ledger, outside) = (temp_folder("open-no"), temp_folder("open-no-ledger"), temp_folder("open-no-from"));
        let (gone, blocked) = (outside.0.join("Gone"), outside.0.join("Blocked"));
        std::fs::write(&blocked, "a file").expect("a file is written");
        let said = match state {
            ImportFolder::None => "Choose a Standard Font Folder".to_owned(),
            ImportFolder::Gone => "is missing, so nothing was imported.".to_owned(),
            ImportFolder::Blocked => std::fs::create_dir_all(&blocked).expect_err("a file is there").to_string(),
        };
        let prefs = settings();
        if matches!(state, ImportFolder::Gone) {
            prefs.lock().update(|prefs| prefs.library.standard_folder = Some(gone.clone()));
        }
        let (known, new) = (fonts.0.join("Hack-Regular.ttf"), outside.0.join("egui-icons.ttf"));
        std::fs::write(&known, HACK_REGULAR).expect("a font is written");
        std::fs::write(&new, EGUI_ICONS).expect("a font is written");
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
        if matches!(state, ImportFolder::Blocked) {
            shared.borrow_mut().as_mut().expect("open").import.default_folder = Some(blocked);
        }
        let open = |paths: Vec<PathBuf>| shared.borrow_mut().as_mut().expect("open").ask(Action::OpenFonts(paths));
        let on_page = |fx: &Fixture| seen(fx).iter().any(|text| text.contains(&said));

        open(if together { vec![new.clone(), known] } else { vec![known] });
        settle_library_until(&mut fx, &shared, |library| !library.selection.items.is_empty());
        assert_eq!(shared.borrow().as_ref().expect("open").selection.items.len(), 1, "{state:?}, together {together}: the known font is selected");
        if !together {
            assert!(!on_page(&fx), "{state:?}: it needs no folder: {:?}", seen(&fx));
            open(vec![new]);
        }
        let started = Instant::now();
        while !on_page(&fx) && started.elapsed() < READ_WAIT {
            std::thread::sleep(Duration::from_millis(50));
            fx.settle();
        }
        assert!(on_page(&fx), "{state:?}, together {together}: a new font needs the folder: {:?}", seen(&fx));
        assert!(!gone.exists(), "{state:?}: the folder that is gone is not made again");
    }
}

#[test]
fn an_opened_font_the_library_leaves_out_does_not_keep_the_next_one_from_being_shown() {
    let (fonts, ledger, outside) = (temp_folder("open-dot"), temp_folder("open-dot-ledger"), temp_folder("open-dot-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.library.standard_folder = Some(fonts.0.clone()));
    let (hidden, known) = (outside.0.join(".Icons.ttf"), fonts.0.join("Hack-Regular.ttf"));
    std::fs::write(&hidden, EGUI_ICONS).expect("a font is written");
    std::fs::write(&known, HACK_REGULAR).expect("a font is written");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let open = |path: PathBuf| shared.borrow_mut().as_mut().expect("open").ask(Action::OpenFonts(vec![path]));
    open(hidden);
    settle_library_until(&mut fx, &shared, |_| fonts.0.join(".Icons.ttf").exists());
    open(known);
    settle_library_until(&mut fx, &shared, |library| !library.selection.items.is_empty());

    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let shown: Vec<_> = library.selection.items.iter().filter_map(|key| library.snapshot.family(key)).map(|family| family.name.to_string()).collect();
    assert_eq!(shown, ["Hack"], "the font opened next is selected");
}

#[test]
fn a_font_file_dropped_on_a_library_subfolder_is_copied_into_that_folder_on_disk_without_asking_for_a_standard_folder() {
    let (fonts, ledger, incoming) = (temp_folder("import-into"), temp_folder("import-into-ledger"), temp_folder("import-into-from"));
    let sub = fonts.0.join("Display");
    std::fs::create_dir_all(&sub).expect("the subfolder is made");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    let dropped = incoming.0.join("egui-icons.ttf");
    std::fs::write(&dropped, EGUI_ICONS).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::ImportInto { paths: vec![dropped.clone()], folder: sub.clone() });
    let copy = sub.join("egui-icons.ttf");
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == copy));

    assert_eq!(std::fs::read(&copy).ok().as_deref(), Some(EGUI_ICONS), "the file is in the folder it was dropped on");
    assert!(!on_screen(&fx, "Choose a Standard Font Folder"), "no folder is asked for: {:?}", seen(&fx));
    assert!(shared.borrow().as_ref().expect("open").standard_folder().is_none(), "the standard folder is left as it was");
}

#[test]
fn with_the_question_turned_off_a_font_already_in_the_library_is_handled_as_the_settings_say_without_asking() {
    let (fonts, ledger, incoming) = (temp_folder("import-silent"), temp_folder("import-silent-ledger"), temp_folder("import-silent-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.library.standard_folder = Some(fonts.0.clone());
        prefs.import.in_library_silent = true;
        prefs.import.in_library = crate::prefs::InLibrary::Skip;
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let dropped = incoming.0.join("Hack-Regular.ttf");
    std::fs::write(&dropped, HACK_REGULAR).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![dropped], mark: None });
    let mut asked = false;
    let started = Instant::now();
    while !on_screen(&fx, "1 font skipped.") && started.elapsed() < READ_WAIT {
        asked |= on_screen(&fx, "Fonts Already in the Library");
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    assert!(on_screen(&fx, "1 font skipped."), "the font is skipped as the settings say: {:?}", seen(&fx));
    assert!(!asked, "the dialog never asked");
}

#[test]
fn a_folder_imported_with_its_structure_kept_lands_under_its_name_in_the_import_folder_and_in_the_day_s_collection() {
    let (fonts, ledger, incoming) = (temp_folder("import-tree"), temp_folder("import-tree-ledger"), temp_folder("import-tree-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.library.standard_folder = Some(fonts.0.clone());
        prefs.import.folders = crate::prefs::FolderImport::CopyKeepingStructure;
        prefs.import.new_collection = true;
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let inner = incoming.0.join("Static");
    std::fs::create_dir_all(&inner).expect("the subfolder is made");
    std::fs::write(inner.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![incoming.0.clone()], mark: None });
    let name = incoming.0.file_name().expect("the folder's name");
    let copy = fonts.0.join(name).join("Static").join("egui-icons.ttf");
    let collected = |library: &Library| {
        let Some(file) = library.snapshot.files.iter().find(|file| file.key.path == copy) else { return false };
        library.marks.data().collections.iter().any(|c| c.name.starts_with("Imported ") && file.faces.iter().all(|face| c.members.contains(&face.id)))
    };
    settle_library_until(&mut fx, &shared, collected);

    assert!(copy.is_file(), "the font keeps its subfolder under the folder's name");
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert!(collected(library), "the day's collection holds the imported font");
    assert!(!library.marks.data().folders.iter().any(|f| f.path == incoming.0), "the folder itself is not added to the library");
}

/// Waits until the screen shows `text`.
fn wait_for_text(fx: &mut Fixture, text: &str) {
    let started = Instant::now();
    while !on_screen(fx, text) && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
}

/// Answers the open question of the import with `choice` (when given) and its Import button.
fn answer_import(fx: &mut Fixture, choice: Option<&str>) {
    wait_for_text(fx, "Fonts Already in the Library");
    if let Some(choice) = choice {
        let radio = fx.by_label(choice).unwrap_or_else(|| panic!("{choice} is offered: {:?}", seen(fx)));
        fx.click(&radio).settle();
    }
    let import = fx.by_label("Import").unwrap_or_else(|| panic!("the dialog's Import button: {:?}", seen(fx)));
    fx.click(&import).settle();
}

#[test]
fn the_import_page_saves_its_choices_and_the_library_page_names_the_own_import_folder_while_no_standard_folder_is_chosen() {
    let (fonts, ledger, own) = (temp_folder("import-page"), temp_folder("import-page-ledger"), temp_folder("import-page-own"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let own_folder = own.0.join("Imported fonts");
    shared.borrow_mut().as_mut().expect("open").import.default_folder = Some(own_folder.clone());

    open_settings_page(&mut fx, &shared, "Library");
    let path = own_folder.display().to_string();
    assert!(fx.texts().iter().any(|painted| painted.text == path), "the Library page shows the own folder: {:?}", seen(&fx));
    assert!(on_screen(&fx, "(FontCraft’s own folder)"), "and says it is the app's own: {:?}", seen(&fx));

    settings_page(&mut fx, "Import");
    let before = prefs.lock().get().import.clone();
    let activate = fx.by_label("Activate imported fonts").unwrap_or_else(|| panic!("the setting is named: {:?}", seen(&fx)));
    fx.click(&activate).settle();
    let together = fx.by_label("Copy all its fonts into the import folder, together").expect("the choice is listed");
    fx.click(&together).settle();
    let silent = fx.by_label("Don't ask if a font is already in the library").expect("the check box is listed");
    fx.click(&silent).settle();
    fx.settle();
    let now = prefs.lock().get().import.clone();
    assert!(!before.activate && now.activate, "Activate imported fonts is saved");
    assert_ne!(before.folders, now.folders, "the folder choice is saved");
    assert!(now.in_library_silent, "the question is off: {now:?}");
    assert!(
        fx.by_label("What to do with the fonts from the same place").is_some() && fx.by_label("What to do with them").is_some(),
        "each choice group is named for what it chooses: {:?}",
        seen(&fx)
    );
}

#[test]
fn with_the_question_off_importing_a_known_font_makes_a_numbered_copy_that_is_active_in_the_day_s_one_collection_and_says_nothing() {
    let (fonts, ledger, incoming) = (temp_folder("import-copy"), temp_folder("import-copy-ledger"), temp_folder("import-copy-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.library.standard_folder = Some(fonts.0.clone());
        prefs.import.in_library_silent = true;
        prefs.import.in_library = crate::prefs::InLibrary::Duplicate;
        prefs.import.activate = true;
        prefs.import.report = false;
        prefs.import.new_collection = true;
    });
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs);
    let known = incoming.0.join("Hack-Regular.ttf");
    std::fs::write(&known, HACK_REGULAR).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![known], mark: None });
    let numbered = fonts.0.join("Hack-Regular 2.ttf");
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == numbered));
    assert!(numbered.is_file(), "the copy has a number after its name");

    // A second import on the same day goes into the same collection.
    let fresh = incoming.0.join("egui-icons.ttf");
    std::fs::write(&fresh, EGUI_ICONS).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![fresh], mark: None });
    let icons = fonts.0.join("egui-icons.ttf");
    let collected = |library: &Library| {
        let Some(file) = library.snapshot.files.iter().find(|file| file.key.path == icons) else { return false };
        library.marks.data().collections.iter().any(|c| c.name.starts_with("Imported ") && file.faces.iter().all(|face| c.members.contains(&face.id)))
    };
    settle_library_until(&mut fx, &shared, collected);
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let days: Vec<_> = library.marks.data().collections.iter().filter(|c| c.name.starts_with("Imported ")).collect();
    assert_eq!(days.len(), 1, "one collection holds both imports: {:?}", days.iter().map(|c| &c.name).collect::<Vec<_>>());
    assert!(days[0].members.len() >= 2, "it holds the fonts of both imports");
    assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the activation");
    assert!(!fake.registered().is_empty(), "the imported fonts are active");
    drop(held);
    assert!(!fx.texts().iter().any(|painted| painted.text.starts_with("Imported 1 font")), "and none shows: {:?}", seen(&fx));
}

#[test]
fn a_font_the_library_reads_from_that_very_file_asks_and_read_again_says_so_while_a_font_from_another_library_folder_can_be_copied() {
    let (fonts, ledger) = (temp_folder("import-same"), temp_folder("import-same-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.library.standard_folder = Some(fonts.0.clone()));
    let sub = fonts.0.join("Display");
    std::fs::create_dir_all(&sub).expect("the subfolder is made");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let hack = fonts.0.join("Hack-Regular.ttf");

    // Dropped where it already lies in the import folder: nothing to copy, so no Copy.
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![hack.clone()], mark: None });
    wait_for_text(&mut fx, "Fonts Already in the Library");
    assert!(on_screen(&fx, "1 font you are importing is already in the library from the same place."), "{:?}", seen(&fx));
    assert!(!on_screen(&fx, "Copy it into this folder too"), "a font in the target folder is not offered a copy: {:?}", seen(&fx));
    answer_import(&mut fx, Some("Read the font again (it may have changed)"));
    wait_for_text(&mut fx, "1 font was already in the library.");
    assert!(on_screen(&fx, "1 font was already in the library."), "the note says so: {:?}", seen(&fx));

    // Dragged from one library folder onto another, it can be copied there.
    shared.borrow_mut().as_mut().expect("open").ask(Action::ImportInto { paths: vec![hack.clone()], folder: sub.clone() });
    wait_for_text(&mut fx, "Copy it into this folder too");
    assert!(on_screen(&fx, "Copy it into this folder too"), "a copy is offered: {:?}", seen(&fx));
    answer_import(&mut fx, Some("Copy it into this folder too"));
    let copy = sub.join("Hack-Regular.ttf");
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == copy));
    assert!(copy.is_file() && hack.is_file(), "the font is in both folders");
}

#[test]
fn the_first_import_with_no_standard_folder_makes_the_own_folder_and_adds_it_and_a_folder_copied_together_loses_its_subfolders() {
    let (fonts, ledger, incoming, own) =
        (temp_folder("import-own"), temp_folder("import-own-ledger"), temp_folder("import-own-from"), temp_folder("import-own-data"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.import.folders = crate::prefs::FolderImport::CopyTogether);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let own_folder = own.0.join("Imported fonts");
    shared.borrow_mut().as_mut().expect("open").import.default_folder = Some(own_folder.clone());
    let inner = incoming.0.join("Static");
    std::fs::create_dir_all(&inner).expect("the subfolder is made");
    std::fs::write(inner.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
    assert!(!own_folder.exists(), "the own folder is not there yet");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![incoming.0.clone()], mark: None });
    let copy = own_folder.join("egui-icons.ttf");
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == copy));

    assert!(copy.is_file(), "the font is copied into the own folder with no subfolder");
    assert!(!own_folder.join("Static").exists(), "the subfolder is not kept");
    assert!(!on_screen(&fx, "Choose a Standard Font Folder"), "nothing is asked: {:?}", seen(&fx));
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert!(library.standard_folder().is_none(), "no standard folder is made");
    assert!(library.marks.data().folders.iter().any(|f| f.path == own_folder), "the own folder is in the library");
}

#[test]
fn replace_set_to_never_ask_leaves_a_same_named_file_in_a_dropped_on_library_folder_alone() {
    let (fonts, ledger, incoming, own) =
        (temp_folder("import-keep"), temp_folder("import-keep-ledger"), temp_folder("import-keep-from"), temp_folder("import-keep-data"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.import.in_library_silent = true;
        prefs.import.in_library = crate::prefs::InLibrary::Replace;
    });
    let sub = fonts.0.join("Display");
    std::fs::create_dir_all(&sub).expect("the subfolder is made");
    let mine = sub.join("Hack-Regular.ttf");
    std::fs::write(&mine, EGUI_ICONS).expect("the user's font is written");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    shared.borrow_mut().as_mut().expect("open").import.default_folder = Some(own.0.join("Imported fonts"));
    let dropped = incoming.0.join("Hack-Regular.ttf");
    std::fs::write(&dropped, HACK_REGULAR).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::ImportInto { paths: vec![dropped], folder: sub.clone() });
    wait_for_text(&mut fx, "1 font was already in the library.");
    assert!(on_screen(&fx, "1 font was already in the library."), "the existing font is used: {:?}", seen(&fx));
    assert_eq!(std::fs::read(&mine).ok().as_deref(), Some(EGUI_ICONS), "the user's file outside the import folder is not written over");
}

#[test]
fn replace_set_to_never_ask_keeps_both_when_the_file_in_the_import_folder_is_a_different_font_of_the_same_name() {
    let (fonts, ledger, incoming) = (temp_folder("import-name"), temp_folder("import-name-ledger"), temp_folder("import-name-from"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.library.standard_folder = Some(fonts.0.clone());
        prefs.import.in_library_silent = true;
        prefs.import.in_library = crate::prefs::InLibrary::Replace;
    });
    let mine = fonts.0.join("Regular.ttf");
    std::fs::write(&mine, EGUI_ICONS).expect("the user's font is written");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let other: &[u8] = include_bytes!("testdata/SliderTest-Variable.ttf");
    let dropped = incoming.0.join("Regular.ttf");
    std::fs::write(&dropped, other).expect("another font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![dropped], mark: None });
    let numbered = fonts.0.join("Regular 2.ttf");
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == numbered));
    assert_eq!(std::fs::read(&mine).ok().as_deref(), Some(EGUI_ICONS), "the other font's file is not written over");
    assert_eq!(std::fs::read(&numbered).ok().as_deref(), Some(other), "the new font is kept under a numbered name");
}

#[test]
fn replace_set_to_never_ask_still_replaces_in_the_import_folder_when_another_font_of_the_batch_is_elsewhere() {
    let (fonts, ledger, incoming) = (temp_folder("import-mixed"), temp_folder("import-mixed-ledger"), temp_folder("import-mixed-from"));
    let import_folder = fonts.0.join("Std");
    std::fs::create_dir_all(&import_folder).expect("the import folder is made");
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.library.standard_folder = Some(import_folder.clone());
        prefs.import.in_library_silent = true;
        prefs.import.in_library = crate::prefs::InLibrary::Replace;
    });
    let old = import_folder.join("Hack-Regular.ttf");
    std::fs::write(&old, HACK_REGULAR).expect("the old copy is written");
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let changed = edited(HACK_REGULAR);
    let (hack, ubuntu) = (incoming.0.join("Hack-Regular.ttf"), incoming.0.join("Ubuntu-Light.ttf"));
    std::fs::write(&hack, &changed).expect("a changed copy is written");
    std::fs::write(&ubuntu, UBUNTU_LIGHT).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::Import { paths: vec![hack, ubuntu], mark: None });
    let started = Instant::now();
    while std::fs::read(&old).ok().as_deref() != Some(changed.as_slice()) && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    assert!(std::fs::read(&old).ok().as_deref() == Some(changed.as_slice()), "the file in the import folder is replaced: {:?}", seen(&fx));
    assert!(!import_folder.join("Ubuntu-Light.ttf").exists(), "the font that is elsewhere is not copied");
}

#[test]
fn a_drop_on_a_folder_that_is_gone_says_so_and_does_not_make_it_again() {
    let (fonts, ledger, incoming) = (temp_folder("import-gone"), temp_folder("import-gone-ledger"), temp_folder("import-gone-from"));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    let gone = fonts.0.join("Gone");
    let dropped = incoming.0.join("egui-icons.ttf");
    std::fs::write(&dropped, EGUI_ICONS).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::ImportInto { paths: vec![dropped], folder: gone.clone() });
    let said = format!("The folder {} is missing, so nothing was imported.", gone.display());
    wait_for_text(&mut fx, &said);
    assert!(on_screen(&fx, &said), "the note says so: {:?}", seen(&fx));
    assert!(!gone.exists(), "the folder is not made again");
}

#[test]
fn files_dropped_on_a_library_folder_row_in_the_sidebar_are_copied_into_that_folder() {
    let (fonts, ledger, incoming) = (temp_folder("import-row"), temp_folder("import-row-ledger"), temp_folder("import-row-from"));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    let dropped = incoming.0.join("egui-icons.ttf");
    std::fs::write(&dropped, EGUI_ICONS).expect("a font is written");
    let (row, _) = sidebar_row(&fx, &sidebar::folder_name(&fonts.0)).unwrap_or_else(|| panic!("the folder is in the sidebar: {:?}", seen(&fx)));
    craft::ui::runtime::windows::WindowHost::of(fx.ctx()).inject_files(craft::egui::ViewportId::ROOT, Some(row.center()), vec![dropped], true);
    fx.run_injected().settle();
    let copy = fonts.0.join("egui-icons.ttf");
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == copy));
    assert_eq!(std::fs::read(&copy).ok().as_deref(), Some(EGUI_ICONS), "the file is in the folder whose row it was dropped on");
}

// Task f-group.
#[test]
fn turning_off_grouping_lists_each_style_of_a_family_by_name_and_turning_it_on_brings_the_family_back() {
    let (fonts, ledger) = (temp_folder("grouping"), temp_folder("grouping-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let styles: Vec<String> = {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        let key = family(library, "Slider Test");
        let family = library.snapshot.family(&key).expect("the family is in the snapshot");
        library.snapshot.faces_of(family).iter().map(|face| format!("Slider Test {}", face.style)).collect()
    };
    assert!(styles.len() >= 3, "the family has three styles or more: {styles:?}");
    let slider = |shared: &Shared| -> Vec<String> {
        let mut listed = names(shared.borrow_mut().as_mut().expect("open"));
        listed.retain(|name| name.starts_with("Slider Test"));
        listed.sort();
        listed
    };
    let wait_for = |fx: &mut Fixture, want: &[String]| {
        let started = Instant::now();
        while slider(&shared) != want && started.elapsed() < READ_WAIT {
            std::thread::sleep(Duration::from_millis(50));
            fx.settle();
        }
    };
    assert_eq!(slider(&shared), ["Slider Test"], "the styles are one family at first");
    let selected = |shared: &Shared| -> Vec<String> {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        library.selection.items.iter().filter_map(|key| library.snapshot.family(key)).map(|family| family.name.to_string()).collect()
    };
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
    }

    open_settings_page(&mut fx, &shared, "Font list");
    let check = fx.by_label("Group styles into families").unwrap_or_else(|| panic!("the setting is named: {:?}", seen(&fx)));
    fx.click(&check).settle();
    assert!(!prefs.lock().get().library.group_families, "the choice is in the settings");
    let mut each = styles.clone();
    each.sort();
    wait_for(&mut fx, &each);
    assert_eq!(slider(&shared), each, "each style is an entry, named by family and style");
    let one = selected(&shared);
    assert!(one.len() == 1 && each.contains(&one[0]), "the selection moves to one of the family's styles: {one:?}");

    let check = fx.by_label("Group styles into families").expect("the setting is still shown");
    fx.click(&check).settle();
    assert!(prefs.lock().get().library.group_families, "the choice is in the settings");
    wait_for(&mut fx, &["Slider Test".to_owned()]);
    assert_eq!(slider(&shared), ["Slider Test"], "the styles are one family again");
    assert_eq!(selected(&shared), ["Slider Test"], "the selection moves back to the family");
}

// Task f-caches: other apps' font caches.

/// Records the paths handed to the trash.
#[derive(Default)]
struct PathTrash(std::sync::Mutex<Vec<PathBuf>>);

impl super::trash::Trasher for PathTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<super::trash::Trashed>, String>> {
        self.0.lock().expect("the record is open").extend(paths.iter().cloned());
        paths.iter().map(|_| Ok(None)).collect()
    }
}

#[test]
fn clean_font_caches_moves_the_ticked_caches_to_the_trash_and_leaves_an_open_app_s_cache() {
    let (fonts, ledger, home) = (temp_folder("caches"), temp_folder("caches-ledger"), temp_folder("caches-home"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let lists = home.0.join("Library/Preferences/Adobe InDesign/Version 19.0/en_US");
    std::fs::create_dir_all(&lists).expect("the folder is made");
    std::fs::write(lists.join("AdobeFnt19.lst"), b"fonts").expect("the list is written");
    let quark = home.0.join("Library/Caches/QuarkXPress 2024/Font Cache");
    std::fs::create_dir_all(&quark).expect("the folder is made");
    std::fs::write(quark.join("fonts.db"), b"cached").expect("the cache is written");
    fn processes() -> Vec<String> {
        vec!["adobe indesign 2024".to_owned()]
    }
    let trash = Arc::new(PathTrash::default());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_cache_places(super::caches::Places::under(super::caches::Os::Mac, &home.0), processes, trash.clone());
        library.run(fx.ctx(), LibraryCommand::CleanFontCaches, FireSource::Menu);
    }
    let started = Instant::now();
    while !on_screen(&fx, "QuarkXPress") && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(50));
        fx.settle();
    }
    assert!(on_screen(&fx, "Adobe apps") && on_screen(&fx, "QuarkXPress"), "both caches are listed: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Quit InDesign first: an app that is open writes its cache again."), "the open app is named: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Needs administrator rights: not cleaned here."), "the system's database is named and left alone");

    let clean = fx.by_label("Clean").unwrap_or_else(|| panic!("the dialog's Clean button: {:?}", seen(&fx)));
    fx.click(&clean).settle();
    let done =
        if cfg!(windows) { "Moved the font caches of QuarkXPress to the Recycle Bin." } else { "Moved the font caches of QuarkXPress to the Trash." };
    settle_until(&mut fx, |fx| on_screen(fx, done));
    assert_eq!(*trash.0.lock().expect("open"), [quark], "the ticked cache goes, the open app's stays");
    assert!(on_screen(&fx, done), "the report says what went: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Each app builds its font list again the next time it starts."));
}

/// A trash that is a folder: files move into it under their own names.
struct FolderTrash(PathBuf);

impl super::trash::Trasher for FolderTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<super::trash::Trashed>, String>> {
        let one = |from: &PathBuf| {
            let at = self.0.join(from.file_name().expect("a file name"));
            std::fs::rename(from, &at).map_err(|e| e.to_string())?;
            Ok(Some(super::trash::Trashed { from: from.clone(), at, info: None }))
        };
        paths.iter().map(one).collect()
    }
}

#[test]
fn undo_puts_the_files_moved_to_the_trash_back_into_their_folder_beside_a_file_in_the_way() {
    let (fonts, ledger, bin) = (temp_folder("undo-trash"), temp_folder("undo-trash-ledger"), temp_folder("undo-trash-bin"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
    let undoable = |shared: &Shared| {
        let mut commands = Commands::default();
        commands.update(shared.borrow().as_ref().expect("open"), &LibraryWords::default());
        commands.states().get(&LibraryCommand::UndoTrash.into()).is_some_and(CommandState::is_enabled)
    };
    assert!(!undoable(&shared), "nothing to take back yet");

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.ask(Action::AskTrash(vec![hack]));
    }
    fx.settle();
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    let file = fonts.0.join("Hack-Regular.ttf");
    settle_until(&mut fx, |fx| !file.exists() && fx.by_label("Undo").is_some());
    assert!(bin.0.join("Hack-Regular.ttf").is_file(), "the file went to the trash");
    assert!(undoable(&shared), "Edit offers Undo Move to Trash");

    std::fs::write(&file, "in the way").expect("a file takes the old name");
    let undo = fx.by_label("Undo").expect("the notice offers Undo");
    fx.click(&undo).settle();
    assert_eq!(std::fs::read(fonts.0.join("Hack-Regular 2.ttf")).expect("the font is back beside the file in the way"), HACK_REGULAR);
    assert!(!bin.0.join("Hack-Regular.ttf").exists(), "the trash let go of it");
    assert!(fx.by_label("Undo").is_none() && !undoable(&shared), "the move is taken back once");
}

/// A trash that is a folder, which also notes each file the system still had registered as it was
/// handed over.
struct WatchedTrash {
    bin: FolderTrash,
    fake: Arc<Fake>,
    in_use: std::sync::Mutex<Vec<PathBuf>>,
}

impl super::trash::Trasher for WatchedTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<super::trash::Trashed>, String>> {
        let registered = registered_files(&self.fake);
        self.in_use.lock().expect("open").extend(paths.iter().filter(|path| registered.contains(*path)).cloned());
        self.bin.trash(paths)
    }
}

/// The files registered in `fake`.
fn registered_files(fake: &Fake) -> std::collections::BTreeSet<PathBuf> {
    fake.registered().iter().map(|artifact| artifact.file().to_path_buf()).collect()
}

/// A font collection file of `fonts`.
fn collection_file(fonts: &[&[u8]]) -> Vec<u8> {
    let head = 12 + 4 * fonts.len();
    let mut file = b"ttcf\0\x01\0\0".to_vec();
    file.extend(u32::try_from(fonts.len()).expect("few fonts").to_be_bytes());
    let mut at = head;
    for font in fonts {
        file.extend(u32::try_from(at).expect("small").to_be_bytes());
        at += font.len().next_multiple_of(4);
    }
    for font in fonts {
        let start = file.len();
        file.extend_from_slice(font);
        // A table's offset counts from the start of the file.
        for table in 0..usize::from(u16::from_be_bytes([font[4], font[5]])) {
            let field = start + 12 + 16 * table + 8;
            let offset = u32::from_be_bytes(file[field..field + 4].try_into().expect("four bytes"));
            let moved = offset + u32::try_from(start).expect("small");
            file[field..field + 4].copy_from_slice(&moved.to_be_bytes());
        }
        file.resize(file.len().next_multiple_of(4), 0);
    }
    file
}

/// What a file of a [`TrashCase`] holds.
#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Hack,
    Ubuntu,
    /// Both, in one font collection file.
    Both,
}

/// How a [`TrashCase`] goes on from the prompt.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Move,
    Cancel,
    /// The file is gone from the disk before the answer.
    Lose(&'static str),
    /// The system won't let go of the file.
    Refuse(&'static str),
    /// There is no question to answer.
    Nothing,
}

/// One Move to Trash. Files are paths under the library folder.
struct TrashCase {
    name: &'static str,
    files: Vec<(&'static str, Holds)>,
    /// The folder shown; All Fonts without one.
    folder: Option<&'static str>,
    families: &'static [&'static str],
    /// Families activated from a file each.
    active: &'static [(&'static str, &'static str)],
    /// Hack is installed on the system too.
    installed: bool,
    then: Then,
    moved: &'static [&'static str],
    /// The files registered at the end.
    registered: &'static [&'static str],
    says: &'static [&'static str],
    never_says: &'static [&'static str],
}

const ELSEWHERE: &str = "Their files in other folders stay where they are.";
const STUCK: &str = "1 file stays where it is: a font in it is also active from a file that stays.";
const DEACTIVATES: &str = "1 active font will be deactivated first.";

impl TrashCase {
    /// Moving Hack, which is in `files`, from the view of `folder`.
    fn of(name: &'static str, files: &[&'static str], folder: Option<&'static str>, moved: &'static [&'static str]) -> TrashCase {
        TrashCase {
            name,
            files: files.iter().map(|&file| (file, Holds::Hack)).collect(),
            folder,
            families: &["Hack"],
            active: &[],
            installed: false,
            then: Then::Move,
            moved,
            registered: &[],
            says: &[],
            never_says: &[],
        }
    }

    /// Runs the case and undoes its move; what went wrong.
    fn run(&self, index: usize) -> Vec<String> {
        let folder = |what: &str| temp_folder(&format!("trash-case-{index}-{what}"));
        let (fonts, ledger, bin, system) = (folder("fonts"), folder("ledger"), folder("bin"), folder("system"));
        let fake = Arc::new(Fake::default());
        let installed = system.0.join("Installed.ttf");
        if self.installed {
            std::fs::write(&installed, HACK_REGULAR).expect("an installed font is written");
        }
        let (mut fx, shared) = open_library_over(&fonts, &ledger, &fake, if self.installed { vec![installed.clone()] } else { Vec::new() });
        let trash = Arc::new(WatchedTrash { bin: FolderTrash(bin.0.clone()), fake: Arc::clone(&fake), in_use: std::sync::Mutex::default() });
        shared.borrow_mut().as_mut().expect("open").set_trasher(trash.clone());
        let at = |file: &str| fonts.0.join(file);
        for name in ["Hack-Regular.ttf", "Ubuntu-Light.ttf"] {
            std::fs::remove_file(at(name)).expect("the fixture's font goes");
        }
        for (file, holds) in &self.files {
            std::fs::create_dir_all(at(file).parent().expect("a folder")).expect("the folder is made");
            let bytes = match holds {
                Holds::Hack => HACK_REGULAR.to_vec(),
                Holds::Ubuntu => UBUNTU_LIGHT.to_vec(),
                Holds::Both => collection_file(&[HACK_REGULAR, UBUNTU_LIGHT]),
            };
            std::fs::write(at(file), bytes).expect("a font is written");
        }
        let mut wrong = Vec::new();
        rescan_to(&mut fx, &shared, &fonts, &self.files.iter().map(|(file, _)| *file).collect::<Vec<_>>());
        if self.installed {
            settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == installed));
        }
        for (name, file) in self.active {
            {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                let key = family(library, name);
                let face = library.snapshot.family(&key).and_then(|family| library.snapshot.faces_of(family).first()).expect("a face").id;
                library.use_copy(face, &at(file));
            }
            settle_until(&mut fx, |_| registered_files(&fake).contains(&at(file)));
            assert!(registered_files(&fake).contains(&at(file)), "{}: {name} is active from {file}", self.name);
            // The system has the font a moment before the window hears of it.
            assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker settles");
            fx.settle();
        }
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.place = Place::Library(self.folder.map_or(View::All, |folder| View::Folder(at(folder))));
            let keys = self.families.iter().map(|name| family(library, name)).collect();
            library.ask(Action::AskTrash(keys));
        }
        fx.settle();
        let shown = seen(&fx);
        // A folder's line is written with its path under the library folder.
        let line = |text: &&str| match text.split_once(": ") {
            Some((folder, count)) if at(folder).is_dir() => format!("{}: {count}", at(folder).display()),
            _ => (*text).to_owned(),
        };
        wrong.extend(
            self.says.iter().map(line).filter(|text| !shown.contains(text)).map(|text| format!("the prompt lacks \u{201c}{text}\u{201d}: {shown:?}")),
        );
        wrong.extend(
            self.never_says.iter().map(line).filter(|text| shown.contains(text)).map(|text| format!("the prompt says \u{201c}{text}\u{201d}")),
        );

        let mut gone: Vec<&str> = self.moved.to_vec();
        match self.then {
            Then::Lose(file) => {
                std::fs::remove_file(at(file)).expect("the file goes");
                gone.push(file);
            }
            Then::Refuse(file) => fake.fail(at(file), OsError::Failed("busy".into())),
            Then::Move | Then::Cancel | Then::Nothing => {}
        }
        if self.then != Then::Nothing {
            let button = fx.by_label(if self.then == Then::Cancel { "Cancel" } else { "Move to Trash" }).expect("the prompt's button");
            fx.click(&button).settle();
        }
        if !matches!(self.then, Then::Cancel | Then::Nothing) {
            settle_until(&mut fx, |fx| seen(fx).iter().any(|text| text.starts_with("Moved ") || text == "Some Files Were Not Moved"));
        }
        fx.settle();
        let there = |files: &[(&'static str, Holds)]| files.iter().map(|(file, _)| *file).filter(|file| at(file).exists()).collect::<Vec<_>>();
        let stay: Vec<&str> = self.files.iter().map(|(file, _)| *file).filter(|file| !gone.contains(file)).collect();
        if there(&self.files) != stay {
            wrong.push(format!("the files left are {:?}, not {stay:?}", there(&self.files)));
        }
        let in_use = trash.in_use.lock().expect("open").clone();
        if !in_use.is_empty() {
            wrong.push(format!("the system still had {in_use:?} registered as they moved"));
        }
        rescan_to(&mut fx, &shared, &fonts, &there(&self.files));
        let expected: std::collections::BTreeSet<PathBuf> = self.registered.iter().map(|file| at(file)).collect();
        if registered_files(&fake) != expected {
            wrong.push(format!("the active files are {:?}, not {expected:?}", registered_files(&fake)));
        }
        if !self.moved.is_empty() && wrong.is_empty() {
            let undo = fx.by_label("Undo").expect("the notice offers Undo");
            fx.click(&undo).settle();
            let back = |file: &&str| self.moved.contains(file) || stay.contains(file);
            if !self.files.iter().map(|(file, _)| file).all(|file| at(file).exists() == back(file)) {
                wrong.push(format!("after Undo the files are {:?}", there(&self.files)));
            }
            if std::fs::read_dir(&bin.0).expect("the trash").next().is_some() {
                wrong.push("Undo left files in the trash".into());
            }
        }
        wrong
    }
}

/// Reads the folder again until the library lists exactly `files` of it, and lets activation settle.
fn rescan_to(fx: &mut Fixture, shared: &Shared, fonts: &TempFolder, files: &[&str]) {
    let expected: std::collections::BTreeSet<PathBuf> = files.iter().map(|file| fonts.0.join(file)).collect();
    shared.borrow().as_ref().expect("open").service.rescan();
    let listed = |library: &Library| -> std::collections::BTreeSet<PathBuf> {
        library.snapshot.files.iter().map(|file| file.key.path.clone()).filter(|path| path.starts_with(&fonts.0)).collect()
    };
    settle_library_until(fx, shared, |library| listed(library) == expected);
    assert_eq!(listed(shared.borrow().as_ref().expect("open")), expected, "the library lists the folder's files");
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker settles");
    fx.settle();
}

#[test]
fn move_to_trash_takes_the_files_of_the_folder_shown_or_lists_them_all_and_leaves_what_the_system_uses() {
    use Holds::{Both, Hack, Ubuntu};

    let many: &[&str] =
        &["1/1.ttf", "2/2.ttf", "3/3.ttf", "4/4.ttf", "5/5.ttf", "6/6.ttf", "7/7.ttf", "8/8.ttf", "9/9.ttf", "a/a.ttf", "b/b.ttf", "c/c.ttf"];
    let cases = [
        TrashCase {
            active: &[("Hack", "A/a.ttf")],
            says: &["Move Hack (1 file) to the Trash?", DEACTIVATES, "A: 1 file"],
            never_says: &[ELSEWHERE],
            ..TrashCase::of("the only copy, active", &["A/a.ttf"], Some("A"), &["A/a.ttf"])
        },
        TrashCase {
            active: &[("Hack", "A/a.ttf")],
            registered: &["A/a.ttf"],
            says: &["Move Hack (1 file) to the Trash?", ELSEWHERE, "B: 1 file"],
            never_says: &[DEACTIVATES, "A: 1 file"],
            ..TrashCase::of("the active copy is in another folder", &["A/a.ttf", "B/b.ttf"], Some("B"), &["B/b.ttf"])
        },
        TrashCase {
            active: &[("Hack", "B/b.ttf")],
            says: &[ELSEWHERE, DEACTIVATES],
            ..TrashCase::of("the active copy is in the folder shown", &["A/a.ttf", "B/b.ttf"], Some("B"), &["B/b.ttf"])
        },
        TrashCase { says: &[ELSEWHERE], ..TrashCase::of("three folders, one shown", &["A/a.ttf", "B/b.ttf", "C/c.ttf"], Some("B"), &["B/b.ttf"]) },
        TrashCase {
            says: &["Move Hack (2 files) to the Trash?", ELSEWHERE, "A: 1 file", "A/In: 1 file"],
            never_says: &["AB: 1 file"],
            ..TrashCase::of("a folder with a subfolder", &["A/In/n.ttf", "A/a.ttf", "AB/b.ttf"], Some("A"), &["A/In/n.ttf", "A/a.ttf"])
        },
        TrashCase { says: &[ELSEWHERE], ..TrashCase::of("the subfolder", &["A/In/n.ttf", "A/a.ttf"], Some("A/In"), &["A/In/n.ttf"]) },
        TrashCase {
            active: &[("Hack", "C/c.ttf")],
            says: &["Move Hack (3 files) to the Trash?", DEACTIVATES, "A: 1 file", "B: 1 file", "C: 1 file"],
            never_says: &[ELSEWHERE],
            ..TrashCase::of("every copy, from All Fonts", &["A/a.ttf", "B/b.ttf", "C/c.ttf"], None, &["A/a.ttf", "B/b.ttf", "C/c.ttf"])
        },
        TrashCase {
            says: &["A: 2 files"],
            never_says: &[ELSEWHERE],
            ..TrashCase::of("two copies in one folder, from All Fonts", &["A/a.ttf", "A/b.ttf"], None, &["A/a.ttf", "A/b.ttf"])
        },
        TrashCase { says: &["1: 1 file", "a: 1 file", "c: 1 file"], ..TrashCase::of("many folders", many, None, many) },
        TrashCase {
            files: vec![("A/pair.ttc", Both), ("B/b.ttf", Hack)],
            active: &[("Ubuntu", "A/pair.ttc")],
            says: &["Some of these files also hold other families' fonts, which go with them.", DEACTIVATES, ELSEWHERE],
            ..TrashCase::of("a file of two families, active for the other one", &[], Some("A"), &["A/pair.ttc"])
        },
        TrashCase {
            files: vec![("A/pair.ttc", Both), ("B/b.ttf", Hack)],
            active: &[("Ubuntu", "A/pair.ttc")],
            registered: &["A/pair.ttc"],
            never_says: &[DEACTIVATES],
            ..TrashCase::of("a copy of a font that an active file of two families also holds", &[], Some("B"), &["B/b.ttf"])
        },
        TrashCase {
            files: vec![("A/pair.ttc", Both), ("B/b.ttf", Hack)],
            active: &[("Hack", "B/b.ttf"), ("Ubuntu", "A/pair.ttc")],
            registered: &["A/pair.ttc", "B/b.ttf"],
            then: Then::Nothing,
            says: &[STUCK],
            never_says: &[DEACTIVATES],
            ..TrashCase::of("a font active from the file shown and from one that stays", &[], Some("A"), &[])
        },
        TrashCase {
            installed: true,
            says: &["Their system fonts and the font store's fonts stay where they are.", ELSEWHERE],
            ..TrashCase::of("an installed copy", &["A/a.ttf", "B/b.ttf"], Some("A"), &["A/a.ttf"])
        },
        TrashCase {
            files: vec![("A/a.ttf", Hack), ("B/u.ttf", Ubuntu)],
            families: &["Ubuntu", "Hack"],
            active: &[("Ubuntu", "B/u.ttf")],
            registered: &["B/u.ttf"],
            says: &["Move Hack (1 file) to the Trash?", ELSEWHERE],
            never_says: &[DEACTIVATES],
            ..TrashCase::of("a selected family with no file in the folder", &[], Some("A"), &["A/a.ttf"])
        },
        TrashCase {
            then: Then::Nothing,
            says: &["None of these fonts has a file in this folder, so there is nothing to move."],
            ..TrashCase::of("no file in the folder", &["A/a.ttf"], Some("B"), &[])
        },
        TrashCase { then: Then::Lose("B/b.ttf"), ..TrashCase::of("the copy shown is gone from the disk", &["A/a.ttf", "B/b.ttf"], Some("B"), &[]) },
        TrashCase {
            active: &[("Hack", "A/a.ttf")],
            then: Then::Refuse("A/a.ttf"),
            registered: &["A/a.ttf"],
            ..TrashCase::of("the system won't let go of the file", &["A/a.ttf"], Some("A"), &[])
        },
        TrashCase {
            active: &[("Hack", "B/b.ttf")],
            then: Then::Cancel,
            registered: &["B/b.ttf"],
            says: &[ELSEWHERE],
            ..TrashCase::of("cancelled", &["A/a.ttf", "B/b.ttf"], Some("B"), &[])
        },
    ];
    let wrong: Vec<String> =
        cases.iter().enumerate().flat_map(|(index, case)| case.run(index).into_iter().map(|what| format!("{}: {what}", case.name))).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn move_to_trash_keeps_to_the_folder_it_was_asked_in_from_the_menu_a_script_or_the_keys_while_the_view_and_the_library_change() {
    let (fonts, ledger, bin) = (temp_folder("trash-scope"), temp_folder("trash-scope-ledger"), temp_folder("trash-scope-bin"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
    let write = |file: &str| {
        std::fs::create_dir_all(fonts.0.join(file).parent().expect("a folder")).expect("the folder is made");
        std::fs::write(fonts.0.join(file), HACK_REGULAR).expect("a copy is written");
    };
    write("B/b.ttf");
    rescan_to(&mut fx, &shared, &fonts, &["Hack-Regular.ttf", "Ubuntu-Light.ttf", "B/b.ttf"]);
    for source in [FireSource::Menu, FireSource::Automation, FireSource::Key] {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.place = Place::Library(View::Folder(fonts.0.join("B")));
            let hack = family(library, "Hack");
            if source == FireSource::Menu {
                library.selection = Selection::default();
                library.menu_target = Some(Target::Families(vec![hack]));
            } else {
                library.selection = Selection::single(hack);
            }
            library.run(fx.ctx(), LibraryCommand::MoveToTrash, source);
        }
        fx.settle();
        assert!(on_screen(&fx, "Move Hack (1 file) to the Trash?") && on_screen(&fx, ELSEWHERE), "{source:?}: {:?}", seen(&fx));
        if source != FireSource::Key {
            let cancel = fx.by_label("Cancel").expect("the prompt's button");
            fx.click(&cancel).settle();
        }
    }

    shared.borrow_mut().as_mut().expect("open").place = Place::Library(View::All);
    write("B/later.ttf");
    rescan_to(&mut fx, &shared, &fonts, &["Hack-Regular.ttf", "Ubuntu-Light.ttf", "B/b.ttf", "B/later.ttf"]);
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    settle_until(&mut fx, |fx| fx.by_label("Undo").is_some());
    assert!(!fonts.0.join("B/b.ttf").exists(), "the file asked about moved");
    assert!(fonts.0.join("Hack-Regular.ttf").exists(), "the copy in another folder stays");
    assert!(fonts.0.join("B/later.ttf").exists(), "a file added while the prompt was open stays");
}

/// Asks to move the family `name` to the trash from the view shown, confirms it when there is a
/// question, and settles the window for a while, so a move that should not happen has the time to.
fn try_to_trash(fx: &mut Fixture, shared: &Shared, name: &str) {
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let key = family(library, name);
        library.ask(Action::AskTrash(vec![key]));
    }
    fx.settle();
    if fx.by_label("Cancel").is_some() {
        let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
        fx.click(&confirm).settle();
    }
    for _ in 0..50 {
        fx.settle();
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn move_to_trash_moves_nothing_and_says_why_while_this_window_cannot_tell_which_fonts_are_active() {
    use craft_font_activation::ActivationLock;
    use craft_font_activation::ledger::LEDGER;

    let ways = [
        ("damaged", Some("not a ledger"), "the activation ledger can't be read"),
        ("newer", Some("{\"version\": 9999}"), "a newer version of the app wrote the activation ledger"),
        ("other-window", None, "Another copy of FontCraft is managing activation."),
    ];
    for (way, written, why) in ways {
        let folder = |what: &str| temp_folder(&format!("trash-unknown-{way}-{what}"));
        let (fonts, ledger, bin) = (folder("fonts"), folder("ledger"), folder("bin"));
        let _elsewhere = match written {
            Some(text) => {
                std::fs::write(ledger.0.join(LEDGER), text).expect("the ledger is written");
                None
            }
            None => Some(ActivationLock::acquire(&ledger.0)),
        };
        let file = fonts.0.join("Hack-Regular.ttf");
        // The system holds the font from an earlier session.
        let fake = Arc::new(Fake::with_registered([craft_font_activation::Artifact::Session { url: file.clone() }]));
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
        try_to_trash(&mut fx, &shared, "Hack");
        assert!(file.exists(), "{way}: a file the system may use stays");
        assert!(seen(&fx).iter().any(|text| text.contains(why)), "{way}: the prompt says why: {:?}", seen(&fx));
    }
}

#[test]
fn move_to_trash_leaves_a_font_installed_in_a_library_folder_or_through_a_link_to_it() {
    for linked in [false, cfg!(unix)] {
        let folder = |what: &str| temp_folder(&format!("trash-installed-{linked}-{what}"));
        let (fonts, ledger, bin, system) = (folder("fonts"), folder("ledger"), folder("bin"), folder("system"));
        let file = fonts.0.join("Hack-Regular.ttf");
        let installed = if linked { system.0.join("Hack.ttf") } else { file.clone() };
        #[cfg(unix)]
        if linked {
            std::os::unix::fs::symlink(&file, &installed).expect("the system's font folder links to the file");
        }
        let (mut fx, shared) = open_library_over(&fonts, &ledger, &Arc::new(Fake::default()), vec![installed]);
        shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
        try_to_trash(&mut fx, &shared, "Hack");
        assert!(file.exists(), "linked {linked}: an installed file stays");
        assert!(seen(&fx).iter().any(|text| text.contains("installed in the system")), "linked {linked}: and the user hears it: {:?}", seen(&fx));
    }
}

#[test]
fn a_font_whose_file_is_on_its_way_to_the_trash_is_not_activated_from_it() {
    let (fonts, ledger, bin) = (temp_folder("trash-race"), temp_folder("trash-race-ledger"), temp_folder("trash-race-bin"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let trash = Arc::new(HeldTrash { bin: FolderTrash(bin.0.clone()), held: true.into() });
    shared.borrow_mut().as_mut().expect("open").set_trasher(trash.clone());
    // Hack's move runs and is held; Ubuntu's waits for it.
    for name in ["Hack", "Ubuntu"] {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let key = family(library, name);
            library.ask(Action::AskTrash(vec![key]));
        }
        fx.settle();
        let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
        fx.click(&confirm).settle();
    }
    settle_library_until(&mut fx, &shared, |library| library.activation.wait_idle(READ_WAIT));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let keys = vec![family(library, "Hack"), family(library, "Ubuntu")];
        library.change_activation(&Target::Families(keys), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    let in_use = registered_files(&fake);
    trash.held.store(false, std::sync::atomic::Ordering::SeqCst);
    settle_until(&mut fx, |_| std::fs::read_dir(&fonts.0).is_ok_and(|mut files| files.next().is_none()));
    assert!(in_use.is_empty(), "neither font was activated from a file that is leaving: {in_use:?}");
    assert!(std::fs::read_dir(&fonts.0).expect("the folder").next().is_none(), "both files moved");
}

/// Whether Hack is active, or the window says that a font was left off.
fn hack_is_on_or_the_window_says_it_is_off(fx: &Fixture, fake: &Fake, file: &std::path::Path) -> bool {
    registered_files(fake).contains(file) || seen(fx).iter().any(|text| text.contains("still off"))
}

#[test]
fn a_font_in_an_unavailable_folder_is_active_again_when_the_folder_is_back_after_move_to_trash() {
    let (fonts, ledger, bin) = (temp_folder("trash-offline"), temp_folder("trash-offline-ledger"), temp_folder("trash-offline-bin"));
    let away = fonts.0.with_extension("away");
    let file = fonts.0.join(HACK_FILE);
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
    activate_hack(&mut fx, &shared);
    assert!(registered_files(&fake).contains(&file), "Hack is active");

    std::fs::rename(&fonts.0, &away).expect("the folder goes away");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| !library.status().unavailable.is_empty());
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker hears of it");
    fx.settle();
    try_to_trash(&mut fx, &shared, "Hack");

    std::fs::rename(&away, &fonts.0).expect("the folder is back");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| library.status().unavailable.is_empty());
    settle_until(&mut fx, |_| registered_files(&fake).contains(&file));
    assert!(file.exists(), "the file never moved");
    assert!(registered_files(&fake).contains(&file), "Hack is active again: {:?}", seen(&fx));
}

#[test]
fn a_move_to_the_trash_that_breaks_off_leaves_no_font_off_in_silence() {
    let (fonts, ledger, bin) = (temp_folder("trash-breaks"), temp_folder("trash-breaks-ledger"), temp_folder("trash-breaks-bin"));
    let file = fonts.0.join(HACK_FILE);
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let dying = DyingTrash { bin: FolderTrash(bin.0.clone()), at: HACK_FILE };
    shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(dying));
    activate_hack(&mut fx, &shared);
    try_to_trash(&mut fx, &shared, "Hack");
    assert!(file.exists(), "the file never moved");
    assert!(hack_is_on_or_the_window_says_it_is_off(&fx, &fake, &file), "{:?}", seen(&fx));
}

#[test]
fn closing_the_window_before_a_confirmed_move_starts_leaves_no_font_off_in_silence() {
    let folder = |what: &str| temp_folder(&format!("trash-closed-{what}"));
    let (fonts, ledger, bin, data) = (folder("fonts"), folder("ledger"), folder("bin"), folder("data"));
    let file = fonts.0.join(HACK_FILE);
    let fake = Arc::new(Fake::default());
    let start = |shared: &Shared| {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_trasher(Arc::new(FolderTrash(bin.0.clone())));
        library.trash.keep_record(data.0.join(super::trash::RECORD_FILE));
    };
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    start(&shared);
    activate_hack(&mut fx, &shared);
    // The system is slow to let go of the font, so the move waits.
    let gate = fake.hold();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let key = family(library, "Hack");
        library.ask(Action::AskTrash(vec![key]));
    }
    fx.settle();
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    drop(gate);
    // No pass follows, so the move never starts.
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
    let closed = shared.borrow_mut().take();
    drop(closed);
    drop(fx);
    assert!(file.exists(), "the file never moved");

    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    start(&shared);
    for _ in 0..50 {
        fx.settle();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(hack_is_on_or_the_window_says_it_is_off(&fx, &fake, &file), "{:?}", seen(&fx));
}

/// Keeps the record of the moves to the trash in the folder `data`, as the app does between sessions.
fn keep_record(shared: &Shared, data: &TempFolder) {
    shared.borrow_mut().as_mut().expect("open").trash.keep_record(data.0.join(super::trash::RECORD_FILE));
}

/// Settles the window for long enough that what the last session left would have been taken up.
fn pass_a_while(fx: &mut Fixture) {
    for _ in 0..50 {
        fx.settle();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Confirms a move of Hack, which is active, to the trash, and closes the window once the font is off
/// and before the move starts.
fn close_before_the_move_starts(mut fx: Fixture, shared: &Shared, fake: &Fake) {
    // The system is slow to let go of the font, so the move waits.
    let gate = fake.hold();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let key = family(library, "Hack");
        library.ask(Action::AskTrash(vec![key]));
    }
    fx.settle();
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    drop(gate);
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
    assert!(registered_files(fake).is_empty(), "Hack is off for the move");
    let closed = shared.borrow_mut().take();
    drop(closed);
}

#[test]
fn a_font_that_cannot_be_turned_on_again_after_a_move_to_the_trash_goes_on_in_the_next_session() {
    let folder = |what: &str| temp_folder(&format!("trash-unsaved-{what}"));
    let (fonts, ledger, data) = (folder("fonts"), folder("ledger"), folder("data"));
    let file = fonts.0.join(HACK_FILE);
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    activate_hack(&mut fx, &shared);
    close_before_the_move_starts(fx, &shared, &fake);

    // A folder in the place of the ledger's backup: no change of activation can be saved.
    let backup = ledger.0.join(craft_font_activation::ledger::BACKUP);
    let _ = std::fs::remove_file(&backup);
    std::fs::create_dir(&backup).expect("the folder is made");
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    pass_a_while(&mut fx);
    assert!(registered_files(&fake).is_empty(), "the font can't be turned on");
    let closed = shared.borrow_mut().take();
    drop(closed);
    drop(fx);

    std::fs::remove_dir(&backup).expect("the folder goes");
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    settle_until(&mut fx, |_| registered_files(&fake).contains(&file));
    assert!(registered_files(&fake).contains(&file), "the font goes on once that can be saved: {:?}", seen(&fx));
}

#[test]
fn library_data_that_cannot_be_read_forgets_no_font_a_move_to_the_trash_turned_off() {
    let folder = |what: &str| temp_folder(&format!("trash-no-folders-{what}"));
    let (fonts, ledger, data, damaged) = (folder("fonts"), folder("ledger"), folder("data"), folder("damaged"));
    let file = fonts.0.join(HACK_FILE);
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    activate_hack(&mut fx, &shared);
    close_before_the_move_starts(fx, &shared, &fake);

    std::fs::write(damaged.0.join("config.toml"), "schema_version = 1\nfavourites = [\"not a face id\"]\n").expect("a damaged file is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let whole = std::mem::replace(&mut shared.borrow_mut().as_mut().expect("open").marks, MarksStore::open(&damaged.0));
    keep_record(&shared, &data);
    pass_a_while(&mut fx);
    assert!(registered_files(&fake).is_empty(), "the library knows no folder");
    // As restoring the backup does.
    shared.borrow_mut().as_mut().expect("open").marks = whole;
    settle_until(&mut fx, |_| registered_files(&fake).contains(&file));
    assert!(registered_files(&fake).contains(&file), "the font goes on once the folders are known: {:?}", seen(&fx));
}

#[test]
fn a_second_window_turns_on_the_fonts_a_move_to_the_trash_left_off_as_the_first_one_closed() {
    let folder = |what: &str| temp_folder(&format!("trash-takes-over-{what}"));
    let (fonts, ledger, data) = (folder("fonts"), folder("ledger"), folder("data"));
    let file = fonts.0.join(HACK_FILE);
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    let (mut second_fx, second) = open_library(&fonts, &ledger, &fake);
    keep_record(&second, &data);
    activate_hack(&mut fx, &shared);
    second_fx.settle();
    close_before_the_move_starts(fx, &shared, &fake);
    settle_until(&mut second_fx, |_| registered_files(&fake).contains(&file));
    assert!(registered_files(&fake).contains(&file), "Hack is active again: {:?}", seen(&second_fx));
}

/// What the user does with a font while the move that turned it off is under way.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Nothing,
    TurnsItOn,
    TurnsItOff,
    TurnsItOnAndOff,
    TurnsAllOff,
}

#[test]
fn a_font_whose_file_a_move_to_the_trash_left_in_place_is_as_the_user_last_wanted_it() {
    let cases = [
        (Meanwhile::Nothing, true),
        (Meanwhile::TurnsItOn, true),
        (Meanwhile::TurnsItOff, false),
        (Meanwhile::TurnsItOnAndOff, false),
        (Meanwhile::TurnsAllOff, false),
    ];
    let mut wrong = Vec::new();
    for (meanwhile, on) in cases {
        let folder = |what: &str| temp_folder(&format!("trash-meanwhile-{meanwhile:?}-{what}"));
        let (fonts, ledger, bin) = (folder("fonts"), folder("ledger"), folder("bin"));
        let file = fonts.0.join(HACK_FILE);
        let fake = Arc::new(Fake::default());
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        // There is no such trash, so the file can't go.
        let trash = Arc::new(HeldTrash { bin: FolderTrash(bin.0.join("missing")), held: true.into() });
        shared.borrow_mut().as_mut().expect("open").set_trasher(trash.clone());
        activate_hack(&mut fx, &shared);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let key = family(library, "Hack");
            library.ask(Action::AskTrash(vec![key]));
        }
        fx.settle();
        let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
        fx.click(&confirm).settle();
        settle_until(&mut fx, |_| registered_files(&fake).is_empty());
        {
            use super::activation::Change;

            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = Target::Families(vec![family(library, "Hack")]);
            match meanwhile {
                Meanwhile::Nothing => {}
                Meanwhile::TurnsItOn => library.change_activation(&hack, Change::Activate),
                Meanwhile::TurnsItOff => library.change_activation(&hack, Change::Deactivate),
                Meanwhile::TurnsItOnAndOff => {
                    library.change_activation(&hack, Change::Activate);
                    library.change_activation(&hack, Change::Deactivate);
                }
                Meanwhile::TurnsAllOff => library.deactivate_all(),
            }
            assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        }
        trash.held.store(false, std::sync::atomic::Ordering::SeqCst);
        settle_until(&mut fx, |fx| on_screen(fx, "Some Files Were Not Moved"));
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker settles");
        fx.settle();
        if registered_files(&fake).contains(&file) != on {
            wrong.push(format!("{meanwhile:?}: the font is {}: {:?}", if on { "off" } else { "on" }, seen(&fx)));
        }
        assert!(file.exists(), "{meanwhile:?}: the file stays");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_move_to_the_trash_cut_short_by_an_app_that_deactivates_all_as_it_closes_turns_nothing_on_the_next_time() {
    for deactivates in [false, true] {
        let folder = |what: &str| temp_folder(&format!("trash-quit-{deactivates}-{what}"));
        let (fonts, ledger, data) = (folder("fonts"), folder("ledger"), folder("data"));
        let file = fonts.0.join(HACK_FILE);
        let fake = Arc::new(Fake::default());
        let keep = |shared: &Shared| shared.borrow_mut().as_mut().expect("open").trash.keep_record(data.0.join(super::trash::RECORD_FILE));
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        keep(&shared);
        activate_hack(&mut fx, &shared);
        let gate = fake.hold();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let key = family(library, "Hack");
            library.ask(Action::AskTrash(vec![key]));
        }
        fx.settle();
        let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
        fx.click(&confirm).settle();
        drop(gate);
        // No pass follows, so the move never starts.
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            if deactivates {
                library.leave_moved_fonts_off();
            }
            library.quit(deactivates);
        }
        let closed = shared.borrow_mut().take();
        drop(closed);
        drop(fx);

        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        keep(&shared);
        for _ in 0..50 {
            fx.settle();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(file.exists(), "the file never moved");
        assert_eq!(registered_files(&fake).contains(&file), !deactivates, "deactivates all as it closes: {deactivates}");
    }
}

#[test]
fn a_family_confirmed_again_while_its_move_to_the_trash_runs_is_moved_once_and_reported_once() {
    let mut app = TrashSessions::open("trash-twice");
    let held = Arc::new(HeldTrash { bin: app.bin(), held: true.into() });
    app.start_with(held.clone());
    app.trash(&["Hack"]);
    {
        let mut library = app.shared.borrow_mut();
        let library = library.as_mut().expect("open");
        let key = family(library, "Hack");
        library.ask(Action::AskTrash(vec![key]));
    }
    app.fx.settle();
    if app.fx.by_label("Cancel").is_some() {
        let confirm = app.fx.by_label("Move to Trash").expect("the prompt's button");
        app.fx.click(&confirm).settle();
    }
    held.held.store(false, std::sync::atomic::Ordering::SeqCst);
    settle_until(&mut app.fx, |fx| seen(fx).iter().any(|text| text.starts_with("Moved ")));
    for _ in 0..25 {
        app.fx.settle();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.in_bin(), [HACK_FILE], "the file moved");
    assert!(!on_screen(&app.fx, "Some Files Were Not Moved"), "nothing is said to have stayed: {:?}", seen(&app.fx));
}

#[test]
fn a_file_written_in_the_place_of_the_one_the_trash_prompt_asks_about_stays() {
    let mut app = TrashSessions::open("trash-replaced");
    let file = app.fonts.0.join(HACK_FILE);
    {
        let mut library = app.shared.borrow_mut();
        let library = library.as_mut().expect("open");
        let key = family(library, "Hack");
        library.ask(Action::AskTrash(vec![key]));
    }
    app.fx.settle();
    let next = app.fonts.0.join("next.craft_tmp");
    std::fs::write(&next, UBUNTU_LIGHT).expect("another font is written");
    std::fs::rename(&next, &file).expect("and takes the file's place");
    let confirm = app.fx.by_label("Move to Trash").expect("the prompt's button");
    app.fx.click(&confirm).settle();
    settle_until(&mut app.fx, |fx| on_screen(fx, "Some Files Were Not Moved") || !file.exists());
    assert_eq!(std::fs::read(&file).ok().as_deref(), Some(UBUNTU_LIGHT), "the other font stays");
    assert!(on_screen(&app.fx, "Some Files Were Not Moved"), "and the window says so: {:?}", seen(&app.fx));
}

#[test]
fn a_hidden_copy_goes_to_the_trash_by_the_same_folder_rule_as_a_listed_one() {
    let cases: [(Option<&str>, &str, &[&str]); 3] =
        [(None, "B/b.ttf", &["Hack-Regular.ttf", "B/b.ttf"]), (Some("B"), "B/b.ttf", &["B/b.ttf"]), (Some("B"), "Hack-Regular.ttf", &["B/b.ttf"])];
    for (at, (shown, hidden, moved)) in cases.into_iter().enumerate() {
        let folder = |what: &str| temp_folder(&format!("trash-hidden-{at}-{what}"));
        let (fonts, ledger, bin) = (folder("fonts"), folder("ledger"), folder("bin"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        std::fs::create_dir_all(fonts.0.join("B")).expect("the folder is made");
        std::fs::write(fonts.0.join("B/b.ttf"), HACK_REGULAR).expect("a copy is written");
        rescan_to(&mut fx, &shared, &fonts, &["Hack-Regular.ttf", "Ubuntu-Light.ttf", "B/b.ttf"]);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.set_trasher(Arc::new(FolderTrash(bin.0.clone())));
            let key = family(library, "Hack");
            let face = library.snapshot.family(&key).and_then(|family| library.snapshot.faces_of(family).first()).expect("a face").id;
            library.hide_copy(face, &fonts.0.join(hidden));
        }
        settle_library_until(&mut fx, &shared, |library| {
            let key = family(library, "Hack");
            library.snapshot.family(&key).is_some_and(|family| library.snapshot.family_copies(family) == 1)
        });
        shared.borrow_mut().as_mut().expect("open").place = Place::Library(shown.map_or(View::All, |folder| View::Folder(fonts.0.join(folder))));
        try_to_trash(&mut fx, &shared, "Hack");
        for file in ["Hack-Regular.ttf", "B/b.ttf"] {
            assert_eq!(fonts.0.join(file).exists(), !moved.contains(&file), "from {shown:?} with {hidden} hidden: {file}");
        }
    }
}

#[test]
fn the_trash_prompt_names_every_folder_that_loses_files_with_how_many() {
    let (fonts, ledger) = (temp_folder("trash-names"), temp_folder("trash-names-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let mut files: Vec<String> = (10..22).map(|n| format!("A/{n}.ttf")).collect();
    files.push("B/b.ttf".into());
    for file in &files {
        std::fs::create_dir_all(fonts.0.join(file).parent().expect("a folder")).expect("the folder is made");
        std::fs::write(fonts.0.join(file), HACK_REGULAR).expect("a copy is written");
    }
    let mut all: Vec<&str> = files.iter().map(String::as_str).collect();
    all.extend(["Hack-Regular.ttf", "Ubuntu-Light.ttf"]);
    rescan_to(&mut fx, &shared, &fonts, &all);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let key = family(library, "Hack");
        library.ask(Action::AskTrash(vec![key]));
    }
    fx.settle();
    for (folder, count) in [("A", "12 files"), ("B", "1 file")] {
        let folder = fonts.0.join(folder).display().to_string();
        assert!(seen(&fx).iter().any(|text| text.contains(&folder) && text.contains(count)), "{folder} loses {count}: {:?}", seen(&fx));
    }
}

#[test]
fn trashing_a_copy_while_its_font_moves_to_it_or_from_it_leaves_the_font_active_from_the_copy_that_stays() {
    use craft_font_activation::fake::Call;

    // The worker is changing the font over, or the change waits for another request.
    for (to_it, begun) in [(true, true), (true, false), (false, true), (false, false)] {
        let case = format!("to it {to_it}, begun {begun}");
        let fake = Arc::new(Fake::default());
        let (mut fx, shared, folder, held) = library_with_a_folder_of_copies(&format!("trash-moving-{to_it}-{begun}"), &fake);
        let bin = temp_folder(&format!("trash-moving-{to_it}-{begun}-bin"));
        let (stays, goes) = (held[0].0.join("Hack-Regular.ttf"), folder.join("Hack-Regular.ttf"));
        let hack = family(shared.borrow().as_ref().expect("open"), "Hack");
        {
            let mut open = shared.borrow_mut();
            let library = open.as_mut().expect("open");
            library.set_trasher(Arc::new(FolderTrash(bin.0.clone())));
            library.place = Place::Library(View::Folder(folder.clone()));
        }
        if !to_it {
            shared.borrow_mut().as_mut().expect("open").change_activation(&Target::Families(vec![hack.clone()]), super::activation::Change::Activate);
            settle_until(&mut fx, |_| registered_files(&fake).contains(&goes));
            assert!(registered_files(&fake).contains(&goes), "{case}: Hack is active from the copy that will go");
            fx.settle();
        }
        let target = if to_it { &goes } else { &stays };
        let before = fake.calls().len();
        // The system answers once the move is confirmed.
        let gate = fake.hold();
        {
            let mut open = shared.borrow_mut();
            let library = open.as_mut().expect("open");
            if !begun {
                let ubuntu = first_face(library, "Ubuntu").id;
                library.change_activation(&Target::Faces(vec![ubuntu]), super::activation::Change::Deactivate);
            }
            let face = first_face(library, "Hack").id;
            library.use_copy(face, target);
        }
        if begun {
            let asked = |fake: &Fake| fake.calls().iter().skip(before).any(|call| *call == Call::Artifact(target.clone()));
            settle_until(&mut fx, |_| asked(&fake));
            assert!(asked(&fake), "{case}: the worker changes Hack over");
        }
        shared.borrow_mut().as_mut().expect("open").ask(Action::AskTrash(vec![hack]));
        fx.settle();
        assert!(!on_screen(&fx, DEACTIVATES), "{case}: the prompt turns no font off: {:?}", seen(&fx));
        let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
        fx.click(&confirm).settle();
        assert!(goes.exists(), "{case}: the copy stays until the worker has let it go");
        drop(gate);
        settle_until(&mut fx, |fx| !goes.exists() && fx.by_label("Undo").is_some());
        shared.borrow().as_ref().expect("open").service.rescan();
        settle_library_until(&mut fx, &shared, |library| !library.snapshot.files.iter().any(|file| file.key.path == goes));
        settle_until(&mut fx, |_| registered_files(&fake).contains(&stays));
        assert!(!goes.exists(), "{case}: the copy went to the trash");
        assert!(registered_files(&fake).contains(&stays), "{case}: Hack is active from the copy that stays");
        assert!(shared.borrow().as_ref().expect("open").problem().is_none(), "{case}: nothing went wrong");
    }
}

/// Hack and Ubuntu are active from one collection file, which goes to the trash while Hack is on its
/// way to a file of its own: the collection can go only once Ubuntu is off and Hack has moved.
#[test]
fn a_font_leaves_a_collection_on_its_way_to_the_trash_for_the_copy_it_was_moving_to() {
    let folder = |what: &str| temp_folder(&format!("trash-shared-{what}"));
    let (fonts, ledger, bin) = (folder("fonts"), folder("ledger"), folder("bin"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
    let at = |file: &str| fonts.0.join(file);
    for file in ["Hack-Regular.ttf", "Ubuntu-Light.ttf"] {
        std::fs::remove_file(at(file)).expect("the fixture's font goes");
    }
    for folder in ["A", "B"] {
        std::fs::create_dir_all(at(folder)).expect("the folder is made");
    }
    let (pair, copy, icons) = (at("A/pair.ttc"), at("B/b.ttf"), at("icons.ttf"));
    std::fs::write(&pair, collection_file(&[HACK_REGULAR, UBUNTU_LIGHT])).expect("the collection is written");
    std::fs::write(&copy, HACK_REGULAR).expect("a copy is written");
    std::fs::write(&icons, EGUI_ICONS).expect("a font is written");
    rescan_to(&mut fx, &shared, &fonts, &["A/pair.ttc", "B/b.ttf", "icons.ttf"]);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        for name in ["Hack", "Ubuntu"] {
            let face = first_face(library, name).id;
            library.use_copy(face, &pair);
        }
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    assert_eq!(registered_files(&fake), [pair.clone()].into(), "both are active from the collection");

    // The worker is busy with another font until the move is confirmed.
    let gate = fake.hold();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let other = library.snapshot.files.iter().find(|file| file.key.path == icons).and_then(|file| file.faces.first()).expect("a face").id;
        library.change_activation(&Target::Faces(vec![other]), super::activation::Change::Activate);
        let hack = first_face(library, "Hack").id;
        library.use_copy(hack, &copy);
        library.place = Place::Library(View::Folder(at("A")));
        let key = family(library, "Hack");
        library.ask(Action::AskTrash(vec![key]));
    }
    fx.settle();
    assert!(on_screen(&fx, DEACTIVATES), "only Ubuntu is turned off: {:?}", seen(&fx));
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    assert!(pair.exists(), "the collection stays until the worker has let it go");
    drop(gate);
    settle_until(&mut fx, |fx| !pair.exists() && fx.by_label("Undo").is_some());
    assert!(!pair.exists(), "the collection went to the trash: {:?}", seen(&fx));
    assert_eq!(registered_files(&fake), [copy, icons].into(), "Hack is active from its own file");
    assert!(shared.borrow().as_ref().expect("open").problem().is_none(), "nothing went wrong");
}

/// A trash that is a folder and holds each move until it is let go.
struct HeldTrash {
    bin: FolderTrash,
    held: std::sync::atomic::AtomicBool,
}

impl super::trash::Trasher for HeldTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<super::trash::Trashed>, String>> {
        let started = Instant::now();
        while self.held.load(std::sync::atomic::Ordering::SeqCst) && started.elapsed() < READ_WAIT {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.bin.trash(paths)
    }
}

/// A trash that is a folder and dies before it moves the file named `at`.
struct DyingTrash {
    bin: FolderTrash,
    at: &'static str,
}

impl super::trash::Trasher for DyingTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<super::trash::Trashed>, String>> {
        let one = |path: &PathBuf| {
            assert!(!path.ends_with(self.at), "the move dies here, as this test wants");
            self.bin.trash(std::slice::from_ref(path))
        };
        paths.iter().flat_map(one).collect()
    }
}

/// A library of Hack and Ubuntu whose moves to the trash go to a folder and are recorded in
/// another, as the app keeps them between sessions.
struct TrashSessions {
    fonts: TempFolder,
    bin: TempFolder,
    data: TempFolder,
    _ledger: TempFolder,
    fx: Fixture,
    shared: Shared,
}

impl TrashSessions {
    fn open(what: &str) -> TrashSessions {
        let folder = |part: &str| temp_folder(&format!("{what}-{part}"));
        let (fonts, ledger, bin, data) = (folder("fonts"), folder("ledger"), folder("bin"), folder("data"));
        let (fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let sessions = TrashSessions { fonts, bin, data, _ledger: ledger, fx, shared };
        sessions.start_again();
        sessions
    }

    fn bin(&self) -> FolderTrash {
        FolderTrash(self.bin.0.clone())
    }

    /// The trash's part of the library as a new session starts it, over what the last one left.
    fn session(&self, trasher: Arc<dyn super::trash::Trasher>) -> super::trash::State {
        let mut state = super::trash::State::new(trasher);
        state.keep_record(self.data.0.join(super::trash::RECORD_FILE));
        state
    }

    fn start_with(&self, trasher: Arc<dyn super::trash::Trasher>) {
        let session = self.session(trasher);
        self.shared.borrow_mut().as_mut().expect("open").trash = session;
    }

    fn start_again(&self) {
        self.start_with(Arc::new(self.bin()));
    }

    /// Asks to move the families `names` and confirms it.
    fn trash(&mut self, names: &[&str]) {
        {
            let mut held = self.shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let keys = names.iter().map(|name| family(library, name)).collect();
            library.ask(Action::AskTrash(keys));
        }
        self.fx.settle();
        let confirm = self.fx.by_label("Move to Trash").expect("the prompt's button");
        self.fx.click(&confirm).settle();
    }

    /// [`Self::trash`], until the move is reported.
    fn trash_and_wait(&mut self, names: &[&str]) {
        self.trash(names);
        settle_until(&mut self.fx, |fx| seen(fx).iter().any(|text| text.starts_with("Moved ")));
    }

    fn undoable(&self) -> bool {
        self.shared.borrow().as_ref().expect("open").trash.undoable()
    }

    fn undo(&mut self) {
        self.shared.borrow_mut().as_mut().expect("open").ask(Action::UndoTrash);
        self.fx.settle();
    }

    /// Undoes again and again until the files `names` are in the fonts' folder.
    fn undo_until_back(&mut self, names: &[&str]) {
        let started = Instant::now();
        while !self.fonts_hold(names) && started.elapsed() < READ_WAIT {
            self.undo();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(self.fonts_hold(names), "Undo puts {names:?} back; the trash still holds {:?}", self.in_bin());
    }

    fn fonts_hold(&self, names: &[&str]) -> bool {
        names.iter().all(|name| self.fonts.0.join(name).is_file())
    }

    fn in_bin(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.bin.0)
            .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }
}

const HACK_FILE: &str = "Hack-Regular.ttf";
const UBUNTU_FILE: &str = "Ubuntu-Light.ttf";

#[test]
fn a_move_to_the_trash_confirmed_while_another_runs_waits_for_it_and_undo_takes_both_back() {
    let mut app = TrashSessions::open("undo-overlap");
    let held = Arc::new(HeldTrash { bin: app.bin(), held: true.into() });
    app.start_with(held.clone());
    app.trash(&["Hack"]);
    app.trash(&["Ubuntu"]);
    assert!(app.fonts_hold(&[HACK_FILE, UBUNTU_FILE]), "both moves are held");
    held.held.store(false, std::sync::atomic::Ordering::SeqCst);
    settle_until(&mut app.fx, |_| !app.fonts.0.join(HACK_FILE).exists() && !app.fonts.0.join(UBUNTU_FILE).exists());
    assert_eq!(app.in_bin(), [HACK_FILE, UBUNTU_FILE], "both files moved");
    app.undo_until_back(&[HACK_FILE, UBUNTU_FILE]);
    assert!(app.in_bin().is_empty(), "nothing is left in the trash");
}

#[test]
fn a_move_to_the_trash_cut_short_leaves_undo_for_the_file_that_moved_and_not_for_the_one_that_did_not() {
    let mut app = TrashSessions::open("undo-cut-short");
    let dying = Arc::new(DyingTrash { bin: app.bin(), at: UBUNTU_FILE });
    app.start_with(dying);
    app.trash(&["Hack", "Ubuntu"]);
    // The window hears of the end of the move, and lets go of its record.
    settle_until(&mut app.fx, |fx| on_screen(fx, "Some Files Were Not Moved"));
    app.start_again();
    assert!(app.undoable(), "the next session offers Undo for the file that moved");
    app.undo();
    assert!(app.fonts_hold(&[HACK_FILE, UBUNTU_FILE]), "the moved file is back beside the other");
    assert!(!on_screen(&app.fx, "Undo Move to Trash"), "Undo has nothing to say of the file that never moved: {:?}", seen(&app.fx));
    assert!(!app.undoable(), "nothing is left to take back");
}

#[test]
fn undo_goes_on_to_the_move_before_one_that_cannot_be_taken_back() {
    let mut app = TrashSessions::open("undo-blocked");
    let blocked = app.fonts.0.join("Sub");
    std::fs::create_dir_all(&blocked).expect("the folder is made");
    std::fs::rename(app.fonts.0.join(UBUNTU_FILE), blocked.join(UBUNTU_FILE)).expect("the font moves to the folder");
    rescan_to(&mut app.fx, &app.shared, &app.fonts, &[HACK_FILE, "Sub/Ubuntu-Light.ttf"]);
    app.trash_and_wait(&["Hack"]);
    app.trash(&["Ubuntu"]);
    settle_until(&mut app.fx, |_| app.bin.0.join(UBUNTU_FILE).exists());
    // A file where the folder was: the font can't go back there.
    std::fs::remove_dir(&blocked).expect("the folder is empty");
    std::fs::write(&blocked, "in the way").expect("a file takes the folder's name");
    app.undo_until_back(&[HACK_FILE]);

    std::fs::remove_file(&blocked).expect("the way is free");
    app.undo_until_back(&["Sub/Ubuntu-Light.ttf"]);
    assert!(app.in_bin().is_empty(), "nothing is left in the trash");
}

#[test]
fn a_trash_record_with_a_damaged_entry_keeps_the_others_and_a_record_that_is_no_record_is_kept_aside() {
    let mut app = TrashSessions::open("undo-damaged");
    let record = app.data.0.join(super::trash::RECORD_FILE);
    let (from, at) = (app.fonts.0.join(HACK_FILE), app.bin.0.join(HACK_FILE));
    std::fs::rename(&from, &at).expect("the font is in the trash");
    // As version 0.1.0 writes it, but for the first entry of the second move.
    let written = serde_json::json!([[{ "from": "/gone.ttf", "at": "/gone.ttf" }], [{ "from": 1 }, { "from": from, "at": at }]]);
    std::fs::write(&record, written.to_string()).expect("the record is written");
    app.start_again();
    assert!(app.undoable(), "the sound entry is offered");
    app.start_again();
    assert!(app.undoable(), "and in the session after");
    app.undo_until_back(&[HACK_FILE]);

    std::fs::write(&record, "not a record").expect("the record is damaged");
    app.start_again();
    app.trash_and_wait(&["Ubuntu"]);
    let kept = std::fs::read_dir(&app.data.0)
        .expect("the data folder")
        .flatten()
        .any(|entry| std::fs::read_to_string(entry.path()).is_ok_and(|text| text == "not a record"));
    assert!(kept, "the damaged record is still there under some name");
    app.start_again();
    app.undo_until_back(&[UBUNTU_FILE]);
}

#[test]
fn a_move_to_the_trash_whose_record_cannot_be_saved_says_undo_ends_with_the_session_and_undo_works_in_it() {
    let mut app = TrashSessions::open("undo-unsaved");
    std::fs::remove_dir(&app.data.0).expect("the data folder is empty");
    std::fs::write(&app.data.0, "a file").expect("a file takes the data folder's place");
    app.start_again();
    app.trash_and_wait(&["Hack"]);
    let warned = seen(&app.fx).iter().any(|text| text.starts_with("Undo for this move works only until the app closes"));
    app.undo_until_back(&[HACK_FILE]);
    std::fs::remove_file(&app.data.0).expect("the file goes");
    assert!(warned, "the notice says Undo won't outlast the session");
}

#[test]
fn moves_to_the_trash_of_two_windows_are_all_there_for_undo_in_the_next_session() {
    let mut app = TrashSessions::open("undo-two-windows");
    // The second window reads the record before the first one's move.
    let second = app.session(Arc::new(app.bin()));
    app.trash_and_wait(&["Hack"]);
    app.shared.borrow_mut().as_mut().expect("open").trash = second;
    app.fx.settle();
    app.trash_and_wait(&["Ubuntu"]);
    app.start_again();
    app.undo_until_back(&[HACK_FILE, UBUNTU_FILE]);
}

#[test]
fn undo_waits_for_a_trash_that_is_away_and_leaves_another_file_that_took_the_font_s_place_in_it() {
    let mut app = TrashSessions::open("undo-away");
    app.trash_and_wait(&["Hack"]);
    let away = app.bin.0.with_extension("away");
    std::fs::rename(&app.bin.0, &away).expect("the trash goes away");
    app.start_again();
    assert!(!app.undoable(), "Undo can't reach the trash");
    std::fs::rename(&away, &app.bin.0).expect("the trash is back");
    app.start_again();
    assert!(app.undoable(), "Undo reaches it again");

    std::fs::write(app.bin.0.join(HACK_FILE), "another file").expect("the trash was emptied and holds another file");
    app.start_again();
    assert!(!app.undoable(), "the font is gone from the trash");
    app.undo();
    assert_eq!(app.in_bin(), [HACK_FILE], "the other file stays in the trash");
}

#[test]
fn undo_leaves_the_font_in_the_trash_while_its_library_folder_is_away_and_makes_no_folder_in_its_place() {
    let mut app = TrashSessions::open("undo-folder-away");
    app.trash_and_wait(&["Hack"]);
    let away = app.fonts.0.with_extension("away");
    std::fs::rename(&app.fonts.0, &away).expect("the folder goes away");
    app.undo();
    let made = app.fonts.0.exists();
    let (kept, said) = (app.in_bin(), seen(&app.fx));
    if made {
        let _ = std::fs::remove_dir_all(&app.fonts.0);
    }
    std::fs::rename(&away, &app.fonts.0).expect("the folder is back");
    assert!(!made, "no folder is made in its place");
    assert_eq!(kept, [HACK_FILE], "the trash still holds the font");
    assert!(said.iter().any(|text| text.contains("not put back")), "and the user hears it: {said:?}");
    app.undo_until_back(&[HACK_FILE]);
}

#[test]
fn a_move_to_the_trash_without_a_data_folder_says_undo_ends_with_the_session() {
    let (fonts, ledger, bin) = (temp_folder("undo-no-data"), temp_folder("undo-no-data-ledger"), temp_folder("undo-no-data-bin"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").set_trasher(Arc::new(FolderTrash(bin.0.clone())));
    try_to_trash(&mut fx, &shared, "Hack");
    assert!(bin.0.join(HACK_FILE).exists(), "the file moved");
    let warned = |text: &String| text.starts_with("Undo for this move works only until the app closes");
    assert!(seen(&fx).iter().any(warned), "the notice says Undo won't outlast the session: {:?}", seen(&fx));
}

#[test]
fn the_status_and_the_sample_field_share_the_bottom_line_which_grows_taller() {
    let (fonts, ledger) = (temp_folder("bottom-bar"), temp_folder("bottom-bar-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    let (mut fx, _shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    let rect = |fx: &Fixture, name: &str| fx.by_label(name).unwrap_or_else(|| panic!("{name} shows: {:?}", seen(fx))).rect;
    let (status, field, samples, bar) = (rect(&fx, "2 families"), rect(&fx, "Sample text"), rect(&fx, "Samples"), rect(&fx, "Bottom bar"));
    assert!(status.top() < field.center().y && field.center().y < status.bottom(), "the status and the field are on one line: {status:?} {field:?}");
    assert!(field.width() + status.width() + samples.width() <= bar.width(), "the field leaves the line room for the status and the controls");

    let divider = fx.by_label("Resize sample bar").expect("the bar's top edge is a named divider");
    fx.drag(&divider, vec2(0.0, -80.0)).settle();
    let (tall_status, tall_field) = (rect(&fx, "2 families"), rect(&fx, "Sample text"));
    assert!((tall_status.bottom() - status.bottom()).abs() < 1.0, "the status stays on the bottom line: {status:?} {tall_status:?}");
    assert!(tall_field.height() > field.height() + 40.0, "the field takes the bar's new height: {field:?} {tall_field:?}");
    assert!(prefs.lock().get().sample_bar.height.is_some(), "the height is saved");
}

#[test]
fn print_specimen_previews_the_pages_and_save_as_pdf_writes_them_to_a_file() {
    use super::print::{Ask, Choices, Done};

    let (fonts, ledger, into) = (temp_folder("print"), temp_folder("print-ledger"), temp_folder("print-into"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintSpecimen, FireSource::Menu);
    fx.settle();
    assert!(on_screen(&fx, "Print Specimen"), "the Print dialog opens: {:?}", seen(&fx));
    let started = Instant::now();
    while !on_screen(&fx, "A4, 1 page") {
        assert!(started.elapsed() < READ_WAIT, "the preview lays out one page: {:?}", seen(&fx));
        std::thread::sleep(Duration::from_millis(20));
        fx.settle();
    }
    assert!(on_screen(&fx, "No printers were found. Save as PDF still works."), "the dialog says why only saving works: {:?}", seen(&fx));

    // Save as PDF, with the file the save picker gives.
    let file = into.0.join("Hack.pdf");
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let request = library.printing.open_request().expect("the dialog prints Hack's specimen");
        library.ask(Action::Print(Ask::Save { request, choices: Choices::default(), into: file.clone() }));
    }
    let started = Instant::now();
    let outcome = loop {
        fx.settle();
        if let Some(outcome) = shared.borrow().as_ref().and_then(|library| library.printing.outcome.clone()) {
            break outcome;
        }
        assert!(started.elapsed() < READ_WAIT, "the save ends");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(outcome.done, Ok(Done::Saved(file.clone())), "{outcome:?}");
    assert!(std::fs::read(&file).expect("the PDF is written").starts_with(b"%PDF"), "the file is a PDF");
    // The save may have ended in the last frame.
    fx.settle();
    assert!(fx.texts().iter().any(|painted| painted.text.starts_with("Saved 1 page")), "a note says what was saved: {:?}", seen(&fx));
}

/// The Print dialog names the compared families its pages leave out, before anything is printed, and
/// the sheet is named by the others. A family gone from the library keeps the name it had, or its
/// folded one without what tells its styles apart.
#[test]
fn the_print_dialog_names_the_compared_families_it_leaves_out() {
    let (fonts, ledger) = (temp_folder("print-gone"), temp_folder("print-gone-ledger"));
    let prefs = settings();
    let member = |family: &str, name: &str| crate::prefs::CompareMember {
        family: family.to_owned(),
        name: name.to_owned(),
        ..crate::prefs::CompareMember::default()
    };
    let hack = FamilyKey::of("Hack").0.to_string();
    prefs.lock().update(|prefs| {
        prefs.compare.members = vec![member("gone sans", "Gone Sans"), member(&hack, ""), member("old serif/0400010000/regular", "")];
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    shared.borrow_mut().as_mut().expect("open").printing.set_discover(Arc::new(Vec::new));
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintComparison, FireSource::Menu);
    settle_until(&mut fx, |fx| on_screen(fx, "A4, 1 page"));
    let note = "Left out, as the font couldn't be read: Gone Sans, old serif.";
    assert!(on_screen(&fx, note), "the dialog names them: {:?}", seen(&fx));
    assert!(on_screen(&fx, "No printers were found. Save as PDF still works."), "beside its other note: {:?}", seen(&fx));
}

/// The PDF takes the old file's place once it is whole: the old file is never written into, so a
/// save that fails halfway leaves it as it was.
#[test]
fn a_pdf_saved_over_a_file_takes_its_place_whole() {
    use super::print::{Ask, Choices, Done};

    let (fonts, ledger, into) = (temp_folder("print-over"), temp_folder("print-over-ledger"), temp_folder("print-over-into"));
    let (file, kept) = (into.0.join("Hack.pdf"), into.0.join("the same file.pdf"));
    std::fs::write(&file, b"an older sheet").expect("the older file is written");
    std::fs::hard_link(&file, &kept).expect("a second name of the older file");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::PrintSpecimen, FireSource::Menu);
    fx.settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let request = library.printing.open_request().expect("the dialog prints Hack's specimen");
        library.ask(Action::Print(Ask::Save { request, choices: Choices::default(), into: file.clone() }));
    }
    let outcome = || shared.borrow().as_ref().and_then(|library| library.printing.outcome.clone());
    settle_until(&mut fx, |_| outcome().is_some());
    assert_eq!(outcome().map(|outcome| outcome.done), Some(Ok(Done::Saved(file.clone()))));
    assert!(std::fs::read(&file).expect("the PDF is written").starts_with(b"%PDF"), "the file is the new PDF");
    assert_eq!(std::fs::read(&kept).expect("the older file is there"), b"an older sheet", "and the older one was not written into");
}

#[test]
fn save_glyphs_as_pdf_writes_the_sheet_to_the_file_the_save_picker_answers() {
    use super::print::Done;

    let (fonts, ledger, into) = (temp_folder("save-glyphs"), temp_folder("save-glyphs-ledger"), temp_folder("save-glyphs-into"));
    let file = into.0.join("Hack glyphs.pdf");
    let files: Arc<dyn Files> = Arc::new(ScriptedFiles::answering([Picked::Saved { path: file.clone(), file_type: Some(0) }]));
    let (mut fx, shared) = open_library_on(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings(), Arc::new(NoStore), Some(files));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::SaveGlyphsPdf, FireSource::Menu);
    let started = Instant::now();
    let outcome = loop {
        fx.settle();
        if let Some(outcome) = shared.borrow().as_ref().and_then(|library| library.printing.outcome.clone()) {
            break outcome;
        }
        assert!(started.elapsed() < READ_WAIT, "the save ends");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(outcome.done, Ok(Done::Saved(file.clone())), "{outcome:?}");
    assert!(std::fs::read(&file).expect("the PDF is written").starts_with(b"%PDF"), "the file is a PDF");
}

#[test]
fn the_sample_field_keeps_its_place_while_the_status_changes_and_has_as_much_room_above_as_below() {
    let (fonts, ledger) = (temp_folder("status-slot"), temp_folder("status-slot-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let rect = |fx: &Fixture, name: &str| fx.by_label(name).unwrap_or_else(|| panic!("{name} shows: {:?}", seen(fx))).rect;
    let (field, bar) = (rect(&fx, "Sample text"), rect(&fx, "Bottom bar"));
    let (above, below) = (field.top() - bar.top(), bar.bottom() - field.bottom());
    assert!((above - below).abs() <= 1.0, "the field has as much room above as below: {above} {below}");

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    assert!(on_screen(&fx, "2 families · 1 selected"), "the status counts the selection: {:?}", seen(&fx));
    assert!((rect(&fx, "Sample text").left() - field.left()).abs() < 0.5, "a selection leaves the field where it was");

    shared.borrow_mut().as_mut().expect("open").view.filters.categories.push(craft_font_library::Category::Mono.id().to_owned());
    fx.settle();
    assert!(on_screen(&fx, "1 of 2 families · 1 selected"), "the status counts the filtered families: {:?}", seen(&fx));
    assert!((rect(&fx, "Sample text").left() - field.left()).abs() < 0.5, "a filter leaves the field where it was");
}

#[test]
fn the_activation_keys_act_on_the_folder_the_sidebar_shows_and_on_the_selected_family_from_the_families() {
    let (fonts, ledger) = (temp_folder("folder-keys"), temp_folder("folder-keys-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let label = {
        let held = shared.borrow();
        held.as_ref().expect("open").sources.folder_labels(std::slice::from_ref(&fonts.0), &LibraryWords::default()).remove(0)
    };
    let wait = |fx: &mut Fixture| {
        run_fired(fx, &shared);
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
        fx.settle();
    };
    let shortcut = Modifiers::COMMAND | Modifiers::SHIFT;

    // A click on the folder's row shows the folder and leaves the keys in the sidebar: the
    // shortcut activates every font in it.
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Library(View::Folder(fonts.0.clone())), "the folder is shown");
    fx.key(Key::A, shortcut).settle();
    wait(&mut fx);
    assert_eq!(fake.registered().len(), 2, "Activate in the sidebar activated both fonts of the folder");

    // From the families the keys act on the selected family alone.
    let tile = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|key| tree.name_of(*key).is_some_and(|name| name.starts_with("Hack, ")));
        node.and_then(|node| fx.target(node)).expect("Hack's tile is on screen")
    };
    fx.click(&tile).advance(MULTI_CLICK_TIME).settle();
    fx.key(Key::D, shortcut).settle();
    wait(&mut fx);
    assert_eq!(fake.registered().len(), 1, "Deactivate in the families deactivated Hack alone");

    // Back in the sidebar, Deactivate takes the whole folder off.
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    fx.key(Key::D, shortcut).settle();
    wait(&mut fx);
    assert!(fake.registered().is_empty(), "Deactivate in the sidebar deactivated the folder's fonts");
}

/// A library of Hack, Ubuntu and the icon font, with the sidebar's row of its folder.
fn library_of_three(fonts: &TempFolder, ledger: &TempFolder, fake: &Arc<Fake>) -> (Fixture, Shared, String) {
    std::fs::write(fonts.0.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
    let (fx, shared) = open_library(fonts, ledger, fake);
    let label = shared.borrow().as_ref().expect("open").sources.folder_labels(std::slice::from_ref(&fonts.0), &LibraryWords::default()).remove(0);
    (fx, shared, label)
}

#[test]
fn the_selection_bar_s_buttons_act_on_the_selected_families_while_the_sidebar_shows_their_folder_and_has_the_keys() {
    let (fonts, ledger) = (temp_folder("bar-buttons"), temp_folder("bar-buttons-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared, label) = library_of_three(&fonts, &ledger, &fake);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let two = vec![family(library, "Hack"), family(library, "Ubuntu")];
        library.selection = Selection::new(two.clone(), Some(two[0].clone()), Some(two[0].clone()));
    }
    fx.settle();
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    assert!(on_screen(&fx, "2 selected"), "the bar still counts the selection: {:?}", seen(&fx));

    for (button, left) in [("Activate", 2), ("Deactivate", 0)] {
        let button = fx.by_label(button).unwrap_or_else(|| panic!("the bar has {button}: {:?}", seen(&fx)));
        fx.click(&button).settle();
        run_fired(&mut fx, &shared);
        assert_eq!(fake.registered().len(), left, "the button acts on the two selected families of the folder's three");
    }
}

#[test]
fn with_no_family_selected_the_activation_keys_do_nothing_outside_the_sidebar() {
    let (fonts, ledger) = (temp_folder("no-selection-keys"), temp_folder("no-selection-keys-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared, label) = library_of_three(&fonts, &ledger, &fake);
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    let shortcut = Modifiers::COMMAND | Modifiers::SHIFT;

    craft::ui::runtime::focus::request(fx.ctx(), craft::ui::runtime::focus::FocusTarget::Id(super::topbar::search_id()));
    fx.settle();
    fx.key(Key::A, shortcut).settle();
    run_fired(&mut fx, &shared);
    assert!(fake.registered().is_empty(), "the shortcut in the search field activates nothing");

    craft::ui::runtime::focus::request(fx.ctx(), craft::ui::runtime::focus::FocusTarget::Id(view::families_id()));
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").selection = Selection::default();
    fx.settle();
    for (key, mods) in [(Key::A, shortcut), (Key::Space, Modifiers::NONE)] {
        fx.key(key, mods).settle();
        run_fired(&mut fx, &shared);
        assert!(fake.registered().is_empty(), "{key:?} in the families activates nothing while none is selected");
    }

    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    fx.key(Key::A, shortcut).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(fake.registered().len(), 3, "the shortcut in the sidebar activates the folder");
}

#[test]
fn the_menu_bar_leaves_shortcuts_to_the_window_unless_a_text_field_has_the_keys() {
    let (fonts, ledger) = (temp_folder("menu-gate"), temp_folder("menu-gate-ledger"));
    let (mut fx, shared, label) = library_of_three(&fonts, &ledger, &Arc::new(Fake::default()));
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    assert!(!crate::menus::gate(fx.ctx()).text_editing, "a sidebar row is no text field");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewCollection, FireSource::Menu);
    fx.settle();
    assert!(crate::menus::gate(fx.ctx()).text_editing, "the field a new collection is named in is");
}

#[test]
fn the_activation_commands_are_off_and_leave_a_selection_out_of_sight_alone() {
    let (fonts, ledger) = (temp_folder("unseen"), temp_folder("unseen-ledger"));
    let fake = Arc::new(Fake::default());
    let (fx, shared) = open_library(&fonts, &ledger, &fake);
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    library.selection = Selection::single(family(library, "Hack"));
    let mut commands = Commands::default();
    for place in [Place::Catalogue { source: None }, Place::Compare] {
        library.place = place.clone();
        commands.update(library, &LibraryWords::default());
        for command in [LibraryCommand::Activate, LibraryCommand::Deactivate, LibraryCommand::ToggleActive] {
            let state = commands.states().get(&command.into()).cloned().expect("it has a state");
            assert!(!state.is_enabled(), "{command:?} is off in {place:?}");
        }
        for source in [FireSource::Key, FireSource::Menu, FireSource::Automation] {
            library.run(fx.ctx(), LibraryCommand::Activate, source);
            assert!(library.activation.wait_idle(READ_WAIT), "the worker is idle");
            assert!(fake.registered().is_empty(), "{place:?}, {source:?}");
        }
    }
}

#[test]
fn the_activation_keys_leave_a_tag_without_a_row_in_the_sidebar_alone() {
    let (fonts, ledger) = (temp_folder("rowless"), temp_folder("rowless-ledger"));
    let fake = Arc::new(Fake::default());
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.sidebar.show_tags = false);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &fake, Vec::new(), prefs.clone());
    let (all, _) = sidebar_row(&fx, "All Fonts").expect("the row is shown");
    fx.click(&all).settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let id = library.marks.create_tag("Client", 0).expect("the tag is made");
        library.marks.add_to_tag(id, &hack).expect("Hack has it");
        library.place = Place::Library(View::Tag(id));
    }
    fx.settle();
    let press = |fx: &mut Fixture| {
        fx.key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT).settle();
        run_fired(fx, &shared);
    };
    press(&mut fx);
    assert!(fake.registered().is_empty(), "the keys in the sidebar act on no hidden row");
    prefs.lock().update(|prefs| prefs.sidebar.show_tags = true);
    fx.settle();
    press(&mut fx);
    assert_eq!(fake.registered().len(), 1, "and on the tag once it has a row");
}

#[test]
fn the_activation_keys_act_on_the_selection_while_a_name_is_typed_in_the_sidebar() {
    let (fonts, ledger) = (temp_folder("naming-keys"), temp_folder("naming-keys-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared, label) = library_of_three(&fonts, &ledger, &fake);
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.run(fx.ctx(), LibraryCommand::RenamePlace, FireSource::Menu);
    }
    fx.settle();
    assert!(crate::menus::gate(fx.ctx()).text_editing, "the folder's name is being typed");
    fx.key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT).settle();
    run_fired(&mut fx, &shared);
    assert_eq!(fake.registered().len(), 1, "Hack alone, as from the Mac's menu bar");
}

#[test]
fn an_activation_command_that_finds_nothing_to_act_on_says_so() {
    let (fonts, ledger, system) = (temp_folder("unmet"), temp_folder("unmet-ledger"), temp_folder("unmet-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    let (all, _) = sidebar_row(&fx, "All Fonts").expect("the row is shown");
    fx.click(&all).settle();
    let (hack, empty) = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        (family(library, "Hack"), library.marks.create_collection("Empty", 0).expect("made"))
    };
    let nothing_here = "Nothing here can be activated or deactivated";
    let cases = [
        (Place::Library(View::All), None, "Select a font first"),
        (Place::Library(View::All), Some(icons), "Installed fonts are always available"),
        (Place::Library(View::Collection(empty)), Some(hack.clone()), nothing_here),
        (Place::Catalogue { source: None }, Some(hack), nothing_here),
    ];
    for (place, selected, said) in cases {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.place = place.clone();
            library.selection = selected.clone().map_or_else(Selection::default, Selection::single);
        }
        // What was said before is said again only once it has faded.
        fx.advance(60.0).settle();
        frame::take_output(fx.ctx());
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = selected.clone().map_or_else(Selection::default, Selection::single);
            library.run(fx.ctx(), LibraryCommand::Activate, FireSource::Key);
        }
        fx.settle();
        let heard = frame::take_output(fx.ctx()).announcements;
        assert!(heard.iter().any(|text| text == said), "{place:?}, {selected:?}: {heard:?}");
        assert!(on_screen(&fx, said), "{place:?}, {selected:?}: the window shows it: {:?}", seen(&fx));
    }
    shared.borrow_mut().as_mut().expect("open").place = Place::Library(View::All);
    fx.settle();
    assert!(!on_screen(&fx, nothing_here), "it goes once another place shows: {:?}", seen(&fx));
}

#[test]
fn an_activation_key_whose_command_is_off_says_why() {
    let (fonts, ledger) = (temp_folder("declined"), temp_folder("declined-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let (all, _) = sidebar_row(&fx, "All Fonts").expect("the row is shown");
    fx.click(&all).settle();
    for command in [LibraryCommand::ToggleFavourite, LibraryCommand::Activate] {
        fx.command_state(command, CommandState::new().enabled(false));
    }
    let said = "Select a font first";
    for (key, modifiers, says) in [(Key::D, Modifiers::COMMAND, false), (Key::A, Modifiers::COMMAND | Modifiers::SHIFT, true)] {
        frame::take_output(fx.ctx());
        fx.key(key, modifiers).settle();
        let declined = frame::take_output(fx.ctx()).declined;
        assert_eq!(declined.len(), 1, "{key:?}: the command is off");
        shared.borrow_mut().as_mut().expect("open").explain_declined(&declined);
        fx.settle();
        assert_eq!(on_screen(&fx, said), says, "{key:?}: {:?}", seen(&fx));
    }
}

#[test]
fn the_activation_keys_are_on_in_the_sidebar_for_a_view_they_can_change_whatever_is_selected() {
    let (fonts, ledger, system) = (temp_folder("keys-on"), temp_folder("keys-on-ledger"), temp_folder("keys-on-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let id = library.marks.create_collection("Posters", 0).expect("the collection is made");
        library.marks.add_to_collection(id, &hack).expect("Hack is in it");
        library.selection = Selection::single(icons);
    }
    fx.settle();
    let (row, _) = sidebar_row(&fx, "Posters").expect("the collection's row");
    fx.click(&row).settle();
    let mut commands = Commands::default();
    commands.update(shared.borrow().as_ref().expect("open"), &LibraryWords::default());
    let state = commands.states().get(&LibraryCommand::Activate.into()).cloned().expect("Activate has a state");
    assert!(state.is_enabled(), "Hack in the collection can be activated, though the selected family is installed");
}

#[test]
fn a_folder_s_activation_dot_activates_its_fonts_reads_mixed_when_some_are_on_and_deactivates_them_when_all_are() {
    let (fonts, ledger) = (temp_folder("sidebar-dot"), temp_folder("sidebar-dot-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let (label, hack, ubuntu) = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let label = library.sources.folder_labels(std::slice::from_ref(&fonts.0), &LibraryWords::default()).remove(0);
        let (hack, ubuntu) = (family(library, "Hack"), family(library, "Ubuntu"));
        library.selection = Selection::single(ubuntu.clone());
        (label, hack, ubuntu)
    };
    fx.settle();
    let name = format!("Activate {label}");
    let dot = |fx: &Fixture| fx.by_label(&name).expect("the folder's row shows its activation dot, named for the folder");
    let state = |fx: &Fixture| fx.tree().toggled_of(dot(fx).node);
    let wait = |fx: &mut Fixture| {
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
        fx.settle();
    };
    assert_eq!(state(&fx), Some(craft::behavior::Mixed::Same(false)), "nothing is active yet");

    fx.click(&dot(&fx)).settle();
    wait(&mut fx);
    assert_eq!(fake.registered().len(), 2, "the dot activated both fonts of the folder");
    assert_eq!(state(&fx), Some(craft::behavior::Mixed::Same(true)));
    {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert_eq!(library.place, Place::Library(View::All), "the place shown stays");
        assert_eq!(library.selection.items, [ubuntu], "the selection stays on Ubuntu");
    }

    shared.borrow_mut().as_mut().expect("open").change_activation(&Target::Families(vec![hack]), super::activation::Change::Deactivate);
    wait(&mut fx);
    assert_eq!(state(&fx), Some(craft::behavior::Mixed::Mixed), "with one of two fonts on, the dot reads mixed");

    // From mixed a click activates them all, and once all are on it deactivates them.
    fx.click(&dot(&fx)).settle();
    wait(&mut fx);
    assert_eq!(fake.registered().len(), 2, "the click from mixed activated the rest");
    fx.click(&dot(&fx)).settle();
    wait(&mut fx);
    assert!(fake.registered().is_empty(), "the click with all on deactivated them");
    assert_eq!(state(&fx), Some(craft::behavior::Mixed::Same(false)));

    // The keyboard reaches the dot from its row: Forward moves into it and Space flips it.
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    fx.key(Key::ArrowRight, Modifiers::NONE).settle();
    let focused = fx.tree().focused_key();
    assert_eq!(fx.tree().name_of(focused), Some(name.as_str()), "Forward from the row moves to its dot");
    fx.key(Key::Space, Modifiers::NONE).settle();
    wait(&mut fx);
    assert_eq!(fake.registered().len(), 2, "Space on the dot activated the folder's fonts");
}

#[test]
fn opening_and_closing_the_online_page_s_advanced_section_leaves_the_settings_above_it_in_place() {
    let (fonts, ledger, dir) = (temp_folder("online-advanced"), temp_folder("online-advanced-ledger"), temp_folder("online-advanced-store"));
    let store: Arc<dyn Installer> = Arc::new(store_in(&dir).expect("a store in the folder").with_default_preview_service("https://fonts.example"));
    let (mut fx, shared) = open_library_in(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings(), store);
    let mut look = crate::look::SuiteLook::memory();
    let mut input = craft::ui::runtime::frame::FrameInput::new(look.root());
    look.frame(fx.ctx(), &mut input);
    fx.root(input.root);
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Settings, FireSource::Key);
    fx.settle();
    fx.settle();
    let page = fx.by_label("Online").expect("the Online page is listed");
    fx.click(&page).settle();
    let rects = |fx: &Fixture| {
        ["Allow font downloads", "Show font previews"].map(|name| {
            let painted = fx.texts().iter().find(|painted| painted.text == name).map(|painted| painted.rect);
            painted.unwrap_or_else(|| panic!("{name} shows: {:?}", seen(fx)))
        })
    };
    let section = |fx: &Fixture| {
        let tree = fx.tree();
        let key = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some("Advanced") && tree.role_of(key) == Some(Role::GROUP));
        key.and_then(|key| fx.target(key)).expect("the Advanced section").rect.height()
    };
    let toggle = |fx: &mut Fixture| {
        let tree = fx.tree();
        let key = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some("Advanced") && tree.role_of(key) == Some(Role::BUTTON));
        let disclosure = key.and_then(|key| fx.target(key)).unwrap_or_else(|| panic!("the Advanced section's disclosure: {:?}", seen(fx)));
        fx.click(&disclosure).settle();
    };
    // The section starts closed while the default server is in effect.
    let closed = section(&fx);
    let before = rects(&fx);
    toggle(&mut fx);
    let open = section(&fx);
    assert!(open > closed, "the click opens the section");
    assert_eq!(rects(&fx), before, "the settings above the section stay where they were");
    toggle(&mut fx);
    assert!(section(&fx) < open, "the second click closes it");
    assert_eq!(rects(&fx), before, "and they stay there when it closes");
}

#[test]
fn a_quit_closes_settings_and_keeps_the_server_typed_there() {
    let (fonts, ledger, dir) = (temp_folder("quit-settings"), temp_folder("quit-settings-ledger"), temp_folder("quit-settings-store"));
    let store: Arc<dyn Installer> = Arc::new(store_in(&dir).expect("a store in the folder"));
    let (mut fx, shared) = open_library_in(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings(), Arc::clone(&store));
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Settings, FireSource::Key);
    fx.settle();
    fx.settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    library.activation_ui.settings.type_server("https://typed.example");
    crate::settings::close(library, &mut Arc::clone(&store), &LibraryWords::default());
    assert!(!library.activation_ui.settings.open);
    assert!(store.preview_service().is_some_and(|server| server.starts_with("https://typed.example")), "{:?}", store.preview_service());
}

#[test]
fn a_search_shows_the_collections_and_subfolders_it_finds_by_kind_with_their_counts_and_one_opens_its_place() {
    let (fonts, ledger) = (temp_folder("search-places"), temp_folder("search-places-ledger"));
    // A folder inside the library folder, holding one font.
    let inner = fonts.0.join("Poster Brand");
    std::fs::create_dir_all(&inner).expect("the folder is made");
    std::fs::write(inner.join("egui-icons.ttf"), EGUI_ICONS).expect("a font is written");
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let collection = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        let collection = library.marks.create_collection("Poster", 0).expect("the collection is made");
        let faces = view::faces_of(&library.snapshot, std::slice::from_ref(&hack));
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(collection), faces))));
        library.search = "poste".to_owned();
        collection
    };
    fx.settle();
    // The sidebar has headings of the same names, so these are looked for inside the matches row.
    let row = fx.by_label("Matching places").unwrap_or_else(|| panic!("the matches show: {:?}", seen(&fx))).rect;
    for heading in ["Collections", "Folders"] {
        let headed = fx.texts().iter().any(|painted| painted.text.eq_ignore_ascii_case(heading) && row.contains_rect(painted.rect));
        assert!(headed, "the matches are headed by their kind, {heading}: {:?}", seen(&fx));
    }
    assert!(fx.by_label("Poster Brand 1").is_some(), "a folder inside a library folder is found too: {:?}", seen(&fx));
    let button = fx.by_label("Poster 1").unwrap_or_else(|| panic!("the collection shows with its one family: {:?}", seen(&fx)));
    let at = fx.visible(&button).expect("the button is in view").rect.center();
    fx.frame(vec![pointer::moved(at), pointer::press(at)]);
    fx.frame(vec![pointer::release(at)]);
    fx.settle();
    {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert_eq!(library.place, Place::Library(View::Collection(collection)), "the button opens the collection");
        assert!(library.search.is_empty(), "and clears the search");
    }

    // The search options can turn the matches off.
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.place = Place::Library(View::All);
        library.search = "poste".to_owned();
        library.view.search_places = false;
    }
    fx.settle();
    assert!(fx.by_label("Poster 1").is_none(), "with the option off the search lists no places");
}

#[test]
fn the_font_list_page_turns_off_the_marks_of_missing_letters() {
    let (fonts, ledger) = (temp_folder("font-list-page"), temp_folder("font-list-page-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    // Hack has no kana: its row counts the missing letter.
    shared.borrow_mut().as_mut().expect("open").view.sample = "Hack あ".to_owned();
    fx.settle();
    let missing = |fx: &Fixture| seen(fx).iter().any(|text| text.starts_with("Missing "));
    assert!(missing(&fx), "a font lacking a letter of the sample says so: {:?}", seen(&fx));

    open_settings_page(&mut fx, &shared, "Font list");
    let check = fx.by_label("Mark letters a font doesn't have").unwrap_or_else(|| panic!("the setting is named: {:?}", seen(&fx)));
    fx.click(&check).settle();
    assert!(!shared.borrow().as_ref().expect("open").view.mark_missing, "the marks are off");
    shared.borrow_mut().as_mut().expect("open").activation_ui.settings.open = false;
    fx.settle();
    assert!(!missing(&fx), "no font's row counts missing letters: {:?}", seen(&fx));
}

#[test]
fn a_wheel_notch_over_the_font_list_scrolls_further_at_fast_than_at_slow() {
    let (fonts, ledger) = (temp_folder("scroll-speed"), temp_folder("scroll-speed-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.layout = Layout::List;
        library.view.size = 120.0;
    }
    // Three rows of large samples in a low window: the list has room to scroll.
    fx.room(vec2(1120.0, 420.0)).settle();
    // Where each family's name is painted in the list.
    let names = |fx: &Fixture, list: Rect| -> Vec<(String, f32)> {
        let families = ["Hack", "Slider Test", "Ubuntu"];
        fx.texts()
            .iter()
            .filter(|text| families.contains(&text.text.as_str()) && list.contains(text.rect.center()))
            .map(|text| (text.text.clone(), text.rect.top()))
            .collect()
    };
    let mut notch = |speed: ScrollSpeed| {
        shared.borrow_mut().as_mut().expect("open").view.scroll_speed = speed;
        let list = fx.by_label("Font families").unwrap_or_else(|| panic!("the font list: {:?}", seen(&fx))).rect;
        fx.root(RootEnv::default());
        fx.frame(vec![pointer::moved(list.center()), pointer::wheel_lines(50.0)]).settle();
        let before = names(&fx, list);
        // The speed is set before the frame, from where the pointer rested in the last one, as the app sets it.
        let root = shared.borrow().as_ref().expect("open").wheel_root(fx.ctx(), RootEnv::default());
        fx.root(root);
        fx.frame(vec![pointer::wheel_lines(-1.0)]).settle();
        let after = names(&fx, list);
        let moved = before.iter().find_map(|(name, top)| after.iter().find(|(seen, _)| seen == name).map(|(_, now)| top - now));
        moved.unwrap_or_else(|| panic!("a family's name shows before and after the notch: {before:?} {after:?}"))
    };
    let slow = notch(ScrollSpeed::Slow);
    let fast = notch(ScrollSpeed::Fast);
    assert!(slow > 0.0, "a notch scrolls the list at Slow: {slow}");
    assert!(fast > slow, "a notch at Fast goes further than at Slow: {fast} against {slow}");
}

/// The swatch of the open Colour menu named `name`.
fn colour_swatch(fx: &Fixture, name: &str) -> Option<craft::ui::testing::Target> {
    let tree = fx.tree();
    let node = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some(name) && tree.role_of(key) == Some(Role::RADIO_BUTTON));
    node.and_then(|node| fx.target(node))
}

/// The colour of the collection `id`.
fn collection_colour(shared: &Shared, id: craft_font_library::MarkId) -> Option<u8> {
    shared.borrow().as_ref().expect("open").marks.data().collections.iter().find(|c| c.id == id).map(|c| c.colour)
}

/// The inks the activation dot named `name` is painted in.
fn dot_inks(fx: &mut Fixture, name: &str) -> Vec<craft::egui::Color32> {
    let dot = fx.by_label(name).unwrap_or_else(|| panic!("the row has its dot: {:?}", seen(fx))).rect.expand(1.0);
    fx.frame_clipped_shapes()
        .into_iter()
        .flat_map(|(_, shape)| match shape {
            craft::egui::Shape::Rect(drawn) if dot.contains_rect(drawn.rect) && drawn.fill.a() > 0 => vec![drawn.fill],
            craft::egui::Shape::Mesh(mesh) if dot.contains_rect(mesh.calc_bounds()) => mesh.vertices.iter().map(|v| v.color).collect(),
            // A dot drawn as a disc, a ring or a half disc.
            craft::egui::Shape::Circle(circle) if dot.contains(circle.center) => {
                if circle.fill.a() > 0 {
                    vec![circle.fill]
                } else {
                    vec![circle.stroke.color]
                }
            }
            craft::egui::Shape::Path(path) if path.fill.a() > 0 && path.points.iter().all(|p| dot.contains(*p)) => vec![path.fill],
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn a_collection_s_colour_menu_is_one_row_of_tiles_and_a_tile_recolours_it_and_closes_the_menu() {
    let (fonts, ledger) = (temp_folder("colour-tiles"), temp_folder("colour-tiles-ledger"));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    let id = shared.borrow_mut().as_mut().expect("open").marks.create_collection("Posters", 0).expect("the collection is made");
    fx.settle();
    // The collection is empty, so its dot is off; it still shows the collection's colour.
    let before = dot_inks(&mut fx, "Activate Posters");
    assert!(!before.is_empty(), "the dot is painted");
    let (row, _) = sidebar_row(&fx, "Posters").unwrap_or_else(|| panic!("the collection is in the sidebar: {:?}", seen(&fx)));
    let at = row.center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let colour = menu_item(&fx, "Colour");
    fx.click(&colour).settle();

    let (first, third) = (colour_swatch(&fx, "Colour 1").expect("a tile per colour"), colour_swatch(&fx, "Colour 3").expect("a tile per colour"));
    assert!((first.rect.center().y - third.rect.center().y).abs() < 1.0, "the tiles are one row");
    assert!(third.rect.left() > first.rect.right(), "the tiles run along the row");

    fx.click(&third).settle();
    assert_eq!(collection_colour(&shared, id), Some(2), "the collection takes the third colour");
    assert!(colour_swatch(&fx, "Colour 1").is_none(), "picking a colour closes the menu");
    assert_ne!(dot_inks(&mut fx, "Activate Posters"), before, "the empty collection's dot takes its new colour");
}

#[test]
fn in_the_colour_menu_left_and_right_move_along_the_tiles_up_and_down_stay_and_enter_picks() {
    let (fonts, ledger) = (temp_folder("colour-keys"), temp_folder("colour-keys-ledger"));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    let id = shared.borrow_mut().as_mut().expect("open").marks.create_collection("Posters", 0).expect("the collection is made");
    fx.settle();
    let focused = |fx: &Fixture| {
        let tree = fx.tree();
        fx.focused_stop().and_then(|(id, _)| tree.name_of(NodeKey::of(id)).map(str::to_owned))
    };
    let (row, _) = sidebar_row(&fx, "Posters").unwrap_or_else(|| panic!("the collection is in the sidebar: {:?}", seen(&fx)));
    fx.click(&row).settle();
    fx.key(Key::F10, Modifiers::SHIFT).settle();
    for _ in 0..12 {
        if focused(&fx).as_deref() == Some("Colour") {
            break;
        }
        fx.key(Key::ArrowDown, Modifiers::NONE).settle();
    }
    assert_eq!(focused(&fx).as_deref(), Some("Colour"), "the keys reach the Colour row: {:?}", seen(&fx));
    fx.key(Key::ArrowRight, Modifiers::NONE).settle();
    assert_eq!(focused(&fx).as_deref(), Some("Colour 1"), "the submenu opens on the collection's colour");

    fx.key(Key::ArrowRight, Modifiers::NONE).settle();
    fx.key(Key::ArrowRight, Modifiers::NONE).settle();
    assert_eq!(focused(&fx).as_deref(), Some("Colour 3"), "Right moves along the row");
    fx.key(Key::ArrowLeft, Modifiers::NONE).settle();
    assert_eq!(focused(&fx).as_deref(), Some("Colour 2"), "Left moves back along it");
    fx.key(Key::ArrowDown, Modifiers::NONE).settle();
    fx.key(Key::ArrowUp, Modifiers::NONE).settle();
    assert_eq!(focused(&fx).as_deref(), Some("Colour 2"), "Up and Down leave the row's tile alone");
    assert_eq!(collection_colour(&shared, id), Some(0), "moving picks nothing");

    fx.key(Key::Enter, Modifiers::NONE).settle();
    assert_eq!(collection_colour(&shared, id), Some(1), "Enter picks the focused colour");
    assert!(colour_swatch(&fx, "Colour 1").is_none(), "and closes the menu");
}

#[test]
fn tab_goes_from_the_tiles_of_the_colour_menu_to_the_rows_under_them() {
    let (fonts, ledger) = (temp_folder("colour-tab"), temp_folder("colour-tab-ledger"));
    let (mut fx, _shared, _, _) = library_with_posters(&fonts, &ledger, &[], 0);
    let focused = |fx: &Fixture| {
        let tree = fx.tree();
        fx.focused_stop().and_then(|(id, _)| tree.name_of(NodeKey::of(id)).map(str::to_owned))
    };
    let (row, _) = sidebar_row(&fx, "Posters").expect("the row");
    fx.click(&row).settle();
    fx.key(Key::F10, Modifiers::SHIFT).settle();
    for _ in 0..12 {
        if focused(&fx).as_deref() == Some("Colour") {
            break;
        }
        fx.key(Key::ArrowDown, Modifiers::NONE).settle();
    }
    fx.key(Key::ArrowRight, Modifiers::NONE).settle();
    assert_eq!(focused(&fx).as_deref(), Some("Colour 1"), "the menu opens on the tiles");
    let reached = (0..12).any(|_| {
        fx.key(Key::Tab, Modifiers::NONE).settle();
        focused(&fx).as_deref() == Some("Change Colour 1…")
    });
    assert!(reached, "Tab reaches Change Colour: {:?}", focused(&fx));
}

#[test]
fn a_collection_of_installed_fonts_has_a_filled_dot_in_a_dark_tone_that_says_they_are_always_available() {
    let (fonts, ledger, system) = (temp_folder("installed-dot"), temp_folder("installed-dot-ledger"), temp_folder("installed-dot-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let installed = library.marks.create_collection("Installed", 0).expect("the collection is made");
        library.marks.create_collection("Empty", 0).expect("the collection is made");
        let faces = view::faces_of(&library.snapshot, &[icons]);
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(installed), faces))));
    }
    fx.settle();
    fx.settle();

    let dot = fx.by_label("Activate Installed").unwrap_or_else(|| panic!("the collection has its dot: {:?}", seen(&fx)));
    let read = fx.tree().description_of(dot.node).map(str::to_owned).unwrap_or_default();
    assert!(read.contains("Installed fonts are always available"), "the dot says its fonts are installed: {read}");
    let (filled, ring) = (dot_inks(&mut fx, "Activate Installed"), dot_inks(&mut fx, "Activate Empty"));
    assert!(!filled.is_empty() && !ring.is_empty(), "both dots are painted");
    assert_ne!(filled, ring, "the installed dot is drawn unlike the empty collection's ring of the same colour");
}

/// Whether `library` lists the file at `path` as it is on disk now.
fn read_as_on_disk(library: &Library, path: &std::path::Path) -> bool {
    library.snapshot.files.iter().any(|file| file.key.path == path && craft_font_library::Stamp::at(path) == Some(file.key.stamp))
}

/// Writes `font` at each of `paths`, in the open library's folder, and waits until the library lists them.
fn add_fonts(fx: &mut Fixture, shared: &Shared, paths: &[PathBuf], font: &[u8]) {
    for path in paths {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
        std::fs::write(path, font).expect("a font is written");
    }
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(fx, shared, |library| paths.iter().all(|path| read_as_on_disk(library, path)));
}

/// A library over `fonts` with Hack in two files: the one the fixture writes in the folder, and
/// a copy in its subfolder `New` changed a day later, once the library lists both.
fn library_with_two_copies(fonts: &TempFolder, ledger: &TempFolder) -> (Fixture, Shared, PathBuf, PathBuf) {
    library_with_two_copies_over(fonts, ledger, &Arc::new(Fake::default()))
}

/// [`library_with_two_copies`], activating through `fake`.
fn library_with_two_copies_over(fonts: &TempFolder, ledger: &TempFolder, fake: &Arc<Fake>) -> (Fixture, Shared, PathBuf, PathBuf) {
    let (old, new) = (fonts.0.join("Hack-Regular.ttf"), fonts.0.join("New").join("Hack-Regular.ttf"));
    let (mut fx, shared) = open_library(fonts, ledger, fake);
    std::fs::create_dir_all(new.parent().expect("a folder")).expect("the folder is made");
    std::fs::write(&new, HACK_REGULAR).expect("a font is written");
    let day_after = std::time::SystemTime::now() + Duration::from_secs(86_400);
    std::fs::File::options().write(true).open(&new).and_then(|file| file.set_modified(day_after)).expect("the new copy is dated");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| [&old, &new].iter().all(|path| read_as_on_disk(library, path)));
    (fx, shared, old, new)
}

/// Ticks the files `paths` and asks for their deletion, as the page's confirmation does.
fn tick_and_delete(shared: &Shared, paths: &[PathBuf]) {
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    library.duplicates.ticked.extend(paths.iter().cloned());
    library.ask(Action::DeleteCopies(paths.to_vec()));
}

#[test]
fn the_duplicates_list_names_a_font_by_its_family_and_style_however_the_styles_are_grouped() {
    let (fonts, ledger) = (temp_folder("duplicate-names"), temp_folder("duplicate-names-ledger"));
    let (mut fx, shared, ..) = library_with_two_copies(&fonts, &ledger);
    for group in [false, true] {
        shared.borrow_mut().as_mut().expect("open").set_group_families(group);
        let wanted = if group { Grouping::Families } else { Grouping::Styles };
        settle_library_until(&mut fx, &shared, |library| library.snapshot.grouping == wanted);
        let mut held = shared.borrow_mut();
        let list = held.as_mut().expect("open").duplicates();
        let names: Vec<&str> = list.iter().map(|duplicate| duplicate.name.as_str()).collect();
        assert_eq!(names, ["Hack Regular"], "{wanted:?}");
    }
}

#[test]
fn deleting_all_but_the_oldest_copy_removes_the_newer_file_and_keeps_the_font() {
    let (fonts, ledger) = (temp_folder("duplicates"), temp_folder("duplicates-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    let ticked = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let list = library.duplicates();
        assert!(list.iter().any(|duplicate| duplicate.copies.len() == 2), "the font is listed with both copies: {list:?}");
        duplicates::all_but_oldest(&list)
    };
    assert_eq!(ticked.iter().collect::<Vec<_>>(), vec![&new], "only the newer copy is ticked");
    tick_and_delete(&shared, &ticked.into_iter().collect::<Vec<_>>());
    settle_library_until(&mut fx, &shared, |library| !library.snapshot.files.iter().any(|file| file.key.path == new));

    assert!(!new.exists(), "the newer copy is deleted");
    assert!(old.is_file(), "the oldest copy stays");
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    assert!(library.snapshot.files.iter().any(|file| file.key.path == old), "the library still has the font");
}

#[test]
fn deleting_every_copy_of_a_font_is_refused_and_leaves_the_files() {
    let (fonts, ledger) = (temp_folder("duplicates-all"), temp_folder("duplicates-all-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    tick_and_delete(&shared, &[old.clone(), new.clone()]);
    fx.settle();
    fx.settle();

    assert!(old.is_file() && new.is_file(), "both copies stay");
    let held = shared.borrow();
    let outcome = held.as_ref().expect("open").duplicates.outcome.clone().expect("the page says why");
    assert_eq!(outcome.deleted, 0, "nothing is deleted");
    assert!(outcome.refused.is_some_and(|why| why.contains("last copy")), "the reason names the last copy");
}

#[test]
fn a_copy_whose_file_is_gone_does_not_count_as_one_that_stays() {
    let (fonts, ledger) = (temp_folder("duplicates-gone"), temp_folder("duplicates-gone-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    // The older copy's file goes while the library still lists it.
    std::fs::remove_file(&old).expect("the older copy is removed");
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let list = library.duplicates();
        assert!(duplicates::all_but_oldest(&list).is_empty(), "the only file on disk is not ticked: {list:?}");
    }
    tick_and_delete(&shared, std::slice::from_ref(&new));
    fx.settle();
    fx.settle();

    assert!(new.is_file(), "the only copy on disk stays");
    let held = shared.borrow();
    let outcome = held.as_ref().expect("open").duplicates.outcome.clone().expect("the page says why");
    assert_eq!(outcome.deleted, 0, "nothing is deleted");
    assert!(outcome.refused.is_some_and(|why| why.contains("last copy")), "the reason names the last copy");
}

#[test]
fn a_copy_is_not_deleted_while_the_only_other_one_is_on_its_way_to_the_trash() {
    let (fonts, ledger, bin) = (temp_folder("dup-trash"), temp_folder("dup-trash-ledger"), temp_folder("dup-trash-bin"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    let trash = Arc::new(HeldTrash { bin: FolderTrash(bin.0.clone()), held: true.into() });
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_trasher(trash.clone());
        library.place = Place::Library(View::Folder(new.parent().expect("a folder").to_path_buf()));
        let hack = family(library, "Hack");
        library.ask(Action::AskTrash(vec![hack]));
    }
    fx.settle();
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    tick_and_delete(&shared, std::slice::from_ref(&old));
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    trash.held.store(false, std::sync::atomic::Ordering::SeqCst);
    settle_until(&mut fx, |_| !new.exists());
    assert!(old.exists(), "the library keeps a copy of the font");
}

#[test]
fn a_damaged_copy_does_not_count_as_one_that_stays_and_can_be_deleted_itself() {
    let cut = HACK_REGULAR[..290_000].to_vec();
    let mut blank = HACK_REGULAR.to_vec();
    // Within the glyph outlines.
    blank[30_000..200_000].fill(0);
    let mut wrong = Vec::new();
    for (what, damaged, delete_whole) in [("cut off", &cut, true), ("blank glyphs", &blank, true), ("cut off", &cut, false)] {
        let (fonts, ledger) = (temp_folder("duplicates-damaged"), temp_folder("duplicates-damaged-ledger"));
        let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
        add_fonts(&mut fx, &shared, std::slice::from_ref(&old), damaged);
        let listed = shared.borrow_mut().as_mut().expect("open").duplicates();
        assert!(listed.iter().any(|font| font.copies.len() == 2), "{what}: both are listed as one font: {listed:?}");
        let ticked = if delete_whole { new.clone() } else { old.clone() };
        tick_and_delete(&shared, std::slice::from_ref(&ticked));
        settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
        if !new.is_file() {
            wrong.push(format!("{what}: the only whole copy is deleted"));
        }
        if !delete_whole && old.is_file() {
            wrong.push(format!("{what}: the damaged copy can't be deleted"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_ticked_copy_stays_when_it_or_the_copy_that_stays_changes_while_that_one_is_read() {
    type Change = fn(&std::path::Path, &std::path::Path);
    // What another program does to the copy that stays or to the ticked one.
    let changes: [(&str, Change); 4] = [
        ("the ticked file is another font", |_, ticked| std::fs::write(ticked, UBUNTU_LIGHT).expect("written")),
        ("the ticked file is written again", |_, ticked| std::fs::write(ticked, HACK_REGULAR).expect("written")),
        ("the copy that stays is another font", |kept, _| std::fs::write(kept, UBUNTU_LIGHT).expect("written")),
        ("the copy that stays is gone", |kept, _| std::fs::remove_file(kept).expect("removed")),
    ];
    let mut wrong = Vec::new();
    for (what, change) in changes {
        let (fonts, ledger) = (temp_folder("duplicates-read"), temp_folder("duplicates-read-ledger"));
        let (mut fx, shared, kept, ticked) = library_with_two_copies(&fonts, &ledger);
        let going = ticked.clone();
        shared.borrow_mut().as_mut().expect("open").duplicates.during_read = Some(Box::new(move || change(&kept, &going)));
        tick_and_delete(&shared, std::slice::from_ref(&ticked));
        settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
        let outcome = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went");
        if !ticked.exists() || !outcome.failed.iter().any(|(path, _)| *path == ticked) {
            wrong.push(format!("{what}: {outcome:?}"));
        }
    }
    assert!(wrong.is_empty(), "the ticked file stays and is named: {wrong:#?}");
}

#[cfg(unix)]
#[test]
fn a_copy_in_a_folder_that_cannot_be_written_to_stays_for_that_reason() {
    use std::os::unix::fs::PermissionsExt as _;

    let (fonts, ledger) = (temp_folder("duplicates-locked"), temp_folder("duplicates-locked-ledger"));
    let (mut fx, shared, _, new) = library_with_two_copies(&fonts, &ledger);
    let folder = new.parent().expect("a folder");
    let allow = |mode: u32| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).expect("the folder is ours");
    allow(0o555);
    // The system's administrator may write to it all the same.
    if std::fs::write(folder.join("probe"), "").is_ok() {
        return;
    }
    tick_and_delete(&shared, std::slice::from_ref(&new));
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    allow(0o755);
    let outcome = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went");
    let named = outcome.failed.iter().any(|(path, why)| *path == new && why.contains("ermission denied") && !why.contains("damaged"));
    assert!(new.is_file() && named, "the file stays for the system's reason: {outcome:?}");
}

#[test]
fn a_collection_with_a_font_the_library_does_not_list_is_not_deleted_for_a_copy_of_its_other_font() {
    let (fonts, ledger) = (temp_folder("duplicates-unlisted"), temp_folder("duplicates-unlisted-ledger"));
    let (mut fx, shared, _, new) = library_with_two_copies(&fonts, &ledger);
    // Outlines in a table the scan doesn't know, so it leaves the font out.
    let mut unlisted = UBUNTU_LIGHT.to_vec();
    let tables = usize::from(u16::from_be_bytes([unlisted[4], unlisted[5]]));
    let glyf = (0..tables).map(|i| 12 + 16 * i).find(|&at| &unlisted[at..at + 4] == b"glyf").expect("the font has outlines");
    unlisted[glyf..glyf + 4].copy_from_slice(b"hvgl");
    add_fonts(&mut fx, &shared, std::slice::from_ref(&new), &collection_file(&[HACK_REGULAR, unlisted.as_slice()]));
    tick_and_delete(&shared, std::slice::from_ref(&new));
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    assert!(new.is_file(), "the only file with the unlisted font stays");
}

#[test]
fn closing_the_window_during_a_duplicates_deletion_leaves_no_font_off() {
    let folder = |what: &str| temp_folder(&format!("dup-closed-{what}"));
    let (fonts, ledger, data) = (folder("fonts"), folder("ledger"), folder("data"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared, old, new) = library_with_two_copies_over(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    activate_hack(&mut fx, &shared);
    assert!(!registered_files(&fake).is_empty(), "Hack is active");
    // The system is slow to let go of the font, so the deletion waits.
    let gate = fake.hold();
    tick_and_delete(&shared, std::slice::from_ref(&new));
    fx.settle();
    drop(gate);
    // No pass follows, so nothing is deleted and nothing is turned on again.
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
    assert!(registered_files(&fake).is_empty(), "Hack is off for the deletion");
    let closed = shared.borrow_mut().take();
    drop(closed);
    drop(fx);
    // `open_library` waits for one family per entry of the folder.
    std::fs::remove_dir_all(new.parent().expect("a folder")).expect("the other copy goes");

    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    keep_record(&shared, &data);
    settle_until(&mut fx, |_| registered_files(&fake).contains(&old));
    assert!(registered_files(&fake).contains(&old), "Hack is active from the copy that stays: {:?}", seen(&fx));
}

#[test]
fn a_font_turned_off_during_a_duplicates_deletion_stays_off() {
    let (fonts, ledger) = (temp_folder("dup-called-off"), temp_folder("dup-called-off-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared, _, new) = library_with_two_copies_over(&fonts, &ledger, &fake);
    activate_hack(&mut fx, &shared);
    let gate = fake.hold();
    tick_and_delete(&shared, std::slice::from_ref(&new));
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").deactivate_all();
    drop(gate);
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    pass_a_while(&mut fx);
    assert!(!new.exists(), "the ticked copy is deleted");
    assert!(registered_files(&fake).is_empty(), "the user turned Hack off: {:?}", seen(&fx));
}

#[test]
fn of_two_damaged_copies_that_are_the_same_one_can_be_deleted_and_the_whole_one_is_never_ticked_for_a_damaged_older_one() {
    let cut = HACK_REGULAR[..290_000].to_vec();
    let (fonts, ledger) = (temp_folder("duplicates-both-damaged"), temp_folder("duplicates-both-damaged-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    let set_old = |at: &std::path::Path| {
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(86_400);
        std::fs::File::options().write(true).open(at).and_then(|file| file.set_modified(long_ago)).expect("the file is dated");
    };
    std::fs::write(&old, &cut).expect("the older copy is damaged");
    set_old(&old);
    shared.borrow().as_ref().expect("open").service.rescan();
    let checked = |library: &Library, path: &PathBuf| {
        read_as_on_disk(library, path) && library.snapshot.files.iter().any(|file| file.key.path == *path && file.check.is_some())
    };
    settle_library_until(&mut fx, &shared, |library| checked(library, &old) && checked(library, &new));
    let ticked = |shared: &Shared| duplicates::all_but_oldest(&shared.borrow_mut().as_mut().expect("open").duplicates());
    assert_eq!(ticked(&shared), std::collections::BTreeSet::from([old.clone()]), "the older copy is damaged, so the whole one stays");

    std::fs::write(&new, &cut).expect("the newer copy is damaged the same way");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| checked(library, &new));
    tick_and_delete(&shared, std::slice::from_ref(&new));
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    assert!(!new.exists() && old.exists(), "one of two files that are the same goes");
}

#[test]
fn deleting_a_file_outside_the_library_is_refused_and_deletes_nothing() {
    let (fonts, ledger, other) =
        (temp_folder("duplicates-outside"), temp_folder("duplicates-outside-ledger"), temp_folder("duplicates-outside-other"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    let stranger = other.0.join("Hack-Regular.ttf");
    std::fs::write(&stranger, HACK_REGULAR).expect("a font is written");
    tick_and_delete(&shared, &[new.clone(), stranger.clone()]);
    fx.settle();
    fx.settle();

    assert!(stranger.is_file() && new.is_file() && old.is_file(), "no file is deleted");
    let held = shared.borrow();
    let outcome = held.as_ref().expect("open").duplicates.outcome.clone().expect("the page says why");
    assert_eq!(outcome.deleted, 0, "nothing is deleted");
    assert!(outcome.refused.is_some_and(|why| why.contains(&stranger.display().to_string())), "the reason names the file");
}

#[test]
fn a_ticked_copy_is_deleted_only_while_it_and_a_copy_that_stays_are_as_the_library_read_them() {
    type Change = fn(&mut Library, &std::path::Path, &std::path::Path);
    // What happens to the copy that stays and the ticked one, and whether the ticked one still goes.
    let changes: [(&str, Change, bool); 6] = [
        ("nothing", |_, _, _| {}, true),
        ("the ticked file is another font", |_, _, ticked| std::fs::write(ticked, UBUNTU_LIGHT).expect("written"), false),
        ("the ticked file is written again", |_, _, ticked| std::fs::write(ticked, HACK_REGULAR).expect("written"), false),
        ("the ticked file is unticked", |library, _, ticked| assert!(library.duplicates.ticked.remove(ticked)), false),
        ("the copy that stays is another font", |_, kept, _| std::fs::write(kept, UBUNTU_LIGHT).expect("written"), false),
        ("the copy that stays is gone", |_, kept, _| std::fs::remove_file(kept).expect("removed"), false),
    ];
    let words = LibraryWords::default();
    let mut wrong = Vec::new();
    for (what, change, goes) in changes {
        for confirmed in [false, true] {
            let (fonts, ledger) = (temp_folder("duplicates-rule"), temp_folder("duplicates-rule-ledger"));
            let (mut fx, shared, kept, ticked) = library_with_two_copies(&fonts, &ledger);
            {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                library.duplicates.ticked.insert(ticked.clone());
                if !confirmed {
                    change(library, &kept, &ticked);
                }
                library.delete_copies(vec![ticked.clone()], &words);
                if confirmed {
                    change(library, &kept, &ticked);
                }
            }
            settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
            let case = format!("{what}, {} the confirmation", if confirmed { "after" } else { "before" });
            let outcome = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went");
            if ticked.exists() == goes {
                wrong.push(format!("{case}: the ticked file {}: {outcome:?}", if goes { "stays" } else { "is deleted" }));
            }
            let named = outcome.refused.is_some() || outcome.failed.iter().any(|(path, _)| *path == ticked);
            if named == goes {
                wrong.push(format!("{case}: the page names a file that stays, and no other: {outcome:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_tick_does_not_pass_to_the_file_written_in_the_ticked_one_s_place() {
    let (fonts, ledger) = (temp_folder("duplicates-tick"), temp_folder("duplicates-tick-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    shared.borrow_mut().as_mut().expect("open").duplicates.ticked.insert(new.clone());
    // Another file joins the library, and the tick stays.
    add_fonts(&mut fx, &shared, &[fonts.0.join("Other").join("Hack-Regular.ttf")], HACK_REGULAR);
    assert!(shared.borrow().as_ref().expect("open").duplicates.ticked.contains(&new), "the file is as it was ticked");
    add_fonts(&mut fx, &shared, std::slice::from_ref(&new), HACK_REGULAR);
    let held = shared.borrow();
    let ticked = &held.as_ref().expect("open").duplicates.ticked;
    assert!(ticked.is_empty(), "the new file is not ticked: {ticked:?}");
    assert!(old.is_file() && new.is_file(), "nothing is deleted");
}

#[test]
fn an_active_copy_is_deleted_once_the_system_lets_go_of_it_and_stays_when_it_does_not() {
    for refuses in [false, true] {
        let (fonts, ledger) = (temp_folder("duplicates-active"), temp_folder("duplicates-active-ledger"));
        let fake = Arc::new(Fake::default());
        let (mut fx, shared, old, new) = library_with_two_copies_over(&fonts, &ledger, &fake);
        let registered = || fake.registered().iter().map(|artifact| artifact.file().to_path_buf()).collect::<Vec<_>>();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, "Hack"));
            library.run(fx.ctx(), LibraryCommand::ToggleActive, FireSource::Key);
            assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        }
        fx.settle();
        let used = registered();
        assert_eq!(used.len(), 1, "Hack is active from one of its files: {used:?}");
        let ticked = used[0].clone();
        let kept = if ticked == old { new } else { old };
        if refuses {
            fake.fail(ticked.clone(), OsError::Failed("another program has it open".into()));
        }
        tick_and_delete(&shared, std::slice::from_ref(&ticked));
        settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
        let outcome = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went");
        assert_eq!(ticked.is_file(), refuses, "a file the system has registered stays: {outcome:?}");
        assert_eq!(outcome.failed.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), if refuses { vec![ticked] } else { Vec::new() });
        assert!(kept.is_file(), "the other copy stays");
        if !refuses {
            settle_until(&mut fx, |_| registered() == [kept.clone()]);
            assert_eq!(registered(), [kept], "the font is active again, from the copy that stays");
        }
    }
}

#[test]
fn a_copy_stays_and_the_page_says_why_while_the_activation_ledger_cannot_be_read() {
    let (fonts, ledger) = (temp_folder("duplicates-unknown"), temp_folder("duplicates-unknown-ledger"));
    std::fs::write(ledger.0.join(craft_font_activation::ledger::LEDGER), "not a ledger").expect("the ledger is written");
    let (mut fx, shared, _, new) = library_with_two_copies_over(&fonts, &ledger, &Arc::new(Fake::default()));
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker has read the ledger");
    fx.settle();
    tick_and_delete(&shared, std::slice::from_ref(&new));
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    let outcome = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went");
    assert!(new.is_file(), "a file the system may use stays: {outcome:?}");
    let named = outcome.failed.iter().any(|(path, why)| *path == new && why.contains("the activation ledger can't be read"));
    assert!(named, "the file is named with the reason: {outcome:?}");
}

#[test]
fn a_copy_installed_on_the_computer_is_not_deleted_from_a_library_folder() {
    for linked in [false, true] {
        let (fonts, ledger, system) =
            (temp_folder("duplicates-system"), temp_folder("duplicates-system-ledger"), temp_folder("duplicates-system-link"));
        let ticked = fonts.0.join("Hack-Regular.ttf");
        // The system's font folder is the library's own, or a link to it.
        let installed = if linked {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&fonts.0, system.0.join("Fonts")).expect("the link is made");
            system.0.join("Fonts").join("Hack-Regular.ttf")
        } else {
            ticked.clone()
        };
        if linked && cfg!(not(unix)) {
            continue;
        }
        let (mut fx, shared) = open_library_over(&fonts, &ledger, &Arc::new(Fake::default()), vec![installed]);
        let kept = fonts.0.join("New").join("Hack-Regular.ttf");
        add_fonts(&mut fx, &shared, std::slice::from_ref(&kept), HACK_REGULAR);
        tick_and_delete(&shared, std::slice::from_ref(&ticked));
        settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
        let outcome = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went");
        assert!(ticked.is_file() && kept.is_file(), "linked {linked}: both files stay: {outcome:?}");
        assert_eq!(outcome.deleted, 0, "linked {linked}: nothing is deleted");
        let named = outcome.failed.iter().any(|(path, why)| *path == ticked && why.contains("installed"));
        assert!(named, "linked {linked}: the file is named with the reason: {outcome:?}");
    }
}

#[test]
fn the_duplicates_rows_and_the_delete_confirmation_show_every_path_whole_at_the_smallest_window() {
    let (fonts, ledger) = (temp_folder("duplicates-paths"), temp_folder("duplicates-paths-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let copies: Vec<PathBuf> = (0..12)
        .map(|at| {
            let folder = fonts.0.join(format!("AProjectFolderWithAVeryLongNameAndNoSpaceInIt{at:02}"));
            folder.join("AnotherFolderWithAVeryLongNameAndNoSpaceInIt").join("Hack-Regular.ttf")
        })
        .collect();
    add_fonts(&mut fx, &shared, &copies, HACK_REGULAR);
    fx.window(vec2(560.0, 400.0));
    open_settings_page(&mut fx, &shared, "Duplicates");
    // The page scrolls to the whole list first.
    let over = fx.by_label("Untick All").unwrap_or_else(|| panic!("the page shows its buttons: {:?}", seen(&fx))).rect.center();
    fx.frame(vec![pointer::moved(over), pointer::wheel(-2000.0)]).settle();

    // The copies whose path is painted whole, and where: a text is clipped to what its scrolling views show of it.
    let painted = |fx: &mut Fixture| -> Vec<(usize, Rect)> {
        let shapes = fx.frame_clipped_shapes().into_iter();
        let path = |text: &str| copies.iter().position(|copy| copy.display().to_string() == text);
        shapes
            .filter_map(|(clip, shape)| match &shape {
                craft::egui::Shape::Text(text) => {
                    let rect = shape.visual_bounding_rect();
                    path(&text.galley.job.text).filter(|_| clip.expand(2.0).contains_rect(rect)).map(|at| (at, rect))
                }
                _ => None,
            })
            .collect()
    };
    // The copies whose path shows whole somewhere as the view under `at` scrolls to its end, leaving out the paths at
    // the places `behind` it.
    let whole = |fx: &mut Fixture, at: craft::egui::Pos2, behind: &[Rect]| -> std::collections::BTreeSet<usize> {
        // Turns of the wheel in quick succession all go to the view the first one was over.
        fx.advance(1.0);
        let mut found = std::collections::BTreeSet::new();
        for _ in 0..80 {
            found.extend(painted(fx).into_iter().filter(|(_, rect)| !behind.contains(rect)).map(|(copy, _)| copy));
            if found.len() == copies.len() {
                break;
            }
            fx.frame(vec![pointer::moved(at), pointer::wheel(-40.0)]).settle();
        }
        found
    };
    // The list starts under the buttons.
    let list = fx.by_label("Untick All").expect("the buttons still show").rect.center() + vec2(0.0, 100.0);
    let all: std::collections::BTreeSet<usize> = (0..copies.len()).collect();
    assert_eq!(whole(&mut fx, list, &[]), all, "the rows show each path whole");
    let behind: Vec<Rect> = painted(&mut fx).into_iter().map(|(_, rect)| rect).collect();

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.duplicates.ticked.extend(copies.iter().cloned());
        library.run(fx.ctx(), LibraryCommand::DeleteDuplicateCopies, FireSource::Key);
    }
    fx.settle();
    fx.settle();
    let dialog = {
        let tree = fx.tree();
        let named = tree.keys().into_iter().filter(|&key| tree.name_of(key) == Some("Delete Fonts")).filter_map(|key| tree.bounds_of(key));
        named.max_by(|a, b| a.area().total_cmp(&b.area())).unwrap_or_else(|| panic!("the confirmation shows: {:?}", seen(&fx)))
    };
    assert_eq!(whole(&mut fx, dialog.center(), &behind), all, "the confirmation shows each path whole");
    assert!(copies.iter().all(|copy| copy.is_file()), "nothing is deleted");
}

#[test]
fn space_after_a_rescan_does_not_tick_another_font_s_copy() {
    let (fonts, ledger) = (temp_folder("duplicates-focus"), temp_folder("duplicates-focus-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let hack = fonts.0.join("HackNew").join("Hack-Regular.ttf");
    let ubuntu = fonts.0.join("UbuntuNew").join("Ubuntu-Light.ttf");
    add_fonts(&mut fx, &shared, std::slice::from_ref(&hack), HACK_REGULAR);
    add_fonts(&mut fx, &shared, std::slice::from_ref(&ubuntu), UBUNTU_LIGHT);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let copy = fx.by_label("HackNew").unwrap_or_else(|| panic!("Hack's copy is listed: {:?}", seen(&fx)));
    fx.click(&copy).settle();
    assert!(shared.borrow().as_ref().expect("open").duplicates.ticked.contains(&hack), "the click ticks it");
    // A click may leave the keys where they were.
    let on_copy = |fx: &Fixture| focused_name(fx).as_deref() == Some("HackNew");
    for _ in 0..40 {
        if on_copy(&fx) {
            break;
        }
        fx.key(Key::Tab, Modifiers::NONE).settle();
    }
    assert!(on_copy(&fx), "Tab reaches the copy: {:?}", focused_name(&fx));

    // Hack is no longer a duplicate, so Ubuntu's rows move up to where its rows were.
    std::fs::remove_file(&hack).expect("the copy is removed");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| !library.snapshot.files.iter().any(|file| file.key.path == hack));
    assert!(fx.by_label("UbuntuNew").is_some(), "Ubuntu's copy is listed: {:?}", seen(&fx));
    fx.key(Key::Space, Modifiers::NONE).settle();
    let held = shared.borrow();
    let ticked = &held.as_ref().expect("open").duplicates.ticked;
    assert!(ticked.is_empty(), "no other file is ticked: {ticked:?}");
}

#[test]
fn nothing_the_duplicates_page_says_moves_its_rows() {
    type Say = fn(&mut Library, &[PathBuf]);
    let (fonts, ledger) = (temp_folder("duplicates-still"), temp_folder("duplicates-still-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let copies: Vec<PathBuf> = (0..12).map(|at| fonts.0.join(format!("Copy {at:02}")).join("Hack-Regular.ttf")).collect();
    add_fonts(&mut fx, &shared, &copies, HACK_REGULAR);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let says: [(&str, Say); 5] = [
        ("every copy of the font is ticked", |library, _| {
            let all: Vec<PathBuf> = library.duplicates().iter().flat_map(|font| font.copies.iter().map(|copy| copy.path.clone())).collect();
            library.duplicates.ticked.extend(all);
        }),
        ("ten copies are ticked", |library, copies| library.duplicates.ticked.extend(copies[..10].iter().cloned())),
        ("files were deleted", |library, _| {
            library.duplicates.outcome = Some(duplicates::Outcome { deleted: 3, ..duplicates::Outcome::default() });
        }),
        ("files were not deleted", |library, copies| {
            let failed = copies.iter().map(|path| (path.clone(), "it is open".to_owned())).collect();
            library.duplicates.outcome = Some(duplicates::Outcome { failed, ..duplicates::Outcome::default() });
        }),
        ("the deletion was refused", |library, _| {
            let refused = Some("Nothing was deleted: the ticked files hold the last copy of a font. ".repeat(20));
            library.duplicates.outcome = Some(duplicates::Outcome { refused, ..duplicates::Outcome::default() });
        }),
    ];
    let third = copies[2].display().to_string();
    let top = |fx: &Fixture| fx.texts().iter().find(|painted| painted.text == third).map(|painted| painted.rect.top());
    let at = fx.texts().iter().find(|painted| painted.text == third).expect("the third copy is listed").rect.center();
    let mut wrong = Vec::new();
    // With the list at its start, and scrolled.
    for turn in [0.0, -60.0] {
        fx.frame(vec![pointer::moved(at), pointer::wheel(turn)]).settle();
        let before = top(&fx).expect("the third copy is in view");
        for (what, say) in says {
            say(shared.borrow_mut().as_mut().expect("open"), &copies);
            fx.settle();
            fx.settle();
            let said = top(&fx);
            {
                let mut held = shared.borrow_mut();
                let page = &mut held.as_mut().expect("open").duplicates;
                page.ticked.clear();
                page.outcome = None;
            }
            fx.settle();
            fx.settle();
            if (said, top(&fx)) != (Some(before), Some(before)) {
                wrong.push(format!("{what}, the list turned by {turn}: {before} then {said:?} then {:?}", top(&fx)));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_delete_confirmation_closes_when_nothing_is_ticked_and_stays_closed() {
    let (fonts, ledger) = (temp_folder("duplicates-untick"), temp_folder("duplicates-untick-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let tick = fx.by_label("Tick All but the Oldest Copy").unwrap_or_else(|| panic!("the page offers to tick: {:?}", seen(&fx)));
    fx.click(&tick).settle();
    run_fired(&mut fx, &shared);
    let delete = fx.by_label("Delete 1 Ticked File…").unwrap_or_else(|| panic!("the delete button counts the ticked file: {:?}", seen(&fx)));
    fx.click(&delete).settle();
    run_fired(&mut fx, &shared);
    assert!(on_screen(&fx, "Delete 1 duplicate font file?"), "the confirmation asks: {:?}", seen(&fx));

    let run = |fx: &mut Fixture, command| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Key);
        fx.settle();
        fx.settle();
    };
    run(&mut fx, LibraryCommand::UntickDuplicateCopies);
    assert!(!on_screen(&fx, "Delete 1 duplicate font file?"), "with nothing ticked the confirmation closes: {:?}", seen(&fx));
    run(&mut fx, LibraryCommand::TickDuplicateCopies);
    assert!(!on_screen(&fx, "Delete 1 duplicate font file?"), "ticking again doesn't reopen it: {:?}", seen(&fx));
    assert!(old.is_file() && new.is_file(), "nothing is deleted");
}

#[test]
fn the_duplicates_page_asks_before_deleting_naming_each_file_and_cancel_deletes_nothing() {
    let (fonts, ledger) = (temp_folder("duplicates-page"), temp_folder("duplicates-page-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let tick = fx.by_label("Tick All but the Oldest Copy").unwrap_or_else(|| panic!("the page offers to tick: {:?}", seen(&fx)));
    fx.click(&tick).settle();
    run_fired(&mut fx, &shared);
    let delete = fx.by_label("Delete 1 Ticked File…").unwrap_or_else(|| panic!("the delete button counts the ticked file: {:?}", seen(&fx)));
    fx.click(&delete).settle();
    run_fired(&mut fx, &shared);

    assert!(on_screen(&fx, "Delete 1 duplicate font file?"), "the confirmation asks: {:?}", seen(&fx));
    let path = new.display().to_string();
    assert!(fx.texts().iter().any(|painted| painted.text == path), "it names the file: {:?}", seen(&fx));
    assert!(seen(&fx).iter().any(|text| text.contains("permanently")), "it warns the deletion is for good: {:?}", seen(&fx));
    let cancel = fx.by_label("Cancel").unwrap_or_else(|| panic!("the confirmation can be cancelled: {:?}", seen(&fx)));
    fx.click(&cancel).settle();
    fx.settle();

    assert!(!on_screen(&fx, "Delete 1 duplicate font file?"), "the confirmation is closed");
    assert!(old.is_file() && new.is_file(), "nothing is deleted");
}

/// The fills of the shapes behind the painted text `text` in the families.
fn chip_fills(fx: &mut Fixture, text: &str) -> Vec<craft::egui::Color32> {
    let list = fx.by_label("Font families").unwrap_or_else(|| panic!("the families show: {:?}", seen(fx))).rect;
    let Some(chip) = fx.texts().iter().find(|painted| painted.text == text && list.contains(painted.rect.center())).map(|painted| painted.rect)
    else {
        return Vec::new();
    };
    fx.frame_clipped_shapes()
        .into_iter()
        .filter_map(|(_, shape)| match shape {
            craft::egui::Shape::Rect(drawn)
                if drawn.rect.contains(chip.center()) && drawn.rect.width() < list.width() / 2.0 && drawn.fill.a() > 0 =>
            {
                Some(drawn.fill)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_tag_s_colour_menu_recolours_it_and_its_dot_and_its_chip_on_the_family_s_row_take_the_colour() {
    let (fonts, ledger) = (temp_folder("tag-colour"), temp_folder("tag-colour-ledger"));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    let id = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let faces = super::view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let id = library.marks.create_tag("Eroded", 0).expect("the tag is made");
        library.marks.add_to_tag(id, &faces).expect("the font is tagged");
        id
    };
    fx.settle();
    let (dot, chip) = (dot_inks(&mut fx, "Activate Eroded"), chip_fills(&mut fx, "Eroded"));
    assert!(!dot.is_empty(), "the tag's dot is painted");
    assert!(!chip.is_empty(), "the family's row shows the tag as a tinted chip: {:?}", seen(&fx));

    let (row, _) = sidebar_row(&fx, "Eroded").unwrap_or_else(|| panic!("the tag is in the sidebar: {:?}", seen(&fx)));
    let at = row.center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let colour = menu_item(&fx, "Colour");
    fx.click(&colour).settle();
    let current = shared.borrow().as_ref().expect("open").marks.data().tags.iter().find(|t| t.id == id).map(|t| t.colour);
    // A colour other than the tag's own.
    let pick = if current == Some(2) { "Colour 4" } else { "Colour 3" };
    let swatch = colour_swatch(&fx, pick).unwrap_or_else(|| panic!("the tag's Colour menu has a tile per colour: {:?}", seen(&fx)));
    fx.click(&swatch).settle();
    fx.settle();

    let picked = shared.borrow().as_ref().expect("open").marks.data().tags.iter().find(|t| t.id == id).map(|t| t.colour);
    assert!(picked.is_some() && picked != current, "the tag takes the picked colour: {current:?} → {picked:?}");
    assert_ne!(dot_inks(&mut fx, "Activate Eroded"), dot, "the tag's dot takes its new colour");
    let after = chip_fills(&mut fx, "Eroded");
    assert!(!after.is_empty() && after != chip, "the chip takes its new colour: {chip:?} → {after:?}");
}

#[test]
fn resting_on_a_family_s_row_shows_no_tooltip_of_the_name_its_caption_shows() {
    let (fonts, ledger) = (temp_folder("row-tip"), temp_folder("row-tip-ledger"));
    let (mut fx, _shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.advance(1.0);
    let rect = family_tile(&fx, "Hack").rect;
    let star = {
        fx.frame(vec![pointer::moved(rect.center())]).settle();
        fx.by_label("Add Hack to Favourites").expect("the hovered row shows its star action").center()
    };
    // On the sample, the caption line and the star action, past the tooltip's delay.
    for at in [rect.center(), craft::egui::pos2(rect.left() + 40.0, rect.top() + 10.0), star] {
        let tips = tips_at(&mut fx, at);
        assert!(tips.is_empty(), "the row shows no tooltip at {at:?}: {tips:?}");
    }
}

#[test]
fn a_family_s_row_shows_the_collections_it_is_in_as_chips_in_their_colour() {
    let (fonts, ledger) = (temp_folder("collection-chip"), temp_folder("collection-chip-ledger"));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let faces = super::view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let id = library.marks.create_collection("Brand", 2).expect("the collection is made");
        library.marks.add_to_collection(id, &faces).expect("the font is collected");
    }
    fx.settle();
    let list = fx.by_label("Font families").unwrap_or_else(|| panic!("the families show: {:?}", seen(&fx))).rect;
    let chips: Vec<craft::egui::Rect> =
        fx.texts().iter().filter(|painted| painted.text == "Brand" && list.contains(painted.rect.center())).map(|painted| painted.rect).collect();
    assert_eq!(chips.len(), 1, "one row names the collection: {:?}", seen(&fx));
    assert!(family_tile(&fx, "Hack").rect.contains(chips[0].center()), "the chip is on the row of the family in the collection");
    assert!(!chip_fills(&mut fx, "Brand").is_empty(), "the chip is tinted in the collection's colour");
}

/// Hack with its `n`th glyph byte set to `n`: a face of its own, which the library tells apart
/// from Hack and from the other variants by its tables' checksums.
fn variant(n: u8) -> Vec<u8> {
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut font = HACK_REGULAR.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == b"glyf").expect("a glyf table");
    let (offset, len) = (be32(&font, record + 8) as usize, be32(&font, record + 12) as usize);
    font[offset + len / 2] = n;
    let mut table = font[offset..offset + len].to_vec();
    table.resize(len.next_multiple_of(4), 0);
    let sum = table.chunks(4).fold(0u32, |sum, w| sum.wrapping_add(be32(w, 0)));
    font[record + 4..record + 8].copy_from_slice(&sum.to_be_bytes());
    font
}

/// How many library faces activation wants on.
fn wanted_faces(shared: &Shared) -> usize {
    let held = shared.borrow();
    let library = held.as_ref().expect("open");
    let state = library.activation.state();
    library.snapshot.faces.iter().filter(|face| super::activation::wanted(state.face(face.id))).count()
}

#[test]
fn activating_more_than_fifty_fonts_at_once_asks_first_and_cancel_activates_none() {
    let (fonts, ledger) = (temp_folder("activate-many"), temp_folder("activate-many-ledger"));
    let many = std::path::Path::new(&fonts.0).join("Many");
    std::fs::create_dir_all(&many).expect("the folder is made");
    for n in 0..60u8 {
        std::fs::write(many.join(format!("Hack-{n}.ttf")), variant(n)).expect("a font is written");
    }
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    settle_library_until(&mut fx, &shared, |library| library.snapshot.faces.len() > super::activation::ASK_ABOVE);
    let activate_all = |shared: &Shared| {
        shared.borrow_mut().as_mut().expect("open").change_activation(&Target::View(View::All), super::activation::Change::Activate);
    };

    activate_all(&shared);
    fx.settle();
    fx.settle();
    let asked = seen(&fx);
    assert!(asked.iter().any(|text| text.contains("fonts at once?")), "the prompt asks before activating them: {asked:?}");
    assert_eq!(wanted_faces(&shared), 0, "nothing is activated while the prompt asks");
    let cancel = fx.by_label("Cancel").unwrap_or_else(|| panic!("the prompt can be cancelled: {:?}", seen(&fx)));
    fx.click(&cancel).settle();
    fx.settle();
    assert_eq!(wanted_faces(&shared), 0, "Cancel activates none");

    activate_all(&shared);
    fx.settle();
    fx.settle();
    let faces = shared.borrow().as_ref().expect("open").snapshot.faces.len();
    let yes = fx.by_label(&format!("Activate {faces} Fonts")).unwrap_or_else(|| panic!("the prompt's button activates them: {:?}", seen(&fx)));
    fx.click(&yes).settle();
    fx.settle();
    assert!(wanted_faces(&shared) > super::activation::ASK_ABOVE, "confirming activates them all");
}

#[test]
fn the_activation_key_in_the_sidebar_asks_before_it_activates_more_than_fifty_fonts() {
    let (fonts, ledger) = (temp_folder("key-many"), temp_folder("key-many-ledger"));
    let many = fonts.0.join("Many");
    std::fs::create_dir_all(&many).expect("the folder is made");
    for n in 0..60u8 {
        std::fs::write(many.join(format!("Hack-{n}.ttf")), variant(n)).expect("a font is written");
    }
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    settle_library_until(&mut fx, &shared, |library| library.snapshot.faces.len() > super::activation::ASK_ABOVE);
    let label = shared.borrow().as_ref().expect("open").sources.folder_labels(std::slice::from_ref(&fonts.0), &LibraryWords::default()).remove(0);
    let (row, _) = sidebar_row(&fx, &label).expect("the folder's row");
    fx.click(&row).settle();
    fx.key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    let asked = seen(&fx);
    assert!(asked.iter().any(|text| text.contains("fonts at once?")), "the prompt asks first: {asked:?}");
    assert_eq!(wanted_faces(&shared), 0, "nothing is activated while it asks");
}

#[test]
fn rescan_folders_shows_in_the_status_bar_until_a_deleted_font_has_left_the_list() {
    let (fonts, ledger) = (temp_folder("rescan-shown"), temp_folder("rescan-shown-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let hack_listed = |shared: &Shared| {
        let mut held = shared.borrow_mut();
        names(held.as_mut().expect("open")).iter().any(|name| name == "Hack")
    };
    assert!(hack_listed(&shared));
    assert!(!on_screen(&fx, "Rescanning folders…"), "nothing says a rescan runs before one is asked for");

    std::fs::remove_file(fonts.0.join("Hack-Regular.ttf")).expect("the font is deleted");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Rescan, FireSource::Key);
    fx.settle();
    assert!(on_screen(&fx, "Rescanning folders…"), "the status bar says the rescan runs: {:?}", seen(&fx));

    settle_library_until(&mut fx, &shared, |library| library.rescan_shown.is_none());
    assert!(!on_screen(&fx, "Rescanning folders…"), "the status bar shows the counts again once it ends");
    assert!(!hack_listed(&shared), "the deleted font has left the list once the rescan ends");
    let mut held = shared.borrow_mut();
    assert!(names(held.as_mut().expect("open")).iter().any(|name| name == "Ubuntu"), "the font still there stays");
}

#[test]
fn a_theme_picked_for_all_apps_in_settings_goes_to_the_suite_s_choice() {
    let (fonts, ledger) = (temp_folder("appearance-all-apps"), temp_folder("appearance-all-apps-ledger"));
    let (mut fx, shared, look) = open_library_looking(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings(), Arc::new(NoStore), None);
    open_settings_page(&mut fx, &shared, "Appearance");
    let before = look.borrow().view().expect("the suite is followed");
    let all_apps = fx.by_label("All Apps").unwrap_or_else(|| panic!("Apply to offers All Apps: {:?}", seen(&fx)));
    fx.click(&all_apps).settle();
    let theme = fx.by_label("Studio").unwrap_or_else(|| panic!("the theme list shows Studio: {:?}", seen(&fx)));
    fx.click(&theme).settle();
    let after = look.borrow().view().expect("the suite is followed");
    let themes = |choice: &craft::theme::SuiteChoice| (choice.theme_light.clone(), choice.theme_dark.clone());
    assert_ne!(themes(&after.suite), themes(&before.suite), "the pick went to every app's choice");
    assert_eq!(after.own, before.own, "FontCraft's own choice stays as it was");
}

#[test]
fn hiding_collections_smart_filters_and_tags_in_settings_takes_their_sections_out_of_the_sidebar() {
    let (fonts, ledger) = (temp_folder("hide-sections"), temp_folder("hide-sections-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks.create_collection("Posters", 0).expect("the collection is made");
        library.place = Place::Library(View::Collection(id));
    }
    fx.settle();
    for section in ["Collections", "Smart Filters", "Tags", "Favourites", "Folders"] {
        assert!(sidebar_row(&fx, section).is_some(), "{section} shows at first: {:?}", seen(&fx));
    }

    prefs.lock().update(|prefs| {
        prefs.sidebar.show_collections = false;
        prefs.sidebar.show_smart_filters = false;
        prefs.sidebar.show_tags = false;
    });
    fx.settle();
    for section in ["Collections", "Posters", "Smart Filters", "Tags"] {
        assert!(sidebar_row(&fx, section).is_none(), "{section} is hidden: {:?}", seen(&fx));
    }
    for section in ["All Fonts", "Favourites", "Folders"] {
        assert!(sidebar_row(&fx, section).is_some(), "{section} still shows: {:?}", seen(&fx));
    }
    assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Library(View::All), "the hidden collection's place goes back to all fonts");

    // A new collection is named in its sidebar row, so making one shows its section again.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewCollection, FireSource::Menu);
    fx.settle();
    assert!(prefs.lock().get().sidebar.show_collections, "the setting shows collections again");
    assert!(sidebar_row(&fx, "Collections").is_some(), "the section is back: {:?}", seen(&fx));
    assert!(sidebar_row(&fx, "Tags").is_none(), "the other sections stay hidden");
}

#[test]
fn closing_the_comparison_goes_to_all_fonts_when_the_place_before_it_was_hidden_meanwhile() {
    let (fonts, ledger) = (temp_folder("hide-compare"), temp_folder("hide-compare-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks.create_collection("Posters", 0).expect("made");
        let hack = family(library, "Hack");
        library.add_to_comparison(vec![hack]);
        library.place = Place::Library(View::Collection(id));
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ShowComparison, FireSource::Menu);
    fx.settle();
    prefs.lock().update(|prefs| prefs.sidebar.show_collections = false);
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Compare, "the comparison still shows");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::CloseComparison, FireSource::Menu);
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Library(View::All));
}

#[test]
fn saving_an_edited_smart_filter_leaves_its_section_hidden() {
    let (fonts, ledger) = (temp_folder("hide-edit"), temp_folder("hide-edit-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.sidebar.show_smart_filters = false);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks.create_filter("Everything", true, Vec::new()).expect("made");
        library.place = Place::Library(View::SmartFilter(id));
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::EditRules, FireSource::Menu);
    fx.settle();
    let save = fx.by_label("Save").expect("the editor is open");
    fx.click(&save).settle();
    assert!(fx.by_label("Save").is_none(), "the editor closed");
    assert!(!prefs.lock().get().sidebar.show_smart_filters);
}

#[test]
fn a_name_being_typed_is_kept_when_its_section_is_hidden() {
    let (fonts, ledger) = (temp_folder("hide-naming"), temp_folder("hide-naming-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewCollection, FireSource::Menu);
    fx.settle();
    fx.type_text("Posters").settle();
    prefs.lock().update(|prefs| prefs.sidebar.show_collections = false);
    fx.settle();
    fx.settle();
    let held = shared.borrow();
    let names: Vec<&str> = held.as_ref().expect("open").marks.data().collections.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Posters"]);
}

/// How the first naming of a new collection or tag ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum NamingEnds {
    Enter,
    Typed,
    ClickAway,
    Escape,
}

/// The row named again after a first naming, with Escape.
#[derive(Clone, Copy, Debug, PartialEq)]
enum NamedNext {
    Nothing,
    Another,
    Itself,
}

#[test]
fn escape_takes_back_only_the_collection_or_tag_whose_first_naming_it_ends() {
    let (fonts, ledger) = (temp_folder("fresh-kept"), temp_folder("fresh-kept-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let held = |shared: &Shared, tag: bool| -> Vec<craft_font_library::MarkId> {
        let held = shared.borrow();
        let data = held.as_ref().expect("open").marks.data();
        if tag { data.tags.iter().map(|t| t.id).collect() } else { data.collections.iter().map(|c| c.id).collect() }
    };
    let run = |fx: &mut Fixture, command: LibraryCommand| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
        fx.settle();
    };
    for tag in [false, true] {
        let make = if tag { LibraryCommand::NewTag } else { LibraryCommand::NewCollection };
        let other = {
            let mut held = shared.borrow_mut();
            let marks = &mut held.as_mut().expect("open").marks;
            let made = if tag { marks.create_tag("Other", 0) } else { marks.create_collection("Other", 0) };
            made.expect("made")
        };
        fx.settle();
        for ends in [NamingEnds::Enter, NamingEnds::Typed, NamingEnds::ClickAway, NamingEnds::Escape] {
            for next in [NamedNext::Nothing, NamedNext::Another, NamedNext::Itself] {
                if ends == NamingEnds::Escape && next == NamedNext::Itself {
                    continue;
                }
                run(&mut fx, make);
                let new = held(&shared, tag).into_iter().find(|id| *id != other).expect("one is made");
                let ended = match ends {
                    NamingEnds::Enter => fx.key(Key::Enter, Modifiers::NONE),
                    NamingEnds::Typed => fx.type_text("Zine").key(Key::Enter, Modifiers::NONE),
                    NamingEnds::ClickAway => {
                        let (all, _) = sidebar_row(&fx, "All Fonts").expect("the row is shown");
                        fx.click(&all)
                    }
                    NamingEnds::Escape => fx.key(Key::Escape, Modifiers::NONE),
                };
                ended.settle();
                let named = match next {
                    NamedNext::Nothing => None,
                    NamedNext::Another => Some(other),
                    NamedNext::Itself => Some(new),
                };
                if let Some(id) = named {
                    shared.borrow_mut().as_mut().expect("open").place = Place::Library(if tag { View::Tag(id) } else { View::Collection(id) });
                    fx.settle();
                    run(&mut fx, LibraryCommand::RenamePlace);
                    fx.key(Key::Escape, Modifiers::NONE).settle();
                }
                let left = held(&shared, tag);
                assert!(left.contains(&other), "tag {tag}, {ends:?}, then {next:?}: the other one stays");
                assert_eq!(left.contains(&new), ends != NamingEnds::Escape, "tag {tag}, {ends:?}, then {next:?}");
                if left.contains(&new) {
                    let mut held = shared.borrow_mut();
                    let marks = &mut held.as_mut().expect("open").marks;
                    let deleted = if tag { marks.delete_tag(new) } else { marks.delete_collection(new) };
                    deleted.expect("deleted");
                }
                fx.settle();
            }
        }
    }

    // A tag made while the new collection is still being named: Escape takes the tag back alone.
    let collections = held(&shared, false).len();
    let tags = held(&shared, true).len();
    run(&mut fx, LibraryCommand::NewCollection);
    run(&mut fx, LibraryCommand::NewTag);
    fx.key(Key::Escape, Modifiers::NONE).settle();
    assert_eq!((held(&shared, false).len(), held(&shared, true).len()), (collections + 1, tags));
}

#[test]
fn escape_in_the_first_naming_of_a_collection_or_tag_that_holds_fonts_keeps_it_with_them() {
    for (collection, sidebar_shown) in [(true, true), (true, false), (false, true), (false, false)] {
        let (fonts, ledger) = (temp_folder("fresh-holds"), temp_folder("fresh-holds-ledger"));
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.sidebar.shown = sidebar_shown);
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = family(library, "Hack");
            let faces = view::faces_of(&library.snapshot, std::slice::from_ref(&hack));
            library.ask(Action::Marks(Request::Create { collection, faces }));
        }
        fx.settle();
        // With the sidebar hidden, the naming begins once it shows.
        prefs.lock().update(|prefs| prefs.sidebar.shown = true);
        fx.settle();
        let case = format!("collection {collection}, sidebar shown {sidebar_shown}");
        assert!(crate::menus::gate(fx.ctx()).text_editing, "{case}: its name is being typed");
        fx.key(Key::Escape, Modifiers::NONE).settle();
        assert!(!crate::menus::gate(fx.ctx()).text_editing, "{case}: Escape ends the naming");
        let held = shared.borrow();
        let data = held.as_ref().expect("open").marks.data();
        let holds: Vec<usize> =
            if collection { data.collections.iter().map(|c| c.members.len()).collect() } else { data.tags.iter().map(|t| t.members.len()).collect() };
        assert_eq!(holds, [1], "{case}: it stays with its font");
    }
}

#[test]
fn the_delete_prompt_counts_the_fonts_another_running_copy_put_in() {
    for (collection, damaged) in [(true, false), (false, false), (true, true)] {
        let case = format!("collection {collection}, damaged {damaged}");
        let (fonts, ledger, data) = (temp_folder("delete-other"), temp_folder("delete-other-ledger"), temp_folder("delete-other-data"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let (id, faces) = {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.marks = MarksStore::open(&data.0);
            library.marks.add_folder(&fonts.0).expect("the folder is added");
            let made = if collection { library.marks.create_collection("Posters", 0) } else { library.marks.create_tag("Posters", 0) };
            assert!(library.marks.flush().is_ok(), "{case}: this copy saves");
            (made.expect("made"), view::faces_of(&library.snapshot, &[family(library, "Hack")]))
        };
        fx.settle();
        if damaged {
            std::fs::write(data.0.join("config.toml"), "not [valid toml").expect("a damaged file is written");
        } else {
            let mut other = MarksStore::open(&data.0);
            let added = if collection { other.add_to_collection(id, &faces) } else { other.add_to_tag(id, &faces) };
            added.expect("the other copy adds fonts");
            assert!(other.flush().is_ok(), "{case}: the other copy saves");
        }
        let mark = if collection { Mark::Collection(id) } else { Mark::Tag(id) };
        shared.borrow_mut().as_mut().expect("open").ask(Action::Marks(Request::AskDelete(mark)));
        fx.settle();
        assert!(fx.by_label("Delete").is_some(), "{case}: the prompt is open");
        assert!(!seen(&fx).iter().any(|text| text.starts_with("It holds 0 fonts")), "{case}: {:?}", seen(&fx));
    }
}

#[test]
fn escape_in_the_first_naming_keeps_what_another_running_copy_filled_or_a_file_that_cannot_be_read_may_hold() {
    for collection in [true, false] {
        for (on_disk, stays) in [("nothing", false), ("fonts", true), ("damage", true)] {
            let case = format!("collection {collection}, {on_disk} on disk");
            let (fonts, ledger, data) = (temp_folder("fresh-other"), temp_folder("fresh-other-ledger"), temp_folder("fresh-other-data"));
            let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
            // Each collection, or tag, with how many faces it holds.
            let held_by = |marks: &MarksStore| -> Vec<(craft_font_library::MarkId, usize)> {
                let data = marks.data();
                if collection {
                    data.collections.iter().map(|c| (c.id, c.members.len())).collect()
                } else {
                    data.tags.iter().map(|t| (t.id, t.members.len())).collect()
                }
            };
            let faces = {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                library.marks = MarksStore::open(&data.0);
                library.marks.add_folder(&fonts.0).expect("the folder is added");
                view::faces_of(&library.snapshot, &[family(library, "Hack")])
            };
            fx.settle();
            let make = if collection { LibraryCommand::NewCollection } else { LibraryCommand::NewTag };
            shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), make, FireSource::Menu);
            fx.settle();
            let id = {
                let mut held = shared.borrow_mut();
                let marks = &mut held.as_mut().expect("open").marks;
                assert!(marks.flush().is_ok(), "{case}: this copy saves");
                held_by(marks).first().map(|(id, _)| *id).expect("one is made")
            };
            match on_disk {
                "fonts" => {
                    let mut other = MarksStore::open(&data.0);
                    let added = if collection { other.add_to_collection(id, &faces) } else { other.add_to_tag(id, &faces) };
                    added.expect("the other copy adds fonts");
                    assert!(other.flush().is_ok(), "{case}: the other copy saves");
                }
                "damage" => std::fs::write(data.0.join("config.toml"), "not [valid toml").expect("a damaged file is written"),
                _ => {}
            }
            assert!(crate::menus::gate(fx.ctx()).text_editing, "{case}: its name is being typed");
            fx.key(Key::Escape, Modifiers::NONE).settle();
            let mut held = shared.borrow_mut();
            let marks = &mut held.as_mut().expect("open").marks;
            assert_eq!(held_by(marks).iter().any(|(kept, _)| *kept == id), stays, "{case}");
            if on_disk == "fonts" {
                assert!(marks.flush().is_ok(), "{case}: this copy saves again");
                assert_eq!(held_by(&MarksStore::open(&data.0)), [(id, faces.len())], "{case}: the fonts stay in it");
            }
        }
    }
}

#[test]
fn escape_in_the_first_naming_keeps_a_collection_or_tag_that_fonts_are_being_imported_into() {
    for collection in [true, false] {
        let case = format!("collection {collection}");
        let (fonts, ledger, incoming) = (temp_folder("fresh-import"), temp_folder("fresh-import-ledger"), temp_folder("fresh-import-from"));
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.library.standard_folder = Some(fonts.0.clone()));
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
        let dropped = incoming.0.join("egui-icons.ttf");
        std::fs::write(&dropped, EGUI_ICONS).expect("a font is written");
        let make = if collection { LibraryCommand::NewCollection } else { LibraryCommand::NewTag };
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), make, FireSource::Menu);
        fx.settle();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let data = library.marks.data();
            let mark = if collection { data.collections.first().map(|c| Mark::Collection(c.id)) } else { data.tags.first().map(|t| Mark::Tag(t.id)) };
            assert!(mark.is_some(), "{case}: one is made");
            library.ask(Action::Import { paths: vec![dropped], mark });
        }
        // The import is asked for, and none of its fonts is copied yet.
        fx.frame(Vec::new());
        assert!(crate::menus::gate(fx.ctx()).text_editing, "{case}: its name is being typed");
        fx.key(Key::Escape, Modifiers::NONE);
        let copy = fonts.0.join("egui-icons.ttf");
        settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == copy));
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        let data = library.marks.data();
        let members = if collection { data.collections.first().map(|c| c.members.len()) } else { data.tags.first().map(|t| t.members.len()) };
        assert!(members.is_some_and(|members| members > 0), "{case}: it stays and takes the font: {members:?}");
        assert!(library.problem().is_none(), "{case}: nothing fails");
    }
}

#[test]
fn the_comparison_returns_to_all_fonts_when_the_place_shown_before_it_was_deleted() {
    for folder in [false, true] {
        let (fonts, ledger) = (temp_folder("compare-gone"), temp_folder("compare-gone-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let run = |fx: &mut Fixture, command: LibraryCommand| {
            shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
            fx.settle();
        };
        let id = {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = family(library, "Hack");
            library.add_to_comparison(vec![hack]);
            if folder {
                let (id, path) = library.marks.data().folders.first().map(|f| (f.id, f.path.clone())).expect("the folder is in the library");
                library.place = Place::Library(View::Folder(path));
                id
            } else {
                let id = library.marks.create_collection("Posters", 0).expect("made");
                library.place = Place::Library(View::Collection(id));
                id
            }
        };
        fx.settle();
        run(&mut fx, LibraryCommand::ShowComparison);
        if folder {
            shared.borrow_mut().as_mut().expect("open").remove_folder(id);
        } else {
            shared.borrow_mut().as_mut().expect("open").ask(Action::Marks(Request::AskDelete(Mark::Collection(id))));
            fx.settle();
            let delete = fx.by_label("Delete").expect("the prompt's button");
            fx.click(&delete);
        }
        fx.settle();
        assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Compare, "folder {folder}: the comparison still shows");
        run(&mut fx, LibraryCommand::CloseComparison);
        assert_eq!(shared.borrow().as_ref().expect("open").place, Place::Library(View::All), "folder {folder}");
    }
}

#[test]
fn a_tag_opens_from_its_chip_and_from_the_search_while_its_section_is_hidden() {
    let (fonts, ledger) = (temp_folder("hidden-tag"), temp_folder("hidden-tag-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.sidebar.show_tags = false);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let tag = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        let faces = view::faces_of(&library.snapshot, std::slice::from_ref(&hack));
        let id = library.marks.create_tag("Client", 0).expect("the tag is made");
        library.marks.add_to_tag(id, &faces).expect("Hack has it");
        library.selection = Selection::single(hack);
        Place::Library(View::Tag(id))
    };
    fx.settle();
    let place = |shared: &Shared| shared.borrow().as_ref().expect("open").place.clone();

    let chip = fx.by_label("Client").unwrap_or_else(|| panic!("the details pane has the tag's chip: {:?}", seen(&fx)));
    fx.click(&chip).settle();
    assert_eq!(place(&shared), tag, "the chip opens the tag");
    let mut commands = Commands::default();
    commands.update(shared.borrow().as_ref().expect("open"), &LibraryWords::default());
    let rename = commands.states().get(&LibraryCommand::RenamePlace.into()).cloned().expect("Rename has a state");
    assert!(!rename.is_enabled(), "a place without a row in the sidebar can't be renamed there");

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.place = Place::Library(View::All);
        library.search = "client".to_owned();
    }
    fx.settle();
    let found = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|&key| {
            tree.role_of(key) == Some(Role::BUTTON) && tree.name_of(key).is_some_and(|name| name.starts_with("Client") && name != "Client")
        });
        node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("the search finds the tag: {:?}", seen(&fx)))
    };
    fx.click(&found).settle();
    assert_eq!(place(&shared), tag, "the match opens the tag");

    // Hidden again after it showed, the section takes its place away.
    prefs.lock().update(|prefs| prefs.sidebar.show_tags = true);
    fx.settle();
    assert_eq!(place(&shared), tag, "showing the section keeps the place");
    prefs.lock().update(|prefs| prefs.sidebar.show_tags = false);
    fx.settle();
    assert_eq!(place(&shared), Place::Library(View::All), "hiding it goes back to all fonts");
}

#[test]
fn the_font_list_page_s_folder_order_and_sidebar_sections_each_change_their_own_setting() {
    let (fonts, ledger) = (temp_folder("sidebar-settings"), temp_folder("sidebar-settings-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.sidebar.width = Some(260.0));
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    open_settings_page(&mut fx, &shared, "Font list");
    let first = prefs.lock().get().sidebar.clone();
    type Change = fn(&mut crate::prefs::SidebarPrefs);
    let rows: [(&str, &str, Change); 4] = [
        ("Z to A", "A to Z", |sidebar| sidebar.folder_order = crate::prefs::FolderOrder::Descending),
        ("Show Collections", "Show Collections", |sidebar| sidebar.show_collections = false),
        ("Show Smart Filters", "Show Smart Filters", |sidebar| sidebar.show_smart_filters = false),
        ("Show Tags", "Show Tags", |sidebar| sidebar.show_tags = false),
    ];
    for (there, back, change) in rows {
        let mut wanted = first.clone();
        change(&mut wanted);
        for (name, wanted) in [(there, wanted), (back, first.clone())] {
            let control = scrolled_to(&mut fx, name);
            fx.click(&control).settle();
            assert_eq!(prefs.lock().get().sidebar, wanted, "{name} changes its own setting alone");
        }
    }
}

#[test]
fn the_sidebar_lists_library_folders_in_the_order_the_settings_ask_for_as_it_changes() {
    let (fonts, ledger, more) = (temp_folder("live-order"), temp_folder("live-order-ledger"), temp_folder("live-order-more"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let paths: Vec<PathBuf> = ["Personal/Same", "Clients/Same", "Banker"].iter().map(|path| more.0.join(path)).collect();
    for path in &paths {
        std::fs::create_dir_all(path).expect("a folder");
        shared.borrow_mut().as_mut().expect("open").marks.add_folder(path).expect("it is added");
    }
    fx.settle();
    let a_to_z = listed_in(&shared, &more);
    assert_eq!(a_to_z, [2, 1, 0].map(|at: usize| paths[at].clone()), "folders of one name are in the order of their paths");
    prefs.lock().update(|prefs| prefs.sidebar.folder_order = crate::prefs::FolderOrder::Descending);
    fx.settle();
    assert_eq!(listed_in(&shared, &more), a_to_z.into_iter().rev().collect::<Vec<_>>(), "Z to A is the exact reverse, equal names too");
}

#[test]
fn a_switched_language_lists_the_folders_in_its_own_order_at_once() {
    let (fonts, ledger, more) = (temp_folder("language-order"), temp_folder("language-order-ledger"), temp_folder("language-order-more"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let (arenden, banker) = (more.0.join("Ärenden"), more.0.join("Banker"));
    for path in [&arenden, &banker] {
        std::fs::create_dir_all(path).expect("a folder");
        shared.borrow_mut().as_mut().expect("open").marks.add_folder(path).expect("it is added");
    }
    fx.settle();
    assert_eq!(listed_in(&shared, &more), [arenden.clone(), banker.clone()], "in English Ä is an A");
    shared.borrow_mut().as_mut().expect("open").set_language("sv");
    fx.settle();
    assert_eq!(listed_in(&shared, &more), [banker, arenden], "in Swedish it comes after Z");
}

#[test]
fn a_switched_language_keeps_the_count_of_active_fonts() {
    let (fonts, ledger) = (temp_folder("language-active"), temp_folder("language-active-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.run(fx.ctx(), LibraryCommand::Activate, FireSource::Automation);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker is idle");
    }
    fx.settle();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    assert_eq!(library.query_counts().active, 1, "Hack is active");
    library.set_language("sv");
    assert_eq!(library.query_counts().active, 1, "and still is in another language");
}

/// The folders the sidebar's tree lists in `folder`, in its order.
fn listed_in(shared: &Shared, folder: &TempFolder) -> Vec<PathBuf> {
    let held = shared.borrow();
    let tree = held.as_ref().expect("open").folder_tree();
    tree.iter().filter(|node| node.path.starts_with(&folder.0)).map(|node| node.path.clone()).collect()
}

#[test]
fn a_library_folder_inside_another_one_is_listed_in_both_places_and_counts() {
    let (fonts, ledger) = (temp_folder("nested-root"), temp_folder("nested-root-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let inner = nest_folder(&fonts, &shared);
    let twice = |library: &Library| library.folder_tree().iter().filter(|node| node.path == inner && node.families > 0).count() == 2;
    settle_library_until(&mut fx, &shared, twice);
    assert!(twice(shared.borrow().as_ref().expect("open")), "both places list it");
    assert!(sidebar_row(&fx, "Activate Client").is_some(), "its row has a dot: {:?}", seen(&fx));

    // The search offers it once.
    shared.borrow_mut().as_mut().expect("open").search = "clien".to_owned();
    fx.settle();
    let tree = fx.tree();
    let offered = tree.keys().into_iter().filter(|&key| tree.name_of(key) == Some("Client 1")).count();
    assert_eq!(offered, 1, "{:?}", seen(&fx));
}

/// Makes the folder "Client", with a font in it, in `fonts`, and adds it as a library folder of its own.
pub(super) fn nest_folder(fonts: &TempFolder, shared: &Shared) -> PathBuf {
    let inner = fonts.0.join("Client");
    std::fs::create_dir_all(&inner).expect("a folder");
    std::fs::write(inner.join("Hack-Edited.ttf"), edited(HACK_REGULAR)).expect("a font is written");
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    library.marks.add_folder(&inner).expect("it is added");
    library.service.set_roots(super::roots_of(&library.marks));
    inner
}

#[test]
fn an_empty_section_s_row_names_its_command_and_a_click_runs_it_and_the_row_goes() {
    let (fonts, ledger) = (temp_folder("section-command"), temp_folder("section-command-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.settle();
    for name in ["New Collection", "New Smart Filter…", "New Tag"] {
        assert!(sidebar_row(&fx, name).is_some(), "the empty section offers {name}: {:?}", seen(&fx));
    }
    assert!(!seen(&fx).iter().any(|text| text.starts_with("Add ›")), "no row explains where the command is: {:?}", seen(&fx));
    let (add, _) = sidebar_row(&fx, "Add Folder").expect("the title of Folders has the button");
    assert_eq!(fx.tree().role_of(add.node), Some(Role::BUTTON), "a library with a folder offers no Add Folder row");
    let tree = fx.tree();
    let rows: Vec<_> = tree
        .keys()
        .into_iter()
        .filter(|&key| tree.name_of(key).is_some_and(|name| name.starts_with("Add Folder")) && tree.role_of(key) != Some(Role::BUTTON))
        .collect();
    assert!(rows.is_empty(), "a library with a folder offers no Add Folder row: {:?}", seen(&fx));

    let (row, _) = sidebar_row(&fx, "New Collection").expect("the row is shown");
    let at = row.rect.center();
    fx.frame(vec![pointer::moved(at), pointer::press(at)]);
    fx.frame(vec![pointer::release(at)]);
    fx.settle();
    let made = shared.borrow().as_ref().expect("open").marks.data().collections.len();
    assert_eq!(made, 1, "a click makes a collection");
    // The collection is named New Collection too, so the row left is the collection's: it takes a
    // dot, which the command's row has none of.
    assert!(sidebar_row(&fx, "Activate New Collection").is_some(), "the new collection is listed: {:?}", seen(&fx));
}

/// The name of the row or control that has the keyboard focus.
fn focused_name(fx: &Fixture) -> Option<String> {
    let tree = fx.tree();
    tree.name_of(tree.focused_key()).map(str::to_owned)
}

#[test]
fn a_primary_click_enter_space_and_an_assistive_click_run_an_empty_section_s_row_and_other_buttons_do_not() {
    let (fonts, ledger) = (temp_folder("section-buttons"), temp_folder("section-buttons-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let made = |shared: &Shared| {
        let held = shared.borrow();
        let data = held.as_ref().expect("open").marks.data();
        (data.collections.len(), data.tags.len())
    };
    let (row, _) = sidebar_row(&fx, "New Collection").expect("the row is shown");
    let at = row.rect.center();
    for button in [pointer::secondary, pointer::middle] {
        fx.frame(vec![pointer::moved(at), button(at, true)]);
        fx.settle();
        fx.frame(vec![button(at, false)]);
        fx.settle();
        // A press and its release in one frame.
        fx.frame(vec![button(at, true), button(at, false)]);
        fx.settle();
        assert_eq!(made(&shared), (0, 0), "only the primary button runs the row's command");
        fx.key(Key::Escape, Modifiers::NONE).settle();
    }

    for key in [Key::Enter, Key::Space] {
        let (all, _) = sidebar_row(&fx, "All Fonts").expect("the row is shown");
        fx.click(&all).settle();
        for _ in 0..12 {
            if focused_name(&fx).is_some_and(|name| name.starts_with("New Tag")) {
                break;
            }
            fx.key(Key::ArrowDown, Modifiers::NONE).settle();
        }
        assert!(focused_name(&fx).is_some_and(|name| name.starts_with("New Tag")), "the arrows reach the row: {:?}", focused_name(&fx));
        assert_eq!(made(&shared), (0, 0), "arrowing over the rows runs nothing");
        fx.key(key, Modifiers::NONE).settle();
        assert_eq!(made(&shared), (0, 1), "{key:?} on the row makes a tag");
        fx.key(Key::Escape, Modifiers::NONE).settle();
        assert_eq!(made(&shared), (0, 0), "Escape takes the new tag back");
    }

    let (row, _) = sidebar_row(&fx, "New Collection").expect("the row is shown");
    fx.access(craft::ui::testing::focus::AccessActionKind::Click, &row).settle();
    assert_eq!(made(&shared), (1, 0), "an assistive click makes a collection");
}

#[test]
fn only_a_completed_plain_click_enter_space_or_an_assistive_click_runs_an_empty_section_s_row_and_once() {
    type Gesture = fn(&mut Fixture, &craft::ui::testing::Target);
    /// A press on `row` with `mods` held, let go beside the sidebar.
    fn dragged_off(fx: &mut Fixture, row: &craft::ui::testing::Target, mods: Modifiers) {
        fx.hold(mods);
        fx.press(row).settle();
        let away = row.center() + vec2(400.0, 0.0);
        fx.frame(vec![pointer::moved(away)]);
        fx.frame(vec![pointer::release(away)]);
    }
    fn clicked(fx: &mut Fixture, row: &craft::ui::testing::Target, mods: Modifiers) {
        fx.hold(mods);
        fx.click(row);
        fx.hold(Modifiers::NONE);
    }
    fn keyed(fx: &mut Fixture, key: Key) {
        let (all, _) = sidebar_row(fx, "All Fonts").expect("the row is shown");
        fx.click(&all).settle();
        for _ in 0..12 {
            if focused_name(fx).is_some_and(|name| name.starts_with("New Tag")) {
                break;
            }
            fx.key(Key::ArrowDown, Modifiers::NONE).settle();
        }
        fx.key(key, Modifiers::NONE);
    }
    let gestures: [(&str, usize, Gesture); 16] = [
        ("a click", 1, |fx, row| clicked(fx, row, Modifiers::NONE)),
        ("a click in one frame", 1, |fx, row| {
            let at = row.center();
            fx.frame(vec![pointer::moved(at), pointer::press(at), pointer::release(at)]);
        }),
        ("a double click", 1, |fx, row| {
            let at = row.center();
            fx.frame(vec![pointer::moved(at), pointer::press(at)]);
            fx.frame(vec![pointer::release(at)]);
            fx.frame(vec![pointer::press(at)]);
            fx.frame(vec![pointer::release(at)]);
        }),
        ("a double click whose release and second press share a frame", 1, |fx, row| {
            let at = row.center();
            fx.frame(vec![pointer::moved(at), pointer::press(at)]);
            fx.frame(vec![pointer::release(at), pointer::press(at)]);
            fx.frame(vec![pointer::release(at)]);
        }),
        ("a click with a press elsewhere in the frame of its release", 1, |fx, row| {
            let (at, away) = (row.center(), row.center() + vec2(400.0, 0.0));
            fx.frame(vec![pointer::moved(at), pointer::press(at)]);
            fx.frame(vec![pointer::release(at), pointer::moved(away), pointer::press(away)]);
            fx.frame(vec![pointer::release(away)]);
        }),
        ("Enter", 1, |fx, _| keyed(fx, Key::Enter)),
        ("Space", 1, |fx, _| keyed(fx, Key::Space)),
        ("an assistive click", 1, |fx, row| {
            fx.access(craft::ui::testing::focus::AccessActionKind::Click, row);
        }),
        ("a press dragged off", 0, |fx, row| dragged_off(fx, row, Modifiers::NONE)),
        ("a Shift press dragged off", 0, |fx, row| dragged_off(fx, row, Modifiers::SHIFT)),
        ("a Shift click", 0, |fx, row| clicked(fx, row, Modifiers::SHIFT)),
        ("a Ctrl click", 0, |fx, row| clicked(fx, row, Modifiers::COMMAND)),
        ("a Ctrl+Shift click", 0, |fx, row| clicked(fx, row, Modifiers::COMMAND | Modifiers::SHIFT)),
        ("an Alt click", 0, |fx, row| clicked(fx, row, Modifiers::ALT)),
        ("a secondary click", 0, |fx, row| {
            let at = row.center();
            fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
            fx.frame(vec![pointer::secondary(at, false)]);
        }),
        ("a middle click", 0, |fx, row| {
            let at = row.center();
            fx.frame(vec![pointer::moved(at), pointer::middle(at, true)]);
            fx.frame(vec![pointer::middle(at, false)]);
        }),
    ];
    let (fonts, ledger) = (temp_folder("section-gestures"), temp_folder("section-gestures-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    for (what, runs, gesture) in gestures {
        let (row, _) = sidebar_row(&fx, "New Tag").expect("the row is shown");
        gesture(&mut fx, &row);
        fx.settle();
        let tags: Vec<_> = shared.borrow().as_ref().expect("open").marks.data().tags.iter().map(|tag| tag.id).collect();
        assert_eq!(tags.len(), runs, "{what}");
        // Escape takes a tag still being named back.
        fx.key(Key::Escape, Modifiers::NONE).settle();
        for id in tags {
            let mut held = shared.borrow_mut();
            let marks = &mut held.as_mut().expect("open").marks;
            if marks.data().tags.iter().any(|tag| tag.id == id) {
                marks.delete_tag(id).expect("deleted");
            }
        }
        // The next press is no part of a double click with this one's.
        fx.advance(2.0 * MULTI_CLICK_TIME).settle();
    }
}

/// The button named `start…` in a section's title in the sidebar.
fn title_button(fx: &Fixture, start: &str) -> Option<craft::ui::testing::Target> {
    let tree = fx.tree();
    let key = tree
        .keys()
        .into_iter()
        .find(|&key| tree.role_of(key) == Some(Role::BUTTON) && tree.name_of(key).is_some_and(|name| name.starts_with(start)))?;
    fx.target(key)
}

#[test]
fn a_section_with_an_item_adds_the_next_one_from_its_title_and_an_empty_one_from_its_row() {
    let (fonts, ledger, data) = (temp_folder("title-add"), temp_folder("title-add-ledger"), temp_folder("title-add-data"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.settle();
    let made = |shared: &Shared| {
        let held = shared.borrow();
        let data = held.as_ref().expect("open").marks.data();
        (data.collections.len(), data.tags.len())
    };
    assert!(title_button(&fx, "Add Folder").is_some(), "the library has a folder: {:?}", seen(&fx));
    for name in ["New Collection", "New Tag"] {
        assert!(title_button(&fx, name).is_none() && sidebar_row(&fx, name).is_some(), "{name} is the empty section's row");
    }

    shared.borrow_mut().as_mut().expect("open").marks.create_collection("Posters", 0).expect("the collection is made");
    fx.settle();
    assert!(title_button(&fx, "New Tag").is_none(), "Tags is still empty");
    let add = title_button(&fx, "New Collection").expect("the title of Collections has the button");
    let (posters, _) = sidebar_row(&fx, "Posters").expect("the collection is listed");
    assert!(add.rect.bottom() <= posters.rect.top(), "the button is in the title, over the collections");
    // A double click makes one.
    fx.click(&add);
    fx.click(&add).settle();
    assert_eq!(made(&shared), (2, 0), "a click makes a collection");
    fx.key(Key::Escape, Modifiers::NONE).settle();
    fx.advance(2.0 * MULTI_CLICK_TIME).settle();

    // A closed empty section hides its row, so its title has the button.
    let tags = sidebar::Row::Head(sidebar::Head::Tags);
    shared.borrow_mut().as_mut().expect("open").sidebar.open.set(&tags, false);
    fx.settle();
    assert!(title_button(&fx, "New Tag").is_some(), "a closed empty section has the button: {:?}", seen(&fx));
    shared.borrow_mut().as_mut().expect("open").sidebar.open.set(&tags, true);
    fx.settle();
    assert!(title_button(&fx, "New Tag").is_none(), "an open empty section has its row only");

    // In a closed section, which opens to show it.
    let (before, _) = made(&shared);
    let title = sidebar::Row::Head(sidebar::Head::Collections);
    shared.borrow_mut().as_mut().expect("open").sidebar.open.set(&title, false);
    fx.settle();
    assert!(sidebar_row(&fx, "Posters").is_none(), "the section is closed");
    let add = title_button(&fx, "New Collection").expect("a closed section keeps the button");
    fx.click(&add).settle();
    assert_eq!(made(&shared), (before + 1, 0), "and it makes a collection");
    assert!(sidebar_row(&fx, "Posters").is_some(), "the section is open again");
    fx.key(Key::Escape, Modifiers::NONE).settle();

    // A folder added while Folders is closed opens it.
    let folders = sidebar::Row::Head(sidebar::Head::Folders);
    let other = temp_folder("title-add-other");
    shared.borrow_mut().as_mut().expect("open").sidebar.open.set(&folders, false);
    shared.borrow_mut().as_mut().expect("open").add_folders(vec![other.0.clone()]);
    assert!(shared.borrow().as_ref().expect("open").sidebar.open.is_open(&folders), "the section shows the new folder");

    // Read only, the button is off.
    let damaged =
        "schema_version = 1\nfavourites = [\"not a face id\"]\n\n[[tags]]\nid = \"00000000-0000-4000-8000-000000000001\"\nname = \"Kept\"\n";
    std::fs::write(data.0.join("config.toml"), damaged).expect("a damaged file is written");
    shared.borrow_mut().as_mut().expect("open").marks = MarksStore::open(&data.0);
    fx.settle();
    let add = title_button(&fx, "New Tag").expect("a tag is still listed");
    assert!(fx.tree().is_disabled_key(add.node), "nothing can be added");
    let said = tips_at(&mut fx, add.center());
    let why = LibraryWords::default().marks_read_only;
    assert!(said.iter().any(|text| text.contains(why.as_str())), "and the button says why: {said:?}");
}

#[test]
fn asking_for_a_new_smart_filter_again_keeps_the_open_editor_s_draft() {
    let (fonts, ledger) = (temp_folder("editor-kept"), temp_folder("editor-kept-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let ask = |fx: &mut Fixture| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NewSmartFilter, FireSource::Menu);
        fx.settle();
    };
    ask(&mut fx);
    // The editor opens with the keys in its Name field.
    fx.type_text("Serifs").settle();
    assert!(on_screen(&fx, "Serifs"), "the name is typed: {:?}", seen(&fx));
    ask(&mut fx);
    assert!(on_screen(&fx, "Serifs"), "the draft stays: {:?}", seen(&fx));
}

#[test]
fn an_empty_section_s_row_is_disabled_and_runs_nothing_while_the_library_data_is_read_only() {
    let (fonts, ledger, data) = (temp_folder("section-locked"), temp_folder("section-locked-ledger"), temp_folder("section-locked-data"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    std::fs::write(data.0.join("config.toml"), "schema_version = 1\nfavourites = [\"not a face id\"]\n").expect("a damaged file is written");
    shared.borrow_mut().as_mut().expect("open").marks = MarksStore::open(&data.0);
    fx.settle();
    for name in ["New Collection", "New Smart Filter…", "New Tag", "Add Folder…"] {
        let (row, _) = sidebar_row(&fx, name).unwrap_or_else(|| panic!("the empty section offers {name}: {:?}", seen(&fx)));
        assert!(fx.tree().is_disabled_key(row.node), "{name} is disabled");
        fx.click(&row).settle();
        assert!(fx.by_label("Save").is_none(), "{name} opens no editor");
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert!(library.problem.is_none() && library.pick.is_none(), "a click on {name} asks for no change and no folder");
        drop(held);
        let words = LibraryWords::default();
        let why = if name == "New Smart Filter…" { &words.smart_read_only } else { &words.marks_read_only };
        let said = tips_at(&mut fx, row.center());
        assert!(said.iter().any(|text| text.contains(why.as_str())), "{name} says why it is off: {said:?}");
    }
}

/// Whether the open menu lists Show Details.
fn menu_has_show_details(fx: &Fixture) -> bool {
    let tree = fx.tree();
    tree.keys().into_iter().any(|key| tree.name_of(key) == Some("Show Details") && tree.role_of(key) == Some(Role::MENU_ITEM))
}

/// Whether a menu is open: the family menu lists Compare in both places.
fn menu_has_compare(fx: &Fixture) -> bool {
    let tree = fx.tree();
    tree.keys().into_iter().any(|key| tree.name_of(key) == Some("Compare") && tree.role_of(key) == Some(Role::MENU_ITEM))
}

#[test]
fn the_details_pane_s_family_menu_leaves_out_show_details_while_the_list_s_keeps_it() {
    let (fonts, ledger) = (temp_folder("details-menu"), temp_folder("details-menu-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.advance(1.0);
    fx.settle();

    // The list's menu on a family shows that family's details.
    let at = family_tile(&fx, "Ubuntu").center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    assert!(menu_has_compare(&fx) && menu_has_show_details(&fx), "the list's family menu has Show Details: {:?}", seen(&fx));
    fx.key(Key::Escape, Modifiers::NONE).settle();

    // The pane's own menu is on the family it already shows.
    let more = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|&key| tree.name_of(key).is_some_and(|name| name.starts_with("More actions for ")));
        node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("the details pane has its family menu button: {:?}", seen(&fx)))
    };
    fx.click(&more).settle();
    assert!(menu_has_compare(&fx), "the pane's family menu opens: {:?}", seen(&fx));
    assert!(!menu_has_show_details(&fx), "the pane's family menu has no Show Details: {:?}", seen(&fx));
}

/// Gives the window's menus the command states the app would, which follow the selection.
fn feed_states(fx: &mut Fixture, shared: &Shared) {
    let mut commands = Commands::default();
    commands.update(shared.borrow().as_ref().expect("open"), &LibraryWords::default());
    for command in [LibraryCommand::ShowDetails, LibraryCommand::CompareFamilies, LibraryCommand::RevealFile, LibraryCommand::MoveToTrash] {
        let state = commands.states().get(&command.into()).cloned().expect("the command has a state");
        fx.command_state(command, state);
    }
    fx.settle();
}

#[test]
fn a_family_menu_opened_by_key_with_nothing_selected_acts_on_its_family() {
    let (fonts, ledger) = (temp_folder("menu-key"), temp_folder("menu-key-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(1.0).settle();
    // As after Ctrl+click on the one family selected: the keys are on it still.
    let hack = family(shared.borrow().as_ref().expect("open"), "Hack");
    shared.borrow_mut().as_mut().expect("open").selection = Selection::new(Vec::new(), Some(hack.clone()), None);
    fx.settle();
    feed_states(&mut fx, &shared);
    fx.key(Key::F10, Modifiers::SHIFT).settle();
    for name in ["Show Details", "Compare", "Show in Folder", "Move to Trash…"] {
        let row = menu_item(&fx, name);
        assert!(!fx.tree().is_disabled_key(row.node), "{name} acts on the menu's family");
    }
    let row = menu_item(&fx, "Show Details");
    fx.click(&row).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").details_family(), Some(hack), "Show Details opens the pane on it");
}

#[test]
fn a_family_menu_opened_by_key_over_another_family_than_the_selected_one_goes_by_its_own() {
    let (fonts, ledger, system) = (temp_folder("menu-other"), temp_folder("menu-other-ledger"), temp_folder("menu-other-fonts"));
    let (mut fx, shared, installed) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(1.0).settle();
    // As after Ctrl+arrow from the installed family to Hack.
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::new(vec![installed], Some(family(library, "Hack")), None);
    }
    fx.settle();
    feed_states(&mut fx, &shared);
    fx.key(Key::F10, Modifiers::SHIFT).settle();
    let row = menu_item(&fx, "Move to Trash…");
    assert!(!fx.tree().is_disabled_key(row.node), "the menu's family can be moved, though the selected one can't");
}

#[test]
fn show_in_folder_in_the_comparison_page_s_pane_needs_no_library_selection() {
    let (fonts, ledger) = (temp_folder("menu-compare"), temp_folder("menu-compare-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let record = Arc::new(Recorded::default());
    fx.room(vec2(1280.0, 720.0));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_revealer(record.clone());
        let hack = family(library, "Hack");
        library.add_to_comparison(vec![hack.clone()]);
        library.show_comparison();
        library.compare.selection = Selection::single(hack);
        library.selection = Selection::default();
    }
    fx.settle();
    feed_states(&mut fx, &shared);
    let more = {
        let tree = fx.tree();
        let node = tree.keys().into_iter().find(|&key| tree.name_of(key).is_some_and(|name| name.starts_with("More actions for ")));
        node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("the pane has its family menu button: {:?}", seen(&fx)))
    };
    fx.click(&more).settle();
    let row = menu_item(&fx, "Show in Folder");
    assert!(!fx.tree().is_disabled_key(row.node), "the pane's family has a file");
    fx.click(&row).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    assert_eq!(*record.0.lock().expect("open"), [fonts.0.join("Hack-Regular.ttf")], "which it shows");
}

#[test]
fn a_family_s_menu_has_no_show_details_while_comparing() {
    let (fonts, ledger) = (temp_folder("menu-mode"), temp_folder("menu-mode-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Compare, FireSource::Key);
    fx.settle();
    let at = family_tile(&fx, "Ubuntu").center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    assert!(menu_has_compare(&fx), "the menu is open: {:?}", seen(&fx));
    assert!(!menu_has_show_details(&fx), "the pane shows the comparison: {:?}", seen(&fx));
}

#[test]
fn a_long_file_path_in_the_info_tab_wraps_inside_the_pane_instead_of_being_cut() {
    let (fonts, ledger) = (temp_folder("info-wrap"), temp_folder("info-wrap-ledger"));
    let deep = fonts.0.join("A folder with a rather long name").join("And another long folder name inside it").join("Web fonts");
    std::fs::create_dir_all(&deep).expect("the folders are made");
    let file = deep.join("egui-icons.ttf");
    std::fs::write(&file, EGUI_ICONS).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let path = file.display().to_string();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let key = library.snapshot.families.iter().find(|f| !matches!(&*f.name, "Hack" | "Ubuntu")).map(|f| f.key.clone());
        library.selection = Selection::single(key.expect("the font in the deep folder is listed"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    }
    fx.settle();
    // The path as drawn: wider than one line would fit, it breaks into lines inside its clip.
    let drawn: Vec<(f32, f32, usize)> = fx
        .frame_clipped_shapes()
        .into_iter()
        .filter_map(|(clip, shape)| match shape {
            craft::egui::Shape::Text(shown) if shown.galley.job.text == path => Some((shown.galley.size().x, clip.width(), shown.galley.rows.len())),
            _ => None,
        })
        .collect();
    assert!(!drawn.is_empty(), "the Info tab shows the file's path: {:?}", seen(&fx));
    assert!(drawn.iter().all(|(width, room, _)| width <= room), "the path fits its pane: {drawn:?}");
    assert!(drawn.iter().all(|(_, _, rows)| *rows > 1), "the path wraps onto more lines: {drawn:?}");
}

#[test]
fn a_copy_s_long_folder_without_a_space_wraps_inside_the_narrowest_pane() {
    let (fonts, ledger) = (temp_folder("copies-wrap"), temp_folder("copies-wrap-ledger"));
    let folder = fonts.0.join("AFolderWithAVeryLongNameAndNoSpaceInIt").join("AnotherFolderWithAVeryLongNameAndNoSpace");
    std::fs::create_dir_all(&folder).expect("the folders are made");
    let copy = folder.join("Hack-Regular.ttf");
    std::fs::write(&copy, HACK_REGULAR).expect("a font is written");
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.details.tab = DetailsTab::Info;
        prefs.details.width = Some(1.0);
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    settle_library_until(&mut fx, &shared, |library| library.snapshot.files.iter().any(|file| file.key.path == copy));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.room(vec2(1120.0, 2400.0)).settle();
    fx.settle();
    let pane = fx.by_label("Details").expect("the pane shows").rect;
    let path = folder.display().to_string();
    let lines: Vec<(Rect, usize)> = fx
        .frame_shapes()
        .into_iter()
        .filter_map(|shape| match shape {
            craft::egui::Shape::Text(text) if text.galley.job.text == path => Some((text.visual_bounding_rect(), text.galley.rows.len())),
            _ => None,
        })
        .collect();
    assert!(!lines.is_empty(), "the copy's folder shows: {:?}", seen(&fx));
    assert!(lines.iter().all(|(rect, rows)| *rows > 1 && pane.contains_rect(*rect)), "it wraps inside the pane {pane:?}: {lines:?}");
}

#[test]
fn a_hidden_copy_s_path_and_a_copy_s_file_name_without_a_space_wrap_inside_the_narrowest_pane() {
    let (fonts, ledger) = (temp_folder("hidden-wrap"), temp_folder("hidden-wrap-ledger"));
    let folder = fonts.0.join("AFolderWithAVeryLongNameAndNoSpaceInIt").join("AnotherFolderWithAVeryLongNameAndNoSpace");
    let hidden = folder.join("Hack-Regular.ttf");
    let long_name = "AFontFileWithAVeryLongNameAndNoSpaceInItAtAllSoThatItCannotFitOnOneLine.ttf";
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.details.tab = DetailsTab::Info;
        prefs.details.width = Some(1.0);
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    add_fonts(&mut fx, &shared, &[hidden.clone(), fonts.0.join(long_name)], HACK_REGULAR);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        let face = library.snapshot.family(&hack).and_then(|f| library.snapshot.faces_of(f).first()).map(|f| f.id).expect("a face");
        library.hide_copy(face, &hidden);
        library.selection = Selection::single(hack);
    }
    fx.room(vec2(1120.0, 2400.0)).settle();
    settle_until(&mut fx, |fx| on_screen(fx, "Hidden copies"));
    fx.settle();
    let pane = fx.by_label("Details").expect("the pane shows").rect;
    let path = hidden.display().to_string();
    for wanted in [path.as_str(), long_name] {
        let drawn: Vec<Rect> = fx
            .frame_shapes()
            .into_iter()
            .filter_map(|shape| match shape {
                craft::egui::Shape::Text(text) if text.galley.job.text.starts_with(wanted) => Some(text.visual_bounding_rect()),
                _ => None,
            })
            .collect();
        assert!(!drawn.is_empty(), "{wanted} shows: {:?}", seen(&fx));
        assert!(drawn.iter().all(|rect| pane.contains_rect(*rect)), "{wanted} stays inside {pane:?}: {drawn:?}");
    }
}

/// `font` with every `from` of its Windows names replaced by `to`, which is as long.
pub(crate) fn renamed(font: &[u8], from: &str, to: &str) -> Vec<u8> {
    let wide = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    let (from, to) = (wide(from), wide(to));
    assert_eq!(from.len(), to.len(), "the name keeps its length");
    let mut font = font.to_vec();
    let found: Vec<usize> = (0..=font.len() - from.len()).filter(|&at| font[at..].starts_with(&from)).collect();
    assert!(!found.is_empty(), "the font has the name");
    for at in found {
        font[at..at + to.len()].copy_from_slice(&to);
    }
    font
}

#[test]
fn the_info_tab_shows_and_copies_a_font_s_values_as_they_are_and_leaves_out_one_that_shows_nothing() {
    let (fonts, ledger) = (temp_folder("info-values"), temp_folder("info-values-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    // Hack: a designer on two lines, and table checksums that no longer fit. Ubuntu: a control
    // character in the PostScript name, and a designer of zero-width characters.
    let designer = "Source Foundry\nAuthors";
    let postscript = "Ubuntu\u{1}Light";
    let invisible = "\u{200B}\u{FEFF}\u{200E}".repeat(5);
    std::fs::write(fonts.0.join("Hack-Regular.ttf"), renamed(HACK_REGULAR, "Source Foundry Authors", designer)).expect("a font is written");
    let ubuntu = renamed(&renamed(UBUNTU_LIGHT, "Ubuntu-Light", postscript), "Dalton Maag Ltd", &invisible);
    std::fs::write(fonts.0.join("Ubuntu-Light.ttf"), ubuntu).expect("a font is written");
    shared.borrow().as_ref().expect("open").service.rescan();
    let read = |library: &Library, name: &str| {
        let face = library.snapshot.families.iter().find(|f| &*f.name == name).and_then(|f| library.snapshot.faces_of(f).first());
        face.and_then(|face| library.snapshot.preferred(face)).map(|(file, scanned)| (file.check.clone(), scanned.clone()))
    };
    let checked = |library: &Library, name: &str, designer: &str| {
        read(library, name).is_some_and(|(check, face)| check.is_some() && face.designer.as_deref() == Some(designer))
    };
    settle_library_until(&mut fx, &shared, |library| checked(library, "Hack", designer) && checked(library, "Ubuntu", &invisible));
    let select = |fx: &mut Fixture, name: &str| {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, name));
            library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
        }
        fx.room(vec2(1120.0, 2400.0)).settle();
        fx.settle();
    };

    select(&mut fx, "Hack");
    let Some((Some(craft_font_library::Check::Warn(issues)), _)) = read(shared.borrow().as_ref().expect("open"), "Hack") else {
        panic!("the check notes the checksums")
    };
    let notes: Vec<String> = issues.iter().map(|issue| super::styles::issue_text(issue, &LibraryWords::default())).collect();
    assert!(notes.len() > 1, "there is more than one note: {notes:?}");
    assert!(seen(&fx).contains(&notes.join("\n")), "each note is on a line of its own: {:?}", seen(&fx));
    assert!(seen(&fx).iter().any(|text| text == designer), "the designer keeps the line break: {:?}", seen(&fx));

    select(&mut fx, "Ubuntu");
    assert!(on_screen(&fx, "Foundry") || on_screen(&fx, "Format"), "the facts show: {:?}", seen(&fx));
    assert!(!on_screen(&fx, "Designer"), "a designer that shows nothing has no row: {:?}", seen(&fx));
    assert!(!seen(&fx).iter().any(|text| text.contains('\u{200B}')), "nor a place in the header: {:?}", seen(&fx));
    let button = fx.by_label("Copy PostScript Name").unwrap_or_else(|| panic!("the name can be copied: {:?}", seen(&fx))).rect.center();
    let mut copied = Vec::new();
    for events in [vec![pointer::moved(button), pointer::press(button)], vec![pointer::release(button)], vec![], vec![]] {
        fx.frame(events);
        copied.extend(fx.copied().iter().cloned());
    }
    assert_eq!(copied, [postscript], "the font's own name is copied");
}

#[test]
fn the_line_under_the_details_pane_s_name_is_one_row_whatever_the_designer_s_name_holds() {
    let (fonts, ledger) = (temp_folder("header-line"), temp_folder("header-line-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let designer = "Source\nFoundry\nAuthors";
    std::fs::write(fonts.0.join("Hack-Regular.ttf"), renamed(HACK_REGULAR, "Source Foundry Authors", designer)).expect("a font is written");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| {
        let family = library.snapshot.families.iter().find(|f| &*f.name == "Hack");
        let face = family.and_then(|family| library.snapshot.faces_of(family).first());
        face.and_then(|face| library.snapshot.preferred(face)).is_some_and(|(_, scanned)| scanned.designer.as_deref() == Some(designer))
    });
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Styles);
    }
    fx.settle();
    fx.settle();
    let pane = fx.by_label("Details").expect("the pane shows").rect;
    let rows: Vec<usize> = fx
        .frame_shapes()
        .into_iter()
        .filter_map(|shape| match shape {
            craft::egui::Shape::Text(text) if pane.contains(text.pos) && text.galley.job.text.starts_with("1 style") => Some(text.galley.rows.len()),
            _ => None,
        })
        .collect();
    assert_eq!(rows, [1], "a line break in the name breaks no line: {:?}", seen(&fx));
}

#[test]
fn the_line_under_the_details_pane_s_name_wraps_in_a_narrow_pane_and_a_name_without_end_keeps_the_tabs_in_it() {
    let (fonts, ledger) = (temp_folder("header-wrap"), temp_folder("header-wrap-ledger"));
    let short = "Tim Holloway (Arabic) and Robert Slimbach (Latin)";
    let endless = "Everyone who drew a glyph ".repeat(200);
    let unbroken = "W".repeat(200);
    std::fs::write(fonts.0.join("Short.ttf"), named_by("Short", short)).expect("a font is written");
    std::fs::write(fonts.0.join("Endless.ttf"), named_by("Endless", &endless)).expect("a font is written");
    std::fs::write(fonts.0.join("Unbroken.ttf"), named_by("Unbroken", &unbroken)).expect("a font is written");
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.details.tab = DetailsTab::Styles;
        prefs.details.width = Some(1.0);
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    for (name, whole, wraps) in [("Short", Some(short), true), ("Endless", None, true), ("Unbroken", None, false)] {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, name));
        }
        fx.settle();
        fx.settle();
        let pane = fx.by_label("Details").expect("the pane shows").rect;
        let lines: Vec<(String, usize, Rect)> = fx
            .frame_shapes()
            .into_iter()
            .filter_map(|shape| match shape {
                craft::egui::Shape::Text(text) if pane.contains(text.pos) && text.galley.job.text.starts_with("1 style") => {
                    Some((text.galley.job.text.clone(), text.galley.rows.len(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        let [(text, rows, rect)] = &lines[..] else { panic!("{name}: one line under the name: {lines:?}") };
        assert!((*rows > 1) == wraps && pane.contains_rect(*rect), "{name}: inside the pane {pane:?}, a word wider than it cut: {lines:?}");
        assert!(whole.is_none_or(|whole| text.ends_with(whole)), "{name}: the designer shows whole: {text:?}");
        let tabs = fx.by_label("Styles").expect("the tabs show").rect;
        assert!(tabs.bottom() < pane.center().y, "{name}: the tabs stay near the top of {pane:?}: {tabs:?}");
    }
}

#[test]
fn a_style_picked_in_the_features_tab_keeps_the_list_on_screen_while_it_is_read() {
    let (fonts, ledger) = (temp_folder("features-steady"), temp_folder("features-steady-ledger"));
    std::fs::write(fonts.0.join("Ubuntu-Black.ttf"), reweighed(UBUNTU_LIGHT, "Light", "Black", 900)).expect("a font is written");
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Features);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let styles = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let ubuntu = family(library, "Ubuntu");
        library.selection = Selection::single(ubuntu.clone());
        let snapshot = &library.snapshot;
        let family = snapshot.family(&ubuntu).expect("listed");
        snapshot.faces_of(family).iter().map(|face| (face.id, face.style.to_string())).collect::<Vec<_>>()
    };
    assert_eq!(styles.len(), 2, "the two files are styles of one family: {styles:?}");
    fx.room(vec2(1280.0, 1800.0));
    settle_until(&mut fx, |fx| style_select(fx).is_some() && on_screen(fx, "Fractions"));
    let select = style_select(&fx).expect("the style picker");
    let held = || shared.borrow().as_ref().expect("open").details.preview.face;
    let (id, other) = styles.iter().find(|(_, style)| text_in(&fx, "Style", style).is_none()).expect("another style");
    let hold = |on| shared.borrow().as_ref().expect("open").facts.hold_loading(*id, on);
    hold(true);
    fx.click(&select).settle();
    let option = fx.by_label(other).unwrap_or_else(|| panic!("{other} is on offer: {:?}", seen(&fx)));
    fx.click(&option).settle();
    assert_eq!(held(), Some(*id), "the style is picked");
    assert!(text_in(&fx, "Style", other).is_some(), "and the control names it: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Fractions"), "the list stays while the style is read: {:?}", seen(&fx));
    hold(false);
    settle_until(&mut fx, |fx| on_screen(fx, "Fractions"));
}

#[test]
fn the_glyphs_search_says_its_whole_hint_in_a_tooltip() {
    let (fonts, ledger) = (temp_folder("glyphs-hint"), temp_folder("glyphs-hint-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.advance(1.0);
    settle_until(&mut fx, |fx| fx.by_label("Find a glyph").is_some());
    let at = fx.by_label("Find a glyph").expect("the field").rect.center();
    assert_eq!(tips_at(&mut fx, at), ["Character, U+0026 or name"]);
}

#[test]
fn a_name_of_characters_that_draw_nothing_has_no_row_and_no_copy_button() {
    let (fonts, ledger) = (temp_folder("info-blank"), temp_folder("info-blank-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let controls = "\u{7f}".repeat("Ubuntu-Light".len());
    let blanks = "\u{2800}".repeat("Dalton Maag Ltd".len());
    let font = renamed(&renamed(UBUNTU_LIGHT, "Ubuntu-Light", &controls), "Dalton Maag Ltd", &blanks);
    std::fs::write(fonts.0.join("Ubuntu-Light.ttf"), font).expect("a font is written");
    shared.borrow().as_ref().expect("open").service.rescan();
    let read = |library: &Library| {
        let family = library.snapshot.families.iter().find(|f| &*f.name == "Ubuntu")?;
        let scanned = library.snapshot.preferred(library.snapshot.faces_of(family).first()?)?.1;
        Some((scanned.postscript_name.clone()?, scanned.designer.clone()?))
    };
    let wanted = Some((controls, blanks));
    settle_library_until(&mut fx, &shared, |library| read(library) == wanted);
    assert_eq!(read(shared.borrow().as_ref().expect("open")), wanted, "the font has the names");
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    }
    fx.room(vec2(1120.0, 2400.0)).settle();
    fx.settle();
    assert!(on_screen(&fx, "Format"), "the facts show: {:?}", seen(&fx));
    assert!(!on_screen(&fx, "PostScript name"), "control characters have no row: {:?}", seen(&fx));
    assert!(fx.by_label("Copy PostScript Name").is_none(), "there is nothing to copy");
    assert!(!on_screen(&fx, "Designer"), "blank characters have no row: {:?}", seen(&fx));
}

/// The cell's filled box and its strokes, each with its width and drawn extent, as painted in the
/// grid cell labelled `label`.
fn glyph_cell_shapes(fx: &mut Fixture, label: &str) -> (Option<craft::egui::Rect>, Vec<(f32, craft::egui::Rect)>) {
    let tile = fx.by_label(label).unwrap_or_else(|| panic!("the grid lists {label}")).rect;
    let mut boxes = Vec::new();
    let mut strokes = Vec::new();
    for shape in fx.frame_shapes() {
        let bounds = shape.visual_bounding_rect();
        if !bounds.is_finite() || !tile.contains_rect(bounds.shrink(1.0)) {
            continue;
        }
        match &shape {
            craft::egui::Shape::Rect(rect) => {
                if rect.fill.a() > 0 {
                    boxes.push(rect.rect);
                }
                if rect.stroke.width > 0.0 && rect.stroke.color.a() > 0 {
                    strokes.push((rect.stroke.width, bounds));
                }
            }
            craft::egui::Shape::Path(path) if path.stroke.width > 0.0 => strokes.push((path.stroke.width, bounds)),
            _ => {}
        }
    }
    let largest = boxes.into_iter().max_by(|a, b| a.area().total_cmp(&b.area()));
    (largest, strokes)
}

#[test]
fn the_selected_glyph_has_a_thick_border_on_its_own_box_and_none_outside_it() {
    let (fonts, ledger) = (temp_folder("glyph-border"), temp_folder("glyph-border-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    // At the grid's smallest size, on displays of whole and broken scales.
    for scale in [1.0, 1.25, 1.5] {
        fx.pixels_per_point(scale).advance(1.0);
        shared.borrow_mut().as_mut().expect("open").glyphs.settings.zoom = 1.0;
        let cell = steady_glyph_cell(&mut fx);
        fx.frame(vec![pointer::moved(cell), pointer::press(cell)]);
        fx.frame(vec![pointer::release(cell)]);
        // The pointer leaves, so neither cell shows its hover edge.
        fx.frame(vec![pointer::moved(craft::egui::pos2(1.0, 1.0))]);
        fx.settle();

        let (selected_box, selected) = glyph_cell_shapes(&mut fx, "!, U+0021");
        let (_, other) = glyph_cell_shapes(&mut fx, "#, U+0023");
        let selected_box = selected_box.expect("the selected cell has its box");
        let thickest = selected.iter().map(|(width, _)| *width).fold(0.0, f32::max);
        let other_edge = other.iter().map(|(width, _)| *width).fold(0.0, f32::max);
        assert!(thickest > other_edge, "at scale {scale} the selected cell's border is thicker than another cell's edge: {selected:?} vs {other:?}");
        let border = selected.iter().filter(|(width, _)| *width == thickest).map(|(_, bounds)| *bounds).collect::<Vec<_>>();
        assert!(
            border.iter().all(|bounds| selected_box.expand(0.5).contains_rect(*bounds)),
            "at scale {scale} the border lies on the box itself, not round it: box {selected_box:?}, border {border:?}"
        );

        let hash = fx.by_label("#, U+0023").expect("the grid lists #");
        let at = fx.visible(&hash).expect("# is in view").rect.center();
        fx.frame(vec![pointer::moved(at), pointer::press(at)]);
        fx.frame(vec![pointer::release(at)]);
        fx.frame(vec![pointer::moved(craft::egui::pos2(1.0, 1.0))]);
        fx.settle();
        let widest = |strokes: Vec<(f32, Rect)>| strokes.into_iter().map(|(width, _)| width).fold(0.0, f32::max);
        let (now, before) = (widest(glyph_cell_shapes(&mut fx, "#, U+0023").1), widest(glyph_cell_shapes(&mut fx, "!, U+0021").1));
        assert!(now > before, "at scale {scale} the border moves to the glyph clicked: {now} vs {before}");
    }
}

#[test]
fn a_glyph_cell_shows_its_hover_edge_only_where_the_pointer_can_reach_it() {
    let (fonts, ledger) = (temp_folder("glyph-hover"), temp_folder("glyph-hover-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    steady_glyph_cell(&mut fx);
    // `!` is selected from the start, and a selected cell shows no hover edge.
    let hash = fx.by_label("#, U+0023").expect("the grid lists #");
    let first = fx.visible(&hash).expect("# is in view").rect.center();
    let cells = |fx: &Fixture| -> Vec<Rect> {
        let tree = fx.tree();
        let cell = |name: &str| name.split_once(", U+").is_some_and(|(shown, _)| shown.chars().count() == 1);
        tree.keys().into_iter().filter(|&key| tree.name_of(key).is_some_and(cell)).filter_map(|key| tree.bounds_of(key)).collect()
    };
    // The cells no step selects.
    let plain = |fx: &Fixture| -> Vec<Rect> {
        let marked: Vec<Rect> = ["!, U+0021", "#, U+0023"].iter().filter_map(|name| fx.by_label(name)).map(|cell| cell.rect).collect();
        cells(fx).into_iter().filter(|cell| !marked.iter().any(|other| other.contains(cell.center()))).collect()
    };
    // The colours of the edge painted in `cell` with the pointer at `at`.
    let edge = |fx: &mut Fixture, cell: Rect, at: craft::egui::Pos2| -> Vec<craft::egui::Color32> {
        fx.frame(vec![pointer::moved(at)]).settle();
        let shapes = fx.frame_shapes().into_iter();
        let inside = shapes.filter(|shape| {
            let bounds = shape.visual_bounding_rect();
            bounds.is_finite() && cell.contains_rect(bounds.shrink(1.0)) && bounds.width() > cell.width() / 2.0
        });
        inside
            .filter_map(|shape| match shape {
                craft::egui::Shape::Rect(rect) if rect.stroke.width > 0.0 => Some(rect.stroke.color),
                craft::egui::Shape::Path(path) if path.stroke.width > 0.0 => match path.stroke.color {
                    craft::egui::epaint::ColorMode::Solid(color) => Some(color),
                    craft::egui::epaint::ColorMode::UV(_) => None,
                },
                _ => None,
            })
            .collect()
    };
    let away = craft::egui::pos2(1.0, 1.0);
    let cell = cells(&fx).into_iter().find(|cell| cell.contains(first)).expect("the first cell");
    let rest = edge(&mut fx, cell, away);
    assert!(!rest.is_empty(), "a cell has its edge");
    let hovered = edge(&mut fx, cell, first);
    assert_ne!(hovered, rest, "the cell under the pointer shows its hover edge");

    // A cell under the open menu.
    fx.frame(vec![pointer::moved(first), pointer::secondary(first, true)]);
    fx.frame(vec![pointer::secondary(first, false)]);
    fx.settle();
    let items: Vec<Rect> = {
        let tree = fx.tree();
        tree.keys().into_iter().filter(|&key| tree.role_of(key) == Some(Role::MENU_ITEM)).filter_map(|key| tree.bounds_of(key)).collect()
    };
    let mut others = plain(&fx).into_iter();
    let covered = others.find_map(|cell| items.iter().map(|item| item.center()).find(|at| cell.contains(*at)).map(|at| (cell, at)));
    let (cell, at) = covered.unwrap_or_else(|| panic!("the glyph's menu lies over a cell: {items:?}"));
    assert_eq!(edge(&mut fx, cell, at), rest, "a cell under the menu shows no hover edge");
    fx.key(Key::Escape, Modifiers::NONE).settle();

    // A cell's bounds are what the grid shows of it. The cells are square, so one that is lower than it is wide at the
    // grid's top is scrolled partly out of it, and this is all of it.
    let all_of = |cell: Rect| Rect::from_min_max(craft::egui::pos2(cell.left(), cell.bottom() - cell.width()), cell.max);
    // The part of a cell scrolled out of the grid, under the controls over it.
    let cut = |fx: &Fixture| {
        let at_top = |cell: &Rect| cell.bottom() < first.y && cell.height() > 4.0 && cell.height() + 4.0 < cell.width();
        plain(fx).into_iter().find(at_top).map(|cell| (all_of(cell), cell.top()))
    };
    for _ in 0..20 {
        if cut(&fx).is_some() {
            break;
        }
        fx.frame(vec![pointer::moved(first), pointer::wheel(-15.0)]).settle();
    }
    let (cell, top) = cut(&fx).expect("a row is scrolled partly out of the grid");
    let at = craft::egui::pos2(cell.center().x, f32::midpoint(cell.top(), top));
    assert_eq!(edge(&mut fx, cell, at), rest, "the part of a cell out of the grid takes no pointer");

    // A cell partly under the block heading, which stays at the grid's top as its cells scroll.
    let under = |fx: &Fixture| {
        let tree = fx.tree();
        let heading = |&key: &NodeKey| tree.role_of(key) == Some(Role::HEADING) && tree.name_of(key) == Some("Basic Latin");
        let heading = tree.keys().into_iter().find(heading).and_then(|key| tree.bounds_of(key))?;
        plain(fx).into_iter().find_map(|cell| {
            let at = craft::egui::pos2(cell.center().x, heading.center().y);
            (cell.contains(at) && heading.contains(at)).then_some((all_of(cell), at))
        })
    };
    for _ in 0..20 {
        if under(&fx).is_some() {
            break;
        }
        fx.frame(vec![pointer::moved(first), pointer::wheel(-5.0)]).settle();
    }
    let (cell, at) = under(&fx).expect("a cell lies under the heading");
    assert_eq!(edge(&mut fx, cell, at), rest, "a cell under the heading shows no hover edge");
}

/// The colours the text `text` is painted in, left and right of `edge`: the font list's rows,
/// then the details pane's lines.
fn sample_colours(fx: &mut Fixture, text: &str, edge: f32) -> (Vec<craft::egui::Color32>, Vec<craft::egui::Color32>) {
    let (mut list, mut pane) = (Vec::new(), Vec::new());
    for shape in fx.frame_shapes() {
        let craft::egui::Shape::Text(shown) = shape else { continue };
        if shown.galley.job.text != text {
            continue;
        }
        let colour = shown.galley.job.sections.first().map_or(shown.fallback_color, |section| section.format.color);
        let colour = if colour == craft::egui::Color32::PLACEHOLDER { shown.fallback_color } else { colour };
        if shown.pos.x < edge { list.push(colour) } else { pane.push(colour) }
    }
    (list, pane)
}

#[test]
fn swap_colours_changes_the_font_list_s_samples_but_not_the_test_tab_s_waterfall() {
    let (fonts, ledger) = (temp_folder("swap-test-tab"), temp_folder("swap-test-tab-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let text = "Hamburgefonstiv";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.view.sample = text.to_owned();
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Test);
    }
    let edge = |fx: &Fixture| fx.by_label("Styles").map(|tabs| tabs.rect.left());
    settle_until(&mut fx, |fx| edge(fx).is_some());
    let edge = edge(&fx).expect("the details pane shows its tabs");
    let started = Instant::now();
    let mut before = sample_colours(&mut fx, text, edge);
    while (before.0.is_empty() || before.1.is_empty()) && started.elapsed() < READ_WAIT {
        std::thread::sleep(Duration::from_millis(20));
        fx.settle();
        before = sample_colours(&mut fx, text, edge);
    }
    assert!(!before.0.is_empty() && !before.1.is_empty(), "the list and the Waterfall draw the sample: {before:?}");

    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::SwapColours, FireSource::Key);
    fx.settle();
    let after = sample_colours(&mut fx, text, edge);
    assert!(!after.0.is_empty() && !after.1.is_empty(), "both still draw the sample: {after:?}");
    assert_ne!(before.0[0], after.0[0], "Swap Colours changes the font list's ink");
    assert!(after.1.iter().all(|colour| before.1.contains(colour)), "the Waterfall keeps its ink: {:?} then {:?}", before.1, after.1);
}

/// The fills of the rectangles painted right of `edge` and above `bottom`.
fn pane_fills(fx: &mut Fixture, edge: f32, bottom: f32) -> std::collections::BTreeSet<[u8; 4]> {
    fx.frame_shapes()
        .into_iter()
        .filter_map(|shape| match shape {
            craft::egui::Shape::Rect(r) if r.rect.left() >= edge && r.rect.bottom() <= bottom => Some(r.fill.to_array()),
            _ => None,
        })
        .collect()
}

#[test]
fn swap_colours_puts_no_band_behind_the_test_tab_s_waterfall() {
    let (fonts, ledger) = (temp_folder("swap-band"), temp_folder("swap-band-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Test);
    }
    settle_until(&mut fx, |fx| fx.by_label("Styles").is_some());
    let edge = fx.by_label("Styles").expect("the details pane shows its tabs").rect.left();
    let bottom = fx.by_label("Swap Colours").expect("the sample bar has the switch").rect.top();
    let before = pane_fills(&mut fx, edge, bottom);
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::SwapColours, FireSource::Key);
    fx.settle();
    assert_eq!(pane_fills(&mut fx, edge, bottom), before);
}

#[test]
fn a_letter_the_face_lacks_reads_on_a_swapped_sample() {
    use craft::theme::{Contrast, Mode, Rgba, contrast_ratio, text_contrast_min};
    let (fonts, ledger) = (temp_folder("swap-missing"), temp_folder("swap-missing-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.sample = "Hack あ".to_owned();
        library.view.mark_missing = false;
        library.view.inverted = true;
    }
    let looks = [Contrast::Standard, Contrast::High].into_iter().flat_map(|contrast| [(Mode::Dark, contrast), (Mode::Light, contrast)]);
    for (mode, contrast) in looks {
        fx.theme(mode, contrast).settle();
        let surface = craft::ui::style::StyleCx::with_root(fx.ctx(), |cx| cx.tokens.color.surface.inverse);
        let started = Instant::now();
        let mut inks = Vec::new();
        while inks.is_empty() && started.elapsed() < READ_WAIT {
            fx.settle();
            for shape in fx.frame_shapes() {
                let craft::egui::Shape::Text(shown) = shape else { continue };
                let job = &shown.galley.job;
                // The sample field has one section; a sample with a missing letter has two.
                if job.text == "Hack あ" && job.sections.len() > 1 {
                    inks.extend(job.sections.last().map(|section| section.format.color));
                }
            }
        }
        assert!(!inks.is_empty(), "the missing letter is drawn: {:?}", seen(&fx));
        for ink in inks {
            let ratio = contrast_ratio(Rgba([ink.r(), ink.g(), ink.b(), 255]), surface);
            assert!(ratio >= text_contrast_min(contrast), "{mode:?} {contrast:?}: {ink:?} on {surface:?} has {ratio}");
        }
    }
}

#[test]
fn the_comparison_s_guides_read_on_a_swapped_sample() {
    use craft::egui::Shape;
    use craft::egui::epaint::ColorMode;
    use craft::theme::{Contrast, Mode, Rgba, contrast_ratio, non_text_contrast_min};

    let (fonts, ledger) = (temp_folder("swap-guides"), temp_folder("swap-guides-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.compare.guides = true);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.menu_target = Some(Target::Families(vec![family(library, "Hack")]));
        library.run(fx.ctx(), LibraryCommand::CompareFamilies, FireSource::Menu);
        library.run(fx.ctx(), LibraryCommand::ShowComparison, FireSource::Menu);
        library.view.inverted = true;
    }
    fx.room(vec2(1600.0, 900.0)).settle();
    // The level lines painted inside a swapped sample's fill: how high each lies, and its colour.
    let guides = |fx: &mut Fixture, surface: Rgba| -> Vec<(i32, Rgba)> {
        let rgba = |colour: craft::egui::Color32| Rgba([colour.r(), colour.g(), colour.b(), colour.a()]);
        let shapes = fx.frame_shapes();
        let fills: Vec<Rect> = shapes
            .iter()
            .filter_map(|shape| match shape {
                Shape::Rect(drawn) if rgba(drawn.fill) == surface => Some(drawn.rect.expand(1.0)),
                _ => None,
            })
            .collect();
        let line = |shape: &Shape| match shape {
            Shape::LineSegment { points: [from, to], stroke } => Some((*from, *to, stroke.color)),
            Shape::Path(path) => match (path.points.as_slice(), &path.stroke.color) {
                ([from, to], ColorMode::Solid(colour)) => Some((*from, *to, *colour)),
                _ => None,
            },
            _ => None,
        };
        let inside = |from, to| fills.iter().any(|fill| fill.contains(from) && fill.contains(to));
        let level = shapes.iter().filter_map(line).filter(|&(from, to, _)| from.y == to.y && inside(from, to));
        level.map(|(from, _, colour)| (from.y.round() as i32, rgba(colour))).collect()
    };
    let looks = [Contrast::Standard, Contrast::High].into_iter().flat_map(|contrast| [(Mode::Dark, contrast), (Mode::Light, contrast)]);
    for (mode, contrast) in looks {
        fx.theme(mode, contrast).settle();
        let surface = craft::ui::style::StyleCx::with_root(fx.ctx(), |cx| cx.tokens.color.surface.inverse);
        let heights = |lines: &[(i32, Rgba)]| lines.iter().map(|&(y, _)| y).collect::<std::collections::BTreeSet<_>>().len();
        let started = Instant::now();
        let mut lines = guides(&mut fx, surface);
        // The x-height and the cap-height show once the face is read.
        while heights(&lines) < 3 && started.elapsed() < READ_WAIT {
            std::thread::sleep(Duration::from_millis(20));
            fx.settle();
            lines = guides(&mut fx, surface);
        }
        assert_eq!(heights(&lines), 3, "{mode:?} {contrast:?}: the baseline, the x-height and the cap-height show: {lines:?}");
        // A surface halfway between black and white leaves no colour more than this.
        let most = contrast_ratio(Rgba::BLACK, surface).max(contrast_ratio(Rgba::WHITE, surface));
        for (_, colour) in lines {
            let ratio = contrast_ratio(colour, surface);
            assert!(ratio >= non_text_contrast_min(contrast).min(most), "{mode:?} {contrast:?}: {colour:?} on {surface:?} has {ratio}");
        }
    }
}

/// The switch in the sample bar fires the command, which a key or the menu can too.
#[test]
fn the_rtl_switch_is_a_command() {
    let (fonts, ledger) = (temp_folder("rtl-command"), temp_folder("rtl-command-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let on = || shared.borrow().as_ref().expect("open").view.rtl;
    let switch = fx.by_label("RTL").expect("the sample bar has the switch");
    fx.click(&switch).settle();
    run_fired(&mut fx, &shared);
    assert!(on(), "a click turns right to left on");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::RightToLeft, FireSource::Key);
    assert!(!on(), "and the command off again");
}

/// Where the icons painted in the end corner of `tile` lie, where its star sits.
fn star_corner_icons(fx: &mut Fixture, tile: Rect, rtl: bool) -> Vec<Rect> {
    let corner = if rtl { tile.with_max_x(tile.left() + 60.0) } else { tile.with_min_x(tile.right() - 60.0) };
    fx.frame_shapes()
        .into_iter()
        .filter_map(|shape| match &shape {
            craft::egui::Shape::Mesh(_) => Some(shape.visual_bounding_rect()),
            _ => None,
        })
        .filter(|bounds| bounds.is_finite() && corner.contains_rect(*bounds))
        .collect()
}

/// A family that needs attention says why on its row, in a word or two, and in full in its
/// description and tooltip; a family with nothing wrong says nothing of it.
#[test]
fn a_font_in_two_folders_says_on_its_row_that_it_has_duplicates_and_why() {
    let (fonts, ledger) = (temp_folder("problem-row"), temp_folder("problem-row-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let other = fonts.0.join("Other");
    std::fs::create_dir_all(&other).expect("the folder is made");
    std::fs::write(other.join("Hack-Regular.ttf"), HACK_REGULAR).expect("a copy is written");
    shared.borrow().as_ref().expect("open").service.rescan();
    let copies = |shared: &Shared| {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        let key = family(library, "Hack");
        library.snapshot.family(&key).map_or(0, |family| library.snapshot.family_copies(family))
    };
    settle_until(&mut fx, |_| copies(&shared) == 2);
    fx.settle();

    let words = LibraryWords::default();
    let word = words.problem_duplicates.as_str();
    let why = words.problem_duplicates_tip.text(2, "2").to_string();
    let read = |fx: &Fixture, family: &str| {
        let (tile, tree) = (family_tile(fx, family), fx.tree());
        let text = |text: Option<&str>| text.map(str::to_owned).unwrap_or_default();
        (text(tree.name_of(tile.node)), text(tree.description_of(tile.node)))
    };
    assert!(fx.texts().iter().any(|painted| painted.text == word), "the row names the problem: {:?}", seen(&fx));
    let (name, description) = read(&fx, "Hack");
    assert!(name.contains(word) && !name.contains(&why), "the name has the word alone: {name}");
    assert_eq!(description, why, "the description says why");
    let (name, description) = read(&fx, "Ubuntu");
    assert!(!name.contains(word) && description.is_empty(), "a family with nothing wrong names no problem: {name}, {description}");

    // The tooltip hangs under the row, also from a pointer near the row's top.
    fx.advance(1.0);
    let row = family_tile(&fx, "Hack").rect;
    let at = row.left_top() + vec2(60.0, 4.0);
    assert_eq!(tips_at(&mut fx, at), [why.as_str()], "the row under the pointer explains itself");
    let tip = tips(&fx)[0].1;
    assert!(tip.top() >= row.bottom() - 1.0 && tip.top() < row.bottom() + 24.0, "under the row {row:?}: {tip:?}");
}

#[test]
fn a_minus_word_leaves_a_family_out_plus_words_keep_either_and_a_mistyped_filter_says_it_is_text() {
    let (fonts, ledger) = (temp_folder("search-language"), temp_folder("search-language-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let search = |fx: &mut Fixture, text: &str| {
        shared.borrow_mut().as_mut().expect("open").search = text.to_owned();
        fx.settle();
        let mut listed = names(shared.borrow_mut().as_mut().expect("open"));
        listed.sort();
        listed
    };
    let noted = |fx: &Fixture| fx.texts().iter().any(|painted| painted.text.contains("iz:"));
    assert_eq!(search(&mut fx, "-hack"), ["Ubuntu"], "a minus word leaves out what it finds");
    assert_eq!(search(&mut fx, "+hack +ubuntu"), ["Hack", "Ubuntu"], "plus words keep what either finds");
    assert_eq!(search(&mut fx, "ubuntu -hack"), ["Ubuntu"]);
    assert!(!noted(&fx), "a search without problems shows no note");
    assert!(search(&mut fx, "iz:active").is_empty(), "a filter name with a typo is searched as text");
    assert!(noted(&fx), "and a note says so: {:?}", seen(&fx));

    let words = LibraryWords::default();
    let said =
        |fx: &Fixture, note: &craft::ui::runtime::env::WordTemplate| on_screen(fx, note.fill(&[("filter", "is"), ("value", "sparkly")]).as_ref());
    assert!(search(&mut fx, "is:sparkly").is_empty());
    assert!(said(&fx, &words.search_unknown_value), "a value the filter doesn't know finds nothing: {:?}", seen(&fx));
    for ignored in ["-is:sparkly", "+is:sparkly"] {
        assert_eq!(search(&mut fx, ignored), ["Hack", "Ubuntu"], "{ignored} leaves nothing out");
        assert!(said(&fx, &words.search_ignored_value), "and the note says it is ignored: {:?}", seen(&fx));
    }
}

#[test]
fn save_search_is_off_with_the_reason_for_a_search_a_smart_filter_can_t_hold() {
    let (fonts, ledger) = (temp_folder("save-search"), temp_folder("save-search-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let mut state = |search: &str| {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.search = search.to_owned();
        commands.update(library, &words);
        commands.states().get(&LibraryCommand::SaveSearch.into()).cloned().expect("Save Search has a state")
    };
    assert!(state("hack -is:variable").is_enabled());
    let refused = |why: &craft::ui::runtime::env::Label| CommandState::new().enabled(false).hint(why.as_str());
    for search in ["in:posters", "hack +ubuntu", "-is:sparkly"] {
        assert_eq!(state(search), refused(&words.smart_search_unsupported), "{search:?} can't be saved, and the command says why");
    }
    for search in ["", " ", "-", "- +", "is:", "\"\"", "\u{200F}"] {
        assert_eq!(state(search), refused(&words.smart_search_needed), "{search:?} asks for nothing yet");
    }

    // A run that comes round the command's state opens no filter without rules.
    shared.borrow_mut().as_mut().expect("open").search = "in:posters".to_owned();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::SaveSearch, FireSource::Menu);
    fx.settle();
    assert!(!on_screen(&fx, words.smart_title_new.as_str()), "no filter opens: {:?}", seen(&fx));
}

#[test]
fn a_tile_whose_sample_runs_past_its_lines_sets_it_smaller_so_every_word_shows() {
    let (fonts, ledger) = (temp_folder("tile-fit"), temp_folder("tile-fit-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let text = "Sphinx of black quartz, judge my vow. Pack my box with five dozen liquor jugs.";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.layout = crate::prefs::Layout::Tiles;
        library.view.sample = text.to_owned();
        library.view.size = 28.0;
    }
    fx.settle();
    fx.settle();
    // Each tile's sample: its size, and how far its last line runs past the room it is shown in.
    let list = fx.by_label("Font families").expect("the families show").rect;
    let tiles: Vec<(f32, f32)> = fx
        .frame_clipped_shapes()
        .into_iter()
        .filter_map(|(clip, shape)| match shape {
            craft::egui::Shape::Text(shown) if list.contains(clip.center()) && shown.galley.job.text == text => {
                let bottom = shown.galley.rows.last().map_or(0.0, |row| shown.pos.y + row.max_y());
                let size = shown.galley.job.sections.first().map_or(0.0, |section| section.format.font_id.size);
                Some((size, bottom - clip.bottom()))
            }
            _ => None,
        })
        .collect();
    assert!(!tiles.is_empty(), "the tiles show the whole sample: {:?}", seen(&fx));
    assert!(tiles.iter().all(|&(_, past)| past <= 0.5), "every line of every tile's sample is in view: {tiles:?}");
    assert!(tiles.iter().any(|&(size, _)| size < 28.0), "a sample that ran past its tile is set smaller: {tiles:?}");
    assert!(tiles.iter().any(|&(size, _)| size > 14.0), "a sample shrinks no more than it has to: {tiles:?}");
}

#[test]
fn blank_lines_after_a_sample_neither_shrink_it_nor_mark_it_as_cut() {
    let (fonts, ledger) = (temp_folder("tile-blank"), temp_folder("tile-blank-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    for blank in ["\n\n", "\n\n\n\n\n\n\n\n", "\n \n\t\n \n \n \n"] {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.view.layout = crate::prefs::Layout::Tiles;
            library.view.sample = format!("Hamburg{blank}");
            library.view.size = 28.0;
        }
        fx.settle();
        fx.settle();
        let list = fx.by_label("Font families").expect("the families show").rect;
        let shown: Vec<(String, f32)> = fx
            .frame_clipped_shapes()
            .into_iter()
            .filter_map(|(clip, shape)| match shape {
                craft::egui::Shape::Text(shown) if list.contains(clip.center()) && shown.galley.job.text.starts_with("Hamburg") => {
                    let size = shown.galley.job.sections.first().map_or(0.0, |section| section.format.font_id.size);
                    Some((shown.galley.job.text.clone(), size))
                }
                _ => None,
            })
            .collect();
        assert!(!shown.is_empty(), "the tiles show the sample: {:?}", seen(&fx));
        assert!(shown.iter().all(|(text, size)| !text.contains('…') && *size == 28.0), "after {blank:?}: {shown:?}");
    }
}

/// Text without spaces, as in Chinese, Japanese and Thai, is cut as text with spaces is.
#[test]
fn a_tile_whose_sample_never_fits_shows_as_much_of_it_as_fits_ended_with_an_ellipsis() {
    let (fonts, ledger) = (temp_folder("tile-cut"), temp_folder("tile-cut-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    shared.borrow_mut().as_mut().expect("open").view.layout = crate::prefs::Layout::Tiles;
    let (unbroken, words) = ("Hamburgefonstiv".repeat(20), "Hamburg efonstiv ".repeat(20));
    let one_space = format!("Ab {unbroken}");
    for size in [12.0, 13.0, 28.0] {
        // The characters each tile of `text` shows.
        let mut shown_of = |text: &str| -> Vec<usize> {
            {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                library.view.sample = text.to_owned();
                library.view.size = size;
            }
            fx.settle();
            fx.settle();
            let list = fx.by_label("Font families").expect("the families show").rect;
            fx.frame_clipped_shapes()
                .into_iter()
                .filter_map(|(clip, shape)| {
                    let craft::egui::Shape::Text(shown) = shape else { return None };
                    let set = &shown.galley.job;
                    // The tiles' captions are texts too, and "Hack" starts as the sample does.
                    if !list.contains(clip.center()) || !set.text.starts_with(&text[..8]) {
                        return None;
                    }
                    let kept = set.text.strip_suffix('…').unwrap_or_else(|| panic!("the cut is marked at {size}: {}", set.text));
                    assert!(text.starts_with(kept), "the start of the text shows: {kept}");
                    let bottom = shown.galley.rows.last().map_or(0.0, |row| shown.pos.y + row.max_y());
                    assert!(bottom <= clip.bottom() + 0.5, "every line is in view at {size}, the ellipsis with it: {kept}");
                    let points = set.sections.first().map_or(0.0, |section| section.format.font_id.size);
                    assert!(f64::from(points) >= *crate::prefs::SAMPLE_SIZES.start(), "no sample is set smaller than the smallest size: {points}");
                    Some(kept.chars().count())
                })
                .collect()
        };
        let (unbroken, words, one_space) = (shown_of(&unbroken), shown_of(&words), shown_of(&one_space));
        assert!(!unbroken.is_empty() && unbroken.len() == words.len() && words.len() == one_space.len(), "each tile shows its sample at {size}");
        for (kept, spaced) in unbroken.iter().zip(&words) {
            assert!(kept * 3 > *spaced, "about as much shows without spaces as with them at {size}: {kept}, {spaced}");
        }
        for (kept, spaced) in one_space.iter().zip(&words) {
            assert!(kept * 3 > *spaced, "one early space doesn't drop the rest at {size}: {kept}, {spaced}");
        }
    }
}

#[test]
fn the_online_fonts_are_searched_from_the_library_s_one_search_field() {
    let (fonts, ledger) = (temp_folder("one-search"), temp_folder("one-search-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let online =
        fx.by_label(LibraryWords::default().catalogue.as_str()).unwrap_or_else(|| panic!("the sidebar lists the online fonts: {:?}", seen(&fx)));
    fx.click(&online).settle();
    assert!(matches!(shared.borrow().as_ref().expect("open").place, Place::Catalogue { .. }), "the online fonts show");
    // The top bar, which the app shows over the body.
    let mut bar = Fixture::new({
        let shared = Rc::clone(&shared);
        move |ui| {
            if let Some(library) = shared.borrow_mut().as_mut() {
                super::topbar::show(ui, library);
            }
        }
    });
    bar.settle();
    let field = bar.by_label("Search").unwrap_or_else(|| panic!("the top bar has the search field: {:?}", seen(&bar)));
    assert!(!bar.tree().is_disabled_key(field.node), "it searches the online fonts");
    assert!(on_screen(&bar, "Search online fonts by name"), "its hint says what it searches: {:?}", seen(&bar));
    shared.borrow_mut().as_mut().expect("open").run(bar.ctx(), LibraryCommand::Find, FireSource::Key);
    bar.settle();
    bar.type_text("Hack");
    bar.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").search, "Hack", "Find puts the typing in it");
}

/// The window's top bar over the online fonts, with `library`'s one search field, and a font store
/// whose folder is under `store`.
fn online_window(library: &Shared, store: &TempFolder) -> Fixture {
    use crate::fonts::FontsView;
    use craft::font_manager::store::FakeStore;
    let fonts: Rc<RefCell<Option<FontsView>>> = Rc::default();
    library.borrow_mut().as_mut().expect("open").place = Place::Catalogue { source: None };
    let prefs = settings();
    let mut fx = Fixture::new({
        let (library, fonts) = (Rc::clone(library), Rc::clone(&fonts));
        move |ui| {
            if let (Some(library), Some(fonts)) = (library.borrow_mut().as_mut(), fonts.borrow_mut().as_mut()) {
                library.sync(true);
                super::topbar::show(ui, library);
                super::toolbar::over_bottom_bar(ui, &prefs, library, |library| library, |ui, library| view::show(ui, library, fonts));
            }
        }
    });
    fx.in_room(Room::Window);
    let env = FontEnv { os: craft::font_catalog::Os::Unix, root: store.0.join("system"), ..FontEnv::default() };
    let catalog = Arc::new(Catalog::new(env).with_font_service(false));
    catalog.rescan();
    let installer = FakeStore::new(store.0.join("store"), std::collections::HashMap::new()).with_index(crate::remote::tests::index());
    *fonts.borrow_mut() = Some(FontsView::over(fx.ctx(), catalog, Arc::new(installer)));
    fx.settle();
    fx
}

#[test]
fn find_pressed_among_the_online_fonts_goes_to_the_search_field_and_clear_search_empties_it() {
    let (fonts, ledger, store) = (temp_folder("online-find"), temp_folder("online-find-ledger"), temp_folder("online-find-store"));
    let (_window, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let mut fx = online_window(&shared, &store);
    let search = || shared.borrow().as_ref().expect("open").search.clone();
    // Like the library, the page opens on every font.
    assert!(on_screen(&fx, "Ubuntu") && on_screen(&fx, "Hack"), "every online font is listed: {:?}", seen(&fx));

    // The keyboard is in another field, the sample text's.
    let inside = fx.by_label("Sample text").unwrap_or_else(|| panic!("the window has its sample field: {:?}", seen(&fx)));
    fx.click(&inside).settle();
    fx.key(Key::F, Modifiers::COMMAND).settle();
    run_fired(&mut fx, &shared);
    fx.type_text("zzzz").settle();
    assert_eq!(search(), "zzzz", "Find moves the typing to the window's search field");
    assert!(!on_screen(&fx, "Ubuntu"), "no online font has the name: {:?}", seen(&fx));

    let clear = fx.by_label("Clear search and filters").unwrap_or_else(|| panic!("the page offers to clear: {:?}", seen(&fx)));
    fx.click(&clear).settle();
    run_fired(&mut fx, &shared);
    fx.settle();
    assert_eq!(search(), "", "the window's search field is empty");
    assert!(on_screen(&fx, "Ubuntu") && on_screen(&fx, "Hack"), "every online font is listed: {:?}", seen(&fx));

    // From a font's card too, once the details its click opens are closed.
    let card = fx.by_role(Role::LIST_ITEM).into_iter().find(|card| fx.tree().name_of(card.node).is_some_and(|name| name.starts_with("Hack")));
    let card = card.unwrap_or_else(|| panic!("Hack has a card: {:?}", seen(&fx)));
    fx.click_at(card.rect.left_top() + vec2(4.0, 4.0)).settle();
    fx.key(Key::Escape, Modifiers::NONE).settle();
    fx.key(Key::F, Modifiers::COMMAND).settle();
    run_fired(&mut fx, &shared);
    fx.type_text("ubuntu").settle();
    assert_eq!(search(), "ubuntu", "Find works from a card");
}

/// The online fonts and the library are one place to work in: the sample text, whether typed or picked from the Samples
/// menu, and the filters of the one are the other's.
#[test]
fn the_online_fonts_and_the_library_share_the_sample_text_and_the_filters() {
    let (fonts, ledger, store) = (temp_folder("online-shared"), temp_folder("online-shared-ledger"), temp_folder("online-shared-store"));
    let (mut window, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let system = store.0.join("system/usr/share/fonts");
    std::fs::create_dir_all(&system).expect("the system's folder is made");
    std::fs::write(system.join("Ubuntu-Light.ttf"), epaint_default_fonts::UBUNTU_LIGHT).expect("Ubuntu is installed");
    let mut fx = online_window(&shared, &store);
    let sample = || shared.borrow().as_ref().expect("open").view.sample.clone();
    let place = |place: Place| shared.borrow_mut().as_mut().expect("open").place = place;

    let field = fx.by_label("Sample text").unwrap_or_else(|| panic!("the sample bar shows: {:?}", seen(&fx)));
    fx.click(&field).settle();
    fx.type_text("Typed online").settle();
    assert_eq!(sample(), "Typed online");
    let drawn = |fx: &Fixture, text: &str| fx.texts().iter().filter(|painted| painted.text == text).count();
    assert!(drawn(&fx, "Typed online") >= 2, "the field and Ubuntu's card show it: {:?}", seen(&fx));
    place(Place::Library(View::All));
    window.settle();
    assert!(drawn(&window, "Typed online") >= 2, "the library's rows show it too: {:?}", seen(&window));

    // A set of characters picked in the library is the online fonts' sample, as it stands.
    pick_sample(&mut window, None, LibraryWords::default().numerals_punctuation.as_str());
    let picked = sample();
    assert_eq!(picked, super::samples::NUMERALS);
    place(Place::Catalogue { source: None });
    fx.settle();
    assert!(drawn(&fx, &picked) >= 2, "Ubuntu's card shows it: {:?}", seen(&fx));
    assert_eq!(sample(), picked, "showing the online fonts changes nothing");

    // A filter ticked among the online fonts narrows both, and its chip takes it out of both.
    let mono = fx.by_label("Monospaced").unwrap_or_else(|| panic!("the filter column has the library's sections: {:?}", seen(&fx)));
    fx.click(&mono).settle();
    assert!(on_screen(&fx, "Hack") && !on_screen(&fx, "Ubuntu"), "the online fonts are filtered: {:?}", seen(&fx));
    place(Place::Library(View::All));
    window.settle();
    assert!(on_screen(&window, "Hack") && !on_screen(&window, "Ubuntu"), "so is the library: {:?}", seen(&window));
    place(Place::Catalogue { source: None });
    fx.settle();
    let clear = fx.by_label("Clear Filters").unwrap_or_else(|| panic!("the filters can be cleared: {:?}", seen(&fx)));
    fx.click(&clear).settle();
    assert!(!shared.borrow().as_ref().expect("open").view.filtered(), "the filters are cleared for both");
    assert!(on_screen(&fx, "Ubuntu"), "every online font is listed again: {:?}", seen(&fx));

    // The Clear Filters command does what the panel's own link does: it is on while the online fonts are narrowed,
    // takes out their filters, and leaves the library's own Source alone.
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let on = |commands: &mut Commands| {
        commands.update(shared.borrow().as_ref().expect("open"), &words);
        commands.states().get(&LibraryCommand::ClearFilters.into()).is_some_and(CommandState::is_enabled)
    };
    assert!(!on(&mut commands), "nothing narrows the online fonts");
    let mono = fx.by_label("Monospaced").unwrap_or_else(|| panic!("the filter column has the library's sections: {:?}", seen(&fx)));
    fx.click(&mono).settle();
    shared.borrow_mut().as_mut().expect("open").view.filters.sources = vec![crate::prefs::SOURCE_SYSTEM.to_owned()];
    fx.settle();
    assert!(!on_screen(&fx, "Ubuntu"), "the online fonts are filtered: {:?}", seen(&fx));
    assert!(on(&mut commands), "the command is on while a filter narrows the online fonts");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ClearFilters, FireSource::Menu);
    fx.settle();
    assert!(on_screen(&fx, "Ubuntu"), "every online font is listed again: {:?}", seen(&fx));
    let kept = shared.borrow().as_ref().expect("open").view.filters.clone();
    assert!(kept.properties.is_empty() && kept.sources == [crate::prefs::SOURCE_SYSTEM], "the library's Source stays: {kept:?}");
    assert!(!on(&mut commands), "nothing is left to clear among the online fonts");
}

#[test]
fn the_online_fonts_say_they_are_searched_by_name_while_the_search_uses_the_library_s_language() {
    let (fonts, ledger, store) = (temp_folder("online-note"), temp_folder("online-note-ledger"), temp_folder("online-note-store"));
    let (_window, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let mut fx = online_window(&shared, &store);
    let note = LibraryWords::default().search_online_formulas.as_str().to_owned();
    for (search, noted) in [
        ("-arial", true),
        ("noto +sans", true),
        ("=hack", true),
        ("\"noto sans\"", true),
        ("is:variable", true),
        ("is:", true),
        ("noto sans", false),
        ("bebas-neue", false),
        ("foo:bar", false),
        ("-", false),
        ("", false),
    ] {
        shared.borrow_mut().as_mut().expect("open").search = search.to_owned();
        fx.settle();
        assert_eq!(on_screen(&fx, &note), noted, "{search}: {:?}", seen(&fx));
    }
}

/// The text `text` painted inside the control or group named `name`.
fn text_in(fx: &Fixture, name: &str, text: &str) -> Option<Rect> {
    let tree = fx.tree();
    let named: Vec<Rect> = tree.keys().into_iter().filter(|&key| tree.name_of(key) == Some(name)).filter_map(|key| tree.bounds_of(key)).collect();
    let inside = |rect: Rect| named.iter().any(|named| named.expand(1.0).contains_rect(rect));
    fx.texts().iter().find(|painted| painted.text == text && inside(painted.rect)).map(|painted| painted.rect)
}

/// Presses the text `text` of the control or group named `name`, frame by frame, as a list of
/// styles can open for one frame alone, and checks that no list paints `text` once more.
fn press_opens_no_list(fx: &mut Fixture, place: &str, name: &str, text: &str) {
    let count = |fx: &Fixture| fx.texts().iter().filter(|painted| painted.text == text).count();
    let at = text_in(fx, name, text).unwrap_or_else(|| panic!("{place} shows the style {text} by the name {name}: {:?}", seen(fx))).center();
    fx.frame(vec![pointer::moved(at)]);
    let before = count(fx);
    for events in [vec![pointer::press(at)], vec![], vec![pointer::release(at)], vec![]] {
        fx.frame(events);
        assert_eq!(count(fx), before, "{place}: a press on the style opens no list of styles: {:?}", seen(fx));
    }
    let select = fx.by_role(Role::COMBO_BOX).into_iter().any(|select| fx.tree().name_of(select.node) == Some(name));
    assert!(!select, "{place}: there is no select to open");
    fx.frame(vec![pointer::moved(craft::egui::pos2(1.0, 1.0))]).settle();
}

#[test]
fn a_family_of_one_style_shows_its_style_by_name_with_no_list_to_open_in_every_tab_and_the_comparison() {
    let (fonts, ledger) = (temp_folder("one-style"), temp_folder("one-style-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let both = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let (hack, ubuntu) = (family(library, "Hack"), family(library, "Ubuntu"));
        library.selection = Selection::single(hack.clone());
        vec![hack, ubuntu]
    };
    for tab in [DetailsTab::Glyphs, DetailsTab::Features, DetailsTab::Test, DetailsTab::Print] {
        prefs.lock().update(|prefs| prefs.details.tab = tab);
        fx.settle();
        settle_until(&mut fx, |fx| text_in(fx, "Style", "Regular").is_some());
        press_opens_no_list(&mut fx, &format!("the {tab:?} tab"), "Style", "Regular");
    }
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.menu_target = Some(Target::Families(both));
        library.run(fx.ctx(), LibraryCommand::CompareFamilies, FireSource::Menu);
        library.run(fx.ctx(), LibraryCommand::ShowComparison, FireSource::Menu);
        // Hack leads already, so the press, which picks its tile, changes nothing in the pane.
        library.compare.selection = library.selection.clone();
    }
    fx.room(vec2(1600.0, 900.0)).settle();
    settle_until(&mut fx, |fx| text_in(fx, "Style of Hack", "Regular").is_some());
    press_opens_no_list(&mut fx, "the comparison", "Style of Hack", "Regular");
}

#[test]
fn a_press_on_the_print_tab_s_paragraph_count_opens_no_list_while_the_running_text_is_off() {
    let (fonts, ledger) = (temp_folder("print-off"), temp_folder("print-off-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.details.tab = DetailsTab::Print;
        prefs.print.sheet.running = false;
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.room(vec2(1280.0, 1800.0)).settle();
    settle_until(&mut fx, |fx| fx.by_label("Paragraphs").is_some());
    let at = fx.by_label("Paragraphs").expect("the count shows").rect.center();
    assert!(on_screen(&fx, "3 paragraphs"), "the count still reads: {:?}", seen(&fx));
    for events in [vec![pointer::moved(at)], vec![pointer::press(at)], vec![], vec![pointer::release(at)], vec![]] {
        fx.frame(events);
        assert!(!fx.texts().iter().any(|painted| painted.text == "1 paragraph"), "no list opens: {:?}", seen(&fx));
    }
}

/// Whether the keys are in the details pane.
fn keys_in_pane(fx: &Fixture) -> bool {
    craft::ui::runtime::focus::focus_in_scope(fx.ctx(), layout::details_pane_id()) == Some(true)
}

#[test]
fn next_family_leaves_the_keys_in_the_pane_when_the_next_one_lacks_the_control_they_were_on() {
    let (fonts, ledger) = (temp_folder("style-keys"), temp_folder("style-keys-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Print);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
    }
    fx.room(vec2(1280.0, 1800.0));
    widen_details(&mut fx, &shared);
    let style = |fx: &Fixture| fx.by_role(Role::COMBO_BOX).into_iter().find(|select| fx.tree().name_of(select.node) == Some("Style"));
    settle_until(&mut fx, |fx| style(fx).is_some());
    let select = style(&fx).expect("a family of several styles has a select of them");
    fx.access(craft::ui::testing::focus::AccessActionKind::Focus, &select).settle();
    assert!(keys_in_pane(&fx), "the select has the keys");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::NextFamily, FireSource::Key);
    fx.settle();
    assert!(style(&fx).is_none(), "the next family has one style, and no select");
    assert!(keys_in_pane(&fx), "the pane keeps the keys: {:?}", focused_name(&fx));
}

/// The Style select of the details pane's preview tabs, which only a family of several styles has.
fn style_select(fx: &Fixture) -> Option<craft::ui::testing::Target> {
    fx.by_role(Role::COMBO_BOX).into_iter().find(|select| fx.tree().name_of(select.node) == Some("Style"))
}

/// Puts the keys on the Style select of the details pane, once it shows.
fn focus_style_select(fx: &mut Fixture) {
    settle_until(fx, |fx| style_select(fx).is_some());
    let select = style_select(fx).expect("a family of several styles has a select of them");
    fx.access(craft::ui::testing::focus::AccessActionKind::Focus, &select).settle();
    assert!(keys_in_pane(fx), "the select has the keys");
}

#[test]
fn the_pane_keeps_the_keys_when_it_is_measured_before_it_turns_to_a_family_without_their_control() {
    for to_comparison in [true, false] {
        let name = format!("keys-measured-{to_comparison}");
        let (fonts, ledger) = (temp_folder(&name), temp_folder(&format!("{name}-ledger")));
        std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Print);
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = family(library, "Hack");
            library.add_to_comparison(vec![hack.clone()]);
            library.compare.selection = Selection::single(hack);
            library.selection = Selection::single(family(library, "Slider Test"));
        }
        fx.room(vec2(1280.0, 1800.0));
        widen_details(&mut fx, &shared);
        focus_style_select(&mut fx);
        let command = if to_comparison {
            // The pane goes back beside the members, so its room changes.
            LibraryCommand::ShowComparison
        } else {
            // The pane's content changes in the frame before.
            prefs.lock().update(|prefs| prefs.print.sheet.running = !prefs.print.sheet.running);
            fx.frame(Vec::new());
            LibraryCommand::NextFamily
        };
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Key);
        fx.settle();
        assert!(fx.by_label("Details").is_some() && style_select(&fx).is_none(), "{command:?}: the family has one style, and no select");
        assert!(keys_in_pane(&fx), "{command:?}: the pane keeps the keys: {:?}", focused_name(&fx));
    }
}

#[test]
fn the_pane_keeps_the_keys_when_its_family_loses_all_styles_but_one() {
    let (fonts, ledger) = (temp_folder("style-lost"), temp_folder("style-lost-ledger"));
    let oblique = fonts.0.join("Hack-Oblique.ttf");
    std::fs::write(&oblique, reweighed(HACK_REGULAR, "Regular", "Oblique", 700)).expect("a font is written");
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Print);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let hack = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.selection = Selection::single(hack.clone());
        hack
    };
    let styles = |library: &Library| library.snapshot.family(&hack).map_or(0, |family| library.snapshot.faces_of(family).len());
    assert_eq!(styles(shared.borrow().as_ref().expect("open")), 2, "the two files are styles of one family");
    fx.room(vec2(1280.0, 1800.0));
    focus_style_select(&mut fx);
    std::fs::remove_file(&oblique).expect("the font is deleted");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Rescan, FireSource::Key);
    settle_library_until(&mut fx, &shared, |library| styles(library) == 1);
    assert!(fx.by_label("Details").is_some() && style_select(&fx).is_none(), "the family has one style left, and no select");
    assert!(keys_in_pane(&fx), "the pane keeps the keys: {:?}", focused_name(&fx));
}

#[test]
fn a_family_switched_off_from_the_pane_in_the_active_view_leaves_the_keys_on_the_families() {
    let (fonts, ledger) = (temp_folder("active-keys"), temp_folder("active-keys-ledger"));
    std::fs::write(fonts.0.join("Zed.ttf"), named("Zed")).expect("a third font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let (hack, others) = (family(library, "Hack"), ["Ubuntu", "Zed"].map(|name| family(library, name)));
        library.change_activation(&Target::Families([vec![hack.clone()], others.to_vec()].concat()), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        library.place = Place::Library(View::Active);
        library.selection = Selection::single(hack);
    }
    fx.room(vec2(1280.0, 720.0)).settle();
    shared.borrow_mut().as_mut().expect("open").open_details();
    fx.settle();
    assert!(keys_in_pane(&fx), "Enter takes the keys to the family's switch");
    fx.key(Key::Space, Modifiers::NONE).settle();
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    settle_until(&mut fx, |fx| fx.by_label("Details").is_none());
    assert!(fx.by_label("Details").is_none(), "the family left the view, and its pane went with it");
    assert!(fx.focused_stop().is_some_and(|(id, _)| id == view::families_id()), "the families have the keys: {:?}", focused_name(&fx));
    fx.key(Key::ArrowDown, Modifiers::NONE).settle();
    assert!(shared.borrow().as_ref().expect("open").selection_lead().is_some(), "and Down picks one of the two left: {:?}", seen(&fx));
}

#[test]
fn a_window_too_narrow_for_the_pane_takes_its_keys_to_the_list_and_leaves_nothing_to_close() {
    for page in [false, true] {
        let name = format!("close-narrow-{page}");
        let (fonts, ledger) = (temp_folder(&name), temp_folder(&format!("{name}-ledger")));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        fx.room(vec2(1280.0, 720.0)).settle();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = family(library, "Hack");
            library.add_to_comparison(vec![hack.clone()]);
            library.selection = Selection::single(hack.clone());
            library.compare.selection = Selection::single(hack);
            if page {
                library.show_comparison();
            }
            library.open_details();
        }
        fx.settle();
        assert!(keys_in_pane(&fx), "page {page}: the pane has the keys");
        fx.room(vec2(420.0, 720.0)).settle();
        assert!(fx.by_label("Details").is_none(), "page {page}: no room for the pane");
        let list = if page { compare::members_id() } else { view::families_id() };
        assert!(fx.focused_stop().is_some_and(|(id, _)| id == list), "page {page}: the list has the keys: {:?}", focused_name(&fx));

        let tab = |shared: &Shared| shared.borrow().as_ref().expect("open").settings.lock().get().details.tab;
        let before = tab(&shared);
        let mut commands = Commands::default();
        commands.update(shared.borrow().as_ref().expect("open"), &LibraryWords::default());
        for command in [LibraryCommand::NextDetailsTab, LibraryCommand::PreviousDetailsTab, LibraryCommand::CloseDetails] {
            let on = commands.states().get(&command.into()).is_some_and(CommandState::is_enabled);
            assert!(!on, "page {page}: {command:?} has no pane to act on");
        }
        for command in [LibraryCommand::NextDetailsTab, LibraryCommand::CloseDetails] {
            shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
            fx.settle();
        }
        assert_eq!(tab(&shared), before, "page {page}: the tab stays");
        fx.room(vec2(1280.0, 720.0)).settle();
        assert!(fx.by_label("Details").is_some(), "page {page}: the pane is back with its room");
    }
}

#[test]
fn widen_pressed_by_key_keeps_the_keys_on_the_button_that_folds_back() {
    let (fonts, ledger) = (temp_folder("widen-key"), temp_folder("widen-key-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let (_, second) = first_two(&shared);
    shared.borrow_mut().as_mut().expect("open").selection = Selection::single(second);
    fx.room(vec2(1280.0, 720.0)).settle();
    let widen = fx.by_label("Widen").expect("the header offers Widen");
    fx.access(craft::ui::testing::focus::AccessActionKind::Focus, &widen).settle();
    assert_eq!(focused_name(&fx).as_deref(), Some("Widen"));
    fx.key(Key::Enter, Modifiers::NONE).settle();
    let fired = frame::take_output(fx.ctx()).fired;
    // Where the keys are after the press and after each frame of the widened pane.
    let place = |fx: &Fixture| (focused_name(fx), fx.focused_stop(), keys_in_pane(fx));
    let mut places = vec![place(&fx)];
    for fired in fired.iter().filter_map(|fired| Some((LibraryCommand::from_ref(&fired.command)?, fired.source))) {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), fired.0, fired.1);
    }
    for _ in 0..6 {
        fx.frame(Vec::new());
        places.push(place(&fx));
    }
    fx.settle();
    assert!(shared.borrow().as_ref().expect("open").widened(), "the key widens the pane");
    assert_eq!(focused_name(&fx).as_deref(), Some("Back to list"), "a second press folds it back: {places:?}");
}

#[test]
fn a_button_of_the_widened_pane_keeps_the_keys_as_the_sidebar_beside_it_goes_and_comes_back() {
    let (fonts, ledger) = (temp_folder("sidebar-keys"), temp_folder("sidebar-keys-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let (first, _) = first_two(&shared);
    shared.borrow_mut().as_mut().expect("open").selection = Selection::single(first);
    fx.room(vec2(1280.0, 720.0));
    widen_details(&mut fx, &shared);
    let back = fx.by_label("Back to list").expect("the widened header offers it");
    fx.access(craft::ui::testing::focus::AccessActionKind::Focus, &back).settle();
    assert_eq!(focused_name(&fx).as_deref(), Some("Back to list"));
    for sidebar in [false, true] {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ToggleSidebar, FireSource::Key);
        fx.settle();
        assert_eq!(fx.by_label("Library sidebar").is_some(), sidebar, "the sidebar goes, then comes back");
        assert_eq!(focused_name(&fx).as_deref(), Some("Back to list"), "with the sidebar shown: {sidebar}");
    }
}

#[test]
fn clear_comparison_pressed_by_key_in_the_pane_gives_the_keys_to_the_families() {
    let (fonts, ledger) = (temp_folder("clear-key"), temp_folder("clear-key-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.room(vec2(1280.0, 720.0)).settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.start_comparing(vec![hack]);
    }
    fx.settle();
    let clear = fx.by_label("Clear Comparison").unwrap_or_else(|| panic!("the sheet offers it: {:?}", seen(&fx)));
    fx.access(craft::ui::testing::focus::AccessActionKind::Focus, &clear).settle();
    assert!(keys_in_pane(&fx), "the button has the keys");
    fx.key(Key::Enter, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    assert!(shared.borrow().as_ref().expect("open").compare.members().is_empty(), "the key empties the comparison");
    assert!(fx.focused_stop().is_some_and(|(id, _)| id == view::families_id()), "the families have the keys: {:?}", focused_name(&fx));
}

#[test]
fn reset_to_defaults_pressed_by_key_leaves_the_keys_in_the_pane() {
    let (fonts, ledger) = (temp_folder("reset-key"), temp_folder("reset-key-ledger"));
    std::fs::write(fonts.0.join("SliderTest-Variable.ttf"), include_bytes!("testdata/SliderTest-Variable.ttf")).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Slider Test"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Variable);
    }
    fx.room(vec2(1280.0, 1800.0));
    widen_details(&mut fx, &shared);
    let weight = |fx: &Fixture| fx.by_role(Role::SLIDER).into_iter().find(|slider| fx.tree().name_of(slider.node) == Some("Weight"));
    settle_until(&mut fx, |fx| weight(fx).is_some());
    let slider = weight(&fx).expect("the weight slider");
    fx.drag(&slider, vec2(slider.rect.width() / 2.0, 0.0)).settle();
    let reset = fx.by_label("Reset to defaults").expect("the CSS bar's reset");
    fx.access(craft::ui::testing::focus::AccessActionKind::Focus, &reset).settle();
    assert!(keys_in_pane(&fx), "the button has the keys");
    fx.key(Key::Enter, Modifiers::NONE).settle();
    assert!(on_screen(&fx, "font-variation-settings: normal;"), "the key resets the axes: {:?}", seen(&fx));
    assert!(keys_in_pane(&fx), "the pane keeps the keys: {:?}", focused_name(&fx));
}

#[test]
fn counts_and_filters_that_changed_while_the_online_fonts_showed_are_announced_back_in_the_library() {
    let (fonts, ledger) = (temp_folder("late-counts"), temp_folder("late-counts-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.room(vec2(1280.0, 720.0)).settle();
    shared.borrow_mut().as_mut().expect("open").place = Place::Catalogue { source: None };
    // What was said before is said again only once it has faded.
    fx.settle().advance(60.0).settle();
    frame::take_output(fx.ctx());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.view.filters.status = crate::prefs::ShowFonts::Inactive;
        library.place = Place::Library(View::All);
    }
    fx.settle();
    let heard = frame::take_output(fx.ctx()).announcements;
    assert!(heard.iter().any(|text| text.contains("1 selected")), "the status bar's counts: {heard:?}");
    assert!(heard.iter().any(|text| text == "2 families shown"), "what the filter shows: {heard:?}");
}

#[test]
fn blank_lines_after_the_text_leave_the_features_tab_s_samples_where_they_are() {
    let (fonts, ledger) = (temp_folder("tab-blank"), temp_folder("tab-blank-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Ubuntu"));
        library.settings.lock().update(|prefs| {
            prefs.details.tab = DetailsTab::Features;
            prefs.features.sample = FeatureSample::Text;
        });
    }
    fx.room(vec2(1280.0, 1800.0));
    widen_details(&mut fx, &shared);
    settle_until(&mut fx, |fx| fx.by_label("Use Fractions").is_some());
    let tops = |fx: &mut Fixture, text: &str| -> Vec<f32> {
        shared.borrow_mut().as_mut().expect("open").view.sample = text.to_owned();
        fx.settle();
        fx.settle();
        let pane = fx.by_label("Details").expect("the pane shows").rect;
        let samples = fx.texts().iter().filter(|painted| painted.text.trim_end() == "Hamburg" && pane.contains(painted.rect.center()));
        let mut tops: Vec<f32> = samples.map(|painted| painted.rect.top()).collect();
        tops.sort_by(f32::total_cmp);
        tops
    };
    let plain = tops(&mut fx, "Hamburg");
    assert!(!plain.is_empty(), "the tab shows the text: {:?}", seen(&fx));
    for blank in ["\n\n", "\n \n\t\n"] {
        let after = tops(&mut fx, &format!("Hamburg{blank}"));
        let same = after.len() == plain.len() && after.iter().zip(&plain).all(|(a, b)| (a - b).abs() < 0.5);
        assert!(same, "after {blank:?}: {after:?}, not {plain:?}");
    }
}

#[test]
fn the_note_under_the_status_counts_stays_while_a_search_leaves_out_the_installed_fonts() {
    let (fonts, ledger, system) = (temp_folder("status-rest"), temp_folder("status-rest-ledger"), temp_folder("status-rest-system"));
    let installed = system.0.join("SliderTest-Variable.ttf");
    std::fs::write(&installed, include_bytes!("testdata/SliderTest-Variable.ttf")).expect("an installed font is written");
    let (mut fx, shared) = open_library_over(&fonts, &ledger, &Arc::new(Fake::default()), vec![installed]);
    let note = LibraryWords::default().status_rest.as_str().to_owned();
    settle_until(&mut fx, |fx| on_screen(fx, &note));
    shared.borrow_mut().as_mut().expect("open").search = "hack".to_owned();
    fx.settle();
    let counts = shared.borrow_mut().as_mut().expect("open").facet_counts().clone();
    let (any, active, inactive) = (counts.standing(Standing::Any), counts.standing(Standing::Active), counts.standing(Standing::Inactive));
    assert_eq!(any, active + inactive, "the search leaves only library fonts, so the counts add up");
    assert!(on_screen(&fx, &note), "the note stays, so the column doesn't move: {:?}", seen(&fx));
}

#[test]
fn the_note_under_the_status_counts_shows_in_the_views_that_hold_fonts_only_installed_on_the_computer() {
    let (fonts, ledger, system) = (temp_folder("status-views"), temp_folder("status-views-ledger"), temp_folder("status-views-system"));
    let (mut fx, shared, installed) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    let views = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        let mut collection = |name: &str, keys: &[FamilyKey]| {
            let id = library.marks.create_collection(name, 0).expect("the collection is made");
            library.marks.add_to_collection(id, &view::faces_of(&library.snapshot, keys)).expect("the fonts are collected");
            View::Collection(id)
        };
        let own = collection("Own", std::slice::from_ref(&hack));
        let mixed = collection("Mixed", &[hack, installed]);
        [
            (View::All, true),
            (View::Installed(None), true),
            (mixed, true),
            (own, false),
            (View::Folder(fonts.0.clone()), false),
            (View::Folders, false),
            (View::Recent, false),
            (View::Inactive, false),
        ]
    };
    let note = LibraryWords::default().status_rest.as_str().to_owned();
    for (view, holds) in views {
        shared.borrow_mut().as_mut().expect("open").place = Place::Library(view.clone());
        for search in ["", "hack"] {
            shared.borrow_mut().as_mut().expect("open").search = search.to_owned();
            fx.settle();
            fx.settle();
            assert_eq!(on_screen(&fx, &note), holds, "{view:?} searched for {search:?}: {:?}", seen(&fx));
        }
    }
}

#[test]
fn the_duplicates_page_keeps_its_buttons_in_place_while_the_copies_scroll_under_them() {
    let (fonts, ledger) = (temp_folder("duplicates-scroll"), temp_folder("duplicates-scroll-ledger"));
    // Enough copies to run past the window, few enough not to slow the tests beside it.
    let copies: Vec<PathBuf> = (0..12).map(|at| fonts.0.join(format!("Copy {at:02}")).join("Hack-Regular.ttf")).collect();
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    add_fonts(&mut fx, &shared, &copies, HACK_REGULAR);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let tick = || "Tick All but the Oldest Copy";
    let before = fx.by_label(tick()).unwrap_or_else(|| panic!("the page offers to tick: {:?}", seen(&fx))).rect;
    let first = copies[0].display().to_string();
    let row = |fx: &Fixture| fx.texts().iter().find(|painted| painted.text == first).map(|painted| painted.rect);
    let listed = row(&fx).unwrap_or_else(|| panic!("the first copy is listed: {:?}", seen(&fx)));
    fx.frame(vec![pointer::moved(listed.center()), pointer::wheel(-400.0)]).settle();
    let after = fx.by_label(tick()).unwrap_or_else(|| panic!("the buttons still show: {:?}", seen(&fx))).rect;
    assert_eq!(after, before, "the buttons stay where they were");
    assert!(row(&fx).is_none_or(|moved| moved.top() < listed.top()), "the copies scroll under them");
}

#[test]
fn nine_files_that_could_not_be_deleted_leave_the_duplicates_list_its_least_height_at_the_smallest_window() {
    let (fonts, ledger) = (temp_folder("duplicates-failed"), temp_folder("duplicates-failed-ledger"));
    let copies: Vec<PathBuf> =
        (0..20).map(|at| fonts.0.join(format!("A project folder with a rather long name {at:02}")).join("Hack-Regular.ttf")).collect();
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    add_fonts(&mut fx, &shared, &copies, HACK_REGULAR);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let tick = |fx: &Fixture| fx.by_label("Tick All but the Oldest Copy").unwrap_or_else(|| panic!("the page offers to tick: {:?}", seen(fx))).rect;
    let names = |text: &str, path: &PathBuf| text.starts_with(&path.display().to_string()) && text.contains("wasn't deleted");
    // The height the files not deleted show in, the list's last lines: a text is clipped to what the list shows of it.
    let list = |fx: &mut Fixture| {
        let shapes = fx.frame_clipped_shapes().into_iter();
        let line = |text: &str| copies.iter().any(|copy| names(text, copy));
        let shown =
            shapes.filter(|(clip, shape)| clip.is_positive() && matches!(shape, craft::egui::Shape::Text(text) if line(&text.galley.job.text)));
        shown.map(|(clip, _)| clip).reduce(Rect::union).map_or(0.0, |lines| lines.height())
    };

    // At the size the window opens at, the page fits: a wheel turn over the buttons moves nothing.
    fx.window(vec2(820.0, 600.0)).settle();
    let before = tick(&fx);
    fx.frame(vec![pointer::moved(before.center()), pointer::wheel(-200.0)]).settle();
    assert_eq!(tick(&fx), before, "only the list scrolls");

    // Nine files that are gone from the disk can't be deleted.
    let gone = copies[..9].to_vec();
    for path in &gone {
        std::fs::remove_file(path).expect("the file is removed");
    }
    tick_and_delete(&shared, &gone);
    settle_library_until(&mut fx, &shared, |library| library.duplicates.outcome.is_some());
    let failed = shared.borrow().as_ref().expect("open").duplicates.outcome.clone().expect("the page says how it went").failed;
    assert_eq!(failed.len(), 9, "none of the nine is deleted: {failed:?}");
    for size in [vec2(560.0, 400.0), vec2(820.0, 600.0)] {
        fx.window(size).settle();
        // In the smallest window the page scrolls to the whole list; then the list scrolls to its end.
        let over = tick(&fx);
        fx.frame(vec![pointer::moved(over.center()), pointer::wheel(-2000.0)]).settle();
        for step in 1..20_u8 {
            let at = craft::egui::pos2(over.left(), size.y * f32::from(step) / 20.0);
            // Turns of the wheel in quick succession all go to the view the first one was over.
            fx.advance(1.0);
            fx.frame(vec![pointer::moved(at), pointer::wheel(-5000.0)]).settle();
        }
        let height = list(&mut fx);
        // The gap over the first line may be in view too.
        assert!(height + 4.0 >= crate::settings::LEAST_LIST, "the list keeps its least height in a window of {size:?}: {height}");
    }
    assert!(on_screen(&fx, "Deleted 0 files. 9 files weren't deleted."), "the page says so beside the buttons: {:?}", seen(&fx));
    // Each is named at the list's end, from the last up.
    let at = craft::egui::pos2(tick(&fx).left(), 500.0);
    fx.advance(1.0);
    let mut missing: Vec<&PathBuf> = gone.iter().collect();
    for _ in 0..30 {
        missing.retain(|path| !seen(&fx).iter().any(|text| names(text, path)));
        if missing.is_empty() {
            break;
        }
        fx.frame(vec![pointer::moved(at), pointer::wheel(60.0)]).settle();
    }
    assert!(missing.is_empty(), "the list names each: {missing:?}, {:?}", seen(&fx));
}

#[test]
fn a_swatch_changed_in_the_colour_picker_recolours_every_mark_that_has_it_and_a_new_one_goes_to_its_mark() {
    use super::marks_ui::{Mark, SwatchPick, take_swatch};
    let (fonts, ledger) = (temp_folder("swatches"), temp_folder("swatches-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let id = shared.borrow_mut().as_mut().expect("open").marks.create_collection("Posters", 0).expect("the collection is made");
    fx.settle();
    let shown: Vec<craft::theme::Srgba> = super::marks_ui::palette(&prefs, fx.ctx()).into_iter().map(|(colour, _)| colour).collect();
    let seeded: Vec<String> = shown.iter().map(|colour| colour.to_hex()).collect();
    let seeded_ink = dot_inks(&mut fx, "Activate Posters");
    assert!(!seeded_ink.is_empty(), "the dot is painted");

    // Colour 1 changed: the collection that has it changes with it.
    assert!(take_swatch(&prefs, &shown, SwatchPick::Change(0), craft::theme::Srgba::rgb(1.0, 0.0, 0.0)).is_none());
    fx.settle();
    assert_eq!(prefs.lock().get().mark_colours.edited, swatch_table(&[(1, "#ff0000")]), "the swatch alone is the colour picked");
    let changed_ink = dot_inks(&mut fx, "Activate Posters");
    assert!(!changed_ink.is_empty() && changed_ink != seeded_ink, "the collection's dot takes the changed swatch");
    assert!(changed_ink.iter().all(|ink| ink.r() > ink.g() && ink.r() > ink.b()), "which is red: {changed_ink:?}");

    // The menu offers both under the row of swatches; New Colour… opens the colour picker for the collection.
    let (row, _) = sidebar_row(&fx, "Posters").unwrap_or_else(|| panic!("the collection is in the sidebar: {:?}", seen(&fx)));
    let at = row.center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let colour = menu_item(&fx, "Colour");
    fx.click(&colour).settle();
    assert!(fx.by_label("Change Colour 1…").is_some(), "the collection's swatch can be changed: {:?}", seen(&fx));
    let new = fx.by_label("New Colour…").unwrap_or_else(|| panic!("a new swatch can be made: {:?}", seen(&fx)));
    fx.click(&new).settle();
    fx.settle();
    let picking = shared.borrow().as_ref().expect("open").marks_ui.picking.as_ref().map(|picking| picking.pick);
    assert_eq!(picking, Some(SwatchPick::New(Mark::Collection(id))), "the colour picker is open for the collection");

    assert!(fx.by_label("Add to Swatches").is_none(), "the picker offers nothing the app doesn't answer: {:?}", seen(&fx));

    // OK in the picker: its colour, the collection's own red, is a new swatch the collection takes.
    let ok = fx.by_label("OK").unwrap_or_else(|| panic!("the picker has OK: {:?}", seen(&fx)));
    fx.click(&ok).settle();
    fx.settle();
    let added = seeded.len() + 1;
    assert_eq!(prefs.lock().get().mark_colours.edited, swatch_table(&[(1, "#ff0000"), (added, "#ff0000")]), "a swatch of the colour picked is added");
    assert_eq!(collection_colour(&shared, id), u8::try_from(seeded.len()).ok(), "the collection has the new swatch");
    // The menu's press showed the collection; away from it, its row has the fill it had.
    shared.borrow_mut().as_mut().expect("open").place = Place::Library(View::All);
    fx.settle();
    assert_eq!(dot_inks(&mut fx, "Activate Posters"), changed_ink, "and the dot shows it");
}

/// The least contrast of the inks of the dot named `name` against the fill of the sidebar row it is on.
fn dot_contrast(fx: &mut Fixture, name: &str, selected: bool) -> f64 {
    let inks = dot_inks(fx, name);
    assert!(!inks.is_empty(), "the dot is painted");
    let row = craft::ui::style::StyleCx::with_root(fx.ctx(), |cx| {
        let colors = &cx.tokens.color;
        if selected { craft::theme::over(colors.state.selected, colors.surface.chrome) } else { colors.surface.chrome }
    });
    inks.iter().map(|ink| craft::theme::contrast_ratio(craft::theme::Rgba([ink.r(), ink.g(), ink.b(), 255]), row)).fold(f64::INFINITY, f64::min)
}

/// Opens the Colour menu of the sidebar's row `name`.
fn open_colour_menu(fx: &mut Fixture, name: &str) {
    let (row, _) = sidebar_row(fx, name).unwrap_or_else(|| panic!("{name} is in the sidebar: {:?}", seen(fx)));
    let at = row.center();
    fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
    fx.frame(vec![pointer::secondary(at, false)]);
    fx.settle();
    let colour = menu_item(fx, "Colour");
    fx.click(&colour).settle();
}

/// The settings' table of the swatches `swatches`, each with its number in the Colour menu.
fn swatch_table(swatches: &[(usize, &str)]) -> BTreeMap<String, String> {
    swatches.iter().map(|(number, hex)| (number.to_string(), (*hex).to_owned())).collect()
}

/// [`swatch_table`] of the swatches from the first on.
fn swatches_from_first(swatches: &[&str]) -> BTreeMap<String, String> {
    swatch_table(&swatches.iter().enumerate().map(|(at, &hex)| (at + 1, hex)).collect::<Vec<_>>())
}

/// A library with the collection "Posters", which holds Hack and has colour `colour`, over the swatches `swatches`.
fn library_with_posters(
    fonts: &TempFolder,
    ledger: &TempFolder,
    swatches: &[&str],
    colour: u8,
) -> (Fixture, Shared, SharedSettings<Prefs>, craft_font_library::MarkId) {
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.mark_colours.edited = swatches_from_first(swatches));
    let (mut fx, shared) = open_library_with(fonts, ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    let id = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let id = library.marks.create_collection("Posters", colour).expect("the collection is made");
        library.marks.add_to_collection(id, &hack).expect("Hack is in it");
        id
    };
    fx.settle();
    (fx, shared, prefs, id)
}

#[test]
fn until_a_colour_is_edited_the_settings_hold_no_swatches_and_the_dots_follow_the_theme_from_dark_to_light() {
    use craft::theme::{Contrast, Mode};
    let (fonts, ledger) = (temp_folder("theme-swatches"), temp_folder("theme-swatches-ledger"));
    let (mut fx, _shared, prefs, _) = library_with_posters(&fonts, &ledger, &[], 0);
    fx.theme(Mode::Dark, Contrast::Standard).settle();
    let dark = dot_inks(&mut fx, "Activate Posters");
    fx.theme(Mode::Light, Contrast::Standard).settle();
    let light = dot_inks(&mut fx, "Activate Posters");
    assert_ne!(dark, light, "the dot takes the light theme's colour");
    assert!(dot_contrast(&mut fx, "Activate Posters", false) >= 3.0, "which reads on it");
    assert!(prefs.lock().get().mark_colours.edited.is_empty(), "showing the colours saves none");
}

#[test]
fn a_dot_in_a_colour_close_to_its_row_s_is_drawn_to_read_on_it_and_the_colour_stays_as_picked() {
    use craft::theme::{Contrast, Mode};
    let (fonts, ledger) = (temp_folder("faint-swatches"), temp_folder("faint-swatches-ledger"));
    let picked = ["#ffffff", "#000000", "#101418", "#f4f0e0", "#808080", "#3b82f6"];
    let (mut fx, shared, prefs, id) = library_with_posters(&fonts, &ledger, &picked, 0);
    for mode in [Mode::Light, Mode::Dark] {
        fx.theme(mode, Contrast::Standard).settle();
        for (at, hex) in picked.iter().enumerate() {
            shared.borrow_mut().as_mut().expect("open").marks.recolour_collection(id, at as u8).expect("the collection takes it");
            for selected in [false, true] {
                shared.borrow_mut().as_mut().expect("open").place = Place::Library(if selected { View::Collection(id) } else { View::All });
                fx.settle();
                let contrast = dot_contrast(&mut fx, "Activate Posters", selected);
                assert!(contrast >= 2.95, "{hex} in {mode:?}, selected {selected}: {contrast}");
            }
        }
    }
    assert_eq!(prefs.lock().get().mark_colours.edited, swatches_from_first(&picked), "the swatches stay as picked");
}

#[test]
fn a_dot_reads_on_the_sidebar_s_own_fill_at_rest_and_under_the_pointer_in_every_theme() {
    use craft::theme::{Contrast, Mode, Rgba, ThemeId, contrast_ratio, non_text_contrast_min, over};
    let (fonts, ledger) = (temp_folder("dot-fills"), temp_folder("dot-fills-ledger"));
    let picked = ["#ffffff", "#000000", "#808080"];
    let (mut fx, shared, _, id) = library_with_posters(&fonts, &ledger, &picked, 0);
    let mut low = Vec::new();
    for theme in ["craft.artcraft", "craft.breeze", "craft.soft", "craft.studio", "craft.adwaita", "craft.pro"] {
        fx.theme_id(ThemeId::parse(theme).expect("a theme id"));
        for (mode, contrast) in [Mode::Light, Mode::Dark].into_iter().flat_map(|mode| [(mode, Contrast::Standard), (mode, Contrast::High)]) {
            fx.theme(mode, contrast).settle();
            for (at, hex) in picked.iter().enumerate() {
                shared.borrow_mut().as_mut().expect("open").marks.recolour_collection(id, at as u8).expect("recoloured");
                for (selected, hovered) in [(false, false), (false, true), (true, false), (true, true)] {
                    shared.borrow_mut().as_mut().expect("open").place = Place::Library(if selected { View::Collection(id) } else { View::All });
                    fx.settle();
                    let row = sidebar_row(&fx, "Posters").expect("the row").0.rect;
                    let to = if hovered { row.center() } else { craft::egui::pos2(-10.0, -10.0) };
                    fx.frame(vec![pointer::moved(to)]);
                    fx.settle();
                    let ground = craft::ui::style::StyleCx::with_root(fx.ctx(), |cx| {
                        let colors = &cx.tokens.color;
                        match (selected, hovered) {
                            (false, false) => colors.surface.chrome,
                            (false, true) => over(colors.state.hover, colors.surface.chrome),
                            (true, false) => over(colors.state.selected, colors.surface.chrome),
                            (true, true) => over(colors.state.selected_hover, colors.surface.chrome),
                        }
                    });
                    let inks = dot_inks(&mut fx, "Activate Posters");
                    assert!(!inks.is_empty(), "the dot is painted");
                    let ratio = inks.iter().map(|ink| contrast_ratio(Rgba([ink.r(), ink.g(), ink.b(), 255]), ground)).fold(f64::INFINITY, f64::min);
                    if ratio < non_text_contrast_min(contrast) - 0.05 {
                        low.push(format!("{theme} {mode:?} {contrast:?} {hex} selected {selected} hovered {hovered}: {ratio:.2}"));
                    }
                }
            }
        }
    }
    assert!(low.is_empty(), "{low:#?}");
}

#[test]
fn an_edited_colour_leaves_the_others_following_the_theme() {
    use super::marks_ui::{SwatchPick, palette, take_swatch};
    use craft::theme::{Contrast, Mode, Srgba};
    let (fonts, ledger) = (temp_folder("one-edit"), temp_folder("one-edit-ledger"));
    let (mut fx, _shared, prefs, _) = library_with_posters(&fonts, &ledger, &[], 0);
    let shown = |fx: &Fixture| palette(&prefs, fx.ctx()).into_iter().map(|(colour, _)| colour).collect::<Vec<Srgba>>();
    fx.theme(Mode::Light, Contrast::Standard).settle();
    let light = shown(&fx);
    fx.theme(Mode::Dark, Contrast::Standard).settle();
    let dark = shown(&fx);
    assert_ne!(dark[1..], light[1..], "the themes differ");
    take_swatch(&prefs, &dark, SwatchPick::Change(0), Srgba::rgb(1.0, 0.0, 0.0));
    fx.theme(Mode::Light, Contrast::Standard).settle();
    let after = shown(&fx);
    assert_eq!(after[0].to_hex(), "#ff0000");
    assert_eq!(after[1..], light[1..], "the unedited colours are the light theme's");
}

#[test]
fn an_installed_dot_reads_on_the_sidebar_in_every_colour_and_in_none() {
    use craft::theme::{Contrast, Mode, Rgba, contrast_ratio};
    let (fonts, ledger, system) = (temp_folder("installed-fills"), temp_folder("installed-fills-ledger"), temp_folder("installed-fills-system"));
    let (mut fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &Arc::new(Fake::default()));
    let picked = ["#ffffff", "#000000", "#808080"];
    let id = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.settings.lock().update(|prefs| prefs.mark_colours.edited = swatches_from_first(&picked));
        let faces = view::faces_of(&library.snapshot, &[icons]);
        let id = library.marks.create_collection("Posters", 0).expect("made");
        library.marks.add_to_collection(id, &faces).expect("the installed font is in it");
        for face in faces {
            library.marks.toggle_favourite(face).expect("and a favourite");
        }
        id
    };
    for mode in [Mode::Light, Mode::Dark] {
        fx.theme(mode, Contrast::Standard).settle();
        for (at, colour) in picked.iter().enumerate() {
            shared.borrow_mut().as_mut().expect("open").marks.recolour_collection(id, at as u8).expect("recoloured");
            fx.settle();
            let sidebar = craft::ui::style::StyleCx::with_root(fx.ctx(), |cx| cx.tokens.color.surface.chrome);
            for name in ["Activate Posters", "Activate Favourites"] {
                let inks = dot_inks(&mut fx, name);
                assert!(!inks.is_empty(), "the dot is painted");
                let least = inks.iter().map(|ink| contrast_ratio(Rgba([ink.r(), ink.g(), ink.b(), 255]), sidebar)).fold(f64::INFINITY, f64::min);
                assert!(least >= 2.95, "{name}, {colour} in {mode:?}: {least}");
            }
        }
    }
}

#[test]
fn ok_in_the_colour_picker_without_a_change_leaves_the_colour_to_the_theme() {
    let (fonts, ledger) = (temp_folder("same-colour"), temp_folder("same-colour-ledger"));
    let (mut fx, shared, prefs, _) = library_with_posters(&fonts, &ledger, &[], 0);
    open_colour_menu(&mut fx, "Posters");
    let change = fx.by_label("Change Colour 1…").unwrap_or_else(|| panic!("the swatch can be changed: {:?}", seen(&fx)));
    fx.click(&change).settle();
    fx.settle();
    assert!(shared.borrow().as_ref().expect("open").marks_ui.picking.is_some(), "the picker is open");
    let ok = fx.by_label("OK").unwrap_or_else(|| panic!("the picker has OK: {:?}", seen(&fx)));
    fx.click(&ok).settle();
    fx.settle();
    assert!(shared.borrow().as_ref().expect("open").marks_ui.picking.is_none(), "it closed");
    assert!(prefs.lock().get().mark_colours.edited.is_empty(), "no colour is the user's own");
}

#[test]
fn two_windows_that_change_and_add_colours_keep_each_other_s() {
    use super::marks_ui::{SwatchPick, take_swatch};
    use craft::theme::Srgba;
    let folder = temp_folder("two-windows");
    let open = || SharedSettings::new(SettingsStore::<Prefs>::open_at(&folder.0).0);
    let (first, second) = (open(), open());
    let shown = [Srgba::rgb(0.5, 0.5, 0.5); 8];
    let new = SwatchPick::New(Mark::Collection(craft_font_library::MarkId(1)));
    let place = |request: Option<Request>| match request {
        Some(Request::Recolour(_, at)) => at,
        other => panic!("a new colour is given to its mark: {other:?}"),
    };
    take_swatch(&first, &shown, SwatchPick::Change(0), Srgba::rgb(1.0, 0.0, 0.0));
    take_swatch(&second, &shown, SwatchPick::Change(1), Srgba::rgb(0.0, 1.0, 0.0));
    assert_eq!(place(take_swatch(&first, &shown, new, Srgba::rgb(0.0, 0.0, 1.0))), 8);
    assert_eq!(place(take_swatch(&second, &shown, new, Srgba::rgb(1.0, 1.0, 0.0))), 9, "the place the other window took is left to it");
    let wanted = swatch_table(&[(1, "#ff0000"), (2, "#00ff00"), (9, "#0000ff"), (10, "#ffff00")]);
    assert_eq!(open().lock().get().mark_colours.edited, wanted);
}

#[test]
fn a_mark_that_takes_a_colour_another_window_added_shows_it_and_leaves_it_to_that_window() {
    use super::marks_ui::{SwatchPick, palette, swatch, take_swatch};
    use craft::theme::Srgba;
    let (fonts, ledger, folder) = (temp_folder("other-colour"), temp_folder("other-colour-ledger"), temp_folder("other-colour-settings"));
    let open = || SharedSettings::new(SettingsStore::<Prefs>::open_at(&folder.0).0);
    let (first, second) = (open(), open());
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), second.clone());
    let id = shared.borrow_mut().as_mut().expect("open").marks.create_collection("Posters", 0).expect("the collection is made");
    fx.settle();
    let shown = |settings: &SharedSettings<Prefs>, fx: &Fixture| -> Vec<Srgba> {
        palette(settings, fx.ctx()).into_iter().map(|(colour, _)| colour).collect()
    };
    let given = take_swatch(&first, &shown(&first, &fx), SwatchPick::New(Mark::Collection(id)), Srgba::rgb(1.0, 0.0, 0.0));
    let Some(Request::Recolour(_, at)) = given else { panic!("the first window gives its new colour to the collection: {given:?}") };

    // The second window's data takes the collection's colour in, as a save that merges the first one's does.
    shared.borrow_mut().as_mut().expect("open").marks.recolour_collection(id, at).expect("recoloured");
    fx.settle();
    let colours = palette(&second, fx.ctx());
    assert_eq!(swatch(&colours, at).map(|(place, _)| place), Some(usize::from(at)), "the colour has its own place there");
    assert_eq!(colours.get(usize::from(at)).map(|(colour, _)| colour.to_hex()).as_deref(), Some("#ff0000"), "and is the one picked");

    // The colour stays the first window's: a later save of the second one keeps what the first made of it.
    take_swatch(&first, &shown(&first, &fx), SwatchPick::Change(at), Srgba::rgb(0.0, 1.0, 0.0));
    assert!(first.lock().flush().is_ok(), "the first window saves");
    second.lock().update(|prefs| prefs.sidebar.show_tags = false);
    assert!(second.lock().flush().is_ok(), "the second window saves");
    let saved = open().lock().get().mark_colours.edited.clone();
    assert_eq!(saved, swatch_table(&[(usize::from(at) + 1, "#00ff00")]));
}

#[test]
fn a_new_colour_is_refused_while_the_settings_cannot_be_saved() {
    use super::marks_ui::{SwatchPick, take_swatch};
    use craft::theme::Srgba;
    let new = SwatchPick::New(Mark::Collection(craft_font_library::MarkId(1)));
    let red = Srgba::rgb(1.0, 0.0, 0.0);
    // Read only from the start, and from the save of the colour on, once a newer version has written the file.
    for newer_at_start in [true, false] {
        let folder = temp_folder("locked-colours");
        let newer = || std::fs::write(folder.0.join("config.toml"), "schema_version = 9999\n").expect("written");
        if newer_at_start {
            newer();
        }
        let prefs = SharedSettings::new(SettingsStore::<Prefs>::open_at(&folder.0).0);
        assert_eq!(prefs.lock().is_read_only(), newer_at_start, "a newer version's settings are read only");
        newer();
        assert!(take_swatch(&prefs, &[Srgba::rgb(0.5, 0.5, 0.5); 8], new, red).is_none(), "newer at start: {newer_at_start}");
        assert!(prefs.lock().is_read_only(), "the settings are read only");
        assert!(prefs.lock().get().mark_colours.edited.is_empty(), "and no swatch is added");
    }
}

#[test]
fn a_swatch_that_cannot_be_read_leaves_the_others_in_their_places() {
    let (fonts, ledger) = (temp_folder("damaged-swatch"), temp_folder("damaged-swatch-ledger"));
    let (mut fx, _shared, _, _) = library_with_posters(&fonts, &ledger, &["not a colour", "#d02020", "#20a020"], 1);
    let inks = dot_inks(&mut fx, "Activate Posters");
    assert!(!inks.is_empty() && inks.iter().all(|ink| ink.r() > ink.g()), "Colour 2 is the second swatch, red: {inks:?}");
    open_colour_menu(&mut fx, "Posters");
    assert!(colour_swatch(&fx, "Colour 3").is_some(), "every swatch has its tile, the unreadable one too");
}

#[test]
fn the_colour_menu_wraps_its_tiles_and_offers_no_new_colour_once_it_is_full() {
    let (fonts, ledger) = (temp_folder("many-swatches"), temp_folder("many-swatches-ledger"));
    let many: Vec<String> = (0..super::marks_ui::MOST_SWATCHES).map(|at| format!("#{:02x}8040", at % 256)).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let (mut fx, shared, prefs, _) = library_with_posters(&fonts, &ledger, &many, 0);
    open_colour_menu(&mut fx, "Posters");
    let (first, last) =
        (colour_swatch(&fx, "Colour 1").expect("the first tile"), colour_swatch(&fx, &format!("Colour {}", many.len())).expect("the last tile"));
    assert!(last.rect.top() > first.rect.bottom(), "the tiles run over several rows");
    assert!(last.rect.right() < first.rect.left() + 400.0, "which stay narrow: {:?}", last.rect);
    let new = fx.by_label("New Colour…").expect("the row is listed");
    assert!(fx.tree().is_disabled_key(new.node), "there is no room for one more");
    fx.click(&new).settle();
    assert!(shared.borrow().as_ref().expect("open").marks_ui.picking.is_none(), "no picker opens");
    assert_eq!(prefs.lock().get().mark_colours.edited, swatches_from_first(&many), "and no swatch changes");
}

#[test]
fn a_family_the_pane_was_closed_on_opens_it_again_once_another_family_was_selected() {
    let (fonts, ledger) = (temp_folder("closed-on"), temp_folder("closed-on-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.room(vec2(1280.0, 720.0)).settle();
    let select = |fx: &mut Fixture, name: &str| {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, name));
        }
        fx.settle();
        fx.settle();
    };
    select(&mut fx, "Hack");
    assert!(fx.by_label("Details").is_some(), "the pane shows the family");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::CloseDetails, FireSource::Menu);
    fx.settle();
    assert!(fx.by_label("Details").is_none(), "Close Details closes the pane");
    select(&mut fx, "Ubuntu");
    assert!(fx.by_label("Details").is_some(), "another family opens it again");
    select(&mut fx, "Hack");
    assert!(fx.by_label("Details").is_some(), "and so does the family it was closed on, once another one was selected");
}

/// Runs `command` as a menu does, and lets the window settle on it.
fn run_from_menu(fx: &mut Fixture, shared: &Shared, command: LibraryCommand) {
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
    fx.settle();
    fx.settle();
}

/// What can happen to the details pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneEvent {
    /// Show Details from its key, the menu bar or automation.
    ShowDetails,
    /// Enter on a family or a member.
    Enter,
    /// Show Details in Ubuntu's menu.
    FamilyMenu,
    /// The pane's close button.
    CloseDetails,
    /// Close Details' key.
    Escape,
    /// Compare mode, on or off.
    Compare,
    /// To the comparison's page, or back from it.
    ComparisonPage,
    /// To the online fonts, or back to the library.
    OnlineFonts,
    /// Hack or Ubuntu picked in the place shown, or nothing.
    Pick(Option<&'static str>),
}

const PANE_EVENTS: [PaneEvent; 11] = [
    PaneEvent::ShowDetails,
    PaneEvent::Enter,
    PaneEvent::FamilyMenu,
    PaneEvent::CloseDetails,
    PaneEvent::Escape,
    PaneEvent::Compare,
    PaneEvent::ComparisonPage,
    PaneEvent::OnlineFonts,
    PaneEvent::Pick(Some("Hack")),
    PaneEvent::Pick(Some("Ubuntu")),
    PaneEvent::Pick(None),
];

/// Where the keys are: on the list the place shows, in the details pane, or neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    List,
    Pane,
    Elsewhere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    Library,
    Comparison,
    Online,
}

/// What the details pane should do, by the rule in `details::State`. The pairs are the library's
/// and the comparison page's own.
#[derive(Clone, Copy, Debug)]
struct PaneModel {
    auto_open: bool,
    at: At,
    /// The place the comparison's page closes onto.
    before: At,
    comparing: bool,
    lead: [Option<&'static str>; 2],
    closed: [Option<&'static str>; 2],
    opened: bool,
}

impl PaneModel {
    /// The library with Hack selected, and Hack picked in the comparison.
    fn start(auto_open: bool) -> Self {
        let (lead, closed) = ([Some("Hack"); 2], [None; 2]);
        PaneModel { auto_open, at: At::Library, before: At::Library, comparing: false, lead, closed, opened: false }
    }

    fn side(&self) -> Option<usize> {
        match self.at {
            At::Library => Some(0),
            At::Comparison => Some(1),
            At::Online => None,
        }
    }

    /// Whether a family's details show.
    fn shows(&self) -> bool {
        self.side().is_some_and(|side| {
            let asked = side == 1 || self.auto_open || self.opened;
            asked && !self.comparing && self.lead[side].is_some() && self.lead[side] != self.closed[side]
        })
    }

    fn open(&mut self, side: usize) {
        self.closed[side] = None;
        self.opened |= side == 0;
    }

    fn close(&mut self, side: usize) {
        self.closed[side] = self.lead[side];
        self.opened &= side != 0;
    }

    /// Carries out `event` with the keys at `keys`. Returns where it puts the keys; `None` when it
    /// moves none itself, though the pane or the control they were on may go.
    fn apply(&mut self, event: PaneEvent, keys: Keys) -> Option<Keys> {
        let shows = self.shows();
        let back = (keys == Keys::Pane).then_some(Keys::List);
        let mut to = None;
        match (event, self.side()) {
            (PaneEvent::ShowDetails | PaneEvent::CloseDetails, Some(side)) if shows => {
                self.close(side);
                to = back;
            }
            (PaneEvent::Escape, Some(_)) if shows && back.is_some() => to = back,
            (PaneEvent::Escape, Some(side)) if shows => self.close(side),
            (PaneEvent::ShowDetails | PaneEvent::Enter, Some(side)) if !self.comparing && self.lead[side].is_some() => {
                self.open(side);
                to = Some(Keys::Pane);
            }
            (PaneEvent::FamilyMenu, Some(0)) if !self.comparing => {
                self.lead[0] = Some("Ubuntu");
                self.open(0);
                to = Some(Keys::Pane);
            }
            (PaneEvent::Compare, Some(0)) => {
                to = back;
                self.comparing = !self.comparing;
            }
            (PaneEvent::ComparisonPage, _) if self.at == At::Comparison => self.at = self.before,
            (PaneEvent::ComparisonPage, _) => (self.before, self.at, self.comparing) = (self.at, At::Comparison, false),
            (PaneEvent::OnlineFonts, _) => {
                self.at = if self.at == At::Online { At::Library } else { At::Online };
                self.comparing = false;
            }
            (PaneEvent::Pick(name), Some(side)) => self.lead[side] = name,
            _ => {}
        }
        for (closed, lead) in self.closed.iter_mut().zip(self.lead) {
            if *closed != lead {
                *closed = None;
            }
        }
        self.opened &= self.lead[0].is_some();
        to
    }
}

/// Does `event` in the window's library as the app does, a command only while its state in
/// `commands` has it on.
fn do_pane_event(ctx: &craft::egui::Context, library: &mut Library, commands: &Commands, event: PaneEvent) {
    let fire = |library: &mut Library, command: LibraryCommand, source: FireSource| {
        if commands.states().get(&command.into()).is_some_and(CommandState::is_enabled) {
            library.run(ctx, command, source);
        }
    };
    match event {
        PaneEvent::ShowDetails => fire(library, LibraryCommand::ShowDetails, FireSource::Menu),
        PaneEvent::Enter => library.open_details(),
        PaneEvent::FamilyMenu => {
            let ubuntu = family(library, "Ubuntu");
            library.open_details_of(ubuntu);
        }
        PaneEvent::CloseDetails => fire(library, LibraryCommand::CloseDetails, FireSource::Pointer),
        PaneEvent::Escape => fire(library, LibraryCommand::CloseDetails, FireSource::Key),
        PaneEvent::Compare => fire(library, LibraryCommand::Compare, FireSource::Key),
        PaneEvent::ComparisonPage if library.place == Place::Compare => fire(library, LibraryCommand::CloseComparison, FireSource::Menu),
        PaneEvent::ComparisonPage => fire(library, LibraryCommand::ShowComparison, FireSource::Menu),
        PaneEvent::OnlineFonts => {
            let online = matches!(library.place, Place::Catalogue { .. });
            library.place = if online { Place::Library(View::All) } else { Place::Catalogue { source: None } };
        }
        PaneEvent::Pick(name) => {
            let picked = name.map_or_else(Selection::default, |name| Selection::single(family(library, name)));
            match library.place {
                Place::Library(_) => library.selection = picked,
                Place::Compare => library.compare.selection = picked,
                Place::Catalogue { .. } => {}
            }
        }
    }
}

/// Walks every sequence of three events from Hack selected in the library and picked in the
/// comparison, and after each event compares the pane, Show Details' check mark and the keys with
/// the model.
fn walk_pane_events(auto_open: bool) {
    let (fonts, ledger) = (temp_folder(&format!("pane-walk-{auto_open}")), temp_folder(&format!("pane-walk-{auto_open}-ledger")));
    let prefs = settings();
    prefs.lock().update(|prefs| {
        prefs.details.auto_open = auto_open;
        prefs.sidebar.shown = false;
    });
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    fx.room(vec2(900.0, 480.0));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.filter_column = false;
        let both = vec![family(library, "Hack"), family(library, "Ubuntu")];
        library.add_to_comparison(both);
    }
    fx.settle();
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let keys_at = |fx: &Fixture| {
        let on_list = fx.focused_stop().is_some_and(|(id, _)| id == view::families_id() || id == compare::members_id());
        match (keys_in_pane(fx), on_list) {
            (true, _) => Keys::Pane,
            (false, true) => Keys::List,
            (false, false) => Keys::Elsewhere,
        }
    };
    for sequence in 0..PANE_EVENTS.len().pow(3) {
        let events = [121, 11, 1].map(|share| PANE_EVENTS[sequence / share % PANE_EVENTS.len()]);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = Selection::single(family(library, "Hack"));
            (library.selection, library.compare.selection) = (hack.clone(), hack);
            library.place = Place::Library(View::All);
            library.stop_comparing();
            library.details = details::State::default();
        }
        craft::ui::runtime::focus::request(fx.ctx(), craft::ui::runtime::focus::FocusTarget::Id(view::families_id()));
        fx.frame(Vec::new());
        commands.update(shared.borrow().as_ref().expect("open"), &words);
        let mut model = PaneModel::start(auto_open);
        assert_eq!((fx.by_label("Details").is_some(), keys_at(&fx)), (auto_open, Keys::List), "before {events:?}");
        for (at, event) in events.into_iter().enumerate() {
            let before = keys_at(&fx);
            let to = model.apply(event, before);
            do_pane_event(fx.ctx(), shared.borrow_mut().as_mut().expect("open"), &commands, event);
            fx.frame(Vec::new());
            commands.update(shared.borrow().as_ref().expect("open"), &words);
            let case = format!("auto_open {auto_open}, {:?}, {model:?}", &events[..=at]);
            assert_eq!(fx.by_label("Details").is_some(), model.shows(), "the pane, after {case}");
            let checked = commands.states().get(&LibraryCommand::ShowDetails.into()).and_then(CommandState::is_checked);
            assert_eq!(checked, Some(model.shows()), "the check mark, after {case}");
            let keys = keys_at(&fx);
            match to {
                Some(to) => assert_eq!(keys, to, "the keys, after {case}"),
                // The pane keeps its keys while it shows a family, and the place's list has them after it.
                None if before == Keys::Pane && model.at != At::Online => {
                    let kept = if model.shows() { Keys::Pane } else { Keys::List };
                    assert_eq!(keys, kept, "the keys that were in the pane, after {case}");
                }
                None => assert!(keys == before || keys == Keys::Elsewhere, "the keys move from {before:?} to {keys:?}, after {case}"),
            }
        }
    }
}

#[test]
fn every_three_events_leave_the_details_pane_its_check_mark_and_the_keys_as_the_rule_says() {
    walk_pane_events(true);
}

#[test]
fn every_three_events_leave_a_details_pane_that_waits_to_be_asked_as_the_rule_says() {
    walk_pane_events(false);
}

#[test]
fn the_comparison_and_the_library_each_keep_their_own_closed_details_pane() {
    for auto_open in [true, false] {
        let name = format!("pane-own-{auto_open}");
        let (fonts, ledger) = (temp_folder(&name), temp_folder(&format!("{name}-ledger")));
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.details.auto_open = auto_open);
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
        fx.room(vec2(1280.0, 720.0)).settle();
        let pane = |fx: &Fixture| fx.by_label("Details").is_some();
        let lead = |fx: &mut Fixture, name: &str| {
            {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                library.compare.selection = Selection::single(family(library, name));
            }
            fx.settle();
            fx.settle();
        };
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let both = vec![family(library, "Hack"), family(library, "Ubuntu")];
            library.add_to_comparison(both);
            library.selection = Selection::single(family(library, "Hack"));
        }
        fx.settle();
        if !auto_open {
            run_from_menu(&mut fx, &shared, LibraryCommand::ShowDetails);
        }
        assert!(pane(&fx), "auto_open {auto_open}: the library's pane shows");
        run_from_menu(&mut fx, &shared, LibraryCommand::ShowComparison);
        lead(&mut fx, "Hack");
        run_from_menu(&mut fx, &shared, LibraryCommand::CloseDetails);
        assert!(!pane(&fx), "auto_open {auto_open}: the comparison's pane closes");
        run_from_menu(&mut fx, &shared, LibraryCommand::CloseComparison);
        assert!(pane(&fx), "auto_open {auto_open}: the library's pane is open still");

        run_from_menu(&mut fx, &shared, LibraryCommand::CloseDetails);
        run_from_menu(&mut fx, &shared, LibraryCommand::ShowComparison);
        lead(&mut fx, "Ubuntu");
        lead(&mut fx, "Hack");
        assert!(pane(&fx), "auto_open {auto_open}: the comparison shows Hack after Ubuntu");
        run_from_menu(&mut fx, &shared, LibraryCommand::CloseDetails);
        run_from_menu(&mut fx, &shared, LibraryCommand::ShowDetails);
        assert!(pane(&fx), "auto_open {auto_open}: Show Details opens it again there");
        run_from_menu(&mut fx, &shared, LibraryCommand::CloseComparison);
        assert!(!pane(&fx), "auto_open {auto_open}: the library's pane is closed still");
    }
}

#[test]
fn on_the_comparison_s_page_show_details_hides_the_pane_and_enter_takes_the_keys_to_it() {
    let (fonts, ledger) = (temp_folder("pane-page"), temp_folder("pane-page-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.room(vec2(1280.0, 720.0)).settle();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.add_to_comparison(vec![hack.clone()]);
        library.show_comparison();
        library.compare.selection = Selection::single(hack);
    }
    fx.settle();
    let on_members = |fx: &Fixture| fx.focused_stop().is_some_and(|(id, _)| id == compare::members_id());
    assert!(fx.by_label("Details").is_some(), "the page shows its member's details");
    craft::ui::runtime::focus::request(fx.ctx(), craft::ui::runtime::focus::FocusTarget::Id(compare::members_id()));
    fx.settle();
    assert!(on_members(&fx), "the members have the keys");
    fx.key(Key::Enter, Modifiers::NONE).settle();
    run_fired(&mut fx, &shared);
    assert!(fx.by_label("Details").is_some() && keys_in_pane(&fx), "Enter takes the keys to the pane, which stays");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ShowDetails, FireSource::Key);
    fx.settle();
    assert!(fx.by_label("Details").is_none(), "Show Details hides it");
    assert!(on_members(&fx), "and the members have the keys again");
}

#[test]
fn show_details_where_the_pane_can_t_show_moves_no_keys_once_it_can() {
    // On the comparison's page in a window with no room for the pane, and while comparing.
    for comparing in [false, true] {
        let (fonts, ledger) = (temp_folder("pane-late"), temp_folder("pane-late-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        fx.room(vec2(1280.0, 720.0));
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = family(library, "Hack");
            library.add_to_comparison(vec![hack.clone()]);
            library.selection = Selection::single(hack.clone());
            library.compare.selection = Selection::single(hack);
        }
        fx.settle();
        if comparing {
            run_from_menu(&mut fx, &shared, LibraryCommand::Compare);
        } else {
            run_from_menu(&mut fx, &shared, LibraryCommand::ShowComparison);
            fx.room(vec2(420.0, 720.0)).settle();
        }
        assert!(fx.by_label("Details").is_none(), "comparing {comparing}: no family's details show");
        run_from_menu(&mut fx, &shared, LibraryCommand::ShowDetails);
        if comparing {
            run_from_menu(&mut fx, &shared, LibraryCommand::Compare);
        } else {
            fx.room(vec2(1280.0, 720.0)).settle();
        }
        assert!(fx.by_label("Details").is_some(), "comparing {comparing}: the pane shows again");
        assert!(!keys_in_pane(&fx), "comparing {comparing}: the keys stay out of it");
    }
}

#[test]
fn a_pane_closed_on_a_family_stays_closed_while_its_styles_are_grouped_otherwise() {
    let (fonts, ledger) = (temp_folder("pane-group"), temp_folder("pane-group-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.room(vec2(1280.0, 720.0)).settle();
    let pane = |fx: &Fixture| fx.by_label("Details").is_some();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let (hack, ubuntu) = (family(library, "Hack"), family(library, "Ubuntu"));
        library.add_to_comparison(vec![hack.clone(), ubuntu.clone()]);
        library.selection = Selection::single(hack);
        library.compare.selection = Selection::single(ubuntu);
    }
    fx.settle();
    run_from_menu(&mut fx, &shared, LibraryCommand::CloseDetails);
    run_from_menu(&mut fx, &shared, LibraryCommand::ShowComparison);
    run_from_menu(&mut fx, &shared, LibraryCommand::CloseDetails);
    assert!(!pane(&fx), "the comparison's pane is closed");
    for group in [false, true] {
        let before = shared.borrow().as_ref().expect("open").snapshot.grouping;
        shared.borrow_mut().as_mut().expect("open").set_group_families(group);
        settle_library_until(&mut fx, &shared, |library| library.snapshot.grouping != before);
        assert!(shared.borrow().as_ref().expect("open").snapshot.grouping != before, "the library is grouped otherwise");
        assert!(!pane(&fx), "grouped {group}: the comparison's pane is closed still");
        run_from_menu(&mut fx, &shared, LibraryCommand::CloseComparison);
        assert!(!pane(&fx), "grouped {group}: and the library's");
        run_from_menu(&mut fx, &shared, LibraryCommand::ShowComparison);
    }
}

#[test]
fn a_look_at_the_comparison_or_the_online_fonts_leaves_the_details_pane_as_it_was_on_the_selected_family() {
    let online = || Place::Catalogue { source: None };
    for auto_open in [true, false] {
        let name = format!("pane-places-{auto_open}");
        let (fonts, ledger) = (temp_folder(&name), temp_folder(&format!("{name}-ledger")));
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.details.auto_open = auto_open);
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
        fx.room(vec2(1280.0, 720.0)).settle();
        let pane = |fx: &Fixture| fx.by_label("Details").is_some();
        let run = |fx: &mut Fixture, command: LibraryCommand| {
            shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
            fx.settle();
            fx.settle();
        };
        let on = |fx: &mut Fixture, change: &dyn Fn(&mut Library)| {
            change(shared.borrow_mut().as_mut().expect("open"));
            fx.settle();
            fx.settle();
        };
        let select = |fx: &mut Fixture, name: &str| on(fx, &|library| library.selection = Selection::single(family(library, name)));
        let lead = |fx: &mut Fixture, name: &str| on(fx, &|library| library.compare.selection = Selection::single(family(library, name)));
        on(&mut fx, &|library| {
            let both = vec![family(library, "Hack"), family(library, "Ubuntu")];
            library.add_to_comparison(both);
        });

        // Closed on Hack: another member picked in the comparison, or a look at the online fonts,
        // doesn't open it on Hack again.
        select(&mut fx, "Hack");
        // Show Details would hide a pane that the selection opened.
        if !auto_open {
            run(&mut fx, LibraryCommand::ShowDetails);
        }
        assert!(pane(&fx), "auto_open {auto_open}: the pane shows");
        run(&mut fx, LibraryCommand::CloseDetails);
        assert!(!pane(&fx), "auto_open {auto_open}: Close Details closes it");
        run(&mut fx, LibraryCommand::ShowComparison);
        lead(&mut fx, "Ubuntu");
        assert!(pane(&fx), "auto_open {auto_open}: the comparison shows its lead's details");
        run(&mut fx, LibraryCommand::CloseComparison);
        assert!(!pane(&fx), "auto_open {auto_open}: Hack's pane is closed still after the comparison");
        on(&mut fx, &|library| library.place = online());
        on(&mut fx, &|library| library.place = Place::Library(View::All));
        assert!(!pane(&fx), "auto_open {auto_open}: and after the online fonts");

        // Closed on a member of the comparison: another one picked there opens it, and so does
        // that member after it.
        run(&mut fx, LibraryCommand::ShowComparison);
        lead(&mut fx, "Ubuntu");
        run(&mut fx, LibraryCommand::CloseDetails);
        assert!(!pane(&fx), "auto_open {auto_open}: the comparison's pane closes");
        lead(&mut fx, "Hack");
        lead(&mut fx, "Ubuntu");
        assert!(pane(&fx), "auto_open {auto_open}: the member it was closed on opens it again");
        run(&mut fx, LibraryCommand::CloseComparison);

        assert!(!pane(&fx), "auto_open {auto_open}: none of it opens Hack's pane in the library");

        // Open on Hack: it is open still after both, until the selection is emptied.
        run(&mut fx, LibraryCommand::ShowDetails);
        run(&mut fx, LibraryCommand::ShowComparison);
        run(&mut fx, LibraryCommand::CloseComparison);
        assert!(pane(&fx), "auto_open {auto_open}: Hack's pane is open still after the comparison");
        on(&mut fx, &|library| library.place = online());
        on(&mut fx, &|library| library.place = Place::Library(View::All));
        assert!(pane(&fx), "auto_open {auto_open}: and after the online fonts");
        on(&mut fx, &|library| library.selection = Selection::default());
        select(&mut fx, "Ubuntu");
        assert_eq!(pane(&fx), auto_open, "auto_open {auto_open}: the next family opens it only with the setting on");
    }
}

#[test]
fn with_auto_open_off_selecting_a_family_leaves_the_details_pane_closed_until_ctrl_i_which_also_closes_it() {
    let (fonts, ledger) = (temp_folder("details-asked"), temp_folder("details-asked-ledger"));
    let prefs = settings();
    prefs.lock().update(|prefs| prefs.details.auto_open = false);
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
    let pane = |fx: &Fixture| fx.by_label("Details").is_some();
    let lead = |shared: &Shared| shared.borrow().as_ref().expect("open").selection_lead();
    let ctrl_i = |fx: &mut Fixture| {
        fx.key(Key::I, Modifiers::COMMAND).settle();
        run_fired(fx, &shared);
        fx.settle();
    };

    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(MULTI_CLICK_TIME).settle();
    fx.settle();
    assert!(lead(&shared).is_some(), "the click selects the family");
    assert!(!pane(&fx), "selecting a family leaves the pane closed");

    ctrl_i(&mut fx);
    assert!(pane(&fx), "Ctrl+I opens the pane: {:?}", seen(&fx));
    let ubuntu = family_tile(&fx, "Ubuntu");
    fx.click(&ubuntu).advance(MULTI_CLICK_TIME).settle();
    fx.settle();
    assert!(pane(&fx), "the opened pane follows the selection");

    ctrl_i(&mut fx);
    assert!(!pane(&fx), "Ctrl+I closes the pane it opened");
    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(MULTI_CLICK_TIME).settle();
    fx.settle();
    assert!(!pane(&fx), "the closed pane stays closed on the next family");
}

#[test]
fn by_default_selecting_a_family_opens_the_details_pane_and_ctrl_i_closes_and_reopens_it() {
    let (fonts, ledger) = (temp_folder("details-auto"), temp_folder("details-auto-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let pane = |fx: &Fixture| fx.by_label("Details").is_some();
    let ctrl_i = |fx: &mut Fixture| {
        fx.key(Key::I, Modifiers::COMMAND).settle();
        run_fired(fx, &shared);
        fx.settle();
    };
    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(MULTI_CLICK_TIME).settle();
    fx.settle();
    assert!(pane(&fx), "selecting a family opens the pane");
    ctrl_i(&mut fx);
    assert!(!pane(&fx), "Ctrl+I closes the shown pane");
    ctrl_i(&mut fx);
    assert!(pane(&fx), "Ctrl+I opens it again");
}

#[test]
fn a_font_activated_in_a_folder_is_turned_on_from_that_folder_s_copy_which_info_and_show_in_folder_name() {
    let (fonts, ledger) = (temp_folder("folder-copy"), temp_folder("folder-copy-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    let record = Arc::new(Recorded::default());
    let folder = new.parent().expect("in a folder").to_path_buf();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_revealer(record.clone());
        assert!(
            library.snapshot.preferred(first_face(library, "Hack")).is_some_and(|(file, _)| file.key.path == old),
            "the library lists the other copy first"
        );
        let hack = family(library, "Hack");
        library.place = Place::Library(View::Folder(folder.clone()));
        library.selection = Selection::single(hack.clone());
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
        assert_eq!(library.reveal_target(&hack), Some(new.clone()), "Show in Folder shows the folder's copy");
    }
    fx.room(vec2(1120.0, 2400.0));
    fx.settle();
    assert!(on_screen(&fx, &new.display().to_string()), "the Info tab names the folder's file: {:?}", seen(&fx));
    assert!(!on_screen(&fx, &old.display().to_string()), "and not the other copy's");

    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let hack = family(library, "Hack");
        library.change_activation(&Target::Families(vec![hack]), super::activation::Change::Activate);
    }
    settle_library_until(&mut fx, &shared, |library| active_from(library, "Hack", &new));
    assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &new), "the folder's copy is the one turned on");
}

/// Waits until the library lists the font files `files`, just written into its folder.
fn wait_for_files(fx: &mut Fixture, shared: &Shared, files: &[PathBuf]) {
    shared.borrow().as_ref().expect("open").service.rescan();
    let listed = |library: &Library| files.iter().all(|path| library.snapshot.files.iter().any(|file| file.key.path == *path));
    settle_library_until(fx, shared, listed);
    assert!(listed(shared.borrow().as_ref().expect("open")), "the library lists every file");
}

/// Makes Hack's copy at `chosen` the one the library lists first, as a change of the folders'
/// order does, without touching what is active.
fn list_first(fx: &mut Fixture, shared: &Shared, chosen: &std::path::Path) {
    {
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        library.settings.lock().update(|prefs| prefs.copies.chosen = vec![chosen.to_path_buf()]);
        library.send_copy_choices();
    }
    settle_library_until(fx, shared, |library| {
        library.snapshot.preferred(first_face(library, "Hack")).is_some_and(|(file, _)| file.key.path == chosen)
    });
}

#[test]
fn the_file_a_view_shows_for_a_font_is_the_one_info_css_show_in_folder_and_activate_use() {
    // Hack's files under the library folder, beside the one at its top; the one active; the one
    // picked to be listed first, which is the one at the top while another is active and otherwise
    // none, so that the library lists the shortest path first; the file deleted before the view
    // shows; the folder shown; and the file its view shows.
    struct Case {
        name: &'static str,
        files: &'static [&'static str],
        active: Option<&'static str>,
        first: Option<&'static str>,
        deleted: Option<&'static str>,
        folder: Option<&'static str>,
        shown: &'static str,
    }
    const TOP: &str = "Hack-Regular.ttf";
    let case = |name, files, folder, shown| Case { name, files, active: None, first: None, deleted: None, folder, shown };
    let cases = [
        case("one folder", &[][..], Some(""), TOP),
        case("two folders", &["B/Hack-B.ttf"], Some("B"), "B/Hack-B.ttf"),
        Case { active: Some(TOP), ..case("active elsewhere", &["B/Hack-B.ttf"], Some("B"), "B/Hack-B.ttf") },
        Case {
            active: Some(TOP),
            first: Some("B/Hack-B.ttf"),
            ..case("listed first and active elsewhere", &["B/Hack-B.ttf"], Some("B"), "B/Hack-B.ttf")
        },
        Case { active: Some("B/Hack-B.ttf"), ..case("three folders", &["B/Hack-B.ttf", "C/Hack-C.ttf"], Some("C"), "C/Hack-C.ttf") },
        case("another format", &["B/Hack-B.otf"], Some("B"), "B/Hack-B.otf"),
        Case { active: Some("B/Hack-2.otf"), ..case("two in the folder", &["B/Hack.ttf", "B/Hack-2.otf"], Some("B"), "B/Hack-2.otf") },
        Case { deleted: Some("B/Hack-B.otf"), ..case("the folder's file deleted", &["B/Hack-B.otf"], Some("B"), TOP) },
        case("no folder", &["B/Hack-B.otf"], None, "B/Hack-B.otf"),
        Case { first: Some(TOP), ..case("no folder, another listed first", &["B/Hack-B.otf"], None, TOP) },
        Case { active: Some("B/Hack-B.otf"), first: Some(TOP), ..case("no folder, active in one", &["B/Hack-B.otf"], None, "B/Hack-B.otf") },
    ];
    for Case { name, files, active, first, deleted, folder, shown } in cases {
        let (fonts, ledger) = (temp_folder("shown-file"), temp_folder("shown-file-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
        let paths: Vec<PathBuf> = files.iter().map(|file| fonts.0.join(file)).collect();
        for path in &paths {
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
            std::fs::write(path, HACK_REGULAR).expect("a copy is written");
        }
        wait_for_files(&mut fx, &shared, &paths);
        if let Some(active) = active {
            list_first(&mut fx, &shared, &fonts.0.join(active));
            activate_hack(&mut fx, &shared);
            assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &fonts.0.join(active)), "{name}: {active} is active");
        }
        if let Some(first) = first.or(active.map(|_| TOP)) {
            list_first(&mut fx, &shared, &fonts.0.join(first));
        }
        if let Some(deleted) = deleted {
            let path = fonts.0.join(deleted);
            std::fs::remove_file(&path).expect("the file is deleted");
            shared.borrow().as_ref().expect("open").service.rescan();
            settle_library_until(&mut fx, &shared, |library| !library.snapshot.files.iter().any(|file| file.key.path == path));
        }

        let record = Arc::new(Recorded::default());
        let shown = fonts.0.join(shown);
        let (file, format) = (shown.file_name().expect("a name").to_string_lossy().into_owned(), shown.extension().expect("a format"));
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.set_revealer(record.clone());
            let hack = family(library, "Hack");
            library.place = Place::Library(
                folder.map_or(View::All, |folder| View::Folder(if folder.is_empty() { fonts.0.clone() } else { fonts.0.join(folder) })),
            );
            library.selection = Selection::single(hack.clone());
            library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
            assert_eq!(library.reveal_target(&hack), Some(shown.clone()), "{name}: the family's Show in Folder");
            library.run(fx.ctx(), LibraryCommand::CopyCss, FireSource::Key);
            let css = library.actions.iter().find_map(|action| match action {
                Action::Export(super::export::Ask::CopyCss(css)) => Some(css.clone()),
                _ => None,
            });
            assert!(css.as_ref().is_some_and(|css| css.contains(&format!("url(\"{file}\")"))), "{name}: the family's CSS: {css:?}");
        }
        // A folder that lost its file doesn't list the font, so Info is closed.
        if deleted.is_none() {
            fx.room(vec2(1120.0, 2400.0));
            fx.settle();
            assert!(on_screen(&fx, &shown.display().to_string()), "{name}: Info's file: {:?}", seen(&fx));
            let format = format.to_string_lossy().to_uppercase();
            let other = if format == "TTF" { "OTF" } else { "TTF" };
            assert!(on_screen(&fx, &format) && !seen(&fx).iter().any(|text| text.contains(other)), "{name}: Info's formats: {:?}", seen(&fx));
            // The style's own buttons come before those of its copies.
            let reveal = fx.by_label("Show in Folder").expect("the style's Show in Folder");
            fx.click(&reveal).settle();
            assert_eq!(*record.0.lock().expect("open"), std::slice::from_ref(&shown), "{name}: the style's Show in Folder");
            let copy = fx.by_label("Copy CSS").expect("the style's Copy CSS");
            fx.advance(MULTI_CLICK_TIME);
            let mut copied: Vec<String> = Vec::new();
            let at = copy.center();
            for events in [vec![pointer::moved(at), pointer::press(at)], vec![pointer::release(at)], Vec::new()] {
                fx.frame(events);
                copied.extend(fx.copied().iter().map(ToString::to_string));
            }
            assert!(copied.iter().any(|css| css.contains(&format!("url(\"{file}\")"))), "{name}: the style's CSS: {copied:?}");
            for command in [LibraryCommand::PrintSpecimen, LibraryCommand::PrintGlyphs, LibraryCommand::PrintComparison] {
                assert_eq!(printed_file(&mut fx, &shared, "Hack", command), shown, "{name}: {command:?}");
            }
        }

        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = family(library, "Hack");
            library.change_activation(&Target::Families(vec![hack]), super::activation::Change::Activate);
        }
        settle_library_until(&mut fx, &shared, |library| active_from(library, "Hack", &shown));
        assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &shown), "{name}: Activate");
        assert!(shared.borrow().as_ref().expect("open").problem().is_none(), "{name}: nothing went wrong");
    }
}

/// A library with Hack and Ubuntu active from its top folder, and copies of both in its folder
/// `B`: the copies' folder.
fn library_with_a_folder_of_copies(what: &str, fake: &Arc<Fake>) -> (Fixture, Shared, PathBuf, [TempFolder; 2]) {
    let (fonts, ledger) = (temp_folder(what), temp_folder(&format!("{what}-ledger")));
    let (mut fx, shared) = open_library(&fonts, &ledger, fake);
    let folder = fonts.0.join("B");
    std::fs::create_dir_all(&folder).expect("the folder is made");
    let copies = [folder.join("Hack-Regular.ttf"), folder.join("Ubuntu-Light.ttf")];
    std::fs::write(&copies[0], HACK_REGULAR).expect("a copy is written");
    std::fs::write(&copies[1], UBUNTU_LIGHT).expect("a copy is written");
    wait_for_files(&mut fx, &shared, &copies);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let both = vec![family(library, "Hack"), family(library, "Ubuntu")];
        library.change_activation(&Target::Families(both), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
    }
    fx.settle();
    assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &fonts.0.join("Hack-Regular.ttf")), "the top folder's copy is active");
    (fx, shared, folder, [fonts, ledger])
}

/// What the window announces about the activation request under way, once it has ended.
fn next_outcome(library: &mut Library) -> Option<super::activation::Outcome> {
    let started = Instant::now();
    while started.elapsed() < READ_WAIT {
        library.sync(true);
        if let Some(outcome) = library.activation.take_outcome() {
            return Some(outcome);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn activating_a_folder_of_copies_moves_its_fonts_in_one_batch_and_counts_them_all() {
    let fake = Arc::new(Fake::default());
    let (_fx, shared, folder, _held) = library_with_a_folder_of_copies("folder-batch", &fake);
    let before = fake.calls().len();
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let _ = library.activation.take_outcome();
    library.change_activation(&Target::View(View::Folder(folder.clone())), super::activation::Change::Activate);
    let outcome = next_outcome(library);
    assert_eq!(outcome, Some(super::activation::Outcome { activate: true, done: 2, skipped: 0 }), "both fonts are counted once they moved");
    assert!(["Hack", "Ubuntu"].iter().all(|name| active_from(library, name, &folder)), "both are active from the folder");
    let sizes: Vec<usize> = fake.calls()[before..]
        .iter()
        .filter_map(|call| match call {
            craft_font_activation::fake::Call::Register(files) => Some(files.len()),
            craft_font_activation::fake::Call::Unregister(files) => Some(files.len()),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [2, 2], "the system lets both go at once and takes both at once");
}

#[test]
fn a_deactivation_while_fonts_move_to_a_folder_s_copies_leaves_them_off() {
    type Off = fn(&mut Library, &std::path::Path);
    let ways: [(&str, Off); 3] = [
        ("Deactivate", |library, folder| {
            library.change_activation(&Target::View(View::Folder(folder.to_path_buf())), super::activation::Change::Deactivate);
        }),
        ("Deactivate All", |library, _| library.deactivate_all()),
        ("removing the library folder", |library, _| {
            let id = library.marks().data().folders.first().map(|folder| folder.id).expect("the folder is in the library");
            library.remove_folder(id);
        }),
    ];
    for (name, off) in ways {
        let fake = Arc::new(Fake::default());
        let (mut fx, shared, folder, _held) = library_with_a_folder_of_copies("folder-off", &fake);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.change_activation(&Target::View(View::Folder(folder.clone())), super::activation::Change::Activate);
            // The library hasn't listed the folder's copies first yet.
            assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
            off(library, &folder);
        }
        let first = |library: &Library| {
            library.snapshot.families.iter().filter(|family| family.in_library()).all(|family| {
                let face = library.snapshot.faces_of(family).first();
                face.and_then(|face| library.snapshot.preferred(face)).is_some_and(|(file, _)| file.key.path.starts_with(&folder))
            })
        };
        settle_library_until(&mut fx, &shared, first);
        assert!(first(shared.borrow().as_ref().expect("open")), "{name}: the library lists the folder's copies first by now");
        fx.settle();
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
        fx.settle();
        assert!(fake.registered().is_empty(), "{name}: the fonts stay off: {:?}", fake.registered());
        assert!(shared.borrow().as_ref().expect("open").problem().is_none(), "{name}: nothing went wrong");
    }
}

#[test]
fn a_style_active_from_another_folder_s_copy_says_so_in_the_folder_s_info() {
    let (fonts, ledger) = (temp_folder("builds-elsewhere"), temp_folder("builds-elsewhere-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    activate_hack(&mut fx, &shared);
    let folder = fonts.0.join("B");
    std::fs::create_dir_all(&folder).expect("the folder is made");
    let files = [folder.join("Hack-Regular.ttf"), folder.join("Hack-Edited.ttf")];
    std::fs::write(&files[0], HACK_REGULAR).expect("a copy is written");
    std::fs::write(&files[1], edited(HACK_REGULAR)).expect("another build is written");
    wait_for_files(&mut fx, &shared, &files);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.place = Place::Library(View::Folder(folder));
        library.selection = Selection::single(family(library, "Hack"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
    }
    fx.room(vec2(1120.0, 2400.0));
    fx.settle();
    let headings: Vec<String> = seen(&fx).into_iter().filter(|text| text.starts_with("Regular · ")).collect();
    assert_eq!(headings.len(), 2, "each build has its heading: {:?}", seen(&fx));
    assert!(headings.iter().any(|text| text.contains("Active from another folder")), "one is active from elsewhere: {headings:?}");
    assert!(!headings.iter().any(|text| text.split(" · ").any(|part| part == "Active")), "and none from the folder's own file: {headings:?}");
}

#[test]
fn show_in_folder_shows_the_active_build_and_info_says_which_build_of_a_style_is_active_and_in_the_folder() {
    let (fonts, ledger) = (temp_folder("builds"), temp_folder("builds-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let fixed = fonts.0.join("Fixed");
    std::fs::create_dir_all(&fixed).expect("the folder is made");
    let other = fixed.join("Hack-Regular.ttf");
    std::fs::write(&other, edited(HACK_REGULAR)).expect("another build is written");
    shared.borrow().as_ref().expect("open").service.rescan();
    let builds = |library: &Library| {
        let key = family(library, "Hack");
        library.snapshot.family(&key).map_or(0, |family| library.snapshot.faces_of(family).len())
    };
    settle_library_until(&mut fx, &shared, |library| builds(library) == 2);
    let record = Arc::new(Recorded::default());
    let (hack, active) = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        assert_eq!(builds(library), 2, "the two builds are two faces of Hack");
        library.set_revealer(record.clone());
        let hack = family(library, "Hack");
        let snapshot = Arc::clone(&library.snapshot);
        let fam = snapshot.family(&hack).expect("Hack is listed");
        let sample = snapshot.sample_face(fam).map(|face| face.id);
        let active = snapshot.faces_of(fam).iter().find(|face| Some(face.id) != sample).expect("a build the sample isn't drawn in");
        let path = snapshot.preferred(active).map(|(file, _)| file.key.path.clone()).expect("its file");
        library.change_activation(&Target::Faces(vec![active.id]), super::activation::Change::Activate);
        assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        library.selection = Selection::single(hack.clone());
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Info);
        (hack, path)
    };
    fx.room(vec2(1120.0, 2400.0));
    fx.settle();
    assert_eq!(shared.borrow().as_ref().expect("open").reveal_target(&hack), Some(active), "Show in Folder shows the active build's file");
    assert!(on_screen(&fx, "Regular · Active"), "the active build's heading says so: {:?}", seen(&fx));

    shared.borrow_mut().as_mut().expect("open").place = Place::Library(View::Folder(fixed.clone()));
    fx.settle();
    assert!(
        seen(&fx).iter().any(|text| text.starts_with("Regular") && text.ends_with("In this folder")),
        "the folder's build says it is in the folder: {:?}",
        seen(&fx)
    );
}

/// The first face of the family `name`.
fn first_face<'l>(library: &'l Library, name: &str) -> &'l craft_font_library::FaceRecord {
    let key = family(library, name);
    library.snapshot.family(&key).and_then(|family| library.snapshot.faces_of(family).first()).expect("the family has a face")
}

/// The tooltips showing: what each says and where it is.
fn tips(fx: &Fixture) -> Vec<(String, Rect)> {
    let tree = fx.tree();
    let shown = tree.keys().into_iter().filter(|node| tree.role_of(*node) == Some(Role::TOOLTIP));
    shown.filter_map(|node| Some((tree.name_of(node)?.to_owned(), tree.bounds_of(node)?))).collect()
}

/// What the tooltips say once the pointer has rested at `at` past their delay.
fn tips_at(fx: &mut Fixture, at: craft::egui::Pos2) -> Vec<String> {
    for _ in 0..20 {
        fx.frame(vec![pointer::moved(at)]);
        fx.advance(0.1);
    }
    fx.settle();
    tips(fx).into_iter().map(|(text, _)| text).collect()
}

/// A family name longer than a narrow row or a card is wide.
const LONG_NAME: &str = "Hack Extraordinarily Long Family Name For Narrow Lists";

/// Hack under the family name `name`, in a name table of its own: a family of its own.
fn named(name: &str) -> Vec<u8> {
    named_by(name, "")
}

/// [`named`] with the designer's name `designer`.
fn named_by(name: &str, designer: &str) -> Vec<u8> {
    let postscript = name.replace(' ', "");
    let names = [(1u16, name), (2, "Regular"), (4, name), (6, &*postscript), (9, designer)];
    let mut records = [0u16, names.len() as u16, 6 + 12 * names.len() as u16].map(u16::to_be_bytes).concat();
    let mut text = Vec::new();
    for (id, words) in names {
        let words: Vec<u8> = words.encode_utf16().flat_map(u16::to_be_bytes).collect();
        // Windows, Unicode, US English.
        records.extend([3, 1, 0x409, id, words.len() as u16, text.len() as u16].map(u16::to_be_bytes).concat());
        text.extend(words);
    }
    let mut table = [records, text].concat();
    let len = table.len() as u32;
    table.resize(table.len().next_multiple_of(4), 0);

    let mut font = HACK_REGULAR.to_vec();
    font.resize(font.len().next_multiple_of(4), 0);
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == b"name").expect("a name table");
    let sum = table.chunks(4).fold(0u32, |sum, w| sum.wrapping_add(u32::from_be_bytes([w[0], w[1], w[2], w[3]])));
    let place = [sum, font.len() as u32, len].map(u32::to_be_bytes).concat();
    font[record + 4..record + 16].copy_from_slice(&place);
    font.extend(table);
    font
}

/// Writes the font `bytes` into the library's folder `fonts` and once more into a folder in it, and
/// waits until the library lists the two copies of the family `name`.
fn add_twice(fx: &mut Fixture, shared: &Shared, fonts: &TempFolder, name: &str, bytes: &[u8]) {
    let other = fonts.0.join("Other");
    std::fs::create_dir_all(&other).expect("the folder is made");
    for folder in [&fonts.0, &other] {
        std::fs::write(folder.join(format!("{name}.ttf")), bytes).expect("a font is written");
    }
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(fx, shared, |library| {
        let snapshot = &library.snapshot;
        snapshot.families.iter().any(|family| &*family.name == name && snapshot.family_copies(family) == 2)
    });
}

#[test]
fn a_tile_whose_name_is_cut_says_it_whole_in_its_tooltip_before_what_is_wrong() {
    let (fonts, ledger) = (temp_folder("cut-name"), temp_folder("cut-name-ledger"));
    std::fs::write(fonts.0.join("Long.ttf"), named(LONG_NAME)).expect("a font is written");
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.advance(1.0);
    let tip = |fx: &mut Fixture, name: &str| {
        let at = family_tile(fx, name).center();
        tips_at(fx, at)
    };
    let none: [&str; 0] = [];
    fx.room(vec2(1600.0, 720.0)).settle();
    assert_eq!(tip(&mut fx, LONG_NAME), none, "a row wide enough for the name shows no tooltip");
    fx.room(vec2(300.0, 720.0)).settle();
    assert_eq!(tip(&mut fx, LONG_NAME), [LONG_NAME], "a row that cuts the name shows it");
    assert_eq!(tip(&mut fx, "Ubuntu"), none, "a name that fits beside it shows no tooltip");
    shared.borrow_mut().as_mut().expect("open").view.layout = Layout::Tiles;
    fx.settle();
    assert_eq!(tip(&mut fx, LONG_NAME), [LONG_NAME], "a card that cuts the name shows it");
    assert_eq!(tip(&mut fx, "Ubuntu"), none);

    std::fs::remove_file(fonts.0.join("Long.ttf")).expect("the font goes");
    add_twice(&mut fx, &shared, &fonts, LONG_NAME, &named(LONG_NAME));
    let why = LibraryWords::default().problem_duplicates_tip.text(2, "2").to_string();
    // The tooltip paints the two on lines of their own; its accessible name is one line.
    let both = format!("{LONG_NAME} {why}");
    assert_eq!(tip(&mut fx, LONG_NAME), [both.as_str()], "a cut name comes before the problem on a card");
    shared.borrow_mut().as_mut().expect("open").view.layout = Layout::List;
    fx.settle();
    assert_eq!(tip(&mut fx, LONG_NAME), [both.as_str()], "and on a row");
    fx.room(vec2(1600.0, 720.0)).settle();
    assert_eq!(tip(&mut fx, LONG_NAME), [why.as_str()], "a name that shows whole leaves the problem alone");
}

/// Gives the families' list the whole window.
fn list_alone(shared: &Shared) {
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    library.view.filter_column = false;
    library.settings.lock().update(|prefs| prefs.sidebar.shown = false);
}

#[test]
fn a_long_collection_name_shows_whole_on_a_row_with_room_for_it() {
    let (fonts, ledger) = (temp_folder("roomy-chip"), temp_folder("roomy-chip-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let long = "Everything the studio has ever set a headline in, sorted by the year it was first used and by who chose it";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let faces = super::view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let id = library.marks.create_collection(long, 2).expect("the collection is made");
        library.marks.add_to_collection(id, &faces).expect("the font is collected");
    }
    list_alone(&shared);
    fx.room(vec2(1500.0, 720.0)).settle();
    fx.settle();
    let row = family_tile(&fx, "Hack").rect;
    let chip = fx.texts().iter().find(|painted| painted.text == long && row.contains(painted.rect.center())).cloned();
    let chip = chip.unwrap_or_else(|| panic!("the chip shows: {:?}", seen(&fx)));
    assert!(chip.rect.width() > 0.3 * row.width(), "the name is long for its row: {chip:?} in {row:?}");
    assert!(!chip.elided, "a chip with room beside it is not cut: {chip:?} in {row:?}");
}

#[test]
fn a_family_in_several_collections_keeps_its_tag_on_a_row_longer_than_its_second_collection() {
    let (fonts, ledger) = (temp_folder("tag-first"), temp_folder("tag-first-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let faces = super::view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        for name in ["Headlines", "Posters", "Signage"] {
            let id = library.marks.create_collection(name, 2).expect("the collection is made");
            library.marks.add_to_collection(id, &faces).expect("the font is collected");
        }
        let tag = library.marks.create_tag("Eroded", 0).expect("the tag is made");
        library.marks.add_to_tag(tag, &faces).expect("the font is tagged");
    }
    list_alone(&shared);
    let mut alone = false;
    for width in (300..=900).step_by(30) {
        fx.room(vec2(width as f32, 720.0)).settle();
        fx.settle();
        let row = family_tile(&fx, "Hack").rect;
        let shows = |name: &str| fx.texts().iter().any(|painted| painted.text == name && row.contains(painted.rect.center()));
        assert!(shows("Eroded") || !shows("Posters"), "at {width} the second collection pushes the tag out: {:?}", seen(&fx));
        alone |= shows("Headlines") && shows("Eroded") && !shows("Signage");
    }
    assert!(alone, "at some width the row has room for the first collection and the tag, not for every collection");
}

#[test]
fn a_collection_with_a_name_longer_than_the_row_leaves_room_for_the_family_s_tag() {
    let (fonts, ledger) = (temp_folder("long-chip"), temp_folder("long-chip-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let long = "Everything the studio has ever set a headline in, sorted by the year it was first used and by who chose it";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let faces = super::view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        let collection = library.marks.create_collection(long, 2).expect("the collection is made");
        library.marks.add_to_collection(collection, &faces).expect("the font is collected");
        let tag = library.marks.create_tag("Eroded", 0).expect("the tag is made");
        library.marks.add_to_tag(tag, &faces).expect("the font is tagged");
    }
    list_alone(&shared);
    fx.room(vec2(540.0, 720.0)).settle();
    fx.settle();
    let row = family_tile(&fx, "Hack").rect;
    let chip = |text: &str| fx.texts().iter().find(|painted| painted.text == text && row.contains(painted.rect.center())).cloned();
    let collection = chip(long).unwrap_or_else(|| panic!("the row shows the collection: {:?}", seen(&fx)));
    assert!(collection.elided && row.contains_rect(collection.rect), "its name is cut to what the tag leaves of the row: {collection:?} in {row:?}");
    let tag = chip("Eroded").unwrap_or_else(|| panic!("the row shows the tag beside it: {:?}", seen(&fx)));
    assert!(!tag.elided && tag.rect.left() > collection.rect.right(), "after the collection: {tag:?}");
}

#[test]
fn a_favourite_s_star_keeps_its_place_and_size_whether_or_not_the_tile_shows_its_star_action() {
    use craft::i18n::Direction;
    use craft::theme::Size;

    let (fonts, ledger) = (temp_folder("favourite-star"), temp_folder("favourite-star-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let select = |name: &str| {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, name));
    };
    select("Hack");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ToggleFavourite, FireSource::Key);
    // The details pane has a favourite star of its own.
    shared.borrow().as_ref().expect("open").settings.lock().update(|prefs| prefs.details.auto_open = false);
    fx.advance(1.0);
    let away = craft::egui::pos2(1.0, 1.0);
    let cases = [
        (Layout::List, Direction::Ltr, Size::Compact),
        (Layout::List, Direction::Rtl, Size::Compact),
        (Layout::List, Direction::Ltr, Size::Comfortable),
        (Layout::Tiles, Direction::Ltr, Size::Compact),
        (Layout::Tiles, Direction::Rtl, Size::Comfortable),
    ];
    for (layout, direction, density) in cases {
        let case = format!("{layout:?} {direction:?} {density:?}");
        let rtl = direction == Direction::Rtl;
        shared.borrow_mut().as_mut().expect("open").view.layout = layout;
        fx.direction(direction).density(density);
        select("Ubuntu");
        fx.frame(vec![pointer::moved(away)]).settle();
        fx.settle();
        let tile = family_tile(&fx, "Hack").rect;
        let rest = star_corner_icons(&mut fx, tile, rtl);
        assert_eq!(rest.len(), 1, "{case}: at rest the favourite shows its star: {rest:?}");
        let rest = rest[0];
        let in_place = |fx: &mut Fixture, state: &str, action: bool| {
            let icons = star_corner_icons(fx, tile, rtl);
            assert!(!icons.is_empty(), "{case}, {state}: the star shows");
            for icon in &icons {
                let moved = icon.center().distance(rest.center());
                let grown = (icon.size() - rest.size()).length();
                assert!(moved < 0.5 && grown < 0.5, "{case}, {state}: the star keeps its place and size: {icons:?}, at rest {rest:?}");
            }
            if action {
                let action = fx.by_label("Remove Hack from Favourites").unwrap_or_else(|| panic!("{case}, {state}: the star action shows")).rect;
                // Icons lie on whole pixels, so on each axis the star may stand half a pixel off the centre.
                let off = (action.center() - rest.center()).abs().max_elem();
                assert!(off < 0.51, "{case}, {state}: the star is centred on its action: {action:?}, {rest:?}");
            }
        };
        for (state, at) in [
            ("hovered", tile.center()),
            ("hovered at the edge", tile.left_top() + vec2(1.0, 1.0)),
            ("hovered at the other edge", tile.right_bottom() - vec2(1.0, 1.0)),
        ] {
            fx.frame(vec![pointer::moved(at)]).settle();
            in_place(&mut fx, state, true);
        }
        fx.frame(vec![pointer::moved(away)]).settle();
        select("Hack");
        fx.settle();
        in_place(&mut fx, "selected", true);
        select("Ubuntu");
        fx.settle();
        if layout == Layout::List && !rtl {
            // The menu opens at the pointer, clear of the star's corner.
            let at = tile.left_center() + vec2(60.0, 0.0);
            fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
            fx.frame(vec![pointer::secondary(at, false)]);
            fx.settle();
            assert!(menu_has_compare(&fx), "the family's menu is open");
            in_place(&mut fx, "under its menu", false);
            fx.key(Key::Escape, Modifiers::NONE).settle();
            select("Ubuntu");
            fx.frame(vec![pointer::moved(away)]).settle();
        }
    }
}

#[test]
fn filter_chips_too_many_for_one_line_go_on_the_next() {
    let (fonts, ledger) = (temp_folder("chip-lines"), temp_folder("chip-lines-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let names: Vec<String> = (0..8).map(|n| format!("/gone/Folder {n}")).collect();
    shared.borrow_mut().as_mut().expect("open").view.filters.sources = names.clone();
    list_alone(&shared);
    fx.room(vec2(420.0, 720.0)).settle();
    fx.settle();
    let mut tops = std::collections::BTreeSet::new();
    for name in &names {
        let chip = fx.texts().iter().find(|painted| painted.text == *name).cloned();
        let chip = chip.unwrap_or_else(|| panic!("{name} shows: {:?}", seen(&fx)));
        assert!(chip.rect.right() <= 420.0, "{name} is inside the window: {chip:?}");
        tops.insert(chip.rect.top().round() as i32);
    }
    assert!(tops.len() > 1, "the chips take more than one line: {tops:?}");
}

#[test]
fn a_favourite_s_star_lies_on_its_star_action_to_the_pixel_at_fractional_scales() {
    use craft::i18n::Direction;

    let (fonts, ledger) = (temp_folder("star-scales"), temp_folder("star-scales-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let select = |name: &str| {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, name));
    };
    select("Hack");
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ToggleFavourite, FireSource::Key);
    shared.borrow().as_ref().expect("open").settings.lock().update(|prefs| prefs.details.auto_open = false);
    select("Ubuntu");
    list_alone(&shared);
    fx.advance(1.0);
    for direction in [Direction::Ltr, Direction::Rtl] {
        for scale in [1.1, 1.25, 1.5, 1.75] {
            for width in [400.0, 433.3, 517.7, 641.9] {
                let case = format!("{direction:?}, scale {scale}, {width} wide");
                fx.direction(direction).pixels_per_point(scale).room(vec2(width, 720.0));
                fx.frame(vec![pointer::moved(craft::egui::pos2(1.0, 1.0))]).settle();
                let tile = family_tile(&fx, "Hack").rect;
                let rest = star_corner_icons(&mut fx, tile, direction == Direction::Rtl);
                assert_eq!(rest.len(), 1, "{case}: one star at rest: {rest:?}");
                fx.frame(vec![pointer::moved(tile.center())]).settle();
                assert!(fx.by_label("Remove Hack from Favourites").is_some(), "{case}: the row shows its star action");
                let both = star_corner_icons(&mut fx, tile, direction == Direction::Rtl);
                assert!(!both.is_empty(), "{case}: the star shows");
                for icon in &both {
                    let off = (icon.min - rest[0].min).abs().max_elem().max((icon.max - rest[0].max).abs().max_elem());
                    assert!(off * scale < 0.1, "{case}: {both:?} against {rest:?}");
                }
            }
        }
    }
}

#[test]
fn a_small_card_shows_the_whole_reason_and_the_family_s_name() {
    use craft::theme::Size;

    let (fonts, ledger) = (temp_folder("problem-card"), temp_folder("problem-card-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    add_twice(&mut fx, &shared, &fonts, LONG_NAME, &named(LONG_NAME));
    {
        let mut held = shared.borrow_mut();
        let view = &mut held.as_mut().expect("open").view;
        view.layout = Layout::Tiles;
        view.size = 12.0;
    }
    let words = LibraryWords::default();
    let word = words.problem_duplicates.as_str();
    for density in [Size::Compact, Size::Comfortable] {
        for width in [268.0, 300.0, 340.0, 400.0] {
            fx.density(density).room(vec2(width, 720.0)).settle();
            fx.settle();
            let card = family_tile(&fx, LONG_NAME).rect;
            let part = |text: &str| fx.texts().iter().find(|painted| painted.text == text && card.contains_rect(painted.rect)).cloned();
            let reason = part(word).unwrap_or_else(|| panic!("{density:?} {width}: no reason: {:?}", seen(&fx)));
            assert!(!reason.elided, "{density:?} {width}: the reason is cut: {reason:?} in {card:?}");
            let name = part(LONG_NAME).unwrap_or_else(|| panic!("{density:?} {width}: no name: {:?}", seen(&fx)));
            assert!(!name.rect.intersects(reason.rect), "{density:?} {width}: {name:?} and {reason:?}");
        }
    }
}

#[test]
fn a_card_with_a_problem_still_says_that_characters_are_missing() {
    use craft::i18n::Direction;
    use craft::theme::Size;

    let (fonts, ledger) = (temp_folder("problem-missing"), temp_folder("problem-missing-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    add_twice(&mut fx, &shared, &fonts, LONG_NAME, &named(LONG_NAME));
    {
        let mut held = shared.borrow_mut();
        let view = &mut held.as_mut().expect("open").view;
        view.layout = Layout::Tiles;
        view.size = 12.0;
        view.sample = "Hack あ".to_owned();
    }
    let words = LibraryWords::default();
    let missing = words.missing_chars.text(1, "1").to_string();
    for direction in [Direction::Ltr, Direction::Rtl] {
        for (density, width) in [(Size::Compact, 300.0), (Size::Comfortable, 340.0)] {
            fx.direction(direction).density(density).room(vec2(width, 720.0)).settle();
            fx.settle();
            let card = family_tile(&fx, LONG_NAME).rect;
            let part = |text: &str| fx.texts().iter().find(|painted| painted.text.contains(text) && card.contains_rect(painted.rect)).cloned();
            let case = format!("{direction:?}, {density:?}, {width}");
            let count = part(&missing).unwrap_or_else(|| panic!("{case}: the card counts the missing character: {:?}", seen(&fx)));
            let reason = part(words.problem_duplicates.as_str()).unwrap_or_else(|| panic!("{case}: no reason: {:?}", seen(&fx)));
            assert!(!reason.elided && !reason.rect.intersects(count.rect), "{case}: {reason:?} and {count:?}");
        }
    }
}

#[test]
fn a_dimmed_family_s_reason_is_painted_at_full_strength() {
    let (fonts, ledger) = (temp_folder("problem-dim"), temp_folder("problem-dim-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    add_twice(&mut fx, &shared, &fonts, LONG_NAME, &named(LONG_NAME));
    let words = LibraryWords::default();
    let word = words.problem_duplicates.as_str();
    let before = chip_fills(&mut fx, word);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.sample = "漢字".to_owned();
        library.show_unfit = true;
    }
    fx.settle();
    fx.settle();
    assert!(on_screen(&fx, words.hide_unfit.as_str()), "the families can't show the sample: {:?}", seen(&fx));
    let dimmed = chip_fills(&mut fx, word);
    assert!(!dimmed.is_empty() && dimmed == before, "the reason's chip isn't faded: {before:?}, {dimmed:?}");
}

#[test]
fn no_text_says_a_font_the_system_kept_active_could_not_be_activated() {
    let (fonts, ledger) = (temp_folder("kept-words"), temp_folder("kept-words-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    fx.room(vec2(1400.0, 900.0)).settle();
    for refuse in [false, true] {
        if refuse {
            fake.fail(fonts.0.join("Hack-Regular.ttf"), OsError::Failed("busy".to_owned()));
        }
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, "Hack"));
            library.run(fx.ctx(), LibraryCommand::ToggleActive, FireSource::Key);
            assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        }
        fx.settle();
    }
    settle_until(&mut fx, |fx| seen(fx).iter().any(|text| text.starts_with("Couldn't be activated")));
    assert!(!fake.registered().is_empty(), "the system kept it");
    let said: Vec<String> = seen(&fx).into_iter().filter(|text| text.contains("ouldn't be activated")).collect();
    assert!(said.iter().any(|text| text.starts_with("1 font ")), "the notice says what is wrong: {:?}", seen(&fx));
    assert!(said.iter().any(|text| text.starts_with("Couldn't ")), "the style's line says what is wrong: {:?}", seen(&fx));
    assert!(said.iter().all(|text| text.contains("or deactivated")), "a false reason: {said:?}");
}

#[test]
fn a_font_the_system_would_not_deactivate_is_not_said_to_be_refused_activation() {
    let (fonts, ledger) = (temp_folder("problem-off"), temp_folder("problem-off-ledger"));
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let run = |fx: &mut Fixture, command: LibraryCommand| {
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, "Hack"));
            library.run(fx.ctx(), command, FireSource::Key);
            assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
        }
        fx.settle();
    };
    run(&mut fx, LibraryCommand::ToggleActive);
    assert!(!fake.registered().is_empty(), "Hack is active");
    fake.fail(fonts.0.join("Hack-Regular.ttf"), OsError::Failed("busy".to_owned()));
    run(&mut fx, LibraryCommand::ToggleActive);
    assert!(!fake.registered().is_empty(), "the system kept it");
    let tile = family_tile(&fx, "Hack");
    let (name, why) = {
        let tree = fx.tree();
        (tree.name_of(tile.node).unwrap_or_default().to_owned(), tree.description_of(tile.node).unwrap_or_default().to_owned())
    };
    assert!(why.contains("deactivated"), "the row says what is wrong: {why}");
    for said in [&name, &why] {
        assert!(!["refused to activate", "Not activated", "aren't active"].iter().any(|text| said.contains(text)), "the reason is false: {said}");
    }

    // The longest reason shows whole on the smallest cards too.
    let word = LibraryWords::default().problem_failed.as_str().to_owned();
    {
        let mut held = shared.borrow_mut();
        let view = &mut held.as_mut().expect("open").view;
        view.layout = Layout::Tiles;
        view.size = 12.0;
    }
    for density in [craft::theme::Size::Compact, craft::theme::Size::Comfortable] {
        fx.density(density).room(vec2(340.0, 720.0)).settle();
        fx.settle();
        let card = family_tile(&fx, "Hack").rect;
        let reason = fx.texts().iter().find(|painted| painted.text == word && card.contains_rect(painted.rect)).cloned();
        assert!(reason.is_some_and(|reason| !reason.elided), "{density:?}: the reason shows whole on {card:?}: {:?}", seen(&fx));
    }
}

#[test]
fn a_long_name_gives_way_to_the_reason_its_family_needs_attention_in_a_narrow_list() {
    let (fonts, ledger) = (temp_folder("problem-long"), temp_folder("problem-long-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    add_twice(&mut fx, &shared, &fonts, LONG_NAME, &named(LONG_NAME));
    let words = LibraryWords::default();
    let word = words.problem_duplicates.as_str();
    for (direction, width) in
        [craft::i18n::Direction::Ltr, craft::i18n::Direction::Rtl].into_iter().flat_map(|direction| [(direction, 400.0), (direction, 300.0)])
    {
        fx.direction(direction).room(vec2(width, 720.0)).settle();
        fx.settle();
        let row = family_tile(&fx, LONG_NAME).rect;
        let part = |text: &str| fx.texts().iter().find(|painted| painted.text == text && row.contains_rect(painted.rect)).cloned();
        let name = part(LONG_NAME).unwrap_or_else(|| panic!("the row at {width} shows the name: {:?}", seen(&fx)));
        let reason = part(word).unwrap_or_else(|| panic!("the row at {width} says why: {:?}", seen(&fx)));
        assert!(name.elided && !reason.elided, "at {width} the name is cut and the reason whole: {name:?}, {reason:?}");
        assert!(!name.rect.intersects(reason.rect), "side by side at {width}: {name:?}, {reason:?}");
    }
}

/// On macOS the menu bar takes Show Details' key while a widget has the focus, so the command comes
/// from the menu.
#[test]
fn show_details_from_the_menu_bar_hides_the_pane_it_shows_wherever_the_keys_are() {
    let (fonts, ledger) = (temp_folder("details-bar"), temp_folder("details-bar-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let shows = |fx: &Fixture| fx.by_label("Details").is_some();
    let show_details = |fx: &mut Fixture| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ShowDetails, FireSource::Menu);
        fx.settle();
    };
    assert!(!shows(&fx), "nothing is selected");
    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(MULTI_CLICK_TIME).settle();
    fx.settle();
    assert!(shows(&fx), "selecting a family opens the pane");
    show_details(&mut fx);
    assert!(!shows(&fx), "Show Details hides it");
    show_details(&mut fx);
    assert!(shows(&fx), "and shows it again, with the keys in it");
    show_details(&mut fx);
    assert!(!shows(&fx), "and hides it from there");
    show_details(&mut fx);
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::Find, FireSource::Menu);
    fx.settle();
    show_details(&mut fx);
    assert!(!shows(&fx), "and from the search field");
}

#[test]
fn show_details_is_checked_in_the_menu_bar_while_a_family_s_details_are_on_screen() {
    let (fonts, ledger) = (temp_folder("details-check"), temp_folder("details-check-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let mut checked = |shared: &Shared| {
        commands.update(shared.borrow().as_ref().expect("open"), &words);
        commands.states().get(&LibraryCommand::ShowDetails.into()).and_then(CommandState::is_checked)
    };
    assert_eq!(checked(&shared), Some(false), "nothing is selected");
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    fx.settle();
    assert_eq!(checked(&shared), Some(true), "the pane shows the selected family");
    let run = |fx: &mut Fixture, command: LibraryCommand| {
        shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Key);
        fx.settle();
    };
    run(&mut fx, LibraryCommand::Compare);
    assert_eq!(checked(&shared), Some(false), "the pane shows the comparison");
    run(&mut fx, LibraryCommand::Compare);
    fx.room(vec2(420.0, 720.0)).settle();
    fx.settle();
    assert!(fx.by_label("Details").is_none(), "the pane gives way in a narrow window");
    assert_eq!(checked(&shared), Some(false));
}

#[test]
fn show_details_in_a_family_s_menu_opens_that_family_over_the_one_that_shows_and_has_no_check_mark() {
    let (fonts, ledger) = (temp_folder("details-row-menu"), temp_folder("details-row-menu-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.command_state(LibraryCommand::ShowDetails, CommandState::new().checked(true));
    let hack = family_tile(&fx, "Hack");
    fx.click(&hack).advance(MULTI_CLICK_TIME).settle();
    fx.settle();
    assert!(fx.by_label("Details").is_some(), "the pane shows Hack");
    // Once over Hack, and once over the family the pane then shows.
    for _ in 0..2 {
        let name = "Ubuntu";
        fx.advance(1.0);
        let at = family_tile(&fx, name).center();
        fx.frame(vec![pointer::moved(at), pointer::secondary(at, true)]);
        fx.frame(vec![pointer::secondary(at, false)]);
        fx.settle();
        assert!(menu_has_show_details(&fx), "the menu's Show Details is a plain item: {:?}", seen(&fx));
        let item = menu_item(&fx, "Show Details");
        fx.click(&item).settle();
        run_fired(&mut fx, &shared);
        fx.settle();
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert_eq!(library.details_family(), Some(family(library, name)), "the pane shows the menu's family");
    }
}

#[test]
fn show_details_while_comparing_leaves_the_details_pane_as_it_is_for_after_the_comparison() {
    for auto_open in [true, false] {
        let (fonts, ledger) = (temp_folder("details-compare"), temp_folder("details-compare-ledger"));
        let prefs = settings();
        prefs.lock().update(|prefs| prefs.details.auto_open = auto_open);
        let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs);
        let run = |fx: &mut Fixture, command: LibraryCommand, source: FireSource| {
            shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, source);
            fx.settle();
        };
        let details = |shared: &Shared| shared.borrow().as_ref().expect("open").details_family().is_some();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, "Hack"));
        }
        fx.settle();
        assert_eq!(details(&shared), auto_open);
        run(&mut fx, LibraryCommand::Compare, FireSource::Key);
        for source in [FireSource::Menu, FireSource::Key] {
            run(&mut fx, LibraryCommand::ShowDetails, source);
        }
        run(&mut fx, LibraryCommand::Compare, FireSource::Key);
        assert!(!shared.borrow().as_ref().expect("open").comparing());
        assert_eq!(details(&shared), auto_open, "compare mode leaves the pane as it was");

        // Enter on a family of the comparison's own page takes the keys to the pane there.
        run(&mut fx, LibraryCommand::ShowComparison, FireSource::Menu);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.compare.selection = Selection::single(family(library, "Hack"));
        }
        fx.settle();
        shared.borrow_mut().as_mut().expect("open").open_details();
        fx.settle();
        assert!(details(&shared), "the comparison's page shows its family's details");
        run(&mut fx, LibraryCommand::CloseComparison, FireSource::Key);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.selection = Selection::single(family(library, "Ubuntu"));
        }
        fx.settle();
        assert_eq!(details(&shared), auto_open, "and back in the library the setting still decides");
    }
}

use std::collections::{BTreeMap, BTreeSet};

/// `font` as an uncompressed WOFF file, which the format allows.
fn woff(font: &[u8]) -> Vec<u8> {
    let be32 = |at: usize| u32::from_be_bytes([font[at], font[at + 1], font[at + 2], font[at + 3]]);
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let (mut directory, mut data) = (Vec::new(), Vec::new());
    for record in (0..tables).map(|i| 12 + 16 * i) {
        let (start, len) = (be32(record + 8) as usize, be32(record + 12) as usize);
        directory.extend_from_slice(&font[record..record + 4]);
        for number in [(44 + 20 * tables + data.len()) as u32, len as u32, len as u32] {
            directory.extend_from_slice(&number.to_be_bytes());
        }
        directory.extend_from_slice(&font[record + 4..record + 8]);
        data.extend_from_slice(&font[start..start + len]);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    let mut out = b"wOFF".to_vec();
    out.extend_from_slice(&font[..4]);
    out.extend_from_slice(&((44 + directory.len() + data.len()) as u32).to_be_bytes());
    out.extend_from_slice(&(tables as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&(font.len() as u32).to_be_bytes());
    out.extend_from_slice(&[0, 1, 0, 0]);
    out.extend_from_slice(&[0; 20]);
    out.extend(directory);
    out.extend(data);
    out
}

/// An export takes the file Copy CSS names for each font, the active one, and a web font kit takes
/// another of the font's files when it can't hold that one.
#[test]
fn an_export_takes_the_active_file_and_a_kit_another_one_when_it_can_t_hold_it() {
    let (fonts, ledger) = (temp_folder("export-shown"), temp_folder("export-shown-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let web = fonts.0.join("Web").join("Hack-Web-Regular.woff");
    std::fs::create_dir_all(web.parent().expect("a folder")).expect("the folder is made");
    std::fs::write(&web, woff(HACK_REGULAR)).expect("the web font is written");
    wait_for_files(&mut fx, &shared, std::slice::from_ref(&web));
    list_first(&mut fx, &shared, &web);
    activate_hack(&mut fx, &shared);
    list_first(&mut fx, &shared, &fonts.0.join("Hack-Regular.ttf"));
    let collection = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        assert!(active_from(library, "Hack", &web), "the web font is active");
        let id = library.marks.create_collection("Code", 0).expect("the collection is made");
        let faces = view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(id), faces))));
        id
    };
    fx.settle();

    let (files, kit) = (temp_folder("export-shown-files"), temp_folder("export-shown-kit"));
    let outcome = export_collection(&mut fx, &shared, super::export::Kind::Files, collection, files.0.clone());
    assert_eq!(outcome.fonts, 1, "{outcome:?}");
    assert!(files.0.join("Hack-Web-Regular.woff").is_file(), "the active file is copied: {outcome:?}");

    shared.borrow_mut().as_mut().expect("open").exports.outcome = None;
    let outcome = export_collection(&mut fx, &shared, super::export::Kind::WebKit, collection, kit.0.clone());
    assert_eq!((outcome.fonts, outcome.skipped.len()), (1, 0), "no font is left out: {outcome:?}");
    assert!(kit.0.join("Hack-Regular.woff2").is_file(), "the kit is made from the file it can hold: {outcome:?}");
}

#[test]
fn an_export_takes_another_copy_of_a_font_whose_listed_file_is_away() {
    let (fonts, other, ledger) = (temp_folder("export-away"), temp_folder("export-away-other"), temp_folder("export-away-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    let listed = other.0.join("Hack-Away.ttf");
    add_folder_with(&mut fx, &shared, &other, &listed, HACK_REGULAR);
    list_first(&mut fx, &shared, &listed);
    let collection = {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let id = library.marks.create_collection("Code", 0).expect("the collection is made");
        let faces = view::faces_of(&library.snapshot, &[family(library, "Hack")]);
        library.ask(Action::Marks(Request::Edit(Edit::Add(Mark::Collection(id), faces))));
        id
    };
    fx.settle();
    std::fs::remove_dir_all(&other.0).expect("the folder goes away");
    for (kind, file) in [(super::export::Kind::Files, "Hack-Regular.ttf"), (super::export::Kind::WebKit, "Hack-Regular.woff2")] {
        let into = temp_folder("export-away-into");
        shared.borrow_mut().as_mut().expect("open").exports.outcome = None;
        let outcome = export_collection(&mut fx, &shared, kind, collection, into.0.clone());
        assert_eq!((outcome.fonts, outcome.failed.len()), (1, 0), "{outcome:?}");
        assert!(into.0.join(file).is_file(), "the copy that is there is used: {outcome:?}");
    }
}

/// The file the sheet of `command` reads for the family `name`, in the place shown.
fn printed_file(fx: &mut Fixture, shared: &Shared, name: &str, command: LibraryCommand) -> PathBuf {
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.printing.set_discover(Arc::new(Vec::new));
        let key = family(library, name);
        library.selection = Selection::single(key.clone());
        if command == LibraryCommand::PrintComparison && library.compare.members().is_empty() {
            library.add_to_comparison(vec![key]);
        }
    }
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), command, FireSource::Menu);
    fx.settle();
    let request = shared.borrow().as_ref().expect("open").printing.open_request().expect("the Print dialog opens");
    let cancel = fx.by_label("Cancel").expect("the dialog can be closed");
    fx.click(&cancel).settle();
    request.styles[request.shown].path.clone()
}

#[test]
fn a_font_stays_active_while_it_moves_to_a_folder_s_copy() {
    let fake = Arc::new(Fake::default());
    let (_fx, shared, folder, _held) = library_with_a_folder_of_copies("folder-stays-on", &fake);
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    library.change_activation(&Target::View(View::Folder(folder)), super::activation::Change::Activate);
    assert!(library.activation.wait_idle(READ_WAIT), "the worker is done");
    // The window hasn't heard from the library or the worker since: the app could quit now.
    assert_eq!(fake.registered().len(), 2, "both fonts are active: {:?}", fake.registered());
}

#[test]
fn activating_again_in_all_fonts_while_a_font_moves_keeps_the_folder_s_copy() {
    let fake = Arc::new(Fake::default());
    // With the worker done with the move, and with the move still waiting for it.
    for wait in [true, false] {
        let (mut fx, shared, folder, _held) = library_with_a_folder_of_copies("folder-then-all", &fake);
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.change_activation(&Target::View(View::Folder(folder.clone())), super::activation::Change::Activate);
            if wait {
                assert!(library.activation.wait_idle(READ_WAIT), "the worker is done");
            }
            library.place = Place::Library(View::All);
            let both = vec![family(library, "Hack"), family(library, "Ubuntu")];
            library.change_activation(&Target::Families(both), super::activation::Change::Activate);
        }
        let moved = |library: &Library| ["Hack", "Ubuntu"].iter().all(|name| active_from(library, name, &folder));
        settle_library_until(&mut fx, &shared, moved);
        assert!(moved(shared.borrow().as_ref().expect("open")), "both are active from the folder's copies, wait {wait}");
        assert!(shared.borrow().as_ref().expect("open").problem().is_none(), "nothing went wrong");
    }
}

/// A move to the trash, confirmed while a font is on its way from one file to another, turns the
/// font off only when none of its files stays.
#[test]
fn a_font_on_its_way_to_another_file_is_turned_off_only_when_no_file_of_its_own_stays() {
    const FROM: &str = "Hack-Regular.ttf";
    const TO: &str = "B/Hack-Regular.ttf";
    const THIRD: &str = "C/Hack-Regular.ttf";
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Third {
        None,
        Listed,
        Hidden,
        /// On its way to the trash with an earlier move.
        Going,
    }
    // Whether the font is active from the old file, the files that leave, the font's third copy, and
    // the file it ends active from.
    let cases: [(bool, &[&str], Third, Option<&str>); 9] = [
        (true, &[FROM], Third::None, Some(TO)),
        (true, &[TO], Third::None, Some(FROM)),
        (true, &[TO], Third::Listed, Some(FROM)),
        (true, &[FROM, TO], Third::None, None),
        (true, &[FROM, TO], Third::Listed, Some(THIRD)),
        (true, &[FROM, TO], Third::Hidden, Some(THIRD)),
        (true, &[FROM, TO], Third::Going, None),
        (false, &[TO], Third::None, Some(FROM)),
        (false, &[FROM, TO], Third::None, None),
    ];
    for (at, (active, leaves, third, ends)) in cases.into_iter().enumerate() {
        let name = format!("active before: {active}, leaving: {leaves:?}, third copy: {third:?}");
        let fake = Arc::new(Fake::default());
        let (mut fx, shared, _, folders) = library_with_a_folder_of_copies(&format!("folder-divert-{at}"), &fake);
        let bin = temp_folder(&format!("folder-divert-{at}-bin"));
        let file = |name: &str| folders[0].0.join(name);
        let hack = first_face(shared.borrow().as_ref().expect("open"), "Hack").id;
        let trash = Arc::new(HeldTrash { bin: FolderTrash(bin.0.clone()), held: true.into() });
        if third != Third::None {
            add_fonts(&mut fx, &shared, &[file(THIRD)], HACK_REGULAR);
        }
        if third == Third::Hidden {
            shared.borrow_mut().as_mut().expect("open").hide_copy(hack, &file(THIRD));
            let hidden = |library: &Library| !library.snapshot.hidden_copies(first_face(library, "Hack")).is_empty();
            settle_library_until(&mut fx, &shared, hidden);
            assert!(hidden(shared.borrow().as_ref().expect("open")), "{name}: the third copy is hidden");
        }
        if third == Third::Going {
            {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                library.set_trasher(trash.clone());
                library.place = Place::Library(View::Folder(folders[0].0.join("C")));
                let key = family(library, "Hack");
                library.ask(Action::AskTrash(vec![key]));
            }
            fx.settle();
            let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
            fx.click(&confirm).settle();
        }
        if !active {
            {
                let mut held = shared.borrow_mut();
                let library = held.as_mut().expect("open");
                library.change_activation(&Target::Faces(vec![hack]), super::activation::Change::Deactivate);
                assert!(library.activation.wait_idle(READ_WAIT), "the worker handles the request");
            }
            fx.settle();
        }

        // The worker is changing the font over when the answer comes.
        let gate = fake.hold();
        let turned_off = {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.place = Place::Library(View::All);
            library.use_copy(hack, &file(TO));
            let leaving: Vec<PathBuf> = leaves.iter().map(|name| file(name)).collect();
            // What the move would deactivate: a font active from one of its files, or on its way to one from none.
            let mut off = BTreeSet::from_iter((!active || leaves.contains(&FROM)).then_some(hack));
            let asks = library.divert(|path| leaving.iter().any(|leaves| leaves == path), &mut off);
            let turned_off = !off.is_empty();
            library.change_activation(&Target::Faces(off.into_iter().collect()), super::activation::Change::Deactivate);
            library.activate_each(asks);
            turned_off
        };
        drop(gate);
        assert_eq!(turned_off, ends.is_none(), "{name}: whether the font is to be deactivated");
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
        fx.settle();
        trash.held.store(false, std::sync::atomic::Ordering::SeqCst);
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        for from in [FROM, TO, THIRD] {
            assert_eq!(active_from(library, "Hack", &file(from)), ends == Some(from), "{name}: active from {from}");
        }
        assert!(library.problem().is_none(), "{name}: nothing went wrong");
    }
}

#[test]
fn activating_a_folder_s_font_whose_file_was_just_deleted_says_so_and_leaves_an_active_font_on() {
    for active in [false, true] {
        let (fonts, ledger) = (temp_folder("folder-gone"), temp_folder("folder-gone-ledger"));
        let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
        if active {
            activate_hack(&mut fx, &shared);
            assert!(active_from(shared.borrow().as_ref().expect("open"), "Hack", &old), "the other copy is active");
        }
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            library.place = Place::Library(View::Folder(new.parent().expect("in a folder").to_path_buf()));
            std::fs::remove_file(&new).expect("the folder's copy is deleted");
            let hack = family(library, "Hack");
            library.change_activation(&Target::Families(vec![hack]), super::activation::Change::Activate);
        }
        settle_library_until(&mut fx, &shared, |library| library.problem().is_some());
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        let Some(Problem::CopyUnused(unused)) = library.problem() else { panic!("the window says the folder's file wasn't used, active {active}") };
        assert_eq!((unused.gone, unused.elsewhere), (usize::from(!active), usize::from(active)), "and what became of the font");
        assert_eq!(active_from(library, "Hack", &old), active, "the font is as it was");
    }
}

#[test]
fn a_font_left_active_on_its_other_file_is_not_counted_as_activated() {
    let (fonts, ledger) = (temp_folder("folder-gone-count"), temp_folder("folder-gone-count-ledger"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    activate_hack(&mut fx, &shared);
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let _ = library.activation.take_outcome();
    std::fs::remove_file(&new).expect("the folder's copy is deleted");
    let folder = View::Folder(new.parent().expect("in a folder").to_path_buf());
    library.change_activation(&Target::View(folder), super::activation::Change::Activate);
    let outcome = next_outcome(library);
    assert_eq!(outcome, Some(super::activation::Outcome { activate: true, done: 0, skipped: 1 }));
    assert!(active_from(library, "Hack", &old), "the font is active as before");
}

/// Adds the folder `other`, which holds the font file `file`, to the library.
fn add_folder_with(fx: &mut Fixture, shared: &Shared, other: &TempFolder, file: &std::path::Path, font: &[u8]) -> craft_font_library::MarkId {
    std::fs::write(file, font).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").add_folders(vec![other.0.clone()]);
    wait_for_files(fx, shared, &[file.to_path_buf()]);
    let held = shared.borrow();
    let folders = &held.as_ref().expect("open").marks().data().folders;
    folders.iter().find(|folder| folder.path == other.0).map(|folder| folder.id).expect("the folder is in the library")
}

/// The worker finishes while the Remove Folder prompt is open.
#[test]
fn a_font_turned_on_while_the_remove_prompt_is_open_does_not_go_off_unsaid() {
    let fake = Arc::new(Fake::default());
    let (fonts, other, ledger) = (temp_folder("prompt-open"), temp_folder("prompt-open-other"), temp_folder("prompt-open-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let (old, new) = (fonts.0.join("Hack-Regular.ttf"), other.0.join("Hack-Regular.ttf"));
    let folder = add_folder_with(&mut fx, &shared, &other, &new, HACK_REGULAR);
    list_first(&mut fx, &shared, &new);
    let gate = fake.hold();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        let key = family(library, "Hack");
        library.change_activation(&Target::Families(vec![key]), super::activation::Change::Activate);
        library.ask(Action::AskRemove(folder));
    }
    fx.settle();
    fx.settle();
    drop(gate);
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
    fx.settle();
    let confirm = fx.by_label("Remove").expect("the prompt's button");
    fx.click(&confirm).settle();
    fx.settle();
    let counted = seen(&fx).iter().any(|text| text.contains("1 ") && text.contains("deactivated"));
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
    fx.settle();
    let on = active_from(shared.borrow().as_ref().expect("open"), "Hack", &old);
    assert!(counted || on, "the font is on, or the prompt says it goes off: {:?}", fake.registered());
}

/// A font asked for without a file, whose first copy goes to the trash before it is active.
#[test]
fn trashing_the_copy_an_activation_would_use_leaves_the_font_active_from_the_other() {
    let fake = Arc::new(Fake::default());
    let (fonts, other, ledger) = (temp_folder("trash-first"), temp_folder("trash-first-other"), temp_folder("trash-first-ledger"));
    let bin = temp_folder("trash-first-bin");
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let (old, new) = (fonts.0.join("Hack-Regular.ttf"), other.0.join("Hack-Regular.ttf"));
    add_folder_with(&mut fx, &shared, &other, &new, HACK_REGULAR);
    list_first(&mut fx, &shared, &new);
    let gate = fake.hold();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.set_trasher(Arc::new(FolderTrash(bin.0.clone())));
        let key = family(library, "Hack");
        library.change_activation(&Target::Families(vec![key.clone()]), super::activation::Change::Activate);
        library.place = Place::Library(View::Folder(other.0.clone()));
        library.ask(Action::AskTrash(vec![key]));
    }
    fx.settle();
    assert!(!on_screen(&fx, DEACTIVATES), "the prompt turns no font off: {:?}", seen(&fx));
    let confirm = fx.by_label("Move to Trash").expect("the prompt's button");
    fx.click(&confirm).settle();
    drop(gate);
    settle_until(&mut fx, |_| !new.exists() && registered_files(&fake).contains(&old));
    assert!(!new.exists(), "the copy went to the trash");
    assert!(registered_files(&fake).contains(&old), "the font is active from the copy that stays");
}

#[test]
fn taking_away_the_copy_a_font_is_on_its_way_to_leaves_it_active_from_its_old_file() {
    type Take = fn(&mut Library, craft_font_library::MarkId, craft_font_library::FaceId, &std::path::Path);
    let ways: [(&str, Take); 2] = [
        ("Remove Folder", |library, folder, _, _| library.remove_folder(folder)),
        ("Hide This Copy", |library, _, face, path| library.hide_copy(face, path)),
    ];
    for (name, take) in ways {
        let fake = Arc::new(Fake::default());
        let (fonts, other, ledger) = (temp_folder("way-taken"), temp_folder("way-taken-other"), temp_folder("way-taken-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        activate_hack(&mut fx, &shared);
        let (old, new) = (fonts.0.join("Hack-Regular.ttf"), other.0.join("Hack-Regular.ttf"));
        let folder = add_folder_with(&mut fx, &shared, &other, &new, HACK_REGULAR);
        // The worker is changing the font over.
        let gate = fake.hold();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = first_face(library, "Hack").id;
            library.use_copy(hack, &new);
            take(library, folder, hack, &new);
        }
        drop(gate);
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "{name}: the worker is done");
        fx.settle();
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert!(active_from(library, "Hack", &old), "{name}: the font is active from the file that stays: {:?}", fake.registered());
        assert_eq!(fake.registered().len(), 1, "{name}: {:?}", fake.registered());
        assert!(library.problem().is_none(), "{name}: nothing went wrong");
    }
}

/// A font is asked for without naming a file, and one of its two files is taken away before it is
/// active: it ends active from the file that stays, whichever of them the library lists first.
#[test]
fn taking_away_a_copy_while_a_font_is_turned_on_leaves_it_active_from_the_other() {
    for (hide, first_goes) in [(false, true), (false, false), (true, true), (true, false)] {
        let name = format!("hidden: {hide}, the copy listed first goes: {first_goes}");
        let fake = Arc::new(Fake::default());
        let (fonts, other, ledger) = (temp_folder("first-taken"), temp_folder("first-taken-other"), temp_folder("first-taken-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        let (old, new) = (fonts.0.join("Hack-Regular.ttf"), other.0.join("Hack-Regular.ttf"));
        let folder = add_folder_with(&mut fx, &shared, &other, &new, HACK_REGULAR);
        list_first(&mut fx, &shared, if first_goes { &new } else { &old });
        let gate = fake.hold();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let hack = first_face(library, "Hack").id;
            let key = family(library, "Hack");
            library.change_activation(&Target::Families(vec![key]), super::activation::Change::Activate);
            if hide {
                library.hide_copy(hack, &new);
            } else {
                library.remove_folder(folder);
            }
        }
        drop(gate);
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "{name}: the worker is done");
        fx.settle();
        let held = shared.borrow();
        let library = held.as_ref().expect("open");
        assert!(active_from(library, "Hack", &old), "{name}: {:?}", fake.registered());
        assert_eq!(fake.registered().len(), 1, "{name}: {:?}", fake.registered());
        assert!(library.problem().is_none(), "{name}: nothing went wrong");
    }
}

/// The file a font is asked for is on a drive that is away, so the font stays on from its old file:
/// it goes off when that one leaves, and only then.
#[test]
fn a_font_asked_for_from_a_file_that_is_away_goes_off_with_its_old_file_only() {
    let fake = Arc::new(Fake::default());
    let (fonts, other, ledger) = (temp_folder("way-away"), temp_folder("way-away-other"), temp_folder("way-away-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    activate_hack(&mut fx, &shared);
    let (old, new) = (fonts.0.join("Hack-Regular.ttf"), other.0.join("Hack-Regular.ttf"));
    add_folder_with(&mut fx, &shared, &other, &new, HACK_REGULAR);
    std::fs::remove_dir_all(&other.0).expect("the drive goes away");
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| !library.status().unavailable.is_empty());
    let gate = fake.hold();
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        assert!(!library.status().unavailable.is_empty(), "the library knows that the drive is away");
        let hack = first_face(library, "Hack").id;
        // The worker is busy with another font, so this one waits.
        let ubuntu = family(library, "Ubuntu");
        library.change_activation(&Target::Families(vec![ubuntu]), super::activation::Change::Activate);
        library.use_copy(hack, &new);
        for leaves in [false, true] {
            let mut off = BTreeSet::from_iter(leaves.then_some(hack));
            let asks = library.divert(|path| leaves && path == old, &mut off);
            assert_eq!(off.contains(&hack), leaves, "the old file leaves: {leaves}");
            assert!(asks.is_empty(), "the old file leaves: {leaves}: {asks:?}");
        }
    }
    drop(gate);
}

#[test]
fn removing_a_folder_counts_and_turns_off_a_font_on_its_way_to_its_only_file_there() {
    for named in [true, false] {
        let fake = Arc::new(Fake::default());
        let (fonts, other, ledger) = (temp_folder("way-only"), temp_folder("way-only-other"), temp_folder("way-only-ledger"));
        let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
        let only = other.0.join("Icons.ttf");
        let folder = add_folder_with(&mut fx, &shared, &other, &only, EGUI_ICONS);
        let gate = fake.hold();
        {
            let mut held = shared.borrow_mut();
            let library = held.as_mut().expect("open");
            let face = library.snapshot.files.iter().find(|file| file.key.path == only).map(|file| file.faces[0].id).expect("the font is listed");
            if named {
                library.use_copy(face, &only);
            } else {
                library.change_activation(&Target::Faces(vec![face]), super::activation::Change::Activate);
            }
            library.ask(Action::AskRemove(folder));
        }
        fx.settle();
        fx.settle();
        let counted = seen(&fx).iter().any(|text| text.contains("1 ") && text.contains("deactivated"));
        assert!(counted, "the prompt counts the font, asked for by its file: {named}: {:?}", seen(&fx));
        let confirm = fx.by_label("Remove").expect("the prompt's button");
        fx.click(&confirm).settle();
        drop(gate);
        assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker is done");
        assert!(fake.registered().is_empty(), "the font is off, asked for by its file: {named}: {:?}", fake.registered());
    }
}

#[test]
fn a_font_whose_folder_s_file_was_gone_is_not_mentioned_after_deactivate_all() {
    let (fonts, ledger) = (temp_folder("folder-gone-off"), temp_folder("folder-gone-off-ledger"));
    let (mut fx, shared, _, new) = library_with_two_copies(&fonts, &ledger);
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        std::fs::remove_file(&new).expect("the folder's copy is deleted");
        let folder = View::Folder(new.parent().expect("in a folder").to_path_buf());
        library.change_activation(&Target::View(folder), super::activation::Change::Activate);
        library.deactivate_all();
    }
    fx.settle();
    activate_hack(&mut fx, &shared);
    settle_library_until(&mut fx, &shared, |library| !library.snapshot.files.iter().any(|file| file.key.path == new));
    fx.settle();
    let held = shared.borrow();
    assert_eq!(held.as_ref().expect("open").problem(), None, "the later activation went well");
}

#[test]
fn deactivating_many_fonts_says_so_in_the_status_bar_until_the_system_let_go_of_them() {
    let (fonts, ledger) = (temp_folder("deactivate-many"), temp_folder("deactivate-many-ledger"));
    for at in 10..22 {
        std::fs::write(fonts.0.join(format!("H{at}.ttf")), hack_named(&format!("Hk{at}"))).expect("a font is written");
    }
    let fake = Arc::new(Fake::default());
    let (mut fx, shared) = open_library(&fonts, &ledger, &fake);
    let all: Vec<FamilyKey> = shared.borrow().as_ref().expect("open").snapshot.families.iter().map(|family| family.key.clone()).collect();
    let change = |change| shared.borrow_mut().as_mut().expect("open").change_activation(&Target::Families(all.clone()), change);
    change(super::activation::Change::Activate);
    assert!(shared.borrow().as_ref().expect("open").activation.wait_idle(READ_WAIT), "the worker handles the request");
    fx.settle();
    assert_eq!(fake.registered().len(), all.len(), "every font is active");
    let says = |fx: &Fixture| fx.texts().iter().any(|painted| painted.text.starts_with("Deactivating fonts"));
    assert!(!says(&fx), "nothing is under way");

    // The system is slow to let go of the fonts.
    let working = || shared.borrow().as_ref().expect("open").working();
    let gate = fake.hold();
    change(super::activation::Change::Deactivate);
    settle_until(&mut fx, says);
    assert!(says(&fx), "the status bar says what goes on: {:?}", seen(&fx));
    assert!(working(), "an update waits for it before it closes the app");
    drop(gate);
    settle_until(&mut fx, |fx| !says(fx));
    assert!(!says(&fx), "it is over: {:?}", seen(&fx));
    assert!(fake.registered().is_empty(), "every font is off");
}

/// A library over `fonts` with 60 fonts in two files each, and those files.
fn library_with_sixty_duplicates(fonts: &TempFolder, ledger: &TempFolder) -> (Fixture, Shared, Vec<PathBuf>) {
    let (mut fx, shared) = open_library(fonts, ledger, &Arc::new(Fake::default()));
    let mut copies = Vec::new();
    for by in 1..=60 {
        let paths = ["A", "B"].map(|folder| fonts.0.join(folder).join(format!("Ubuntu{by:02}.ttf")));
        for path in &paths {
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
            std::fs::write(path, edited_by(UBUNTU_LIGHT, by)).expect("a font is written");
        }
        copies.extend(paths);
    }
    shared.borrow().as_ref().expect("open").service.rescan();
    settle_library_until(&mut fx, &shared, |library| copies.iter().all(|path| read_as_on_disk(library, path)));
    (fx, shared, copies)
}

/// The copy whose check box or button has the focus on the Duplicates page.
fn focused_copy(fx: &Fixture, copies: &[PathBuf]) -> Option<usize> {
    let tree = fx.tree();
    let path = tree.description_of(tree.focused_key())?;
    copies.iter().position(|copy| copy.display().to_string() == path)
}

#[test]
fn tab_goes_on_from_a_clicked_path_in_the_duplicates_and_back_past_the_top_of_the_view() {
    let (fonts, ledger) = (temp_folder("duplicates-back"), temp_folder("duplicates-back-ledger"));
    let (mut fx, shared, ..) = library_with_sixty_duplicates(&fonts, &ledger);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let list = shared.borrow_mut().as_mut().expect("open").duplicates();
    let order: Vec<PathBuf> = list.iter().flat_map(|duplicate| duplicate.copies.iter().map(|copy| copy.path.clone())).collect();
    let over = (Room::Window.size() / 2.0).to_pos2();
    fx.frame(vec![pointer::moved(over), pointer::wheel(-3000.0)]).settle();
    // The first copy in view.
    let boxes = |fx: &Fixture| {
        let texts = fx.texts();
        order.iter().position(|copy| texts.iter().any(|text| text.text == copy.display().to_string()))
    };
    let first = boxes(&fx).unwrap_or_else(|| panic!("copies are in view: {:?}", seen(&fx)));
    assert!(first > 20, "the list is far down: {first}");
    let click = |fx: &mut Fixture, copy: usize| {
        let path = order[copy].display().to_string();
        let at = fx.texts().iter().find(|text| text.text == path).map(|text| text.rect.left_top() + vec2(4.0, 4.0)).expect("in view");
        fx.frame(vec![pointer::moved(at), pointer::press(at)]);
        fx.frame(vec![pointer::release(at)]).settle();
        assert!(fx.focused_stop().is_some(), "the click gives the path the focus");
    };
    // A path takes the focus from a click, to be selected, but Tab passes over it.
    click(&mut fx, first);
    fx.key(Key::Tab, Modifiers::NONE).settle();
    assert_eq!(focused_copy(&fx, &order), Some(first + 1), "Tab goes on at the next copy");
    let first = boxes(&fx).expect("copies are in view");
    click(&mut fx, first);
    for copy in (first - 8..=first).rev() {
        fx.key(Key::Tab, Modifiers::SHIFT).settle();
        let name = {
            let tree = fx.tree();
            tree.name_of(tree.focused_key()).unwrap_or_default().to_string()
        };
        assert!(name.contains(&order[copy].display().to_string()), "Shift+Tab goes back to the button of copy {copy}, not to {name:?}");
        fx.key(Key::Tab, Modifiers::SHIFT).settle();
        assert_eq!(focused_copy(&fx, &order), Some(copy), "and then to its check box");
    }
}

#[test]
fn tab_from_the_path_of_the_last_copy_drawn_goes_to_the_next_copy() {
    let (fonts, ledger) = (temp_folder("duplicates-last"), temp_folder("duplicates-last-ledger"));
    let (mut fx, shared, ..) = library_with_sixty_duplicates(&fonts, &ledger);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let list = shared.borrow_mut().as_mut().expect("open").duplicates();
    let order: Vec<PathBuf> = list.iter().flat_map(|duplicate| duplicate.copies.iter().map(|copy| copy.path.clone())).collect();
    let over = (Room::Window.size() / 2.0).to_pos2();
    let shown = |fx: &Fixture, copy: usize| {
        let path = order[copy].display().to_string();
        fx.texts().iter().find(|text| text.text == path).map(|text| text.rect.left_top() + vec2(4.0, 4.0))
    };
    let last = |fx: &Fixture| (0..order.len()).rev().find(|&copy| shown(fx, copy).is_some()).expect("copies are drawn");
    // Scrolls on until a click reaches the path of the last copy drawn.
    let reached = (0..80).find_map(|_| {
        fx.frame(vec![pointer::moved(over), pointer::wheel(-10.0)]).settle();
        let copy = last(&fx);
        let at = shown(&fx, copy)?;
        fx.frame(vec![pointer::moved(at), pointer::press(at)]);
        fx.frame(vec![pointer::release(at)]).settle();
        let tree = fx.tree();
        let on = tree.name_of(tree.focused_key()).unwrap_or_default().to_string();
        (on == "File" && last(&fx) == copy && copy % 2 == 1 && copy + 1 < order.len()).then_some(copy)
    });
    let copy = reached.expect("the last path drawn is in view");
    fx.key(Key::Tab, Modifiers::NONE).settle();
    assert_eq!(focused_copy(&fx, &order), Some(copy + 1), "Tab goes on at the next copy, from {copy}");
}

#[test]
fn tab_from_the_path_of_the_last_copy_of_the_list_does_not_go_back_to_that_copy() {
    let (fonts, ledger) = (temp_folder("duplicates-end"), temp_folder("duplicates-end-ledger"));
    let (mut fx, shared, ..) = library_with_sixty_duplicates(&fonts, &ledger);
    open_settings_page(&mut fx, &shared, "Duplicates");
    let list = shared.borrow_mut().as_mut().expect("open").duplicates();
    let order: Vec<PathBuf> = list.iter().flat_map(|duplicate| duplicate.copies.iter().map(|copy| copy.path.clone())).collect();
    let last = order.len() - 1;
    let path = order[last].display().to_string();
    let over = (Room::Window.size() / 2.0).to_pos2();
    let shown = |fx: &Fixture| fx.texts().iter().find(|text| text.text == path).map(|text| text.rect.left_top() + vec2(4.0, 4.0));
    for _ in 0..40 {
        if shown(&fx).is_some() {
            break;
        }
        fx.frame(vec![pointer::moved(over), pointer::wheel(-3000.0)]).settle();
    }
    let at = shown(&fx).expect("the end of the list is in view");
    fx.frame(vec![pointer::moved(at), pointer::press(at)]);
    fx.frame(vec![pointer::release(at)]).settle();
    assert!(fx.focused_stop().is_some(), "the click gives the path the focus");
    fx.key(Key::Tab, Modifiers::NONE).settle();
    assert_ne!(focused_copy(&fx, &order), Some(last), "Tab goes forward, not back to the button of the copy it came from");
}

#[test]
fn a_long_duplicates_list_is_read_only_for_its_page_and_draws_only_what_is_in_view() {
    let (fonts, ledger) = (temp_folder("duplicates-many"), temp_folder("duplicates-many-ledger"));
    let (mut fx, shared, copies) = library_with_sixty_duplicates(&fonts, &ledger);

    open_settings_page(&mut fx, &shared, "Library");
    assert!(!shared.borrow().as_ref().expect("open").duplicates.was_listed(), "another page leaves the duplicates unread");

    settings_page(&mut fx, "Duplicates");
    fx.settle();
    let listed = shared.borrow_mut().as_mut().expect("open").duplicates().len();
    assert_eq!(listed, 60, "each font is listed");
    let painted = |fx: &Fixture| -> Vec<usize> {
        let texts = fx.texts();
        (0..copies.len()).filter(|&at| texts.iter().any(|text| text.text == copies[at].display().to_string())).collect()
    };
    let first = painted(&fx);
    assert!(!first.is_empty() && first.len() < copies.len() / 2, "the rows in view are drawn: {first:?} of {}", copies.len());

    // Tab goes through the copies in order, those never in view too.

    let mut reached = std::collections::BTreeSet::new();
    let mut left = 0;
    while left < 12 && reached.len() < copies.len() {
        fx.key(Key::Tab, Modifiers::NONE).settle();
        let tree = fx.tree();
        let path = tree.description_of(tree.focused_key()).unwrap_or_default();
        let copy = copies.iter().position(|copy| copy.display().to_string() == path);
        left = if copy.is_some_and(|at| reached.insert(at)) { 0 } else { left + 1 };
    }
    assert_eq!(reached.len(), copies.len(), "every copy is reached: {reached:?}");

    let over = Room::Window.size() / 2.0;
    for _ in 0..40 {
        fx.frame(vec![pointer::moved(over.to_pos2()), pointer::wheel(-2000.0)]).settle();
    }
    let last = painted(&fx);
    assert!(!last.is_empty() && last.iter().all(|at| !first.contains(at)), "the end of the list is reached: {last:?}");
}

/// The settings' About page with a newer version on offer, which the app can install itself when `installs`.
fn about_with_an_update(what: &str, installs: bool) -> (Fixture, Shared, [TempFolder; 2]) {
    use craft::update::release::Release;
    use craft::update::updater::{ScreenCheck, Updater};

    use crate::updates::Updates;

    let folders = [temp_folder(what), temp_folder(&format!("{what}-ledger"))];
    let (mut fx, shared) = open_library(&folders[0], &folders[1], &Arc::new(Fake::default()));
    let release = Release {
        tag: "v99.0.0".into(),
        version: "99.0.0".parse().ok(),
        name: "FontCraft v99.0.0".into(),
        html_url: "https://github.com/storytold/fontcraft/releases/tag/v99.0.0".into(),
        ..Release::default()
    };
    let updater = Updater::scripted_for_tests(Updates::app(), "0.0.1", ScreenCheck::available(release.clone(), installs));
    shared.borrow_mut().as_mut().expect("open").updates = Updates::scripted(updater, &release, installs);
    open_settings_page(&mut fx, &shared, "About");
    (fx, shared, folders)
}

#[test]
fn the_about_page_looks_for_an_update_and_installs_the_one_it_finds() {
    let (mut fx, shared, _folders) = about_with_an_update("update", true);
    assert!(!on_screen(&fx, "Update and Restart"), "nothing was looked for yet");
    let check = fx.by_label("Check for Updates").unwrap_or_else(|| panic!("the page looks for updates: {:?}", seen(&fx)));
    fx.click(&check).settle();
    run_fired(&mut fx, &shared);
    settle_until(&mut fx, |fx| on_screen(fx, "Update and Restart"));
    assert!(fx.texts().iter().any(|painted| painted.text.contains("99.0.0")), "the new version is named: {:?}", seen(&fx));

    // The commands of the page's buttons, which an automation client fires as well.
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::RestartToUpdate, FireSource::Pointer);
    fx.settle();
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::InstallUpdate, FireSource::Pointer);
    fx.settle();
    let held = shared.borrow();
    let updates = &held.as_ref().expect("open").updates;
    assert!(updates.offer().is_none(), "the update installs, and is not offered again meanwhile");
    // The status follows the installation, which turns it into the update that waits for the app to close
    // and not into one that is still on offer.
    assert_eq!(*updates.status(), craft::update::updater::Status::Installing, "{:?}", seen(&fx));
}

#[test]
fn restarting_for_an_update_says_once_that_the_close_is_no_ordinary_one() {
    use craft::update::release::Release;
    use craft::update::updater::Updater;

    use crate::updates::{Offer, Updates};

    let (mut fx, shared, _folders) = about_with_an_update("update-restart", true);
    let release = Release { tag: "v99.0.0".into(), version: "99.0.0".parse().ok(), ..Release::default() };
    let mut updater = Updater::ready_for_tests(Updates::app(), "0.0.1", release.clone(), || Ok(()));
    // The status says that the update is ready, as after an installation, so Restart is on offer.
    updater.check_now();
    shared.borrow_mut().as_mut().expect("open").updates = Updates::scripted(updater, &release, true);
    fx.settle();
    let closes = || shared.borrow_mut().as_mut().expect("open").updates.take_close();
    assert!(!closes(), "a ready update waits for the user");
    let pending = || shared.borrow().as_ref().expect("open").updates.pending();
    assert!(!pending(), "nothing for a hidden window to run a pass for");
    shared.borrow_mut().as_mut().expect("open").updates.take(Offer::Restart);
    // A window hidden in the tray runs no pass of its own, so it is asked for one.
    assert!(pending());
    fx.settle();
    assert!(!pending(), "once the pass has run");
    // The tray would keep an app that isn't told so, and the update would never install.
    assert!(closes());
    assert!(!closes(), "a later close by the user goes to the tray again");
}

#[test]
fn a_copy_that_cannot_replace_itself_offers_the_download() {
    let (mut fx, shared, _folders) = about_with_an_update("update-download", false);
    shared.borrow_mut().as_mut().expect("open").updates.check_now();
    settle_until(&mut fx, |fx| on_screen(fx, "Download"));
    assert_eq!(shared.borrow().as_ref().expect("open").updates.offer(), Some(crate::updates::Offer::Download), "{:?}", seen(&fx));
}

#[test]
fn the_features_tab_scrolls_its_list_and_not_the_pane_while_the_header_leaves_it_room() {
    let (fonts, ledger) = (temp_folder("features-list-scrolls"), temp_folder("features-list-scrolls-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    fx.room(vec2(1300.0, 420.0));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Features);
    }
    settle_until(&mut fx, |fx| !feature_ticks(fx).is_empty());
    let tab = |fx: &Fixture| fx.by_label("Features").expect("the tab is shown").rect;
    let before = tab(&fx);
    fx.frame(vec![pointer::moved(before.center()), pointer::wheel(-200.0)]).settle();
    assert_eq!(tab(&fx), before, "the tabs stay in place");
    let first = feature_ticks(&fx)[0].rect;
    fx.frame(vec![pointer::moved(first.center()), pointer::wheel(-200.0)]).settle();
    assert!(feature_ticks(&fx)[0].rect.top() < first.top(), "the list scrolled");
    assert_eq!(tab(&fx), before, "the tabs stay in place while the list scrolls");
}

#[test]
fn the_features_tab_is_no_taller_than_the_pane_s_view_when_the_header_does_not_fit_it() {
    let (fonts, ledger) = (temp_folder("features-short-pane"), temp_folder("features-short-pane-ledger"));
    let (mut fx, shared) = open_library(&fonts, &ledger, &Arc::new(Fake::default()));
    // A pane whose view shows the header and the tab strip, but not with the pane's padding above and under the
    // tab body as well.
    fx.room(vec2(1300.0, 170.0));
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
        library.settings.lock().update(|prefs| prefs.details.tab = DetailsTab::Features);
    }
    settle_until(&mut fx, |fx| !feature_ticks(fx).is_empty());
    fx.settle();
    let pane = fx.by_label("Details").expect("the pane shows").rect;
    let strip = fx.by_label("Features").expect("the tab is shown").rect;
    // The pane scrolls as far as it goes. The tab body fills one view, so the pane scrolls by the header above it and
    // no further: a body that grew with the pane's content would add the header's height again.
    for _ in 0..4 {
        fx.frame(vec![pointer::moved(strip.center()), pointer::wheel(-2000.0)]).settle();
    }
    let moved = strip.top() - fx.by_label("Features").expect("the tab is still shown").rect.top();
    assert!(moved > 0.0, "the tab body takes a view of its own, so the pane scrolls: {moved}");
    assert!(moved <= strip.bottom() - pane.top(), "the pane scrolls no further than the header ({moved}) in {pane:?}, strip {strip:?}");
}
