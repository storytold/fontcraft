//! Updates of FontCraft itself: one quiet check as the app starts, and Help › Check for Updates…. The
//! suite's updater does the work ([`craft::update::updater`]): it reads the suite's signed catalog, else
//! the releases on GitHub, offers a newer version in the prompt every Craft app shows, and installs
//! it once the app has closed. What it finds stands on Settings › About too, where the update can
//! be started later. A version chosen in the launcher is left alone.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use craft::egui::{Context, ViewportCommand, ViewportId};
use craft::ui::dialog::{DialogHost, DialogResult};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::open;
use craft::update::App;
use craft::update::release::{Release, safe_web_link};
use craft::update::self_update;
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog, UpdateWords};
use craft::update::updater::{Action, Status, Updater};

/// The version that runs.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How soon an update that waits for running work looks again whether it is over.
const WAITS: Duration = Duration::from_millis(250);

/// How long after a check began its answer is waited for: past the longest the check takes.
const LOOKS: Duration = Duration::from_secs(30);

/// FontCraft as the updater knows it.
static APP: App = App {
    icon_png: Some(include_bytes!("../../../assets/app-icon/hicolor/128x128/apps/ai.storyteller.fontcraft.png")),
    ..App::new("fontcraft", crate::NAME, "Browse, install and activate fonts", "storytold/fontcraft")
};

/// What Settings › About can do about an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Install the newer version and start the app again.
    Install,
    /// Open the newer version's page: this copy can't replace itself.
    Download,
    /// Close the app, so the update that is ready installs.
    Restart,
}

/// The updater, and what was asked of it since the last pass.
pub struct Updates {
    updater: Updater,
    /// The check as the app starts was asked for.
    start: bool,
    /// The user asked for a check.
    check: bool,
    /// The offer the user took on Settings › About.
    taken: Option<Offer>,
    /// The newest release's tag, with whether this copy can install it itself, once read.
    installs: Option<(String, bool)>,
    /// The release's tag whose files a thread of its own reads for that, with its answer.
    reading: Option<(String, Receiver<bool>)>,
    /// The app was asked to close, so the update that is ready installs.
    closes: bool,
    /// An update is being installed, or is installed and waits for the app to close.
    installing: bool,
    /// What a requested check came to as Settings › About last showed it, until the status changes
    /// or another check is asked for. The user has read it there, so it opens no dialog.
    on_about: Option<Status>,
    /// What [`Updates::offer`] said at the end of the last pass.
    offered: Option<Offer>,
    /// Until when the answer of a check that began is waited for.
    looks_until: Option<Instant>,
}

impl Default for Updates {
    fn default() -> Self {
        Updates {
            updater: Updater::new(&APP, VERSION),
            start: false,
            check: false,
            taken: None,
            installs: None,
            reading: None,
            closes: false,
            installing: false,
            on_about: None,
            offered: None,
            looks_until: None,
        }
    }
}

impl Updates {
    /// Looks for a newer version once, and says nothing unless there is one.
    pub fn check_at_start(&mut self) {
        self.start = true;
    }

    /// Whether the app was asked to close for an update since the last call. It ends then, also when
    /// closing the window would keep it in the system tray.
    pub fn take_close(&mut self) -> bool {
        std::mem::take(&mut self.closes)
    }

    /// Whether the updater has work to do in a pass: a check or an installation to start, or one to
    /// pick up. While the window is hidden in the tray no pass runs unless it is asked for.
    pub fn pending(&self) -> bool {
        let looking = self.looks_until.is_some_and(|until| Instant::now() < until);
        self.start || self.check || self.taken.is_some() || self.updater.is_installing() || *self.updater.status() == Status::Checking || looking
    }

    /// Looks for a newer version now, and says what came of it.
    pub fn check_now(&mut self) {
        self.check = true;
    }

    /// Takes `offer` up, as the user asked on Settings › About, unless it is not on offer now.
    pub fn take(&mut self, offer: Offer) {
        if self.offer() == Some(offer) {
            self.taken = Some(offer);
        }
    }

    /// What can be done about the newer version now.
    pub fn offer(&self) -> Option<Offer> {
        if self.updater.is_installing() {
            return None;
        }
        if *self.updater.status() == Status::Ready {
            return Some(Offer::Restart);
        }
        let release = self.updater.available()?;
        // Until the files are read, this copy is not known to replace itself.
        let installs = self.installs.as_ref().is_some_and(|(tag, installs)| *tag == release.tag && *installs);
        Some(if installs { Offer::Install } else { Offer::Download })
    }

