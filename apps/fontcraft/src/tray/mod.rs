//! Close to the system tray, or to the menu bar on macOS: while the setting is on, closing the
//! window hides it, and FontCraft goes on running behind an icon there, whose menu shows the window
//! again, turns fonts off and collections on or off, or quits. On macOS the app's icon in the Dock
//! goes and comes with the window, and opening the app again shows it. Not on Linux, where a hidden
//! window could be out of reach, as not every desktop has a tray.

mod icon;
mod menu;
mod running;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use craft::egui::{Context, ViewportCommand, ViewportId};

use crate::words::LibraryWords;
use icon::{Icon, Labels};
pub use menu::{Entry, Mark, Menu, Pick, title};
use running::Running;
pub use running::hand_over;

/// Whether this system has a tray, or a menu bar, the app can close to.
pub const AVAILABLE: bool = cfg!(any(windows, target_os = "macos"));
/// The argument of a start that opens no window while closing to the tray is on: the one as the
/// user signs in.
pub const ARGUMENT: &str = "--tray";
/// How many frames a quit gets. It takes a few, in which the app's other windows go and the text typed
/// in the main one is taken; one that a dialog refuses never ends the app, and is given up.
const QUIT_FRAMES: u64 = 30;
/// How many of them it waits for the app's other windows. One that is no longer shown goes in the next.
const QUIT_WAITS: u64 = 10;
/// How long macOS gets to move the window out of full screen, once it began to, before it is hidden.
/// Longer than its animation, whose end the window doesn't report.
const LEAVE_FULL_SCREEN: Duration = Duration::from_secs(1);
/// How long it gets to begin: it first ends an animation into full screen that is still under way.
const BEGIN_TO_LEAVE: Duration = Duration::from_secs(5);
/// How often the window is asked meanwhile whether it began.
const FULL_SCREEN_LOOKS: Duration = Duration::from_millis(100);

/// What the tray's icon, another start of the app or opening it again asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Show the window.
    Show,
    /// Turn fonts on or off.
    #[cfg(any(windows, target_os = "macos", test))]
    Pick(Pick),
    /// Quit the app.
    #[cfg(any(windows, target_os = "macos", test))]
    Quit,
}

/// Sends a request to the app and wakes it, also while its window is hidden.
type Ask = Arc<dyn Fn(Request) + Send + Sync>;

/// Puts the icon in the tray, and answers other starts of the app while it shows.
type Make = fn(Ask) -> Result<(Icon, Option<Running>), String>;

/// Gives the app its icon in the Dock and brings the app back from hiding (`true`), or takes the
/// icon away and hides the app (`false`).
type Dock = Box<dyn Fn(bool)>;

#[cfg(target_os = "macos")]
fn dock() -> Option<Dock> {
    Some(Box::new(craft_font_os_macos_shim::menu_bar::show_in_dock))
}

#[cfg(not(target_os = "macos"))]
fn dock() -> Option<Dock> {
    None
}

/// The tray's icon and whether the window is hidden behind it.
pub struct Tray {
    make: Make,
    ask: Ask,
    requests: Receiver<Request>,
    /// `None` until the setting is first read, and while the icon can't be made.
    icon: Option<Icon>,
    /// Answers other starts of the app while the icon shows.
    running: Option<Running>,
    /// The setting as last applied, so a failure isn't tried again each frame.
    on: bool,
    window: Window,
    words: Arc<LibraryWords>,
    /// What the icon's menu shows of the fonts.
    menu: Menu,
    /// What the menu's user picked for the fonts, until [`Tray::logic`] hands it on.
    picks: Vec<Pick>,
    /// The icon's menu may show something else than `menu`: the icon is new, or an item was picked,
    /// which changes its own check mark on Windows.
    stale: bool,
    /// Frames of [`Tray::logic`] so far, which runs in each, also while the window is hidden.
    frames: u64,
    /// The frame in which a close hid the window.
    closed_at: Option<u64>,
    /// The Dock, which shows the app only while its window is there; `None` where there is none.
    dock: Option<Dock>,
    in_dock: bool,
    /// The window leaves full screen before it hides.
    leaves_full_screen: Option<Leaving>,
    /// The quit under way.
    quits: Option<Quit>,
    /// The last quit was given up, and nothing asked for a close since.
    gave_up: bool,
    /// How many frames with a pass the main window had when a quit was last given up. Until it has one
    /// more, the close of that quit may still wait for its typed text.
    gave_up_after: Option<u64>,
    /// Whether the system has a tray: [`AVAILABLE`], and always in tests.
    available: bool,
}

