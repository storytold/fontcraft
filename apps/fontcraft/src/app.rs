//! The app: the services it installs (the Host, settings, the suite's appearance) and the window's shell over its views.

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft::dialogs::service::{FilePanels, FileService};
use craft::egui::{Context, Ui, ViewportCommand, ViewportId};
use craft::host::{Files, Jobs, ThreadJobs, Wake};
use craft::i18n::{Direction, I18n, Lang};
use craft::keymap::KeymapCommands;
use craft::prelude::{AppInfo, Host};
use craft::settings::{SaveStatus, SharedSettings};
use craft::ui::contract::CommandSet as _;
use craft::ui::fonts::EmbeddedFace;
use craft::ui::runtime::commands::{CommandInput, QuitCommand};
use craft::ui::runtime::env::{Env, WindowKey};
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::runtime::words::CommonWords;
use craft::ui::shell::app::ShellApp;
use craft::ui::shell::embed::CloseDecision;
use craft::ui::shell::{AppShell, Slot, SlotSize, WindowDialogs};

use crate::fonts::FontsView;
use crate::language::Language;
use crate::library::commands::{Commands, LibraryCommand};
use crate::library::{self, Library};
use crate::look::SuiteLook;
use crate::menus::Menus;
use crate::prefs::{self, DataPlace, Prefs};
use crate::remote::{FontsPanelWords, install_interface_fonts};
use crate::startup::autostart;
use crate::tray::{self, Tray};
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
    /// starts in the system tray, while the setting to close there is on.
    pub fn new(ctx: &Context, in_tray: bool) -> Self {
        autostart::renew();
        let settings = prefs::open();
        let i18n = Arc::new(words::catalogs());
        let app = AppInfo { id: prefs::SETTINGS_ID, name: crate::NAME, version: env!("CARGO_PKG_VERSION") };
        let wake = ctx.clone();
        let (files, panels) = FileService::new(Wake::new(move || wake.request_repaint()));
        // The language the user chose, else the system's, among the ones the catalogs offer.
        let chosen = Language::new(Arc::clone(&i18n), &settings.lock().get().interface.language);
        let lang = chosen.lang();
        let parts = HostParts { app, i18n: Arc::clone(&i18n), settings: settings.clone(), jobs: Arc::new(ThreadJobs), files: Arc::new(files) };
        let host = parts.host(lang);
        let tray = Tray::new(ctx, in_tray, host.words().set());
        let language = host.language_code().to_owned();
        let direction = parts.direction(lang);
        install_interface_fonts(ctx, &language, CRAFT_FONTS);
        let fonts = FontsView::new(ctx, &language);
        let mut library = Library::new(ctx, &language, settings.clone());
        library.set_collections(fonts.collections());
        library.set_class_hints(fonts.class_hints());
        library.set_index(fonts.index());
        // Settings that keep nothing are a test's or a trial's, which asks nothing of the network.
        if prefs::data_place() != DataPlace::Nowhere {
            library.updates.check_at_start();
        }
        let mut commands = Commands::default();
        commands.language(&chosen);
        FontCraft {
            ctx: ctx.clone(),
            host: Arc::new(host),
            parts,
            language: chosen,
            settings,
            look: SuiteLook::open(ctx),
            direction,
            panels,
            views: Views { fonts, library },
            commands,
            menus: Menus::new(i18n, lang),
            tray,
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
                self.tray.quitting(&self.ctx);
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
            self.tray.quitting(ctx);
        }
        let on = self.settings.lock().get().startup.close_to_tray;
        self.tray.logic(ctx, on && tray::AVAILABLE);
        // No pass runs while the window is hidden unless it is asked for, and the imports, the
        // trash and the updater go on only in one. It holds for one frame, so it is asked each time.
        if self.tray.hidden() && (self.views.library.working() || self.views.library.updates.pending()) {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint_after(HIDDEN_PASS);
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
        if let Err(e) = self.settings.lock().flush() {
            log::warn!("settings not saved: {e}");
        }
        self.views.library.flush();
        if self.tray.takes_close(&self.ctx) {
            return CloseDecision::Hold;
        }
        let deactivate = self.settings.lock().get().activation.deactivate_on_quit;
        if deactivate {
            self.views.library.leave_moved_fonts_off();
        }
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
        let library = &mut self.views.library;
        let (host, panels) = (&self.host, &mut self.panels);
        WindowDialogs::of(ui.ctx(), &WindowKey::main()).with(|dialogs| {
            library.act(host, dialogs, &words, &cancel, env.format());
            // ShellApp gives no window handle, so the panels show free-standing.
            panels.pump_with(dialogs, None::<&eframe::Frame>);
        });
    }
}
