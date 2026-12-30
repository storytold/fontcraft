//! The tabs and search, the filters and the list of family cards.

pub(crate) mod cards;

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use craft::behavior::{ColumnWidth, DisplayOrder, Flow, ItemSource, Metrics, Proposal, Selection, SelectionChange, SpanLayout};
use craft::egui::{Id, Pos2, Rect, Response, Ui, Vec2};
use craft::host::Host;
use craft::i18n::{Folder, Format};
use craft::theme::variant::{Emphasis, Tone};
use craft::ui::buttons::{Button, Link};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{
    Access, Bind, Collection, CollectionEvent, CollectionProps, CollectionResponse, Common, Component, ContainerProps, Cx, Entry, Gap, ItemOutput,
    MeasureCx, Name, NoValue, Outcome, PartsCx, Props as _, Role, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, clicked,
};
use craft::ui::display::{Badge, Progress, Shade, Spinner, Text};

use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::primitives::TextRun;
use craft::ui::runtime::commands::{self, FireSource};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::sections::{HeaderStrength, Section};
use craft::ui::style::{ComponentStyle, Ink, RuleKind, Stateful, StyleCx, TextLook, TypeRole, Variant};
use craft::ui::tabs::{DialogTabLook, Tab as TabItem, TabStrip};
use craft::ui::text::TextField;

use crate::filter_rows::radio_column;
use crate::library::commands::LibraryCommand;
use crate::library::filters::{Choice, chosen_shared, shared_sections};
use crate::library::toolbar::chip_bar;
use crate::remote::app::{
    Detail, FontsPanel, FontsPanelWords, Origin, Pending, ShowFilter, Tab, category_label, family_key, regular, source_name, style_count,
};
use crate::remote::clash::store_owner;
use crate::remote::faces::Owner;
use crate::remote::facets::{MEASURES, script_set};
use crate::remote::jobs::Kind;
use crate::remote::samples;
use crate::remote::specimen::{FontSample, HeldFace};
use crate::remote::subsets::{Row as SubsetRow, Subsets};
use crate::words::LibraryWords;
use craft::font_manager::index::{Family, Index, source_label};
use craft::font_manager::{FaceInfo, Source};
use craft_font_library::Coverage;

/// The most source problems the panel spells out.
const SOURCE_NOTICES: usize = 4;
/// How often a pass is asked for while the installed fonts are being read.
pub(crate) const SCAN_POLL_SECONDS: f64 = 0.1;

pub use cards::{CardData, CardEvent, CardKeys, CardState, FamilyCard, FamilyCards};

