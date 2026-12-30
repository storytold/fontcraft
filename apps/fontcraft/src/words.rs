//! The interface's translations: craft-i18n's catalogs embedded at build time (`CRAFT_I18N_DIR`,
//! see build.rs), the Fonts panel's rows included. A word without a row shows in English.

use craft::i18n::I18n;
use craft::ui::runtime::env::Label;
use craft_font_library::Category;

use crate::library::samples::RightToLeft;

include!(concat!(env!("OUT_DIR"), "/craft_i18n.rs"));

/// The translations of every language the app offers: the ones with the app's craft-i18n catalog.
pub fn catalogs() -> I18n {
    let locales: Vec<(String, String, String)> =
        CRAFT_I18N.iter().map(|&(code, shared, app)| (code.to_owned(), shared.to_owned(), app.to_owned())).collect();
    let (i18n, problems) = I18n::from_owned(locales, CRAFT_I18N_OFFERED);
    for problem in problems {
        log::warn!("translation catalog: {problem}");
    }
    i18n
}

craft::ui::words! {
    /// The words of the library: the sidebar, the library view and their notices and prompts.
    pub struct LibraryWords {
        sidebar: "fontLibrary.sidebar" = "Library sidebar";
        resize_sidebar: "fontLibrary.resizeSidebar" = "Resize sidebar";
        places: "fontLibrary.places" = "Places";
        library: "fontLibrary.library" = "Library";
        all_fonts: "fontLibrary.allFonts" = "All Fonts";
        recent: "fontLibrary.recent" = "Recently Added";
        favourites: "fontLibrary.favourites" = "Favourites";
        collections: "fontLibrary.collections" = "Collections";
        smart_filters: "fontLibrary.smartFilters" = "Smart Filters";
        tags: "fontLibrary.tags" = "Tags";
        folders: "fontLibrary.folders" = "Folders";
        online: "fontLibrary.online" = "Online";
        catalogue: "fontLibrary.catalogue" = "Google Fonts, Noto and Craft Fonts";
        add_folder: "fontLibrary.addFolder" = "Add Folder…";
        pick_folder: "fontLibrary.pickFolder" = "Add a Folder of Fonts";
        folder_menu: "fontLibrary.folderMenu" = "Folder";
        remove_folder: "fontLibrary.removeFolder" = "Remove from Library…";
        remove_question: template "fontLibrary.removeQuestion" = "Remove {folder} from the library?";
        remove_note: "fontLibrary.removeNote" = "The folder and its fonts stay on your computer. Collections, tags and favourites keep their fonts, and get them back if you add the folder again.";
        remove: "fontLibrary.remove" = "Remove";
        unavailable: "fontLibrary.unavailable" = "Unavailable";
        unavailable_notice: count "fontLibrary.unavailableNotice" = "{n} folder can't be reached. Its fonts stay in the library as they were until it is back." | "{n} folders can't be reached. Their fonts stay in the library as they were until they are back.";
        reading: template "fontLibrary.reading" = "Reading fonts: {done} of {total}";
        rescanning: "fontLibrary.rescanning" = "Rescanning folders…";
        rescanned: "fontLibrary.rescanned" = "Folders rescanned";
        read_only_title: "fontLibrary.readOnlyTitle" = "Your library data couldn't be read";
        read_only_text: "fontLibrary.readOnlyText" = "Folders, collections, tags and favourites can't be changed until you choose: restore the last backup, or start over with an empty library. The current file is kept beside it.";
        restore_backup: "fontLibrary.restoreBackup" = "Restore Backup";
        start_over: "fontLibrary.startOver" = "Start Over";
        recovery_failed: template "fontLibrary.recoveryFailed" = "That didn't work: {error}";
        change_failed: template "fontLibrary.changeFailed" = "The library couldn't be changed: {error}";
        why_read_only: "fontLibrary.whyReadOnly" = "the library data can't be changed until you restore the backup or start over";
        why_no_backup: "fontLibrary.whyNoBackup" = "there is no backup to restore";
        why_backup_unusable: "fontLibrary.whyBackupUnusable" = "the backup can't be read either";
        not_folders: "fontLibrary.notFolders" = "Only folders can be added to the library.";
        drop_folders: "fontLibrary.dropFolders" = "Add to the library";
        empty_title: "fontLibrary.emptyTitle" = "No font folders yet";
        empty_text: "fontLibrary.emptyText" = "Add a folder of fonts, or drop one here. The fonts stay where they are.";
        no_families: "fontLibrary.noFamilies" = "No fonts here";
        families: "fontLibrary.families" = "Font families";
        styles: count "fontLibrary.styles" = "{n} style" | "{n} styles";
        toolbar: "fontLibrary.toolbar" = "Library toolbar";
        search: "fontLibrary.search" = "Search";
        search_hint: "fontLibrary.searchHint" = "Search the library, or try -word or is:variable";
        search_guide: "fontLibrary.searchGuide" = "Search Guide";
        search_guide_tip: "fontLibrary.searchGuideTip" = "How to search: leave words out with -, pick among words with +, and filter with name:, in:, is:, has: and more";
        search_unknown_filter: template "fontLibrary.searchUnknownFilter" = "'{name}:' is not a search filter, so it is searched as plain text.";
        search_unknown_value: template "fontLibrary.searchUnknownValue" = "The filter '{filter}:' doesn't know '{value}', so it finds nothing.";
        search_ignored_value: template "fontLibrary.searchIgnoredValue" = "The filter '{filter}:' doesn't know '{value}', so that word is ignored.";
        /// The note on the online fonts while the search uses the library's search language.
        search_online_formulas: "fontLibrary.searchOnlineFormulas" = "Online fonts are searched by name only. Here -, +, = and quotes, and filters such as is: and in:, are read as part of the name.";
        /// The search field's hint while it searches the online fonts.
        search_online_hint: "fontLibrary.searchOnlineHint" = "Search online fonts by name";
        sort: "fontLibrary.sort" = "Sort";
        sort_name: "fontLibrary.sortName" = "Name A–Z";
        sort_name_descending: "fontLibrary.sortNameDescending" = "Name Z–A";
        sort_recent: "fontLibrary.sortRecent" = "Recently added";
        sort_styles: "fontLibrary.sortStyles" = "Most styles";
        smart_new: "fontLibrary.smartNew" = "New Smart Filter…";
        smart_menu: "fontLibrary.smartMenu" = "Smart filter";
        smart_edit: "fontLibrary.smartEdit" = "Edit…";
        smart_duplicate: "fontLibrary.smartDuplicate" = "Duplicate";
        smart_delete_menu: "fontLibrary.smartDeleteMenu" = "Delete…";
        smart_copy_name: template "fontLibrary.smartCopyName" = "{name} copy";
        smart_delete_question: template "fontLibrary.smartDeleteQuestion" = "Delete the smart filter {name}?";
        smart_delete_note: "fontLibrary.smartDeleteNote" = "The fonts stay in your library.";
        smart_delete: "fontLibrary.smartDelete" = "Delete";
        smart_save_search: "fontLibrary.smartSaveSearch" = "Save Search as Smart Filter…";
        smart_search_needed: "fontLibrary.smartSearchNeeded" = "Type something in the search field first.";
        smart_search_unsupported: "fontLibrary.smartSearchUnsupported" = "A smart filter can't hold this search. It can't have + words beside other words, a filter for a style, a place, characters, italics, monospaced fonts, where a font comes from or problems, a - in front of added: or a styles: range, or a value a filter doesn't know.";
        smart_read_only: "fontLibrary.smartReadOnly" = "The library data can't be changed until you restore the backup or start over.";
        smart_name_needed: "fontLibrary.smartNameNeeded" = "Give the filter a name.";
        smart_title_new: "fontLibrary.smartTitleNew" = "New Smart Filter";
        smart_title_edit: "fontLibrary.smartTitleEdit" = "Edit Smart Filter";
        smart_save: "fontLibrary.smartSave" = "Save";
        smart_name: "fontLibrary.smartName" = "Name";
        smart_match: "fontLibrary.smartMatch" = "Match";
        smart_all: "fontLibrary.smartAll" = "All rules";
        smart_any: "fontLibrary.smartAny" = "Any rule";
        smart_field: "fontLibrary.smartField" = "Field";
        smart_op: "fontLibrary.smartOp" = "Comparison";
        smart_value: "fontLibrary.smartValue" = "Value";
        smart_f_name: "fontLibrary.smartFName" = "Name";
        smart_f_designer: "fontLibrary.smartFDesigner" = "Designer";
        smart_f_foundry: "fontLibrary.smartFFoundry" = "Foundry";
        smart_f_class: "fontLibrary.smartFClass" = "Class";
        smart_f_auto_tag: "fontLibrary.smartFAutoTag" = "Automatic tag";
        smart_f_tag: "fontLibrary.smartFTag" = "Tag";
        smart_f_collection: "fontLibrary.smartFCollection" = "Collection";
        smart_f_folder: "fontLibrary.smartFFolder" = "Folder";
        smart_f_script: "fontLibrary.smartFScript" = "Script";
        smart_f_format: "fontLibrary.smartFFormat" = "File format";
        smart_f_variable: "fontLibrary.smartFVariable" = "Variable font";
        smart_f_favourite: "fontLibrary.smartFFavourite" = "Favourite";
        smart_f_styles: "fontLibrary.smartFStyles" = "Number of styles";
        smart_f_added: "fontLibrary.smartFAdded" = "Date added";
        smart_op_is: "fontLibrary.smartOpIs" = "is";
        smart_op_is_not: "fontLibrary.smartOpIsNot" = "is not";
        smart_op_contains: "fontLibrary.smartOpContains" = "contains";
        smart_op_not_contains: "fontLibrary.smartOpNotContains" = "does not contain";
        smart_op_before: "fontLibrary.smartOpBefore" = "is before";
        smart_op_after: "fontLibrary.smartOpAfter" = "is after";
        smart_op_fewer: "fontLibrary.smartOpFewer" = "is fewer than";
        smart_op_more: "fontLibrary.smartOpMore" = "is more than";
        smart_yes: "fontLibrary.smartYes" = "Yes";
        smart_no: "fontLibrary.smartNo" = "No";
        smart_suitcase: "fontLibrary.smartSuitcase" = "Mac suitcase";
        smart_on_date: "fontLibrary.smartOnDate" = "a date";
        smart_days_ago: "fontLibrary.smartDaysAgo" = "days ago";
        smart_date_kind: "fontLibrary.smartDateKind" = "Kind of date";
        smart_date_hint: "fontLibrary.smartDateHint" = "YYYY-MM-DD";
        smart_number_hint: "fontLibrary.smartNumberHint" = "Number";
        smart_add_rule: "fontLibrary.smartAddRule" = "Add Rule";
        smart_remove_rule: "fontLibrary.smartRemoveRule" = "Remove Rule";
        smart_unknown_rule: "fontLibrary.smartUnknownRule" = "A rule this version doesn't know";
        smart_warn_op: "fontLibrary.smartWarnOp" = "This comparison isn't known to this version.";
        smart_warn_wrong_op: "fontLibrary.smartWarnWrongOp" = "This comparison doesn't apply to this field.";
        smart_warn_value: "fontLibrary.smartWarnValue" = "This value doesn't fit the field.";
        smart_warn_no_mark: "fontLibrary.smartWarnNoMark" = "Nothing has that name.";
        smart_matches: count "fontLibrary.smartMatches" = "{n} family matches" | "{n} families match";
        sample: "fontLibrary.sample" = "Sample text";
        sample_own: "fontLibrary.sampleOwn" = "Each family's own sample";
        size: "fontLibrary.size" = "Size";
        layout: "fontLibrary.layout" = "Layout";
        layout_list: "fontLibrary.layoutList" = "List";
        layout_tiles: "fontLibrary.layoutTiles" = "Tiles";
        too_large: "fontLibrary.tooLarge" = "Too large to preview";
        unreadable: "fontLibrary.unreadable" = "Can't be previewed";
        styles_list: template "fontLibrary.stylesList" = "{family} styles";
        styles_none: "fontLibrary.stylesNone" = "This family has no styles.";
        styles_windows_note: "fontLibrary.stylesWindowsNote" = "An active font's file can't be moved or renamed. Deactivate it first.";
        style_damaged_row: "fontLibrary.styleDamagedRow" = "Can't be used: the file is damaged.";
        style_details: "fontLibrary.styleDetails" = "Details";
        style_details_label: template "fontLibrary.styleDetailsLabel" = "Details of {family}";
        issue_unreadable: "fontLibrary.issueUnreadable" = "the file header or a table directory can't be read";
        issue_too_many_tables: "fontLibrary.issueTooManyTables" = "it lists far more tables than a font has";
        issue_table_outside: template "fontLibrary.issueTableOutside" = "the {table} table lies outside the file";
        issue_tables_overlap: template "fontLibrary.issueTablesOverlap" = "the {first} and {second} tables share bytes";
        issue_missing_table: template "fontLibrary.issueMissingTable" = "the {table} table is missing";
        issue_no_outlines: "fontLibrary.issueNoOutlines" = "the file has no glyph data";
        issue_unreadable_table: template "fontLibrary.issueUnreadableTable" = "the {table} table can't be read";
        issue_bad_magic: "fontLibrary.issueBadMagic" = "the header lacks the font magic number";
        issue_bad_units: template "fontLibrary.issueBadUnits" = "the units per em, {units}, are out of range";
        issue_loca_order: "fontLibrary.issueLocaOrder" = "the glyph locations go backwards";
        issue_loca_past: "fontLibrary.issueLocaPast" = "the glyph locations point past the end of the glyph table";
        issue_glyph_count: "fontLibrary.issueGlyphCount" = "the tables disagree on how many glyphs there are";
        issue_cmap_range: "fontLibrary.issueCmapRange" = "the character map points to glyphs that don't exist";
        issue_no_ps_name: "fontLibrary.issueNoPsName" = "it has no PostScript name";
        issue_bad_ps_name: "fontLibrary.issueBadPsName" = "its PostScript name is not valid";
        issue_checksum: template "fontLibrary.issueChecksum" = "the checksum of the {table} table is wrong";
        issue_adjustment: "fontLibrary.issueAdjustment" = "the file's checksum adjustment is wrong";
        issue_optional_table: template "fontLibrary.issueOptionalTable" = "the {table} table is missing";
        issue_no_windows_family: "fontLibrary.issueNoWindowsFamily" = "it has no family name for Windows";
        issue_no_version: "fontLibrary.issueNoVersion" = "it has no version";
        family_menu: "fontLibrary.familyMenu" = "Font family";
        mark_menu: "fontLibrary.markMenu" = "Collection or tag";
        new_collection: "fontLibrary.newCollection" = "New Collection";
        new_tag: "fontLibrary.newTag" = "New Tag";
        new_collection_name: "fontLibrary.newCollectionName" = "New Collection";
        new_tag_name: "fontLibrary.newTagName" = "New Tag";
        rename: "fontLibrary.rename" = "Rename";
        colour: "fontLibrary.colour" = "Colour";
        colour_n: template "fontLibrary.colourN" = "Colour {n}";
        change_colour: template "fontLibrary.changeColour" = "Change Colour {n}…";
        new_colour: "fontLibrary.newColour" = "New Colour…";
        colours_full: "fontLibrary.coloursFull" = "There is no room for another colour. Change one of these instead.";
        colours_unsaved: "fontLibrary.coloursUnsaved" = "The settings can't be saved, so a new colour would be lost.";
        delete_mark: "fontLibrary.deleteMark" = "Delete…";
        delete: "fontLibrary.delete" = "Delete";
        delete_collection_question: template "fontLibrary.deleteCollectionQuestion" = "Delete the collection {name}?";
        delete_tag_question: template "fontLibrary.deleteTagQuestion" = "Delete the tag {name}?";
        delete_holds: count "fontLibrary.deleteHolds" = "It holds {n} font. The font stays in the library." | "It holds {n} fonts. The fonts stay in the library.";
        delete_may_hold: "fontLibrary.deleteMayHold" = "It may hold more fonts than you see here, as its saved data can't be read. The fonts stay in the library.";
        add_to_collection: "fontLibrary.addToCollection" = "Add to Collection";
        add_to_tag: "fontLibrary.addToTag" = "Tag";
        new_collection_dots: "fontLibrary.newCollectionDots" = "New Collection…";
        new_tag_dots: "fontLibrary.newTagDots" = "New Tag…";
        remove_from_collection: "fontLibrary.removeFromCollection" = "Remove from This Collection";
        remove_from_tag: "fontLibrary.removeFromTag" = "Remove from This Tag";
        add_favourite: "fontLibrary.addFavourite" = "Add to Favourites";
        remove_favourite: "fontLibrary.removeFavourite" = "Remove from Favourites";
        favourite_mark: "fontLibrary.favouriteMark" = "Favourite";
        partly_collection: "fontLibrary.partlyCollection" = "Partly in this collection";
        partly_tag: "fontLibrary.partlyTag" = "Partly with this tag";
        marks_read_only: "fontLibrary.marksReadOnly" = "The library data is read-only until you restore the backup or start over.";
        tag_serif: "fontLibrary.tagSerif" = "Serif";
        tag_slab: "fontLibrary.tagSlab" = "Slab";
        tag_sans: "fontLibrary.tagSans" = "Sans";
        tag_script: "fontLibrary.tagScript" = "Script";
        tag_mono: "fontLibrary.tagMono" = "Mono";
        tag_handwritten: "fontLibrary.tagHandwritten" = "Handwritten";
        tag_blackletter: "fontLibrary.tagBlackletter" = "Blackletter";
        tag_decorative: "fontLibrary.tagDecorative" = "Decorative";
        tag_variable: "fontLibrary.tagVariable" = "Variable";
        tag_italic: "fontLibrary.tagItalic" = "Italic";
        tag_light: "fontLibrary.tagLight" = "Light";
        tag_heavy: "fontLibrary.tagHeavy" = "Heavy";
        tag_condensed: "fontLibrary.tagCondensed" = "Condensed";
        tag_wide: "fontLibrary.tagWide" = "Wide";
        tag_high_contrast: "fontLibrary.tagHighContrast" = "High contrast";
        tag_monoline: "fontLibrary.tagMonoline" = "Monoline";
        tag_big_x_height: "fontLibrary.tagBigXHeight" = "Large x-height";
        tag_small_x_height: "fontLibrary.tagSmallXHeight" = "Small x-height";
        favourite_family: template "fontLibrary.favouriteFamily" = "Add {family} to Favourites";
        unfavourite_family: template "fontLibrary.unfavouriteFamily" = "Remove {family} from Favourites";
        sidebar_matches: "fontLibrary.sidebarMatches" = "Matching places";
        search_also_finds: "fontLibrary.searchAlsoFinds" = "Search also finds";
        search_places: "fontLibrary.searchPlaces" = "Collections, tags and folders";
        /// `{name}` a collection, tag, smart filter or folder the search found, `{count}` how many families it holds.
        match_place: template "fontLibrary.matchPlace" = "{name} {count}";
        match_collection: template "fontLibrary.matchCollection" = "Collection: {name}";
        match_tag: template "fontLibrary.matchTag" = "Tag: {name}";
        match_smart_filter: template "fontLibrary.matchSmartFilter" = "Smart filter: {name}";
        match_folder: template "fontLibrary.matchFolder" = "Folder: {name}";
        detail_join: "fontLibrary.detailJoin" = " · ";
        shown_families: count "fontLibrary.shownFamilies" = "{n} family" | "{n} families";
        selected_families: count "fontLibrary.selectedFamilies" = "{n} selected" | "{n} selected";
        attention_view: "fontLibrary.attentionView" = "Needs Attention";
        style_activate: "fontLibrary.styleActivate" = "Activate";
        style_deactivate: "fontLibrary.styleDeactivate" = "Deactivate";
        activate_family: template "fontLibrary.activateFamily" = "Activate {family}";
        deactivate_family: template "fontLibrary.deactivateFamily" = "Deactivate {family}";
        badge_active: "fontLibrary.badgeActive" = "Active";
        badge_count: template "fontLibrary.badgeCount" = "{on}/{total}";
        badge_partly: template "fontLibrary.badgePartly" = "{on} of {total} styles active";
        badge_installed: "fontLibrary.badgeInstalled" = "Installed";
        badge_installed_tip: "fontLibrary.badgeInstalledTip" = "Installed on this computer";
        badge_attention: "fontLibrary.badgeAttention" = "Needs attention: some styles couldn't be activated or deactivated";
        badge_pending: "fontLibrary.badgePending" = "Changing activation";
        activation_elsewhere: "fontLibrary.activationElsewhere" = "Another copy of FontCraft is managing activation.";
        activation_read_only: template "fontLibrary.activationReadOnly" = "Activation can't be changed: {reason}";
        activation_unsupported: template "fontLibrary.activationUnsupported" = "Font activation isn't available: {reason}";
        fonts_activated: count "fontLibrary.fontsActivated" = "{n} font activated" | "{n} fonts activated";
        fonts_deactivated: count "fontLibrary.fontsDeactivated" = "{n} font deactivated" | "{n} fonts deactivated";
        fonts_skipped: count "fontLibrary.fontsSkipped" = "{n} skipped" | "{n} skipped";
        outcome_join: "fontLibrary.outcomeJoin" = ", ";
        smart_f_activation: "fontLibrary.smartFActivation" = "Activation";
        smart_a_active: "fontLibrary.smartAActive" = "Active";
        smart_a_partly: "fontLibrary.smartAPartly" = "Partly active";
        smart_a_inactive: "fontLibrary.smartAInactive" = "Inactive";
        smart_a_waiting: "fontLibrary.smartAWaiting" = "Waiting";
        smart_a_conflict: "fontLibrary.smartAConflict" = "Conflict";
        smart_a_damaged: "fontLibrary.smartADamaged" = "Damaged";
        smart_a_installed: "fontLibrary.smartAInstalled" = "Installed";
        act_decision_title: "fontLibrary.actDecisionTitle" = "Fonts Need a Decision";
        act_decision_note: "fontLibrary.actDecisionNote" = "These fonts have the same name as a font on this computer or in this request. Choose what to do with each. The other fonts in the request are already done.";
        act_decision_needed: count "fontLibrary.actDecisionNeeded" = "{n} font needs a decision" | "{n} fonts need a decision";
        act_activate: "fontLibrary.actActivate" = "Activate";
        act_in_library: template "fontLibrary.actInLibrary" = "In your library: {detail}";
        act_on_system: template "fontLibrary.actOnSystem" = "Already on this system: {detail}";
        /// For a font called as one of the names for a kind of font, such as "serif" or "monospace".
        act_generic_name: template "fontLibrary.actGenericName" = "Programs ask for {name} to get this system's default font of that kind. This font could take its place.";
        act_active_ours: template "fontLibrary.actActiveOurs" = "Active from your library: {detail}";
        act_origin_os: "fontLibrary.actOriginOs" = "shipped with the system";
        act_origin_store: "fontLibrary.actOriginStore" = "font store";
        /// `{source}`: the collection a font was downloaded from ("Google Fonts").
        act_origin_download: template "fontLibrary.actOriginDownload" = "downloaded from {source}";
        act_origin_user: "fontLibrary.actOriginUser" = "installed by you or another app";
        act_blocked_line: "fontLibrary.actBlockedLine" = "Blocked: the system ships a font with this name, so this one can't be activated.";
        act_answer_skip: "fontLibrary.actAnswerSkip" = "Skip";
        act_answer_anyway: "fontLibrary.actAnswerAnyway" = "Activate anyway";
        act_answer_keep: "fontLibrary.actAnswerKeep" = "Keep the active one";
        act_answer_use: "fontLibrary.actAnswerUse" = "Use this one";
        act_answer_for: template "fontLibrary.actAnswerFor" = "Choice for {font}";
        act_apply_all: "fontLibrary.actApplyAll" = "Apply to all like this";
        act_clash: template "fontLibrary.actClash" = "{font}: several files in this request have this name. Only one can be active.";
        act_clash_pick: template "fontLibrary.actClashPick" = "Use one of the files for {font}";
        act_damaged_title: "fontLibrary.actDamagedTitle" = "Damaged files";
        act_damaged_note: "fontLibrary.actDamagedNote" = "These files can't be activated.";
        act_waiting: count "fontLibrary.actWaiting" = "{n} active font is waiting for a folder that isn't connected." | "{n} active fonts are waiting for a folder that isn't connected.";
        act_back: template "fontLibrary.actBack" = "{folder} is connected again. Its active fonts are on.";
        act_missing: count "fontLibrary.actMissing" = "{n} active font's file is gone from the library." | "{n} active fonts' files are gone from the library.";
        act_blocked: count "fontLibrary.actBlocked" = "{n} font is blocked: its file is damaged, or it would replace a font the system ships." | "{n} fonts are blocked: their files are damaged, or they would replace fonts the system ships.";
        act_not_found: count "fontLibrary.actNotFound" = "{n} font wasn't found in the library." | "{n} fonts weren't found in the library.";
        activate_many_title: "fontLibrary.activateManyTitle" = "Activate Many Fonts";
        activate_many_question: count "fontLibrary.activateManyQuestion" = "Activate {n} font at once?" | "Activate {n} fonts at once?";
        activate_many_note: "fontLibrary.activateManyNote" = "Every app that lists fonts will load them all, which can make those apps slower to start. You can deactivate them again at any time.";
        activate_many_yes: count "fontLibrary.activateManyYes" = "Activate {n} Font" | "Activate {n} Fonts";
        act_failed: count "fontLibrary.actFailed" = "{n} font couldn't be activated or deactivated." | "{n} fonts couldn't be activated or deactivated.";
        act_error: template "fontLibrary.actError" = "Activation changes couldn't be saved: {error}";
        /// `{folder}` the folder of the record this copy left alone.
        act_old_record: template "fontLibrary.actOldRecord" = "Fonts activated before are on the record in {folder}, which this copy leaves to an installed FontCraft. This copy can't turn them off.";
        act_ledger_title: "fontLibrary.actLedgerTitle" = "Activation is read-only";
        act_ledger_text: template "fontLibrary.actLedgerText" = "The record of active fonts can't be used ({reason}). Fonts can't be activated or deactivated until you restore its backup.";
        activating: "fontLibrary.activating" = "Activating fonts…";
        activating_count: template "fontLibrary.activatingCount" = "Activating fonts: {done} of {total}";
        deactivating: "fontLibrary.deactivating" = "Deactivating fonts…";
        deactivating_count: template "fontLibrary.deactivatingCount" = "Deactivating fonts: {done} of {total}";
        act_page: "fontLibrary.actPage" = "Activation";
        appearance_page: "fontLibrary.appearancePage" = "Appearance";
        interface_language_help: "fontLibrary.interfaceLanguageHelp" = "The language of the menus, buttons and messages. Automatic follows the system's language.";
        act_about_mac: "fontLibrary.actAboutMac" = "Active fonts stay on until you log out; the app turns them back on when it starts. Deactivating a font turns it off at once.";
        act_about_other: "fontLibrary.actAboutOther" = "Active fonts stay on across restarts. Deactivating a font turns it off at once.";
        act_quit: "fontLibrary.actQuit" = "Deactivate all fonts when the app quits";
        act_deactivate_now: "fontLibrary.actDeactivateNow" = "Deactivate All Now";
        document_unread: template "fontLibrary.documentUnread" = "The fonts of {file} aren't known: {reason}";
        document_unread_not_listed: "fontLibrary.documentUnreadNotListed" = "the file doesn't list them in a way FontCraft can read.";
        document_unread_protected: "fontLibrary.documentUnreadProtected" = "the document has a password.";
        document_unread_too_large: "fontLibrary.documentUnreadTooLarge" = "the file is too large.";
        document_unread_in_cloud: "fontLibrary.documentUnreadInCloud" = "the file is only in the cloud. Make it available on this computer first.";
        document_unread_unreachable: "fontLibrary.documentUnreadUnreachable" = "the file couldn't be opened.";
        document_unread_damaged: "fontLibrary.documentUnreadDamaged" = "the file couldn't be read.";
        document_fonts_pick_title: "fontLibrary.documentFontsPickTitle" = "Activate Fonts of a Document";
        document_fonts_filter: "fontLibrary.documentFontsFilter" = "Documents";
        document_fonts_drop: "fontLibrary.documentFontsDrop" = "Activate the fonts the document uses";
        document_fonts_reading: template "fontLibrary.documentFontsReading" = "Looking for the fonts of {file}…";
        document_fonts_stop: "fontLibrary.documentFontsStop" = "Stop";
        document_fonts_none: template "fontLibrary.documentFontsNone" = "{file} needs no fonts besides those it contains.";
        document_fonts_all_active: template "fontLibrary.documentFontsAllActive" = "All fonts {file} uses are active.";
        document_fonts_unmet: template "fontLibrary.documentFontsUnmet" = "These fonts of {file} can't be activated:";
        document_fonts_answered: template "fontLibrary.documentFontsAnswered" = "You already answered about the fonts of {file}.";
        document_fonts_ask_again: "fontLibrary.documentFontsAskAgain" = "Ask Again";
        document_fonts_stuck: "fontLibrary.documentFontsStuck" = "Can't be activated";
        document_fonts_in_system: "fontLibrary.documentFontsInSystem" = "a font that comes with the system has the same name.";
        document_fonts_damaged: "fontLibrary.documentFontsDamaged" = "its file is damaged.";
        document_fonts_away: "fontLibrary.documentFontsAway" = "its file can't be reached. Reconnect its drive or folder.";
        document_fonts_refused: "fontLibrary.documentFontsRefused" = "the system can't use its file.";
        document_fonts_own_only: "fontLibrary.documentFontsOwnOnly" = "fonts downloaded on this computer can only be used in Craft apps.";
        document_fonts_nowhere: "fontLibrary.documentFontsNowhere" = "it isn't in your library or online.";
        document_fonts_title: "fontLibrary.documentFontsTitle" = "Activate Fonts for a Document?";
        document_fonts_text: template "fontLibrary.documentFontsText" = "{file} uses fonts that aren't active.";
        document_fonts_library: "fontLibrary.documentFontsLibrary" = "In your library";
        document_fonts_online: "fontLibrary.documentFontsOnline" = "Available online";
        document_fonts_missing: "fontLibrary.documentFontsMissing" = "Not found";
        document_fonts_download: "fontLibrary.documentFontsDownload" = "Download these fonts for all apps";
        document_fonts_download_line: template "fontLibrary.documentFontsDownloadLine" = "{family}, {source}, {size}";
        document_fonts_download_off: "fontLibrary.documentFontsDownloadOff" = "Font downloads are turned off in Settings › Online, so these aren't downloaded.";
        document_fonts_download_own: "fontLibrary.documentFontsDownloadOwn" = "Fonts FontCraft downloads on this computer can only be used in Craft apps, so these aren't downloaded.";
        document_fonts_in_the_way: "fontLibrary.documentFontsInTheWay" = "another font with the same name is already installed.";
        document_fonts_turned_off: "fontLibrary.documentFontsTurnedOff" = "font downloads are turned off in Settings › Online.";
        document_fonts_unlisted: "fontLibrary.documentFontsUnlisted" = "it is no longer available online.";
        document_fonts_activate: "fontLibrary.documentFontsActivate" = "Activate";
        document_fonts_activate_download: "fontLibrary.documentFontsActivateDownload" = "Activate and Download";
        document_fonts_download_only: "fontLibrary.documentFontsDownloadOnly" = "Download";
        document_fonts_not_now: "fontLibrary.documentFontsNotNow" = "Not Now";
        document_fonts_pick_none: "fontLibrary.documentFontsPickNone" = "Nothing is ticked to download.";
        document_fonts_announce: template "fontLibrary.documentFontsAnnounce" = "{file} uses fonts that aren't active. FontCraft asks whether to activate them.";
        document_fonts_failed: "fontLibrary.documentFontsFailed" = "Some fonts couldn't be downloaded for the document.";
        document_fonts_failed_line: template "fontLibrary.documentFontsFailedLine" = "{family}: {reason}";
        act_settings_title: "fontLibrary.actSettingsTitle" = "Settings";
        panes: "fontLibrary.panes" = "Library panes";
        details: "fontLibrary.details" = "Details";
        resize_details: "fontLibrary.resizeDetails" = "Resize details";
        top_bar: "fontLibrary.topBar" = "Search bar";
        file_menu: "fontLibrary.fileMenu" = "File";
        edit_menu: "fontLibrary.editMenu" = "Edit";
        view_menu: "fontLibrary.viewMenu" = "View";
        fonts_menu: "fontLibrary.fontsMenu" = "Fonts";
        help: "fontLibrary.help" = "Help";
        about_blurb: "fontLibrary.aboutBlurb" = "The fonts of the Craft App Suite, and the font collections to add to them.";
        sort_filter: "fontLibrary.sortFilter" = "Sort and Filter";
        samples: "fontLibrary.samples" = "Samples";
        act_remove_deactivates: count "fontLibrary.actRemoveDeactivates" = "{n} active font in this folder will be deactivated." | "{n} active fonts in this folder will be deactivated.";
        // The toolbar and the selection bar.
        swap_colours: "fontLibrary.swapColours" = "Swap Colours";
        /// The sample bar's right-to-left switch; short, as the bar has little room.
        rtl_switch: "fontLibrary.rtlSwitch" = "RTL";
        rtl_switch_tip: "fontLibrary.rtlSwitchTip" = "Right to left: fonts for Arabic, Hebrew and other right-to-left scripts show a sample in their own script, from the right";
        align: "fontLibrary.align" = "Alignment";
        align_start: "fontLibrary.alignStart" = "Start";
        align_centre: "fontLibrary.alignCentre" = "Centre";
        align_end: "fontLibrary.alignEnd" = "End";
        selection_bar: "fontLibrary.selectionBar" = "Selection";
        clear_selection: "fontLibrary.clearSelection" = "Clear";
        // The sidebar.
        // The details pane.
        details_tabs: "fontLibrary.detailsTabs" = "Details tabs";
        details_styles_tab: "fontLibrary.detailsStylesTab" = "Styles";
        details_info_tab: "fontLibrary.detailsInfoTab" = "Info";
        details_family: "fontLibrary.detailsFamily" = "Family";
        details_marks: "fontLibrary.detailsMarks" = "Collections and tags";
        details_activation: "fontLibrary.detailsActivation" = "Activation";
        details_all_active: "fontLibrary.detailsAllActive" = "Active in all apps";
        details_not_active: "fontLibrary.detailsNotActive" = "Not active";
        details_system: "fontLibrary.detailsSystem" = "Installed — always available";
        details_waiting: count "fontLibrary.detailsWaiting" = "Waiting: {n} wanted style isn't active" | "Waiting: {n} wanted styles aren't active";
        fact_format: "fontLibrary.factFormat" = "Format";
        fact_designer: "fontLibrary.factDesigner" = "Designer";
        fact_foundry: "fontLibrary.factFoundry" = "Foundry";
        fact_version: "fontLibrary.factVersion" = "Version";
        fact_scripts: "fontLibrary.factScripts" = "Scripts";
        fact_added: "fontLibrary.factAdded" = "Added";
        fact_looks: "fontLibrary.factLooks" = "Looks";
        fact_postscript: "fontLibrary.factPostscript" = "PostScript name";
        fact_file: "fontLibrary.factFile" = "File";
        /// Beside a style's name in the Info tab when the family has more than one build of it.
        face_active: "fontLibrary.faceActive" = "Active";
        face_active_elsewhere: "fontLibrary.faceActiveElsewhere" = "Active from another folder";
        face_in_folder: "fontLibrary.faceInFolder" = "In this folder";
        fact_size: "fontLibrary.factSize" = "File size";
        copy_postscript: "fontLibrary.copyPostscript" = "Copy PostScript Name";
        fact_checks: "fontLibrary.factChecks" = "Integrity";
        fact_technical_notes: "fontLibrary.factTechnicalNotes" = "Technical notes";
        fact_no_findings: "fontLibrary.factNoFindings" = "No problems found";
        /// In place of "No problems found" for a font without a family name in a web font file (WOFF,
        /// WOFF2), and for the other fonts of a web font file in which one lacks a name programs need.
        fact_no_name: "fontLibrary.factNoName" = "The font has no family name inside. It is activated under its file name.";
        fact_names_missing: "fontLibrary.factNamesMissing" = "A font in this file lacks a valid name for programs to find it by. It gets one when it is activated.";
        // Rows and cards.
        badge_inactive: "fontLibrary.badgeInactive" = "Inactive";
        empty_collection_title: "fontLibrary.emptyCollectionTitle" = "No fonts in this collection yet";
        empty_tag_title: "fontLibrary.emptyTagTitle" = "No fonts have this tag yet";
        empty_mark_text: "fontLibrary.emptyMarkText" = "Drag fonts onto it in the sidebar.";
        empty_favourites_title: "fontLibrary.emptyFavouritesTitle" = "No favourites yet";
        empty_favourites_text: "fontLibrary.emptyFavouritesText" = "Mark a family with the star to find it here.";
        empty_active_title: "fontLibrary.emptyActiveTitle" = "No active fonts";
        empty_active_text: "fontLibrary.emptyActiveText" = "Activate a family with its circle.";
        // Script names (ISO 15924 codes) in the details pane and the smart filter editor.
        script_latn: "fontLibrary.scriptLatn" = "Latin";
        script_grek: "fontLibrary.scriptGrek" = "Greek";
        script_cyrl: "fontLibrary.scriptCyrl" = "Cyrillic";
        script_armn: "fontLibrary.scriptArmn" = "Armenian";
        script_geor: "fontLibrary.scriptGeor" = "Georgian";
        script_hebr: "fontLibrary.scriptHebr" = "Hebrew";
        script_arab: "fontLibrary.scriptArab" = "Arabic";
        script_deva: "fontLibrary.scriptDeva" = "Devanagari";
        script_beng: "fontLibrary.scriptBeng" = "Bengali";
        script_guru: "fontLibrary.scriptGuru" = "Gurmukhi";
        script_gujr: "fontLibrary.scriptGujr" = "Gujarati";
        script_orya: "fontLibrary.scriptOrya" = "Odia";
        script_taml: "fontLibrary.scriptTaml" = "Tamil";
        script_telu: "fontLibrary.scriptTelu" = "Telugu";
        script_knda: "fontLibrary.scriptKnda" = "Kannada";
        script_mlym: "fontLibrary.scriptMlym" = "Malayalam";
        script_thai: "fontLibrary.scriptThai" = "Thai";
        script_laoo: "fontLibrary.scriptLaoo" = "Lao";
        script_tibt: "fontLibrary.scriptTibt" = "Tibetan";
        script_mymr: "fontLibrary.scriptMymr" = "Myanmar";
        script_khmr: "fontLibrary.scriptKhmr" = "Khmer";
        script_sinh: "fontLibrary.scriptSinh" = "Sinhala";
        script_ethi: "fontLibrary.scriptEthi" = "Ethiopic";
        script_hang: "fontLibrary.scriptHang" = "Hangul";
        script_hira: "fontLibrary.scriptHira" = "Hiragana";
        script_kana: "fontLibrary.scriptKana" = "Katakana";
        script_hani: "fontLibrary.scriptHani" = "Han";
        script_zsym: "fontLibrary.scriptZsym" = "Symbols";
        script_zmth: "fontLibrary.scriptZmth" = "Math";
        script_zsye: "fontLibrary.scriptZsye" = "Emoji";
        // Details preview tabs.
        details_glyphs_tab: "fontLibrary.detailsGlyphsTab" = "Glyphs";
        details_variable_tab: "fontLibrary.detailsVariableTab" = "Variable";
        details_features_tab: "fontLibrary.detailsFeaturesTab" = "Features";
        // The Test tab's Waterfall layout.
        waterfall_style: "fontLibrary.waterfallStyle" = "Style";
        waterfall_line: template "fontLibrary.waterfallLine" = "{size} pt: {text}";
        // The Variable tab.
        variable_axes: "fontLibrary.variableAxes" = "Axes";
        variable_loading: "fontLibrary.variableLoading" = "Reading the axes";
        variable_unavailable: "fontLibrary.variableUnavailable" = "The axes of this style could not be read.";
        // Colour fonts.
        tag_colour: "fontLibrary.tagColour" = "Colour";
        fact_colour: "fontLibrary.factColour" = "Colour";
        colour_colr: template "fontLibrary.colourColr" = "COLR v{version}";
        colour_palettes: count "fontLibrary.colourPalettes" = "{n} palette" | "{n} palettes";
        colour_sbix: "fontLibrary.colourSbix" = "Bitmap (sbix)";
        colour_cbdt: "fontLibrary.colourCbdt" = "Bitmap (CBDT)";
        colour_svg: "fontLibrary.colourSvg" = "SVG (not shown)";
        // The script menu.
        script_option: template "fontLibrary.scriptOption" = "{name} ({count})";
        by_script: "fontLibrary.byScript" = "By Script";
        // OpenType features popover.
        features: "fontLibrary.features" = "Features";
        features_reset: "fontLibrary.featuresReset" = "Reset";
        features_none: "fontLibrary.featuresNone" = "This font has no features to turn on";
        fg_other: "fontLibrary.fgOther" = "Other";
        f_lnum: "fontLibrary.fLnum" = "Lining figures";
        f_onum: "fontLibrary.fOnum" = "Oldstyle figures";
        f_pnum: "fontLibrary.fPnum" = "Proportional figures";
        f_tnum: "fontLibrary.fTnum" = "Tabular figures";
        f_zero: "fontLibrary.fZero" = "Slashed zero";
        f_frac: "fontLibrary.fFrac" = "Fractions";
        f_sups: "fontLibrary.fSups" = "Superscript";
        f_subs: "fontLibrary.fSubs" = "Subscript";
        f_ordn: "fontLibrary.fOrdn" = "Ordinals";
        f_smcp: "fontLibrary.fSmcp" = "Small capitals";
        f_c2sc: "fontLibrary.fC2sc" = "Capitals to small capitals";
        f_pcap: "fontLibrary.fPcap" = "Petite capitals";
        f_c2pc: "fontLibrary.fC2pc" = "Capitals to petite capitals";
        f_case: "fontLibrary.fCase" = "Case-sensitive forms";
        f_titl: "fontLibrary.fTitl" = "Titling";
        f_liga: "fontLibrary.fLiga" = "Standard ligatures";
        f_dlig: "fontLibrary.fDlig" = "Discretionary ligatures";
        f_hlig: "fontLibrary.fHlig" = "Historical ligatures";
        f_calt: "fontLibrary.fCalt" = "Contextual alternates";
        f_salt: "fontLibrary.fSalt" = "Stylistic alternates";
        f_swsh: "fontLibrary.fSwsh" = "Swashes";
        f_cswh: "fontLibrary.fCswh" = "Contextual swashes";
        f_hist: "fontLibrary.fHist" = "Historical forms";
        f_nalt: "fontLibrary.fNalt" = "Alternate annotation forms";
        f_kern: "fontLibrary.fKern" = "Kerning";
        feature_set: template "fontLibrary.featureSet" = "Stylistic set {number}";
        feature_variant: template "fontLibrary.featureVariant" = "Character variant {number}";
        // Details: the Test tab's Text layout.
        tester_reset: "fontLibrary.testerReset" = "Reset Text";
        // The comparison.
        comparison: "fontLibrary.comparison" = "Comparison";
        compare_controls: "fontLibrary.compareControls" = "Comparison controls";
        compare_member: template "fontLibrary.compareMember" = "{family}, {style}";
        compare_style: template "fontLibrary.compareStyle" = "Style of {family}";
        compare_remove_member: template "fontLibrary.compareRemoveMember" = "Remove {family} from the comparison";
        compare_full: template "fontLibrary.compareFull" = "A comparison holds at most {most} families.";
        compare_started: count "fontLibrary.compareStarted" = "Comparing {n} family" | "Comparing {n} families";
        compare_added: count "fontLibrary.compareAdded" = "{n} family added to the comparison" | "{n} families added to the comparison";
        compare_removed: count "fontLibrary.compareRemoved" = "{n} family removed from the comparison" | "{n} families removed from the comparison";
        compare_moved: template "fontLibrary.compareMoved" = "{family} moved to place {at} of {total}";
        compare_cleared: "fontLibrary.compareCleared" = "Comparison cleared";
        // The Glyphs tab.
        glyphs_search: "fontLibrary.glyphsSearch" = "Find a glyph";
        glyphs_search_hint: "fontLibrary.glyphsSearchHint" = "Character, U+0026 or name";
        glyphs_unencoded: "fontLibrary.glyphsUnencoded" = "Extra glyphs";
        /// `{query}` the search field's text.
        glyphs_matches: template "fontLibrary.glyphsMatches" = "Matches for “{query}”";
        glyphs_empty: "fontLibrary.glyphsEmpty" = "No glyphs in this category";
        glyphs_unavailable: "fontLibrary.glyphsUnavailable" = "This font's glyphs can't be shown: its file can't be read or is too large.";
        glyphs_no_character: "fontLibrary.glyphsNoCharacter" = "This glyph has no character of its own, so it can't be copied as text.";
        /// `{text}` what was put on the clipboard.
        glyphs_copied: template "fontLibrary.glyphsCopied" = "Copied “{text}”";
        glyphs_menu: "fontLibrary.glyphsMenu" = "Glyph";
        // The comparison's layouts, guides, axes and feature notes.
        compare_layout: "fontLibrary.compareLayout" = "Comparison layout";
        compare_rows: "fontLibrary.compareRows" = "Rows";
        compare_columns: "fontLibrary.compareColumns" = "Columns";
        compare_guides: "fontLibrary.compareGuides" = "Guides";
        compare_axes: "fontLibrary.compareAxes" = "Axes";
        /// `{feature}` the feature's name, such as "small capitals".
        compare_no_feature: template "fontLibrary.compareNoFeature" = "No {feature}";
        // The comparison's members, named with their feature notes.
        /// A member's tile; `{note}` the features it lacks, such as "No small capitals".
        compare_member_noted: template "fontLibrary.compareMemberNoted" = "{family}, {style}, {note}";
        // Installed fonts beside the library's own: the sidebar's sources, a family's source label,
        // and why activation leaves them alone.
        source_system: "fontLibrary.sourceSystem" = "System";
        source_download: "fontLibrary.sourceDownload" = "Web Download";
        /// `{sources}`: collections of fonts, each alone or as alsoInSame or alsoInDifferent.
        also_in: template "fontLibrary.alsoIn" = "Also in {sources}";
        /// `{source}`: a collection of fonts that has the very file in use.
        also_in_same: template "fontLibrary.alsoInSame" = "{source} (same build)";
        /// `{source}`: a collection of fonts whose file of that name is another version or build.
        also_in_different: template "fontLibrary.alsoInDifferent" = "{source} (different build)";
        installed_always: "fontLibrary.installedAlways" = "Installed fonts are always available";
        // Said when an activation key finds nothing to act on.
        activation_select_first: "fontLibrary.activationSelectFirst" = "Select a font first";
        activation_nothing_here: "fontLibrary.activationNothingHere" = "Nothing here can be activated or deactivated";
        empty_installed_title: "fontLibrary.emptyInstalledTitle" = "No installed fonts here";
        empty_installed_text: "fontLibrary.emptyInstalledText" = "Fonts installed on this computer show here.";
        // Source labels: a library folder told apart from others of its name, and a collection's
        // installed families out of its total in the sidebar.
        /// `{folder}` the folder's name; `{parent}` the folders above it that tell it apart, such as "…/Clients".
        folder_in: template "fontLibrary.folderIn" = "{folder} ({parent})";
        /// `{installed}` and `{total}` numbers of families.
        collection_count: template "fontLibrary.collectionCount" = "{installed}/{total}";
        /// The accessible name of `collection_count`.
        collection_count_name: template "fontLibrary.collectionCountName" = "{installed} of {total} families installed";
        // Categories and main scripts: the filter column's category and script filters and hiding,
        // the filter notice, details facts and smart filters.
        category_filter: "fontLibrary.categoryFilter" = "Category";
        category_sans: "fontLibrary.categorySans" = "Sans serif";
        category_serif: "fontLibrary.categorySerif" = "Serif";
        category_slab: "fontLibrary.categorySlab" = "Slab";
        category_mono: "fontLibrary.categoryMono" = "Mono";
        category_script: "fontLibrary.categoryScript" = "Script & handwriting";
        category_display: "fontLibrary.categoryDisplay" = "Display";
        category_symbols: "fontLibrary.categorySymbols" = "Symbols & icons";
        category_maths: "fontLibrary.categoryMaths" = "Maths";
        category_emoji: "fontLibrary.categoryEmoji" = "Emoji";
        category_other: "fontLibrary.categoryOther" = "Other";
        main_japanese: "fontLibrary.mainJapanese" = "Japanese";
        main_chinese: "fontLibrary.mainChinese" = "Chinese";
        main_korean: "fontLibrary.mainKorean" = "Korean";
        no_main_script: "fontLibrary.noMainScript" = "No main script";
        clear_filters: "fontLibrary.clearFilters" = "Clear Filters";
        hidden_families: count "fontLibrary.hiddenFamilies" = "{n} symbol, maths or emoji font hidden" | "{n} symbol, maths and emoji fonts hidden";
        shown_now: count "fontLibrary.shownNow" = "{n} family shown" | "{n} families shown";
        fact_category: "fontLibrary.factCategory" = "Category";
        fact_main_script: "fontLibrary.factMainScript" = "Main script";
        smart_f_category: "fontLibrary.smartFCategory" = "Category";
        smart_f_main_script: "fontLibrary.smartFMainScript" = "Main script";
        // Compare mode: the comparison in the details pane, filled by clicks on the families.
        compare_mode_on: "fontLibrary.compareModeOn" = "Compare mode on: click a family to add it or take it out";
        compare_mode_off: "fontLibrary.compareModeOff" = "Compare mode off";
        compare_empty: "fontLibrary.compareEmpty" = "Click families in the list to compare them.";
        /// A family's place among the compared ones, in its tile's description; `{at}` and `{total}` numbers.
        compare_place: template "fontLibrary.comparePlace" = "In the comparison, {at} of {total}";
        // The filter column beside the families: its title.
        filters: "fontLibrary.filters" = "Filters";
        // The sample bar across the bottom of the window.
        sample_bar: "fontLibrary.sampleBar" = "Sample bar";
        type_to_preview: "fontLibrary.typeToPreview" = "Type to preview…";
        /// How many families show of the place's: `{shown}` a number, `{families}` the place's count
        /// of families ("412 families").
        shown_of: template "fontLibrary.shownOf" = "{shown} of {families}";
        // The menus (task a7).
        copy_name: "fontLibrary.copyName" = "Copy Name";
        // Task A2, the filter column's sections: Clear beside its title, then Source, Status,
        // Category, Language and Properties.
        clear_all_filters: "fontLibrary.clearAllFilters" = "Clear Filters";
        source_filter: "fontLibrary.sourceFilter" = "Source";
        source_store: "fontLibrary.sourceStore" = "Google Fonts";
        status_filter: "fontLibrary.statusFilter" = "Status";
        status_any: "fontLibrary.statusAny" = "Any";
        category_non_text: "fontLibrary.categoryNonText" = "Symbols, maths & emoji";
        language_filter: "fontLibrary.languageFilter" = "Language";
        any_language: "fontLibrary.anyLanguage" = "Any language";
        properties_filter: "fontLibrary.propertiesFilter" = "Properties";
        property_variable: "fontLibrary.propertyVariable" = "Variable";
        property_monospaced: "fontLibrary.propertyMonospaced" = "Monospaced";
        property_italics: "fontLibrary.propertyItalics" = "Has italics";
        // Task A3, the chips of the filters set, above the families.
        filter_chips: "fontLibrary.filterChips" = "Filters set";
        clear_all: "fontLibrary.clearAll" = "Clear Filters";
        // Task A6, fonts that can't show the sample text: the line over the families, a row's
        // caption and the filter column's checkbox under Language.
        unfit_families: count "fontLibrary.unfitFamilies" = "{n} font can't show this text fully" | "{n} fonts can't show this text fully";
        show_unfit: "fontLibrary.showUnfit" = "Show them";
        hide_unfit: "fontLibrary.hideUnfit" = "Hide them";
        missing_chars: count "fontLibrary.missingChars" = "Missing {n} character" | "Missing {n} characters";
        every_char: "fontLibrary.everyChar" = "Only fonts with every character";
        // Task B2, the details pane's Widen button, which reads Back to list while the pane fills
        // the window.
        widen: "fontLibrary.widen" = "Widen";
        back_to_list: "fontLibrary.backToList" = "Back to list";
        // Task B5, the Glyphs tab's count, card and copy menu.
        glyphs_count: count "fontLibrary.glyphsCount" = "{n} character" | "{n} characters";
        glyphs_count_unencoded: count "fontLibrary.glyphsCountUnencoded" = "{n} extra glyph" | "{n} extra glyphs";
        /// `{gid}` the glyph's number in the font.
        glyphs_card_id: template "fontLibrary.glyphsCardId" = "Glyph {gid}";
        glyphs_card: "fontLibrary.glyphsCard" = "Selected glyph";
        glyphs_style: "fontLibrary.glyphsStyle" = "Style";
        glyphs_copy: "fontLibrary.glyphsCopy" = "Copy";
        glyphs_copy_character: "fontLibrary.glyphsCopyCharacter" = "Copy Character";
        glyphs_copy_code_point: "fontLibrary.glyphsCopyCodePoint" = "Copy Code Point";
        glyphs_copy_entity: "fontLibrary.glyphsCopyEntity" = "Copy HTML Entity";
        glyphs_copy_name: "fontLibrary.glyphsCopyName" = "Copy Glyph Name";
        // Task C1, the Features tab: the sample's choices and feature names.
        features_sample: "fontLibrary.featuresSample" = "Sample";
        features_your_text: "fontLibrary.featuresYourText" = "Your text";
        f_clig: "fontLibrary.fClig" = "Contextual ligatures";
        f_numr: "fontLibrary.fNumr" = "Numerators";
        f_dnom: "fontLibrary.fDnom" = "Denominators";
        f_sinf: "fontLibrary.fSinf" = "Scientific inferiors";
        // Task B4, the Test tab: its two layouts, the sample at a ladder of sizes and an editable
        // paragraph, and the A/B view of each line without the features and axis values.
        details_test_tab: "fontLibrary.detailsTestTab" = "Test";
        test_waterfall: "fontLibrary.testWaterfall" = "Waterfall";
        test_text: "fontLibrary.testText" = "Text";
        test_show_default: "fontLibrary.testShowDefault" = "Show default below";
        // Task feat-ui, the Features tab: the feature list, the about card, the sample card and
        // the CSS bar, and what each feature does and what it is for.
        features_count: count "fontLibrary.featuresCount" = "{n} feature in {family}" | "{n} features in {family}";
        features_help: "fontLibrary.featuresHelp" = "Features are switches built into the font file. Select one to learn what it does, then tick it to see the change.";
        fg_ligatures: "fontLibrary.fgLigaturesContextual" = "Ligatures & contextual";
        fg_numerals: "fontLibrary.fgNumerals" = "Numerals";
        fg_case: "fontLibrary.fgCapitalsCase" = "Capitals & case";
        fg_sets: "fontLibrary.fgSetsVariants" = "Stylistic sets & variants";
        /// A feature row's checkbox; `{row}` the feature's name.
        feature_tick: "fontLibrary.featureTick" = "Use {row}";
        features_on_column: "fontLibrary.featuresOnColumn" = "On";
        features_on_by_default: "fontLibrary.featuresOnByDefaultBadge" = "On by default";
        features_use_for: "fontLibrary.featuresUseFor" = "Use it for:";
        features_feature_sample: "fontLibrary.featuresFeatureSample" = "Feature sample";
        /// `{tag}` the feature's tag, such as "calt".
        features_without: template "fontLibrary.featuresWithout" = "Without {tag}";
        /// `{tag}` the feature's tag, such as "calt".
        features_with: template "fontLibrary.featuresWith" = "With {tag}";
        features_css: "fontLibrary.featuresCss" = "CSS for the ticked features";
        features_reset_defaults: "fontLibrary.featuresResetDefaults" = "Reset to defaults";
        features_copy_css: "fontLibrary.featuresCopyCss" = "Copy CSS";
        fa_lnum: "fontLibrary.faLnum" = "Sets figures at the height of capitals, all standing on the baseline.";
        fu_lnum: "fontLibrary.fuLnum" = "Tables, forms and text in capitals, where figures should line up with the letters around them.";
        fa_onum: "fontLibrary.faOnum" = "Sets figures with rising and falling strokes, like lowercase letters, so they blend into running text.";
        fu_onum: "fontLibrary.fuOnum" = "Body text with dates and numbers, where lining figures would stand out.";
        fa_pnum: "fontLibrary.faPnum" = "Gives each figure its own width, so a narrow 1 takes less room than a wide 0.";
        fu_pnum: "fontLibrary.fuPnum" = "Numbers in running text, where even spacing reads better than aligned columns.";
        fa_tnum: "fontLibrary.faTnum" = "Gives every figure the same width, so digits line up in columns.";
        fu_tnum: "fontLibrary.fuTnum" = "Tables, prices, timers and any numbers that change in place or must align.";
        fa_zero: "fontLibrary.faZero" = "Draws zero with a slash or a dot, so it can't be taken for the capital O.";
        fu_zero: "fontLibrary.fuZero" = "Codes, serial numbers and data where 0 and O must be told apart.";
        fa_frac: "fontLibrary.faFrac" = "Turns figures around a slash, such as 1/2, into one fraction with a small numerator and denominator.";
        fu_frac: "fontLibrary.fuFrac" = "Recipes, measurements and any text that writes fractions with a slash.";
        fa_numr: "fontLibrary.faNumr" = "Sets figures as the small figures that stand above a fraction bar.";
        fu_numr: "fontLibrary.fuNumr" = "Building fractions by hand, together with denominators.";
        fa_dnom: "fontLibrary.faDnom" = "Sets figures as the small figures that stand below a fraction bar.";
        fu_dnom: "fontLibrary.fuDnom" = "Building fractions by hand, together with numerators.";
        fa_sinf: "fontLibrary.faSinf" = "Sets figures small and lowered below the baseline.";
        fu_sinf: "fontLibrary.fuSinf" = "Chemical formulas such as H2O and scientific notation.";
        fa_sups: "fontLibrary.faSups" = "Swaps characters for small raised forms the designer drew for the purpose.";
        fu_sups: "fontLibrary.fuSups" = "Footnote marks and exponents: they keep the weight of the text, where shrunk and raised text looks thin.";
        fa_subs: "fontLibrary.faSubs" = "Swaps characters for small lowered forms the designer drew for the purpose.";
        fu_subs: "fontLibrary.fuSubs" = "Chemical formulas and indices, in place of shrunk and lowered text.";
        fa_ordn: "fontLibrary.faOrdn" = "Raises the letters after a number, as in 1st or 2º, into small ordinal forms.";
        fu_ordn: "fontLibrary.fuOrdn" = "Dates and rankings, above all in languages that write ordinals with raised letters.";
        fa_smcp: "fontLibrary.faSmcp" = "Turns lowercase letters into capitals drawn about as tall as lowercase.";
        fu_smcp: "fontLibrary.fuSmcp" = "Acronyms in running text, headings and the first words of a chapter.";
        fa_c2sc: "fontLibrary.faC2sc" = "Turns capital letters into small capitals.";
        fu_c2sc: "fontLibrary.fuC2sc" = "Together with small capitals, to set a word or an acronym all in small capitals.";
        fa_pcap: "fontLibrary.faPcap" = "Turns lowercase letters into capitals smaller still than small capitals, close to the height of lowercase.";
        fu_pcap: "fontLibrary.fuPcap" = "Fonts with short lowercase, where small capitals still look too large.";
        fa_c2pc: "fontLibrary.faC2pc" = "Turns capital letters into petite capitals.";
        fu_c2pc: "fontLibrary.fuC2pc" = "Together with petite capitals, to set a word all in petite capitals.";
        fa_case: "fontLibrary.faCase" = "Moves brackets, hyphens, colons and similar marks up to suit capitals.";
        fu_case: "fontLibrary.fuCase" = "Text in capitals and figures among capitals, such as (NEW) or 10:30.";
        fa_titl: "fontLibrary.faTitl" = "Swaps in capitals drawn for large sizes, often finer than the text capitals.";
        fu_titl: "fontLibrary.fuTitl" = "Headlines and display lines set large in capitals.";
        fa_liga: "fontLibrary.faLiga" = "Joins letters that would collide, such as fi and fl, into one shape.";
        fu_liga: "fontLibrary.fuLiga" = "Leave on for text. Turn off for letter-spaced text, or where each character must stay separate.";
        fa_clig: "fontLibrary.faClig" = "Joins letters into one shape only where the letters around them call for it.";
        fu_clig: "fontLibrary.fuClig" = "Leave on for text. Turn off where a join looks wrong in a word.";
        fa_dlig: "fontLibrary.faDlig" = "Joins letters into decorative ligatures, such as ct or st, that the font offers as an extra.";
        fu_dlig: "fontLibrary.fuDlig" = "Display type, invitations and period styles, used sparingly.";
        fa_hlig: "fontLibrary.faHlig" = "Joins letters into ligatures from older printing.";
        fu_hlig: "fontLibrary.fuHlig" = "Period settings and reproductions of historical texts.";
        fa_calt: "fontLibrary.faCalt" = "Swaps a shape for another depending on the letters around it: joining script letters, or building arrows from -> and =>.";
        fu_calt: "fontLibrary.fuCalt" = "Leave on in most cases. Turn off where every character must show as typed, as in source code.";
        fa_salt: "fontLibrary.faSalt" = "Swaps in alternate shapes the designer drew for some characters.";
        fu_salt: "fontLibrary.fuSalt" = "Changing the tone of a headline or a logo without changing the font.";
        fa_swsh: "fontLibrary.faSwsh" = "Swaps in letters with long, flourished strokes.";
        fu_swsh: "fontLibrary.fuSwsh" = "The first or last letter of a display line, an initial or a monogram.";
        fa_cswh: "fontLibrary.faCswh" = "Swaps in flourished letters only where the letters around them leave room.";
        fu_cswh: "fontLibrary.fuCswh" = "Script display type, where flourishes should show at word ends without colliding.";
        fa_hist: "fontLibrary.faHist" = "Swaps in letter shapes from older printing, such as the long s.";
        fu_hist: "fontLibrary.fuHist" = "Period settings and reproductions of historical texts.";
        fa_nalt: "fontLibrary.faNalt" = "Swaps characters for forms in circles, boxes or other frames.";
        fu_nalt: "fontLibrary.fuNalt" = "Numbered callouts, steps and labels in diagrams.";
        fa_kern: "fontLibrary.faKern" = "Moves particular pairs of letters, such as AV or To, closer or apart so the spacing looks even.";
        fu_kern: "fontLibrary.fuKern" = "Leave on for almost everything. Turn off only to check the spacing itself.";
        fa_set: "fontLibrary.faSet" = "Swaps in a group of alternate shapes the designer made into one set.";
        fu_set: "fontLibrary.fuSet" = "Giving text a different character, such as rounder letters or simpler figures. Tick it and compare to see what changes.";
        fa_variant: "fontLibrary.faVariant" = "Swaps in an alternate shape for one character or a few related ones.";
        fu_variant: "fontLibrary.fuVariant" = "Picking the form of a single letter, such as a single-storey a, without changing the rest.";
        fa_unknown: "fontLibrary.faUnknown" = "A feature the font's designer added. Its tag doesn't say what it does here.";
        fu_unknown: "fontLibrary.fuUnknown" = "Tick it and compare Without and With to see what it changes.";
        // Task var, the Variable tab: the axes' heading, the sample card's choice and its default
        // and current samples, and the CSS bar.
        variable_count: count "fontLibrary.variableCount" = "{n} axis in {family}" | "{n} axes in {family}";
        variable_sample_text: "fontLibrary.variableSampleText" = "Sample text";
        variable_default: "fontLibrary.variableDefault" = "Default";
        variable_current: "fontLibrary.variableCurrent" = "Current";
        variable_css: "fontLibrary.variableCss" = "CSS for the axis values";
        // Task empty, the first-run notice and the empty views' messages.
        first_run_title: "fontLibrary.firstRunTitle" = "These are the fonts on this computer";
        first_run_text: "fontLibrary.firstRunText" = "Add your own fonts from a folder, or find free fonts to download.";
        first_run_add: "fontLibrary.firstRunAdd" = "Add a folder of your fonts";
        first_run_browse: "fontLibrary.firstRunBrowse" = "Browse free fonts";
        empty_rules_title: "fontLibrary.emptyRulesTitle" = "No fonts match these rules";
        empty_rules_text: "fontLibrary.emptyRulesText" = "Change the rules to find more fonts.";
        empty_filters_title: "fontLibrary.emptyFiltersTitle" = "No fonts match these filters";
        empty_filters_text: "fontLibrary.emptyFiltersText" = "Clear them to see every font here.";
        empty_search_for: template "fontLibrary.emptySearchFor" = "No fonts match “{search}”";
        empty_search_hint: "fontLibrary.emptySearchHint" = "Check the spelling, or try other words.";
        empty_hidden: count "fontLibrary.emptyHidden" = "{n} symbol, maths or emoji font is hidden here. You can show such fonts in Settings › Library." | "{n} symbol, maths and emoji fonts are hidden here. You can show such fonts in Settings › Library.";
        empty_unfit_title: "fontLibrary.emptyUnfitTitle" = "No font can draw this text";
        empty_unfit_text: "fontLibrary.emptyUnfitText" = "Show the fonts anyway, dimmed, or change the sample text.";
        empty_offline_title: "fontLibrary.emptyOfflineTitle" = "This folder can't be reached";
        empty_offline_text: "fontLibrary.emptyOfflineText" = "Its fonts come back when it can.";
        // Task settings, the Settings window's Online page: the suite's font store settings.
        online_downloads: "fontLibrary.onlineDownloads" = "Allow font downloads";
        online_downloads_help: "fontLibrary.onlineDownloadsHelp" = "Every Craft app shares this setting. Installing fonts from Google Fonts, Noto and Craft Fonts needs it.";
        online_downloads_help_own: "fontLibrary.onlineDownloadsHelpOwn" = "This copy of FontCraft keeps the setting in its own folder. Installing fonts from Google Fonts, Noto and Craft Fonts needs it.";
        online_previews: "fontLibrary.onlinePreviews" = "Show font previews";
        online_previews_help: "fontLibrary.onlinePreviewsHelp" = "Fonts you haven't installed show a sample from the font preview server. To show your own sample text in them, FontCraft can send the server the characters in that text.";
        online_advanced: "fontLibrary.onlineAdvanced" = "Advanced";
        online_server: "fontLibrary.onlineServer" = "Font preview server";
        online_server_help: "fontLibrary.onlineServerHelp" = "Leave it empty to use the suite's server. Previews come from this server, and installs try it first.";
        /// `{name}` the environment variable's name.
        online_server_env: template "fontLibrary.onlineServerEnv" = "Set by the {name} environment variable.";
        /// `{name}` the environment variable's name; `{address}` its value.
        online_server_env_unusable: template "fontLibrary.onlineServerEnvUnusable" = "The {name} environment variable names an address that can't be used: {address}. No previews show until it is changed or removed.";
        online_server_none: "fontLibrary.onlineServerNone" = "No font preview server is set, so fonts you haven't installed show no previews.";
        /// `{error}` why the store refused the address.
        online_server_refused: template "fontLibrary.onlineServerRefused" = "The address wasn't saved: {error}";
        /// `{error}` why the store refused the change.
        online_failed: template "fontLibrary.onlineFailed" = "The setting couldn't be changed: {error}";
        // Task tabs (E4): the names of the remaining registered features, what the less common
        // ones do, the name of a feature the standard doesn't register, and the Variable tab's
        // style choice.
        f_aalt: "fontLibrary.fAalt" = "All alternates";
        f_afrc: "fontLibrary.fAfrc" = "Stacked fractions";
        f_apkn: "fontLibrary.fApkn" = "Kerning for proportional East Asian widths";
        f_chws: "fontLibrary.fChws" = "Punctuation spacing in context";
        f_cpct: "fontLibrary.fCpct" = "Centred East Asian punctuation";
        f_cpsp: "fontLibrary.fCpsp" = "Capital spacing";
        f_dtls: "fontLibrary.fDtls" = "Dotless forms";
        f_expt: "fontLibrary.fExpt" = "Expert forms";
        f_falt: "fontLibrary.fFalt" = "Line-end alternates";
        f_flac: "fontLibrary.fFlac" = "Flattened accents";
        f_fwid: "fontLibrary.fFwid" = "Full-width forms";
        f_halt: "fontLibrary.fHalt" = "Half-width punctuation";
        f_hkna: "fontLibrary.fHkna" = "Kana for horizontal text";
        f_hngl: "fontLibrary.fHngl" = "Hanja to Hangul";
        f_hojo: "fontLibrary.fHojo" = "Hojo kanji forms";
        f_hwid: "fontLibrary.fHwid" = "Half-width forms";
        f_ital: "fontLibrary.fItal" = "Italic forms";
        f_jalt: "fontLibrary.fJalt" = "Justification alternates";
        f_jp78: "fontLibrary.fJp78" = "JIS 1978 forms";
        f_jp83: "fontLibrary.fJp83" = "JIS 1983 forms";
        f_jp90: "fontLibrary.fJp90" = "JIS 1990 forms";
        f_jp04: "fontLibrary.fJp04" = "JIS 2004 forms";
        f_lfbd: "fontLibrary.fLfbd" = "Optical left edge";
        f_rtbd: "fontLibrary.fRtbd" = "Optical right edge";
        f_opbd: "fontLibrary.fOpbd" = "Optical edges";
        f_mgrk: "fontLibrary.fMgrk" = "Mathematical Greek";
        f_nlck: "fontLibrary.fNlck" = "NLC kanji forms";
        f_ornm: "fontLibrary.fOrnm" = "Ornaments";
        f_palt: "fontLibrary.fPalt" = "Proportional East Asian spacing";
        f_pkna: "fontLibrary.fPkna" = "Proportional kana";
        f_pwid: "fontLibrary.fPwid" = "Proportional widths";
        f_qwid: "fontLibrary.fQwid" = "Quarter-width forms";
        f_rand: "fontLibrary.fRand" = "Random alternates";
        f_ruby: "fontLibrary.fRuby" = "Ruby forms";
        f_size: "fontLibrary.fSize" = "Optical size range";
        f_smpl: "fontLibrary.fSmpl" = "Simplified forms";
        f_ssty: "fontLibrary.fSsty" = "Maths script sizes";
        f_tnam: "fontLibrary.fTnam" = "Traditional name forms";
        f_trad: "fontLibrary.fTrad" = "Traditional forms";
        f_twid: "fontLibrary.fTwid" = "Third-width forms";
        f_unic: "fontLibrary.fUnic" = "Unicase";
        f_valt: "fontLibrary.fValt" = "Alternate vertical spacing";
        f_vapk: "fontLibrary.fVapk" = "Vertical kerning for proportional forms";
        f_vchw: "fontLibrary.fVchw" = "Vertical punctuation spacing in context";
        f_vert: "fontLibrary.fVert" = "Vertical forms";
        f_vhal: "fontLibrary.fVhal" = "Half-height vertical punctuation";
        f_vkna: "fontLibrary.fVkna" = "Kana for vertical text";
        f_vkrn: "fontLibrary.fVkrn" = "Vertical kerning";
        f_vpal: "fontLibrary.fVpal" = "Proportional vertical spacing";
        f_vrt2: "fontLibrary.fVrt2" = "Vertical forms and rotation";
        f_vrtr: "fontLibrary.fVrtr" = "Vertical forms for rotation";
        /// A feature the OpenType standard doesn't register; its tag shows beside the name.
        feature_unnamed: "fontLibrary.featureUnnamed" = "Unnamed feature";
        fa_aalt: "fontLibrary.faAalt" = "Gathers every alternate shape the font has for a character, so a layout app can offer them one by one.";
        fu_aalt: "fontLibrary.fuAalt" = "Picking one alternate by hand in a layout app. Ticked here, it shows the first alternate of each character.";
        fa_afrc: "fontLibrary.faAfrc" = "Turns figures around a slash, such as 3/4, into a fraction with the figures stacked over a level bar.";
        fu_afrc: "fontLibrary.fuAfrc" = "Recipes and measurements set large, where a stacked fraction reads better than a slanted one.";
        fa_cpsp: "fontLibrary.faCpsp" = "Adds a little space around capital letters, so words in capitals don't look cramped.";
        fu_cpsp: "fontLibrary.fuCpsp" = "Headings, labels and acronyms set all in capitals.";
        fa_dtls: "fontLibrary.faDtls" = "Swaps i and j for forms without their dot, so an accent can sit in its place.";
        fu_dtls: "fontLibrary.fuDtls" = "Mathematical notation, and text that puts accents over i and j.";
        fa_falt: "fontLibrary.faFalt" = "Swaps in a different form for the last letter of a line.";
        fu_falt: "fontLibrary.fuFalt" = "Justified display text, and scripts with their own shapes for the end of a line.";
        fa_flac: "fontLibrary.faFlac" = "Swaps in flatter accents for capital letters, so accented capitals fit under the line above.";
        fu_flac: "fontLibrary.fuFlac" = "Tightly spaced headlines in capitals with accented letters.";
        fa_ital: "fontLibrary.faItal" = "Swaps characters for italic forms kept in the same font.";
        fu_ital: "fontLibrary.fuItal" = "Fonts, often for East Asian text, that carry italic Latin letters inside the upright font.";
        fa_jalt: "fontLibrary.faJalt" = "Swaps in wider or narrower forms of some letters, so a justified line fills its width more evenly.";
        fu_jalt: "fontLibrary.fuJalt" = "Justified text, above all in scripts such as Arabic whose letters can stretch.";
        fa_opbd: "fontLibrary.faOpbd" = "Moves characters at the edge of a line a little past the margin, so the edge looks straight to the eye.";
        fu_opbd: "fontLibrary.fuOpbd" = "Display text and pull quotes, where quotation marks and hyphens at the margin make the edge look ragged.";
        fa_mgrk: "fontLibrary.faMgrk" = "Swaps Greek letters for the forms used in mathematics.";
        fu_mgrk: "fontLibrary.fuMgrk" = "Formulas and scientific text.";
        fa_ornm: "fontLibrary.faOrnm" = "Swaps characters for decorative ornaments the font carries.";
        fu_ornm: "fontLibrary.fuOrnm" = "Borders, dividers and decoration in display and invitation work.";
        fa_rand: "fontLibrary.faRand" = "Picks one of several forms of a letter at random, so repeated letters don't look identical.";
        fu_rand: "fontLibrary.fuRand" = "Script and handwriting fonts, to make text look written by hand.";
        fa_ssty: "fontLibrary.faSsty" = "Swaps in forms of maths symbols drawn for small raised and lowered positions.";
        fu_ssty: "fontLibrary.fuSsty" = "Exponents and indices in mathematical formulas.";
        fa_unic: "fontLibrary.faUnic" = "Draws capitals and lowercase at one height, mixing the two into a single case.";
        fu_unic: "fontLibrary.fuUnic" = "Logos, headlines and display lines with a playful, even look.";
        fa_east_asian: "fontLibrary.faEastAsian" = "Swaps in forms used in Chinese, Japanese or Korean typesetting, such as other widths, other spacing or shapes for vertical text.";
        fu_east_asian: "fontLibrary.fuEastAsian" = "East Asian text that calls for these forms. Tick it and compare Without and With to see what it changes.";
        /// The Variable tab's style choice while the axes match none of the family's styles.
        variable_custom: "fontLibrary.variableCustom" = "Custom";
        // Task side (E4 fixes): the status filter's note on installed fonts, the remove-folder
        // prompt's title and the preview server's help while the default server is in effect.
        status_rest: "fontLibrary.statusRest" = "The rest are installed on this computer.";
        remove_folder_title: "fontLibrary.removeFolderTitle" = "Remove Folder";
        /// `{address}` the default server's address.
        online_server_help_default: template "fontLibrary.onlineServerHelpDefault" = "Leave it empty to use the suite's server, {address}. Previews come from this server, and installs try it first.";
        // Task info (E4 fixes): the details header, the Styles tab's refused styles and the
        // activation notice's reasons.
        /// `{family}` the family's name.
        family_more: template "fontLibrary.familyMore" = "More actions for {family}";
        details_not_activated: count "fontLibrary.detailsNotActivated" = "{n} style couldn't be activated or deactivated" | "{n} styles couldn't be activated or deactivated";
        /// `{style}` the style's name.
        style_activate_named: template "fontLibrary.styleActivateNamed" = "Activate {style}";
        /// `{style}` the style's name.
        style_deactivate_named: template "fontLibrary.styleDeactivateNamed" = "Deactivate {style}";
        /// `{reason}` one of the sentences below that say why.
        style_refused_row: template "fontLibrary.styleRefusedRow" = "Couldn't be activated or deactivated. {reason}";
        style_waiting_row: "fontLibrary.styleWaitingRow" = "Not active yet: its file can't be reached.";
        refusal_conflict: "fontLibrary.refusalConflict" = "Another font with the same name is already in use.";
        refusal_system_font: "fontLibrary.refusalSystemFont" = "The system has its own font with this name.";
        refusal_damaged: "fontLibrary.refusalDamaged" = "The system says the font file is damaged.";
        /// `{reason}` the system's own words, untranslated.
        refusal_other: template "fontLibrary.refusalOther" = "The system couldn't use the font file: {reason}";
        // f-reveal
        /// `{file}` the file's path.
        reveal_missing: template "fontLibrary.revealMissing" = "Can't show {file} in its folder: the file is gone.";
        reveal_file: "fontLibrary.revealFile" = "Show in Folder";
        // Task f-libset, the Settings window's Library page and the standard folder in the sidebar.
        library_folders_help: "fontLibrary.libraryFoldersHelp" = "Removing a folder leaves its files where they are.";
        library_no_folders: "fontLibrary.libraryNoFolders" = "No folders yet.";
        /// `{folder}` the folder's path.
        library_remove_named: template "fontLibrary.libraryRemoveNamed" = "Remove {folder}";
        library_show_hidden: "fontLibrary.libraryShowHidden" = "Show hidden fonts";
        library_show_hidden_help: "fontLibrary.libraryShowHiddenHelp" = "Fonts in files and folders whose names start with a dot.";
        library_show_system: "fontLibrary.libraryShowSystem" = "Show fonts installed on this computer";
        library_show_system_help: "fontLibrary.libraryShowSystemHelp" = "Off leaves them out of All Fonts and the counts. The fonts in your folders still show.";
        library_show_non_text: "fontLibrary.libraryShowNonText" = "Show symbol, maths and emoji fonts";
        library_show_non_text_help: "fontLibrary.libraryShowNonTextHelp" = "Off keeps them out of All Fonts and Recently Added unless you pick their category in the filters or search for it, as in category:emoji.";
        standard_folder: "fontLibrary.importFolder" = "Import folder";
        standard_folder_help: "fontLibrary.importFolderHelp" = "Fonts you import or drop on the window are copied into this folder. A folder outside the library is added to it. With none chosen, FontCraft uses its own folder, shown here.";
        standard_folder_default: "fontLibrary.standardFolderDefault" = "(FontCraft’s own folder)";
        standard_folder_none: "fontLibrary.standardFolderNone" = "None";
        standard_folder_choose: "fontLibrary.standardFolderChoose" = "Choose…";
        standard_folder_clear: "fontLibrary.standardFolderClear" = "Clear";
        pick_standard_folder: "fontLibrary.pickStandardFolder" = "Choose the Standard Font Folder";
        use_as_standard: "fontLibrary.useAsStandard" = "Use as Standard Folder";
        stop_using_as_standard: "fontLibrary.stopUsingAsStandard" = "Stop Using as Standard Folder";
        standard_folder_mark: "fontLibrary.standardFolderMark" = "Standard folder";
        // The sample bar's presets and justified alignment (task f-samples).
        upper_case: "fontLibrary.upperCase" = "Upper-Case Alphabet";
        lower_case: "fontLibrary.lowerCase" = "Lower-Case Alphabet";
        numerals_punctuation: "fontLibrary.numeralsPunctuation" = "Numerals and Punctuation";
        right_to_left: "fontLibrary.rightToLeft" = "Right to Left";
        language_persian: "fontLibrary.languagePersian" = "Persian";
        language_urdu: "fontLibrary.languageUrdu" = "Urdu";
        arabic_latin: "fontLibrary.arabicLatin" = "Arabic and Latin";
        align_justify_start: "fontLibrary.alignJustifyStart" = "Justify, Last Line at Start";
        align_justify_centre: "fontLibrary.alignJustifyCentre" = "Justify, Last Line Centred";
        align_justify_end: "fontLibrary.alignJustifyEnd" = "Justify, Last Line at End";
        // Task f-startup: Settings › Start-up.
        startup_page: "fontLibrary.startupPage" = "Start-up";
        startup_sign_in: "fontLibrary.startupSignIn" = "Start at sign-in";
        startup_sign_in_help_mac: "fontLibrary.startupSignInHelpMac" = "FontCraft opens when you log in and turns your active fonts back on.";
        startup_sign_in_help_other: "fontLibrary.startupSignInHelpOther" = "FontCraft opens when you sign in to this computer.";
        startup_sign_in_help_tray: "fontLibrary.startupSignInHelpTray" = "FontCraft starts in the system tray when you sign in to this computer.";
        startup_tray: "fontLibrary.startupTray" = "Close to system tray";
        startup_tray_help: "fontLibrary.startupTrayHelp" = "Closing the window keeps FontCraft running. To quit, right-click its icon in the system tray, or use File › Quit.";
        startup_sign_in_help_menu_bar: "fontLibrary.startupSignInHelpMenuBar" = "FontCraft starts in the menu bar when you log in and turns your active fonts back on.";
        startup_menu_bar: "fontLibrary.startupMenuBar" = "Close to menu bar";
        startup_menu_bar_help: "fontLibrary.startupMenuBarHelp" = "Closing the window keeps FontCraft running, with its icon in the menu bar and not in the Dock. To quit, click that icon and choose Quit FontCraft, or press ⌘Q.";
        tray_show: "fontLibrary.trayShow" = "Show FontCraft";
        tray_quit: "fontLibrary.trayQuit" = "Quit FontCraft";
        tray_deactivate_all: "fontLibrary.trayDeactivateAll" = "Deactivate All Fonts";
        startup_unavailable: "fontLibrary.startupUnavailable" = "This installation of FontCraft can't start at sign-in.";
        /// `{error}` why the system refused the change.
        startup_failed: template "fontLibrary.startupFailed" = "Start at sign-in couldn't be changed: {error}";
        // Task f-look, the filter column's Look section: its measures, their steps lowest first,
        // a range, a chip and the families a measure can't be read on.
        look_filter: "fontLibrary.lookFilter" = "Look";
        measure_weight: "fontLibrary.measureWeight" = "Weight";
        measure_width: "fontLibrary.measureWidth" = "Width";
        measure_x_height: "fontLibrary.measureXHeight" = "x-height";
        measure_contrast: "fontLibrary.measureContrast" = "Contrast";
        look_any: "fontLibrary.lookAny" = "Any";
        weight_thin: "fontLibrary.weightThin" = "Thin";
        weight_extra_light: "fontLibrary.weightExtraLight" = "Extra Light";
        weight_light: "fontLibrary.weightLight" = "Light";
        weight_regular: "fontLibrary.weightRegular" = "Regular";
        weight_medium: "fontLibrary.weightMedium" = "Medium";
        weight_semibold: "fontLibrary.weightSemibold" = "Semibold";
        weight_bold: "fontLibrary.weightBold" = "Bold";
        weight_extra_bold: "fontLibrary.weightExtraBold" = "Extra Bold";
        weight_black: "fontLibrary.weightBlack" = "Black";
        width_ultra_condensed: "fontLibrary.widthUltraCondensed" = "Ultra Condensed";
        width_extra_condensed: "fontLibrary.widthExtraCondensed" = "Extra Condensed";
        width_condensed: "fontLibrary.widthCondensed" = "Condensed";
        width_semi_condensed: "fontLibrary.widthSemiCondensed" = "Semi Condensed";
        width_normal: "fontLibrary.widthNormal" = "Normal";
        width_semi_expanded: "fontLibrary.widthSemiExpanded" = "Semi Expanded";
        width_expanded: "fontLibrary.widthExpanded" = "Expanded";
        width_extra_expanded: "fontLibrary.widthExtraExpanded" = "Extra Expanded";
        width_ultra_expanded: "fontLibrary.widthUltraExpanded" = "Ultra Expanded";
        size_very_small: "fontLibrary.sizeVerySmall" = "Very small";
        size_small: "fontLibrary.sizeSmall" = "Small";
        size_medium: "fontLibrary.sizeMedium" = "Medium";
        size_large: "fontLibrary.sizeLarge" = "Large";
        size_very_large: "fontLibrary.sizeVeryLarge" = "Very large";
        contrast_monoline: "fontLibrary.contrastMonoline" = "Monoline";
        contrast_low: "fontLibrary.contrastLow" = "Low";
        contrast_medium: "fontLibrary.contrastMedium" = "Medium";
        contrast_high: "fontLibrary.contrastHigh" = "High";
        contrast_very_high: "fontLibrary.contrastVeryHigh" = "Very high";
        /// `{from}` and `{to}` two steps of a measure, lowest first ("Bold to Black").
        look_range: template "fontLibrary.lookRange" = "{from} to {to}";
        /// `{measure}` a measure's name, `{range}` its steps ("Weight: Bold to Black").
        look_chip: template "fontLibrary.lookChip" = "{measure}: {range}";
        look_unknown: count "fontLibrary.lookUnknown" = "{n} font can't be measured" | "{n} fonts can't be measured";
        /// A smart-filter rule on a measure of the look: "Weight is below Bold".
        smart_op_below: "fontLibrary.smartOpBelow" = "is below";
        smart_op_above: "fontLibrary.smartOpAbove" = "is above";
        // f-export
        copy_css: "fontLibrary.copyCss" = "Copy CSS @font-face";
        /// The Info tab's button that copies one style's `@font-face` rule.
        copy_css_face: "fontLibrary.copyCssFace" = "Copy CSS";
        export_css_copied: "fontLibrary.exportCssCopied" = "Copied the CSS @font-face rules";
        export_to_folder: "fontLibrary.exportToFolder" = "Export to Folder…";
        export_web_kit: "fontLibrary.exportWebKit" = "Export Web Font Kit…";
        export_pick_folder: "fontLibrary.exportPickFolder" = "Export the Collection to a Folder";
        export_pick_kit: "fontLibrary.exportPickKit" = "Make a Web Font Kit in a Folder";
        /// The status bar while an export runs: `{done}` and `{total}` font files.
        export_progress: template "fontLibrary.exportProgress" = "Exporting fonts: {done} of {total}…";
        export_font_files: count "fontLibrary.exportFontFiles" = "{n} font file" | "{n} font files";
        export_licence_files: count "fontLibrary.exportLicenceFiles" = "{n} licence file" | "{n} licence files";
        /// `{fonts}` "3 font files", `{collection}` the collection's name, `{folder}` the folder's path.
        export_copied: template "fontLibrary.exportCopied" = "Copied {fonts} of {collection} to {folder}.";
        /// `{fonts}` "3 font files", `{licences}` "1 licence file", `{collection}` the collection's
        /// name, `{folder}` the folder's path.
        export_copied_licences: template "fontLibrary.exportCopiedLicences" = "Copied {fonts} and {licences} of {collection} to {folder}.";
        /// `{fonts}` "3 font files", `{collection}` the collection's name, `{folder}` the folder's path.
        export_kit_made: template "fontLibrary.exportKitMade" = "Made a web font kit of {collection} in {folder}: {fonts} as WOFF2 and their @font-face rules in fonts.css.";
        /// `{collection}` the collection's name, `{folder}` the folder's path.
        export_nothing: template "fontLibrary.exportNothing" = "Nothing of {collection} could be exported to {folder}.";
        export_missing: count "fontLibrary.exportMissing" = "{n} font of the collection is missing from the library." | "{n} fonts of the collection are missing from the library.";
        /// `{file}` a file name, `{why}` why it was not exported.
        export_not_exported: template "fontLibrary.exportNotExported" = "Not exported: {file} ({why})";
        export_skip_collection: "fontLibrary.exportSkipCollection" = "a font collection file, which WOFF2 can't hold";
        export_skip_woff: "fontLibrary.exportSkipWoff" = "a WOFF file, which can't be turned into WOFF2 here";
        // f-trash
        trash_unmovable: "fontLibrary.trashUnmovable" = "System fonts and the font store's fonts can't be moved: only fonts in the library's folders can.";
        trash_title: "fontLibrary.trashTitle" = "Move to Trash";
        trash_title_windows: "fontLibrary.trashTitleWindows" = "Move to Recycle Bin";
        /// `{what}` the family's name or the number of families; `{files}` the number of files.
        trash_question: template "fontLibrary.trashQuestion" = "Move {what} ({files}) to the Trash?";
        /// `{what}` the family's name or the number of families; `{files}` the number of files.
        trash_question_windows: template "fontLibrary.trashQuestionWindows" = "Move {what} ({files}) to the Recycle Bin?";
        trash_families: count "fontLibrary.trashFamilies" = "{n} family" | "{n} families";
        trash_files: count "fontLibrary.trashFiles" = "{n} file" | "{n} files";
        trash_note: "fontLibrary.trashNote" = "Some of these files also hold other families' fonts, which go with them.";
        trash_deactivates: count "fontLibrary.trashDeactivates" = "{n} active font will be deactivated first." | "{n} active fonts will be deactivated first.";
        trash_installed_stay: "fontLibrary.trashInstalledStay" = "Their system fonts and the font store's fonts stay where they are.";
        trash_elsewhere_stay: "fontLibrary.trashElsewhereStay" = "Their files in other folders stay where they are.";
        trash_none_here: "fontLibrary.trashNoneHere" = "None of these fonts has a file in this folder, so there is nothing to move.";
        trash_installed_here: count "fontLibrary.trashInstalledHere" = "{n} file stays where it is: it is installed in the system." | "{n} files stay where they are: they are installed in the system.";
        trash_stuck: count "fontLibrary.trashStuck" = "{n} file stays where it is: a font in it is also active from a file that stays." | "{n} files stay where they are: fonts in them are also active from files that stay.";
        trash_away: count "fontLibrary.trashAway" = "{n} file stays where it is: its folder can't be reached now." | "{n} files stay where they are: their folders can't be reached now.";
        trash_away_files: "fontLibrary.trashAwayFiles" = "Files that can't be reached";
        trash_moving: count "fontLibrary.trashMoving" = "{n} file is already being moved." | "{n} files are already being moved.";
        trash_by_folder: "fontLibrary.trashByFolder" = "Files that move, by folder:";
        /// `{folder}` the folder's path; `{files}` the number of files.
        trash_folder: template "fontLibrary.trashFolder" = "{folder}: {files}";
        /// `{reason}` why this window can't tell which fonts are active.
        trash_unknown: template "fontLibrary.trashUnknown" = "Nothing was moved, because the system may still be using these files. {reason}";
        /// `{reason}` why activation can't be changed now.
        trash_refused: template "fontLibrary.trashRefused" = "Some of these fonts are active and can't be deactivated now, so nothing was moved: {reason}";
        trash_done: count "fontLibrary.trashDone" = "Moved {n} file to the Trash." | "Moved {n} files to the Trash.";
        trash_done_windows: count "fontLibrary.trashDoneWindows" = "Moved {n} file to the Recycle Bin." | "Moved {n} files to the Recycle Bin.";
        trash_failed_title: "fontLibrary.trashFailedTitle" = "Some Files Were Not Moved";
        trash_failed: count "fontLibrary.trashFailed" = "{n} file stayed where it was:" | "{n} files stayed where they were:";
        /// `{file}` the file's path; `{reason}` why it was not moved.
        trash_failed_file: template "fontLibrary.trashFailedFile" = "{file}: {reason}";
        trash_still_active: "fontLibrary.trashStillActive" = "it is still active";
        trash_is_installed: "fontLibrary.trashIsInstalled" = "it is installed in the system";
        trash_changed: "fontLibrary.trashChanged" = "it has changed since you were asked";
        trash_broke_off: "fontLibrary.trashBrokeOff" = "the move ended early";
        trash_cant_tell: "fontLibrary.trashCantTell" = "FontCraft can't tell yet which fonts are active.";
        trash_no_worker: "fontLibrary.trashNoWorker" = "Font activation has stopped working. Start FontCraft again.";
        trash_left_off: count "fontLibrary.trashLeftOff" = "{n} font in these files was deactivated for the move and is still off." | "{n} fonts in these files were deactivated for the move and are still off.";
        // Task f-dupes: copies of a font in more than one file.
        copies_heading: "fontLibrary.copiesHeading" = "Copies";
        hidden_copies: "fontLibrary.hiddenCopies" = "Hidden copies";
        copy_active: "fontLibrary.copyActive" = "Active";
        copy_in_use: "fontLibrary.copyInUse" = "In use";
        copy_not_in_use: "fontLibrary.copyNotInUse" = "Not in use";
        copy_installed: "fontLibrary.copyInstalled" = "Installed";
        use_copy: "fontLibrary.useCopy" = "Use This Copy";
        hide_copy: "fontLibrary.hideCopy" = "Hide This Copy";
        show_copy: "fontLibrary.showCopy" = "Show";
        copy_gone: count "fontLibrary.copyGone" = "{n} font wasn't activated: its file is gone." | "{n} fonts weren't activated: their files are gone.";
        copy_elsewhere: count "fontLibrary.copyElsewhere" = "{n} font is active from another of its files: the one asked for couldn't be used." | "{n} fonts are active from another of their files: the ones asked for couldn't be used.";
        /// `{folder}` the folder the copy is in.
        copy_in: template "fontLibrary.copyIn" = "Copy in {folder}";
        /// `{folder}` the folder the hidden copy is in.
        hidden_copy_in: template "fontLibrary.hiddenCopyIn" = "Hidden copy in {folder}";
        // Task #100: why a family needs attention, as a word or two on its row and in full in the
        // row's tooltip.
        problem_damaged: "fontLibrary.problemDamaged" = "Damaged";
        problem_damaged_tip: count "fontLibrary.problemDamagedTip" = "{n} wanted style is held back: its font file is damaged." | "{n} wanted styles are held back: their font files are damaged.";
        problem_failed: "fontLibrary.problemFailed" = "Activation error";
        problem_failed_tip: count "fontLibrary.problemFailedTip" = "{n} style couldn't be activated or deactivated." | "{n} styles couldn't be activated or deactivated.";
        problem_conflict: "fontLibrary.problemConflict" = "Conflict";
        problem_conflict_tip: count "fontLibrary.problemConflictTip" = "{n} wanted style is held back: it would replace a font that comes with the system." | "{n} wanted styles are held back: they would replace fonts that come with the system.";
        problem_missing: "fontLibrary.problemMissing" = "File missing";
        problem_missing_tip: count "fontLibrary.problemMissingTip" = "{n} wanted style can't be activated: its file can't be reached. Reconnect its drive or folder, or deactivate it." | "{n} wanted styles can't be activated: their files can't be reached. Reconnect their drive or folder, or deactivate them.";
        problem_duplicates: "fontLibrary.problemDuplicates" = "Duplicates";
        problem_duplicates_tip: count "fontLibrary.problemDuplicatesTip" = "The same font is in {n} file of the library. Keep one copy and remove the others." | "The same font is in {n} files of the library. Keep one copy and remove the others.";
        // Task f-import: font files dropped on the window or picked with Import Fonts…, copied
        // into the standard folder.
        import_pick_title: "fontLibrary.importPickTitle" = "Import Fonts";
        import_filter: "fontLibrary.importFilter" = "Fonts";
        import_folder_title: "fontLibrary.importFolderTitle" = "Choose a Standard Font Folder";
        import_folder_question: "fontLibrary.importFolderQuestion" = "Where should imported fonts go?";
        import_folder_note: "fontLibrary.importFolderNote" = "Imported fonts are copied into the standard font folder. Choose one now and it becomes the standard folder; you can change it in Settings › Library.";
        import_choose_folder: "fontLibrary.importChooseFolder" = "Choose Folder…";
        import_clash_title: "fontLibrary.importClashTitle" = "Fonts Already in the Library";
        import_clash_text: count "fontLibrary.importClashText" = "{n} font you are importing is already in the library." | "{n} fonts you are importing are already in the library.";
        /// `{file}` the imported file's name, `{existing}` the path of the font already in the library.
        import_clash_line: template "fontLibrary.importClashLine" = "{file}: in the library at {existing}";
        import_clash_choice: "fontLibrary.importClashChoice" = "What to do with them";
        import_keep_both: "fontLibrary.importKeepBoth" = "Keep both: copy the new one with a number after its name";
        import_copy_here: "fontLibrary.importCopyHere" = "Copy it into this folder too";
        import_use_existing: "fontLibrary.importUseExisting" = "Use the font already in the library";
        import_replace: "fontLibrary.importReplace" = "Replace the file in the import folder";
        import_skip: "fontLibrary.importSkip" = "Skip them";
        import_go: "fontLibrary.importGo" = "Import";
        /// `{folder}` the standard folder's name.
        import_done: count "fontLibrary.importDone" = "Imported {n} font into {folder}." | "Imported {n} fonts into {folder}.";
        import_none: "fontLibrary.importNone" = "No fonts were imported.";
        import_skipped: count "fontLibrary.importSkipped" = "{n} font skipped." | "{n} fonts skipped.";
        import_existing: count "fontLibrary.importExisting" = "{n} font was already in the library." | "{n} fonts were already in the library.";
        import_unreadable: count "fontLibrary.importUnreadable" = "{n} file couldn't be read as a font." | "{n} files couldn't be read as fonts.";
        import_ignored: count "fontLibrary.importIgnored" = "{n} file isn't a font and was left out." | "{n} files aren't fonts and were left out.";
        /// `{file}` the file's name, `{error}` the system's message.
        import_failed: template "fontLibrary.importFailed" = "{file} couldn't be copied: {error}";
        // Settings › Import: where imported fonts go and what importing does.
        import_page: "fontLibrary.importPage" = "Import";
        /// `{folder}` the import folder's path.
        import_folder_missing: template "fontLibrary.importFolderMissing" = "The folder {folder} is missing, so nothing was imported.";
        import_where: template "fontLibrary.importWhere" = "Fonts you import or drop on the window are copied into your import folder ({folder}). Fonts dropped on a folder in the sidebar are copied into that folder. Folders you add with “Add Folder” stay where they are. You can choose another import folder in Settings › Library.";
        import_where_none: "fontLibrary.importWhereNoImportFolder" = "Fonts you import or drop on the window are copied into the import folder, which you can choose in Settings › Library. Fonts dropped on a folder in the sidebar are copied into that folder.";
        import_after: "fontLibrary.importAfter" = "After importing";
        import_activate: "fontLibrary.importActivate" = "Activate imported fonts";
        import_report: "fontLibrary.importReport" = "Show a report after importing";
        import_report_help: "fontLibrary.importReportHelp" = "Off, the report shows only when something went wrong.";
        import_new_collection: "fontLibrary.importNewCollection" = "Put imported fonts into a new collection (“Imported” with the date)";
        import_folders_group: "fontLibrary.importFoldersGroup" = "When importing folders";
        import_folders_in_place: "fontLibrary.importFoldersInPlace" = "Add the folder to the library where it is (nothing is copied)";
        import_folders_together: "fontLibrary.importFoldersTogether" = "Copy all its fonts into the import folder, together";
        import_folders_structure: "fontLibrary.importFoldersStructure" = "Copy its fonts into the import folder and keep its folder structure";
        import_clashes_group: "fontLibrary.importClashesGroup" = "Fonts already in the library";
        import_same_silent: "fontLibrary.importSameSilent" = "Don't ask if a font is already in the library from the same place";
        import_other_silent: "fontLibrary.importOtherSilent" = "Don't ask if a font is already in the library";
        import_read_again: "fontLibrary.importReadAgain" = "Read the font again (it may have changed)";
        import_duplicate: "fontLibrary.importDuplicate" = "Import the font as a duplicate";
        import_replace_setting: "fontLibrary.importReplaceSetting" = "Replace the font in the import folder with the new one";
        import_skip_font: "fontLibrary.importSkipFont" = "Skip the font";
        import_clashes_help: "fontLibrary.importClashesHelp" = "“From the same place” means the file you import is the very file the library already reads, such as a font in one of your library folders or in the import folder. “Already in the library” means the library has the same font in another file: the same content, or the same PostScript name and version.\nWhen FontCraft asks, the choice above is ready in the question. Replace only writes over files in the import folder; your own font files elsewhere are never changed.";
        /// `{date}` the day of the import, as year-month-day.
        import_collection_name: template "fontLibrary.importCollectionName" = "Imported {date}";
        import_same_text: count "fontLibrary.importSameText" = "{n} font you are importing is already in the library from the same place." | "{n} fonts you are importing are already in the library from the same place.";
        import_same_choice: "fontLibrary.importSameChoice" = "What to do with the fonts from the same place";
        // Task f-group: Settings › Library's grouping of styles, and the status bar's count of
        // styles while each style is its own entry.
        library_group_families: "fontLibrary.libraryGroupFamilies" = "Group styles into families";
        library_group_families_help: "fontLibrary.libraryGroupFamiliesHelp" = "Off lists each style on its own, named by family and style.";
        font_list_page: "fontLibrary.fontListPage" = "Font list";
        font_list_view: "fontLibrary.fontListView" = "View";
        font_list_alignment: "fontLibrary.fontListAlignment" = "Text alignment";
        font_list_size: "fontLibrary.fontListSize" = "Preview size";
        font_list_scrolling: "fontLibrary.fontListScrolling" = "Scrolling";
        font_list_scroll_speed: "fontLibrary.fontListScrollSpeed" = "Font list scroll speed";
        scroll_slow: "fontLibrary.scrollSlow" = "Slow";
        scroll_normal: "fontLibrary.scrollNormal" = "Normal";
        scroll_fast: "fontLibrary.scrollFast" = "Fast";
        font_list_defaults_help: "fontLibrary.fontListDefaultsHelp" = "The buttons over the font list change these too.";
        font_list_families: "fontLibrary.fontListFamilies" = "Families";
        font_list_missing: "fontLibrary.fontListMissing" = "Missing letters";
        mark_missing: "fontLibrary.markMissing" = "Mark letters a font doesn't have";
        mark_missing_help: "fontLibrary.markMissingHelp" = "When your sample text has letters a font lacks, they show as boxes in the theme's highlight colour, and the font's row says how many are missing. Off draws them in the interface font in the highlight colour, with no count.";
        font_list_system: "fontLibrary.fontListSystem" = "System fonts";
        font_list_folders: "fontLibrary.fontListFolders" = "Folders";
        folder_order: "fontLibrary.folderOrder" = "Folder order";
        folder_order_ascending: "fontLibrary.folderOrderAscending" = "A to Z";
        folder_order_descending: "fontLibrary.folderOrderDescending" = "Z to A";
        folder_order_help: "fontLibrary.folderOrderHelp" = "The order of the folders in the sidebar, by name. They follow the folders on your drive, so they can't be moved by hand.";
        font_list_sidebar: "fontLibrary.fontListSidebar" = "Sidebar";
        sidebar_show_collections: "fontLibrary.sidebarShowCollections" = "Show Collections";
        sidebar_show_smart_filters: "fontLibrary.sidebarShowSmartFilters" = "Show Smart Filters";
        sidebar_show_tags: "fontLibrary.sidebarShowTags" = "Show Tags";
        sidebar_sections_help: "fontLibrary.sidebarSectionsHelp" = "A hidden section keeps what is in it, and fonts can still be added to collections and tags from their menus. Making a new one yourself shows its section again.";
        font_list_details: "fontLibrary.fontListDetails" = "Details panel";
        details_auto_open: "fontLibrary.detailsAutoOpen" = "Open the details panel when a font is selected";
        details_auto_open_help: "fontLibrary.detailsAutoOpenHelp" = "Off, Show Details or a font's menu opens it.";
        // Settings › Duplicates: fonts in more than one file of the library's folders, and
        // deleting the copies the user ticks, for good.
        duplicates_page: "fontLibrary.duplicatesPage" = "Duplicates";
        about_page: "fontLibrary.aboutPage" = "About";
        about_version: template "fontLibrary.aboutVersion" = "Version {version}";
        about_updates: "fontLibrary.aboutUpdates" = "Updates";
        about_help: "fontLibrary.aboutHelp" = "Help";
        about_search_guide: "fontLibrary.aboutSearchGuide" = "How the search box works: leaving words out with -, picking among words with +, and filters such as in:, is:, style: and has:.";
        duplicates_intro: "fontLibrary.duplicatesIntro" = "Fonts that are in your library's folders more than once: the same font in several files, for example in two project folders. Tick the copies you want to delete. Fonts installed on this computer are not listed.";
        duplicates_fonts: count "fontLibrary.duplicatesFonts" = "{n} font" | "{n} fonts";
        duplicates_extra: count "fontLibrary.duplicatesExtra" = "{n} extra copy" | "{n} extra copies";
        /// `{fonts}` the count of fonts, `{copies}` the count of extra copies.
        duplicates_summary: template "fontLibrary.duplicatesSummary" = "{fonts} with {copies}";
        duplicates_tick_oldest: "fontLibrary.duplicatesTickOldest" = "Tick All but the Oldest Copy";
        duplicates_untick: "fontLibrary.duplicatesUntick" = "Untick All";
        duplicates_delete: count "fontLibrary.duplicatesDelete" = "Delete {n} Ticked File…" | "Delete {n} Ticked Files…";
        duplicates_none: "fontLibrary.duplicatesNone" = "No font is in your library's folders more than once.";
        duplicates_show: "fontLibrary.duplicatesShow" = "Show";
        /// `{file}` the copy's path.
        duplicates_show_named: template "fontLibrary.duplicatesShowNamed" = "Show {file} in its folder";
        /// `{date}` the day the file was last changed.
        duplicates_changed: template "fontLibrary.duplicatesChanged" = "changed {date}";
        /// `{fonts}` the names of the fonts.
        duplicates_keep_one: template "fontLibrary.duplicatesKeepOne" = "The ticked files hold the last copy of {fonts}. Untick one copy of each to keep it.";
        /// `{fonts}` the names of the fonts.
        duplicates_last_copy: template "fontLibrary.duplicatesLastCopy" = "Nothing was deleted: the ticked files hold the last copy of {fonts}.";
        /// `{reason}` why activation can't be changed.
        /// `{files}` the paths of the files.
        duplicates_not_library: template "fontLibrary.duplicatesNotLibrary" = "Nothing was deleted: these files are not fonts in your library's folders: {files}";
        duplicates_busy: "fontLibrary.duplicatesBusy" = "Nothing was deleted: the last deletion is still under way.";
        duplicates_refused: template "fontLibrary.duplicatesRefused" = "Nothing was deleted: active fonts in these files can't be deactivated now. {reason}";
        duplicates_deleted: count "fontLibrary.duplicatesDeleted" = "Deleted {n} file." | "Deleted {n} files.";
        /// Follows `duplicates_deleted` when some files stayed.
        duplicates_stayed: count "fontLibrary.duplicatesStayed" = "{n} file wasn't deleted." | "{n} files weren't deleted.";
        /// Heads the list of those files at the end of the page.
        duplicates_stayed_files: "fontLibrary.duplicatesStayedFiles" = "Files that weren't deleted";
        /// `{file}` the file's path, `{error}` the system's message or one of the reasons under it.
        duplicates_failed: template "fontLibrary.duplicatesFailed" = "{file} wasn't deleted: {error}";
        duplicates_gone: "fontLibrary.duplicatesGone" = "it is no longer there";
        duplicates_rewritten: "fontLibrary.duplicatesRewritten" = "it has changed since the library read it";
        duplicates_installed: "fontLibrary.duplicatesInstalled" = "it is installed on this computer";
        /// `{fonts}` the names of the fonts.
        duplicates_no_copy: template "fontLibrary.duplicatesNoCopy" = "it holds the last copy of {fonts}";
        /// `{fonts}` the fonts' names.
        duplicates_no_whole_copy: template "fontLibrary.duplicatesNoWholeCopy" = "no other whole copy of {fonts} stays: the others are damaged, can't be read, hold too many fonts to check, or are this same file under another path";
        /// Why a file stays whose fonts the library may not all list.
        duplicates_unlisted: "fontLibrary.duplicatesUnlisted" = "it may hold fonts that the library doesn't list, and no copy that stays is exactly the same file";
        /// Why a file stays when the copies that stay could not be read or compared with it; `error` is the system's.
        duplicates_unchecked: template "fontLibrary.duplicatesUnchecked" = "the copies that stay couldn't be checked: {error}";
        duplicates_unticked: "fontLibrary.duplicatesUnticked" = "it is no longer ticked";
        duplicates_confirm_title: "fontLibrary.duplicatesConfirmTitle" = "Delete Fonts";
        duplicates_confirm_question: count "fontLibrary.duplicatesConfirmQuestion" = "Delete {n} duplicate font file?" | "Delete {n} duplicate font files?";
        duplicates_confirm_from: count "fontLibrary.duplicatesConfirmFrom" = "From your folders: {n} file" | "From your folders: {n} files";
        duplicates_confirm_warning: "fontLibrary.duplicatesConfirmWarning" = "These files are deleted from your disk permanently. They don't go to the Trash, and this can't be undone.";
        duplicates_confirm_warning_windows: "fontLibrary.duplicatesConfirmWarningWindows" = "These files are deleted from your disk permanently. They don't go to the Recycle Bin, and this can't be undone.";
        duplicates_confirm_final: count "fontLibrary.duplicatesConfirmFinal" = "{n} file will be deleted permanently. Are you sure?" | "{n} files will be deleted permanently. Are you sure?";
        duplicates_confirm_yes: count "fontLibrary.duplicatesConfirmYes" = "Yes, Delete {n} File" | "Yes, Delete {n} Files";
        shown_styles: count "fontLibrary.shownStyles" = "{n} style" | "{n} styles";
        // Task f-caches: Fonts › Clean Font Caches….
        caches_title: "fontLibrary.cachesTitle" = "Clean Font Caches";
        caches_intro: "fontLibrary.cachesIntro" = "Apps keep their own lists of your fonts. When a font is missing from an app's font menu, shows twice or looks wrong, cleaning that app's font cache usually helps. The cache files go to the Trash, and your fonts stay as they are.";
        caches_intro_windows: "fontLibrary.cachesIntroWindows" = "Apps keep their own lists of your fonts. When a font is missing from an app's font menu, shows twice or looks wrong, cleaning that app's font cache usually helps. The cache files go to the Recycle Bin, and your fonts stay as they are.";
        caches_looking: "fontLibrary.cachesLooking" = "Looking for font caches…";
        caches_none: "fontLibrary.cachesNone" = "No app font caches were found on this computer.";
        caches_adobe: "fontLibrary.cachesAdobe" = "Adobe apps";
        caches_adobe_about: "fontLibrary.cachesAdobeAbout" = "The font lists of Photoshop, Illustrator, InDesign, Acrobat and other Adobe apps. Adobe Fonts stay as they are.";
        caches_office: "fontLibrary.cachesOffice" = "Microsoft Office";
        caches_office_about: "fontLibrary.cachesOfficeAbout" = "The font cache of Word, Excel, PowerPoint and Outlook, with the cloud fonts Office downloaded. Office downloads them again when they are used.";
        caches_quark: "fontLibrary.cachesQuark" = "QuarkXPress";
        caches_quark_about: "fontLibrary.cachesQuarkAbout" = "QuarkXPress's font cache.";
        caches_affinity: "fontLibrary.cachesAffinity" = "Affinity";
        caches_affinity_about: "fontLibrary.cachesAffinityAbout" = "Affinity's font caches. The fonts Affinity added and your font substitutions stay as they are.";
        caches_fontconfig: "fontLibrary.cachesFontconfig" = "Fontconfig cache";
        caches_fontconfig_about: "fontLibrary.cachesFontconfigAbout" = "The font cache most apps on this computer share for your user.";
        /// `{apps}` the names of the open programs.
        caches_quit: template "fontLibrary.cachesQuit" = "Quit {apps} first: an app that is open writes its cache again.";
        caches_admin_mac: "fontLibrary.cachesAdminMac" = "macOS font database";
        caches_admin_windows: "fontLibrary.cachesAdminWindows" = "Windows Font Cache service";
        caches_admin_linux: "fontLibrary.cachesAdminLinux" = "System fontconfig cache";
        caches_admin_note: "fontLibrary.cachesAdminNote" = "Needs administrator rights: not cleaned here.";
        caches_clean: "fontLibrary.cachesClean" = "Clean";
        caches_none_ticked: "fontLibrary.cachesNoneTicked" = "Tick the caches to clean.";
        /// `{apps}` the names of the apps whose caches moved.
        caches_done: template "fontLibrary.cachesDone" = "Moved the font caches of {apps} to the Trash.";
        caches_done_windows: template "fontLibrary.cachesDoneWindows" = "Moved the font caches of {apps} to the Recycle Bin.";
        caches_nothing: "fontLibrary.cachesNothing" = "No font caches were moved.";
        caches_rebuilt: "fontLibrary.cachesRebuilt" = "Each app builds its font list again the next time it starts.";
        // Task f-putback: Undo of a move to the trash.
        trash_undo: "fontLibrary.trashUndo" = "Undo";
        trash_undo_some: count "fontLibrary.trashUndoSome" = "Undo can put back {n} of them." | "Undo can put back {n} of them.";
        /// `{reason}` the system's message.
        trash_unsaved: template "fontLibrary.trashUnsaved" = "Undo for this move works only until the app closes: its record can't be saved ({reason}).";
        trash_put_back: count "fontLibrary.trashPutBack" = "Put back {n} file." | "Put back {n} files.";
        trash_undo_title: "fontLibrary.trashUndoTitle" = "Undo Move to Trash";
        trash_undo_failed: count "fontLibrary.trashUndoFailed" = "{n} file was not put back:" | "{n} files were not put back:";
        trash_undo_busy: "fontLibrary.trashUndoBusy" = "Another window of FontCraft is working on these files. Try again in a moment.";
        trash_undo_nothing: "fontLibrary.trashUndoNothing" = "There is nothing left to put back. Another window of FontCraft may have done it.";
        trash_no_data_folder: "fontLibrary.trashNoDataFolder" = "FontCraft has no data folder";
        trash_folder_away: "fontLibrary.trashFolderAway" = "its folder can't be reached now";
        trash_gone: "fontLibrary.trashGone" = "it is no longer in the Trash";
        trash_gone_windows: "fontLibrary.trashGoneWindows" = "it is no longer in the Recycle Bin";
        // Task f-samplebar2: the bar at the bottom of the window, with the status and the sample bar.
        bottom_bar: "fontLibrary.bottomBar" = "Bottom bar";
        resize_sample_bar: "fontLibrary.resizeSampleBar" = "Resize sample bar";
        // Task f-print: the Print dialog over a family's specimen or a style's glyphs, the sheets'
        // own words, and what a print or a save did.
        print_specimen_title: "fontLibrary.printSpecimenTitle" = "Print Specimen";
        print_glyphs_title: "fontLibrary.printGlyphsTitle" = "Print Glyphs";
        print_section: "fontLibrary.printSection" = "Sheet";
        print_styles: "fontLibrary.printStyles" = "Styles";
        print_this_style: "fontLibrary.printThisStyle" = "This style";
        print_every_style: "fontLibrary.printEveryStyle" = "Every style";
        print_paper: "fontLibrary.printPaper" = "Paper";
        print_a4: "fontLibrary.printA4" = "A4";
        print_letter: "fontLibrary.printLetter" = "Letter";
        print_pages: count "fontLibrary.printPages" = "{n} page" | "{n} pages";
        /// `{paper}` the paper's name, `{pages}` the page count ("3 pages").
        print_readout: template "fontLibrary.printReadout" = "{paper}, {pages}";
        print_laying_out: "fontLibrary.printLayingOut" = "Laying out the pages…";
        print_no_printers: "fontLibrary.printNoPrinters" = "No printers were found. Save as PDF still works.";
        print_save_title: "fontLibrary.printSaveTitle" = "Save as PDF";
        print_pdf_filter: "fontLibrary.printPdfFilter" = "PDF";
        print_button: "fontLibrary.printButton" = "Print…";
        /// `{pages}` the page count ("3 pages"), `{printer}` the printer's name.
        print_sent: template "fontLibrary.printSent" = "Sent {pages} to {printer}.";
        /// `{pages}` the page count ("3 pages"), `{file}` the PDF file's path.
        print_saved: template "fontLibrary.printSaved" = "Saved {pages} as {file}.";
        /// Follows what was sent or saved, and stands under the Print dialog's preview: `{families}` the
        /// compared families that are missing from it.
        print_left_out: template "fontLibrary.printLeftOut" = "Left out, as the font couldn't be read: {families}.";
        /// `{error}` the printing system's message.
        print_failed: template "fontLibrary.printFailed" = "Couldn't print: {error}";
        /// `{error}` the system's message.
        print_save_failed: template "fontLibrary.printSaveFailed" = "Couldn't save the PDF: {error}";
        /// `{style}` the style's name.
        print_font_failed: template "fontLibrary.printFontFailed" = "The font of {style} couldn't be read.";
        print_pdf_failed: "fontLibrary.printPdfFailed" = "The PDF couldn't be made.";
        /// A sheet's footer: `{n}` the page's number, `{count}` how many pages there are.
        print_page: template "fontLibrary.printPage" = "Page {n} of {count}";
        /// A waterfall line's size: `{size}` in points.
        print_points: template "fontLibrary.printPoints" = "{size} pt";
        print_designer: template "fontLibrary.printDesigner" = "Designer: {name}";
        print_foundry: template "fontLibrary.printFoundry" = "Foundry: {name}";
        print_version: template "fontLibrary.printVersion" = "Version {version}";
        print_paragraph: "fontLibrary.printParagraph" = "Paragraph";
        print_characters: "fontLibrary.printCharacters" = "Characters";
        // The Glyphs tab's print row and the glyph sheet's own words.
        glyphs_print_at: "fontLibrary.glyphsPrintAt" = "Print all glyphs at";
        glyphs_save_pdf: "fontLibrary.glyphsSavePdf" = "Save as PDF…";
        glyphs_all_blocks: "fontLibrary.glyphsAllBlocks" = "All blocks";
        glyphs_block: "fontLibrary.glyphsBlock" = "Block";
        /// `{shown}` how many glyphs the grid shows, `{n}` how many the style has.
        glyphs_displaying: count "fontLibrary.glyphsDisplaying" = "Displaying {shown} of {n} glyph" | "Displaying {shown} of {n} glyphs";
        /// `{name}` the name the font gives the glyph.
        glyphs_card_font_name: template "fontLibrary.glyphsCardFontName" = "Glyph name in the font: {name}";
        /// `{at}` the selected character's place among those shown, `{total}` how many show.
        glyphs_card_place: template "fontLibrary.glyphsCardPlace" = "{at} of {total} characters";
        /// `{at}` the selected glyph's place among those shown, `{total}` how many show.
        glyphs_card_place_glyphs: template "fontLibrary.glyphsCardPlaceGlyphs" = "{at} of {total} glyphs";
        print_glyph_overview: "fontLibrary.printGlyphOverview" = "Glyph overview";
        /// `{name}` the family and style.
        print_glyphs_footer: template "fontLibrary.printGlyphsFooter" = "{name} · glyphs";
        /// `{n}` the page's number, `{count}` how many pages there are.
        print_page_short: template "fontLibrary.printPageShort" = "{n} / {count}";
        /// The heading of the characters outside the blocks the glyph sheet names.
        print_other_block: "fontLibrary.printOtherBlock" = "Other";
        // The Print tab: a one-page sheet of a style, its choices, and the sheet's own words.
        details_print_tab: "fontLibrary.detailsPrintTab" = "Print";
        print_sheet_intro: "fontLibrary.printSheetIntro" = "One page of this style, black on white. Every size is printed at exactly that size.";
        print_sheet_heading: "fontLibrary.printSheetHeading" = "Font specimen";
        print_sheet_title: "fontLibrary.printSheetTitle" = "Print Sheet";
        // The printed comparison: every member on one page.
        print_compare_heading: "fontLibrary.printCompareHeading" = "Font comparison";
        print_compare_title: "fontLibrary.printCompareTitle" = "Print Comparison";
        /// `{families}` the members' family names, joined.
        print_compare_name: template "fontLibrary.printCompareName" = "Comparison of {families}";
        print_waterfall: "fontLibrary.printWaterfall" = "Waterfall";
        print_waterfall_on: "fontLibrary.printWaterfallOn" = "Waterfall of sizes";
        print_waterfall_lines: "fontLibrary.printWaterfallLines" = "Waterfall lines";
        print_waterfall_name: "fontLibrary.printWaterfallName" = "Font name and size";
        print_waterfall_sample: "fontLibrary.printWaterfallSample" = "Sample text";
        print_sizes: "fontLibrary.printSizes" = "Sizes (pt)";
        print_sizes_reset: "fontLibrary.printSizesReset" = "Reset";
        print_sample_text: "fontLibrary.printSampleText" = "Sample text";
        print_sample_at: "fontLibrary.printSampleAt" = "The sample text at";
        print_characters_on: "fontLibrary.printCharactersOn" = "Characters: A–Z, a–z, 0–9 and punctuation";
        print_running_text: "fontLibrary.printRunningText" = "Running text";
        print_running_on: "fontLibrary.printRunningOn" = "Lorem ipsum";
        print_running_paragraphs: "fontLibrary.printRunningParagraphs" = "Paragraphs";
        /// `{n}` how many paragraphs of running text.
        print_paragraphs: count "fontLibrary.printParagraphs" = "{n} paragraph" | "{n} paragraphs";
        print_running_at: "fontLibrary.printRunningAt" = "at";
        print_running_size: "fontLibrary.printRunningSize" = "Running text size";
        print_running_note: "fontLibrary.printRunningNote" = "Next to the small sizes, as much as the page holds.";
        print_sheet_save_pdf: "fontLibrary.printSheetSavePdf" = "Save as PDF…";
        print_sheet_defaults: "fontLibrary.printSheetDefaults" = "Defaults";
        // sidedots: the activation dot of a sidebar row that stands for a group of fonts.
        sidebar_activate_all: "fontLibrary.sidebarActivateAll" = "Activate All";
        sidebar_deactivate_all: "fontLibrary.sidebarDeactivateAll" = "Deactivate All";
    }
}

