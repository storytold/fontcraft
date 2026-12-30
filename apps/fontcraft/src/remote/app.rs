//! The panel's model, what the host calls, and the view: the tabs and search across the top, the filters at the
//! reading start, the family cards, the details sheet and the download consent.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use craft::behavior::ColumnWidth;
use craft::egui::{Context, Response, Ui};
use craft::font_catalog::{FontEnv, Limits, Os};
use craft::font_manager::filter::{Query, Search};
use craft::font_manager::index::{Category, Family, FontFile, Index, categories, source_label};
use craft::font_manager::installed::{InstalledFamily, group};
use craft::font_manager::store::{Conflict, Installer, MadeAvailable, RemoveRequest, StoreError};
use craft::font_manager::{Catalog, FaceInfo, Source};
use craft::host::{Host, Section, Wake};
use craft::i18n::Folder;
use craft::i18n::matcher::Matcher;
use craft::ui::contract::{Animate as _, Gap, NoValue, Outcome, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::Prompt;
use craft::ui::display::Divider;
use craft::ui::fonts::{EmbeddedFace, I18nScripts, UiFonts};
use craft::ui::layout_components::{Grid, Stack};
use craft::ui::runtime::commands::{CommandSet as _, CommandState, Commands as _};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::runtime::words::CommonWords;
use craft::ui::sections::{DialogRole, FooterButton};
use craft_font_library::coverage::text_chars;
use craft_font_library::style_names::{Named, spelled_out_in_family};
use craft_font_library::{Coverage, FacetCounts};

use crate::library::documents::{Downloads, NotDownloaded, Reason, Wanted, places};
use crate::library::faces::Missing;
use crate::library::samples::{self, Pick};
use crate::prefs::{Filters, LibraryView};
use crate::remote::browse::{FontsBrowseWords, Texts};
use crate::remote::clash::{Clash, own_faces};
use crate::remote::details::DetailsSheet;
use crate::remote::facets::{self, Asked, FamilyFacts};
use crate::remote::i18n::LANGUAGES;
use crate::remote::jobs::{self, Finished, Jobs, Kind, Request};
use crate::remote::legal::LegalTexts;
use crate::remote::samples as index_samples;
use crate::remote::specimen::SampleLook;
use crate::remote::subsets::Subsets;
use crate::words::LibraryWords;
use craft::font_manager::axes::AxisValues;

/// Installs the standalone app's interface fonts in `ctx`: craft-ui's font stack for `language`, with `craft_faces`
/// (craft-fonts' faces the app embeds with craft-fonts-build, or none) and the system's fonts for every other
/// character. A host with its own fonts doesn't call it. The interface direction is the app's `RootEnv::direction`.
pub fn install_interface_fonts(ctx: &Context, language: &str, craft_faces: &[EmbeddedFace]) {
    UiFonts::new(&I18nScripts).languages(LANGUAGES).ui_language(language).craft_faces(craft_faces).install(ctx);
}

/// The width of the filters column, whatever the list beside it shows.
const FILTERS: f32 = 248.0;
/// The width of the filters column of a panel less than [`WIDE_PANEL`] wide.
const NARROW_FILTERS: f32 = 212.0;

/// The filters column `filters` wide, the line beside it in the room of the row gap that used to part them, and the
/// list in the rest, for a grid with no gaps.
fn panes(filters: f32, gap: f32) -> [ColumnWidth; 3] {
    [ColumnWidth::Fixed(filters), ColumnWidth::Fixed(gap), ColumnWidth::fill(1.0)]
}
const WIDE_PANEL: f32 = 860.0;

/// Preview downloads: at most this much per file, and this many faces in a session.
const PREVIEW_LIMITS: Limits = Limits { max_file_bytes: 64 << 20, max_faces_per_file: 512, max_added_faces: 20_000 };

craft::ui::words! {
    /// The words of the Fonts panel: the names it shows for categories, sources and styles, the download consent and
    /// the notes that belong to no card.
    pub struct FontsPanelWords {
        panel: "fontsPanel.panel" = "Fonts";
        sans_serif: "fontsPanel.sansSerif" = "Sans serif";
        serif: "fontsPanel.serif" = "Serif";
        display: "fontsPanel.display" = "Display";
        handwriting: "fontsPanel.handwriting" = "Handwriting";
        monospace: "fontsPanel.monospace" = "Monospace";
        font_store: "fontsPanel.fontStore" = "Font store";
        system: "fontsPanel.system" = "System";
        regular: "fontsPanel.regular" = "Regular";
        styles: count "fontsPanel.styles" = "{n} style" | "{n} styles";
        families: count "fontsPanel.families" = "{n} family" | "{n} families";
        setting_failed: template "fontsPanel.settingFailed" = "The download setting couldn't be saved: {error}";
        craft_apps_only_failed: template "fontsPanel.craftAppsOnlyFailed" = "The Craft apps only setting couldn't be applied: {error}";
        system_fonts_failed: template "fontsPanel.systemFontsFailed" = "Your system's fonts folder couldn't be updated: {error}";
        consent_title: template "fontsPanel.consentTitle" = "Download from {source}?";
        consent_text: template "fontsPanel.consentText" = "Craft Font Manager downloads {family} ({size}) from {source}, and checks every file before using it.";
        consent_text_host: template "fontsPanel.consentTextHost" = "Craft Font Manager downloads {family} ({size}) from {host}, the server of {source}, a source you added, and checks every file before using it.";
        consent_note: "fontsPanel.consentNote" = "Downloads stay allowed until you turn them off.";
        consent_allow: "fontsPanel.consentAllow" = "Download";
    }
}

impl FontsPanelWords {
    /// The name of a category; none for a category the panel has no word for.
    pub(crate) fn category(&self, category: Category) -> Option<&Label> {
        match category {
            Category::SansSerif => Some(&self.sans_serif),
            Category::Serif => Some(&self.serif),
            Category::Display => Some(&self.display),
            Category::Handwriting => Some(&self.handwriting),
            Category::Monospace => Some(&self.monospace),
            _ => None,
        }
    }
}

/// What the panel keeps between runs: the `fonts_panel` section of the app's settings, through the
/// [`Host`](craft::host::Host). The sample text, its size and the filters are the library's
/// ([`FontsPanel::follow_view`]).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct FontsPanelSettings {
    /// The user closed the note that downloads are off.
    pub hide_download_note: bool,
}

impl Section for FontsPanelSettings {
    const KEY: &'static str = "fonts_panel";
}

/// A tab of the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Tab {
    /// Families installed on this machine.
    Installed,
    /// Families in the downloadable catalogue.
    Catalogue,
}

/// Which catalogue families show by install state: the panel's Show filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShowFilter {
    /// Every family.
    #[default]
    All,
    /// Families installed here.
    Installed,
    /// Families not installed here.
    NotInstalled,
}

