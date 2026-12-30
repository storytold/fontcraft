//! Settings › Start-up: whether the app starts as the user signs in, and goes on running in the
//! system tray, or the macOS menu bar, when its window is closed.

pub mod autostart;

use craft::egui::Ui;
use craft::theme::variant::Tone;
use craft::ui::contract::Show as _;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::preferences::{PageSpec, PrefValue, RowKind, RowSpec};

use crate::words::LibraryWords;
use autostart::{Entry, Unavailable};

/// The page's key in the Settings window.
pub const PAGE: &str = "startup";
const SIGN_IN: &str = "startup.sign_in";
const FAILED: &str = "startup.failed";
/// The row of `[startup] close_to_tray`, which the Settings window changes with its other settings.
pub const CLOSE_TO_TRAY: &str = "startup.close_to_tray";

/// What the Start-up page keeps while the Settings window is open. The system's entry is read
/// when the page is first shown, so a change made in the system's own settings shows the next
/// time the window opens.
#[derive(Default)]
pub struct StartupPage {
    /// The entry for this run and whether it is in place; `None` until read.
    read: Option<Result<(Entry, bool), Unavailable>>,
    /// Why the last change couldn't be made.
    failure: Option<String>,
}

impl StartupPage {
    /// Reads the system's entry, the first time only.
    pub fn read(&mut self) {
        self.read.get_or_insert_with(|| {
            autostart::for_this_run().map(|entry| {
                let on = autostart::is_on(&entry);
                // It may have come or gone since the app started.
                autostart::starts_by_entry(&entry);
                (entry, on)
            })
        });
    }

    /// The page, with whether closing the window keeps the app in the tray.
    pub fn page<'a>(&'a self, words: &'a LibraryWords, close_to_tray: bool) -> PageSpec<'a> {
        let (available, on) = match &self.read {
            Some(Ok((_, on))) => (true, *on),
            Some(Err(Unavailable)) | None => (false, false),
        };
        let mac = cfg!(target_os = "macos");
        let hides = crate::tray::AVAILABLE && close_to_tray;
        let help = if !available {
            &words.startup_unavailable
        } else if mac && hides {
            &words.startup_sign_in_help_menu_bar
        } else if mac {
            &words.startup_sign_in_help_mac
        } else if hides {
            &words.startup_sign_in_help_tray
        } else {
            &words.startup_sign_in_help_other
        };
        let (tray, tray_help) =
            if mac { (&words.startup_menu_bar, &words.startup_menu_bar_help) } else { (&words.startup_tray, &words.startup_tray_help) };
        let rows = vec![
            RowSpec::new(FAILED, words.startup_failed.as_str(), RowKind::CustomRows).visible(self.failure.is_some()),
            RowSpec::new(SIGN_IN, words.startup_sign_in.as_str(), RowKind::Bool(on))
                .help(help.as_str())
                .enabled(available)
                .keywords("login log in autostart launch boot startup"),
            RowSpec::new(CLOSE_TO_TRAY, tray.as_str(), RowKind::Bool(close_to_tray))
                .help(tray_help.as_str())
                .visible(crate::tray::AVAILABLE)
                .keywords("minimise minimize background notification area dock keep running quit"),
        ];
        PageSpec::new(PAGE, words.startup_page.as_str(), rows).resettable(false)
    }

    /// Applies a change of one of the page's rows. Returns whether `key` is the page's.
    pub fn set(&mut self, key: &str, value: &PrefValue) -> bool {
        if key != SIGN_IN {
            return key.starts_with("startup.");
        }
        let (PrefValue::Bool(on), Some(Ok((entry, current)))) = (value, &mut self.read) else { return true };
        match autostart::set(entry, *on) {
            Ok(()) => self.failure = None,
            Err(e) => self.failure = Some(e.to_string()),
        }
        *current = autostart::is_on(entry);
        autostart::starts_by_entry(entry);
        true
    }

    /// Shows one of the page's own rows. Returns whether `key` is the page's.
    pub fn custom_row(&self, ui: &mut Ui, key: &str, words: &LibraryWords) -> bool {
        if key != FAILED {
            return key.starts_with("startup.");
        }
        if let Some(error) = &self.failure {
            Notice::new(Tone::Bad, words.startup_failed.fill(&[("error", error)])).layout(NoticeLayout::Inline).show(ui);
        }
        true
    }
}
