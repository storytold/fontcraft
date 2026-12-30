//! The app: the services it installs (the Host, settings, the suite's appearance) and the window's shell over its views.

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft::dialogs::service::{FilePanels, FileService};
use craft::egui::{Context, Ui, ViewportCommand, ViewportId};
use craft::host::{Files, Jobs, ThreadJobs, Wake};
use craft::i18n::{Direction, I18n, Lang};
use craft::keymap::KeymapCommands;
use craft::platform::open::Intake;
use craft::prelude::{AppInfo, Host};
use craft::settings::{SaveStatus, SharedSettings};
use craft::ui::contract::CommandSet as _;
use craft::ui::fonts::EmbeddedFace;
use craft::ui::runtime::commands::{CommandInput, QuitCommand};
use craft::ui::runtime::env::{Env, WindowKey};
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::runtime::windows::WindowHost;
use craft::ui::runtime::words::CommonWords;
use craft::ui::shell::app::ShellApp;
use craft::ui::shell::embed::CloseDecision;
use craft::ui::shell::{AppShell, Slot, SlotSize, WindowDialogs};

use crate::fonts::{FontsView, ForDocuments};
use crate::language::Language;
use crate::library::commands::{Commands, LibraryCommand};
use crate::library::{self, Library};
use crate::look::SuiteLook;
use crate::menus::Menus;
use crate::prefs::{self, DataPlace, Prefs};
use crate::remote::{FontsPanelWords, install_interface_fonts};
use crate::startup::autostart;
use crate::tray::{Pick, Tray};
use crate::words::{self, LibraryWords};

/// craft-fonts' interface faces (build.rs); empty unless built with `CRAFT_FONTS_DIR`.
static CRAFT_FONTS: &[EmbeddedFace] = include!(concat!(env!("OUT_DIR"), "/craft_fonts.rs"));

/// How soon a hidden window asks for a pass again while work or an update is under way.
const HIDDEN_PASS: Duration = Duration::from_millis(250);

/// What the window shows. The shell hands it to each region it lays out.
pub struct Views {
    fonts: FontsView,
    library: Library,
}

/// What the Host is made of, kept to make it again in another language.
struct HostParts {
    app: AppInfo,
    i18n: Arc<I18n>,
    settings: SharedSettings<Prefs>,
    jobs: Arc<dyn Jobs>,
    files: Arc<dyn Files>,
}

impl HostParts {
    /// The Host in `lang`, with the command labels in it too.
    fn host(&self, lang: Lang) -> Host {
        Host::builder(self.app.clone())
            .i18n(Arc::clone(&self.i18n))
            .lang(lang)
            .commands(Arc::new(KeymapCommands::new(Arc::clone(&self.i18n), lang)))
            .settings(Arc::new(self.settings.clone()))
            .jobs(Arc::clone(&self.jobs))
            .files(Arc::clone(&self.files))
            .build()
    }

    /// The text direction of `lang`.
    fn direction(&self, lang: Lang) -> Direction {
        if self.i18n.rtl(lang) { Direction::Rtl } else { Direction::Ltr }
    }
}

/// The app `run` drives.
pub struct FontCraft {
    ctx: Context,
    host: Arc<Host>,
    parts: HostParts,
    language: Language,
    settings: SharedSettings<Prefs>,
    look: SuiteLook,
    direction: Direction,
    /// The native folder picker, which runs on the main thread.
    panels: FilePanels,
    views: Views,
    /// The library commands' states, handed to the runtime each frame.
    commands: Commands,
    menus: Menus,
    tray: Tray,
}

impl FontCraft {
    /// Builds the app on `ctx`, where the runtime is installed already. With `in_tray` its window
    /// starts in the system tray or menu bar, while the setting to close there is on.
    pub fn new(ctx: &Context, in_tray: bool) -> Self {
        autostart::renew();
        let place = prefs::data_place();
        let mut app = FontCraft::over(
            ctx,
            prefs::open(),
            SuiteLook::open(ctx, &place),
            |ctx, words| Tray::new(ctx, in_tray, words),
            |ctx| FontsView::new(ctx, &place),
            Library::new,
        );
        // Settings that keep nothing are a test's or a trial's, which asks nothing of the network.
        if place != DataPlace::Nowhere {
            app.views.library.updates.check_at_start();
        }
        app
    }

