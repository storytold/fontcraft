//! The library's commands: what the keys, the buttons, the menus and the tiles' hover actions
//! run, and the state each shows. They are app commands: the window hands them to
//! [`Library::run`] after the pass that fired them.

use craft::egui::Context;
use craft::font_manager::glyphs::GlyphCell;
use craft::ui::contract::{CommandSet, Tracked};
use craft::ui::runtime::commands::{CommandState, CommandStates, FireSource, Fired};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::runtime::windows::WindowHost;

use super::activation::{Change, Target};
use super::activation_ui::Unmet;
use craft_font_activation::Request as ActivationRequest;
use craft_font_library::{FamilyKey, Snapshot, View};

use super::glyphs::{self, CopyWhat};
use super::marks_ui::{self, Request};
use super::smart_ui::Ask;
use super::view::{SIZE_STEP, SIZES};
use super::{Action, Library, Place};
use crate::prefs::{Layout, SAMPLE_SIZE};
use crate::updates::Offer;
use crate::words::LibraryWords;

/// The library's commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, CommandSet)]
#[command(prefix = "library")]
pub enum LibraryCommand {
    /// Move the keyboard focus to the search field of the view shown.
    #[command(label = "Find", icon = "search", default = "Cmd+F")]
    Find,
    /// Mark the selected families as favourites, or unmark them when all are.
    #[command(label = "Toggle Favourite", icon = "star", default = "Cmd+D")]
    ToggleFavourite,
    /// Ask for a folder to add to the library.
    #[command(label = "Add Folder…", icon = "new_folder", default = "Cmd+O")]
    AddFolder,
    /// Make a collection and start naming it.
    #[command(label = "New Collection", icon = "plus", default = "Cmd+N")]
    NewCollection,
    /// Make a tag and start naming it.
    #[command(label = "New Tag", icon = "plus", default = "Cmd+T")]
    NewTag,
    /// Open the smart filter editor on a new filter.
    #[command(label = "New Smart Filter…", icon = "funnel")]
    NewSmartFilter,
    /// Open the smart filter editor on a filter made from the search words.
    #[command(label = "Save Search as Smart Filter…", icon = "funnel")]
    SaveSearch,
    /// Rename the collection, tag or folder the sidebar shows.
    #[command(label = "Rename", icon = "pencil", default = "F2")]
    RenamePlace,
    /// Put the names of the selected families, or of the family a context menu was opened on, on
    /// the clipboard.
    #[command(label = "Copy Family Name", icon = "copy", default = "Cmd+Shift+C")]
    CopyFamilyName,
    /// Show the file of the selected family, or of the family a context menu was opened on, in the
    /// system's file manager.
    #[command(label = "Show in Folder", icon = "folder_open", default = "Cmd+Shift+R")]
    RevealFile,
    /// Activate the selected families of the library view shown, or the sidebar item a context menu
    /// was opened on. While the sidebar has the keys, its key activates the folder, collection, tag,
    /// smart filter or Favourites shown there.
    #[command(label = "Activate", icon = "success", default = "Cmd+Shift+A")]
    Activate,
    /// Deactivate the selected families of the library view shown, or the sidebar item a context
    /// menu was opened on. While the sidebar has the keys, its key deactivates what is shown there,
    /// as Activate's does.
    #[command(label = "Deactivate", icon = "circle", default = "Cmd+Shift+D")]
    Deactivate,
    /// Deactivate the selected families of the library view shown when all their faces are active,
    /// else activate them. The sidebar takes Space itself, to open its row; another key given to the
    /// command acts there on what is shown, as Activate's does.
    #[command(label = "Toggle Active", icon = "success", default = "Space")]
    ToggleActive,
    /// Deactivate every font the app activated.
    #[command(label = "Deactivate All Now", icon = "circle")]
    DeactivateAll,
    /// Stop wanting the active fonts whose files are gone from the library.
    #[command(label = "Forget Missing Fonts", icon = "close")]
    ForgetMissing,
    /// Try the active fonts the system refused again.
    #[command(label = "Retry Failed Fonts", icon = "refresh")]
    RetryActivation,
    /// Put the activation record's backup in place of one that can't be used.
    #[command(label = "Restore Backup", icon = "undo")]
    RestoreActivationBackup,
    /// Open the settings.
    #[command(label = "Settings…", icon = "settings", default = "Cmd+,")]
    Settings,
    /// Show the sidebar beside the families, or hide it.
    #[command(label = "Show Sidebar", icon = "panel_left", default = "Cmd+Alt+S")]
    ToggleSidebar,
    /// Show the filter column beside the families, or hide it.
    #[command(label = "Show Filters", icon = "funnel", default = "Cmd+Alt+F")]
    ToggleFilters,
    /// Show the details pane of the family the selection or the comparison leads with, or hide the
    /// pane while it is on screen. Off while comparing, when the pane shows the comparison.
    #[command(label = "Show Details", icon = "info", default = "Cmd+I")]
    ShowDetails,
    /// Fold the filter column and the families away so the details pane fills the window beside
    /// the sidebar, or fold them back.
    #[command(label = "Widen Details", icon = "app_window", default = "Cmd+Enter")]
    WidenDetails,
    /// While the details pane is widened, show the family before the shown one in the list.
    #[command(label = "Previous Family", icon = "chevron_left", default = "Cmd+Up")]
    PreviousFamily,
    /// While the details pane is widened, show the family after the shown one in the list.
    #[command(label = "Next Family", icon = "chevron_right", default = "Cmd+Down")]
    NextFamily,
    /// Close the details pane; the family stays selected. While the pane is widened, fold the
    /// families back instead.
    #[command(label = "Close Details", icon = "close", default = "Escape")]
    CloseDetails,
    /// Show the details pane's next tab, after the last the first. Its key works while the keys
    /// are in the pane.
    #[command(label = "Next Tab", icon = "chevron_right", default = "Ctrl+Tab")]
    NextDetailsTab,
    /// Show the details pane's previous tab, before the first the last. Its key works while the
    /// keys are in the pane.
    #[command(label = "Previous Tab", icon = "chevron_left", default = "Ctrl+Shift+Tab")]
    PreviousDetailsTab,
    /// Set the sample size and the sample text back to their defaults.
    #[command(label = "Reset Preview", icon = "reset", default = "Cmd+0")]
    ResetPreview,
    /// Show every script, category and standing again.
    #[command(label = "Clear Filters", icon = "funnel")]
    ClearFilters,
    /// Show the families as a list.
    #[command(label = "List", icon = "list", kind = "radio", group = "library.layout", default = "Cmd+1")]
    ShowList,
    /// Show the families as tiles.
    #[command(label = "Grid", icon = "grid", kind = "radio", group = "library.layout", default = "Cmd+2")]
    ShowTiles,
    /// Make the samples a step larger.
    #[command(label = "Bigger", icon = "zoom_in", default = "Cmd+=", default = "Cmd++")]
    ZoomIn,
    /// Make the samples a step smaller.
    #[command(label = "Smaller", icon = "zoom_out", default = "Cmd+-")]
    ZoomOut,
    /// Look for a newer version of the app.
    #[command(modal = "in_dialogs", label = "Check for Updates…", icon = "refresh")]
    CheckForUpdates,
    /// Install the newer version that was found, and start the app again. Works while that is on
    /// offer.
    #[command(modal = "in_dialogs", label = "Update and Restart", icon = "refresh")]
    InstallUpdate,
    /// Open the page of the newer version that was found, for a copy that can't replace itself.
    /// Works while that is on offer.
    #[command(modal = "in_dialogs", label = "Download Update", icon = "refresh")]
    DownloadUpdate,
    /// Close the app, so that the update that is ready installs. Works while that is on offer.
    #[command(modal = "in_dialogs", label = "Restart to Update", icon = "refresh")]
    RestartToUpdate,
    /// Show the About window.
    #[command(label = "About FontCraft", icon = "info")]
    About,
    // The comparison.
    /// Turn compare mode on, adding the selected families to the comparison, or off.
    #[command(label = "Compare", icon = "font_similar")]
    Compare,
    /// Turn compare mode on and add the families a family menu was opened on, or the selected
    /// families, to the comparison.
    #[command(label = "Compare", icon = "font_similar")]
    CompareFamilies,
    /// Show the comparison.
    #[command(label = "Show Comparison", icon = "font_similar")]
    ShowComparison,
    /// Take the selected members, or the member a tile's action was on, out of the comparison.
    #[command(label = "Remove from Comparison", icon = "close")]
    RemoveFromComparison,
    /// Move the comparison's lead member one place earlier.
    #[command(label = "Move Earlier in Comparison", icon = "arrow_up")]
    MoveEarlierInComparison,
    /// Move the comparison's lead member one place later.
    #[command(label = "Move Later in Comparison", icon = "arrow_down")]
    MoveLaterInComparison,
    /// Empty the comparison; its place leaves the sidebar.
    #[command(label = "Clear Comparison", icon = "close")]
    ClearComparison,
    /// Leave compare mode, or go back from the comparison to the place shown before it. Its key in
    /// the details pane while comparing takes the keys back to the families.
    #[command(label = "Close Comparison", icon = "chevron_left", default = "Escape")]
    CloseComparison,
    /// Close the sidebar or filter column shown over the families for want of room beside them,
    /// and take the keys back to the families.
    #[command(label = "Close Panel", icon = "close", default = "Escape")]
    CloseRegionOver,
    /// Put the character of the Glyphs tab's cell on the clipboard: the cell last activated or
    /// whose menu was opened.
    #[command(label = "Copy Character", icon = "copy")]
    CopyGlyphCharacter,
    /// Put the code point of the Glyphs tab's cell on the clipboard, as "U+0026".
    #[command(label = "Copy Code Point", icon = "copy")]
    CopyGlyphCodePoint,
    // The first-run notice and the empty views.
    /// Show the free fonts to download.
    #[command(label = "Browse Free Fonts", icon = "globe")]
    BrowseFreeFonts,
    /// Empty the search field.
    #[command(label = "Clear Search", icon = "eraser")]
    ClearSearch,
    /// Open the smart filter editor on the smart filter shown.
    #[command(label = "Edit Rules…", icon = "funnel")]
    EditRules,
    /// List the families that can't show the sample text, dimmed.
    #[command(label = "Show Them", icon = "eye")]
    ShowUnfit,
    // Keys and folders.
    /// Look through every library folder again now, for fonts added, changed or removed that the
    /// system did not report.
    #[command(label = "Rescan Folders", icon = "refresh", default = "Cmd+R", default = "F5")]
    Rescan,
    /// Show the samples light on dark, or dark on light again.
    #[command(label = "Swap Colours", icon = "swap_horizontal", default = "Cmd+Shift+I")]
    SwapColours,
    /// Show the fonts for right-to-left scripts in their own script, and every sample from the
    /// right, or as typed again.
    #[command(label = "Right to Left")]
    RightToLeft,
    /// List every command with its keys.
    #[command(label = "Keyboard Shortcuts", icon = "keyboard", default = "F1")]
    KeyboardShortcuts,
    /// Open the guide to the search box's words and filters in the browser.
    #[command(label = "Search Guide", icon = "question_mark")]
    SearchGuide,
    // Task f-export.
    /// Put the CSS `@font-face` rules of the selected families, of the family or collection a
    /// context menu was opened on, or of the collection shown on the clipboard.
    #[command(label = "Copy CSS @font-face", icon = "copy")]
    CopyCss,
    /// Copy the font files of the collection shown, or of the one a context menu was opened on,
    /// into a folder.
    #[command(label = "Export Collection…", icon = "folder_open")]
    ExportCollection,
    /// Make a web font kit of the collection shown, or of the one a context menu was opened on,
    /// in a folder: WOFF2 files, their CSS and the licences.
    #[command(label = "Export Web Font Kit…", icon = "folder_open")]
    ExportWebKit,
    // The Trash.
    /// Ask to move the files of the selected families, or of the families a context menu was
    /// opened on, to the system's Trash or Recycle Bin.
    #[command(label = "Move to Trash…", icon = "trash", default = "Delete", default(mac = "Cmd+Backspace"))]
    MoveToTrash,
    // Task f-dupes.
    /// Show the families with a font in more than one file of the library, in Needs Attention.
    #[command(label = "Resolve Duplicates…", icon = "warning")]
    ResolveDuplicates,
    /// Open Settings on its Duplicates page, which lists the fonts in more than one file of the
    /// library's folders with each of their copies.
    #[command(label = "Duplicate Files…", icon = "copy")]
    ShowDuplicateFiles,
    /// Tick, on the Duplicates page, every copy but each font's oldest.
    #[command(modal = "in_dialogs", label = "Tick All but the Oldest Copy", icon = "success")]
    TickDuplicateCopies,
    /// Untick every copy on the Duplicates page.
    #[command(modal = "in_dialogs", label = "Untick All Copies", icon = "eraser")]
    UntickDuplicateCopies,
    /// Ask to delete the copies ticked on the Duplicates page, for good.
    #[command(modal = "in_dialogs", label = "Delete Ticked Copies…", icon = "trash")]
    DeleteDuplicateCopies,
    /// Ask for font files and copy them into the standard folder.
    #[command(label = "Import Fonts…", icon = "import")]
    ImportFonts,
    /// Ask for documents and offer to activate the fonts they use.
    #[command(label = "Activate Fonts of a Document…", icon = "file")]
    ActivateDocumentFonts,
    // Task f-caches.
    /// Open the dialog that moves other apps' font caches to the Trash.
    #[command(label = "Clean Font Caches…", icon = "trash")]
    CleanFontCaches,
    /// Put the files of the last move to the Trash back into their folders.
    #[command(label = "Undo Move to Trash", icon = "undo")]
    UndoTrash,
    // Task f-print.
    /// Open the Print dialog over the specimen of the family the details pane is about, in the
    /// style it shows.
    #[command(label = "Print Specimen…", icon = "file", default = "Cmd+P")]
    PrintSpecimen,
    /// Open the Print dialog over every character of the style the details pane shows.
    #[command(label = "Print Glyphs…", icon = "file")]
    PrintGlyphs,
    /// Ask where to save every character of the style the details pane shows as PDF, on the paper
    /// last printed on, without the Print dialog.
    #[command(label = "Save Glyphs as PDF…", icon = "file")]
    SaveGlyphsPdf,
    /// Open the Print dialog over the one-page sheet of the style the details pane shows, as the
    /// Print tab sets it.
    #[command(label = "Print Sheet…", icon = "file")]
    PrintSheet,
    /// Ask where to save the Print tab's one-page sheet as PDF, on the paper last printed on,
    /// without the Print dialog.
    #[command(label = "Save Sheet as PDF…", icon = "file")]
    SaveSheetPdf,
    /// Open the Print dialog over the comparison: its members on one page, each at 12 pt.
    #[command(label = "Print Comparison…", icon = "file")]
    PrintComparison,
}

