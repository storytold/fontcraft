//! Cleaning other apps' font caches: the lists of fonts Adobe apps, Microsoft Office,
//! QuarkXPress and Affinity keep for themselves, and the user's own fontconfig cache on Linux.
//! When a font is missing from an app's font menu or shows wrong, cleaning its cache usually
//! helps; the app builds it again the next time it starts. The cache files go to the system's
//! Trash, never deleted, and only paths from [`RULES`] are touched: never fonts, preferences or
//! documents. Caches that need administrator rights are named and left alone.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use craft::egui::{Context, Ui};
use craft::i18n::Format;
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogHost, DialogId, DialogResult, DialogStack, StackDialog, StandardPrompt, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::words::CommonWords;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;

use super::Library;
use super::trash::{SystemTrash, Trasher};
use crate::scrolls;
use crate::words::LibraryWords;

/// The key of the Clean Font Caches dialog.
const DIALOG_KEY: &str = "clean-font-caches";

/// An app whose font cache the dialog offers to clean.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CacheApp {
    Adobe,
    Office,
    Quark,
    Affinity,
    /// The fontconfig cache most Linux apps share.
    Fontconfig,
}

impl CacheApp {
    const ALL: [CacheApp; 5] = [CacheApp::Adobe, CacheApp::Office, CacheApp::Quark, CacheApp::Affinity, CacheApp::Fontconfig];

    fn name(self, words: &LibraryWords) -> &Label {
        match self {
            CacheApp::Adobe => &words.caches_adobe,
            CacheApp::Office => &words.caches_office,
            CacheApp::Quark => &words.caches_quark,
            CacheApp::Affinity => &words.caches_affinity,
            CacheApp::Fontconfig => &words.caches_fontconfig,
        }
    }

    fn about(self, words: &LibraryWords) -> &Label {
        match self {
            CacheApp::Adobe => &words.caches_adobe_about,
            CacheApp::Office => &words.caches_office_about,
            CacheApp::Quark => &words.caches_quark_about,
            CacheApp::Affinity => &words.caches_affinity_about,
            CacheApp::Fontconfig => &words.caches_fontconfig_about,
        }
    }

    /// The programs of the app, by their process names, with the names the dialog shows: an app
    /// that is open writes its cache again.
    fn programs(self) -> &'static [(Program, &'static str)] {
        use Program::{Has, Is};
        match self {
            CacheApp::Adobe => &[
                (Has("photoshop"), "Photoshop"),
                (Has("illustrator"), "Illustrator"),
                (Has("indesign"), "InDesign"),
                (Has("incopy"), "InCopy"),
                (Has("acrobat"), "Acrobat"),
                (Is("acrord32.exe"), "Acrobat Reader"),
                (Is("afterfx.exe"), "After Effects"),
                (Has("after effects"), "After Effects"),
                (Has("premiere pro"), "Premiere Pro"),
            ],
            CacheApp::Office => &[
                (Is("winword.exe"), "Word"),
                (Is("excel.exe"), "Excel"),
                (Is("powerpnt.exe"), "PowerPoint"),
                (Is("outlook.exe"), "Outlook"),
                (Is("microsoft word"), "Word"),
                (Is("microsoft excel"), "Excel"),
                (Is("microsoft powerpoint"), "PowerPoint"),
                (Is("microsoft outlook"), "Outlook"),
            ],
            CacheApp::Quark => &[(Has("quarkxpress"), "QuarkXPress")],
            CacheApp::Affinity => &[
                (Has("affinity"), "Affinity"),
                (Is("designer.exe"), "Affinity Designer"),
                (Is("photo.exe"), "Affinity Photo"),
                (Is("publisher.exe"), "Affinity Publisher"),
            ],
            CacheApp::Fontconfig => &[],
        }
    }
}

