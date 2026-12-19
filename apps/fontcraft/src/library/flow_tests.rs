//! The library in a headless window: a folder of two fonts, a new collection, one family added to
//! it the way the family menu adds it, the collection's view, and the collection activated
//! through its context menu's command.

use std::cell::RefCell;
use std::path::PathBuf;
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
use craft_font_activation::{Fake, OsError};
use craft_font_library::{FamilyKey, MarksStore, Standing, View};
use epaint_default_fonts::{EGUI_ICONS, HACK_REGULAR, UBUNTU_LIGHT};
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
pub(super) struct TempFolder(pub(super) PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Shared = Rc<RefCell<Option<Library>>>;

/// The window the app shows over `library`: the sidebar beside the families, and the dialogs.
fn window(
    library: Shared,
    host: Arc<Host>,
    settings: SharedSettings<Prefs>,
    mut store: Arc<dyn Installer>,
) -> impl FnMut(&mut craft::egui::Ui) + 'static {
    let mut look = crate::look::SuiteLook::memory();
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
        crate::settings::show(ui, library, settings, &mut look, &mut store, &language);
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
pub(super) fn temp_folder(what: &str) -> TempFolder {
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
    let mut fx = Fixture::new(window(Rc::clone(&shared), Arc::clone(&host), settings.clone(), store));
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
    (fx, shared)
}

/// The key of the family named `name`.
fn family(library: &Library, name: &str) -> FamilyKey {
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
    let row = fx.by_label(&name).expect("the collection is in the sidebar");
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
fn run_fired(fx: &mut Fixture, shared: &Shared) {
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
fn edited(font: &[u8]) -> Vec<u8> {
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let mut font = font.to_vec();
    let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
    let record = (0..tables).map(|i| 12 + 16 * i).find(|&r| &font[r..r + 4] == b"glyf").expect("a glyf table");
    let (offset, len) = (be32(&font, record + 8) as usize, be32(&font, record + 12) as usize);
    font[offset + len / 2] ^= 1;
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
fn the_activation_commands_are_off_for_a_selection_of_installed_families() {
    let (fonts, ledger, system) = (temp_folder("installed-only"), temp_folder("installed-only-ledger"), temp_folder("installed-only-system"));
    let fake = Arc::new(Fake::default());
    let (_fx, shared, icons) = open_over_installed(&fonts, &ledger, &system, &fake);
    let mut held = shared.borrow_mut();
    let library = held.as_mut().expect("open");
    let words = LibraryWords::default();
    let mut commands = Commands::default();
    let activate = |commands: &Commands| commands.states().get(&LibraryCommand::Activate.into()).cloned().expect("Activate has a state");

    library.selection = Selection::single(icons);
    commands.update(library, &words);
    let off = CommandState::new().enabled(false).hint(words.installed_always.as_str());
    assert_eq!(activate(&commands), off, "Activate is off and says why");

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

/// The menu item named `name` of the menu open in `fx`.
fn menu_item(fx: &Fixture, name: &str) -> craft::ui::testing::Target {
    let tree = fx.tree();
    let node = tree.keys().into_iter().find(|&key| tree.name_of(key) == Some(name) && tree.role_of(key) == Some(Role::MENU_ITEM));
    node.and_then(|node| fx.target(node)).unwrap_or_else(|| panic!("the menu has {name}: {:?}", seen(fx)))
}

/// The sidebar row whose name starts with `start`, and its name.
fn sidebar_row(fx: &Fixture, start: &str) -> Option<(craft::ui::testing::Target, String)> {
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
    shared.borrow_mut().as_mut().expect("open").run(fx.ctx(), LibraryCommand::ShowDetails, FireSource::Key);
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
    let mut fx = Fixture::new(window(Rc::clone(&shared), Arc::clone(&host), settings.clone(), Arc::new(NoStore)));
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
    settle_until(&mut fx, |fx| on_screen(fx, "1 font couldn't be activated."));
    assert!(on_screen(&fx, "1 style couldn't be activated"), "the header names the refusal: {:?}", seen(&fx));
    assert!(on_screen(&fx, "Couldn't be activated. The system says the font file is damaged."), "the style's block says why: {:?}", seen(&fx));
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
    let text = "Sphinx of black quartz, judge my vow. Pack my box with five dozen liquor jugs. How vexingly quick daft zebras jump!";
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.view.layout = crate::prefs::Layout::Tiles;
        library.view.sample = text.to_owned();
        library.view.size = 14.0;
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

/// Records the files handed to the trash, each with how many fonts the activation backend still
/// held as it was handed over.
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
                Ok(None)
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
fn settle_library_until(fx: &mut Fixture, shared: &Shared, done: impl Fn(&Library) -> bool) {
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
    assert!(fx.texts().iter().any(|painted| painted.text.starts_with("Saved 1 page")), "a note says what was saved: {:?}", seen(&fx));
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
    let app_root = crate::look::SuiteLook::memory().root(fx.ctx()).clone();
    fx.root(app_root);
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

/// A library over `fonts` with Hack in two files: the one the fixture writes in the folder, and
/// a copy in its subfolder `New` changed a day later, once the library lists both.
fn library_with_two_copies(fonts: &TempFolder, ledger: &TempFolder) -> (Fixture, Shared, PathBuf, PathBuf) {
    let (old, new) = (fonts.0.join("Hack-Regular.ttf"), fonts.0.join("New").join("Hack-Regular.ttf"));
    std::fs::create_dir_all(new.parent().expect("a folder")).expect("the folder is made");
    std::fs::write(&new, HACK_REGULAR).expect("a font is written");
    let day_after = std::time::SystemTime::now() + Duration::from_secs(86_400);
    std::fs::File::options().write(true).open(&new).and_then(|file| file.set_modified(day_after)).expect("the new copy is dated");
    let (mut fx, shared) = open_library_with(fonts, ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    settle_library_until(&mut fx, &shared, |library| {
        [&old, &new].iter().all(|path| library.snapshot.files.iter().any(|file| file.key.path == **path))
    });
    (fx, shared, old, new)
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
    shared.borrow_mut().as_mut().expect("open").ask(Action::DeleteCopies(ticked.into_iter().collect()));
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
    shared.borrow_mut().as_mut().expect("open").ask(Action::DeleteCopies(vec![old.clone(), new.clone()]));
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
        library.ask(Action::DeleteCopies(vec![new.clone()]));
    }
    fx.settle();
    fx.settle();

    assert!(new.is_file(), "the only copy on disk stays");
    let held = shared.borrow();
    let outcome = held.as_ref().expect("open").duplicates.outcome.clone().expect("the page says why");
    assert_eq!(outcome.deleted, 0, "nothing is deleted");
    assert!(outcome.refused.is_some_and(|why| why.contains("last copy")), "the reason names the last copy");
}

#[test]
fn deleting_a_file_outside_the_library_is_refused_and_deletes_nothing() {
    let (fonts, ledger, other) =
        (temp_folder("duplicates-outside"), temp_folder("duplicates-outside-ledger"), temp_folder("duplicates-outside-other"));
    let (mut fx, shared, old, new) = library_with_two_copies(&fonts, &ledger);
    let stranger = other.0.join("Hack-Regular.ttf");
    std::fs::write(&stranger, HACK_REGULAR).expect("a font is written");
    shared.borrow_mut().as_mut().expect("open").ask(Action::DeleteCopies(vec![new.clone(), stranger.clone()]));
    fx.settle();
    fx.settle();

    assert!(stranger.is_file() && new.is_file() && old.is_file(), "no file is deleted");
    let held = shared.borrow();
    let outcome = held.as_ref().expect("open").duplicates.outcome.clone().expect("the page says why");
    assert_eq!(outcome.deleted, 0, "nothing is deleted");
    assert!(outcome.refused.is_some_and(|why| why.contains(&stranger.display().to_string())), "the reason names the file");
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
fn the_glyphs_tab_s_style_choice_is_off_for_a_family_of_one_style() {
    let (fonts, ledger) = (temp_folder("glyph-one-style"), temp_folder("glyph-one-style-ledger"));
    let prefs = settings();
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), prefs.clone());
    {
        let mut held = shared.borrow_mut();
        let library = held.as_mut().expect("open");
        library.selection = Selection::single(family(library, "Hack"));
    }
    prefs.lock().update(|prefs| prefs.details.tab = DetailsTab::Glyphs);
    settle_until(&mut fx, |fx| fx.by_label("!, U+0021").is_some());
    let tabs = fx.by_label("Styles").expect("the details pane's tabs").rect;
    let choices: Vec<_> = fx
        .by_role(Role::COMBO_BOX)
        .into_iter()
        .filter(|select| select.rect.top() > tabs.bottom() && fx.tree().name_of(select.node) == Some("Style"))
        .collect();
    assert!(!choices.is_empty(), "the Glyphs tab has its style choice: {:?}", seen(&fx));
    assert!(choices.iter().all(|choice| fx.tree().is_disabled_key(choice.node)), "Hack has one style, so there is nothing to choose");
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
fn the_duplicates_page_keeps_its_buttons_in_place_while_the_copies_scroll_under_them() {
    let (fonts, ledger) = (temp_folder("duplicates-scroll"), temp_folder("duplicates-scroll-ledger"));
    // Enough copies to run past the window, few enough not to slow the tests beside it.
    let copies: Vec<PathBuf> = (0..12).map(|at| fonts.0.join(format!("Copy {at:02}")).join("Hack-Regular.ttf")).collect();
    for copy in &copies {
        std::fs::create_dir_all(copy.parent().expect("a folder")).expect("the folder is made");
        std::fs::write(copy, HACK_REGULAR).expect("a font is written");
    }
    let (mut fx, shared) = open_library_with(&fonts, &ledger, &Arc::new(Fake::default()), Vec::new(), settings());
    settle_library_until(&mut fx, &shared, |library| copies.iter().all(|path| library.snapshot.files.iter().any(|file| file.key.path == *path)));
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
