//! The font browser: the Fonts panel (`remote`) over the installed fonts and the suite's font store.

use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use craft::egui::{Context, Ui};
use craft::font_catalog::font_store_dir;
use craft::font_manager::craft_font_catalog::Watch;
use craft::font_manager::store::{Installer, NoStore, StoreError, SuiteStore};
use craft::font_manager::{Catalog, FontEnv};
use craft::font_store::{Family as IndexFamily, Index, Network};
use craft::host::Host;
use craft_font_library::traits::script_codes;
use craft_font_library::{Category, ClassHints, FamilyKey};

use crate::library::Place;
use crate::library::documents::{DocumentStore, Downloads, NotDownloaded, Wanted};
use crate::library::sources::Collection;
use crate::prefs::{DataPlace, LibraryView};
use crate::remote::{FontsPanel, FontsPanelView, Options, Tab};
use crate::settings::OnlineStore;

/// How often the catalog looks for fonts another Craft app installed or removed.
const CATALOG_WATCH: Duration = Duration::from_secs(2);

/// The suite's font mirror: the preview service while neither `CRAFT_FONT_PREVIEW_URL` nor the
/// user's setting names one. Never saved.
const SUITE_FONT_MIRROR: &str = "https://fonts.artcraft.build";

/// Where the installed fonts and the font store are: in the user's folders, except that a portable
/// copy has a font store of its own in its settings folder, as the store holds settings, previews
/// and indexes beside its fonts. A store `env` names, from `CRAFT_FONT_STORE`, is used for both.
pub fn environment(mut env: FontEnv, place: &DataPlace) -> FontEnv {
    if env.font_store.is_none() {
        env.font_store = place.portable().map(|dir| dir.join("fonts"));
    }
    env
}

/// The file of the store's settings: the consent to download, the preview service, the sources the
/// user added and "Keep fonts in Craft apps only".
const STORE_SETTINGS: &str = "settings.json";

/// What downloads are while the user has not chosen in the font store of `place`: allowed, as in
/// ArtCraft Launcher. A portable copy opens a store of its own, so its first start takes over the
/// settings of the user's store (in `process`'s environment), which an update from 0.2 would
/// otherwise lose, and which may have turned downloads or previews off. When they can't be taken
/// over, downloads stay off in this run and the next start tries again. A store the environment
/// names is the user's own choice of place and keeps its settings.
fn default_network(place: &DataPlace, process: &FontEnv) -> Network {
    let Some(own) = place.portable().map(|dir| dir.join("fonts")).filter(|_| has_own_store(place, process)) else { return Network::On };
    match take_over_settings(font_store_dir(process).as_deref(), &own) {
        Ok(()) => Network::On,
        Err(e) => {
            log::error!("downloads are off until the next start: the settings of the font store could not be taken over: {e}");
            Network::Off
        }
    }
}

/// Whether the font store of `place` is the copy's own: a portable copy's, unless `process`'s
/// environment names the store.
fn has_own_store(place: &DataPlace, process: &FontEnv) -> bool {
    place.portable().is_some() && process.font_store.is_none()
}

