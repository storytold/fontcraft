//! The menu bar: the app's menus as craft-menu's model, each item one of the app's or the
//! framework's commands. macOS shows them in the system menu bar; Windows and Linux, and macOS
//! when the system refuses the menus, draw them at the top of the window.

use std::sync::Arc;

use craft::egui::{Context, Ui};
use craft::i18n::{I18n, Lang};
use craft::menu::{
    Gate, Item, ItemRole, ItemState, LanguageLabels, LayoutOptions, Menu, MenuBar, MenuBarUi, MenuRole, NativeMenu, Node, Target, apply_keymap,
    apply_state, layout, mac, mac_layout,
};
use craft::ui::contract::{ShowContainer as _, Tracked};
use craft::ui::layout_components::Stack;
use craft::ui::runtime::commands::{self, CommandRef, EditCommands, FireSource, QuitCommand};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::windows::WindowHost;

use crate::language::Language;
use crate::library::commands::LibraryCommand;
use crate::words::LibraryWords;

/// The menus, built in the first pass, when the runtime knows the commands' labels.
pub struct Menus {
    i18n: Arc<I18n>,
    lang: Lang,
    built: Option<Built>,
    /// The language changed since the menus were built: their labels are built again.
    relabel: bool,
}

/// The menus once built.
struct Built {
    /// The app's menus before the platform's layout, for the native bar.
    model: Tracked<MenuBar>,
    /// The system menu bar; `None` off macOS and when the system refused it.
    native: Option<NativeMenu>,
    /// The menus laid out for the window, while there is no native bar.
    drawn: Option<Tracked<MenuBar>>,
}

impl Menus {
    /// Menus whose layout labels (`Quit {app}`, `Preferences…`) come from `i18n` in `lang`.
    pub fn new(i18n: Arc<I18n>, lang: Lang) -> Self {
        Menus { i18n, lang, built: None, relabel: false }
    }

    /// Labels the menus in `lang` from the next pass on.
    pub fn relabel(&mut self, lang: Lang) {
        self.lang = lang;
        self.relabel = true;
    }

    /// Once a pass, before the window shows: builds the menus the first time, or again in a new
    /// language, then brings their states up to date and, on macOS, fires what the system menu
    /// bar chose. `language` gives the Language submenu.
    pub fn frame(&mut self, ui: &Ui, language: &Language) {
        let ctx = ui.ctx();
        let i18n = Arc::clone(&self.i18n);
        let lang = self.lang;
        let label = move |english: &'static str| i18n.t(lang, english).to_owned();
        let options = LayoutOptions::new(crate::NAME).label(&label);
        let target = Target::of_shell(Env::of(ui).view().shell());
        let fresh = || {
            let env = Env::of(ui);
            model(ctx, &env.words::<LibraryWords>(), Some(language.submenu(&env.words::<LanguageLabels>())))
        };
        if std::mem::take(&mut self.relabel)
            && let Some(built) = &mut self.built
        {
            let model = fresh();
            if let Some(drawn) = &mut built.drawn {
                drawn.edit(|bar| *bar = layout(&model, target, &options).bar);
            }
            // The native bar lays the menus out again once the model's revision moves.
            built.model.edit(|bar| *bar = model);
        }
        let built = self.built.get_or_insert_with(|| {
            let model = fresh();
            let native = mac::install(ctx, &mac_layout(&model, &options).bar);
            let drawn = native.is_none().then(|| Tracked::new(layout(&model, target, &options).bar));
            Built { model: Tracked::new(model), native, drawn }
        });
        if let Some(drawn) = &mut built.drawn {
            // A radio row shows the model's mark, so the model follows the commands.
            apply_state(drawn, |command| state(ctx, command));
        }
        if let Some(native) = &mut built.native {
            native.poll(ctx);
            native.set_gate(gate(ctx));
            for command in native.take_clicks(ctx) {
                commands::fire(ctx, command, FireSource::Menu);
            }
            if let Some(keymap) = commands::keymap(ctx) {
                apply_keymap(&mut built.model, &keymap);
            }
            apply_state(&mut built.model, |command| state(ctx, command));
            let model = &built.model;
            for clash in native.sync_with(model, || mac_layout(model, &options)) {
                log::info!("menu: {} is {} on macOS and {} in the app; {}", clash.shortcut, clash.system, clash.command.id, clash.resolution);
            }
        }
    }

    /// Whether the window draws the menu bar: there is no native one.
    pub fn drawn(&self) -> bool {
        self.built.as_ref().is_none_or(|built| built.drawn.is_some())
    }

    /// Draws the menu bar in the window, when there is no native one.
    pub fn show(&self, ui: &mut Ui) {
        if let Some(drawn) = self.built.as_ref().and_then(|built| built.drawn.as_ref()) {
            Stack::new().show(ui, |ui, _| {
                MenuBarUi::new(drawn).show(ui);
            });
        }
    }
}

/// What holds the system menu bar's shortcuts back: a text field that has the keys. Without one they
/// reach the window as key presses, so a command knows where the keys are, as on every platform.
pub(crate) fn gate(ctx: &Context) -> Gate {
    Gate::default().text_editing(WindowHost::of(ctx).typing())
}

/// The state `command` shows in the menus: the runtime's.
fn state(ctx: &Context, command: &CommandRef) -> ItemState {
    let resolved = commands::resolve(ctx, command.clone());
    ItemState::default().enabled(resolved.enabled).checked(resolved.checked)
}