/// A font source of the catalogue and its families, whatever the filters: what a host lists beside the source.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SourceCount {
    /// The source's ID, as [`FontsPanel::set_source`] takes it.
    pub id: String,
    /// Its display name (`Google Fonts`, `Noto`).
    pub name: String,
    /// Its families.
    pub families: usize,
    /// Its families installed here.
    pub installed: usize,
}

/// Which installed families show by where they come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Origin {
    #[default]
    All,
    System,
    Store,
}

/// What the Installed tab's list was worked out for: the search, the source and the catalog's generation.
type InstalledFilter = (String, Origin, Option<u64>);

/// What the app is built from; tests pass their own catalog, store and index.
#[non_exhaustive]
pub struct Options {
    /// The installed fonts the panel lists.
    pub catalog: Arc<Catalog>,
    /// Installs and removes fonts and fetches downloads.
    pub installer: Arc<dyn Installer>,
    /// The Google Fonts index, or why it couldn't be read.
    pub index: Result<Index, String>,
}

impl Options {
    /// Options over `catalog`, `installer` and `index`.
    pub fn new(catalog: Arc<Catalog>, installer: Arc<dyn Installer>, index: Result<Index, String>) -> Self {
        Options { catalog, installer, index }
    }
}

/// A download, waiting for the user's consent or to be tried again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pending {
    /// A family, and whether to copy it into the OS user font folder ([`Request::Install`]).
    Install(usize, Option<bool>),
    /// One file of a family, by its path in the index.
    InstallFile(usize, String),
    Preview(usize),
    /// An install that first removes these families of other collections from the font store.
    Replace(Box<Pending>, Vec<RemoveRequest>),
}

impl Pending {
    pub(crate) fn family(&self) -> usize {
        match self {
            Pending::Install(i, _) | Pending::InstallFile(i, _) | Pending::Preview(i) => *i,
            Pending::Replace(install, _) => install.family(),
        }
    }

    /// What is downloaded: the install of a replacement.
    fn download(&self) -> &Pending {
        match self {
            Pending::Replace(install, _) => install.download(),
            _ => self,
        }
    }

    /// The job that runs it.
    fn request(self, index: Arc<Index>) -> Request {
        match self {
            Pending::Install(i, share) => Request::Install(index, i, share),
            Pending::InstallFile(i, path) => Request::InstallFile(index, i, path),
            Pending::Preview(i) => Request::Preview(index, i),
            Pending::Replace(install, removals) => Request::Replace(removals, Box::new(install.request(index))),
        }
    }
}

/// The family the details sheet shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Detail {
    /// A family of the index, by position.
    Family(usize),
    /// An installed family, by name and source.
    Installed(String, Source),
}

/// Why a family installed here isn't in the OS user font folder.
#[derive(Clone, Debug)]
pub(crate) enum NotCopied {
    /// Fonts already there have its PostScript names, or sit where its copies would go.
    Refused(Vec<Conflict>),
    Failed(String),
}

/// A problem that belongs to no family, with the error reported.
#[derive(Clone, Debug)]
pub(crate) enum Problem {
    /// The download setting couldn't be saved.
    DownloadSetting(String),
    /// "Keep fonts in Craft apps only" couldn't be saved.
    CraftAppsOnly(String),
    /// A family couldn't be copied to or withdrawn from the OS user font folder.
    SystemFonts(String),
}

impl Problem {
    /// What the panel says about it.
    pub(crate) fn text(&self, words: &FontsPanelWords) -> String {
        let (template, error) = match self {
            Problem::DownloadSetting(error) => (&words.setting_failed, error),
            Problem::CraftAppsOnly(error) => (&words.craft_apps_only_failed, error),
            Problem::SystemFonts(error) => (&words.system_fonts_failed, error),
        };
        template.fill(&[("error", error.as_str())])
    }
}

/// Why the last job for a family failed, and what Retry runs.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    pub kind: Kind,
    pub error: String,
    pub retry: Option<Pending>,
}

pub(crate) struct Catalogue {
    pub index: Arc<Index>,
    pub search: Search,
    /// What the filters ask of each family, in the index's order.
    pub facts: Vec<FamilyFacts>,
}

impl Catalogue {
    fn new(index: Index) -> Catalogue {
        Catalogue { search: Search::new(&index), facts: index.families().iter().map(FamilyFacts::of).collect(), index: Arc::new(index) }
    }
}

/// How the catalogue's families meet the sample text the user typed, as far as the preview service has shown.
#[derive(Default)]
pub(crate) struct Fit {
    /// The text, as the samples show it.
    text: String,
    /// The text's characters a font has to have.
    chars: Vec<char>,
    /// How many of them each family looked at lacks, by its position in the index.
    missing: HashMap<usize, usize>,
    /// How many of the families looked at lack one.
    lacking: usize,
}

impl Fit {
    fn of(text: String) -> Fit {
        Fit { chars: text_chars(&text), text, ..Fit::default() }
    }

    fn lacks(&self, i: usize) -> bool {
        self.missing.get(&i).is_some_and(|missing| *missing > 0)
    }
}

/// Whether the family at `i` in `facts` shows the typed text, given the scripts `own` whose families show a sentence of
/// their own in place of it ([`FontsPanel::own_scripts`]): those, which lack nothing of the typed text, aren't judged
/// by it.
fn shows_typed(facts: &[FamilyFacts], own: u128, i: usize) -> bool {
    own == 0 || facts.get(i).is_some_and(|facts| !facts.has_script_in(own))
}

/// What the results were worked out for: the search, the panel's own filters, the installed fonts, the library's
/// filters, and with "Only fonts with every character" the sample text, whether samples are right to left and how many
/// families are known to lack some of it.
type ResultsFor = (Query, ShowFilter, Option<String>, Option<u64>, Filters, Option<(String, bool, usize)>);