impl LibraryWords {
    /// The display name of `category`.
    pub fn category_name(&self, category: Category) -> &Label {
        match category {
            Category::Sans => &self.category_sans,
            Category::Serif => &self.category_serif,
            Category::Slab => &self.category_slab,
            Category::Mono => &self.category_mono,
            Category::ScriptHandwriting => &self.category_script,
            Category::Display => &self.category_display,
            Category::Symbols => &self.category_symbols,
            Category::Maths => &self.category_maths,
            Category::Emoji => &self.category_emoji,
            Category::Other => &self.category_other,
        }
    }

    /// The display name of the ISO 15924 script `code` as a family's main script: the CJK scripts
    /// a main script is told by name their language (Hiragana Japanese, Han Chinese, Hangul
    /// Korean); an empty code is no main script.
    pub fn main_script_name(&self, code: &str) -> Label {
        match code {
            "" => self.no_main_script.clone(),
            "Hira" => self.main_japanese.clone(),
            "Hani" => self.main_chinese.clone(),
            "Hang" => self.main_korean.clone(),
            _ => self.script_name(code),
        }
    }

    /// The Samples menu's name of the right-to-left text `preset`.
    pub fn right_to_left_name(&self, preset: RightToLeft) -> Label {
        match preset {
            RightToLeft::Arabic => self.script_arab.clone(),
            RightToLeft::Persian => self.language_persian.clone(),
            RightToLeft::Urdu => self.language_urdu.clone(),
            RightToLeft::Hebrew => self.script_hebr.clone(),
            RightToLeft::ArabicLatin => self.arabic_latin.clone(),
        }
    }

