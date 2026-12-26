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
    #[cfg_attr(not(windows), expect(dead_code, reason = "asked by the tray's menu, on Windows only"))]
    Quit,
}

/// Sends a request to the app and wakes it, also while its window is hidden.
type Ask = Arc<dyn Fn(Request) + Send + Sync>;

/// The tray's icon and whether the window is hidden behind it.
pub struct Tray {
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
        let (sender, requests): (Sender<Request>, _) = channel();
        let wake = ctx.clone();
        let ask: Ask = Arc::new(move |request| {
            // The app is gone when nobody receives it.
            let _ = sender.send(request);
            wake.request_repaint_of(ViewportId::ROOT);
        });
        let window = if hidden { Window::Hiding } else { Window::Shown };
        Tray { ask, requests, icon: None, running: None, on: false, window, words, quit_until: 0 }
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
        self.follow(on && AVAILABLE);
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
        match Icon::new(Arc::clone(&self.ask)) {
            Ok(icon) => {
                self.icon = Some(icon);
                self.running = Running::start(Arc::clone(&self.ask));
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

    /// The window is asked to close. Returns whether it goes to the tray instead. A close while it is
    /// there already comes from another program, such as an installer that replaces the app, and ends it.
    pub fn takes_close(&mut self, ctx: &Context) -> bool {
        let quits = ctx.cumulative_frame_nr() <= self.quit_until;
        let takes = self.icon.is_some() && self.window == Window::Shown && !quits;
        if takes {
            self.window = Window::Hiding;
        }
        takes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &Context, tray: &mut Tray) {
        ctx.run_ui(Default::default(), |ui| tray.logic(ui.ctx(), false)).textures_delta.clear();
    }

    #[test]
    fn a_close_goes_to_the_tray_only_from_the_window_and_not_as_the_app_quits() {
        let ctx = Context::default();
        let mut tray = Tray::new(&ctx, false, Arc::default());
        frame(&ctx, &mut tray);
        assert!(!tray.takes_close(&ctx), "the setting is off");

        tray.icon = Some(Icon::for_tests());
        tray.quitting(&ctx);
        assert!(!tray.takes_close(&ctx), "the user quits");
        for _ in 0..=QUIT_FRAMES {
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        }
        assert!(tray.takes_close(&ctx), "a quit that was refused is over");
        assert!(!tray.takes_close(&ctx), "in the tray already");
        tray.show(&ctx);
        assert!(tray.takes_close(&ctx), "shown again");
    }

    #[test]
    fn a_start_in_the_tray_shows_the_window_when_there_is_no_icon() {
        let ctx = Context::default();
        let mut tray = Tray::new(&ctx, true, Arc::default());
        frame(&ctx, &mut tray);
        assert_eq!(tray.window, Window::Shown);
    }
}