/// How a process name, lower case, names a program.
#[derive(Clone, Copy, Debug)]
enum Program {
    /// The name holds these words: macOS names apps with their version ("Adobe Photoshop 2025").
    Has(&'static str),
    /// The name is this one.
    Is(&'static str),
}

impl Program {
    fn names(self, process: &str) -> bool {
        match self {
            Program::Has(part) => process.contains(part),
            Program::Is(name) => process == name,
        }
    }
}

/// The system font caches that need administrator rights, which the dialog names and leaves alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminCache {
    /// The macOS font database (`atsutil databases -remove`).
    MacDatabase,
    /// The Windows Font Cache service's files.
    WindowsService,
    /// The system's fontconfig cache under `/var/cache/fontconfig`.
    SystemFontconfig,
}

impl AdminCache {
    fn of(os: Os) -> &'static [AdminCache] {
        match os {
            Os::Mac => &[AdminCache::MacDatabase],
            Os::Windows => &[AdminCache::WindowsService],
            Os::Linux => &[AdminCache::SystemFontconfig],
        }
    }

    fn name(self, words: &LibraryWords) -> &Label {
        match self {
            AdminCache::MacDatabase => &words.caches_admin_mac,
            AdminCache::WindowsService => &words.caches_admin_windows,
            AdminCache::SystemFontconfig => &words.caches_admin_linux,
        }
    }
}

/// The system whose folder layout a rule is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    const THIS: Os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Linux
    };
}

/// The folders the cache paths start from, and the system they are laid out for.
#[derive(Clone, Debug)]
pub struct Places {
    os: Os,
    home: Option<PathBuf>,
    /// `%LOCALAPPDATA%` on Windows.
    local: Option<PathBuf>,
    /// `%APPDATA%` on Windows.
    roaming: Option<PathBuf>,
    /// `$XDG_CACHE_HOME`, or `~/.cache`.
    cache: Option<PathBuf>,
}

impl Places {
    /// The folders of this computer's user.
    pub fn of_this_computer() -> Places {
        let dir = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
        let home = dir("HOME").or_else(|| dir("USERPROFILE"));
        let cache = dir("XDG_CACHE_HOME").or_else(|| home.as_ref().map(|home| home.join(".cache")));
        Places { os: Os::THIS, home, local: dir("LOCALAPPDATA"), roaming: dir("APPDATA"), cache }
    }

    /// The folders of a user whose home is `home`, laid out as on `os`.
    #[cfg(test)]
    pub fn under(os: Os, home: &Path) -> Places {
        let app_data = home.join("AppData");
        Places {
            os,
            home: Some(home.to_path_buf()),
            local: Some(app_data.join("Local")),
            roaming: Some(app_data.join("Roaming")),
            cache: Some(home.join(".cache")),
        }
    }

    fn base(&self, base: Base) -> Option<&Path> {
        match base {
            Base::Home => self.home.as_deref(),
            Base::Local => self.local.as_deref(),
            Base::Roaming => self.roaming.as_deref(),
            Base::Cache => self.cache.as_deref(),
        }
    }
}

/// The folder a rule's path starts from.
#[derive(Clone, Copy, Debug)]
enum Base {
    Home,
    Local,
    Roaming,
    Cache,
}

/// What a rule takes under its folder.
#[derive(Clone, Copy, Debug)]
enum Under {
    /// The folder itself, whole.
    Whole,
    /// What `picks` take, in the folder's entries whose lower-case names hold one of `within`
    /// and up to `depth` folders below them. A taken folder is taken whole.
    Walk { within: &'static [&'static str], depth: u8, picks: &'static [Pick] },
}