/// A quit, from when it is asked for until the app ends or it is given up. It is counted in frames of
/// [`Tray::logic`], which runs in each, and not in passes, which a hidden window may not run at all.
struct Quit {
    /// The last frame of it.
    until: u64,
    /// The last frame in which it waits for the app's other windows.
    waits_until: u64,
    /// The app had other windows in the last frame.
    others: bool,
    /// The main window was asked to close, and no other window is known to have refused it.
    closes: bool,
}

/// How far the window is on its way out of full screen.
#[derive(Clone, Copy)]
struct Leaving {
    /// When it has to have begun.
    begins_by: Instant,
    /// When it is out, once it began.
    out_at: Option<Instant>,
}

/// Where the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Window {
    Shown,
    /// It hides in the next frame, once the text typed in it is taken and it has left full screen.
    Hiding,
    Hidden,
}

impl Tray {
    /// Without an icon yet. With `hidden`, the window starts in the tray.
    pub fn new(ctx: &Context, hidden: bool, words: Arc<LibraryWords>) -> Self {
        let mut tray = Tray::with(ctx, hidden, words, |ask| Ok((Icon::new(Arc::clone(&ask))?, Running::start(ask))), dock());
        tray.available = AVAILABLE;
        tray
    }

    fn with(ctx: &Context, hidden: bool, words: Arc<LibraryWords>, make: Make, dock: Option<Dock>) -> Self {
        let (sender, requests): (Sender<Request>, _) = channel();
        let wake = ctx.clone();
        let ask: Ask = Arc::new(move |request| {
            // The app is gone when nobody receives it.
            let _ = sender.send(request);
            wake.request_repaint_of(ViewportId::ROOT);
        });
        let window = if hidden { Window::Hiding } else { Window::Shown };
        Tray {
            make,
            ask,
            requests,
            icon: None,
            running: None,
            on: false,
            window,
            words,
            menu: Menu::default(),
            stale: true,
            picks: Vec::new(),
            frames: 0,
            closed_at: None,
            dock,
            in_dock: true,
            leaves_full_screen: None,
            quits: None,
            gave_up: false,
            gave_up_after: None,
            available: true,
        }
    }

    /// The menu in another language.
    pub fn relabel(&mut self, words: Arc<LibraryWords>) {
        self.words = words;
        self.label();
    }

    fn label(&mut self) {
        if let Some(icon) = &mut self.icon {
            icon.label(Labels {
                show: self.words.tray_show.as_str(),
                deactivate_all: self.words.tray_deactivate_all.as_str(),
                collections: self.words.collections.as_str(),
                quit: self.words.tray_quit.as_str(),
            });
        }
    }

    /// Whether there is an icon, with a menu to keep up.
    pub fn has_icon(&self) -> bool {
        self.icon.is_some()
    }

    /// What the icon's menu shows of the fonts. The menu is touched only when that changed.
    pub fn set_menu(&mut self, menu: Menu) {
        if let Some(icon) = &mut self.icon
            && (self.stale || menu != self.menu)
        {
            icon.update(&menu);
            self.menu = menu;
            self.stale = false;
        }
    }