    /// The app over its `settings` and the suite's `look`, with the `tray` and the views that `fonts` and
    /// `library` make in the interface language.
    fn over(
        ctx: &Context,
        settings: SharedSettings<Prefs>,
        look: SuiteLook,
        tray: impl FnOnce(&Context, Arc<LibraryWords>) -> Tray,
        fonts: impl FnOnce(&Context) -> FontsView,
        library: impl FnOnce(&Context, &str, SharedSettings<Prefs>) -> Library,
    ) -> Self {
        let i18n = Arc::new(words::catalogs());
        let app = AppInfo { id: prefs::SETTINGS_ID, name: crate::NAME, version: env!("CARGO_PKG_VERSION") };
        let wake = ctx.clone();
        let (files, panels) = FileService::new(Wake::new(move || wake.request_repaint()));
        // The language the user chose, else the system's, among the ones the catalogs offer.
        let chosen = Language::new(Arc::clone(&i18n), &settings.lock().get().interface.language);
        let lang = chosen.lang();
        let parts = HostParts { app, i18n: Arc::clone(&i18n), settings: settings.clone(), jobs: Arc::new(ThreadJobs), files: Arc::new(files) };
        let host = parts.host(lang);
        let tray = tray(ctx, host.words().set());
        let language = host.language_code().to_owned();
        let direction = parts.direction(lang);
        install_interface_fonts(ctx, &language, CRAFT_FONTS);
        let fonts = fonts(ctx);
        let mut library = library(ctx, &language, settings.clone());
        library.set_collections(fonts.collections());
        library.set_class_hints(fonts.class_hints());
        library.set_index(fonts.index());
        let mut commands = Commands::default();
        commands.language(&chosen);
        FontCraft {
            ctx: ctx.clone(),
            host: Arc::new(host),
            parts,
            language: chosen,
            settings,
            look,
            direction,
            panels,
            views: Views { fonts, library },
            commands,
            menus: Menus::new(i18n, lang),
            tray,
        }
    }

    /// Carries out what the tray's menu asked for the fonts, shows the window when the app has to
    /// ask or report something about it, and brings the menu up to date. `blocked` is as for
    /// [`Tray::logic`].
    fn serve_tray(&mut self, ctx: &Context, picks: Vec<Pick>, blocked: bool) {
        if !self.tray.has_icon() {
            return;
        }
        // No pass reads the library for a window that isn't on screen.
        if !WindowHost::of(ctx).visible() {
            let focused = ctx.input(|input| input.raw.focused);
            self.views.library.sync(focused);
        }
        for pick in picks {
            self.views.library.tray_pick(ctx, pick);
        }
        if self.views.library.tray_needs_window() {
            self.tray.bring_forward(ctx, blocked);
        }
        if self.views.library.tray_watching() {
            // The worker's last wake may come before it counts as idle.
            ctx.request_repaint_after(HIDDEN_PASS);
        }
        self.refresh_tray_menu();
    }

    fn refresh_tray_menu(&mut self) {
        if self.tray.has_icon() {
            let menu = self.views.library.tray_menu();
            self.tray.set_menu(menu);
        }
    }

    /// Switches the interface to `lang` at once: the words and command labels the Host gives,
    /// the text direction, the interface fonts for its script, the menus, and how the library
    /// sorts and searches names.
    fn switch_language(&mut self, lang: Lang) {
        self.commands.language(&self.language);
        if lang == self.host.lang() {
            return;
        }
        self.host = Arc::new(self.parts.host(lang));
        self.direction = self.parts.direction(lang);
        install_interface_fonts(&self.ctx, self.host.language_code(), CRAFT_FONTS);
        self.menus.relabel(lang);
        self.tray.relabel(self.host.words().set());
        self.views.library.set_language(self.host.language_code());
        self.ctx.request_repaint();
    }
}

impl ShellApp for FontCraft {
    fn frame_input(&mut self) -> FrameInput {
        let root = self.look.root().direction(self.direction);
        let root = self.views.library.wheel_root(&self.ctx, root);
        let mut input = FrameInput::new(root).host(Arc::clone(&self.host)).commands(CommandInput::new().states(self.commands.states()));
        self.look.frame(&self.ctx, &mut input);
        input
    }

    fn output(&mut self, mut output: FrameOutput) {
        self.look.take_dropped(&mut output);
        for fired in output.fired {
            if QuitCommand::from_ref(&fired.command).is_some() {
                self.tray.quit();
            } else if let Some(command) = LibraryCommand::from_ref(&fired.command) {
                self.views.library.run(&self.ctx, command, fired.source);
            } else if let Some(lang) = self.language.choose(&fired.command, &self.settings) {
                self.switch_language(lang);
            }
        }
        // A key whose command is off runs nothing; an activation key says why.
        self.views.library.explain_declined(&output.declined);
    }