/// A file or folder a walk takes, by its lower-case name.
#[derive(Clone, Copy, Debug)]
enum Pick {
    /// Files whose names start with the first and end with the second.
    Files(&'static str, &'static str),
    /// Folders with this name.
    Folder(&'static str),
    /// Files or folders with this name.
    Named(&'static str),
    /// Files or folders whose names, without spaces, dots, dashes and underscores, hold both
    /// "font" and "cache".
    FontCacheNamed,
}

impl Pick {
    fn takes(self, name: &str, folder: bool) -> bool {
        match self {
            Pick::Files(start, end) => !folder && name.starts_with(start) && name.ends_with(end),
            Pick::Folder(want) => folder && name == want,
            Pick::Named(want) => name == want,
            Pick::FontCacheNamed => {
                let bare: String = name.chars().filter(|c| !matches!(c, ' ' | '.' | '-' | '_')).collect();
                bare.contains("font") && bare.contains("cache")
            }
        }
    }
}

/// Names a walk never takes or enters: Adobe Fonts activated through Creative Cloud live in
/// CoreSync and LiveType, and InDesign keeps unsaved documents in "InDesign Recovery".
const KEEP: [&str; 3] = ["coresync", "livetype", "recovery"];

/// Where an app keeps its font cache on one system.
struct Rule {
    app: CacheApp,
    os: Os,
    base: Base,
    path: &'static [&'static str],
    under: Under,
}

/// Adobe's font lists: `AdobeFnt*.lst`, one per app and version in its settings folders, and
/// Photoshop's "CT Font Cache" folder.
const ADOBE_PICKS: &[Pick] = &[Pick::Files("adobefnt", ".lst"), Pick::Folder("ct font cache")];
/// InDesign's font caches among its other caches: only the parts named as font or type caches.
const INDESIGN_PICKS: &[Pick] = &[
    Pick::Files("adobefnt", ".lst"),
    Pick::Named("typequestcache"),
    Pick::Named("fontmaskcache"),
    Pick::Named("fontclassificationcache.txt"),
    Pick::Named("adobefontlist.lst"),
];
/// Folders whose names hold "adobe".
const ADOBE: &[&str] = &["adobe"];

/// Every cache path the dialog may offer. Each entry says where it comes from.
const RULES: &[Rule] = &[
    // Adobe's font troubleshooting guides: delete the AdobeFnt*.lst font lists from the apps'
    // settings folders under %APPDATA%\Adobe and %LOCALAPPDATA%\Adobe; Photoshop's guide adds
    // its "CT Font Cache" folder in %APPDATA%\Adobe\Adobe Photoshop <version>.
    Rule {
        app: CacheApp::Adobe,
        os: Os::Windows,
        base: Base::Roaming,
        path: &[],
        under: Under::Walk { within: ADOBE, depth: 6, picks: ADOBE_PICKS },
    },
    Rule { app: CacheApp::Adobe, os: Os::Windows, base: Base::Local, path: &[], under: Under::Walk { within: ADOBE, depth: 6, picks: ADOBE_PICKS } },
    // The same guides for macOS: the lists under ~/Library/Application Support/Adobe and the
    // apps' settings folders in ~/Library/Preferences ("Adobe Illustrator <n> Settings",
    // "Adobe InDesign"), and Photoshop's "CT Font Cache" under Application Support.
    Rule {
        app: CacheApp::Adobe,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Application Support"],
        under: Under::Walk { within: ADOBE, depth: 6, picks: ADOBE_PICKS },
    },
    Rule {
        app: CacheApp::Adobe,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Preferences"],
        under: Under::Walk { within: ADOBE, depth: 6, picks: ADOBE_PICKS },
    },
    // InDesign's font troubleshooting guide: its font caches in %LOCALAPPDATA%\Adobe\InDesign\
    // Version <n>\<language>\Caches and ~/Library/Caches/Adobe InDesign/Version <n>/<language>.
    Rule {
        app: CacheApp::Adobe,
        os: Os::Windows,
        base: Base::Local,
        path: &["Adobe"],
        under: Under::Walk { within: &["indesign"], depth: 5, picks: INDESIGN_PICKS },
    },
    // ~/Library/Caches holds caches alone (Apple's File System Programming Guide); in the Adobe
    // folders there, InDesign's font caches and Adobe's shared TypeSupport cache.
    Rule {
        app: CacheApp::Adobe,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Caches"],
        under: Under::Walk {
            within: ADOBE,
            depth: 5,
            picks: &[Pick::Files("adobefnt", ".lst"), Pick::Named("typesupport"), Pick::Named("typequestcache"), Pick::Named("fontmaskcache")],
        },
    },
    // Microsoft's Office font documentation: Office's font cache, with the cloud fonts it
    // downloaded, in %LOCALAPPDATA%\Microsoft\FontCache and, on macOS, in the Office group
    // container's FontCache folder.
    Rule { app: CacheApp::Office, os: Os::Windows, base: Base::Local, path: &["Microsoft", "FontCache"], under: Under::Whole },
    Rule {
        app: CacheApp::Office,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Group Containers", "UBF8T346G9.Office", "FontCache"],
        under: Under::Whole,
    },
    // QuarkXPress keeps its font cache in its own folders under %APPDATA% and %LOCALAPPDATA%,
    // and under ~/Library's Preferences, Application Support and Caches: only entries named as a
    // font cache are taken.
    Rule {
        app: CacheApp::Quark,
        os: Os::Windows,
        base: Base::Roaming,
        path: &[],
        under: Under::Walk { within: &["quark"], depth: 5, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Quark,
        os: Os::Windows,
        base: Base::Local,
        path: &[],
        under: Under::Walk { within: &["quark"], depth: 5, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Quark,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Preferences"],
        under: Under::Walk { within: &["quark"], depth: 5, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Quark,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Application Support"],
        under: Under::Walk { within: &["quark"], depth: 5, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Quark,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Caches"],
        under: Under::Walk { within: &["quark"], depth: 5, picks: &[Pick::FontCacheNamed] },
    },
    // Affinity keeps its font caches in its folders under %APPDATA% and %LOCALAPPDATA%, and in
    // its sandbox containers (com.seriflabs.*) on macOS. Only entries named as a font cache are
    // taken: the fonts Affinity added ("AffinityFonts"), the substitutions (font_map.dat) and the
    // glyph browser's favourites have no "cache" in their names.
    Rule {
        app: CacheApp::Affinity,
        os: Os::Windows,
        base: Base::Roaming,
        path: &[],
        under: Under::Walk { within: &["affinity"], depth: 6, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Affinity,
        os: Os::Windows,
        base: Base::Local,
        path: &[],
        under: Under::Walk { within: &["affinity"], depth: 6, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Affinity,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Containers"],
        under: Under::Walk { within: &["seriflabs", "affinity"], depth: 7, picks: &[Pick::FontCacheNamed] },
    },
    Rule {
        app: CacheApp::Affinity,
        os: Os::Mac,
        base: Base::Home,
        path: &["Library", "Application Support"],
        under: Under::Walk { within: &["affinity"], depth: 6, picks: &[Pick::FontCacheNamed] },
    },
    // fontconfig's documentation (fonts.conf): the user's cache folder is
    // $XDG_CACHE_HOME/fontconfig, which fontconfig builds again when it is gone.
    Rule { app: CacheApp::Fontconfig, os: Os::Linux, base: Base::Cache, path: &["fontconfig"], under: Under::Whole },
];

/// The caches found of one app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub app: CacheApp,
    /// The cache files and folders, none inside another.
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
    /// The app's programs open now, as the dialog names them.
    pub running: Vec<&'static str>,
}

/// The caches of each app found under `places`, in the order of [`CacheApp::ALL`], with the
/// programs among `processes` (lower-case process names) that use them. Apps with nothing found
/// are left out.
pub fn scan(places: &Places, processes: &[String]) -> Vec<Found> {
    let mut all = Vec::new();
    for app in CacheApp::ALL {
        let mut paths = Vec::new();
        for rule in RULES.iter().filter(|rule| rule.app == app && rule.os == places.os) {
            collect(rule, places, &mut paths);
        }
        paths.sort();
        paths.dedup();
        let every = paths.clone();
        paths.retain(|path| !every.iter().any(|other| other != path && path.starts_with(other)));
        if paths.is_empty() {
            continue;
        }
        let bytes = paths.iter().map(|path| size_of(path)).sum();
        let mut running: Vec<&'static str> = Vec::new();
        for &(program, shown) in app.programs() {
            if processes.iter().any(|process| program.names(process)) && !running.contains(&shown) {
                running.push(shown);
            }
        }
        all.push(Found { app, paths, bytes, running });
    }
    all
}

/// The paths `rule` takes under `places`.
fn collect(rule: &Rule, places: &Places, out: &mut Vec<PathBuf>) {
    let Some(base) = places.base(rule.base) else { return };
    let root = rule.path.iter().fold(base.to_path_buf(), |path, part| path.join(part));
    match rule.under {
        Under::Whole => {
            if std::fs::symlink_metadata(&root).is_ok_and(|meta| !meta.file_type().is_symlink()) {
                out.push(root);
            }
        }
        Under::Walk { within, depth, picks } => {
            let Ok(entries) = std::fs::read_dir(&root) else { return };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) && within.iter().any(|part| name.contains(part)) {
                    walk(&entry.path(), depth, picks, out);
                }
            }
        }
    }
}

/// Everything under `folder`, at most `depth` folders below it, that `picks` take; a taken folder
/// is taken whole. Links are never followed.
fn walk(folder: &Path, depth: u8, picks: &[Pick], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if kind.is_symlink() || KEEP.iter().any(|keep| name.contains(keep)) {
            continue;
        }
        if picks.iter().any(|pick| pick.takes(&name, kind.is_dir())) {
            out.push(entry.path());
        } else if kind.is_dir() && depth > 0 {
            walk(&entry.path(), depth - 1, picks, out);
        }
    }
}

/// The bytes of the file at `path`, or of every file in the folder, links not followed.
fn size_of(path: &Path) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::read_dir(path).map_or(0, |entries| entries.flatten().map(|entry| size_of(&entry.path())).sum()),
        Ok(meta) if meta.is_file() => meta.len(),
        _ => 0,
    }
}

/// The lower-case names of the programs running now, read from the system's process list in
/// this process.
fn running_processes() -> Vec<String> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system.processes().values().map(|process| process.name().to_string_lossy().to_lowercase()).collect()
}