    /// The page that says what is new in the newer version.
    pub fn whats_new(&self) -> Option<&str> {
        self.updater.available().map(|release| release.html_url.as_str()).filter(|url| safe_web_link(url))
    }

    /// Where the updates stand, in a line, and whether it is bad news. `None` before anything was
    /// looked for.
    pub fn line(&self, words: &UpdateWords) -> Option<(Label, bool)> {
        let running = [("app", crate::NAME), ("running", VERSION)];
        if self.updater.is_installing() {
            return Some((words.installing.clone(), false));
        }
        let line = match self.updater.status() {
            Status::Idle => {
                // The prompt's own line says why an installation did not start.
                if let Some(message) = self.updater.status_message() {
                    return Some((Label::from(message), true));
                }
                let version = self.updater.available().map(Release::version_label)?;
                Label::from(words.available_message.fill(&[("app", crate::NAME), ("version", &version)]))
            }
            Status::Checking => words.checking.clone(),
            Status::UpToDate => Label::from(words.up_to_date.fill(&running)),
            Status::Failed(why) => return Some((Label::from(format!("{} {why}", words.failed.as_str())), true)),
            Status::RateLimited => return Some((words.rate_limited.clone(), true)),
            Status::Installing => words.installing.clone(),
            Status::Ready => {
                let ready = if cfg!(windows) { &words.ready_after_exit } else { &words.ready_installed };
                Label::from(ready.fill(&running))
            }
            Status::Managed => Label::from(words.managed.fill(&running)),
            Status::Off => Label::from(words.off.fill(&running)),
            Status::Updated(version) => Label::from(words.updated.fill(&[("app", crate::NAME), ("version", version)])),
            Status::InstallFailed(why) => return Some((Label::from(words.install_failed.fill(&[("reason", why)])), true)),
            // A state a later updater adds.
            _ => return None,
        };
        Some((line, false))
    }

    /// One pass, before the window's dialogs show: starts the checks asked for, answers the dialogs
    /// and shows what came of a check. While `about_shows` Settings › About says that itself, and
    /// what it showed opens no dialog afterwards.
    /// With `can_close` false the app has work under way that closing would cut short.
    pub fn pump(&mut self, ctx: &Context, dialogs: &mut DialogHost, about_shows: bool, can_close: bool) {
        // Answered before the dialog is kept open below, so an outcome that was closed stays closed.
        match dialogs.take::<UpdateCheckDialog>() {
            Some(DialogResult::Ok(CheckChoice::CheckNow | CheckChoice::CheckAgain)) => self.check = true,
            Some(DialogResult::Ok(CheckChoice::Update)) => self.taken = Some(Offer::Install),
            Some(DialogResult::Ok(CheckChoice::Download)) => self.taken = Some(Offer::Download),
            Some(DialogResult::Ok(CheckChoice::RestartToUpdate)) => self.taken = Some(Offer::Restart),
            Some(_) => self.updater.dismiss_status(),
            None => {}
        }
        if std::mem::take(&mut self.check) {
            // Its outcome is new, even when it comes to what the page showed before.
            self.on_about = None;
            self.updater.check_now();
            self.looks_until = Some(Instant::now() + LOOKS);
        } else if std::mem::take(&mut self.start) {
            self.updater.check_at_start();
            self.looks_until = Some(Instant::now() + LOOKS);
        }
        self.updater.tick(ctx);
        self.read_installs(ctx);
        match self.taken.take() {
            Some(Offer::Install) => {
                // The download may start while work is under way; the app closes only after it.
                self.updater.request_install(true);
            }
            Some(Offer::Download) => {
                let url = self.whats_new().map_or_else(|| APP.releases_url(), str::to_owned);
                open::request_open(ctx, open::OpenRequest::url(&url, true));
            }
            Some(Offer::Restart) => self.updater.restart_to_update(),
            None => {}
        }
        match self.updater.run(dialogs, can_close) {
            Action::OpenUrl(url) => open::request_open(ctx, open::OpenRequest::url(&url, true)),
            // The app closes as when the user closes it; the update installs once it has.
            Action::Close => {
                self.closes = true;
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            }
            _ => {}
        }
        let running = self.updater.is_installing();
        if running && !self.installing {
            // However the installation started (this page, the check's dialog or the prompt), the
            // status follows it: the updater turns it into Ready when it is done, and Restart to
            // Update is offered when work holds the close. No check starts while it runs.
            self.updater.check_now();
        }
        // Only a failed install ends it without an update waiting for the app to close.
        self.installing = running || (self.installing && *self.updater.status() == Status::Ready);
        if self.installing && !can_close {
            // Not all work wakes the window as it ends, and the update waits for all of it.
            ctx.request_repaint_after(WAITS);
        }
        let status = self.updater.status();
        if about_shows {
            self.on_about = Some(status.clone());
        } else if self.on_about.as_ref().is_some_and(|seen| seen != status) {
            self.on_about = None;
        }
        let read = self.on_about.as_ref() == Some(status);
        let shows = !about_shows && !self.updater.prompt_open() && *status != Status::Idle && !read;
        if shows && !dialogs.is_open::<UpdateCheckDialog>() {
            dialogs.open(UpdateCheckDialog::new(VERSION));
        } else if !shows && dialogs.is_open::<UpdateCheckDialog>() {
            dialogs.cancel::<UpdateCheckDialog>(ctx);
            // The app's own withdrawal is not the user's dismissal of the outcome.
            let _ = dialogs.take::<UpdateCheckDialog>();
        }
        if let Some(dialog) = dialogs.get_mut::<UpdateCheckDialog>() {
            dialog.set_app(&APP);
            dialog.set_status(self.updater.status().clone());
            dialog.set_installing(self.updater.is_installing());
            dialog.set_message(self.updater.status_message());
        }
        // The command states, worked out before this pass, follow the offer in the next one.
        let offer = self.offer();
        if std::mem::replace(&mut self.offered, offer) != offer {
            ctx.request_repaint();
        }
    }