impl LibraryCommand {
    /// Whether it activates or deactivates what the user picked.
    pub(crate) fn activates(self) -> bool {
        matches!(self, LibraryCommand::Activate | LibraryCommand::Deactivate | LibraryCommand::ToggleActive)
    }
}

/// What the command states were made from, so they change only when it does.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StatesKey {
    writable: bool,
    in_library: bool,
    selected: bool,
    /// The search field holds words.
    searching: bool,
    /// Why the search can't be saved as a smart filter.
    save_refused: Option<String>,
    /// The place is a collection, tag or folder with a row in the sidebar, where it is renamed.
    renamable: bool,
    /// The place lists the library's own families: a library view or the comparison.
    own_families: bool,
    /// The details pane has a family to show.
    lead: bool,
    sidebar_shown: bool,
    details_shown: bool,
    /// The details pane is on screen with it.
    details_on_screen: bool,
    /// The details pane is widened, and can step to an earlier and a later family.
    widened: bool,
    steps: (bool, bool),
    /// The sample size and text are their defaults.
    preview_default: bool,
    /// The script, category or standing filter is on.
    filtered: bool,
    /// The online fonts are shown, and a filter narrows them.
    online_filtered: bool,
    /// The filter column shows, beside or over the families.
    filter_column: bool,
    /// The sidebar or the filter column shows over the families; Escape closes it first.
    region_over: bool,
    layout: Layout,
    /// The sample size can grow, and shrink.
    zoom: (bool, bool),
    /// Active fonts are missing from the library, and the system refused some.
    missing: bool,
    failed: bool,
    /// Why activation can't be changed.
    refused: Option<String>,
    /// Why the activation commands act on nothing, from their keys as from a button or menu; `None` when
    /// one of these has something to change.
    unmet: Option<Unmet>,
    /// The selected families, the comparison's members, whether its sheet shows, and whether a
    /// member is selected in it with others before and after it.
    compare: CompareKey,
    /// The Glyphs tab's copy commands have a cell, and it has a character.
    glyph: Option<bool>,
    /// The place is a smart filter.
    smart_filter: bool,
    /// The families that can't show the sample text are listed.
    unfit_shown: bool,
    /// The samples show light on dark.
    inverted: bool,
    rtl: bool,
    /// The place is a collection, and an export is under way.
    collection: bool,
    exporting: bool,
    /// The selected families have files in the library's folders, which can go to the Trash.
    trashable: bool,
    duplicated: bool,
    /// Copies are ticked on the Duplicates page, a deletion is under way, and why the ticked
    /// copies can't be deleted.
    ticked_copies: bool,
    deleting_copies: bool,
    keep_one: Option<String>,
    /// Undo has a move to the Trash to take back.
    undo_trash: bool,
    /// A family to print, and a print or a save under way.
    printable: bool,
    printing: bool,
    /// What can be done about a newer version of the app.
    update: Option<Offer>,
}

