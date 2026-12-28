//! Updates of FontCraft itself: one quiet check as the app starts, and Help › Check for Updates…. The
//! suite's updater does the work ([`craft::update::updater`]): it reads the suite's signed catalog, else
//! the releases on GitHub, offers a newer version in the prompt every Craft app shows, and installs
//! it once the app has closed. What it finds stands on Settings › About too, where the update can
//! be started later. A version chosen in the launcher is left alone.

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
    /// The newest release's tag, with whether this copy can install it itself.
    installs: Option<(String, bool)>,
    /// The app was asked to close, so the update that is ready installs.
    closes: bool,
    /// An update was installed or is being installed, so the app is to close.
    installing: bool,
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
            installing: false,
            closes: false,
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

    /// Takes `offer` up, as the user asked on Settings › About.
    pub fn take(&mut self, offer: Offer) {
        self.taken = Some(offer);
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
    /// and shows what came of a check. While `about_shows` Settings › About says that itself.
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
            self.updater.check_now();
            self.looks_until = Some(Instant::now() + LOOKS);
        } else if std::mem::take(&mut self.start) {
            self.updater.check_at_start();
            self.looks_until = Some(Instant::now() + LOOKS);
        }
        self.installing |= self.updater.is_installing();
        self.updater.tick(ctx);
        if let Some(release) = self.updater.available()
            && self.installs.as_ref().is_none_or(|(tag, _)| *tag != release.tag)
        {
            // It reads the installed files, so it is asked once for a release.
            let installs = self_update::is_self_updating(&APP) && self_update::release_installs(&APP, release);
            self.installs = Some((release.tag.clone(), installs));
        }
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
        if self.installing && !can_close {
            // Not all work wakes the window as it ends, and the update waits for all of it.
            ctx.request_repaint_after(WAITS);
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
        let shows = !about_shows && !self.updater.prompt_open() && *self.updater.status() != Status::Idle;
        if shows && !dialogs.is_open::<UpdateCheckDialog>() {
            dialogs.open(UpdateCheckDialog::new(VERSION));
        } else if !shows && dialogs.is_open::<UpdateCheckDialog>() {
            dialogs.cancel::<UpdateCheckDialog>(ctx);
        }
        if let Some(dialog) = dialogs.get_mut::<UpdateCheckDialog>() {
            dialog.set_app(&APP);
            dialog.set_status(self.updater.status().clone());
            dialog.set_installing(self.updater.is_installing());
            dialog.set_message(self.updater.status_message());
        }
    }

    /// The app is closing for good: an update that is ready installs once it has closed.
    pub fn closing(&mut self) {
        self.updater.start_pending_update();
    }

    /// The updater `updater`, whose copy of the app can install a release itself when `installs`.
    #[cfg(test)]
    pub fn scripted(updater: Updater, release: &Release, installs: bool) -> Self {
        Updates { updater, installs: Some((release.tag.clone(), installs)), ..Updates::default() }
    }

    /// FontCraft as the updater knows it.
    #[cfg(test)]
    pub fn app() -> &'static App {
        &APP
    }
}