/// The Fonts panel's state: the installed fonts and the catalogue with the search, the filters, the downloads in
/// progress and the settings. Build it with `Options`; the host shows it with [`FontsPanelView`] once per frame.
pub struct FontsPanel {
    pub(crate) settings: FontsPanelSettings,
    /// What the Host's section last held, so a change is written once.
    saved: Option<FontsPanelSettings>,
    /// The settings were read from the Host, on the first frame.
    settings_loaded: bool,
    pub(crate) tab: Tab,
    /// The panel shows its own download switch; off when the host has one in its settings.
    pub(crate) downloads_switch: bool,
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) installer: Arc<dyn Installer>,
    pub(crate) catalogue: Result<Catalogue, String>,
    pub(crate) query: Query,
    pub(crate) show: ShowFilter,
    pub(crate) results: Vec<usize>,
    results_for: Option<ResultsFor>,
    /// The library's view: the sample text, how samples are drawn and the filters the two share.
    pub(crate) view: LibraryView,
    pub(crate) fit: Fit,
    /// Only this source's families (a source ID).
    pub(crate) source: Option<String>,
    /// The indexes being downloaded again (the sources' Update).
    sources_job: Option<std::sync::mpsc::Receiver<Result<Index, StoreError>>>,
    /// How many families each choice of the shared filters, and each install state, would show.
    pub(crate) counts: FacetCounts,
    pub(crate) show_counts: [u32; 3],
    pub(crate) installed: Vec<InstalledFamily>,
    /// Installed faces by lower-case family name, every source together.
    pub(crate) installed_by_name: HashMap<String, Vec<FaceInfo>>,
    /// Faces installed in the font store by lower-case PostScript name, every source together.
    pub(crate) store_by_postscript: HashMap<String, Vec<FaceInfo>>,
    /// Faces installed outside the font store by lower-case PostScript name.
    pub(crate) outside_by_postscript: HashMap<String, Vec<FaceInfo>>,
    installed_generation: Option<u64>,
    pub(crate) installed_text: String,
    /// The host shows the search field, in place of the panel's own: see [`FontsPanel::search_from_host`].
    pub(crate) host_search: bool,
    pub(crate) origin: Origin,
    /// [`FontsPanel::installed_shown`] and what it was worked out for.
    installed_shown: (Vec<usize>, Option<InstalledFilter>),
    pub(crate) detail: Option<Detail>,
    /// Downloaded preview files, never installed.
    pub(crate) previews: Arc<Catalog>,
    pub(crate) previewed: HashMap<String, Vec<FaceInfo>>,
    /// The previews from the font preview service.
    pub(crate) subsets: Subsets,
    /// The values the user set on the details sheet's axis sliders, by file sha256.
    pub(crate) detail_axes: HashMap<String, AxisValues>,
    /// Licence and NOTICE texts, by family, text and file.
    pub(crate) legal: LegalTexts,
    pub(crate) jobs: Jobs,
    pub(crate) asking: Option<Pending>,
    /// An install that met an installed font of its name, waiting for the user's answer.
    pub(crate) clash: Option<Clash>,
    /// By lower-case family name.
    pub(crate) failed: HashMap<String, Failure>,
    /// The last problem that belongs to no family.
    pub(crate) notice: Option<Problem>,
    /// Families an install couldn't copy into the OS user font folder, by lower-case name.
    pub(crate) not_copied: HashMap<String, NotCopied>,
    /// "Keep fonts in Craft apps only" as last read or set.
    pub(crate) craft_apps_only: bool,
    /// Whether the start-up copy of families whose choice is the OS user font folder was queued.
    shared_at_start: bool,
    /// The window had OS focus on the last pass.
    window_active: bool,
    /// The download consent as last read.
    consent: Option<bool>,
    /// The installs running for documents, by their jobs' numbers, and those that failed.
    for_documents: HashSet<u64>,
    document_failures: Vec<NotDownloaded>,
}

/// A family's key in the panel's state: families of the same name can come from two sources.
/// A removal goes by name alone (`source` empty).
pub(crate) fn family_key(source: &str, family: &str) -> String {
    format!("{source}\n{}", family.to_lowercase())
}

/// The host of an https URL.
fn url_host(url: &str) -> Option<&str> {
    url.strip_prefix("https://")?.split(['/', '?', '#']).next().filter(|h| !h.is_empty())
}

pub(crate) fn source_name(words: &FontsPanelWords, source: Source) -> &Label {
    match source {
        Source::Store => &words.font_store,
        _ => &words.system,
    }
}

/// The file of the face the list shows for a family of the index: the one closest to an upright regular.
pub(crate) fn list_file(family: &Family) -> Option<&FontFile> {
    family.files.iter().min_by_key(|f| (f.is_italic(), !f.has_weight(400, f.is_italic()), f.weight.abs_diff(400), !f.has_normal_width()))
}

/// The face closest to an upright regular.
pub(crate) fn regular(faces: &[FaceInfo]) -> Option<&FaceInfo> {
    faces.iter().min_by_key(|f| (f.italic, ((f.weight - 400.0).abs() * 10.0) as i64, ((f.width - 100.0).abs() * 10.0) as i64))
}

/// The name of `face`'s style in the font, for [`style_names`].
pub(crate) fn named(face: &FaceInfo) -> Named<'_> {
    Named { style: &face.style, weight: face.weight, italic: face.italic }
}

/// The names the styles of `faces`, the faces of one family, show: a short one is spelled out as the library's are.
pub(crate) fn style_names<'a>(words: &FontsPanelWords, faces: impl IntoIterator<Item = Named<'a>>) -> Vec<String> {
    let named: Vec<Named<'_>> = faces.into_iter().collect();
    spelled_out_in_family(&named)
        .into_iter()
        .map(|name| if name.is_empty() { words.regular.as_str().to_owned() } else { name.into_owned() })
        .collect()
}

/// How many styles a family of the index has: each static file one, a variable file one per hundred of weight its
/// `wght` axis covers.
pub(crate) fn style_count(family: &Family) -> usize {
    family
        .files
        .iter()
        .map(|f| match f.axes.iter().find(|a| a.tag == "wght") {
            Some(a) => ((a.min / 100.0).ceil() as usize..=(a.max / 100.0).floor() as usize).count().max(1),
            None => 1,
        })
        .sum()
}

pub(crate) fn category_label(words: &FontsPanelWords, family: &Family) -> String {
    categories(family).filter_map(|c| words.category(c)).map(Label::as_str).collect::<Vec<_>>().join(", ")
}

impl FontsPanel {
    /// A panel whose settings are the Host's `fonts_panel` section, read on its first frame and written when the
    /// panel changes them; defaults kept in memory without a Host.
    pub fn new(options: Options) -> FontsPanel {
        let catalogue = options.index.map(Catalogue::new);
        let previews = Arc::new(Catalog::new(FontEnv { os: Os::None, ..FontEnv::default() }).with_font_service(false));
        let subsets = Subsets::new(Arc::clone(&options.installer));
        FontsPanel {
            settings: FontsPanelSettings::default(),
            saved: None,
            settings_loaded: false,
            tab: Tab::Catalogue,
            downloads_switch: true,
            catalog: options.catalog,
            craft_apps_only: options.installer.craft_apps_only(),
            installer: options.installer,
            shared_at_start: false,
            catalogue,
            query: Query::default(),
            show: ShowFilter::All,
            results: Vec::new(),
            results_for: None,
            view: LibraryView::default(),
            fit: Fit::default(),
            source: None,
            sources_job: None,
            counts: FacetCounts::default(),
            show_counts: [0; 3],
            installed: Vec::new(),
            installed_by_name: HashMap::new(),
            store_by_postscript: HashMap::new(),
            outside_by_postscript: HashMap::new(),
            installed_generation: None,
            installed_text: String::new(),
            host_search: false,
            origin: Origin::All,
            installed_shown: (Vec::new(), None),
            detail: None,
            previews,
            previewed: HashMap::new(),
            subsets,
            detail_axes: HashMap::new(),
            legal: LegalTexts::new(),
            jobs: Jobs::new(),
            asking: None,
            clash: None,
            failed: HashMap::new(),
            notice: None,
            not_copied: HashMap::new(),
            window_active: true,
            consent: None,
            for_documents: HashSet::new(),
            document_failures: Vec::new(),
        }
    }