/// What activation can change of what a command would act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reach {
    /// It would act on nothing.
    Nothing,
    /// Fonts installed on the system alone, which activation never changes.
    Installed,
    /// Fonts it can activate or deactivate.
    Changeable,
}

/// What Activate, Deactivate and Toggle Active act on when they are fired from `source` and no
/// context menu named a target; `None` for nothing. A key pressed while the sidebar has the keys for
/// its rows, and shows one for `place`, acts on the whole of the folder, collection, tag, smart filter
/// or Favourites shown there. Every other key, and every button, menu and script, acts on the
/// `selected` families, which only a library place shows.
fn activation_target(source: FireSource, sidebar_has_keys: bool, place: &Place, selected: &[FamilyKey]) -> Option<Target> {
    match place {
        Place::Library(view) if source == FireSource::Key && sidebar_has_keys && super::sidebar::has_dot(view) => Some(Target::View(view.clone())),
        Place::Library(_) if !selected.is_empty() => Some(Target::Families(selected.to_vec())),
        _ => None,
    }
}

/// What the comparison commands' states were made from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CompareKey {
    selected: usize,
    members: usize,
    shown: bool,
    /// Compare mode is on.
    comparing: bool,
    picked: bool,
    earlier: bool,
    later: bool,
}

/// The command states the window hands the runtime each frame.
#[derive(Default)]
pub struct Commands {
    key: Option<StatesKey>,
    states: Tracked<CommandStates>,
}