/// The app's menus, with the `language` submenu when there is one. The layouts move About,
/// Settings, Language and Quit where the platform keeps them.
fn model(ctx: &Context, words: &LibraryWords, language: Option<Node>) -> MenuBar {
    let item = |command: CommandRef| -> Node {
        let label = commands::resolve(ctx, command.clone()).label.to_string();
        Item::new(command, label).into()
    };
    let library = |command: LibraryCommand| item(command.into());
    let tagged = |command: CommandRef, role: ItemRole| match item(command) {
        Node::Item(it) => it.role(role).into(),
        other => other,
    };
    let kind = |command: LibraryCommand, radio: bool| match library(command) {
        Node::Item(it) if radio => it.radio(false).into(),
        Node::Item(it) => it.check(false).into(),
        other => other,
    };
    // macOS keeps Settings in the app menu, where the layout moves the item tagged with its role;
    // Windows and Linux list it in File, before Quit.
    let mac = cfg!(target_os = "macos");
    let mut file = vec![
        library(LibraryCommand::AddFolder),
        library(LibraryCommand::ImportFonts),
        library(LibraryCommand::Rescan),
        Node::Separator,
        library(LibraryCommand::NewCollection),
        library(LibraryCommand::NewTag),
        library(LibraryCommand::NewSmartFilter),
        library(LibraryCommand::SaveSearch),
        library(LibraryCommand::EditRules),
        Node::Separator,
        library(LibraryCommand::ExportCollection),
        Node::Separator,
        library(LibraryCommand::PrintSpecimen),
        library(LibraryCommand::PrintComparison),
        Node::Separator,
    ];
    if !mac {
        file.push(library(LibraryCommand::Settings));
        file.push(Node::Separator);
    }
    file.push(tagged(QuitCommand::Quit.into(), ItemRole::Quit));
    let mut edit = vec![
        library(LibraryCommand::CopyFamilyName),
        Node::Separator,
        item(EditCommands::Undo.into()),
        item(EditCommands::Redo.into()),
        library(LibraryCommand::UndoTrash),
        Node::Separator,
    ];
    edit.extend([EditCommands::Cut, EditCommands::Copy, EditCommands::Paste, EditCommands::SelectAll].map(|command| item(command.into())));
    edit.extend([Node::Separator, library(LibraryCommand::Find), library(LibraryCommand::ClearSearch), library(LibraryCommand::RenamePlace)]);
    if mac {
        edit.push(tagged(LibraryCommand::Settings.into(), ItemRole::Settings));
        edit.extend(language);
    }
    let view = vec![
        kind(LibraryCommand::ShowList, true),
        kind(LibraryCommand::ShowTiles, true),
        Node::Separator,
        kind(LibraryCommand::ToggleSidebar, false),
        kind(LibraryCommand::ToggleFilters, false),
        kind(LibraryCommand::ShowDetails, false),
        kind(LibraryCommand::WidenDetails, false),
        kind(LibraryCommand::Compare, false),
        Node::Separator,
        library(LibraryCommand::ClearFilters),
        Node::Separator,
        library(LibraryCommand::ZoomIn),
        library(LibraryCommand::ZoomOut),
        library(LibraryCommand::ResetPreview),
        kind(LibraryCommand::SwapColours, false),
        kind(LibraryCommand::RightToLeft, false),
    ];
    let fonts = vec![
        library(LibraryCommand::BrowseFreeFonts),
        Node::Separator,
        library(LibraryCommand::Activate),
        library(LibraryCommand::Deactivate),
        library(LibraryCommand::ToggleFavourite),
        library(LibraryCommand::CompareFamilies),
        library(LibraryCommand::RevealFile),
        Node::Separator,
        library(LibraryCommand::DeactivateAll),
        Node::Separator,
        library(LibraryCommand::RetryActivation),
        library(LibraryCommand::ForgetMissing),
        library(LibraryCommand::ResolveDuplicates),
        library(LibraryCommand::ShowDuplicateFiles),
        Node::Separator,
        library(LibraryCommand::MoveToTrash),
        Node::Separator,
        library(LibraryCommand::CleanFontCaches),
    ];
    let help = vec![
        library(LibraryCommand::SearchGuide),
        library(LibraryCommand::KeyboardShortcuts),
        library(LibraryCommand::CheckForUpdates),
        tagged(LibraryCommand::About.into(), ItemRole::About),
    ];
    MenuBar::new(vec![
        Menu::new(words.file_menu.as_str(), file).english("File").role(MenuRole::File),
        Menu::new(words.edit_menu.as_str(), edit).english("Edit").role(MenuRole::Edit),
        Menu::new(words.view_menu.as_str(), view).english("View").role(MenuRole::View),
        Menu::new(words.fonts_menu.as_str(), fonts).english("Fonts"),
        Menu::new(words.help.as_str(), help).english("Help").role(MenuRole::Help),
    ])
}

/// Where each command of the menus is, as the shortcuts list groups it: the menu's title, the
/// submenus' and the item's label, as shown. A command in two places keeps the first.
pub(crate) fn paths(ctx: &Context, words: &LibraryWords) -> Vec<(CommandRef, Vec<String>)> {
    fn walk(nodes: &[Node], above: &[String], paths: &mut Vec<(CommandRef, Vec<String>)>) {
        for node in nodes {
            match node {
                Node::Item(item) if !paths.iter().any(|(command, _)| *command == item.command) => {
                    paths.push((item.command.clone(), [above, std::slice::from_ref(&item.label)].concat()));
                }
                Node::Submenu { label, children, .. } => walk(children, &[above, std::slice::from_ref(label)].concat(), paths),
                _ => {}
            }
        }
    }
    let mut paths = Vec::new();
    for menu in model(ctx, words, None).menus {
        walk(&menu.children, &[menu.title], &mut paths);
    }
    paths
}
