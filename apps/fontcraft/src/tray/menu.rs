//! What the menu of the tray's icon shows of the fonts, and what is picked there.

// Linux has no tray, so nothing there reads the menu or picks from it.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code, reason = "Linux has no tray"))]

use craft_font_library::MarkId;

/// The most characters of a collection's name the menu shows, as a menu is as wide as its longest
/// item.
const LONGEST: usize = 60;

/// The part of the menu that follows the library.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    /// Deactivate All Fonts can be picked.
    pub deactivate_all: bool,
    /// The collections, in the sidebar's order.
    pub collections: Vec<Entry>,
}

/// A collection's item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: MarkId,
    /// Its name as the menu shows it ([`title`]).
    pub title: String,
    pub mark: Mark,
    pub enabled: bool,
}

/// How many of a collection's fonts that can be active are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Off,
    On,
    Mixed,
}

/// What the menu's user asks of the fonts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    DeactivateAll,
    /// A click on the collection's switch.
    Collection(MarkId),
}

/// `name` on one line of a menu, cut when it is very long.
pub fn title(name: &str) -> String {
    // A menu reads a tab as the start of a shortcut.
    let mut letters = name.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut title: String = letters.by_ref().take(LONGEST).collect();
    if letters.next().is_some() {
        title.push('…');
    }
    title
}