impl Commands {
    /// The states for the runtime's frame input.
    pub fn states(&self) -> &Tracked<CommandStates> {
        &self.states
    }

    /// Checks the Language command of `language`'s choice.
    pub fn language(&mut self, language: &crate::language::Language) {
        self.states.edit(|states| language.states(states));
    }

    /// Brings the states up to date with `library`, in the words of `words`.
    pub fn update(&mut self, library: &Library, words: &LibraryWords) {
        let key = StatesKey {
            writable: library.marks().read_only().is_none(),
            in_library: matches!(library.place, Place::Library(_)),
            selected: !library.selection.items.is_empty(),
            searching: !library.search.trim().is_empty(),
            save_refused: library.save_search_refused(words).map(|why| why.as_str().to_owned()),
            renamable: library.sidebar_shown()
                && matches!(&library.place, Place::Library(view @ (View::Collection(_) | View::Tag(_) | View::Folder(_)))
                    if super::sidebar::Sections::of(library).shows(view)),
            own_families: matches!(library.place, Place::Library(_) | Place::Compare),
            lead: library.shown_lead().is_some(),
            sidebar_shown: library.sidebar_shown(),
            details_shown: library.details_family().is_some(),
            details_on_screen: library.details_on_screen(),
            widened: library.widened(),
            steps: library.family_steps(),
            preview_default: library.view.size == SAMPLE_SIZE && library.view.sample.is_empty(),
            filtered: library.view.filtered(),
            online_filtered: matches!(library.place, Place::Catalogue { .. }) && library.online_filtered,
            filter_column: library.filters_visible(),
            region_over: library.region_over_shown(),
            layout: library.view.layout,
            zoom: (f64::from(library.view.size) < *SIZES.end(), f64::from(library.view.size) > *SIZES.start()),
            missing: library.activation_ui.has_missing(),
            failed: library.activation_ui.has_failed(),
            refused: library.activation.refused(words).map(|why| why.as_str().to_owned()),
            // One state serves every source, so a command is on while its key or a button has
            // something to change; the selection bar's buttons narrow it to the selection. A command
            // that is off gives the reason its key is answered with.
            unmet: [FireSource::Key, FireSource::Pointer]
                .into_iter()
                .all(|source| library.activation_reach(source) != Reach::Changeable)
                .then(|| library.unmet(FireSource::Key)),
            compare: {
                let compare = &library.compare;
                let at = compare.lead_at();
                CompareKey {
                    selected: library.selection.items.len(),
                    members: compare.members().len(),
                    shown: library.place == Place::Compare,
                    comparing: library.comparing(),
                    picked: !compare.selection.items.is_empty(),
                    earlier: at.is_some_and(|at| at > 0),
                    later: at.is_some_and(|at| at + 1 < compare.members().len()),
                }
            },
            glyph: library.glyphs.target.map(|cell| matches!(cell, GlyphCell::Char(_))),
            smart_filter: matches!(library.place, Place::Library(View::SmartFilter(_))),
            unfit_shown: library.show_unfit,
            inverted: library.view.inverted,
            rtl: library.view.rtl,
            collection: matches!(library.place, Place::Library(View::Collection(_))),
            exporting: library.exports.busy(),
            trashable: library.selection.items.iter().any(|key| library.snapshot.family(key).is_some_and(|family| family.in_library())),
            duplicated: library.snapshot.duplicated > 0,
            ticked_copies: !library.duplicates.ticked.is_empty(),
            deleting_copies: library.duplicates.busy(),
            keep_one: library.keep_one(words),
            undo_trash: library.trash.undoable(),
            printable: library.shown_lead().is_some(),
            printing: library.printing.busy(),
            update: library.updates.offer(),
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key.clone());
        let writable = |hint: &Label| {
            let state = CommandState::new().enabled(key.writable);
            if key.writable { state } else { state.hint(hint.as_str()) }
        };
        self.states.edit(|states| {
            states.set(LibraryCommand::ToggleFavourite, writable(&words.marks_read_only).enabled(key.writable && key.in_library && key.selected));
            states.set(LibraryCommand::AddFolder, writable(&words.marks_read_only));
            states.set(LibraryCommand::NewCollection, writable(&words.marks_read_only));
            states.set(LibraryCommand::NewTag, writable(&words.marks_read_only));
            states.set(LibraryCommand::NewSmartFilter, writable(&words.smart_read_only));
            states.set(LibraryCommand::ToggleSidebar, CommandState::new().checked(key.sidebar_shown));
            states.set(LibraryCommand::ToggleFilters, CommandState::new().enabled(key.in_library && !key.widened).checked(key.filter_column));
            states.set(LibraryCommand::ShowDetails, CommandState::new().enabled(key.lead && !key.compare.comparing).checked(key.details_on_screen));
            let widen = key.widened || (key.in_library && key.details_shown && !key.compare.comparing);
            states.set(LibraryCommand::WidenDetails, CommandState::new().enabled(widen).checked(key.widened));
            states.set(LibraryCommand::PreviousFamily, CommandState::new().enabled(key.widened && key.steps.0));
            states.set(LibraryCommand::NextFamily, CommandState::new().enabled(key.widened && key.steps.1));
            let save_search = CommandState::new().enabled(key.save_refused.is_none());
            states.set(LibraryCommand::SaveSearch, if let Some(why) = &key.save_refused { save_search.hint(why.as_str()) } else { save_search });
            states.set(LibraryCommand::RenamePlace, CommandState::new().enabled(key.renamable && key.writable));
            states.set(LibraryCommand::CopyFamilyName, CommandState::new().enabled(key.selected));
            states.set(LibraryCommand::RevealFile, CommandState::new().enabled(key.selected));
            // While comparing, the details pane shows the comparison and Escape leaves compare mode.
            states.set(LibraryCommand::CloseDetails, CommandState::new().enabled(key.details_on_screen && !key.region_over));
            for command in [LibraryCommand::NextDetailsTab, LibraryCommand::PreviousDetailsTab] {
                states.set(command, CommandState::new().enabled(key.details_on_screen));
            }
            states.set(LibraryCommand::CloseRegionOver, CommandState::new().enabled(key.region_over));
            states.set(LibraryCommand::ResetPreview, CommandState::new().enabled(!key.preview_default));
            states.set(LibraryCommand::ClearFilters, CommandState::new().enabled((key.in_library && key.filtered) || key.online_filtered));
            states.set(LibraryCommand::ShowList, CommandState::new().enabled(key.in_library).checked(key.layout == Layout::List));
            states.set(LibraryCommand::ShowTiles, CommandState::new().enabled(key.in_library).checked(key.layout == Layout::Tiles));
            states.set(LibraryCommand::ZoomIn, CommandState::new().enabled(key.zoom.0));
            states.set(LibraryCommand::ZoomOut, CommandState::new().enabled(key.zoom.1));
            states.set(LibraryCommand::ForgetMissing, CommandState::new().enabled(key.missing));
            states.set(LibraryCommand::RetryActivation, CommandState::new().enabled(key.failed));
            // Context menus show rows of their own (`sidebar::activation_items`), so these follow
            // what the keys and buttons act on alone.
            let activation = match &key.refused {
                Some(why) => CommandState::new().enabled(false).hint(why.as_str()),
                None => CommandState::new(),
            };
            let on_target = match key.unmet {
                Some(why) if key.refused.is_none() => CommandState::new().enabled(false).hint(why.text(words).as_str()),
                _ => activation.clone(),
            };
            for command in [LibraryCommand::Activate, LibraryCommand::Deactivate, LibraryCommand::ToggleActive] {
                states.set(command, on_target.clone());
            }
            states.set(LibraryCommand::DeactivateAll, activation);
            let compare = &key.compare;
            let sheet = compare.shown || compare.comparing;
            states.set(LibraryCommand::Compare, CommandState::new().enabled(key.in_library).checked(compare.comparing));
            states.set(LibraryCommand::CompareFamilies, CommandState::new().enabled(key.in_library && key.selected));
            states.set(LibraryCommand::ShowComparison, CommandState::new().enabled(compare.members > 0 && !compare.shown));
            // A member's tile action names its member, so it needs no selection.
            states.set(LibraryCommand::RemoveFromComparison, CommandState::new().enabled(sheet && compare.members > 0));
            states.set(LibraryCommand::MoveEarlierInComparison, CommandState::new().enabled(sheet && compare.earlier));
            states.set(LibraryCommand::MoveLaterInComparison, CommandState::new().enabled(sheet && compare.later));
            states.set(LibraryCommand::ClearComparison, CommandState::new().enabled(compare.members > 0));
            states.set(LibraryCommand::PrintComparison, CommandState::new().enabled(compare.members > 0 && !key.printing));
            states.set(LibraryCommand::CloseComparison, CommandState::new().enabled(sheet && !key.region_over));
            let copy = match key.glyph {
                Some(true) => CommandState::new(),
                Some(false) => CommandState::new().enabled(false).hint(words.glyphs_no_character.as_str()),
                None => CommandState::new().enabled(false),
            };
            for command in [LibraryCommand::CopyGlyphCharacter, LibraryCommand::CopyGlyphCodePoint] {
                states.set(command, copy.clone());
            }
            states.set(LibraryCommand::ClearSearch, CommandState::new().enabled(key.searching));
            states.set(LibraryCommand::EditRules, writable(&words.smart_read_only).enabled(key.writable && key.smart_filter));
            states.set(LibraryCommand::ShowUnfit, CommandState::new().enabled(key.own_families && !key.unfit_shown));
            states.set(LibraryCommand::SwapColours, CommandState::new().checked(key.inverted));
            states.set(LibraryCommand::RightToLeft, CommandState::new().checked(key.rtl));
            states.set(LibraryCommand::CopyCss, CommandState::new().enabled(key.selected || key.collection));
            for command in [LibraryCommand::ExportCollection, LibraryCommand::ExportWebKit] {
                states.set(command, CommandState::new().enabled(key.collection && !key.exporting));
            }
            let trash = match (key.selected, key.trashable) {
                (true, false) => CommandState::new().enabled(false).hint(words.trash_unmovable.as_str()),
                (selected, _) => CommandState::new().enabled(selected && key.in_library),
            };
            states.set(LibraryCommand::MoveToTrash, trash);
            states.set(LibraryCommand::ResolveDuplicates, CommandState::new().enabled(key.duplicated));
            states.set(LibraryCommand::UntickDuplicateCopies, CommandState::new().enabled(key.ticked_copies));
            let delete = match &key.keep_one {
                Some(why) => CommandState::new().enabled(false).hint(why.as_str()),
                None if key.deleting_copies => CommandState::new().enabled(false).hint(words.duplicates_busy.as_str()),
                None => CommandState::new().enabled(key.ticked_copies),
            };
            states.set(LibraryCommand::DeleteDuplicateCopies, delete);
            states.set(LibraryCommand::UndoTrash, CommandState::new().enabled(key.undo_trash));
            for (command, offer) in [
                (LibraryCommand::InstallUpdate, Offer::Install),
                (LibraryCommand::DownloadUpdate, Offer::Download),
                (LibraryCommand::RestartToUpdate, Offer::Restart),
            ] {
                states.set(command, CommandState::new().enabled(key.update == Some(offer)));
            }
            for command in [
                LibraryCommand::PrintSpecimen,
                LibraryCommand::PrintGlyphs,
                LibraryCommand::SaveGlyphsPdf,
                LibraryCommand::PrintSheet,
                LibraryCommand::SaveSheetPdf,
            ] {
                states.set(command, CommandState::new().enabled(key.printable && !key.printing));
            }
        });
    }
}