/// What a clean did: the apps with a cache moved, and each path that stayed with the reason.
struct Cleaned {
    apps: Vec<CacheApp>,
    stayed: Vec<(PathBuf, String)>,
}

/// The Clean Font Caches dialog's scan and clean.
pub(super) struct State {
    places: Places,
    processes: fn() -> Vec<String>,
    trasher: Arc<dyn Trasher>,
    /// The clean under way.
    cleaning: Option<Receiver<Cleaned>>,
}

impl Default for State {
    fn default() -> State {
        State { places: Places::of_this_computer(), processes: running_processes, trasher: Arc::new(SystemTrash), cleaning: None }
    }
}

impl State {
    /// Whether a clean is under way.
    pub(super) fn busy(&self) -> bool {
        self.cleaning.is_some()
    }
}

impl Library {
    /// Looks for caches under `places`, with `processes` as the programs running, and moves them
    /// with `trasher` in place of the system's trash.
    #[cfg(test)]
    pub(crate) fn set_cache_places(&mut self, places: Places, processes: fn() -> Vec<String>, trasher: Arc<dyn Trasher>) {
        self.caches.places = places;
        self.caches.processes = processes;
        self.caches.trasher = trasher;
    }
}

/// Opens the Clean Font Caches dialog, unless it is open, and looks for the caches off the
/// window's thread.
pub(super) fn open(library: &mut Library, dialogs: &mut DialogHost) {
    if dialogs.get::<CachesDialog>().is_some() {
        return;
    }
    let (send, receive) = mpsc::channel();
    let (places, processes, wake) = (library.caches.places.clone(), library.caches.processes, library.repaint.clone());
    let look = move || scan(&places, &processes());
    let spawned = std::thread::Builder::new().name("font-caches".into()).spawn({
        let (look, send) = (look.clone(), send.clone());
        move || {
            let _ = send.send(look());
            wake.request_repaint();
        }
    });
    if let Err(e) = spawned {
        log::warn!("looking for font caches on the window's thread: {e}");
        let _ = send.send(look());
    }
    dialogs.open(CachesDialog {
        looking: Some(receive),
        found: None,
        ticked: Vec::new(),
        admin: AdminCache::of(library.caches.places.os),
        open: true,
    });
}

