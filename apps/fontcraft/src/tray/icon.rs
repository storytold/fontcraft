//! The icon in the system tray, or in the macOS menu bar, and its menu.

use super::{Ask, Menu};

#[cfg(windows)]
use {
    super::{Mark, Pick, Request},
    craft_font_library::MarkId,
    tray_icon::menu::{CheckMenuItem, Menu as Popup, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
    tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

#[cfg(target_os = "macos")]
use {
    super::{Mark, Pick, Request},
    craft_font_os_macos_shim::menu_bar::{Asked, Check, Choice, MenuBarIcon},
};

/// The labels of the menu's own items, in the interface language.
#[derive(Clone, Copy)]
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code, reason = "Linux has no tray"))]
pub struct Labels<'a> {
    pub show: &'a str,
    pub deactivate_all: &'a str,
    /// Of the submenu that holds the collections.
    pub collections: &'a str,
    pub quit: &'a str,
}

/// The app icon at the tray's size.
#[cfg(windows)]
const PNG: &[u8] = include_bytes!("../../../../assets/app-icon/hicolor/32x32/apps/ai.storyteller.fontcraft.png");

/// The ids of the menu's items. The menu handler muda keeps is the first one set, so the items of
/// every icon made later have to match the ids it compares with.
#[cfg(windows)]
const SHOW_ID: &str = "fontcraft-tray-show";
#[cfg(windows)]
const QUIT_ID: &str = "fontcraft-tray-quit";
#[cfg(windows)]
const DEACTIVATE_ID: &str = "fontcraft-tray-deactivate-all";
#[cfg(windows)]
const COLLECTIONS_ID: &str = "fontcraft-tray-collections";
/// Followed by the collection's id.
#[cfg(windows)]
const COLLECTION_ID: &str = "fontcraft-tray-collection:";

/// The icon, in the tray until it is dropped.
#[cfg(windows)]
pub struct Icon {
    show: MenuItem,
    deactivate_all: MenuItem,
    collections: Submenu,
    /// The collections' items, in the menu's order.
    entries: Vec<(MarkId, CheckMenuItem)>,
    quit: MenuItem,
    /// `None` in tests, which leave the user's tray alone.
    _icon: Option<TrayIcon>,
}

#[cfg(windows)]
impl Icon {
    /// Puts the icon in the tray. A click on it asks for the window, and its menu for that, for a
    /// change to the fonts or to quit.
    pub fn new(ask: Ask) -> Result<Self, String> {
        let mut icon = Icon::items();
        let menu = Popup::new();
        let (above, below) = (PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
        menu.append_items(&[&icon.show, &above, &icon.deactivate_all, &icon.collections, &below, &icon.quit]).map_err(|e| e.to_string())?;
        let image = eframe::icon_data::from_png_bytes(PNG).map_err(|e| e.to_string())?;
        let image = tray_icon::Icon::from_rgba(image.rgba, image.width, image.height).map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(crate::NAME)
            .with_icon(image)
            .build()
            .map_err(|e| e.to_string())?;
        let menu_ask = ask.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let id = event.id.0.as_str();
            let request = match id {
                SHOW_ID => Some(Request::Show),
                QUIT_ID => Some(Request::Quit),
                DEACTIVATE_ID => Some(Request::Pick(Pick::DeactivateAll)),
                _ => id.strip_prefix(COLLECTION_ID).and_then(|id| id.parse().ok()).map(|id| Request::Pick(Pick::Collection(id))),
            };
            if let Some(request) = request {
                menu_ask(request);
            }
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                ask(Request::Show);
            }
        }));
        icon._icon = Some(tray);
        Ok(icon)
    }

    /// The items, without labels and in no tray.
    fn items() -> Self {
        Icon {
            show: MenuItem::with_id(SHOW_ID, "", true, None),
            deactivate_all: MenuItem::with_id(DEACTIVATE_ID, "", false, None),
            collections: Submenu::with_id(COLLECTIONS_ID, "", false),
            entries: Vec::new(),
            quit: MenuItem::with_id(QUIT_ID, "", true, None),
            _icon: None,
        }
    }

    /// The menu's labels, in the interface language.
    pub fn label(&mut self, labels: Labels<'_>) {
        for (item, text) in [(&self.show, labels.show), (&self.deactivate_all, labels.deactivate_all), (&self.quit, labels.quit)] {
            if item.text() != text {
                item.set_text(text);
            }
        }
        if self.collections.text() != labels.collections {
            self.collections.set_text(labels.collections);
        }
    }

    /// Brings the menu to what it shows of the fonts. An open menu stays open: its items change in
    /// place, and are replaced only when the collections or their order changed.
    pub fn update(&mut self, menu: &Menu) {
        self.deactivate_all.set_enabled(menu.deactivate_all);
        if !self.entries.iter().map(|(id, _)| *id).eq(menu.collections.iter().map(|entry| entry.id)) {
            for (_, item) in self.entries.drain(..) {
                if let Err(e) = self.collections.remove(&item) {
                    log::warn!("tray menu: {e}");
                }
            }
            for entry in &menu.collections {
                let item = CheckMenuItem::with_id(format!("{COLLECTION_ID}{}", entry.id), "", false, false, None);
                match self.collections.append(&item) {
                    Ok(()) => self.entries.push((entry.id, item)),
                    Err(e) => log::warn!("tray menu: {e}"),
                }
            }
        }
        for ((_, item), entry) in self.entries.iter().zip(&menu.collections) {
            // muda reads one `&` as the mark of a mnemonic.
            let title = entry.title.replace('&', "&&");
            if item.text() != title {
                item.set_text(title);
            }
            item.set_enabled(entry.enabled);
            // Windows has no mixed mark in a menu.
            item.set_checked(entry.mark == Mark::On);
        }
        self.collections.set_enabled(!menu.collections.is_empty());
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon::items()
    }
}