impl Library {
    /// [`activation_target`] for the window as it is now.
    fn activation_target(&self, source: FireSource) -> Option<Target> {
        // A text field that has the keys, as while a row is renamed, holds back the system menu bar's
        // shortcuts, which then arrive as menu picks. So there a key acts as the menu does.
        let sidebar_has_keys = focus::focus_in_scope(&self.repaint, super::layout::sidebar_pane_id()) == Some(true)
            && !WindowHost::of(&self.repaint).typing()
            && self.sidebar.shows_row_of(&self.place);
        activation_target(source, sidebar_has_keys, &self.place, &self.selection.items)
    }

    /// What activation can change of what an activation command fired from `source` acts on.
    pub(super) fn activation_reach(&self, source: FireSource) -> Reach {
        match self.activation_target(source) {
            None => Reach::Nothing,
            Some(Target::View(view)) => self.sidebar.reach(&view),
            Some(_) if self.selection_installed_only() => Reach::Installed,
            Some(_) => Reach::Changeable,
        }
    }

    /// Why an activation command fired from `source` acts on nothing, where it does.
    fn unmet(&self, source: FireSource) -> Unmet {
        match self.activation_reach(source) {
            Reach::Installed => Unmet::Installed,
            _ if matches!(self.place, Place::Library(_)) && self.activation_target(source).is_none() => Unmet::NoSelection,
            _ => Unmet::Nothing,
        }
    }