    /// Fetches the previews through `previews` instead of craft-font-store's client.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    #[cfg(test)]
    pub fn with_previews(mut self, previews: craft::font_store::preview::Previews) -> FontsPanel {
        self.subsets.replace(previews);
        self
    }

    /// Reads the preview service and the previews setting again on the next pass, after a host's settings page changed
    /// them. The panel also reads them when it first shows and when its window regains focus.
    pub fn reload_preview_settings(&mut self) {
        self.subsets.read_settings_soon();
    }

    /// Whether previews from the font preview service are being fetched.
    #[cfg(test)]
    pub fn loading_previews(&self) -> bool {
        self.subsets.loading()
    }

    /// Shows `index` (after the host fetched the sources, say). The details sheet closes, as family positions
    /// change.
    pub fn set_index(&mut self, index: Result<Index, String>) {
        self.catalogue = index.map(Catalogue::new);
        self.results_for = None;
        self.fit = Fit::default();
        self.detail = None;
        self.asking = None;
        self.clash = None;
        if let Ok(c) = &self.catalogue
            && self.source.as_ref().is_some_and(|s| c.index.source(s).is_none())
        {
            self.source = None;
        }
    }

    /// Downloads every source's index again on a worker thread, when downloads are allowed.
    pub(crate) fn fetch_sources(&mut self, host: Option<&Arc<Host>>) {
        if self.sources_job.is_some() || !self.downloads_allowed() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let installer = Arc::clone(&self.installer);
        self.sources_job = Some(rx);
        let wake = self.jobs.waker();
        jobs::spawn(
            host,
            "font-sources",
            Box::new(move || {
                let _ = tx.send(installer.fetch_indexes());
                wake.wake();
            }),
        );
    }

    /// Whether the sources' indexes are being downloaded again.
    pub fn fetching_sources(&self) -> bool {
        self.sources_job.is_some()
    }

    /// Whether an install, removal, download or source fetch is queued or running, so a window that
    /// closes now cuts it short. It takes in a source fetch's answer first: the panel does that only
    /// while it shows, and a fetch whose answer nobody reads is over.
    pub fn is_busy(&mut self) -> bool {
        self.poll_sources();
        self.jobs.busy() || self.fetching_sources()
    }