craft::ui::words! {
    /// The words of the panel's tabs, filters, notes and family cards.
    pub struct FontsBrowseWords {
        tabs: "fontsBrowse.tabs" = "Fonts";
        tab_browse: "fontsBrowse.tabBrowse" = "Browse";
        tab_installed: "fontsBrowse.tabInstalled" = "Installed";
        search: "fontsBrowse.search" = "Search";
        search_catalogue: "fontsBrowse.searchCatalogue" = "Search fonts by name";
        search_installed: "fontsBrowse.searchInstalled" = "Search installed fonts";
        filters: "fontsBrowse.filters" = "Filters";
        downloads: "fontsBrowse.downloads" = "Downloads";
        allow_downloads: "fontsBrowse.allowDownloads" = "Allow downloads";
        downloads_hint: "fontsBrowse.downloadsHint" = "From each font's source, only when you install or preview a font.";
        system_fonts: "fontsBrowse.systemFonts" = "System fonts";
        craft_apps_only: "fontsBrowse.craftAppsOnly" = "Keep fonts in Craft apps only";
        craft_apps_only_hint: "fontsBrowse.craftAppsOnlyHint" = "Off: Install also copies fonts to your system's fonts folder, for all apps. Fonts already installed keep their own setting.";
        /// The filter by one language a font supports, such as Polish, below the library's filter by writing system.
        supports: "fontsBrowse.supports" = "Supported language";
        any_language: "fontsBrowse.anyLanguage" = "Any language";
        look_note: "fontsBrowse.lookNote" = "X-height and contrast can be compared once a font is installed.";
        /// After the count of families, with "Only fonts with every character": how many of them may still lack one.
        not_checked: template "fontsBrowse.notChecked" = "{n} not checked yet";
        source: "fontsBrowse.source" = "Source";
        all_sources: "fontsBrowse.allSources" = "All sources";

        all_fonts: "fontsBrowse.allFonts" = "All fonts";
        installed: "fontsBrowse.installed" = "Installed";
        /// `{source}`: a collection of fonts ("Google Fonts"), which a family of the same name was installed from.
        installed_from: template "fontsBrowse.installedFrom" = "Installed from {source}";
        not_installed: "fontsBrowse.notInstalled" = "Not installed";

        installed_note: "fontsBrowse.installedNote" = "Every Craft app uses the fonts in the font store. System fonts are added and removed with your system's own font tools.";

        downloads_off: "fontsBrowse.downloadsOff" = "Downloads are off";
        installs_off_text: "fontsBrowse.installsOffText" = "Nothing is installed until you allow downloads.";
        previews_unavailable: "fontsBrowse.previewsUnavailable" = "Font previews are unavailable";
        previews_unreachable: template "fontsBrowse.previewsUnreachable" = "Can't reach the preview server {server}: {error}. Check the address in Settings → Advanced.";
        downloads_off_text: "fontsBrowse.downloadsOffText" = "Fonts that aren't installed show a sample once you preview them. Nothing is downloaded until you allow it.";
        cards: "fontsBrowse.cards" = "Families";
        no_match: "fontsBrowse.noMatch" = "No fonts match";
        no_match_hint: "fontsBrowse.noMatchHint" = "Try another name, or fewer filters.";
        clear_search: "fontsBrowse.clearSearch" = "Clear search and filters";
        indexes_unreadable: template "fontsBrowse.indexesUnreadable" = "The font indexes can't be read: {error}";
        sources_failed: count "fontsBrowse.sourcesFailed" = "{n} font source couldn't be loaded" | "{n} font sources couldn't be loaded";
        source_error: template "fontsBrowse.sourceError" = "{source}: {error}";
        try_again: "fontsBrowse.tryAgain" = "Try again";
        looking: "fontsBrowse.looking" = "Looking for installed fonts…";
        no_installed: "fontsBrowse.noInstalled" = "No installed fonts match";
        installed_empty: "fontsBrowse.installedEmpty" = "Fonts you install from Browse go here, for every Craft app.";
        try_name: "fontsBrowse.tryName" = "Try another name.";
        installing: "fontsBrowse.installing" = "Installing";
        replacing: "fontsBrowse.replacing" = "Replacing";
        removing: "fontsBrowse.removing" = "Removing";
        downloading: "fontsBrowse.downloading" = "Downloading";
        updating_system_fonts: "fontsBrowse.updatingSystemFonts" = "Updating system fonts";
        progress: template "fontsBrowse.progress" = "{what} {percent} %";
        working: template "fontsBrowse.working" = "{what}…";
        retry: "fontsBrowse.retry" = "Retry";
        failed_install: "fontsBrowse.failedInstall" = "Couldn't install";
        failed_replace: "fontsBrowse.failedReplace" = "Couldn't replace";
        failed_remove: "fontsBrowse.failedRemove" = "Couldn't remove";
        failed_download: "fontsBrowse.failedDownload" = "Couldn't download";
        failed_system_fonts: "fontsBrowse.failedSystemFonts" = "Couldn't update system fonts";
        install: "fontsBrowse.install" = "Install";
        install_family: template "fontsBrowse.installFamily" = "Install {family}";
        install_options: "fontsBrowse.installOptions" = "More install options";
        install_all_apps: "fontsBrowse.installAllApps" = "Install for all apps";
        install_craft_apps: "fontsBrowse.installCraftApps" = "Install for Craft apps only";
        preview: "fontsBrowse.preview" = "Preview";
        preview_family: template "fontsBrowse.previewFamily" = "Preview {family}";
        remove: "fontsBrowse.remove" = "Remove";
        remove_family: template "fontsBrowse.removeFamily" = "Remove {family}";
        not_curated: "fontsBrowse.notCurated" = "Not curated";
        not_curated_tip: "fontsBrowse.notCuratedTip" = "This family comes from a source you added. Craft doesn't review it.";
        card_sample: "fontsBrowse.cardSample" = "Sample";
    }
}

/// The id of the catalogue's list of families. It is fixed, so the list can take the keyboard focus from the chip that
/// goes with the last filter.
fn cards_id() -> Id {
    Id::unique("fonts-catalogue-cards")
}

