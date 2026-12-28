//! Close to the system tray: while the setting is on, closing the window hides it, and FontCraft
//! goes on running behind an icon in the tray, whose menu shows the window again or quits. Windows
//! only: elsewhere a hidden window could be out of reach, as not every desktop has a tray.

mod icon;
mod running;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use craft::egui::{Context, ViewportCommand, ViewportId};

use crate::words::LibraryWords;
use icon::Icon;
use running::Running;
pub use running::hand_over;

/// Whether this system has a tray the app can close to.
pub const AVAILABLE: bool = cfg!(windows);
/// The argument of a start that opens no window while closing to the tray is on: the one as the
/// user signs in.
pub const ARGUMENT: &str = "--tray";
/// How many frames after the app was asked to quit a close of the window is that quit. The close
/// comes a few frames later, or never when a dialog refuses it.
const QUIT_FRAMES: u64 = 10;

/// What the tray's icon or another start of the app asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Show the window.
    Show,
    /// Quit the app.
    #[cfg(any(windows, test))]
    Quit,
}

/// Sends a request to the app and wakes it, also while its window is hidden.
type Ask = Arc<dyn Fn(Request) + Send + Sync>;

/// Puts the icon in the tray, and answers other starts of the app while it shows.
type Make = fn(Ask) -> Result<(Icon, Option<Running>), String>;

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
    /// The last frame in which a close quits.
    quit_until: u64,
    /// Frames of [`Tray::logic`] so far, which runs in each, also while the window is hidden.
    frames: u64,
    /// The frame in which a close hid the window.
    closed_at: Option<u64>,
}

/// Where the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Window {
    Shown,
    /// It hides in the next frame, once the text typed in it is taken.
    Hiding,
    Hidden,
}

impl Tray {
    /// Without an icon yet. With `hidden`, the window starts in the tray.
    pub fn new(ctx: &Context, hidden: bool, words: Arc<LibraryWords>) -> Self {
        Tray::with(ctx, hidden, words, |ask| Ok((Icon::new(Arc::clone(&ask))?, Running::start(ask))))
    }

    fn with(ctx: &Context, hidden: bool, words: Arc<LibraryWords>, make: Make) -> Self {
        let (sender, requests): (Sender<Request>, _) = channel();
        let wake = ctx.clone();
        let ask: Ask = Arc::new(move |request| {
            // The app is gone when nobody receives it.
            let _ = sender.send(request);
            wake.request_repaint_of(ViewportId::ROOT);
        });
        let window = if hidden { Window::Hiding } else { Window::Shown };
        Tray { make, ask, requests, icon: None, running: None, on: false, window, words, quit_until: 0, frames: 0, closed_at: None }
    }

    /// The menu in another language.
    pub fn relabel(&mut self, words: Arc<LibraryWords>) {
        self.words = words;
        self.label();
    }

    fn label(&mut self) {
        if let Some(icon) = &mut self.icon {
            icon.label(self.words.tray_show.as_str(), self.words.tray_quit.as_str());
        }
    }

    /// Runs each frame, also while the window is hidden: follows the setting `on`, and does what was
    /// asked of the tray.
    pub fn logic(&mut self, ctx: &Context, on: bool) {
        self.frames += 1;
        self.follow(on);
        if self.window == Window::Hiding {
            // Without an icon nothing could show the window again.
            self.window = if self.icon.is_some() { Window::Hidden } else { Window::Shown };
            if self.window == Window::Hidden {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
            }
        }
        while let Ok(request) = self.requests.try_recv() {
            match request {
                Request::Show => self.show(ctx),
                #[cfg(any(windows, test))]
                Request::Quit => {
                    self.quitting(ctx);
                    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
            }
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
                self.label();
            }
            Err(e) => log::warn!("no icon in the system tray, so closing the window quits: {e}"),
        }
    }