    pub(crate) fn poll_sources(&mut self) {
        let Some(rx) = &self.sources_job else { return };
        match rx.try_recv() {
            Ok(Ok(index)) => {
                self.sources_job = None;
                self.set_index(Ok(index));
            }
            Ok(Err(e)) => {
                self.sources_job = None;
                log::warn!("font sources: {e}");
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.sources_job = None,
        }
    }

    /// Shows the samples and filters the catalogue as the library's `view` says, from the next pass on.
    pub fn follow_view(&mut self, view: &LibraryView) {
        if self.view != *view {
            self.view.clone_from(view);
        }
    }

    /// The filters shared with the library, as the user left them in the panel.
    pub fn filters_set(&self) -> &Filters {
        &self.view.filters
    }

    /// Whether the panel shows its own "Allow downloads" switch. A host with the switch in its own settings turns it
    /// off; the panel still offers to allow downloads where one is needed.
    pub fn show_downloads_switch(&mut self, show: bool) {
        self.downloads_switch = show;
    }

    /// Whether the panel copies the store's shared families into the OS user font folder when it is first shown. A
    /// host whose store travels between computers turns it off; an install or "Make available to all apps" still copies.
    pub fn share_at_start(&mut self, share: bool) {
        // `shared_at_start` says the start-up copy is done (or not wanted).
        self.shared_at_start = !share;
    }

    /// The panel's own settings: whether the downloads note was closed.
    #[cfg(test)]
    pub fn settings(&self) -> &FontsPanelSettings {
        &self.settings
    }

    /// Applies settings changed by the host outside this panel, without replacing its search, filters,
    /// selected family or pending jobs. The supplied settings take precedence over the initial Host read
    /// and are saved to the Host's section on the next view pass.
    #[cfg(test)]
    pub fn set_settings(&mut self, settings: FontsPanelSettings) {
        self.settings = settings;
        // The host may have changed its stored section since our last view.
        self.saved = None;
        self.settings_loaded = true;
    }

    /// The current tab.
    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// Switch to `tab`.
    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// Searches the shown tab for `text`, typed in the host's search field: from then on the panel leaves its own
    /// field out, so the window has one search field.
    pub fn search_from_host(&mut self, text: &str) {
        self.host_search = true;
        let shown = match self.tab {
            Tab::Catalogue => &mut self.query.text,
            Tab::Installed => &mut self.installed_text,
        };
        if shown != text {
            text.clone_into(shown);
        }
    }

    /// The source the catalogue shows (a source ID), or `None` for every source.
    #[cfg(test)]
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// Shows the catalogue families of the source `id` only (an ID of [`FontsPanel::source_counts`]), or of every
    /// source with `None`. The panel's Source filter shows the choice, and the user changes it from there.
    pub fn set_source(&mut self, id: Option<&str>) {
        self.source = id.map(str::to_owned);
    }

    /// Which catalogue families show by install state.
    #[cfg(test)]
    pub fn show_filter(&self) -> ShowFilter {
        self.show
    }

    /// Shows the catalogue families of `filter`. The panel's Show filter shows the choice, and the user changes it from
    /// there.
    #[cfg(test)]
    pub fn set_show_filter(&mut self, filter: ShowFilter) {
        self.show = filter;
    }

    /// Every source of the catalogue, in the index's order, with its families and how many of them are installed,
    /// whatever the filters. Empty while the index is unreadable.
    #[cfg(test)]
    pub fn source_counts(&self) -> Vec<SourceCount> {
        let Ok(c) = &self.catalogue else { return Vec::new() };
        let mut counts: Vec<SourceCount> =
            c.index.sources().iter().map(|s| SourceCount { id: s.id.clone(), name: s.name.clone(), families: 0, installed: 0 }).collect();
        for f in c.index.families() {
            if let Some(count) = counts.iter_mut().find(|count| count.id == f.source) {
                count.families += 1;
                count.installed += usize::from(self.installed_by_name.contains_key(&f.family.to_lowercase()));
            }
        }
        counts
    }

    /// The installed families, as the Installed tab lists them.
    #[cfg(test)]
    pub fn installed(&self) -> &[InstalledFamily] {
        &self.installed
    }

    /// The catalogue's families for the current search and filters.
    #[cfg(test)]
    pub fn results(&self) -> Vec<String> {
        let Ok(c) = &self.catalogue else { return Vec::new() };
        self.results.iter().filter_map(|&i| c.index.families().get(i)).map(|f| f.family.clone()).collect()
    }

    /// The family the details sheet shows.
    #[cfg(test)]
    pub fn details_family(&self) -> Option<String> {
        match &self.detail {
            Some(Detail::Family(i)) => self.catalogue.as_ref().ok()?.index.families().get(*i).map(|f| f.family.clone()),
            Some(Detail::Installed(name, _)) => Some(name.clone()),
            None => None,
        }
    }

    /// Has the user allowed downloads from Google Fonts? A suite-wide setting of the font store, off until they
    /// turn it on or confirm an install or preview.
    pub fn downloads_allowed(&self) -> bool {
        self.installer.downloads_allowed()
    }

    /// Turns downloads on or off, as the user's own action (a host's settings page, say). A failure also shows in
    /// the panel.
    pub fn set_downloads_allowed(&mut self, allowed: bool) -> Result<(), StoreError> {
        let result = self.installer.allow_downloads(allowed);
        self.consent = None;
        self.notice = result.as_ref().err().map(|e| Problem::DownloadSetting(e.0.clone()));
        result
    }

    /// The consent, read from the store's settings file (which another Craft app can change) when the window regains
    /// focus and after the panel changes it itself.
    pub(crate) fn allowed(&mut self) -> bool {
        *self.consent.get_or_insert_with(|| self.installer.downloads_allowed())
    }

    /// Everything a pass reads before it draws: the settings from the Host (once), finished jobs, the installed fonts
    /// (read again when the window regains focus) and the results of the search.
    fn prepare(&mut self, host: Option<&Arc<Host>>, window_active: bool) {
        self.load_settings(host);
        self.share_installed_at_start(host);
        self.poll_jobs();
        if window_active && !self.window_active {
            if self.catalog.is_ready() {
                self.catalog.rescan_if_changed();
            }
            self.consent = None;
            self.subsets.read_settings_soon();
        }
        self.window_active = window_active;
        self.refresh_installed();
        self.refresh_results();
    }

    /// Reads the settings from the Host's section, once.
    fn load_settings(&mut self, host: Option<&Arc<Host>>) {
        if std::mem::replace(&mut self.settings_loaded, true) {
            return;
        }
        if let Some(host) = host {
            self.settings = host.setting();
            self.saved = Some(self.settings.clone());
        }
    }

    /// Writes the settings to the Host's section when the pass changed them.
    fn save_settings(&mut self, host: Option<&Arc<Host>>) {
        if let Some(host) = host
            && self.saved.as_ref() != Some(&self.settings)
        {
            host.set_setting(&self.settings);
            self.saved = Some(self.settings.clone());
        }
    }

    fn poll_jobs(&mut self) {
        for (job, result) in self.jobs.poll() {
            let key = family_key(&job.source, &job.family);
            if self.for_documents.remove(&job.id) {
                let reason = match &result {
                    Err(e) | Ok(Finished::Installed(Some(Err(e)))) => Some(Reason::Failed(e.0.clone())),
                    Ok(Finished::Installed(Some(Ok(MadeAvailable::Refused(_))))) => Some(Reason::InTheWay),
                    _ => None,
                };
                self.document_failures.extend(reason.map(|reason| NotDownloaded { family: job.family.clone(), reason }));
            }
            match result {
                Ok(Finished::Installed(copied)) => {
                    self.failed.remove(&key);
                    self.record_copy(&job.family, copied);
                }
                Ok(Finished::Removed) => {
                    self.failed.remove(&key);
                    self.not_copied.remove(&job.family.to_lowercase());
                }
                Ok(Finished::Switched(copied)) => self.record_copy(&job.family, copied.map(Ok)),
                Ok(Finished::SharedAtStart(refused)) => {
                    self.not_copied.extend(refused.into_iter().map(|(f, c)| (f.to_lowercase(), NotCopied::Refused(c))));
                }
                Err(e) if job.kind == Kind::SystemFonts => self.notice = Some(Problem::SystemFonts(e.0)),
                Ok(Finished::Previewed(files)) => {
                    self.failed.remove(&key);
                    let mut faces = Vec::new();
                    for file in files {
                        match self.previews.add_bytes(file.bytes, Source::User, &PREVIEW_LIMITS) {
                            Ok(added) => faces.extend(added),
                            Err(e) => log::warn!("preview of {}: {e}", file.path),
                        }
                    }
                    self.previewed.insert(key, faces);
                }
                Err(e) => {
                    let position =
                        self.catalogue.as_ref().ok().and_then(|c| {
                            c.index.families().iter().position(|f| f.source == job.source && f.family.eq_ignore_ascii_case(&job.family))
                        });
                    let retry = position.and_then(|i| match job.kind {
                        Kind::Install | Kind::Replace => {
                            Some(job.file.clone().map_or(Pending::Install(i, job.share), |path| Pending::InstallFile(i, path)))
                        }
                        Kind::Preview => Some(Pending::Preview(i)),
                        Kind::Remove | Kind::SystemFonts => None,
                    });
                    log::warn!("{} ({:?}): {e}", job.family, job.kind);
                    self.failed.insert(key, Failure { kind: job.kind, error: e.0, retry });
                }
            }
        }
        self.poll_sources();
        self.poll_legal();
    }

    fn record_copy(&mut self, family: &str, copied: Option<Result<MadeAvailable, StoreError>>) {
        let not_copied = match copied {
            Some(Ok(MadeAvailable::Refused(conflicts))) => NotCopied::Refused(conflicts),
            Some(Err(e)) => NotCopied::Failed(e.0),
            Some(Ok(_)) | None => {
                self.not_copied.remove(&family.to_lowercase());
                return;
            }
        };
        self.not_copied.insert(family.to_lowercase(), not_copied);
    }

    /// Sets "Keep fonts in Craft apps only": what a plain Install does from now on. Installed families keep their
    /// choice.
    pub(crate) fn set_craft_apps_only(&mut self, on: bool) {
        self.notice = self.installer.set_craft_apps_only(on).err().map(|e| Problem::CraftAppsOnly(e.0));
        self.craft_apps_only = self.installer.craft_apps_only();
    }

    /// Makes a store family available to all apps or keeps it in Craft apps only, as a job, and records that as its
    /// choice.
    pub(crate) fn set_available_to_all(&mut self, host: Option<&Arc<Host>>, family: &str, files: Vec<PathBuf>, on: bool) {
        self.notice = None;
        let request = Request::AvailableToAll(family.to_owned(), files, on);
        self.jobs.start(host, Arc::clone(&self.installer), Arc::clone(&self.catalog), request);
    }

    /// Once per start, copies the store families whose choice is the OS user font folder and that aren't all there
    /// yet (installed before installs copied, say), as a job.
    fn share_installed_at_start(&mut self, host: Option<&Arc<Host>>) {
        if std::mem::replace(&mut self.shared_at_start, true) {
            return;
        }
        if self.installer.available_to_all_supported() {
            self.jobs.start(host, Arc::clone(&self.installer), Arc::clone(&self.catalog), Request::ShareAtStart);
        }
    }

    fn refresh_installed(&mut self) {
        if !self.catalog.is_ready() {
            return;
        }
        let generation = self.catalog.generation();
        if self.installed_generation == Some(generation) {
            return;
        }
        self.installed_generation = Some(generation);
        let faces = self.catalog.faces();
        self.installed = group(&faces);
        self.installed_by_name.clear();
        for family in &self.installed {
            self.installed_by_name.entry(family.name.to_lowercase()).or_default().extend(family.faces.iter().cloned());
        }
        self.store_by_postscript.clear();
        self.outside_by_postscript.clear();
        for face in faces.iter() {
            if let Some(name) = &face.postscript_name {
                let by_postscript = if face.source == Source::Store { &mut self.store_by_postscript } else { &mut self.outside_by_postscript };
                by_postscript.entry(name.to_lowercase()).or_default().push(face.clone());
            }
        }
        // What was read of the index's font stops being valid for a family another font now draws, one of its name from
        // outside the font store, which may have other characters. The others keep what was found.
        match &self.catalogue {
            Ok(c) => self.fit.missing.retain(|&i, _| !own_faces(&self.installed_by_name, &c.index, i).any(|face| face.source != Source::Store)),
            Err(_) => self.fit.missing.clear(),
        }
        self.fit.lacking = self.fit.missing.values().filter(|&&missing| missing > 0).count();
    }

    fn refresh_results(&mut self) {
        let typed = samples::one_line(samples::typed(&self.view.sample));
        if self.fit.text != typed {
            self.fit = Fit::of(typed);
        }
        let Ok(c) = &self.catalogue else { return };
        let every_char = self.view.filters.every_char.then(|| (self.fit.text.clone(), self.view.rtl, self.fit.lacking));
        let key = (self.query.clone(), self.show, self.source.clone(), self.installed_generation, self.view.filters.clone(), every_char);
        if self.results_for.as_ref() == Some(&key) {
            return;
        }
        let every_char = key.5.is_some();
        let own = self.own_scripts();
        let from = |i: usize, source: &Option<String>| source.as_ref().is_none_or(|s| c.index.families().get(i).is_some_and(|f| &f.source == s));
        let by_name = &self.installed_by_name;
        let installed = |i: usize| own_faces(by_name, &c.index, i).next().is_some();
        let candidates = c
            .search
            .families(&c.index, &self.query)
            .into_iter()
            .filter(|&i| from(i, &self.source) && !(every_char && self.fit.lacks(i) && shows_typed(&c.facts, own, i)));
        let asked = Asked { filters: &self.view.filters, show: self.show, installed: &installed };
        let found = facets::find(&c.facts, candidates, &asked);
        (self.results, self.counts, self.show_counts) = (found.families, found.counts, found.shows);
        self.results_for = Some(key);
    }

    /// Whether `sample` is the text the user typed, which a font can lack characters of. A family's own sample is in a
    /// script it covers.
    pub(crate) fn judges(&self, sample: &str) -> bool {
        !self.fit.chars.is_empty() && sample == self.fit.text
    }

    /// How many of the typed characters a font that has `covers` lacks.
    pub(crate) fn missing(&self, covers: &Coverage) -> usize {
        covers.missing(&self.fit.chars)
    }

    /// Takes in how the families of `looked` (positions in the index) meet the typed text. Returns whether one of them
    /// is found to lack a character.
    pub(crate) fn note_fit(&mut self, looked: Vec<(usize, usize)>) -> bool {
        let before = self.fit.lacking;
        for (i, missing) in looked {
            if self.fit.missing.insert(i, missing).is_none() && missing > 0 {
                self.fit.lacking += 1;
            }
        }
        self.fit.lacking > before
    }

    /// How many of the families listed have not been looked at for "Only fonts with every character".
    pub(crate) fn unchecked(&self) -> usize {
        if !self.view.filters.every_char || self.fit.chars.is_empty() {
            return 0;
        }
        let Ok(c) = &self.catalogue else { return 0 };
        let own = self.own_scripts();
        self.results.iter().filter(|&&i| !self.fit.missing.contains_key(&i) && shows_typed(&c.facts, own, i)).count()
    }

    /// The scripts whose families show a sentence of their own in place of the typed text: with right-to-left samples,
    /// the right-to-left ones, for text that isn't right to left itself.
    fn own_scripts(&self) -> u128 {
        samples::own_scripts(samples::typed(&self.view.sample), Pick::of(&self.view))
    }

    /// Whether `i` was already looked at for the typed text.
    pub(crate) fn looked_at(&self, i: usize) -> bool {
        self.fit.missing.contains_key(&i)
    }

    /// The installed families the Installed tab shows, by position in [`FontsPanel::installed`].
    pub(crate) fn installed_shown(&mut self, folder: &Folder) -> Vec<usize> {
        let key = (self.installed_text.clone(), self.origin, self.installed_generation);
        if self.installed_shown.1.as_ref() != Some(&key) {
            let matcher = Matcher::new(folder, &self.installed_text);
            let shown = (0..self.installed.len())
                .filter(|&i| {
                    let Some(f) = self.installed.get(i) else { return false };
                    let origin = match self.origin {
                        Origin::All => true,
                        Origin::System => f.source != Source::Store,
                        Origin::Store => f.source == Source::Store,
                    };
                    origin && matcher.score(&f.name).is_some()
                })
                .collect();
            self.installed_shown = (shown, Some(key));
        }
        self.installed_shown.0.clone()
    }

    /// The sample for a family with the scripts `codes`, in the library's bits `scripts`, whose own sample in the index
    /// is `own`: what the library's view has it show ([`samples::for_family`]), and with no text typed a sentence in the
    /// language filtered by, else its own. With right-to-left samples and no text typed, a language that reads right to
    /// left (Persian, Urdu) gives its own sentence in place of its script's.
    pub(crate) fn sample_for<'a>(&self, own: Option<&str>, scripts: u128, codes: impl IntoIterator<Item = &'a str>) -> String {
        let pick = Pick::of(&self.view);
        let typed = samples::typed(&self.view.sample);
        let language = self.catalogue.as_ref().ok().zip(self.query.language).and_then(|(c, l)| c.index.languages().get(l));
        let language = language.and_then(|l| index_samples::for_language(&l.id));
        if typed.is_empty()
            && pick.rtl
            && let Some(sentence) = language.filter(|sentence| samples::reads_rtl(sentence))
        {
            return samples::one_line(sentence);
        }
        let text = samples::for_family(typed, scripts, "", pick);
        if !typed.is_empty() || (pick.rtl && samples::reads_rtl(text)) {
            return samples::one_line(text);
        }
        language.or(own).unwrap_or_else(|| index_samples::for_scripts(codes)).to_owned()
    }

