#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
// No console window behind the app in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! FontCraft: the fonts the Craft App Suite's apps can use, and the font collections to
//! add to the suite's font store.

mod app;
mod filter_rows;
mod fonts;
mod language;
mod library;
mod look;
mod menus;
mod prefs;
mod remote;
mod scrolls;
mod settings;
mod shortcuts;
mod startup;
mod tray;
mod updates;
mod words;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use craft::behavior::placement::Defaults;
use craft::ui::shell::app::{AppSpec, run};
use craft::window::restore::Store;

/// The Wayland app id and the name eframe keeps the app under.
const APP_ID: &str = "ai.storyteller.fontcraft";
/// The window and Dock icon (assets/app-icon/README.md): macOS gets the tile on Apple's grid.
#[cfg(target_os = "macos")]
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/fontcraft-macos-512.png");
#[cfg(not(target_os = "macos"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.fontcraft.png");

/// The product name, in the window title.
const NAME: &str = "FontCraft";

fn main() -> ExitCode {
    // The launcher reads the installed version from this line.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("fontcraft {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    env_logger::init();
    if std::env::args().nth(1).as_deref() == Some("--deactivate-all") {
        return deactivate_all();
    }
    let in_tray = std::env::args().nth(1).as_deref() == Some(tray::ARGUMENT);
    if tray::hand_over(in_tray) {
        return ExitCode::SUCCESS;
    }
    let placement = Arc::new(Mutex::new(Store::open(prefs::SETTINGS_ID)));
    let spec = AppSpec::new(APP_ID, NAME, Defaults::new([1180.0, 760.0], [720.0, 480.0])).placement(placement).icon(APP_ICON_PNG);
    // The window shows for a moment before it hides, which must not take the focus from another app.
    let spec = if in_tray { spec.automated() } else { spec };
    match run(spec, move |ctx| app::FontCraft::new(ctx, in_tray)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fontcraft: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--deactivate-all`: deactivates every font the app activated, without a window, for
/// uninstallers, and leaves those off that the app would turn on again after a move to the trash or
/// a deletion that was cut short. Fails while the app runs, and when a portable copy leaves fonts
/// on the old record of an installed app.
fn deactivate_all() -> ExitCode {
    let place = prefs::data_place();
    let record = library::activation::record_dir(&place);
    let left = library::activation::left_on_old_record(&place);
    let library_data = match place {
        prefs::DataPlace::Nowhere => None,
        prefs::DataPlace::At { library, .. } => Some(library),
    };
    match library::activation::deactivate_recorded(record, &*craft_font_activation::for_this_system()) {
        Ok(None) if left.is_none() => println!("fontcraft: no fonts are active"),
        Ok(None) => {}
        Ok(Some(files)) => println!("fontcraft: deactivated every font ({files} files)"),
        Err(e) => {
            eprintln!("fontcraft: fonts could not be deactivated: {e}");
            return ExitCode::FAILURE;
        }
    }
    // Nobody is there to ask about the fonts this copy activated while it was portable.
    if let Some(portable) = library::activation::LeftPortable::find() {
        match library::activation::deactivate_recorded(Ok(Some(portable.record)), &*craft_font_activation::for_this_system()) {
            Ok(files) => println!("fontcraft: deactivated the fonts of the portable version ({} files)", files.unwrap_or(0)),
            Err(e) => {
                eprintln!("fontcraft: the fonts of the portable version could not be deactivated: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    if let Some(old) = left {
        eprintln!(
            "fontcraft: the record in {} lists fonts this portable copy can't turn off: it leaves that record to an installed FontCraft",
            old.display()
        );
        return ExitCode::FAILURE;
    }
    if library_data.is_none_or(|data| library::trash::leave_all_off(&data)) {
        return ExitCode::SUCCESS;
    }
    eprintln!("fontcraft: some fonts may be activated again when FontCraft starts: the record of moves to the trash could not be changed");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    /// Two egui revisions in one build give two incompatible `Ui` types, and `[patch]` applies only
    /// at the workspace root, so the patches here must follow craft-libs' pins.
    #[test]
    fn egui_and_winit_come_from_the_forks_craft_libs_pins() {
        if let Err(e) = craft::egui_fork::check_lockfile(include_str!("../../../Cargo.lock")) {
            panic!("Cargo.lock: {e}");
        }
    }
}