/// The tabs in display order.
struct Tabs;

const TABS: [Tab; 2] = [Tab::Catalogue, Tab::Installed];

impl DisplayOrder<Tab> for Tabs {
    fn len(&self) -> usize {
        TABS.len()
    }

    fn key(&self, at: usize) -> Tab {
        TABS[at]
    }
}

impl ItemSource<Tab> for Tabs {}

/// One choice that narrows the catalogue, which its chip above the cards takes out.
#[derive(Debug)]
enum Chosen {
    Source,
    /// The install state.
    Show,
    /// A choice shared with the library's filters.
    Shared(Choice),
    /// The supported language.
    Supports,
}

/// The words and number format a pass builds cards from.
pub(crate) struct Texts<'a> {
    pub panel: &'a FontsPanelWords,
    pub browse: &'a FontsBrowseWords,
    /// The words of the filters shared with the library, and of what a font lacks.
    pub library: &'a LibraryWords,
    pub format: &'a Format,
}

impl Texts<'_> {
    fn styles(&self, n: usize) -> String {
        self.panel.styles.text(n as u64, &self.format.integer(n as u64))
    }

    fn families(&self, n: usize) -> String {
        self.panel.families.text(n as u64, &self.format.integer(n as u64))
    }
}

/// The tabs' share of the top bar beside the search field.
const TABS_SHARE: f32 = 2.0;
/// The search field's share of the top bar beside the tabs.
const SEARCH_SHARE: f32 = 1.0;
const TOP_BAR: [ColumnWidth; 2] = [ColumnWidth::fill(TABS_SHARE), ColumnWidth::fill(SEARCH_SHARE)];

impl FontsPanel {
    pub(crate) fn top_bar(&mut self, ui: &mut Ui, browse: &FontsBrowseWords, format: &Format, search: Id) {
        Grid::new(&TOP_BAR).fill_width().show(ui, |ui, _| {
            let counts = [self.catalogue.as_ref().map_or(0, |c| c.index.families().len()), self.installed.len()];
            let out = TabStrip::new(browse.tabs.clone()).kind(Env::of(ui).get::<DialogTabLook>().kind()).shown(self.tab).show_items(
                ui,
                &Tabs,
                &mut |tab, _| {
                    let (label, count) = match tab {
                        Tab::Catalogue => (&browse.tab_browse, counts[0]),
                        Tab::Installed => (&browse.tab_installed, counts[1]),
                    };
                    TabItem::new(label.clone()).detail(Label::from(format.integer(count as u64)))
                },
            );
            for event in out.response.events {
                if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                    && let Some(tab) = keys.into_iter().last()
                {
                    self.set_tab(tab);
                }
            }
            let (text, hint) = match self.tab {
                Tab::Catalogue => (&mut self.query.text, &browse.search_catalogue),
                Tab::Installed => (&mut self.installed_text, &browse.search_installed),
            };
            // A host with its own search field searches the panel from it.
            if !self.host_search {
                TextField::search(browse.search.clone(), Bind::bound(text)).placeholder(hint.clone()).id(search).show(ui);
            }
        });
    }