    /// How a sample of `text` is drawn, in a font that has the characters `covers`.
    pub(crate) fn look_of(&self, text: &str, covers: Option<Arc<Coverage>>) -> SampleLook {
        SampleLook {
            covers,
            missing: if self.view.mark_missing { Missing::Boxes } else { Missing::Letters },
            inverted: self.view.inverted,
            align: samples::align_for(self.view.align, text, Pick::of(&self.view)),
        }
    }

    /// Runs `pending` if downloads are allowed, or asks first. An install that meets an installed font of its name asks
    /// whether to replace it first ([`FontsPanel::clash`]).
    pub(crate) fn ask(&mut self, host: Option<&Arc<Host>>, pending: Pending) {
        if let Some(clash) = self.clash(&pending) {
            self.clash = Some(clash);
            return;
        }
        self.ask_unchecked(host, pending);
    }

    /// [`FontsPanel::ask`] without looking for installed fonts of the name.
    pub(crate) fn ask_unchecked(&mut self, host: Option<&Arc<Host>>, pending: Pending) {
        if self.allowed() {
            self.download(host, pending);
        } else {
            self.asking = Some(pending);
        }
    }

    /// What an install for a document can do, as the store's settings are now: another Craft app may have changed them.
    pub fn downloads_for_documents(&self) -> Downloads {
        if !self.installer.downloads_allowed() {
            Downloads::Off
        } else if !self.installer.available_to_all_supported() {
            Downloads::Unsupported
        } else if self.installer.craft_apps_only() {
            Downloads::CraftApps
        } else {
            Downloads::AllApps
        }
    }