    /// Says from the next pass on, in a notice and to the live region, why an activation command fired
    /// from `source` acts on nothing.
    fn say_unmet(&mut self, source: FireSource) {
        self.activation_ui.unmet = Some(self.unmet(source));
        self.repaint.request_repaint();
    }

    /// Says why for each activation command of `declined`: the commands whose key was pressed while they
    /// were off, which run nothing.
    pub(crate) fn explain_declined(&mut self, declined: &[Fired]) {
        for fired in declined {
            if LibraryCommand::from_ref(&fired.command).is_some_and(LibraryCommand::activates) {
                self.say_unmet(fired.source);
            }
        }
    }

    /// Whether the details pane is on screen with a family's details: it has a family to show, isn't
    /// the comparison's, and has room or is widened.
    pub(super) fn details_on_screen(&self) -> bool {
        !self.comparing() && self.details_family().is_some() && (self.details_fit() || self.widened())
    }

    /// Carries out `command`, fired from `source`; `ctx` is the window's.
    pub fn run(&mut self, ctx: &Context, command: LibraryCommand, source: FireSource) {
        match command {
            LibraryCommand::Find => match self.place {
                // The library's search field searches the catalogue too.
                Place::Catalogue { .. } | Place::Library(_) => {
                    focus::request(ctx, FocusTarget::Id(super::topbar::search_id()));
                }
                // The search field filters the library's views; the comparison has none to filter.
                Place::Compare => {}
            },
            LibraryCommand::ToggleFavourite => {
                let faces = super::view::faces_of(&self.snapshot, &self.selection.items);
                if !faces.is_empty() {
                    let edit = marks_ui::favourite_edit(&self.marks, faces);
                    self.ask(Action::Marks(Request::Edit(edit)));
                }
            }
            LibraryCommand::AddFolder => self.ask(Action::PickFolder),
            LibraryCommand::NewCollection => self.ask(Action::Marks(Request::Create { collection: true, faces: Vec::new() })),
            LibraryCommand::NewTag => self.ask(Action::Marks(Request::Create { collection: false, faces: Vec::new() })),
            LibraryCommand::NewSmartFilter => self.ask(Action::Smart(Ask::New)),
            LibraryCommand::Activate | LibraryCommand::Deactivate | LibraryCommand::ToggleActive => {
                let change = match command {
                    LibraryCommand::Activate => Change::Activate,
                    LibraryCommand::Deactivate => Change::Deactivate,
                    _ => Change::Toggle,
                };
                let menu = if source == FireSource::Menu { self.menu_target.take() } else { None };
                let changeable = self.activation_reach(source) == Reach::Changeable;
                match menu.or_else(|| self.activation_target(source).filter(|_| changeable)) {
                    Some(target) if self.activation.state().refused.is_none() => {
                        self.activation_ui.said = None;
                        self.change_activation(&target, change);
                    }
                    _ => self.say_unmet(source),
                }
            }
            LibraryCommand::DeactivateAll => self.deactivate_all(),
            LibraryCommand::ForgetMissing => self.activation.request(ActivationRequest::ForgetMissing),
            LibraryCommand::RetryActivation => self.activation.request(ActivationRequest::RetryActivation),
            LibraryCommand::RestoreActivationBackup => self.activation.request(ActivationRequest::RestoreBackup),
            LibraryCommand::Settings => self.activation_ui.settings.open = true,
            LibraryCommand::ToggleSidebar => self.toggle_sidebar(),
            LibraryCommand::ToggleFilters => self.toggle_filters(),
            LibraryCommand::CloseRegionOver => self.close_region_over(ctx),
            // It hides the pane that shows, whatever fired it.
            LibraryCommand::ShowDetails if self.details_on_screen() => self.hide_details(ctx),
            LibraryCommand::ShowDetails => self.open_details(),
            LibraryCommand::WidenDetails => self.toggle_widened(ctx, source),
            LibraryCommand::PreviousFamily | LibraryCommand::NextFamily => self.step_family(command == LibraryCommand::NextFamily),
            LibraryCommand::SaveSearch => self.ask(Action::Smart(Ask::FromSearch(self.search.clone()))),
            LibraryCommand::RenamePlace => {
                if let Place::Library(view @ (View::Collection(_) | View::Tag(_) | View::Folder(_))) = &self.place {
                    marks_ui::ask_rename(self, super::sidebar::Row::View(view.clone()));
                }
            }
            LibraryCommand::CopyFamilyName => {
                let menu = if source == FireSource::Menu { self.menu_target.take() } else { None };
                let keys = match menu {
                    Some(Target::Families(keys)) => keys,
                    _ => self.selection.items.clone(),
                };
                let names = family_names(&self.snapshot, &keys);
                if !names.is_empty() {
                    self.ask(Action::CopyText(names));
                }
            }
            LibraryCommand::RevealFile => {
                let menu = if source == FireSource::Menu { self.menu_target.take() } else { None };
                let keys = match menu {
                    Some(Target::Families(keys)) => keys,
                    _ => self.selection.items.clone(),
                };
                if let Some(path) = keys.first().and_then(|key| self.reveal_target(key)) {
                    self.ask(Action::Reveal(path));
                }
            }
            LibraryCommand::CloseDetails if self.widened() => self.fold_back(ctx),
            LibraryCommand::CloseDetails => self.close_details(ctx, source),
            LibraryCommand::NextDetailsTab | LibraryCommand::PreviousDetailsTab => {
                let in_pane = focus::focus_in_scope(ctx, super::layout::details_pane_id()) == Some(true);
                if source != FireSource::Key || in_pane {
                    self.step_details_tab(ctx, command == LibraryCommand::NextDetailsTab);
                }
            }
            LibraryCommand::ResetPreview => {
                self.view.size = SAMPLE_SIZE;
                self.view.sample.clear();
                self.save_view();
            }
            LibraryCommand::ClearFilters => match self.place {
                // The online fonts clear what their own panel's Clear All does: it also holds the filters of the online
                // fonts alone, and leaves the library's Source and Status be.
                Place::Catalogue { .. } => self.clear_online = true,
                _ => {
                    self.clear_filters();
                    self.save_view();
                }
            },
            LibraryCommand::ShowList | LibraryCommand::ShowTiles => {
                self.view.layout = if command == LibraryCommand::ShowList { Layout::List } else { Layout::Tiles };
                self.save_view();
            }
            LibraryCommand::ZoomIn | LibraryCommand::ZoomOut => {
                let step = if command == LibraryCommand::ZoomIn { SIZE_STEP } else { -SIZE_STEP };
                self.view.size = (f64::from(self.view.size) + step).clamp(*SIZES.start(), *SIZES.end()) as f32;
                self.save_view();
            }
            LibraryCommand::About => self.ask(Action::About),
            LibraryCommand::Compare if self.comparing() => self.leave_comparing(ctx),
            LibraryCommand::Compare | LibraryCommand::CompareFamilies => {
                let keys = self.compare_target(source);
                self.start_comparing(keys);
            }
            LibraryCommand::ShowComparison => self.show_comparison(),
            LibraryCommand::RemoveFromComparison => {
                let menu = if source == FireSource::Menu { self.menu_target.take() } else { None };
                let keys = match menu {
                    Some(Target::Families(keys)) => keys,
                    _ => self.compare.selection.items.clone(),
                };
                self.remove_from_comparison(&keys);
            }
            LibraryCommand::MoveEarlierInComparison | LibraryCommand::MoveLaterInComparison => {
                self.step_lead_member(command == LibraryCommand::MoveLaterInComparison);
            }
            LibraryCommand::ClearComparison => self.clear_comparison(),
            LibraryCommand::PrintComparison => self.ask(Action::Print(super::print::Ask::OpenComparison)),
            LibraryCommand::CloseComparison if self.comparing() => {
                let in_pane = source == FireSource::Key && focus::focus_in_scope(ctx, super::layout::details_pane_id()) == Some(true);
                if !(in_pane && focus::request(ctx, FocusTarget::Id(super::view::families_id()))) {
                    self.leave_comparing(ctx);
                }
            }
            LibraryCommand::CloseComparison => self.close_comparison(),
            LibraryCommand::CopyGlyphCharacter | LibraryCommand::CopyGlyphCodePoint => {
                let what = if command == LibraryCommand::CopyGlyphCharacter { CopyWhat::Character } else { CopyWhat::CodePoint };
                if let Some(text) = self.glyphs.target.and_then(|cell| glyphs::copy_text(cell, what)) {
                    self.ask(Action::CopyText(text));
                }
            }
            LibraryCommand::BrowseFreeFonts => {
                self.finish_first_run();
                self.place = Place::Catalogue { source: None };
            }
            LibraryCommand::ClearSearch => self.search.clear(),
            LibraryCommand::EditRules => {
                if let Place::Library(View::SmartFilter(id)) = self.place {
                    self.ask(Action::Smart(Ask::Edit(id)));
                }
            }
            LibraryCommand::ShowUnfit => self.show_unfit = true,
            LibraryCommand::Rescan => self.rescan_folders(),
            LibraryCommand::SwapColours => {
                self.view.inverted = !self.view.inverted;
                self.save_view();
            }
            LibraryCommand::RightToLeft => {
                self.view.rtl = !self.view.rtl;
                self.save_view();
            }
            LibraryCommand::KeyboardShortcuts => self.ask(Action::Shortcuts),
            LibraryCommand::SearchGuide => self.ask(Action::SearchGuide),
            LibraryCommand::CheckForUpdates => self.updates.check_now(),
            LibraryCommand::InstallUpdate => self.updates.take(Offer::Install),
            LibraryCommand::DownloadUpdate => self.updates.take(Offer::Download),
            LibraryCommand::RestartToUpdate => self.updates.take(Offer::Restart),
            LibraryCommand::CopyCss => super::export::copy_css(self, source),
            LibraryCommand::ExportCollection => super::export::ask_folder(self, source, super::export::Kind::Files),
            LibraryCommand::ExportWebKit => super::export::ask_folder(self, source, super::export::Kind::WebKit),
            LibraryCommand::MoveToTrash => {
                let menu = if source == FireSource::Menu { self.menu_target.take() } else { None };
                let keys = match menu {
                    Some(Target::Families(keys)) => keys,
                    _ => self.selection.items.clone(),
                };
                if !keys.is_empty() {
                    self.ask(Action::AskTrash(keys));
                }
            }
            LibraryCommand::ResolveDuplicates => self.place = Place::Library(View::NeedsAttention),
            LibraryCommand::ShowDuplicateFiles => self.show_duplicates(),
            LibraryCommand::TickDuplicateCopies => {
                let list = self.duplicates();
                self.duplicates.ticked.set(super::duplicates::all_but_oldest(&list));
            }
            LibraryCommand::UntickDuplicateCopies => self.duplicates.ticked.clear(),
            LibraryCommand::DeleteDuplicateCopies => {
                if !self.duplicates.ticked.is_empty() && !self.duplicates.busy() {
                    self.show_duplicates();
                    self.duplicates.confirming = true;
                }
            }
            LibraryCommand::ImportFonts => self.ask(Action::PickImport),
            LibraryCommand::ActivateDocumentFonts => self.ask(Action::PickDocuments),
            LibraryCommand::CleanFontCaches => self.ask(Action::CleanCaches),
            LibraryCommand::UndoTrash => self.ask(Action::UndoTrash),
            LibraryCommand::PrintSpecimen | LibraryCommand::PrintGlyphs | LibraryCommand::PrintSheet => {
                if let Some(family) = self.shown_lead() {
                    let kind = match command {
                        LibraryCommand::PrintSpecimen => super::print::Kind::Specimen,
                        LibraryCommand::PrintGlyphs => super::print::Kind::Glyphs,
                        _ => super::print::Kind::Sheet,
                    };
                    let face = self.details.preview.face;
                    self.ask(Action::Print(super::print::Ask::Open { kind, family, face }));
                }
            }
            LibraryCommand::SaveGlyphsPdf | LibraryCommand::SaveSheetPdf => {
                if let Some(family) = self.shown_lead() {
                    let kind = if command == LibraryCommand::SaveGlyphsPdf { super::print::Kind::Glyphs } else { super::print::Kind::Sheet };
                    let face = self.details.preview.face;
                    self.ask(Action::Print(super::print::Ask::SaveAs { kind, family, face }));
                }
            }
        }
    }
}

