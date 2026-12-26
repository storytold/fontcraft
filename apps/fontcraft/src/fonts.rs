//! The font browser: the Fonts panel (`remote`) over the installed fonts and the suite's font store.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use craft::egui::{Context, Ui};
use craft::font_manager::craft_font_catalog::Watch;
use craft::font_manager::store::{Installer, NoStore, StoreError, SuiteStore};
use craft::font_manager::{Catalog, FontEnv};
use craft::font_store::{Family as IndexFamily, Index, Network};
use craft_font_library::traits::script_codes;
use craft_font_library::{Category, ClassHints, FamilyKey};

use crate::library::Place;
use crate::library::sources::Collection;
use crate::prefs::DataPlace;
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
}

impl FontsView {
    /// The panel over the process's font catalog and the user's font store, with the catalogue
    /// filtered to the interface language `language`. Font downloads are allowed until the user
    /// turns them off in the store's shared setting; previews and installs use the preview service
    /// craft-font-store finds configured (its environment variable or the user's setting), else the
    /// suite's mirror.
    pub fn new(ctx: &Context, language: &str, place: &DataPlace) -> Self {
        let catalog = catalog(place);
        catalog.scan_in_background();
        let installer: Arc<dyn Installer> = match SuiteStore::for_user(Arc::clone(&catalog)) {
            Some(store) => Arc::new(store.with_default_preview_service(SUITE_FONT_MIRROR).with_default_network(Network::On)),
            None => {
                log::warn!("no folder for the suite's font store: fonts can't be installed");
                Arc::new(NoStore)
            }
        };
        FontsView::over(ctx, language, catalog, installer)
    }

    /// The panel over the fonts of `catalog` and the font store `installer`, with the catalogue of
    /// the store's indexes filtered to the interface language `language`.
    pub(crate) fn over(ctx: &Context, language: &str, catalog: Arc<Catalog>, installer: Arc<dyn Installer>) -> Self {
        let index = installer.indexes().map_err(|e| e.to_string());
        let collections: Arc<[Collection]> = index.as_ref().map_or_else(
            |_| Arc::from(Vec::new()),
            |index| index.sources().iter().map(|s| Collection { id: s.id.clone(), name: s.name.clone(), families: s.families }).collect(),
        );
        let hints = Arc::new(index.as_ref().map_or_else(|_| ClassHints::new(), class_hints));
        let mut panel = FontsPanel::new(Options::new(Arc::clone(&catalog), Arc::clone(&installer), index));
        panel.use_default_filters(language);
        // Downloads are allowed in Settings › Online; the panel still asks where an install needs it.
        panel.show_downloads_switch(false);
        let wake = ctx.clone();
        let watch = catalog.watch(CATALOG_WATCH, move |_| wake.request_repaint());
        FontsView { panel, installer, collections, hints, _watch: watch, opened: None }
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

    /// Fills `ui` with the panel.
    pub fn show(&mut self, ui: &mut Ui) {
        FontsPanelView::new(&mut self.panel).show(ui);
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
fn category_of(family: &IndexFamily) -> Option<Category> {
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
        FontsView { panel, installer, collections: Arc::from(Vec::new()), hints: Arc::new(ClassHints::new()), _watch: watch, opened: None }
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