/// Once a pass: moves the caches the dialog's Clean picked to the trash off the window's thread,
/// and reports the clean once it is done.
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, format: &Format) {
    if let Some(DialogResult::Ok(picked)) = dialogs.take::<CachesDialog>()
        && !picked.is_empty()
        && library.caches.cleaning.is_none()
    {
        let (send, receive) = mpsc::channel();
        let (trasher, wake) = (Arc::clone(&library.caches.trasher), library.repaint.clone());
        let on_thread = picked.clone();
        let spawned = std::thread::Builder::new().name("font-caches-clean".into()).spawn({
            let (trasher, send) = (Arc::clone(&trasher), send.clone());
            move || {
                let _ = send.send(clean(trasher.as_ref(), on_thread));
                wake.request_repaint();
            }
        });
        if let Err(e) = spawned {
            log::warn!("cleaning font caches on the window's thread: {e}");
            let _ = send.send(clean(trasher.as_ref(), picked));
        }
        library.caches.cleaning = Some(receive);
    }
    let Some(receiver) = &library.caches.cleaning else { return };
    let cleaned = match receiver.try_recv() {
        Err(TryRecvError::Empty) => return,
        Ok(cleaned) => cleaned,
        Err(TryRecvError::Disconnected) => Cleaned { apps: Vec::new(), stayed: Vec::new() },
    };
    library.caches.cleaning = None;
    dialogs.open(report(&cleaned, words, format));
}