    /// The display name of the ISO 15924 script `code`; a code without a name shows as itself.
    pub fn script_name(&self, code: &str) -> Label {
        let name = match code {
            "Latn" => &self.script_latn,
            "Grek" => &self.script_grek,
            "Cyrl" => &self.script_cyrl,
            "Armn" => &self.script_armn,
            "Geor" => &self.script_geor,
            "Hebr" => &self.script_hebr,
            "Arab" => &self.script_arab,
            "Deva" => &self.script_deva,
            "Beng" => &self.script_beng,
            "Guru" => &self.script_guru,
            "Gujr" => &self.script_gujr,
            "Orya" => &self.script_orya,
            "Taml" => &self.script_taml,
            "Telu" => &self.script_telu,
            "Knda" => &self.script_knda,
            "Mlym" => &self.script_mlym,
            "Thai" => &self.script_thai,
            "Laoo" => &self.script_laoo,
            "Tibt" => &self.script_tibt,
            "Mymr" => &self.script_mymr,
            "Khmr" => &self.script_khmr,
            "Sinh" => &self.script_sinh,
            "Ethi" => &self.script_ethi,
            "Hang" => &self.script_hang,
            "Hira" => &self.script_hira,
            "Kana" => &self.script_kana,
            "Hani" => &self.script_hani,
            "Zsym" => &self.script_zsym,
            "Zmth" => &self.script_zmth,
            "Zsye" => &self.script_zsye,
            _ => return Label::from(code.to_owned()),
        };
        name.clone()
    }
}