/// Copies the store settings from the store folder `old` to the portable store folder `own`, while
/// `own` has none; nothing when `old` has none or there is no `old`.
fn take_over_settings(old: Option<&Path>, own: &Path) -> io::Result<()> {
    let to = own.join(STORE_SETTINGS);
    if to.try_exists()? {
        return Ok(());
    }
    let Some(old) = old else { return Ok(()) };
    let bytes = match std::fs::read(old.join(STORE_SETTINGS)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    std::fs::create_dir_all(own)?;
    craft::atomic::atomic_write(&to, &bytes)
}

/// The app's catalog of the installed fonts and its font store.
pub fn catalog(place: &DataPlace) -> Arc<Catalog> {
    static PORTABLE: OnceLock<Arc<Catalog>> = OnceLock::new();
    if place.portable().is_none() {
        return Arc::clone(Catalog::global());
    }
    Arc::clone(PORTABLE.get_or_init(|| Arc::new(Catalog::new(environment(FontEnv::from_process(), place)))))
}

/// The Fonts panel and what it reads.
pub struct FontsView {
    panel: FontsPanel,
    /// The suite's font store the panel installs into, whose settings the Online page changes.
    installer: Arc<dyn Installer>,
    /// The sources of the panel's index, in its order.
    collections: Arc<[Collection]>,
    /// The categories and main scripts the index gives its families.
    hints: Arc<ClassHints>,
    /// Repaints the window when the installed fonts change while it is idle.
    _watch: Watch,
    /// The source the sidebar opened the catalogue at (`Some(None)` for every source), `None`
    /// while it shows another place.
    opened: Option<Option<String>>,
    /// The store is this copy's own, so no other Craft app shares its settings.
    own_store: bool,
}

impl FontsView {
    /// The panel over the process's font catalog and the user's font store. Font downloads are allowed until the user
    /// turns them off in the store's shared setting; previews and installs use the preview service
    /// craft-font-store finds configured (its environment variable or the user's setting), else the
    /// suite's mirror.
    ///
    /// A portable copy opens a store of its own, which takes over the settings of the user's store
    /// once (see [`default_network`]) and does not copy the families installed for other
    /// programs on its own at start: it may be on another computer, where the files of the
    /// store's record are not.
    pub fn new(ctx: &Context, place: &DataPlace) -> Self {
        let catalog = catalog(place);
        catalog.scan_in_background();
        let process = FontEnv::from_process();
        let network = default_network(place, &process);
        let installer: Arc<dyn Installer> = match SuiteStore::for_user(Arc::clone(&catalog)) {
            Some(store) => Arc::new(store.with_default_preview_service(SUITE_FONT_MIRROR).with_default_network(network)),
            None => {
                log::warn!("no folder for the suite's font store: fonts can't be installed");
                Arc::new(NoStore)
            }
        };
        let mut view = FontsView::over(ctx, catalog, installer);
        view.panel.share_at_start(place.portable().is_none());
        view.own_store = has_own_store(place, &process);
        view
    }

    /// The panel over the fonts of `catalog` and the font store `installer`, with the catalogue of
    /// the store's indexes.
    pub(crate) fn over(ctx: &Context, catalog: Arc<Catalog>, installer: Arc<dyn Installer>) -> Self {
        let index = installer.indexes().map_err(|e| e.to_string());
        let collections: Arc<[Collection]> = index.as_ref().map_or_else(
            |_| Arc::from(Vec::new()),
            |index| index.sources().iter().map(|s| Collection { id: s.id.clone(), name: s.name.clone(), families: s.families }).collect(),
        );
        let hints = Arc::new(index.as_ref().map_or_else(|_| ClassHints::new(), class_hints));
        let mut panel = FontsPanel::new(Options::new(Arc::clone(&catalog), Arc::clone(&installer), index));

        // Downloads are allowed in Settings › Online; the panel still asks where an install needs it.
        panel.show_downloads_switch(false);
        let wake = ctx.clone();
        let watch = catalog.watch(CATALOG_WATCH, move |_| wake.request_repaint());
        FontsView { panel, installer, collections, hints, _watch: watch, opened: None, own_store: false }
    }

    /// The collections fonts are downloaded from ("Google Fonts", "Noto", "Craft Fonts"), in the index's order.
    pub fn collections(&self) -> Arc<[Collection]> {
        Arc::clone(&self.collections)
    }

    /// The index of every source loaded, as the panel holds it.
    pub fn index(&self) -> Option<Arc<Index>> {
        self.panel.index()
    }

    /// The categories and main scripts the index gives its families, for the library.
    pub fn class_hints(&self) -> Arc<ClassHints> {
        Arc::clone(&self.hints)
    }

    /// Shows `tab` of the panel.
    pub fn set_tab(&mut self, tab: Tab) {
        if self.panel.tab() != tab {
            self.panel.set_tab(tab);
        }
    }

    /// Follows the sidebar's `place`: opening the catalogue at a collection shows that collection's
    /// families. A choice the user makes in the panel's Source filter stays until the sidebar opens
    /// the catalogue again.
    pub fn follow(&mut self, place: &Place) {
        let opened = match place {
            Place::Catalogue { source } => Some(source.clone()),
            _ => None,
        };
        if opened != self.opened {
            if let Some(source) = &opened {
                self.panel.set_source(source.as_deref());
            }
            self.opened = opened;
        }
    }

    /// Searches the panel for `text`, typed in the library's search field, which stands in for the panel's own.
    pub fn search(&mut self, text: &str) {
        self.panel.search_from_host(text);
    }

    /// Whether an install, removal or download of the panel is queued or running.
    pub fn is_busy(&mut self) -> bool {
        self.panel.is_busy()
    }

    /// Clears the filters the panel narrows the online fonts by, as its Clear All does: the choices shared with the
    /// library in `view` go from both, the library's Source and Status stay.
    pub fn clear_filters(&mut self, view: &mut LibraryView) {
        self.panel.follow_view(view);
        self.panel.clear_filters();
        view.filters.clone_from(self.panel.filters_set());
    }

    /// Whether a filter narrows the online fonts, which the panel's Clear All takes out.
    pub fn narrowed(&self) -> bool {
        self.panel.narrowed()
    }

    /// Fills `ui` with the panel, which shows its samples and filters its families as the library's
    /// `view` says. The filters the user changes in it are the library's too.
    pub fn show(&mut self, ui: &mut Ui, view: &mut LibraryView) {
        self.panel.follow_view(view);
        FontsPanelView::new(&mut self.panel).show(ui);
        if self.panel.filters_set() != &view.filters {
            view.filters.clone_from(self.panel.filters_set());
            ui.ctx().request_repaint();
        }
    }
}

/// The online fonts for the documents opened in other apps, installed through the panel.
pub struct ForDocuments<'a> {
    pub fonts: &'a mut FontsView,
    pub host: &'a Arc<Host>,
}

