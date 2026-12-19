//! The top bar: the sidebar toggle, the library's search field and the search options popover (whether the search
//! also finds collections, tags and folders, and the sort), which also saves the search as a
//! smart filter.

use craft::behavior::IconId;
use craft::egui::{Id, Ui};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Gap, Props as _, RowAlign, Show as _, ShowContainer as _};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::popover::Popover;
use craft::ui::runtime::env::Env;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;

use super::commands::LibraryCommand;
use super::smart_ui::Ask;
use super::{Action, Library, Place};
use crate::prefs::{LibraryView, SortBy};
use crate::words::LibraryWords;

/// What the top bar keeps between frames.
#[derive(Debug, Default)]
pub struct State {
    /// The sort popover is open.
    filter_open: bool,
}

/// The id of the library's search field, which Find focuses.
pub(super) fn search_id() -> Id {
    Id::unique("library-search")
}

/// Shows the top bar.
pub fn show(ui: &mut Ui, library: &mut Library) {
    let words = Env::of(ui).words::<LibraryWords>().clone();
    let in_library = matches!(library.place, Place::Library(_));
    let mut ask = None;
    Bar::new(words.top_bar.clone(), BarKind::Tool).tab_stops().gap(Gap::Item).show(ui, |ui, _| {
        // The toggle stands in the body, whose members sit on the line's middle, so it lines up with
        // the search field; the search field and the sort button are centred in the room after it.
        ToggleButton::command(LibraryCommand::ToggleSidebar).icon(IconId::new("panel_left")).icon_only().show(ui);
        Row::new().fill_width().gap(Gap::Item).align(RowAlign::Center).show(ui, |ui, _| {
            TextField::search(words.search.clone(), Bind::bound(&mut library.search))
                .placeholder(words.search_hint.clone())
                .id(search_id())
                .enabled(in_library)
                .show(ui);
            let guide =
                IconButton::new(IconId::new("question_mark")).label(words.search_guide.clone()).tooltip(words.search_guide_tip.clone()).show(ui);
            if guide.clicked() {
                ask = Some(Action::SearchGuide);
            }
            let filter =
                IconButton::new(IconId::new("sort")).label(words.sort_filter.clone()).selected(changed(&library.view)).enabled(in_library).show(ui);
            if filter.clicked() {
                library.topbar.filter_open = !library.topbar.filter_open;
            }
            if let Some(action) = filter_popover(ui, library, &words, &filter) {
                ask = Some(action);
            }
        });
    });
    if let Some(action) = ask {
        library.ask(action);
    }
}

/// Whether the popover's choices differ from their defaults, which the button shows.
fn changed(view: &LibraryView) -> bool {
    let default = LibraryView::default();
    view.sort != default.sort || view.search_places != default.search_places
}

/// The popover the sort button opens: the sort, then Save Search as Smart Filter.
fn filter_popover(ui: &mut Ui, library: &mut Library, words: &LibraryWords, opener: &craft::egui::Response) -> Option<Action> {
    let reason = if library.marks().read_only().is_some() {
        Some(words.smart_read_only.clone())
    } else if library.search.trim().is_empty() {
        Some(words.smart_search_needed.clone())
    } else if library.query.search_as_filter(&library.search).is_none() {
        Some(words.smart_search_unsupported.clone())
    } else {
        None
    };
    let mut ask = None;
    let (view, search) = (&mut library.view, &library.search);
    Popover::new(words.sort_filter.clone(), Bind::bound(&mut library.topbar.filter_open)).opened_by(opener).show(ui, |ui, _| {
        Stack::new().gap(Gap::Item).show(ui, |ui, _| {
            // Search also finds: the places whose names the search holds, listed over the families.
            Text::new(words.search_also_finds.clone()).role(TypeRole::SectionCaption).shade(Shade::Muted).show(ui);
            Checkbox::new(Bind::bound(&mut view.search_places)).label(words.search_places.clone()).show(ui);
            Divider::horizontal().show(ui);
            Text::new(words.sort.clone()).role(TypeRole::SectionCaption).shade(Shade::Muted).show(ui);
            RadioGroup::new(words.sort.clone(), Bind::bound(&mut view.sort)).show(ui, |ui, _| {
                // The choices stand as a menu's rows do, one control high with no gap.
                Stack::new().gap(Gap::None).show(ui, |ui, _| {
                    Radio::new(SortBy::Name).label(words.sort_name.clone()).show(ui);
                    Radio::new(SortBy::NameDescending).label(words.sort_name_descending.clone()).show(ui);
                    Radio::new(SortBy::RecentlyAdded).label(words.sort_recent.clone()).show(ui);
                    Radio::new(SortBy::Styles).label(words.sort_styles.clone()).show(ui);
                });
            });
            Divider::horizontal().show(ui);
            let save = Button::new(words.smart_save_search.clone()).enabled(reason.is_none());
            let save = if let Some(reason) = &reason { save.tooltip(reason.clone()) } else { save };
            if save.show(ui).clicked() {
                ask = Some(Action::Smart(Ask::FromSearch(search.clone())));
            }
        });
    });
    ask
}