/// The names of the families `keys` in their fonts, one to a line.
pub(super) fn family_names(snapshot: &Snapshot, keys: &[FamilyKey]) -> String {
    keys.iter().filter_map(|key| snapshot.family(key)).map(|family| snapshot.name_in_font(family)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use craft_font_library::MarkId;

    use super::*;

    #[test]
    fn the_activation_commands_act_on_the_sidebar_s_view_by_key_there_alone_and_else_on_the_selection_of_a_library_place() {
        let folder = View::Folder("/fonts".into());
        let mark = MarkId(1);
        let dotted = [folder, View::Collection(mark), View::Tag(mark), View::SmartFilter(mark), View::Favourites];
        let mut places: Vec<(Place, Option<View>)> = dotted.into_iter().map(|view| (Place::Library(view.clone()), Some(view))).collect();
        places.extend([View::All, View::Recent, View::NeedsAttention].map(|view| (Place::Library(view), None)));
        places.extend([(Place::Catalogue { source: None }, None), (Place::Compare, None)]);
        let (hack, ubuntu) = (FamilyKey::of("Hack"), FamilyKey::of("Ubuntu"));
        let selections = [vec![], vec![hack.clone()], vec![hack, ubuntu]];
        let sources = [
            FireSource::Key,
            FireSource::Menu,
            FireSource::Palette,
            FireSource::Pointer,
            FireSource::Automation,
            FireSource::Access,
            FireSource::Keytip,
        ];
        for source in sources {
            for sidebar_has_keys in [false, true] {
                for (place, dotted) in &places {
                    for selected in &selections {
                        let wanted = match dotted {
                            Some(view) if source == FireSource::Key && sidebar_has_keys => Some(Target::View(view.clone())),
                            _ if !matches!(place, Place::Library(_)) => None,
                            _ => (!selected.is_empty()).then(|| Target::Families(selected.clone())),
                        };
                        let target = activation_target(source, sidebar_has_keys, place, selected);
                        assert_eq!(target, wanted, "{source:?}, keys in the sidebar {sidebar_has_keys}, {place:?}, {selected:?}");
                    }
                }
            }
        }
    }
}
