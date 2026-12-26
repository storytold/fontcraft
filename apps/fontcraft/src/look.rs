//! The suite's appearance: the theme, mode, contrast and sizes the user chose in any Craft app
//! (`selection.json` of the suite folder), this app's own choice over the suite's, followed while the
//! app runs. The app writes it through the Appearance group of the settings and the follow's theme
//! imports; fields nobody chose show the app's defaults.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use craft::egui::Context;
use craft::theme::{AppDefaults, AppId, AppSizes, ColorToken, ComponentSet, ModeChoice, Rgba, Size, ThemeDef, ThemeId, ThemePair, builtins};
use craft::theme_store::{AppearanceAction, AppearanceDraft, SUITE_DIR_ENV, SelectionChange, SuiteClient, SuiteDir, SuiteView, SuiteWatch, Target};
use craft::ui::runtime::env::RootEnv;
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::shell::SuiteFollow;
use craft::ui::style::ScrollBarRest;

use crate::prefs::DataPlace;

/// The theme the window shows while nobody chose one: Graphite, a quiet neutral theme for a
/// designer's tool.
const DEFAULT_THEME: &str = "craft.graphite";

/// Graphite's edge lines in light and dark mode, a step further from its surfaces than its own:
/// the lines between the panes have to part them clearly in both modes.
const GRAPHITE_EDGES: (Rgba, Rgba) = (Rgba::rgb(0xbc, 0xbc, 0xc3), Rgba::rgb(0x5a, 0x5a, 0x63));

/// Graphite with the app's edge lines, built once.
fn graphite() -> Option<&'static Arc<ThemeDef>> {
    static GRAPHITE: LazyLock<Option<Arc<ThemeDef>>> = LazyLock::new(|| {
        let mut def = builtins().iter().find(|def| def.id.as_str() == DEFAULT_THEME)?.clone();
        def.pins.light.colors.insert(ColorToken::LineBorder, GRAPHITE_EDGES.0);
        def.pins.dark.colors.insert(ColorToken::LineBorder, GRAPHITE_EDGES.1);
        Some(Arc::new(def))
    });
    GRAPHITE.as_ref()
}

/// The app's size overrides: buttons with the controls' corners rather than pills, and in the
/// comfortable size set slightly lower controls and list rows and slightly smaller body text.
const SIZES: &[u8] = include_bytes!("sizes.json");

/// The size overrides, parsed once: the root keeps one `Arc`, so the runtime's caches, which key
/// on its identity, resolve once.
fn app_sizes() -> &'static Arc<AppSizes> {
    static SIZES_ONCE: LazyLock<Arc<AppSizes>> = LazyLock::new(|| Arc::new(AppSizes::parse_or_default(SIZES)));
    &SIZES_ONCE
}

/// What the window shows for each suite field nobody chose.
fn defaults() -> AppDefaults {
    AppDefaults {
        theme: ThemePair::same(ThemeId::parse(DEFAULT_THEME).unwrap_or_else(|_| ThemeId::suite_default())),
        mode: ModeChoice::System,
        size: Size::Comfortable,
        sizes: (**app_sizes()).clone(),
        set: ComponentSet::default(),
    }
}

/// The suite's selection as the root values the runtime reads: craft-libs' follow of this app's
/// choice, with Graphite's edges and the app's sizes over it.
pub struct SuiteLook {
    /// `None` only if the app's id were malformed: the window then shows the suite's default theme with the app's sizes.
    follow: Option<SuiteFollow>,
    /// The root before the follow applies the selection: the app's size overrides and scroll bars.
    base: RootEnv,
}

impl SuiteLook {
    /// Follows the suite folder on a worker thread, which repaints `ctx` when the selection changes.
    /// A portable copy has a theme folder of its own in its settings folder, so it neither shows nor
    /// changes what the other Craft apps on the computer use. The suite's environment variable
    /// names another folder for both.
    pub fn open(ctx: &Context, place: &DataPlace) -> Self {
        let dir = own_themes(place, std::env::var_os(SUITE_DIR_ENV).is_some()).map_or_else(|| SuiteDir::resolve(false), SuiteDir::at);
        let wake = ctx.clone();
        let client = SuiteClient::new(SuiteWatch::start(dir, move || wake.request_repaint()));
        SuiteLook::with(app_id().map(|app| SuiteFollow::new(client, app, defaults())))
    }

    /// A suite kept in memory, for tests.
    #[cfg(test)]
    pub fn memory() -> Self {
        SuiteLook::with(app_id().map(|app| SuiteFollow::new(SuiteClient::memory(), app, defaults())))
    }

    fn with(follow: Option<SuiteFollow>) -> Self {
        let mut base = RootEnv::new();
        base.sizes = Arc::clone(app_sizes());
        // Scroll bars stay at their whole width, so they don't grow and shrink as the pointer passes.
        base.values.set(ScrollBarRest::Solid);
        SuiteLook { follow, base }
    }

    /// The suite as the Appearance group reads it, with the changes on their way applied. A size
    /// set nobody chose shows as the app's own, which the window uses, rather than the group's
    /// fallback.
    pub fn view(&self) -> Option<SuiteView> {
        let mut view = self.follow.as_ref()?.view();
        view.shown.size = view.shown.size.or(Some(Size::Comfortable));
        Some(view)
    }

    /// Writes the Appearance group's draft; it shows in the window once the suite accepts it.
    pub fn commit(&mut self, draft: AppearanceDraft) {
        if let Some(follow) = &mut self.follow {
            follow.commit(draft);
        }
    }