    /// Reads whether this copy can install the newest release itself, once for each release. It
    /// reads the installed files, which can take long on slow storage, so a thread of its own does,
    /// and until it has answered the release is offered as a download.
    fn read_installs(&mut self, ctx: &Context) {
        if let Some((tag, answer)) = &self.reading {
            let installs = match answer.try_recv() {
                Ok(installs) => Some(installs),
                Err(TryRecvError::Disconnected) => Some(false),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(installs) = installs {
                self.installs = Some((tag.clone(), installs));
                self.reading = None;
            }
        }
        let Some(release) = self.updater.available() else { return };
        let known = |tag: Option<&String>| tag.is_some_and(|tag| *tag == release.tag);
        if known(self.installs.as_ref().map(|(tag, _)| tag)) || known(self.reading.as_ref().map(|(tag, _)| tag)) {
            return;
        }
        let (tx, answer) = channel();
        let (asked, wake) = (release.clone(), ctx.clone());
        let spawned = std::thread::Builder::new().name("update-install-read".into()).spawn(move || {
            let installs = self_update::is_self_updating(&APP) && self_update::release_installs(&APP, &asked);
            let _ = tx.send(installs);
            wake.request_repaint();
        });
        match spawned {
            Ok(_) => self.reading = Some((release.tag.clone(), answer)),
            Err(e) => {
                log::warn!("{} couldn't read whether it installs the update itself ({e})", APP.name);
                self.installs = Some((release.tag.clone(), false));
            }
        }
    }

    /// The app is closing for good: an update that is ready installs once it has closed.
    pub fn closing(&mut self) {
        self.updater.start_pending_update();
    }

    /// What the last requested check came to.
    #[cfg(test)]
    pub fn status(&self) -> &Status {
        self.updater.status()
    }

    /// The updater `updater`, whose copy of the app can install a release itself when `installs`.
    #[cfg(test)]
    pub fn scripted(updater: Updater, release: &Release, installs: bool) -> Self {
        Updates { updater, installs: Some((release.tag.clone(), installs)), ..Updates::default() }
    }

    /// As the updater asks for the app to close.
    #[cfg(test)]
    pub fn ask_to_close(&mut self) {
        self.closes = true;
    }

    /// FontCraft as the updater knows it.
    #[cfg(test)]
    pub fn app() -> &'static App {
        &APP
    }
}