    /// Runs each frame, also while the window is hidden: follows the setting `on`, and does what was
    /// asked of the tray. `blocked` says that Settings shows in a window of its own, which keeps the main
    /// window from the user. Returns what the menu's user picked for the fonts, in order.
    pub fn logic(&mut self, ctx: &Context, on: bool, blocked: bool) -> Vec<Pick> {
        self.frames += 1;
        self.follow(on && self.available);
        if ctx.input(|input| input.viewport().close_requested()) {
            self.gave_up = false;
        }
        match self.window {
            Window::Hiding => self.hide(ctx),
            // The icon went away with the setting, and nothing else could show the window again.
            Window::Hidden if self.icon.is_none() => self.show(ctx),
            // A frame after the window, so that it is gone when the app hides, and showing the app
            // again by other means (another app's Show All) doesn't bring it back.
            Window::Hidden if self.in_dock => {
                if let Some(dock) = &self.dock {
                    dock(false);
                }
                self.in_dock = false;
            }
            Window::Hidden | Window::Shown => {}
        }
        while let Ok(request) = self.requests.try_recv() {
            match request {
                Request::Show => self.bring_forward(ctx, blocked),
                #[cfg(any(windows, target_os = "macos", test))]
                Request::Pick(pick) => {
                    self.stale = true;
                    // Nothing is begun once the app is on its way out.
                    if !self.quits() {
                        self.picks.push(pick);
                    }
                }
                #[cfg(any(windows, target_os = "macos", test))]
                Request::Quit => self.quit(),
            }
        }
        std::mem::take(&mut self.picks)
    }

    /// Shows the window for the user to see. Settings in a window of its own stays in front, as
    /// `blocked` says it does: the app comes forward with it.
    pub fn bring_forward(&mut self, ctx: &Context, blocked: bool) {
        match &self.dock {
            // A click on the Dock's icon asks for this too.
            Some(dock) if blocked && self.shown() => dock(true),
            _ => self.show(ctx),
        }
    }

    /// Makes the icon as the setting is turned on and takes it away as it is turned off.
    fn follow(&mut self, on: bool) {
        if on == self.on {
            return;
        }
        self.on = on;
        self.icon = None;
        self.running = None;
        if !on {
            return;
        }
        match (self.make)(Arc::clone(&self.ask)) {
            Ok((icon, running)) => {
                self.icon = Some(icon);
                self.running = running;
                self.stale = true;
                self.label();
            }
            Err(e) => log::warn!("no icon in the system tray or menu bar, so closing the window quits: {e}"),
        }
    }

    /// Hides the window, unless there is no icon, as nothing could show it again then.
    fn hide(&mut self, ctx: &Context) {
        if self.icon.is_none() {
            self.window = Window::Shown;
            self.leaves_full_screen = None;
        } else if self.dock.is_none() || self.left_full_screen(ctx) {
            self.window = Window::Hidden;
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
            // The Dock's icon follows in the next frame.
            if self.dock.is_some() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        }
    }