/// Moves each of `picked`'s paths to the trash with `trasher`.
fn clean(trasher: &dyn Trasher, picked: Vec<Found>) -> Cleaned {
    let mut cleaned = Cleaned { apps: Vec::new(), stayed: Vec::new() };
    for found in picked {
        let mut moved = false;
        let results = trasher.trash(&found.paths);
        for (path, result) in found.paths.into_iter().zip(results) {
            match result {
                Ok(_) => moved = true,
                Err(why) => cleaned.stayed.push((path, why)),
            }
        }
        if moved {
            cleaned.apps.push(found.app);
        }
    }
    cleaned
}

/// The prompt that says what a clean did.
fn report(cleaned: &Cleaned, words: &LibraryWords, format: &Format) -> StandardPrompt {
    let mut prompt = if cleaned.apps.is_empty() {
        StandardPrompt::custom(words.caches_nothing.clone())
    } else {
        let apps = cleaned.apps.iter().map(|app| app.name(words).as_str()).collect::<Vec<_>>().join(", ");
        let done = if cfg!(windows) { &words.caches_done_windows } else { &words.caches_done };
        StandardPrompt::custom(Label::from(done.fill(&[("apps", apps.as_str())]).to_string())).paragraph(words.caches_rebuilt.clone())
    };
    prompt = prompt.title(words.caches_title.clone());
    if !cleaned.stayed.is_empty() {
        let count = cleaned.stayed.len() as u64;
        let lines = cleaned.stayed.iter().map(|(path, why)| {
            Label::from(words.trash_failed_file.fill(&[("file", path.display().to_string().as_str()), ("reason", why.as_str())]).to_string())
        });
        prompt = prompt.paragraph(words.trash_failed.text(count, &format.integer(count))).lines(lines.collect::<Vec<_>>());
    }
    prompt
}

/// The dialog that lists the font caches found, each with a check box, its size and the
/// programs to quit first, and the caches it leaves alone.
pub struct CachesDialog {
    /// The scan under way.
    looking: Option<Receiver<Vec<Found>>>,
    found: Option<Vec<Found>>,
    /// Whether each of `found` is to be cleaned.
    ticked: Vec<bool>,
    admin: &'static [AdminCache],
    open: bool,
}

impl CachesDialog {
    fn picked(&self) -> Vec<Found> {
        let found = self.found.iter().flatten();
        found.zip(&self.ticked).filter(|(_, ticked)| **ticked).map(|(found, _)| found.clone()).collect()
    }

    fn take_scan(&mut self) {
        let Some(looking) = &self.looking else { return };
        let found = match looking.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(found) => found,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        // An app that is open writes its cache again, so its cache starts unticked.
        self.ticked = found.iter().map(|found| found.running.is_empty()).collect();
        self.found = Some(found);
        self.looking = None;
    }