    pub(crate) fn filters(&mut self, ui: &mut Ui, texts: &Texts<'_>) {
        let browse = texts.browse;
        // Padded, headed and with overlined sections, as the library's filter column is.
        crate::scrolls::padded(ui, Stack::new().fill().label(browse.filters.clone()), Gap::Row, |ui| {
            Row::new().show(ui, |ui, _| {
                Text::new(browse.filters.clone()).role(TypeRole::BodyStrong).show(ui);
                let clear = || Link::new(texts.library.clear_all_filters.clone()).enabled(!self.chosen(texts).is_empty());
                if self.tab == Tab::Catalogue && clicked(&clear().show(ui)) {
                    self.clear_filters();
                }
            });
            match self.tab {
                Tab::Catalogue => self.catalogue_filters(ui, texts),
                Tab::Installed => self.installed_filters(ui, texts),
            }
            if self.downloads_switch {
                Section::fixed(browse.downloads.clone()).strength(HeaderStrength::Overline).id_salt("downloads").show(ui, |ui, _| {
                    let mut allowed = self.allowed();
                    let before = allowed;
                    Checkbox::new(Bind::bound(&mut allowed)).label(browse.allow_downloads.clone()).show(ui);
                    if allowed != before {
                        let _ = self.set_downloads_allowed(allowed);
                    }
                    Text::new(browse.downloads_hint.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                });
            }
            if self.installer.available_to_all_supported() {
                Section::fixed(browse.system_fonts.clone()).strength(HeaderStrength::Overline).id_salt("system-fonts").show(ui, |ui, _| {
                    let mut on = self.craft_apps_only;
                    Checkbox::new(Bind::bound(&mut on)).label(browse.craft_apps_only.clone()).show(ui);
                    if on != self.craft_apps_only {
                        self.set_craft_apps_only(on);
                    }
                    Text::new(browse.craft_apps_only_hint.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                });
            }
        });
    }

    /// The library's filter column for the online fonts: where they come from and whether they are installed, the
    /// sections the two share, and the languages the index knows.
    fn catalogue_filters(&mut self, ui: &mut Ui, texts: &Texts<'_>) {
        let (browse, library) = (texts.browse, texts.library);
        let Ok(c) = &self.catalogue else { return };
        let index = Arc::clone(&c.index);
        let languages: Vec<usize> = c.search.languages().to_vec();

        if index.sources().len() > 1 {
            let mut entries = vec![Entry::new(None, browse.all_sources.clone())];
            entries.extend(index.sources().iter().map(|s| Entry::new(Some(s.id.clone()), s.name.clone())));
            Section::fixed(browse.source.clone()).strength(HeaderStrength::Overline).id_salt("source").show(ui, |ui, _| {
                Select::new(browse.source.clone(), Bind::bound(&mut self.source), &entries).show(ui);
            });
        }

        let rows = [
            (ShowFilter::All, browse.all_fonts.clone(), u64::from(self.show_counts[0])),
            (ShowFilter::Installed, browse.installed.clone(), u64::from(self.show_counts[1])),
            (ShowFilter::NotInstalled, browse.not_installed.clone(), u64::from(self.show_counts[2])),
        ];
        Section::fixed(library.status_filter.clone()).strength(HeaderStrength::Overline).id_salt("show").show(ui, |ui, _| {
            radio_column(ui, library.status_filter.clone(), texts.format, &mut self.show, &rows);
        });

        shared_sections(ui, texts.format, &mut self.view.filters, &self.counts, &MEASURES, library);
        Text::new(browse.look_note.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);

        let mut entries = vec![Entry::new(None, browse.any_language.clone())];
        entries.extend(languages.iter().filter_map(|&i| {
            let l = index.languages().get(i)?;
            let label = match l.autonym.as_deref() {
                Some(autonym) if autonym != l.name => format!("{} · {autonym}", l.name),
                _ => l.name.clone(),
            };
            Some(Entry::new(Some(i), label))
        }));
        Section::fixed(browse.supports.clone()).strength(HeaderStrength::Overline).id_salt("supports").show(ui, |ui, _| {
            Select::new(browse.supports.clone(), Bind::bound(&mut self.query.language), &entries).searchable().sizing(Sizing::FillWidth).show(ui);
        });
    }

    /// The choices that narrow the catalogue, each with its name, in the column's order.
    fn chosen(&self, texts: &Texts<'_>) -> Vec<(Chosen, Label)> {
        let index = self.index();
        let mut chosen = Vec::new();
        if let Some(id) = &self.source {
            let name = index.as_ref().and_then(|index| index.source(id)).map_or_else(|| id.clone(), |source| source.name.clone());
            chosen.push((Chosen::Source, Label::from(name)));
        }
        match self.show {
            ShowFilter::All => {}
            ShowFilter::Installed => chosen.push((Chosen::Show, texts.browse.installed.clone())),
            ShowFilter::NotInstalled => chosen.push((Chosen::Show, texts.browse.not_installed.clone())),
        }
        let shared = chosen_shared(&self.view.filters, &MEASURES, texts.library);
        chosen.extend(shared.into_iter().map(|(choice, name)| (Chosen::Shared(choice), name)));
        if let Some(language) = self.query.language {
            let name = index.as_ref().and_then(|index| index.languages().get(language)).map(|language| language.name.clone());
            chosen.push((Chosen::Supports, Label::from(name.unwrap_or_default())));
        }
        chosen
    }

    /// Takes `choice` out of the filters.
    fn take_out(&mut self, choice: &Chosen) {
        match choice {
            Chosen::Source => self.source = None,
            Chosen::Show => self.show = ShowFilter::All,
            Chosen::Shared(choice) => choice.remove(&mut self.view.filters),
            Chosen::Supports => self.query.language = None,
        }
    }

    /// Clears the filters the catalogue is narrowed by. What the library alone filters by stays.
    pub(crate) fn clear_filters(&mut self) {
        self.source = None;
        self.show = ShowFilter::All;
        self.query.language = None;
        let filters = &mut self.view.filters;
        filters.categories.clear();
        filters.language.clear();
        filters.every_char = false;
        filters.properties.clear();
        filters.looks.retain(|range| !MEASURES.contains(&range.measure));
    }

    /// Whether a filter narrows the catalogue that [`FontsPanel::clear_filters`] takes out.
    pub(crate) fn narrowed(&self) -> bool {
        let filters = &self.view.filters;
        self.source.is_some()
            || self.show != ShowFilter::All
            || self.query.language.is_some()
            || !filters.categories().is_empty()
            || !filters.language.trim().is_empty()
            || filters.every_char
            || !filters.properties.is_empty()
            || filters.looks.iter().any(|range| MEASURES.contains(&range.measure) && range.narrows())
    }

    /// The chips of the filters set, as over the library's families; nothing while none is. Focus moves to the families
    /// when the row goes, or to the search field `search` while there are none to show.
    fn filter_chips(&mut self, ui: &mut Ui, texts: &Texts<'_>, search: Id) {
        let chosen = self.chosen(texts);
        if chosen.is_empty() {
            return;
        }
        let chips = chip_bar(ui, &chosen, texts.library);
        if let Some((choice, _)) = chips.removed.and_then(|at| chosen.get(at)) {
            self.take_out(choice);
        }
        if chips.clear {
            self.clear_filters();
        }
        if (chips.removed.is_some() || chips.clear) && self.chosen(texts).is_empty() {
            let field = if self.host_search { crate::library::topbar::search_id() } else { search };
            let target = if self.results.is_empty() { field } else { cards_id() };
            focus::request(ui.ctx(), FocusTarget::Id(target));
        }
    }

    fn installed_filters(&mut self, ui: &mut Ui, texts: &Texts<'_>) {
        let browse = texts.browse;
        let store = self.installed.iter().filter(|f| f.source == Source::Store).count();
        let rows = [
            (Origin::All, browse.all_sources.clone(), self.installed.len() as u64),
            (Origin::Store, texts.panel.font_store.clone(), store as u64),
            (Origin::System, texts.panel.system.clone(), (self.installed.len() - store) as u64),
        ];
        Section::fixed(browse.source.clone()).strength(HeaderStrength::Overline).id_salt("origin").show(ui, |ui, _| {
            radio_column(ui, browse.source.clone(), texts.format, &mut self.origin, &rows);
            Text::new(browse.installed_note.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        });
    }

    /// The filters set, the notices and the cards; the positions of the catalogue cards on screen, or `None` while it shows
    /// none.
    pub(crate) fn main(&mut self, ui: &mut Ui, texts: &Texts<'_>, folder: &Folder, host: Option<&Arc<Host>>, search: Id) -> Option<Range<usize>> {
        let shown = Stack::new().fill().show(ui, |ui, _| {
            if self.tab == Tab::Catalogue {
                self.filter_chips(ui, texts, search);
            }
            self.subsets.typed(format!("{:?}\n{}\n{}", self.query.language, self.view.rtl, self.view.sample));
            if let Some(problem) = &self.notice {
                Notice::new(Tone::Bad, Label::from(problem.text(texts.panel))).show(ui);
            }
            if let Some((server, error)) = self.subsets.unreachable() {
                let text = texts.browse.previews_unreachable.fill(&[("server", server), ("error", error)]);
                Notice::new(Tone::Warn, Label::from(text)).id_salt("previews").title(texts.browse.previews_unavailable.clone()).show(ui);
            }
            match self.tab {
                Tab::Catalogue => {
                    self.download_note(ui, texts.browse);
                    self.catalogue_list(ui, texts, host)
                }
                Tab::Installed => {
                    self.installed_list(ui, texts, folder, host);
                    None
                }
            }
        });
        shown.inner.flatten()
    }

    fn download_note(&mut self, ui: &mut Ui, browse: &FontsBrowseWords) {
        if self.allowed() || self.settings.hide_download_note {
            return;
        }
        // With a preview service, samples show without asking: the note is about installs only.
        let text = if self.subsets.available() { &browse.installs_off_text } else { &browse.downloads_off_text };
        let out = Notice::new(Tone::Info, text.clone())
            .title(browse.downloads_off.clone())
            .action(NoticeAction::new(browse.allow_downloads.clone()))
            .dismiss()
            .show(ui);
        if out.action == Some(0) {
            let _ = self.set_downloads_allowed(true);
        }
        if out.dismissed {
            self.settings.hide_download_note = true;
        }
    }

    fn catalogue_list(&mut self, ui: &mut Ui, texts: &Texts<'_>, host: Option<&Arc<Host>>) -> Option<Range<usize>> {
        let browse = texts.browse;
        let index = match &self.catalogue {
            Ok(c) => Arc::clone(&c.index),
            Err(error) => {
                Notice::new(Tone::Bad, Label::from(browse.indexes_unreadable.fill(&[("error", error.as_str())]))).show(ui);
                return None;
            }
        };
        self.source_problems(ui, texts, &index, host);
        let mut count = texts.families(self.results.len());
        let unchecked = self.unchecked();
        if unchecked > 0 {
            // A font shows what it lacks once its preview is here, so the ones out of view may still leave the list.
            count = [count, browse.not_checked.fill(&[("n", &texts.format.integer(unchecked as u64))])].join(" · ");
        }
        Text::new(Label::from(count)).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
        if self.results.is_empty() {
            self.empty(ui, browse, &browse.no_match, &browse.no_match_hint, true);
            return None;
        }
        let results = self.results.clone();
        let shown = {
            let me = &*self;
            let keys = CardKeys::new(&results, |i| index.families().get(i).map(|f| f.family.as_str()));
            FamilyCards::new(browse.cards.clone())
                .id(cards_id())
                .show_items(ui, &keys, &mut |key, _| FamilyCard::new(me.catalogue_card(&index, *key, texts)))
        };
        for event in shown.events {
            match event {
                CollectionEvent::Activate(i) => self.detail = Some(Detail::Family(i)),
                CollectionEvent::Item(i, CardEvent::Install(share)) => self.ask(host, Pending::Install(i, share)),
                CollectionEvent::Item(i, CardEvent::Preview) => self.ask(host, Pending::Preview(i)),
                CollectionEvent::Item(i, CardEvent::Retry) => {
                    let retry = index
                        .families()
                        .get(i)
                        .and_then(|f| self.failed.get(&family_key(&f.source, &f.family)))
                        .and_then(|failure| failure.retry.clone());
                    if let Some(retry) = retry {
                        self.ask(host, retry);
                    }
                }
                _ => {}
            }
        }
        Some(shown.visible)
    }

    /// Asks the preview service for the subsets of the catalogue cards on screen, at the positions `visible` of the
    /// results, and round them; cancels what the list asked for when it shows no card. Returns whether a family that
    /// "Only fonts with every character" keeps in the list is now known to lack one.
    pub(crate) fn request_subsets(&mut self, visible: Option<Range<usize>>) -> bool {
        let Some((visible, index)) = visible.zip(self.index()) else {
            self.subsets.cancel_all();
            return false;
        };
        let window = Subsets::window(&visible, self.results.len());
        let rows: Vec<Option<SubsetRow<'_>>> = window
            .clone()
            .map(|n| {
                let i = *self.results.get(n)?;
                self.subset_row(&index, i).or_else(|| self.judged_row(&index, i))
            })
            .collect();
        let every_char = self.view.filters.every_char;
        self.subsets.request(&index, window.start, &rows, visible, every_char);
        let looked = window
            .clone()
            .filter_map(|n| self.results.get(n).copied())
            .filter(|&i| !self.looked_at(i))
            .filter_map(|i| Some((i, self.missing(&*self.covers(&index, i)?))))
            .collect();
        self.note_fit(looked) && every_char
    }

    /// The family at `i` in the index with the text the user typed: its subset shows what the font lacks. `None` when it
    /// shows a sample of its own, or is drawn in a font of its name that didn't come from the index, which can have
    /// other characters.
    fn judged_row<'a>(&self, index: &'a Index, i: usize) -> Option<SubsetRow<'a>> {
        let family = index.families().get(i)?;
        if self.own_faces(index, i).any(|face| face.source != Source::Store) {
            return None;
        }
        Some((family, self.family_sample(index, family))).filter(|(_, sample)| self.judges(sample))
    }

    /// The characters of the typed text the family at `i` in the index has, once known.
    fn covers(&self, index: &Index, i: usize) -> Option<Arc<Coverage>> {
        self.subsets.covers(index, &self.judged_row(index, i)?)
    }

    /// The family at `i` in the index as a row drawn with a subset: `None` when it is installed or previewed whole.
    fn subset_row<'a>(&self, index: &'a Index, i: usize) -> Option<SubsetRow<'a>> {
        let family = index.families().get(i)?;
        if self.own_faces(index, i).next().is_some() || self.previewed.contains_key(&family_key(&family.source, &family.family)) {
            return None;
        }
        Some((family, self.family_sample(index, family)))
    }

    /// The sample a family of the index shows.
    pub(crate) fn family_sample(&self, index: &Index, family: &Family) -> String {
        let scripts = script_set(family);
        self.sample_for(samples::of_family(index, family), scripts, family.scripts.iter().map(String::as_str))
    }

    /// The sample the installed family `name` shows: that of the index's family of the name, else the one for no family.
    pub(crate) fn installed_sample(&self, name: &str) -> String {
        let index = self.index();
        let family = index.as_deref().and_then(|index| Some((index, index.family(name)?)));
        family.map_or_else(|| self.sample_for(None, 0, []), |(index, family)| self.family_sample(index, family))
    }

    /// Sources that couldn't be loaded, one note each above the list; the others show as usual.
    fn source_problems(&mut self, ui: &mut Ui, texts: &Texts<'_>, index: &Index, host: Option<&Arc<Host>>) {
        let browse = texts.browse;
        let problems = index.problems();
        if problems.is_empty() {
            return;
        }
        let retry = self.allowed() && !self.fetching_sources();
        let title = browse.sources_failed.text(problems.len() as u64, &texts.format.integer(problems.len() as u64));
        let mut again = false;
        for (at, problem) in problems.iter().take(SOURCE_NOTICES).enumerate() {
            let message = browse.source_error.fill(&[("source", problem.name.as_str()), ("error", problem.error.as_str())]);
            let mut notice = Notice::new(Tone::Warn, Label::from(message)).id_salt(at);
            if at == 0 {
                notice = notice.title(Label::from(title.clone()));
            }
            if retry {
                notice = notice.action(NoticeAction::new(browse.try_again.clone()));
            }
            again |= notice.show(ui).action == Some(0);
        }
        if again {
            self.fetch_sources(host);
        }
    }

    fn installed_list(&mut self, ui: &mut Ui, texts: &Texts<'_>, folder: &Folder, host: Option<&Arc<Host>>) {
        let browse = texts.browse;
        if !self.catalog.is_ready() {
            Row::new().show(ui, |ui, _| {
                Spinner::new().label(browse.looking.clone()).show(ui);
                Text::new(browse.looking.clone()).shade(Shade::Muted).show(ui);
            });
            craft::ui::runtime::frame::request_repaint_after(ui.ctx(), SCAN_POLL_SECONDS);
            return;
        }
        let shown = self.installed_shown(folder);
        Text::new(Label::from(texts.families(shown.len()))).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
        if shown.is_empty() {
            let hint = if self.origin == Origin::Store && self.installed_text.trim().is_empty() { &browse.installed_empty } else { &browse.try_name };
            self.empty(ui, browse, &browse.no_installed, hint, false);
            return;
        }
        let events = {
            let me = &*self;
            let keys = CardKeys::new(&shown, |i| me.installed.get(i).map(|f| f.name.as_str()));
            FamilyCards::new(browse.cards.clone()).show_items(ui, &keys, &mut |key, _| FamilyCard::new(me.installed_card(*key, texts))).events
        };
        for event in events {
            match event {
                CollectionEvent::Activate(i) => {
                    if let Some(family) = self.installed.get(i).cloned() {
                        let in_index = self.index().and_then(|index| {
                            family
                                .faces
                                .iter()
                                .find_map(|f| store_owner(&index, f))
                                .or_else(|| index.families().iter().position(|f| f.family.eq_ignore_ascii_case(&family.name)))
                        });
                        self.detail = Some(match in_index {
                            Some(i) if family.source == Source::Store => Detail::Family(i),
                            _ => Detail::Installed(family.name.clone(), family.source),
                        });
                    }
                }
                CollectionEvent::Item(i, CardEvent::Remove) => {
                    if let Some(family) = self.installed.get(i).cloned() {
                        self.remove(host, &family.name, &family.faces, true);
                    }
                }
                _ => {}
            }
        }
    }

    fn empty(&mut self, ui: &mut Ui, browse: &FontsBrowseWords, title: &Label, hint: &Label, clear: bool) {
        let mut notice = Notice::new(Tone::Info, hint.clone()).title(title.clone()).layout(NoticeLayout::Centred);
        if clear {
            notice = notice.action(NoticeAction::new(browse.clear_search.clone()));
        }
        if notice.show(ui).action == Some(0) {
            self.query.text.clear();
            self.clear_filters();
            // The text is a copy of the host's search field, which has to be emptied too.
            if self.host_search {
                commands::fire(ui.ctx(), LibraryCommand::ClearSearch, FireSource::Pointer);
            }
        }
    }

    /// What a catalogue family's card shows.
    fn catalogue_card(&self, index: &Index, i: usize, texts: &Texts<'_>) -> CardData {
        let Some(family) = index.families().get(i) else { return CardData::empty() };
        let key = family_key(&family.source, &family.family);
        let own: Vec<FaceInfo> = self.own_faces(index, i).cloned().collect();
        let installed = regular(&own).cloned();
        let previewed = self.previewed.get(&key).and_then(|f| regular(f)).cloned();
        let row = self.subset_row(index, i);
        let drawn = row.as_ref().is_some_and(|row| self.subsets.draws(index, row));
        let state = if let Some(job) = self.jobs.of(&family.source, &family.family) {
            CardState::Running(job.kind, job.fraction())
        } else if let Some(failure) = self.failed.get(&key) {
            CardState::Failed(failure.kind, failure.error.clone(), failure.retry.is_some())
        } else if installed.is_some() {
            CardState::Installed
        } else {
            CardState::Offer {
                preview: !drawn && !self.previewed.contains_key(&key),
                destinations: self.installer.available_to_all_supported(),
                installed_from: self.installed_from(index, i),
            }
        };
        let (source, curated) = source_label(index, family);
        let covers = self.covers(index, i);
        let missing = covers.as_deref().map_or(0, |covers| self.missing(covers));
        let mut meta = vec![texts.styles(style_count(family)), category_label(texts.panel, family), source.to_owned()];
        if missing > 0 && self.view.mark_missing {
            meta.push(texts.library.missing_chars.text(missing as u64, &texts.format.integer(missing as u64)).to_string());
        }
        let meta = meta.join(" · ");
        let face = match (installed, previewed) {
            (Some(face), _) => Some(HeldFace::local(Owner::Installed, face, &self.catalog)),
            (None, Some(face)) => Some(HeldFace::local(Owner::Preview, face, &self.previews)),
            (None, None) => row.as_ref().and_then(|row| self.subsets.font(index, row)).map(HeldFace::Subset),
        };
        let sample = self.family_sample(index, family);
        let look = self.look_of(&sample, covers);
        CardData { name: family.family.clone(), meta, sample, look, points: self.view.size, curated, state, face }
    }

    /// What an installed family's card shows.
    fn installed_card(&self, i: usize, texts: &Texts<'_>) -> CardData {
        let Some(family) = self.installed.get(i) else { return CardData::empty() };
        let meta = [texts.styles(family.faces.len()), source_name(texts.panel, family.source).as_str().to_owned()].join(" · ");
        let state = match self.jobs.of("", &family.name) {
            Some(job) => CardState::Running(job.kind, job.fraction()),
            None => match self.failed.get(&family_key("", &family.name)) {
                Some(failure) => CardState::Failed(failure.kind, failure.error.clone(), false),
                None if family.removable() => CardState::Removable,
                None => CardState::System,
            },
        };
        let sample = self.installed_sample(&family.name);
        CardData {
            name: family.name.clone(),
            meta,
            look: self.look_of(&sample, None),
            sample,
            points: self.view.size,
            curated: true,
            state,
            face: regular(&family.faces).cloned().map(|face| HeldFace::local(Owner::Installed, face, &self.catalog)),
        }
    }
}