impl DocumentStore for ForDocuments<'_> {
    fn downloads(&self) -> Downloads {
        self.fonts.panel.downloads_for_documents()
    }

    fn install(&mut self, ctx: &Context, wanted: Vec<Wanted>, for_all: bool) {
        self.fonts.panel.install_for_document(ctx, Some(self.host), &wanted, for_all);
    }

    fn take_failed(&mut self) -> Vec<NotDownloaded> {
        self.fonts.panel.take_document_failures()
    }
}

impl OnlineStore for FontsView {
    fn installer(&self) -> &dyn Installer {
        self.installer.as_ref()
    }

    /// Through the panel, which shows the new choice at once.
    fn allow_downloads(&mut self, allowed: bool) -> Result<(), StoreError> {
        self.panel.set_downloads_allowed(allowed)
    }

    fn preview_settings_changed(&mut self) {
        self.panel.reload_preview_settings();
    }

    fn own_store(&self) -> bool {
        self.own_store
    }
}

/// The category and main script of each family `index` lists, by family name; a name in two
/// sources takes the first one's.
fn class_hints(index: &Index) -> ClassHints {
    let mut hints = ClassHints::new();
    for family in index.families() {
        let hint = (category_of(family), main_script_of(family.sample_script.as_deref()));
        if hint != (None, 0) {
            hints.entry(FamilyKey::of(&family.family)).or_insert(hint);
        }
    }
    hints
}

/// The category of an index family: symbols, maths or emoji when those are all the scripts it
/// lists, otherwise its first category.
pub(crate) fn category_of(family: &IndexFamily) -> Option<Category> {
    let has = |code: &str| family.scripts.iter().any(|have| have == code);
    if !family.scripts.is_empty() && family.scripts.iter().all(|code| matches!(code.as_str(), "Zsye" | "Zmth" | "Zsym")) {
        return Some(if has("Zsye") {
            Category::Emoji
        } else if has("Zmth") {
            Category::Maths
        } else {
            Category::Symbols
        });
    }
    match family.categories.first()?.as_str() {
        "SANS_SERIF" => Some(Category::Sans),
        "SERIF" => Some(Category::Serif),
        "DISPLAY" => Some(Category::Display),
        "HANDWRITING" => Some(Category::ScriptHandwriting),
        "MONOSPACE" => Some(Category::Mono),
        _ => None,
    }
}

/// The main-script bit of an index family's sample script; the library tells Japanese by
/// Hiragana, Chinese by Han and Korean by Hangul. 0 when there is none or the library doesn't
/// know it.
fn main_script_of(code: Option<&str>) -> u128 {
    let code = match code {
        Some("Jpan" | "Hrkt") => "Hira",
        Some("Hans" | "Hant") => "Hani",
        Some("Kore") => "Hang",
        Some(code) => code,
        None => return 0,
    };
    script_codes().find(|(have, _)| have.eq_ignore_ascii_case(code)).map_or(0, |(_, bit)| bit)
}

#[cfg(test)]
mod tests {

    use craft::font_manager::craft_font_catalog::Os;
    use craft_font_library::View;

    use super::*;