    fn logic(&mut self, ctx: &Context) {
        if self.views.library.updates.take_close() {
            self.tray.quit();
        }
        if !WindowHost::of(ctx).visible() && self.menus.quit_unseen(ctx) {
            self.tray.quit();
        }
        let on = self.settings.lock().get().startup.close_to_tray;
        // In full screen Settings shows inside the main window, and blocks nothing outside it.
        let blocked = self.views.library.activation_ui.settings.open && ctx.input(|input| input.raw.viewports.len() > 1);
        let picks = self.tray.logic(ctx, on, blocked);
        if !self.tray.quits() {
            self.serve_tray(ctx, picks, blocked);
        }
        if self.tray.quits() {
            // Of the app's windows only this one refuses the main window's close.
            let words = self.host.words().set::<LibraryWords>();
            crate::settings::close(&mut self.views.library, &mut self.views.fonts, &words);
        }
        self.tray.go_on_quitting(ctx);
        // No pass runs while the window is hidden unless it is asked for, and the imports, the
        // trash and the updater go on only in one. It holds for one frame, so it is asked each time.
        if self.tray.hidden() && (self.views.library.working() || self.views.library.updates.pending()) {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint_after(HIDDEN_PASS);
        }
    }

    fn opened(&mut self, ctx: &Context, requests: Vec<Intake>) {
        for request in requests {
            match request {
                // macOS asks for it from the Dock's menu, and as the user logs out or shuts down.
                Intake::Quit => self.tray.quit(),
                // Font files opened with the app while its window is hidden or about to be.
                _ if !self.tray.shown() => self.tray.show(ctx),
                _ => {}
            }
        }
    }

    fn tick(&mut self, now: Instant) -> Option<Instant> {
        let tick = self.settings.lock().tick(now);
        if let SaveStatus::Failed(e) = &tick.status {
            log::warn!("settings not saved: {e}");
        }
        let library = self.views.library.tick(now);
        match (tick.next_deadline, library) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn close_requested(&mut self) -> CloseDecision {
        if self.tray.left_over(&self.ctx) {
            return CloseDecision::Hold;
        }
        if let Err(e) = self.settings.lock().flush() {
            log::warn!("settings not saved: {e}");
        }
        self.views.library.flush();
        if self.tray.takes_close() {
            return CloseDecision::Hold;
        }
        let deactivate = self.settings.lock().get().activation.deactivate_on_quit;
        if deactivate {
            self.views.library.leave_moved_fonts_off();
        }
        self.views.library.documents.stop();
        self.views.library.quit(deactivate);
        self.views.library.updates.closing();
        CloseDecision::Close
    }

    fn ui(&mut self, ui: &mut Ui) {
        let env = Env::of(ui);
        let fonts = env.words::<FontsPanelWords>().panel.clone();
        let words = env.words::<LibraryWords>().clone();
        let cancel = env.words::<CommonWords>().cancel.clone();
        let focused = ui.ctx().input(|input| input.focused);
        self.views.library.sync(focused);
        // The panel reads the index again when sources change; the library follows it.
        self.views.library.set_index(self.views.fonts.index());
        self.views.library.documents.quitting = self.tray.quits();
        let Views { fonts: online, library } = &mut self.views;
        library.follow_documents(ui.ctx(), &mut ForDocuments { fonts: online, host: &self.host });
        self.menus.frame(ui, &self.language);
        let settings = &self.settings;
        let menus = &self.menus;
        AppShell::new(WindowKey::main())
            .top(Slot::new("menu").size(SlotSize::Content).visible(menus.drawn()), |_| None, |ui, _, _: &mut Views| menus.show(ui))
            .top(Slot::new("top").size(SlotSize::OptionsBar), |_| None, |ui, _, views: &mut Views| library::topbar::show(ui, &mut views.library))
            .body_label(fonts)
            .body(|ui, _, views: &mut Views| {
                library::toolbar::over_bottom_bar(
                    ui,
                    settings,
                    views,
                    |views| &mut views.library,
                    |ui, views| {
                        views.library.release_held_details(ui.ctx());
                        let shown = views.library.fit_panes(ui);
                        library::layout::panes(
                            ui,
                            settings,
                            shown,
                            views,
                            |ui, views| library::sidebar::show(ui, &mut views.library),
                            |ui, views| library::view::show(ui, &mut views.library, &mut views.fonts),
                            |ui, views| library::details::show(ui, &mut views.library),
                        );
                    },
                );
            })
            .show(ui, &mut self.views);
        self.views.library.save_view();
        self.views.library.announce_activation(ui.ctx(), &words, env.format());
        crate::settings::show(ui, &mut self.views.library, &self.settings, &mut self.look, &mut self.views.fonts, &self.language);
        self.commands.update(&self.views.library, &words);
        let fonts_busy = self.views.fonts.is_busy();
        let library = &mut self.views.library;
        library.set_fonts_busy(fonts_busy);
        let (host, panels) = (&self.host, &mut self.panels);
        WindowDialogs::of(ui.ctx(), &WindowKey::main()).with(|dialogs| {
            library.act(host, dialogs, &words, &cancel, env.format());
            // ShellApp gives no window handle, so the panels show free-standing.
            panels.pump_with(dialogs, None::<&eframe::Frame>);
        });
        // After the pass's changes, as no other frame may follow it.
        self.refresh_tray_menu();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use craft::egui::{Event, ImmediateViewport, Modifiers, PointerButton, Pos2, RawInput, Rect, ViewportEvent, ViewportInfo, vec2};
    use craft::font_manager::store::NoStore;
    use craft::font_manager::{Catalog, FontEnv};
    use craft::menu::Event as MenuEvent;
    use craft::settings::{Location, SettingsStore};
    use craft::ui::contract::Role;
    use craft::ui::runtime::commands::FireSource;
    use craft::ui::shell::embed;
    use craft::ui::testing::Fixture;
    use craft_font_activation::ledger::{BACKUP, LEDGER};
    use craft_font_activation::{Fake, OsError};
    use craft_font_library::{MarkId, MarksStore};
    use epaint_default_fonts::{HACK_REGULAR, UBUNTU_LIGHT};

    use super::*;
    use crate::library::activation::{ASK_ABOVE, Setup};
    use crate::library::flow_tests::{TempFolder, edited, renamed, temp_folder};
    use crate::menus::Clicks;
    use crate::tray::Mark;

    /// Where the main window is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Place {
        Shown,
        Minimized,
        /// With the whole app, as ⌘H does. Raising the window doesn't bring it back.
        AppHidden,
        /// Behind the icon in the tray or menu bar.
        InTray,
    }

    /// What is open beside the main window.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Beside {
        Nothing,
        Settings,
        /// Settings, with its server field being edited.
        EditedSettings,
    }