    fn body(&mut self, ui: &mut Ui, words: &LibraryWords) {
        let units = Env::of(ui).units();
        scrolls::nested(ui, Stack::new().fill(), Gap::Row, |ui| {
            Text::new(if cfg!(windows) { words.caches_intro_windows.clone() } else { words.caches_intro.clone() }).show(ui);
            match &self.found {
                None => {
                    Text::new(words.caches_looking.clone()).shade(Shade::Muted).show(ui);
                }
                Some(found) if found.is_empty() => {
                    Text::new(words.caches_none.clone()).show(ui);
                }
                Some(found) => {
                    for (found, ticked) in found.iter().zip(self.ticked.iter_mut()) {
                        let size = units.file_size(found.bytes);
                        let name = found.app.name(words).clone();
                        Stack::new().gap(Gap::None).show(ui, |ui, _| {
                            Row::new().fill_width().show(ui, |ui, _| {
                                Checkbox::new(Bind::bound(&mut *ticked)).label(name.clone()).description(size.clone()).show(ui);
                                Text::new(size.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                            });
                            Text::new(found.app.about(words).clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                            if !found.running.is_empty() {
                                let quit = words.caches_quit.fill(&[("apps", found.running.join(", ").as_str())]).to_string();
                                Text::new(quit).role(TypeRole::Caption).tone(Tone::Warn).show(ui);
                            }
                        });
                    }
                }
            }
            for admin in self.admin {
                Stack::new().gap(Gap::None).show(ui, |ui, _| {
                    Text::new(admin.name(words).clone()).show(ui);
                    Text::new(words.caches_admin_note.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                });
            }
        });
    }
}

impl StackDialog for CachesDialog {
    type Result = Vec<Found>;

    fn id(&self) -> DialogId {
        dialog_id(DIALOG_KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(DIALOG_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<Vec<Found>>> {
        self.take_scan();
        let env = Env::of(ui);
        let words = env.words::<LibraryWords>().clone();
        let cancel = env.words::<CommonWords>().cancel.clone();
        let mut clean = FooterButton::new(words.caches_clean.clone(), DialogRole::Accept);
        if !self.ticked.iter().any(|ticked| *ticked) {
            clean = clean.enabled(false).disabled_reason(words.caches_none_ticked.clone());
        }
        let mut open = self.open;
        let shown = Dialog::new(words.caches_title.clone())
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .buttons([clean, FooterButton::new(cancel, DialogRole::Cancel)])
            .show(ui, |ui, _| self.body(ui, &words));
        self.open = open;
        shown.output.closed.map(|_| match shown.output.picked {
            Some(0) => DialogResult::Ok(self.picked()),
            _ => DialogResult::Cancel,
        })
    }

    fn confirm(&mut self, _: &Context) -> Option<Vec<Found>> {
        Some(self.picked())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
        std::fs::write(path, bytes).expect("the file is written");
    }

    #[test]
    fn the_scan_finds_two_apps_caches_with_their_sizes_and_leaves_lookalikes_alone() {
        let home = super::super::flow_tests::temp_folder("caches-scan");
        let library = home.0.join("Library");
        let illustrator = library.join("Preferences/Adobe Illustrator 28 Settings/en_US");
        write(&illustrator.join("AdobeFnt23.lst"), b"fonts");
        write(&illustrator.join("Adobe Illustrator Prefs"), b"keep");
        let photoshop = library.join("Application Support/Adobe/Adobe Photoshop 2025/CT Font Cache");
        write(&photoshop.join("a.bin"), b"1234");
        write(&photoshop.join("b.bin"), b"12");
        write(&library.join("Application Support/Adobe/CoreSync/plugins/livetype/AdobeFnt99.lst"), b"Adobe Fonts");
        let affinity = library.join("Containers/com.seriflabs.affinitydesigner2/Data/Library/Application Support/Affinity Designer 2");
        write(&affinity.join("fontcache.dat"), b"cached!");
        write(&affinity.join("font_map.dat"), b"your substitutions");
        write(&affinity.join("AffinityFonts/Mine.ttf"), b"a font");
        write(&library.join("Preferences/Other App/AdobeFnt01.lst"), b"not under an Adobe folder");

        let found = scan(&Places::under(Os::Mac, &home.0), &["adobe photoshop 2025".to_owned(), "finder".to_owned()]);

        let adobe = found.iter().find(|found| found.app == CacheApp::Adobe).expect("Adobe's caches are found");
        let mut want = vec![illustrator.join("AdobeFnt23.lst"), photoshop.clone()];
        want.sort();
        assert_eq!(adobe.paths, want, "the font list and the cache folder, nothing else");
        assert_eq!(adobe.bytes, 5 + 4 + 2, "the folder counts with its files");
        assert_eq!(adobe.running, ["Photoshop"], "the open program is named");
        let affinity_found = found.iter().find(|found| found.app == CacheApp::Affinity).expect("Affinity's cache is found");
        assert_eq!(affinity_found.paths, [affinity.join("fontcache.dat")], "fonts and substitutions stay out");
        assert!(affinity_found.running.is_empty());
        assert_eq!(found.len(), 2, "apps with nothing found are left out: {found:?}");
        assert!(scan(&Places::under(Os::Windows, &home.0), &[]).is_empty(), "macOS paths are not looked for on Windows");
    }
}