    /// The view over no installed fonts and no index.
    fn view() -> FontsView {
        let root = std::env::temp_dir().join(format!("fontcraft-fonts-view-{}", std::process::id()));
        let catalog = Arc::new(Catalog::new(FontEnv { os: Os::Unix, root, ..FontEnv::default() }).with_font_service(false));
        let watch = catalog.watch(CATALOG_WATCH, |_| {});
        let installer: Arc<dyn Installer> = Arc::new(NoStore);
        let panel = FontsPanel::new(Options::new(catalog, Arc::clone(&installer), Err("no index".to_owned())));
        FontsView {
            panel,
            installer,
            collections: Arc::from(Vec::new()),
            hints: Arc::new(ClassHints::new()),
            _watch: watch,
            opened: None,
            own_store: false,
        }
    }

    /// A portable place in a new folder, and the user's font store with `old` as its settings.
    fn portable_over(what: &str, old: Option<&str>) -> (DataPlace, FontEnv, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("fontcraft-portable-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (config, local) = (root.join("config"), root.join("local"));
        let store = local.join("Craft Fonts");
        std::fs::create_dir_all(&store).expect("the user's store is made");
        if let Some(old) = old {
            std::fs::write(store.join(STORE_SETTINGS), old).expect("the settings are written");
        }
        let place = DataPlace::At { library: config.join("library"), cache: None, activation: None, portable: Some(config.clone()) };
        let env = FontEnv { os: Os::Windows, local_app_data: Some(local), ..FontEnv::default() };
        (place, env, config.join("fonts"))
    }

    #[test]
    fn a_portable_copy_keeps_the_download_settings_the_user_s_store_had() {
        let off = r#"{"network":"off","user_sources":[]}"#;
        let (place, env, own) = portable_over("off", Some(off));
        assert_eq!(default_network(&place, &env), Network::On, "the saved file decides, not the default");
        assert_eq!(std::fs::read_to_string(own.join(STORE_SETTINGS)).expect("the settings were taken over"), off);

        // The copy's own choice is never replaced by the old file again.
        std::fs::write(own.join(STORE_SETTINGS), "{}").expect("a choice is saved");
        default_network(&place, &env);
        assert_eq!(std::fs::read_to_string(own.join(STORE_SETTINGS)).expect("the settings stay"), "{}");

        let (place, env, own) = portable_over("none", None);
        assert_eq!(default_network(&place, &env), Network::On);
        assert!(!own.join(STORE_SETTINGS).exists(), "nothing to take over");

        let (place, env, own) = portable_over("named", Some(off));
        let named = FontEnv { font_store: Some(own.clone()), ..env };
        assert_eq!(default_network(&place, &named), Network::On);
        assert!(!own.join(STORE_SETTINGS).exists(), "a store the variable names keeps its own settings");
    }

    #[test]
    fn downloads_stay_off_while_the_user_s_store_settings_cannot_be_taken_over() {
        let (place, env, own) = portable_over("unreadable", None);
        // A folder in the settings' place can't be read as a file.
        let store = font_store_dir(&env).expect("the user's store");
        std::fs::create_dir(store.join(STORE_SETTINGS)).expect("a folder is made");
        assert_eq!(default_network(&place, &env), Network::Off);
        assert!(!own.join(STORE_SETTINGS).exists());

        std::fs::remove_dir(store.join(STORE_SETTINGS)).expect("the folder goes");
        std::fs::write(store.join(STORE_SETTINGS), "{}").expect("the settings are written");
        assert_eq!(default_network(&place, &env), Network::On, "the next start tries again");
        assert!(own.join(STORE_SETTINGS).exists());
    }

    #[test]
    fn the_sidebar_opens_the_catalogue_at_its_collection_and_keeps_the_user_s_source_choice() {
        let google = Place::Catalogue { source: Some("google/fonts".to_owned()) };
        let mut fonts = view();
        fonts.follow(&google);
        assert_eq!(fonts.panel.source(), Some("google/fonts"));
        fonts.panel.set_source(Some("notofonts"));
        fonts.follow(&google);
        assert_eq!(fonts.panel.source(), Some("notofonts"), "the panel keeps the user's own choice while the place stays");
        fonts.follow(&Place::Library(View::All));
        fonts.follow(&google);
        assert_eq!(fonts.panel.source(), Some("google/fonts"), "opening the collection again shows it");
        fonts.follow(&Place::Catalogue { source: None });
        assert_eq!(fonts.panel.source(), None, "the catalogue row shows every source");
    }
}