    /// Installs `wanted` of the index for a document, with no question of the panel's: the caller has the user's
    /// yes. `for_all` puts them in the OS user font folder whatever the panel's setting says. What fails is in
    /// [`FontsPanel::take_document_failures`].
    pub fn install_for_document(&mut self, ctx: &Context, host: Option<&Arc<Host>>, wanted: &[Wanted], for_all: bool) {
        self.consent = None;
        let refused = |wanted: &[Wanted], reason: Reason| {
            let refuse = |want: &Wanted| NotDownloaded { family: want.family.clone(), reason: reason.clone() };
            wanted.iter().map(refuse).collect::<Vec<_>>()
        };
        if !self.downloads_allowed() {
            self.document_failures.extend(refused(wanted, Reason::Off));
            return;
        }
        let Some(index) = self.index() else {
            self.document_failures.extend(refused(wanted, Reason::Unlisted));
            return;
        };
        let ctx = ctx.clone();
        self.jobs.wake_with(|| Wake::new(move || ctx.request_repaint()));
        self.refresh_installed();
        let share = for_all.then_some(true);
        let listed = places(&index, wanted);
        let gone: Vec<Wanted> = wanted.iter().filter(|want| !listed.values().any(|have| have == *want)).cloned().collect();
        self.document_failures.extend(refused(&gone, Reason::Unlisted));
        for (at, want) in listed {
            let pending = Pending::Install(at, share);
            // Jobs run in turn, so one that does something else with the family is no reason to leave this one out.
            let same = self.jobs.unfinished().find(|job| {
                let whole = job.kind == Kind::Install && job.file.is_none() && (job.share == share || job.share == Some(true));
                whole && job.source == want.source && job.family == want.family
            });
            if let Some(job) = same {
                self.for_documents.insert(job.id);
                continue;
            }
            if self.clash(&pending).is_some() {
                self.document_failures.push(NotDownloaded { family: want.family, reason: Reason::InTheWay });
                continue;
            }
            if let Some(id) = self.download(host, pending) {
                self.for_documents.insert(id);
                continue;
            }
            // Another Craft app may turn downloads off between two of them.
            let reason = if self.downloads_allowed() { Reason::Unlisted } else { Reason::Off };
            self.document_failures.push(NotDownloaded { family: want.family, reason });
        }
    }

    /// Whether installs for documents still run.
    #[cfg(test)]
    pub(crate) fn documents_wait(&self) -> bool {
        !self.for_documents.is_empty()
    }

    /// The installs for documents that failed since the last call. It takes in finished jobs, so they end while
    /// the panel doesn't show.
    pub fn take_document_failures(&mut self) -> Vec<NotDownloaded> {
        if !self.for_documents.is_empty() {
            self.poll_jobs();
        }
        std::mem::take(&mut self.document_failures)
    }

    /// Starts `pending` and returns its job's number, or `None` when it can't start.
    fn download(&mut self, host: Option<&Arc<Host>>, pending: Pending) -> Option<u64> {
        if !self.downloads_allowed() {
            return None;
        }
        let Ok(c) = &self.catalogue else { return None };
        let index = Arc::clone(&c.index);
        if let Some(f) = index.families().get(pending.family()) {
            self.failed.remove(&family_key(&f.source, &f.family));
        }
        let request = pending.request(index);
        self.jobs.start(host, Arc::clone(&self.installer), Arc::clone(&self.catalog), request)
    }

    /// Removes store files: a whole family, or the files of some of its styles.
    pub(crate) fn remove(&mut self, host: Option<&Arc<Host>>, family: &str, faces: &[FaceInfo], whole: bool) {
        let mut files: Vec<_> = faces.iter().filter(|f| f.source == Source::Store).filter_map(|f| f.path.clone()).collect();
        files.sort();
        files.dedup();
        if files.is_empty() {
            return;
        }
        self.failed.remove(&family_key("", family));
        let request = RemoveRequest::new(family, files, whole);
        self.jobs.start(host, Arc::clone(&self.installer), Arc::clone(&self.catalog), Request::Remove(request));
    }

    pub(crate) fn index(&self) -> Option<Arc<Index>> {
        self.catalogue.as_ref().ok().map(|c| Arc::clone(&c.index))
    }