    /// Shows `draft` over the selection in this app without writing it; `None` shows the selection again. The settings
    /// set it while the Appearance group shows, so a theme imported meanwhile lands in the group
    /// ([`commit_imported`](Self::commit_imported)) rather than in the "Theme installed" question.
    pub fn preview(&mut self, draft: Option<&AppearanceDraft>) {
        if let Some(follow) = &mut self.follow {
            follow.preview(draft);
        }
    }

    /// Writes the theme the last import installed while a preview was set to `target`, as the group's pick of it
    /// would. Returns whether there was one.
    pub fn commit_imported(&mut self, target: Target) -> bool {
        let Some(follow) = &mut self.follow else { return false };
        let Some(id) = follow.take_imported() else { return false };
        let view = follow.view();
        let edited = if target == Target::AllApps { view.suite } else { view.shown };
        let mode = edited.mode.unwrap_or(ModeChoice::System);
        let change = follow
            .client()
            .preview(&id)
            .map_or_else(|| SelectionChange::use_modes(id.clone(), true, true), |theme| SelectionChange::pick_theme(&theme).showing(mode));
        follow.commit(AppearanceDraft { target, same_as_all_apps: false, change });
        true
    }

    /// Runs the Appearance group's Import, Remove or Favorite.
    pub fn run(&mut self, action: AppearanceAction) {
        if let Some(follow) = &mut self.follow {
            follow.run(action);
        }
    }

    /// The root this frame starts from, before [`frame`](Self::frame) applies the selection.
    pub fn root(&self) -> RootEnv {
        self.base.clone()
    }

    /// The follow's work for a frame on `input`, whose root came from [`root`](Self::root): the
    /// selection, theme imports and removals, and `.crafttheme` drops. Graphite, shown, gets the
    /// app's edge lines, also where it stands in for a chosen theme the suite can't load.
    pub fn frame(&mut self, ctx: &Context, input: &mut FrameInput) {
        let Some(follow) = &mut self.follow else { return };
        follow.frame(ctx, input);
        if input.root.theme_id().as_str() == DEFAULT_THEME
            && let Some(def) = graphite()
        {
            input.root.set_library_theme(Arc::clone(def));
        }
    }

    /// Takes the `.crafttheme` files dropped on a window from `output`, before the app reads it.
    pub fn take_dropped(&mut self, output: &mut FrameOutput) {
        if let Some(follow) = &mut self.follow {
            follow.take_dropped(output);
        }
    }
}

/// The app's id in the suite's selection: its `AppInfo::id`.
fn app_id() -> Option<AppId> {
    AppId::parse(crate::prefs::SETTINGS_ID).inspect_err(|e| log::error!("the app id doesn't parse: {e}")).ok()
}

/// The themes folder of a portable copy, unless the environment variable has `named` another.
fn own_themes(place: &DataPlace, named: bool) -> Option<PathBuf> {
    place.portable().filter(|_| !named).map(|dir| dir.join("themes"))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use craft::theme::{AppSizes, ThemeId};
    use craft::theme_store::{AppearanceDraft, SelectionChange, Target};
    use craft::ui::runtime::env::Env;
    use craft::ui::runtime::frame::FrameInput;
    use craft::ui::style::ScrollBarRest;
    use craft::ui::testing::Fixture;

    use super::own_themes;
    use crate::prefs::DataPlace;

    #[test]
    fn a_portable_copy_has_its_own_themes_unless_the_variable_names_a_folder() {
        let place = |portable| DataPlace::At { library: PathBuf::from("library"), cache: None, activation: None, portable };
        let portable = place(Some(PathBuf::from("config")));
        assert_eq!(own_themes(&portable, false), Some(Path::new("config").join("themes")));
        assert_eq!(own_themes(&portable, true), None);
        assert_eq!(own_themes(&place(None), false), None);
    }

    /// A path the framework doesn't know would be dropped silently at run time.
    #[test]
    fn size_overrides_parse() {
        assert!(AppSizes::parse(super::SIZES).is_ok());
    }

    #[test]
    fn scroll_bars_keep_their_whole_width_away_from_the_pointer() {
        let shown = Rc::new(Cell::new(ScrollBarRest::Thin));
        let seen = Rc::clone(&shown);
        let mut fx = Fixture::new(move |ui| seen.set(Env::of(ui).get::<ScrollBarRest>()));
        fx.root(super::SuiteLook::memory().root()).settle();
        assert_eq!(shown.get(), ScrollBarRest::Solid);
    }

    #[test]
    fn scroll_bars_keep_their_whole_width_once_a_theme_is_applied() {
        let fx = Fixture::new(|_| {});
        let mut look = super::SuiteLook::memory();
        let draft = AppearanceDraft {
            target: Target::AllApps,
            same_as_all_apps: false,
            change: SelectionChange::use_modes(ThemeId::suite_default(), true, true),
        };
        for draft in [None, Some(&draft)] {
            look.preview(draft);
            let mut input = FrameInput::new(look.root());
            look.frame(fx.ctx(), &mut input);
            let shown = Rc::new(Cell::new(ScrollBarRest::Thin));
            let seen = Rc::clone(&shown);
            Fixture::new(move |ui| seen.set(Env::of(ui).get::<ScrollBarRest>())).root(input.root).settle();
            assert_eq!(shown.get(), ScrollBarRest::Solid);
        }
    }
}