    fn show(&mut self, ctx: &Context) {
        self.window = Window::Shown;
        for command in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, command);
        }
    }

    /// The app was asked to quit, so the close that follows ends it.
    pub fn quitting(&mut self, ctx: &Context) {
        self.quit_until = ctx.cumulative_frame_nr() + QUIT_FRAMES;
    }

    /// Whether the window is hidden in the tray, or about to be.
    pub fn hidden(&self) -> bool {
        self.window == Window::Hidden
    }

    /// The window is asked to close. Returns whether it goes to the tray instead. A close while it is
    /// there already comes from another program, such as an installer that replaces the app, and ends it.
    /// A second close in the frame of the first or the next, before the window is really hidden, is the
    /// same close again (a key held down, a double click) and goes to the tray too.
    pub fn takes_close(&mut self, ctx: &Context) -> bool {
        let quits = ctx.cumulative_frame_nr() <= self.quit_until;
        let again = self.window != Window::Shown && self.closed_at.is_some_and(|frame| self.frames <= frame + 1);
        let takes = self.icon.is_some() && (self.window == Window::Shown || again) && !quits;
        if takes && self.window == Window::Shown {
            self.window = Window::Hiding;
            self.closed_at = Some(self.frames);
        }
        takes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tray whose icon leaves the user's own tray alone.
    fn tray(ctx: &Context, hidden: bool) -> Tray {
        Tray::with(ctx, hidden, Arc::default(), |_| Ok((Icon::for_tests(), None)))
    }

    /// One frame with the setting `on`, and what it asks of the window.
    fn frame(ctx: &Context, tray: &mut Tray, on: bool) -> Vec<ViewportCommand> {
        let mut output = ctx.run_ui(Default::default(), |ui| tray.logic(ui.ctx(), on));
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
        assert!(tray.takes_close(&ctx));
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
        tray.relabel(Arc::default());
        assert_eq!(frame(&ctx, &mut tray, true), [], "another language leaves it hidden");

        (tray.ask)(Request::Show);
        let shown = frame(&ctx, &mut tray, true);
        assert!(shown.contains(&ViewportCommand::Visible(true)) && shown.contains(&ViewportCommand::Focus), "{shown:?}");

        assert!(tray.takes_close(&ctx));
        frame(&ctx, &mut tray, true);
        (tray.ask)(Request::Quit);
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Close]);
        assert!(!tray.takes_close(&ctx), "the close that follows ends the app");
    }

    #[test]
    fn a_second_close_before_the_window_is_hidden_does_not_quit_but_one_from_the_tray_does() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        frame(&ctx, &mut tray, true);
        assert!(tray.takes_close(&ctx));
        assert!(tray.takes_close(&ctx), "a close again in the same frame");
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
        assert!(tray.takes_close(&ctx), "and in the frame that hides the window");
        assert!(tray.hidden());
        frame(&ctx, &mut tray, true);
        assert!(!tray.takes_close(&ctx), "once it is hidden a close comes from another program");
    }

    #[test]
    fn an_update_that_closes_the_app_from_the_tray_ends_it() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, true);
        frame(&ctx, &mut tray, true);
        assert!(tray.hidden());
        // As `FontCraft::logic` does when the updater asks for the close.
        tray.quitting(&ctx);
        assert!(!tray.takes_close(&ctx));
    }

    #[test]
    fn a_close_quits_again_once_the_setting_is_off() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, false);
        assert!(!tray.takes_close(&ctx));
        frame(&ctx, &mut tray, true);
        assert!(tray.takes_close(&ctx), "and goes to the tray when it is on again");
    }

    #[test]
    fn a_close_goes_to_the_tray_only_from_the_window_and_not_as_the_app_quits() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, false);
        frame(&ctx, &mut tray, false);
        assert!(!tray.takes_close(&ctx), "the setting is off");

        frame(&ctx, &mut tray, true);
        tray.quitting(&ctx);
        assert!(!tray.takes_close(&ctx), "the user quits");
        for _ in 0..=QUIT_FRAMES {
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        }
        assert!(tray.takes_close(&ctx), "a quit that was refused is over");
        frame(&ctx, &mut tray, true);
        frame(&ctx, &mut tray, true);
        assert!(!tray.takes_close(&ctx), "in the tray already");
        tray.show(&ctx);
        assert!(tray.takes_close(&ctx), "shown again");
    }

    #[test]
    fn a_start_in_the_tray_shows_the_window_when_there_is_no_icon() {
        let ctx = Context::default();
        let mut tray = Tray::with(&ctx, true, Arc::default(), |_| Err("no tray".to_owned()));
        assert_eq!(frame(&ctx, &mut tray, true), [], "nothing could show a hidden window again");
        assert!(!tray.takes_close(&ctx), "and closing it quits");
    }

    #[test]
    fn a_start_in_the_tray_hides_the_window() {
        let ctx = Context::default();
        let mut tray = tray(&ctx, true);
        assert_eq!(frame(&ctx, &mut tray, true), [ViewportCommand::Visible(false)]);
    }
}