    /// The consent prompt for `pending`: its title and message, the file's size in the user's units and, for a source
    /// the user added, the server the file comes from.
    fn consent_text(&self, pending: &Pending, words: &FontsPanelWords, units: &craft::ui::runtime::env::Units) -> Option<(String, String)> {
        let Ok(c) = &self.catalogue else { return None };
        let pending = pending.download();
        let family = c.index.families().get(pending.family())?;
        let file = match pending {
            Pending::InstallFile(_, path) => family.files.iter().find(|f| &f.path == path),
            _ => family.files.first(),
        };
        let size = match pending {
            Pending::InstallFile(..) => file.map_or(0, |f| f.size),
            _ => family.size(),
        };
        let (source, curated) = source_label(&c.index, family);
        // A curated source's files come through its repository's CDN; a source the user added can point anywhere, so
        // the prompt names the server.
        let host = file.filter(|_| !curated).and_then(|f| c.index.file_urls(family, f).first().and_then(|u| url_host(u)).map(str::to_owned));
        let size = units.file_size(size);
        let args = [("family", family.family.as_str()), ("size", size.as_str()), ("source", source), ("host", host.as_deref().unwrap_or(""))];
        let text = match &host {
            None => words.consent_text.fill(&args),
            Some(_) => words.consent_text_host.fill(&args),
        };
        Some((words.consent_title.fill(&[("source", source)]), text))
    }
}

pub use craft::font_manager::FontsCommand;

/// What [`FontsPanelView::show`] reports.
#[derive(Debug)]
#[non_exhaustive]
pub struct FontsPanelOutput {
    /// The panel's response.
    pub response: Response,
}

impl Outcome for FontsPanelOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

/// The Fonts panel over a [`FontsPanel`]: the Installed and Browse tabs with a search field across the top, the
/// filters at the reading start and the list of family cards. The host's sample bar holds the sample text. A press or Enter on a card
/// opens its details sheet; the download consent is a prompt.
///
/// - **Keys.** The Find command (Cmd or Ctrl+F) focuses the search field; with the host's search field in place of the
///   panel's ([`FontsPanel::search_from_host`]) it is the host's command. The cards are one Tab stop: Up and Down move
///   between them, Enter opens the focused one. Escape closes the details sheet, and answers the consent prompt with
///   Cancel; Enter answers it with Download.
/// - **State.** The model is the host's [`FontsPanel`]; the view keeps nothing of its own between passes.
#[must_use = "show the panel with `show`"]
#[derive(craft::ui::contract::Pattern)]
pub struct FontsPanelView<'a> {
    panel: &'a mut FontsPanel,
}

impl<'a> FontsPanelView<'a> {
    /// The view of `panel`.
    pub fn new(panel: &'a mut FontsPanel) -> Self {
        FontsPanelView { panel }
    }

    /// Shows the panel, filling the room it is given.
    pub fn show(self, ui: &mut Ui) -> FontsPanelOutput {
        let panel = self.panel;
        let ctx = ui.ctx().clone();
        panel.jobs.wake_with(|| Wake::new(move || ctx.request_repaint()));
        let env = Env::of(ui);
        let view = env.view();
        let words = env.words::<FontsPanelWords>();
        let browse = env.words::<FontsBrowseWords>();
        let library = env.words::<LibraryWords>();
        let texts = Texts { panel: &words, browse: &browse, library: &library, format: view.format() };
        let host = view.host().cloned();
        panel.prepare(host.as_ref(), view.shell().window.active);
        let search = ui.scope_id().with("search");
        let folder = env.folder();
        let wake = panel.jobs.waker();
        let panes = panes(if ui.available_width() < WIDE_PANEL { NARROW_FILTERS } else { FILTERS }, env.tokens.space.gap.row);
        let mut begun = false;
        // The panel's Find is for its own search field. With the host's field in its place, the
        // panel has no command scope, so the key is the window's Find wherever the focus is.
        let own_search = !panel.host_search;
        let body = Stack::new().fill().label(words.panel.clone());
        let body = if own_search { body.command_scope(FontsCommand::SCOPE) } else { body };
        let mut shown = body.show(ui, |ui, root| {
            if !std::mem::replace(&mut begun, true) {
                panel.subsets.begin(root.now(), &wake);
            }
            while root.take_command::<FontsCommand>().is_some() {
                focus::request(ui.ctx(), FocusTarget::Id(search));
            }
            if own_search {
                root.publish(FontsCommand::Find, CommandState::new());
            }
            panel.top_bar(ui, &browse, texts.format, search);
            let shown = Grid::of_columns(panes.to_vec()).gap(Gap::None).fill().show(ui, |ui, _| {
                panel.filters(ui, &texts);
                // A line down the body sets the filters apart from the list, as in the library.
                Divider::vertical().show(ui);
                panel.main(ui, &texts, &folder, host.as_ref(), search)
            });
            shown.inner.flatten()
        });
        // A measuring run has no rows on screen, and a pass that runs again may have the wrong ones.
        let rerun = craft::ui::runtime::frame::will_rerun(ui.ctx());
        let real = shown.settle(|_, visible| (!rerun).then(|| panel.request_subsets(visible.take()))).flatten();
        if real == Some(true) {
            // A family found to lack a character leaves the list on the next pass.
            ui.ctx().request_repaint();
        }
        let real = real.is_some();
        if panel.detail.is_some() {
            if DetailsSheet::new(panel).show(ui).closed {
                panel.detail = None;
            }
        } else {
            if real {
                panel.subsets.request_detail(None, &[]);
            }
            panel.detail_axes.clear();
        }
        if let Some(seconds) = panel.subsets.next_wake() {
            craft::ui::runtime::frame::request_repaint_after(ui.ctx(), seconds);
        }
        panel.clash_prompt(ui, &env, host.as_ref());
        panel.consent_prompt(ui, &env, &words, host.as_ref());
        panel.save_settings(host.as_ref());
        FontsPanelOutput { response: shown.output }
    }
}

impl FontsPanel {
    /// The download consent, while a download waits for the user's answer.
    fn consent_prompt(&mut self, ui: &mut Ui, env: &Env, words: &FontsPanelWords, host: Option<&Arc<Host>>) {
        let Some(pending) = self.asking.clone() else { return };
        let Some((title, text)) = self.consent_text(&pending, words, &env.units()) else { return };
        let common = env.words::<CommonWords>();
        let answers =
            [FooterButton::new(words.consent_allow.clone(), DialogRole::Accept), FooterButton::new(common.cancel.clone(), DialogRole::Cancel)];
        let out = Prompt::new(Label::from(title), Label::from(text)).paragraph(words.consent_note.clone()).answers(answers).show(ui);
        match out.picked {
            Some(0) => {
                self.asking = None;
                if self.set_downloads_allowed(true).is_ok() {
                    self.download(host, pending);
                }
            }
            Some(_) => self.asking = None,
            None => {}
        }
    }
}