    thread_local! {
        /// The app's windows beside the main one, as eframe keeps them.
        static WINDOWS: RefCell<Vec<ViewportId>> = const { RefCell::new(Vec::new()) };
        /// What the user does in them in the next pass.
        static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
        /// Where the main window is; the others are on screen when it is.
        static PLACE: Cell<Place> = const { Cell::new(Place::Shown) };
    }

    /// What every pass is told of the app's windows.
    fn windows() -> RawInput {
        let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180.0, 760.0))), ..RawInput::default() };
        let place = PLACE.get();
        let info = |parent| ViewportInfo {
            parent,
            minimized: Some(place == Place::Minimized),
            occluded: Some(place != Place::Shown),
            ..ViewportInfo::default()
        };
        input.viewports.clear();
        input.viewports.insert(ViewportId::ROOT, info(None));
        WINDOWS.with_borrow(|open| input.viewports.extend(open.iter().map(|&id| (id, info(Some(ViewportId::ROOT))))));
        input
    }

    /// Runs the pass of a window beside the main one inside the main one's, as eframe does.
    fn show_window(ctx: &Context, window: ImmediateViewport<'_>) {
        let (id, mut show) = (window.ids.this, window.viewport_ui_cb);
        WINDOWS.with_borrow_mut(|open| {
            if !open.contains(&id) {
                open.push(id);
            }
        });
        let input = RawInput { viewport_id: id, events: EVENTS.take(), ..windows() };
        ctx.run_ui(input, |ui| show(ui)).textures_delta.clear();
    }

    /// The whole app in windows of its own, driven as eframe drives it, with a tray and a system menu bar
    /// on every system. craft's app fixture shows every window inside the main one, where none can refuse
    /// its close, and never hides it.
    struct Screen {
        app: FontCraft,
        ctx: Context,
        clicks: Clicks,
        /// What the user does in the main window in the next pass.
        events: Vec<Event>,
        /// A window that isn't on screen runs a pass when it asks for one.
        paints_hidden: bool,
        /// A window that isn't on screen hasn't the focus.
        loses_focus: bool,
        /// The system's fonts.
        system: Arc<Fake>,
        /// What the last frame asked of the main window.
        asked: Vec<ViewportCommand>,
        /// A paint of the hidden window was asked for and hasn't come yet.
        paint_asked: bool,
        /// Frames so far.
        count: usize,
        /// How often the app let the main window close.
        ended: usize,
        /// The frame in which it last did.
        ended_in: Option<usize>,
        /// The main window has closed, which ends the app.
        closed: bool,
        _fixture: Fixture,
        _folder: TempFolder,
    }

    impl Screen {
        fn new(name: &str) -> Self {
            let folder = temp_folder(name);
            let fixture = Fixture::new(|_| {});
            let ctx = fixture.ctx().clone();
            WINDOWS.with_borrow_mut(Vec::clear);
            EVENTS.with_borrow_mut(Vec::clear);
            PLACE.set(Place::Shown);
            ctx.set_embed_viewports(false);
            Context::set_immediate_viewport_renderer(show_window);
            WindowHost::of(&ctx).keep_access_trees();
            let system = Arc::new(Fake::default());
            let env = || FontEnv { root: folder.0.clone(), ..FontEnv::default() };
            let app = FontCraft::over(
                &ctx,
                SharedSettings::new(SettingsStore::<Prefs>::open(Location::Memory).0),
                SuiteLook::memory(),
                Tray::for_tests,
                |ctx| FontsView::over(ctx, Arc::new(Catalog::new(env()).with_font_service(false)), Arc::new(NoStore)),
                |ctx, language, settings| {
                    let setup = Setup::with_installed(Box::new(Arc::clone(&system)), folder.0.clone(), Vec::new());
                    Library::with_marks(ctx, language, MarksStore::in_memory(), None, setup, settings)
                },
            );
            let clicks = Clicks::default();
            let mut screen = Screen {
                app,
                ctx,
                clicks: Rc::clone(&clicks),
                events: Vec::new(),
                paints_hidden: true,
                loses_focus: false,
                system: Arc::clone(&system),
                asked: Vec::new(),
                paint_asked: false,
                count: 0,
                ended: 0,
                ended_in: None,
                closed: false,
                _fixture: fixture,
                _folder: folder,
            };
            screen.frame(|app, ctx| {
                let words = app.host.words().set::<LibraryWords>();
                app.menus.show_natively(ctx, &words, clicks);
            });
            screen.frames(2);
            screen
        }

        /// One frame, in which `also` runs first. No frame may ask for a paint of the minimized window, and
        /// the window may close only as the app decided.
        fn frame(&mut self, also: impl FnOnce(&mut FontCraft, &Context)) {
            let Screen { app, ctx, events, paints_hidden, loses_focus, asked, paint_asked, count, ended, ended_in, closed, .. } = self;
            *count += 1;
            let now = *count;
            embed::before_input(ctx, |output| {
                app.output(output);
                app.frame_input()
            });
            let minimized = PLACE.get() == Place::Minimized;
            let passes = PLACE.get() == Place::Shown || (*paints_hidden && *paint_asked);
            let mut input = windows();
            input.focused = !*loses_focus || PLACE.get() == Place::Shown;
            let close = asked.contains(&ViewportCommand::Close);
            if close && let Some(main) = input.viewports.get_mut(&ViewportId::ROOT) {
                main.events.push(ViewportEvent::Close);
            }
            let mut also = Some(also);
            let mut logic = |app: &mut FontCraft, ctx: &Context| {
                if let Some(also) = also.take() {
                    also(app, ctx);
                }
                app.logic(ctx);
                embed::logic(ctx, || {
                    let decision = app.close_requested();
                    if decision == CloseDecision::Close {
                        *ended += 1;
                        *ended_in = Some(now);
                    }
                    decision
                });
            };
            *asked = if passes {
                input.events = std::mem::take(events);
                let mut output = ctx.run_ui(input, |ui| {
                    logic(app, ui.ctx());
                    app.ui(ui);
                });
                output.textures_delta.clear();
                WINDOWS.with_borrow_mut(|open| open.retain(|id| output.viewport_output.contains_key(id)));
                output.viewport_output.remove(&ViewportId::ROOT).map(|root| root.commands).unwrap_or_default()
            } else {
                let output = ctx.run_logic(&input, |ctx| logic(app, ctx));
                output.viewport_commands.into_iter().filter(|(id, _)| *id == ViewportId::ROOT).flat_map(|(_, commands)| commands).collect()
            };
            let paint = asked.contains(&ViewportCommand::RequestPaintWhileHidden);
            assert!(!(minimized && paint), "a paint of the minimized window, which can crash the graphics driver");
            if passes {
                *paint_asked = false;
            } else if paint && !*paint_asked {
                // eframe runs a frame for it by itself.
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            *paint_asked |= paint;
            // The runtime closes the window up to two frames after the app let it.
            let decided = ended_in.is_some_and(|frame| now <= frame + 2);
            // On macOS the runtime then ends the app itself and cancels the window's close, as it also does
            // with a close it refuses. So only the other systems show one the app wasn't asked about.
            let goes = if cfg!(target_os = "macos") { decided } else { !asked.contains(&ViewportCommand::CancelClose) };
            if close && goes {
                *closed = true;
                assert!(decided, "the window closed, and the app wasn't asked");
            }
            for command in asked.iter() {
                match command {
                    ViewportCommand::Visible(true) => PLACE.set(Place::Shown),
                    ViewportCommand::Visible(false) => PLACE.set(Place::InTray),
                    ViewportCommand::Minimized(false) if PLACE.get() == Place::Minimized => PLACE.set(Place::Shown),
                    _ => {}
                }
            }
        }

        fn frames(&mut self, count: usize) {
            for _ in 0..count {
                self.frame(|_, _| {});
            }
        }

        /// Types in the main window's search field and leaves the cursor there.
        fn type_search(&mut self) {
            self.app.views.library.run(&self.ctx, LibraryCommand::Find, FireSource::Key);
            self.frames(2);
            self.events.push(Event::Text("Hack".to_owned()));
            self.frames(2);
            assert_eq!(self.app.views.library.search, "Hack");
        }

        /// Opens Settings, and types in its server field when it is `edited`.
        fn open_settings(&mut self, edited: bool) {
            let settings = &mut self.app.views.library.activation_ui.settings;
            if edited {
                settings.open_on_server();
            } else {
                settings.open = true;
            }
            self.frames(4);
            let window = WINDOWS.with_borrow(|open| match open.as_slice() {
                [window] => *window,
                others => panic!("Settings has a window of its own: {others:?}"),
            });
            if !edited {
                return;
            }
            let name = LibraryWords::default().online_server.as_str().to_owned();
            let tree = WindowHost::of(&self.ctx).access_tree(window).expect("the window ran");
            let named = |key| tree.name_of(key) == Some(name.as_str());
            let field = tree
                .keys()
                .into_iter()
                .filter(|&key| tree.role_of(key) == Some(Role::TEXT_INPUT))
                .find(|&key| named(key) || tree.labelled_by_key(key).into_iter().any(named))
                .and_then(|key| tree.bounds_of(key))
                .expect("the server field shows");
            let pos = field.center();
            let press = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            for event in [Event::PointerMoved(pos), press(true), press(false), Event::Text("https://typed.example".to_owned())] {
                EVENTS.with_borrow_mut(|events| events.push(event));
                self.frames(1);
            }
            assert_eq!(self.app.views.library.activation_ui.settings.typed_server(), "https://typed.example");
        }

        /// Runs frames, giving the library's threads time, until `done`.
        fn wait(&mut self, mut done: impl FnMut(&mut FontCraft) -> bool) {
            let started = Instant::now();
            loop {
                self.frames(1);
                if done(&mut self.app) {
                    return;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "it never happened");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Brings the main window to `place`.
        fn go(&mut self, place: Place) {
            if place == Place::InTray {
                self.asked.push(ViewportCommand::Close);
                self.frames(6);
                assert_eq!(PLACE.get(), Place::InTray, "closing the window hides it");
            } else {
                PLACE.set(place);
                self.frames(2);
            }
        }

        /// Runs the frame that something outside the app wakes it for, and then more only while they are asked
        /// for, as eframe does: until the app ends, and `most` at most.
        fn run_while_asked(&mut self, most: usize) {
            self.frames(1);
            for _ in 1..most {
                if self.closed || !self.ctx.has_requested_repaint_for(&ViewportId::ROOT) {
                    break;
                }
                self.frames(1);
            }
        }
    }

    /// The window is in the tray, no pass runs for it, and the library has read `fonts` since, all of
    /// them in one collection that the icon's menu offers.
    fn hidden_with_a_collection(name: &str, fonts: &[Vec<u8>]) -> (Screen, MarkId) {
        let mut screen = Screen::new(name);
        screen.loses_focus = true;
        screen.go(Place::InTray);
        screen.paints_hidden = false;
        let folder = screen._folder.0.join("fonts");
        std::fs::create_dir_all(&folder).expect("the folder is made");
        for (at, font) in fonts.iter().enumerate() {
            std::fs::write(folder.join(format!("{at}.ttf")), font).expect("a font is written");
        }
        screen.app.views.library.read_folder(&folder);
        let mut id = None;
        screen.wait(|app| {
            id = id.or_else(|| app.views.library.collect_all(fonts.len()));
            id.is_some() && app.tray.menu().collections.first().is_some_and(|entry| entry.enabled)
        });
        (screen, id.expect("the collection is made"))
    }

    #[test]
    fn the_icon_s_menu_turns_a_collection_on_and_all_fonts_off_while_the_window_stays_hidden() {
        let (mut screen, id) = hidden_with_a_collection("tray-pick", &[HACK_REGULAR.to_vec(), UBUNTU_LIGHT.to_vec()]);
        let mark = |app: &FontCraft| app.tray.menu().collections.first().map(|entry| entry.mark);
        assert_eq!(mark(&screen.app), Some(Mark::Off));
        assert!(!screen.app.tray.menu().deactivate_all, "nothing is on yet");

        screen.app.tray.icon_picks(Pick::Collection(id));
        screen.wait(|app| mark(&*app) == Some(Mark::On) && !app.views.library.tray_watching());
        assert!(screen.app.tray.menu().deactivate_all);

        screen.app.tray.icon_picks(Pick::DeactivateAll);
        screen.wait(|app| mark(&*app) == Some(Mark::Off) && !app.views.library.tray_watching());
        assert!(!screen.app.tray.menu().deactivate_all);
        assert_eq!(PLACE.get(), Place::InTray, "nothing had to be asked or said");
    }

    #[test]
    fn a_pick_that_needs_a_question_shows_the_window() {
        let fonts: Vec<Vec<u8>> = (0..=ASK_ABOVE).map(|at| renamed(HACK_REGULAR, "Hack", &format!("H{at:03}"))).collect();
        let (mut screen, id) = hidden_with_a_collection("tray-ask", &fonts);
        screen.app.tray.icon_picks(Pick::Collection(id));
        screen.frames(3);
        assert_eq!(PLACE.get(), Place::Shown);
        assert!(!screen.app.tray.menu().deactivate_all, "nothing is turned on before the answer");
    }

    /// The window comes back for an error and gets the focus, for which it looks at the fonts again. The error
    /// is still there then, and the same one shows the window again.
    #[test]
    fn an_error_of_a_pick_shows_the_window_and_stays() {
        let (mut screen, id) = hidden_with_a_collection("tray-error", &[HACK_REGULAR.to_vec()]);
        screen.app.tray.icon_picks(Pick::Collection(id));
        screen.wait(|app| app.tray.menu().deactivate_all && !app.views.library.tray_watching());
        // A folder in the place of the ledger's backup, so no change is saved.
        let backup = screen._folder.0.join(BACKUP);
        let _ = std::fs::remove_file(&backup);
        std::fs::create_dir(&backup).expect("the folder is made");
        for time in ["the first time", "again"] {
            screen.app.tray.icon_picks(Pick::DeactivateAll);
            screen.wait(|_| PLACE.get() == Place::Shown);
            screen.frames(3);
            assert!(screen.app.views.library.settled_activation().error.is_some(), "{time}");
            screen.go(Place::InTray);
        }
    }

    /// Fonts that are turned off take the open question about them along, and its dialog. The next question is
    /// asked again.
    #[test]
    fn turning_off_the_fonts_of_an_open_question_takes_it_away_and_does_not_show_the_window() {
        let (mut screen, id) = hidden_with_a_collection("tray-question", &[HACK_REGULAR.to_vec(), edited(HACK_REGULAR)]);
        let ctx = screen.ctx.clone();
        // The decision that the dialog in the window asks about.
        let dialog = |app: &FontCraft| WindowDialogs::of(&ctx, &WindowKey::main()).with(|dialogs| app.views.library.activation_ui.asked_in(dialogs));
        // The collection counts as on while its fonts wait for the answer.
        for (place, off) in [(Place::InTray, Pick::DeactivateAll), (Place::Minimized, Pick::Collection(id))] {
            screen.app.tray.icon_picks(Pick::Collection(id));
            screen.wait(|app| PLACE.get() == Place::Shown && dialog(&*app).is_some());
            screen.go(place);
            let open = screen.app.views.library.settled_activation().decision.as_ref().map(|decision| decision.id);
            assert!(open.is_some() && dialog(&screen.app) == open, "{off:?}: the question is open and not answered");
            screen.app.tray.icon_picks(off);
            screen.wait(|app| !app.views.library.tray_watching());
            assert_eq!(PLACE.get(), place, "{off:?}");
            assert!(screen.app.views.library.settled_activation().decision.is_none(), "{off:?}");
            screen.app.tray.show(&screen.ctx);
            screen.frames(3);
            assert_eq!((PLACE.get(), dialog(&screen.app)), (Place::Shown, None), "{off:?}");
        }
    }

    /// The menu was drawn while activation could be changed.
    #[test]
    fn a_pick_that_is_refused_shows_the_window() {
        let (mut screen, id) = hidden_with_a_collection("tray-read-only", &[HACK_REGULAR.to_vec()]);
        std::fs::write(screen._folder.0.join(LEDGER), b"{").expect("the ledger is damaged");
        screen.app.tray.icon_picks(Pick::Collection(id));
        screen.wait(|app| !app.views.library.tray_watching());
        assert_eq!(PLACE.get(), Place::Shown);
        assert!(screen.app.views.library.settled_activation().refused.is_some());
    }

    #[test]
    fn a_font_the_system_does_not_take_shows_the_window() {
        for error in [OsError::Failed("no".into()), OsError::Unsupported("no".into())] {
            let (mut screen, id) = hidden_with_a_collection("tray-refused", &[HACK_REGULAR.to_vec()]);
            screen.system.fail(screen._folder.0.join("fonts").join("0.ttf"), error.clone());
            screen.app.tray.icon_picks(Pick::Collection(id));
            screen.wait(|app| !app.views.library.tray_watching());
            assert_eq!(PLACE.get(), Place::Shown, "{error:?}");
        }
    }

    /// As macOS asks when the user logs out.
    fn system_quits(screen: &mut Screen) {
        screen.app.opened(&screen.ctx, vec![Intake::Quit]);
    }

    /// Every way to quit ends the app, and once: wherever the main window is, also when no pass runs by
    /// itself; under Settings, which refuses the main window's close from a window of its own; and with
    /// typed text, which the runtime wants a pass to take first. None paints the minimized window.
    #[test]
    fn every_quit_ends_the_app_once() {
        type Ask = fn(&mut Screen);
        let asks: [(&str, Ask); 4] = [
            ("the menu", |screen| screen.clicks.borrow_mut().push(MenuEvent::Click(QuitCommand::Quit.into()))),
            ("the icon's menu", |screen| screen.app.tray.icon_asks_to_quit()),
            ("the system", system_quits),
            ("an update", |screen| screen.app.views.library.updates.ask_to_close()),
        ];
        for (who, ask) in asks {
            for place in [Place::Shown, Place::Minimized, Place::AppHidden, Place::InTray] {
                for beside in [Beside::Nothing, Beside::Settings, Beside::EditedSettings] {
                    // Under Settings the main window doesn't close, so it never is in the tray with it.
                    if place == Place::InTray && beside != Beside::Nothing {
                        continue;
                    }
                    for typed in [false, true] {
                        let case = format!("{who}, {place:?}, {beside:?}, typed text: {typed}");
                        let mut screen = Screen::new("every-quit");
                        if typed {
                            screen.type_search();
                        }
                        if beside != Beside::Nothing {
                            screen.open_settings(beside == Beside::EditedSettings);
                        }
                        screen.go(place);
                        assert_eq!(screen.ended, 0, "{case}: nothing asked yet");
                        ask(&mut screen);
                        screen.run_while_asked(60);
                        assert_eq!((screen.ended, screen.closed), (1, true), "{case}");
                        assert!(!screen.app.views.library.activation_ui.settings.open, "{case}");
                    }
                }
            }
        }
    }

    /// Without a pass the typed text is never taken, and the close waits for it. Once the quit is given up,
    /// another one doesn't end the app behind its back, the window that comes back neither ends it nor goes
    /// to the tray, and a quit works again as soon as a pass runs, whether the window came back or not.
    #[test]
    fn a_quit_that_cannot_finish_is_given_up_and_the_window_can_come_back() {
        for comes_back in [true, false] {
            let mut screen = Screen::new("given-up-quit");
            screen.type_search();
            screen.go(Place::AppHidden);
            screen.paints_hidden = false;
            for quit in ["the first quit", "the second quit"] {
                system_quits(&mut screen);
                screen.run_while_asked(60);
                assert_eq!((screen.ended, screen.closed), (0, false), "{quit}");
                assert!(!screen.app.tray.quits(), "{quit} is over, though no pass ran");
            }

            if comes_back {
                screen.app.tray.show(&screen.ctx);
                screen.frames(20);
                assert_eq!((screen.ended, screen.closed, PLACE.get()), (0, false, Place::Shown));
            } else {
                screen.paints_hidden = true;
            }
            system_quits(&mut screen);
            screen.run_while_asked(60);
            assert_eq!((screen.ended, screen.closed), (1, true), "the next quit works, window back: {comes_back}");
        }
    }

    /// Settings refuses the close when no pass takes it away in time. It is asked for again once Settings
    /// is gone.
    #[test]
    fn a_quit_ends_the_app_also_when_settings_goes_late() {
        for typed in [false, true] {
            let mut screen = Screen::new("late-settings");
            if typed {
                screen.type_search();
            }
            screen.open_settings(false);
            screen.go(Place::AppHidden);
            screen.paints_hidden = false;
            system_quits(&mut screen);
            // Longer than a quit waits for other windows, and shorter than it lasts.
            screen.run_while_asked(12);
            assert!(screen.app.tray.quits(), "typed text: {typed}");
            screen.paints_hidden = true;
            screen.run_while_asked(60);
            assert_eq!((screen.ended, screen.closed), (1, true), "typed text: {typed}");
        }
    }
}
