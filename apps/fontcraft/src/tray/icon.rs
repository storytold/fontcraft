//! The icon in the system tray and its menu.

use super::Ask;

#[cfg(windows)]
use {
    super::Request,
    tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

/// The app icon at the tray's size.
#[cfg(windows)]
const PNG: &[u8] = include_bytes!("../../../../assets/app-icon/hicolor/32x32/apps/ai.storyteller.fontcraft.png");

/// The icon, in the tray until it is dropped.
#[cfg(windows)]
pub struct Icon {
    show: MenuItem,
    quit: MenuItem,
    /// `None` in tests, which leave the user's tray alone.
    _icon: Option<TrayIcon>,
}

#[cfg(windows)]
impl Icon {
    /// Puts the icon in the tray. A click on it asks for the window, and its menu for that or to quit.
    pub fn new(ask: Ask) -> Result<Self, String> {
        let (show, quit) = (MenuItem::new("", true, None), MenuItem::new("", true, None));
        let menu = Menu::new();
        menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit]).map_err(|e| e.to_string())?;
        let image = eframe::icon_data::from_png_bytes(PNG).map_err(|e| e.to_string())?;
        let image = tray_icon::Icon::from_rgba(image.rgba, image.width, image.height).map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(crate::NAME)
            .with_icon(image)
            .build()
            .map_err(|e| e.to_string())?;
        let (show_id, quit_id, menu_ask) = (show.id().clone(), quit.id().clone(), ask.clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == show_id {
                menu_ask(Request::Show);
            } else if event.id == quit_id {
                menu_ask(Request::Quit);
            }
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                ask(Request::Show);
            }
        }));
        Ok(Icon { show, quit, _icon: Some(icon) })
    }

    /// The menu's labels, in the interface language.
    pub fn label(&mut self, show: &str, quit: &str) {
        for (item, text) in [(&self.show, show), (&self.quit, quit)] {
            if item.text() != text {
                item.set_text(text);
            }
        }
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon { show: MenuItem::new("", true, None), quit: MenuItem::new("", true, None), _icon: None }
    }
}

/// No icon: see [`super::AVAILABLE`].
#[cfg(not(windows))]
pub struct Icon;

#[cfg(not(windows))]
impl Icon {
    pub fn new(_: Ask) -> Result<Self, String> {
        Err("only Windows has one".to_owned())
    }

    pub fn label(&mut self, _: &str, _: &str) {}

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon
    }
}