    /// Whether the window is out of full screen, which it is asked to leave first: macOS shows an empty
    /// space in the place of a window that is hidden in full screen. One that can't leave it stays.
    fn left_full_screen(&mut self, ctx: &Context) -> bool {
        let full = ctx.input(|input| input.viewport().fullscreen == Some(true));
        let now = Instant::now();
        let Some(leaving) = &mut self.leaves_full_screen else {
            if full {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Fullscreen(false));
                self.leaves_full_screen = Some(Leaving { begins_by: now + BEGIN_TO_LEAVE, out_at: None });
                ctx.request_repaint_after(FULL_SCREEN_LOOKS);
            }
            return !full;
        };
        let wait = if full {
            leaving.out_at = None;
            (now < leaving.begins_by).then_some(FULL_SCREEN_LOOKS)
        } else {
            let out_at = *leaving.out_at.get_or_insert(now + LEAVE_FULL_SCREEN);
            (now < out_at).then(|| out_at - now)
        };
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
            return false;
        }
        self.leaves_full_screen = None;
        if full {
            self.window = Window::Shown;
        }
        !full
    }

    /// Shows the window, wherever it is, in front and with the focus.
    pub fn show(&mut self, ctx: &Context) {
        self.window = Window::Shown;
        self.leaves_full_screen = None;
        // Before the window, so that it comes forward with the app's icon in the Dock and its menus.
        // Also when the icon is there, as the user may have hidden the app.
        if let Some(dock) = &self.dock {
            dock(true);
        }
        self.in_dock = true;
        for command in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, command);
        }
    }

    /// Quits the app, from the tray too, whoever asks: [`Tray::go_on_quitting`] does it.
    pub fn quit(&mut self) {
        // One under way goes on: a second close could overtake the text the first one waits for.
        if self.quits.is_none() {
            let (until, waits_until) = (self.frames + QUIT_FRAMES, self.frames + QUIT_WAITS);
            self.quits = Some(Quit { until, waits_until, others: false, closes: false });
            self.gave_up = false;
        }
    }

    /// Whether a quit is under way. The app's other windows have to close then.
    pub fn quits(&self) -> bool {
        self.quits.is_some()
    }

    /// Goes on with a quit: once the app's other windows are gone, one of which could refuse it, the
    /// main window is asked to close, and that close ends the app. The other windows go in a pass, and in
    /// one is text typed in the main window taken, which its close waits for. So every frame until then
    /// asks for a pass, also of a hidden window, but not of one the system reports as minimized: some
    /// graphics drivers crash when it is painted. It closes without a pass, and is restored first when
    /// the quit needs one.
    pub fn go_on_quitting(&mut self, ctx: &Context) {
        let Some(quit) = &mut self.quits else { return };
        let passes = ctx.cumulative_frame_nr_for(ViewportId::ROOT);
        if self.frames > quit.until {
            log::warn!("the app was asked to quit and could not");
            self.quits = None;
            self.gave_up = true;
            self.gave_up_after = Some(passes);
            return;
        }
        let (minimized, hidden, others, asked) = ctx.input(|input| {
            let window = input.viewport();
            (window.minimized == Some(true), window.visible() == Some(false), input.raw.viewports.len() > 1, window.close_requested())
        });
        // The runtime still holds the close of a quit given up before, and lets another one through
        // without asking the app, so nothing would be saved.
        let held = self.gave_up_after == Some(passes);
        if minimized {
            // The runtime restores the window itself for typed text.
            if others || held {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
            }
        } else if hidden {
            // Not of a window that shows: the request would outlive its being minimized before the next frame.
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
        }
        ctx.request_repaint_of(ViewportId::ROOT);
        let waits = held || (others && self.frames <= quit.waits_until);
        if waits || (quit.others && !others) {
            // The runtime refuses a close while another window is there, also one asked for before.
            quit.closes = false;
        }
        quit.others = others;
        if !waits && !quit.closes {
            // Once: the runtime puts the close off for typed text and then asks for it again by itself, and
            // one more meanwhile would end the app without asking it. The runtime and the updater may have
            // asked for this one themselves.
            quit.closes = true;
            if !asked {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            }
        }
    }

    /// Whether the close the runtime asks the app about is left of a quit that was given up: one it put
    /// off for typed text, which it asks about again as soon as the window runs a pass. It ends nothing.
    pub fn left_over(&mut self, ctx: &Context) -> bool {
        std::mem::take(&mut self.gave_up) && !ctx.input(|input| input.viewport().close_requested())
    }

    /// Whether the window is neither hidden nor about to be.
    pub fn shown(&self) -> bool {
        self.window == Window::Shown
    }

    /// Whether the window is hidden in the tray.
    pub fn hidden(&self) -> bool {
        self.window == Window::Hidden
    }

    /// The window is asked to close. Returns whether it goes to the tray instead. A close while it is
    /// there already comes from another program, such as an installer that replaces the app, and ends it.
    /// A second close before the window is really hidden, up to the frame after it was asked to hide, is
    /// the same close again (a key held down, a double click) and goes to the tray too.
    pub fn takes_close(&mut self) -> bool {
        let again = self.window == Window::Hiding || self.closed_at.is_some_and(|frame| self.frames <= frame + 1);
        let takes = self.icon.is_some() && (self.shown() || again) && !self.quits();
        if takes && self.shown() {
            self.window = Window::Hiding;
            self.closed_at = Some(self.frames);
        }
        takes
    }
}