/// The icon at the menu bar's size, twice as dense: macOS draws it in the menu bar's own colour.
#[cfg(target_os = "macos")]
const PNG: &[u8] = include_bytes!("../../../../assets/app-icon/fontcraft-menubar-36.png");

/// The icon, in the menu bar until it is dropped. It is not tray-icon's, whose menu needs muda's menu
/// event handler: a process has one, which the app's menu bar sets ([`crate::menus`]).
#[cfg(target_os = "macos")]
pub struct Icon {
    /// `None` in tests, which leave the user's menu bar alone.
    bar: Option<MenuBarIcon>,
}

#[cfg(target_os = "macos")]
impl Icon {
    /// Puts the icon in the menu bar. A click on it opens its menu, which asks for the window, for a
    /// change to the fonts or to quit.
    pub fn new(ask: Ask) -> Result<Self, String> {
        let bar = MenuBarIcon::new(PNG, crate::NAME, move |asked| {
            let request = match asked {
                Asked::Show => Some(Request::Show),
                Asked::Quit => Some(Request::Quit),
                Asked::DeactivateAll => Some(Request::Pick(Pick::DeactivateAll)),
                Asked::Collection(id) => id.parse().ok().map(|id| Request::Pick(Pick::Collection(id))),
            };
            if let Some(request) = request {
                ask(request);
            }
        })?;
        Ok(Icon { bar: Some(bar) })
    }

    /// The menu's labels, in the interface language.
    pub fn label(&mut self, labels: Labels<'_>) {
        if let Some(bar) = &self.bar {
            bar.label(labels.show, labels.deactivate_all, labels.collections, labels.quit);
        }
    }

    /// Brings the menu to what it shows of the fonts.
    pub fn update(&mut self, menu: &Menu) {
        let Some(bar) = &mut self.bar else { return };
        let choices: Vec<Choice> = menu
            .collections
            .iter()
            .map(|entry| Choice {
                id: entry.id.to_string(),
                title: entry.title.clone(),
                check: match entry.mark {
                    Mark::Off => Check::Off,
                    Mark::On => Check::On,
                    Mark::Mixed => Check::Mixed,
                },
                enabled: entry.enabled,
            })
            .collect();
        bar.update(menu.deactivate_all, &choices);
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon { bar: None }
    }
}

/// No icon: see [`super::AVAILABLE`].
#[cfg(not(any(windows, target_os = "macos")))]
pub struct Icon;

#[cfg(not(any(windows, target_os = "macos")))]
impl Icon {
    pub fn new(_: Ask) -> Result<Self, String> {
        Err("only Windows and macOS have one".to_owned())
    }

    pub fn label(&mut self, _: Labels<'_>) {}

    pub fn update(&mut self, _: &Menu) {}

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon
    }
}