#[cfg(test)]
impl Tray {
    /// A tray on whatever system, whose icon leaves the user's own tray alone, and a Dock.
    pub fn for_tests(ctx: &Context, words: Arc<LibraryWords>) -> Self {
        Tray::with(ctx, false, words, |_| Ok((Icon::for_tests(), None)), Some(Box::new(|_| {})))
    }

    /// As the icon's menu asks for the app to quit.
    pub fn icon_asks_to_quit(&self) {
        (self.ask)(Request::Quit);
    }

    /// As the icon's menu asks for a change to the fonts.
    pub fn icon_picks(&self, pick: Pick) {
        (self.ask)(Request::Pick(pick));
    }

    /// What the icon's menu shows of the fonts.
    pub fn menu(&self) -> &Menu {
        &self.menu
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use craft::egui::RawInput;

    use super::*;

    /// A tray whose icon leaves the user's own tray alone.
    fn tray(ctx: &Context, hidden: bool) -> Tray {
        Tray::with(ctx, hidden, Arc::default(), |_| Ok((Icon::for_tests(), None)), None)
    }

    /// The same on macOS, and what it asked of the Dock.
    fn menu_bar(ctx: &Context, hidden: bool, make: Make) -> (Tray, Rc<RefCell<Vec<bool>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&asked);
        let dock: Dock = Box::new(move |shown| log.borrow_mut().push(shown));
        (Tray::with(ctx, hidden, Arc::default(), make, Some(dock)), asked)
    }

    /// One frame with the setting `on`, and what it asks of the window.
    fn frame(ctx: &Context, tray: &mut Tray, on: bool) -> Vec<ViewportCommand> {
        frame_in(ctx, tray, on, false)
    }

    /// The same with the window in full screen or not.
    fn frame_in(ctx: &Context, tray: &mut Tray, on: bool, full_screen: bool) -> Vec<ViewportCommand> {
        let mut input = RawInput::default();
        input.viewports.entry(ViewportId::ROOT).or_default().fullscreen = Some(full_screen);
        frame_of(ctx, tray, on, false, input)
    }

    /// The same on `input`, and under Settings in a window of its own when `blocked`.
    fn frame_of(ctx: &Context, tray: &mut Tray, on: bool, blocked: bool, input: RawInput) -> Vec<ViewportCommand> {
        let mut output = ctx.run_ui(input, |ui| {
            let _ = tray.logic(ui.ctx(), on, blocked);
            tray.go_on_quitting(ui.ctx());
        });
        output.textures_delta.clear();
        let mut commands = output.viewport_output.remove(&ViewportId::ROOT).map(|window| window.commands).unwrap_or_default();
        // egui's own, in its first frame.
        commands.retain(|command| !matches!(command, ViewportCommand::SetTheme(_)));
        commands
    }

    #[test]
    fn a_closed_window_hides_until_it_is_asked_for_and_quit_ends_the_app_from_the_tray() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        assert_eq!(frame(&ctx, &mut tray, true), [], "the window stays until it is closed");
        assert!(tray.takes_close());
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
        tray.relabel(Arc::default());
        assert_eq!(frame(&ctx, &mut tray, true), [], "another language leaves it hidden");

        (tray.ask)(Request::Show);
        let shown = frame(&ctx, &mut tray, true);
        assert!(shown.contains(&ViewportCommand::Visible(true)) && shown.contains(&ViewportCommand::Focus), "{shown:?}");

        assert!(tray.takes_close());
        frame(&ctx, &mut tray, true);
        (tray.ask)(Request::Quit);
        assert!(frame(&ctx, &mut tray, true).contains(&ViewportCommand::Close));
        assert!(!tray.takes_close(), "the close that follows ends the app");
    }

    #[test]
    fn a_second_close_before_the_window_is_hidden_does_not_quit_but_one_from_the_tray_does() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        frame(&ctx, &mut tray, true);
        assert!(tray.takes_close());
        assert!(tray.takes_close(), "a close again in the same frame");
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
        assert!(tray.takes_close(), "and in the frame that hides the window");
        assert!(tray.hidden());
        frame(&ctx, &mut tray, true);
        assert!(!tray.takes_close(), "once it is hidden a close comes from another program");
    }

    #[test]
    fn an_update_that_closes_the_app_from_the_tray_ends_it() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, true);
        frame(&ctx, &mut tray, true);
        assert!(tray.hidden());
        // As `FontCraft::logic` does when the updater asks for the close.
        tray.quit();
        frame(&ctx, &mut tray, true);
        assert!(!tray.takes_close());
    }

    #[test]
    fn a_close_quits_again_once_the_setting_is_off() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, false);
        assert!(!tray.takes_close());
        frame(&ctx, &mut tray, true);
        assert!(tray.takes_close(), "and goes to the tray when it is on again");
    }

    #[test]
    fn a_close_goes_to_the_tray_only_from_the_window_and_not_as_the_app_quits() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        frame(&ctx, &mut tray, false);
        assert!(!tray.takes_close(), "the setting is off");

        tray.quit();
        frame(&ctx, &mut tray, true);
        assert!(!tray.takes_close(), "the user quits");
        for _ in 0..=QUIT_FRAMES {
            frame(&ctx, &mut tray, true);
        }
        assert!(tray.takes_close(), "a quit that was refused is over");
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, true);
        assert!(!tray.takes_close(), "in the tray already");
        tray.show(&ctx);
        assert!(tray.takes_close(), "shown again");
    }

    #[test]
    fn a_start_in_the_tray_shows_the_window_when_there_is_no_icon() {
        let ctx = Context::default();
        let mut tray = Tray::with(&ctx, true, Arc::default(), |_| Err("no tray".to_owned()), None);
        assert_eq!(frame(&ctx, &mut tray, true), [], "nothing could show a hidden window again");
        assert!(!tray.takes_close(), "and closing it quits");
    }

    #[test]
    fn a_start_in_the_tray_hides_the_window() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, true);
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
    }

    #[test]
    fn the_dock_icon_goes_after_the_window_and_comes_back_before_it() {
        let ctx = Context::default();
        let (mut tray, dock) = menu_bar(&ctx, false, |_| Ok((Icon::for_tests(), None)));
        frame(&ctx, &mut tray, true);
        assert!(tray.takes_close());
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
        assert!(dock.borrow().is_empty(), "the window goes first");
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, true);
        assert_eq!(dock.take(), [false], "and the icon once");

        // The menu's item, and opening the app again.
        (tray.ask)(Request::Show);
        let shown = frame(&ctx, &mut tray, true);
        assert_eq!(dock.take(), [true]);
        assert!(shown.contains(&ViewportCommand::Visible(true)) && shown.contains(&ViewportCommand::Focus), "{shown:?}");
        assert!(tray.takes_close(), "and a close hides it again");
    }

    #[test]
    fn quitting_from_the_menu_bar_or_as_the_user_logs_out_ends_the_app() {
        let ctx = Context::default();
        let (mut tray, _) = menu_bar(&ctx, true, |_| Ok((Icon::for_tests(), None)));
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, true);
        assert!(tray.hidden());
        (tray.ask)(Request::Quit);
        assert!(frame(&ctx, &mut tray, true).contains(&ViewportCommand::Close));
        assert!(!tray.takes_close());
    }

    #[test]
    fn without_an_icon_the_window_and_the_dock_icon_stay() {
        let ctx = Context::default();
        let (mut tray, dock) = menu_bar(&ctx, true, |_| Err("no menu bar".to_owned()));
        for _ in 0..3 {
            assert_eq!(frame(&ctx, &mut tray, true), []);
        }
        assert!(!tray.takes_close(), "closing the window quits");
        assert!(dock.borrow().is_empty());
    }

    #[test]
    fn a_hidden_window_comes_back_when_its_icon_goes_with_the_setting() {
        let ctx = Context::default();
        let (mut tray, dock) = menu_bar(&ctx, true, |_| Ok((Icon::for_tests(), None)));
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, true);
        assert!(frame(&ctx, &mut tray, false).contains(&ViewportCommand::Visible(true)));
        assert_eq!(dock.take(), [false, true]);
    }

    #[test]
    fn a_window_in_full_screen_leaves_it_before_it_hides() {
        let ctx = Context::default();
        let (mut tray, dock) = menu_bar(&ctx, false, |_| Ok((Icon::for_tests(), None)));
        frame_in(&ctx, &mut tray, true, true);
        assert!(tray.takes_close());
        assert_eq!(frame_in(&ctx, &mut tray, true, true), [ViewportCommand::Fullscreen(false)]);
        // An animation into full screen that is still under way ends first, however long it takes.
        let now = Instant::now();
        tray.leaves_full_screen = Some(Leaving { begins_by: now + BEGIN_TO_LEAVE, out_at: Some(now) });
        assert_eq!(frame_in(&ctx, &mut tray, true, true), [], "it is not out yet");
        assert_eq!(frame(&ctx, &mut tray, true), [], "the way out began, and its animation runs");
        assert_eq!(frame(&ctx, &mut tray, true), []);
        assert!(tray.takes_close(), "a close meanwhile is the same close");
        tray.leaves_full_screen = Some(Leaving { begins_by: now, out_at: Some(now) });
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
        frame(&ctx, &mut tray, true);
        assert_eq!(dock.take(), [false]);

        // One that can't leave full screen stays, and can be closed again.
        tray.show(&ctx);
        dock.take();
        frame_in(&ctx, &mut tray, true, true);
        assert!(tray.takes_close());
        frame_in(&ctx, &mut tray, true, true);
        tray.leaves_full_screen = Some(Leaving { begins_by: now, out_at: None });
        assert_eq!(frame_in(&ctx, &mut tray, true, true), []);
        assert!(!tray.hidden() && dock.borrow().is_empty());
        assert!(tray.takes_close());
    }

    #[test]
    fn a_wait_for_full_screen_ends_with_the_setting() {
        let ctx = Context::default();
        let (mut tray, _) = menu_bar(&ctx, false, |_| Ok((Icon::for_tests(), None)));
        frame_in(&ctx, &mut tray, true, true);
        assert!(tray.takes_close());
        frame_in(&ctx, &mut tray, true, true);
        frame_in(&ctx, &mut tray, false, true);
        assert!(tray.shown());
        frame_in(&ctx, &mut tray, true, true);
        assert!(tray.takes_close());
        assert_eq!(frame_in(&ctx, &mut tray, true, true), [ViewportCommand::Fullscreen(false)], "the next close starts anew");
    }

    #[test]
    fn opening_the_app_again_under_settings_leaves_the_main_window_where_it_is() {
        let ctx = Context::default();
        let (mut tray, dock) = menu_bar(&ctx, false, |_| Ok((Icon::for_tests(), None)));
        frame(&ctx, &mut tray, true);
        (tray.ask)(Request::Show);
        assert_eq!(frame_of(&ctx, &mut tray, true, true, RawInput::default()), []);
        assert_eq!(dock.take(), [true], "the app comes forward");
        (tray.ask)(Request::Show);
        assert!(frame(&ctx, &mut tray, true).contains(&ViewportCommand::Focus), "without Settings the window does");
    }
}
